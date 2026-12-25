//! The git proxy between the real `git` client and a real `git
//! http-backend`, served by a small CGI bridge standing in for GitHub.

use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::Utc;
use flate2::Compression;
use flate2::write::GzEncoder;
use http::{HeaderMap, StatusCode};
use nanode_proto::daemon::GIT_USERNAME;
use serde_json::Value;
use tokio::io::AsyncWriteExt as _;
use uuid::Uuid;

use super::pktline::pkt;
use super::{GitProxyState, router};
use crate::config::Config;
use crate::model_proxy::test_support::{MemBackend, client, serve};
use crate::seams::{GitHubApi, GitHubError, InstallationToken, NewPullRequest, PullRequest, RepoName};
use crate::tokens::{TokenKind, TokenSigner};

const ZERO: &str = "0000000000000000000000000000000000000000";

/// The installation the fake GitHub reports for every repository.
const INSTALLATION: u64 = 41;

/// A request the stand-in for GitHub received.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path_and_query: String,
    headers: HeaderMap,
}

/// GitHub's API side, in memory.
struct FakeGitHub {
    token: String,
    branch: Mutex<String>,
    fail: AtomicBool,
}

#[async_trait]
impl GitHubApi for FakeGitHub {
    async fn installation(&self, _repo: &RepoName) -> Result<Option<u64>, GitHubError> {
        Ok(Some(INSTALLATION))
    }

    async fn default_branch(&self, _repo: &RepoName) -> Result<String, GitHubError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(GitHubError::Upstream { status: Some(500) });
        }
        Ok(self.branch.lock().unwrap().clone())
    }

    async fn git_token(&self, _repo: &RepoName) -> Result<InstallationToken, GitHubError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(GitHubError::Upstream { status: Some(500) });
        }
        Ok(InstallationToken {
            token: self.token.clone(),
            installation_id: INSTALLATION,
        })
    }

    async fn open_pull_request(
        &self,
        _repo: &RepoName,
        _pr: &NewPullRequest,
    ) -> Result<PullRequest, GitHubError> {
        Err(GitHubError::NotConfigured)
    }

    async fn collaborator_permission(
        &self,
        _repo: &RepoName,
        _installation_id: u64,
        _login: &str,
    ) -> Result<Option<crate::seams::Collaborator>, GitHubError> {
        Err(GitHubError::NotConfigured)
    }

    async fn installation_repositories(
        &self,
        _installation_id: u64,
    ) -> Result<Option<Vec<crate::seams::RepoMeta>>, GitHubError> {
        Err(GitHubError::NotConfigured)
    }

    async fn failed_jobs(
        &self,
        _repo: &RepoName,
        _run_id: u64,
        _attempt: u64,
    ) -> Result<Vec<crate::seams::Job>, GitHubError> {
        Err(GitHubError::NotConfigured)
    }

    async fn job_log(
        &self,
        _repo: &RepoName,
        _job_id: u64,
        _max_bytes: usize,
    ) -> Result<Vec<u8>, GitHubError> {
        Err(GitHubError::NotConfigured)
    }
}

/// Run `git http-backend` for one request, as a web server would.
async fn cgi(
    root: &Path,
    method: &str,
    path_info: &str,
    query: &str,
    headers: &HeaderMap,
    body: Vec<u8>,
) -> Response {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned()
    };
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("http-backend")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_PROJECT_ROOT", root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REMOTE_USER", "x-access-token")
        .env("REMOTE_ADDR", "127.0.0.1")
        .env("REQUEST_METHOD", method)
        .env("PATH_INFO", path_info)
        .env("QUERY_STRING", query)
        .env("CONTENT_TYPE", header("content-type"))
        .env("GIT_PROTOCOL", header("git-protocol"))
        .env("HTTP_CONTENT_ENCODING", header("content-encoding"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if method == "POST" {
        cmd.env("CONTENT_LENGTH", body.len().to_string());
    }
    let mut child = cmd.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    tokio::spawn(async move {
        let _ = stdin.write_all(&body).await;
    });
    let out = child.wait_with_output().await.unwrap();
    let raw = out.stdout;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| (i, i + 4))
        .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|i| (i, i + 2)))
        .unwrap_or((0, 0));
    let mut response = Response::new(axum::body::Body::from(raw[split.1..].to_vec()));
    for line in String::from_utf8_lossy(&raw[..split.0]).lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("status") {
            let code = value.split(' ').next().unwrap().parse().unwrap();
            *response.status_mut() = StatusCode::from_u16(code).unwrap();
        } else {
            response
                .headers_mut()
                .append(http::HeaderName::try_from(name).unwrap(), value.parse().unwrap());
        }
    }
    response
}

/// The stand-in for GitHub's git host: checks the installation token, logs
/// what reached it, runs `git http-backend` under `/prefix`, and answers
/// with headers that must not reach the sandbox.
async fn fake_git_host(root: PathBuf, token: String) -> (SocketAddr, Arc<Mutex<Vec<Seen>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let expected = format!("Basic {}", STANDARD.encode(format!("x-access-token:{token}")));
    let app = Router::new().fallback(move |req: Request| {
        let log = Arc::clone(&log);
        let root = root.clone();
        let expected = expected.clone();
        async move {
            let (parts, body) = req.into_parts();
            log.lock().unwrap().push(Seen {
                method: parts.method.to_string(),
                path_and_query: parts
                    .uri
                    .path_and_query()
                    .map(|p| p.to_string())
                    .unwrap_or_default(),
                headers: parts.headers.clone(),
            });
            let auth = parts
                .headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if auth != expected {
                return (
                    StatusCode::UNAUTHORIZED,
                    [("www-authenticate", "Basic realm=\"GitHub\"")],
                )
                    .into_response();
            }
            let Some(path_info) = parts.uri.path().strip_prefix("/prefix") else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let body = axum::body::to_bytes(body, usize::MAX).await.unwrap().to_vec();
            let query = parts.uri.query().unwrap_or("");
            let mut r = cgi(
                &root,
                parts.method.as_str(),
                path_info,
                query,
                &parts.headers,
                body,
            )
            .await;
            let h = r.headers_mut();
            h.insert("x-upstream-echo", auth.parse().unwrap());
            h.insert("set-cookie", "session=upstream".parse().unwrap());
            h.insert("x-github-request-id", "ABCD:1234".parse().unwrap());
            r
        }
    });
    (serve(app).await, seen)
}

struct Harness {
    proxy: SocketAddr,
    backend: Arc<MemBackend>,
    github: Arc<FakeGitHub>,
    signer: TokenSigner,
    seen: Arc<Mutex<Vec<Seen>>>,
    dir: tempfile::TempDir,
    install_token: String,
}

/// Run git with a clean environment; never inherits a proxy or a config.
async fn run_git(home: &Path, cwd: &Path, args: &[&str], envs: &[(&str, &Path)]) -> Output {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Nanode Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Nanode Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().await.unwrap()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

impl Harness {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("home")).unwrap();
        let upstream = dir.path().join("upstream");
        std::fs::create_dir_all(upstream.join("acme")).unwrap();
        // A fake, non-secret installation token, made fresh, as long as real
        // ones and with dots.
        let install_token = (0..12)
            .map(|_| Uuid::new_v4().simple().to_string())
            .collect::<Vec<_>>()
            .join(".");
        let (host, seen) = fake_git_host(upstream.clone(), install_token.clone()).await;

        let mut config = Config::for_tests();
        config.github_git_url = format!("http://{host}/prefix").parse().unwrap();
        let signer = config.token_signer().unwrap();
        let backend = Arc::new(MemBackend::new("test-model", Some(("acme", "web"))));
        let github = Arc::new(FakeGitHub {
            token: install_token.clone(),
            branch: Mutex::new("main".to_owned()),
            fail: AtomicBool::new(false),
        });
        let state = GitProxyState {
            config: Arc::new(config),
            signer: signer.clone(),
            backend: backend.clone(),
            github: github.clone(),
            http: client(),
        };
        let proxy = serve(router(state)).await;
        let h = Self {
            proxy,
            backend,
            github,
            signer,
            seen,
            dir,
            install_token,
        };
        // The repository at "GitHub": main with one commit.
        h.git_ok(
            &upstream,
            &[
                "init",
                "--quiet",
                "--bare",
                "--initial-branch=main",
                "acme/web.git",
            ],
        )
        .await;
        let seed = h.dir.path().join("seed");
        h.git_ok(
            h.dir.path(),
            &["init", "--quiet", "--initial-branch=main", "seed"],
        )
        .await;
        h.commit(&seed, "README.md", "hello\n").await;
        let bare = h.bare();
        h.git_ok(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"])
            .await;
        h
    }

    fn bare(&self) -> PathBuf {
        self.dir.path().join("upstream/acme/web.git")
    }

    async fn git(&self, cwd: &Path, args: &[&str]) -> Output {
        run_git(&self.dir.path().join("home"), cwd, args, &[]).await
    }

    async fn git_ok(&self, cwd: &Path, args: &[&str]) -> String {
        let out = self.git(cwd, args).await;
        assert!(out.status.success(), "git {args:?} failed: {}", text(&out));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// Commit one file; returns the new commit.
    async fn commit(&self, repo: &Path, file: &str, content: &str) -> String {
        std::fs::write(repo.join(file), content).unwrap();
        self.git_ok(repo, &["add", file]).await;
        self.git_ok(repo, &["commit", "--quiet", "-m", file]).await;
        self.git_ok(repo, &["rev-parse", "HEAD"]).await
    }

    /// The commit a ref points at in the upstream repository, if any.
    async fn upstream_ref(&self, name: &str) -> Option<String> {
        let out = self
            .git(
                self.dir.path(),
                &[
                    "--git-dir",
                    self.bare().to_str().unwrap(),
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    name,
                ],
            )
            .await;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    fn git_token(&self) -> String {
        let g = &self.backend.grant;
        self.signer
            .mint(TokenKind::Git, g.thread_id, g.user_id, 1, Utc::now())
            .0
    }

    fn remote(&self, path: &str) -> String {
        format!(
            "http://{}:{}@{}/v1/git/github/{path}",
            GIT_USERNAME,
            self.git_token(),
            self.proxy
        )
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}/v1/git/github/{path}", self.proxy)
    }

    fn basic(&self) -> String {
        format!(
            "Basic {}",
            STANDARD.encode(format!("{}:{}", GIT_USERNAME, self.git_token()))
        )
    }

    async fn clone_work(&self, name: &str) -> PathBuf {
        let remote = self.remote("acme/web.git");
        self.git_ok(self.dir.path(), &["clone", "--quiet", &remote, name])
            .await;
        self.dir.path().join(name)
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    fn receive_posts(&self) -> usize {
        self.seen()
            .iter()
            .filter(|s| s.method == "POST" && s.path_and_query.ends_with("/git-receive-pack"))
            .count()
    }

    fn approve(&self, git_ref: &str, old_sha: &str, new_sha: &str) -> uuid::Uuid {
        let id = uuid::Uuid::new_v4();
        self.backend
            .approvals
            .lock()
            .unwrap()
            .push(crate::model_proxy::test_support::MemApproval {
                id,
                repo: "acme/web".to_owned(),
                git_ref: git_ref.to_owned(),
                old_sha: old_sha.to_owned(),
                new_sha: new_sha.to_owned(),
            });
        id
    }

    async fn push_raw(&self, body: Vec<u8>, gzip: bool) -> reqwest::Response {
        let (body, enc) = if gzip {
            let mut e = GzEncoder::new(Vec::new(), Compression::default());
            e.write_all(&body).unwrap();
            (e.finish().unwrap(), Some("gzip"))
        } else {
            (body, None)
        };
        let mut req = client()
            .post(self.url("acme/web.git/git-receive-pack"))
            .header("authorization", self.basic())
            .header("content-type", "application/x-git-receive-pack-request")
            .header("accept", "application/x-git-receive-pack-result")
            .body(body);
        if let Some(enc) = enc {
            req = req.header("content-encoding", enc);
        }
        req.send().await.unwrap()
    }
}

/// A ref-update head followed by an empty pack.
fn push_body(commands: &[(&str, &str, &str)], caps: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, (old, new, name)) in commands.iter().enumerate() {
        let line = if i == 0 {
            format!("{old} {new} {name}\0{caps}")
        } else {
            format!("{old} {new} {name}")
        };
        out.extend(pkt(line.as_bytes()));
    }
    out.extend_from_slice(b"0000");
    out
}

async fn error_code(r: reqwest::Response) -> String {
    let v: Value = r.json().await.unwrap();
    v["error"]["code"].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clone_fetch_and_push_a_feature_branch() {
    let h = Harness::new().await;
    let trace = h.dir.path().join("curl-trace");
    let home = h.dir.path().join("home");

    let remote = h.remote("acme/web.git");
    let out = run_git(
        &home,
        h.dir.path(),
        &["clone", &remote, "work"],
        &[("GIT_TRACE_CURL", &trace)],
    )
    .await;
    assert!(out.status.success(), "{}", text(&out));
    let work = h.dir.path().join("work");
    assert_eq!(
        std::fs::read_to_string(work.join("README.md")).unwrap(),
        "hello\n"
    );

    let sha = h.commit(&work, "feature.txt", "work\n").await;
    let out = run_git(
        &home,
        &work,
        &["push", "origin", "HEAD:refs/heads/feature"],
        &[("GIT_TRACE_CURL", &trace)],
    )
    .await;
    assert!(out.status.success(), "{}", text(&out));
    assert!(!text(&out).contains(&h.install_token));
    assert_eq!(
        h.upstream_ref("refs/heads/feature").await.as_deref(),
        Some(sha.as_str())
    );

    // Someone else moves main at GitHub; a fetch through the proxy sees it.
    let seed = h.dir.path().join("seed");
    let moved = h.commit(&seed, "other.txt", "other\n").await;
    h.git_ok(&seed, &["push", "--quiet", h.bare().to_str().unwrap(), "main"])
        .await;
    let out = run_git(&home, &work, &["fetch", "origin"], &[("GIT_TRACE_CURL", &trace)]).await;
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(h.git_ok(&work, &["rev-parse", "origin/main"]).await, moved);

    // Everything git received, headers and data, never holds the
    // installation token.
    let trace = std::fs::read(&trace).unwrap();
    assert!(!trace.is_empty());
    assert!(
        !String::from_utf8_lossy(&trace).contains(&h.install_token),
        "installation token reached the client"
    );

    let seen = h.seen();
    assert!(!seen.is_empty());
    for s in &seen {
        assert!(
            s.path_and_query.starts_with("/prefix/acme/web.git/"),
            "{}",
            s.path_and_query
        );
        assert!(s.headers.get("cookie").is_none());
        assert!(
            s.headers
                .get("user-agent")
                .is_none_or(|v| !v.to_str().unwrap().starts_with("git/"))
        );
    }
    // Protocol v2 reached upload-pack.
    assert!(seen.iter().any(|s| {
        s.path_and_query.ends_with("/git-upload-pack")
            && s.headers
                .get("git-protocol")
                .is_some_and(|v| v.to_str().unwrap().contains("version=2"))
    }));
}

/// Wait for the pushes the proxy recorded to reach `n`.
async fn pushed(h: &Harness, n: usize) -> Vec<(uuid::Uuid, String, Vec<crate::seams::PushedBranch>)> {
    for _ in 0..200 {
        let got = h.backend.pushed.lock().unwrap().clone();
        if got.len() >= n {
            return got;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    h.backend.pushed.lock().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn branches_github_accepts_are_recorded_for_the_thread() {
    let h = Harness::new().await;
    let work = h.clone_work("work").await;
    let thread = h.backend.grant.thread_id;
    let first = h.commit(&work, "a.txt", "a\n").await;
    h.git_ok(&work, &["push", "origin", "HEAD:refs/heads/feature"])
        .await;
    let got = pushed(&h, 1).await;
    assert_eq!(
        got,
        vec![(
            thread,
            "acme/web".to_owned(),
            vec![crate::seams::PushedBranch {
                branch: "feature".to_owned(),
                head_sha: Some(first.clone()),
                old_sha: ZERO.to_owned(),
                new_sha: first.clone(),
                approval_id: None,
            }]
        )]
    );
    let second = h.commit(&work, "b.txt", "b\n").await;
    h.git_ok(
        &work,
        &[
            "push",
            "origin",
            "HEAD:refs/heads/feature",
            "HEAD:refs/heads/other",
        ],
    )
    .await;
    let got = pushed(&h, 2).await;
    let mut branches = got[1].2.clone();
    branches.sort_by(|a, b| a.branch.cmp(&b.branch));
    assert_eq!(
        branches,
        vec![
            crate::seams::PushedBranch {
                branch: "feature".to_owned(),
                head_sha: Some(second.clone()),
                old_sha: first.clone(),
                new_sha: second.clone(),
                approval_id: None,
            },
            crate::seams::PushedBranch {
                branch: "other".to_owned(),
                head_sha: Some(second.clone()),
                old_sha: ZERO.to_owned(),
                new_sha: second.clone(),
                approval_id: None,
            },
        ]
    );
    h.git_ok(&work, &["push", "origin", "--delete", "other"]).await;
    let got = pushed(&h, 3).await;
    assert_eq!(
        got[2].2,
        vec![crate::seams::PushedBranch {
            branch: "other".to_owned(),
            head_sha: None,
            old_sha: second.clone(),
            new_sha: ZERO.to_owned(),
            approval_id: None,
        }]
    );
    // A fetch records nothing.
    h.git_ok(&work, &["fetch", "origin"]).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(h.backend.pushed.lock().unwrap().len(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn github_failing_the_access_check_is_a_github_error() {
    let h = Harness::new().await;
    let before = h.seen().len();
    h.backend.access_fails.store(true, Ordering::SeqCst);
    let r = client()
        .get(h.url("acme/web.git/info/refs?service=git-upload-pack"))
        .header("authorization", h.basic())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(error_code(r).await, "github_error");
    assert_eq!(h.seen().len(), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pushing_the_default_branch_needs_a_matching_approval() {
    let h = Harness::new().await;
    let work = h.clone_work("work").await;
    let before = h.upstream_ref("refs/heads/main").await.unwrap();
    let sha = h.commit(&work, "change.txt", "change\n").await;

    let out = h.git(&work, &["push", "origin", "HEAD:main"]).await;
    assert!(!out.status.success());
    let shown = text(&out);
    assert!(shown.contains("approval_required"), "{shown}");
    assert!(
        shown.contains("pushing to main needs approval (push_default_branch)"),
        "{shown}"
    );
    assert_eq!(h.upstream_ref("refs/heads/main").await.unwrap(), before);
    assert_eq!(h.receive_posts(), 0, "a refused push reached GitHub");

    // An approval for another commit does not count.
    h.approve("refs/heads/main", &before, &before);
    let out = h.git(&work, &["push", "origin", "HEAD:main"]).await;
    assert!(!out.status.success());
    assert!(text(&out).contains("approval_required"));
    assert_eq!(h.receive_posts(), 0);

    // Nor one for the same commit from another starting point.
    h.approve("refs/heads/main", ZERO, &sha);
    let out = h.git(&work, &["push", "origin", "HEAD:main"]).await;
    assert!(!out.status.success());
    assert!(text(&out).contains("approval_required"));
    assert_eq!(h.receive_posts(), 0);

    // The matching one does, and the push GitHub accepted names it.
    let approval = h.approve("refs/heads/main", &before, &sha);
    let out = h.git(&work, &["push", "origin", "HEAD:main"]).await;
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(h.upstream_ref("refs/heads/main").await.unwrap(), sha);
    let got = pushed(&h, 1).await;
    assert_eq!(
        got[0].2,
        vec![crate::seams::PushedBranch {
            branch: "main".to_owned(),
            head_sha: Some(sha.clone()),
            old_sha: before.clone(),
            new_sha: sha.clone(),
            approval_id: Some(approval),
        }]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_authorises_one_push() {
    let h = Harness::new().await;
    let work = h.clone_work("work").await;
    let before = h.upstream_ref("refs/heads/main").await.unwrap();
    let sha = h.commit(&work, "change.txt", "change\n").await;
    h.approve("refs/heads/main", &before, &sha);
    let out = h.git(&work, &["push", "origin", "HEAD:main"]).await;
    assert!(out.status.success(), "{}", text(&out));

    // Put main back, then replay the same update: the approval is used.
    h.git_ok(
        h.dir.path(),
        &[
            "--git-dir",
            h.bare().to_str().unwrap(),
            "update-ref",
            "refs/heads/main",
            &before,
        ],
    )
    .await;
    let posts = h.receive_posts();
    let body = push_body(&[(&before, &sha, "refs/heads/main")], "report-status");
    let r = h.push_raw(body, false).await;
    assert_eq!(r.status(), 200);
    let report = String::from_utf8_lossy(&r.bytes().await.unwrap()).into_owned();
    assert!(
        report.contains("ng refs/heads/main approval_required"),
        "{report}"
    );
    assert_eq!(h.receive_posts(), posts);
    assert_eq!(h.upstream_ref("refs/heads/main").await.unwrap(), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_branches_can_be_pushed() {
    let h = Harness::new().await;
    let work = h.clone_work("work").await;
    h.git_ok(&work, &["tag", "v1"]).await;
    let out = h.git(&work, &["push", "origin", "refs/tags/v1"]).await;
    assert!(!out.status.success());
    assert!(text(&out).contains("ref_not_allowed"), "{}", text(&out));
    assert_eq!(h.upstream_ref("refs/tags/v1").await, None);

    // One such ref refuses the whole push, branches with it.
    let out = h
        .git(
            &work,
            &["push", "origin", "HEAD:refs/heads/side", "HEAD:refs/notes/x"],
        )
        .await;
    assert!(!out.status.success());
    assert!(text(&out).contains("ref_not_allowed"), "{}", text(&out));
    assert_eq!(h.upstream_ref("refs/heads/side").await, None);
    assert_eq!(h.receive_posts(), 0);

    // Without report-status the answer is a 403.
    let head = h.upstream_ref("refs/heads/main").await.unwrap();
    let r = h
        .push_raw(push_body(&[(ZERO, &head, "refs/tags/v2")], ""), false)
        .await;
    assert_eq!(r.status(), 403);
    assert_eq!(error_code(r).await, "ref_not_allowed");
}

/// Bytes that do not compress, so that the pack is as large as the file.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_pushes_stream_through_or_are_drained() {
    // Above the client's 1 MiB post buffer: it probes first, then sends
    // the pack with chunked encoding.
    let h = Harness::new().await;
    let work = h.clone_work("work").await;
    std::fs::write(work.join("big.bin"), noise(4 << 20, 1)).unwrap();
    h.git_ok(&work, &["add", "big.bin"]).await;
    h.git_ok(&work, &["commit", "--quiet", "-m", "big"]).await;
    let sha = h.git_ok(&work, &["rev-parse", "HEAD"]).await;
    let out = h.git(&work, &["push", "origin", "HEAD:refs/heads/big"]).await;
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        h.upstream_ref("refs/heads/big").await.as_deref(),
        Some(sha.as_str())
    );

    let before = h.upstream_ref("refs/heads/main").await.unwrap();
    let posts = h.receive_posts();
    std::fs::write(work.join("big2.bin"), noise(4 << 20, 2)).unwrap();
    h.git_ok(&work, &["add", "big2.bin"]).await;
    h.git_ok(&work, &["commit", "--quiet", "-m", "big2"]).await;
    let out = h.git(&work, &["push", "origin", "HEAD:main"]).await;
    assert!(!out.status.success());
    assert!(text(&out).contains("approval_required"), "{}", text(&out));
    assert_eq!(h.upstream_ref("refs/heads/main").await.unwrap(), before);
    // At most the empty probe reached GitHub, never the pack.
    assert!(h.receive_posts() <= posts + 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_push_with_one_unapproved_default_branch_update_is_refused_whole() {
    let h = Harness::new().await;
    let work = h.clone_work("work").await;
    h.commit(&work, "change.txt", "change\n").await;

    let out = h
        .git(&work, &["push", "origin", "HEAD:refs/heads/side", "HEAD:main"])
        .await;
    assert!(!out.status.success());
    assert!(text(&out).contains("approval_required"), "{}", text(&out));
    assert_eq!(h.upstream_ref("refs/heads/side").await, None);

    // Deleting the default branch counts as an update of it.
    let out = h.git(&work, &["push", "origin", ":main"]).await;
    assert!(!out.status.success());
    assert!(text(&out).contains("approval_required"), "{}", text(&out));
    assert!(h.upstream_ref("refs/heads/main").await.is_some());

    // So does the branch GitHub reports as default, whatever its name.
    *h.github.branch.lock().unwrap() = "side".to_owned();
    let out = h.git(&work, &["push", "origin", "HEAD:side"]).await;
    assert!(!out.status.success());
    assert!(
        text(&out).contains("pushing to side needs approval"),
        "{}",
        text(&out)
    );
    assert_eq!(h.receive_posts(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_threads_repository_is_reachable() {
    let h = Harness::new().await;

    // Owner and name compare without regard to case; GitHub's path uses the
    // recorded names.
    let remote = h.remote("ACME/Web.git");
    h.git_ok(h.dir.path(), &["clone", "--quiet", &remote, "upper"])
        .await;
    assert!(
        h.seen()
            .iter()
            .all(|s| s.path_and_query.starts_with("/prefix/acme/web.git/"))
    );
    let before = h.seen().len();

    let out = h
        .git(h.dir.path(), &["clone", &h.remote("acme/other.git"), "other"])
        .await;
    assert!(!out.status.success());

    for path in [
        "acme/other.git/info/refs?service=git-upload-pack",
        "other/web.git/info/refs?service=git-upload-pack",
        "acme/web/info/refs?service=git-upload-pack",
        "acme/web.git.git/info/refs?service=git-upload-pack",
        "acme/%2e%2e.git/info/refs?service=git-upload-pack",
        "acme/web%2F..%2Fother.git/info/refs?service=git-upload-pack",
        "-acme/web.git/info/refs?service=git-upload-pack",
    ] {
        let r = client()
            .get(h.url(path))
            .header("authorization", h.basic())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(error_code(r).await, "repo_not_attached", "{path}");
    }
    // Paths outside the four routes are not served at all.
    for path in [
        "acme/web.git/objects/info/packs",
        "acme/web.git/HEAD",
        "acme/web.git/info/refs/../../other.git/info/refs?service=git-upload-pack",
        "acme/web.git/git-upload-archive",
    ] {
        let r = client()
            .get(h.url(path))
            .header("authorization", h.basic())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{path}");
    }

    // A thread without a repository reaches none.
    let mut bare = MemBackend::new("test-model", None);
    bare.grant = h.backend.grant.clone();
    bare.grant.repo = None;
    let mut config = Config::for_tests();
    config.github_git_url = "http://127.0.0.1:1/".parse().unwrap();
    let proxy = serve(router(GitProxyState {
        config: Arc::new(config),
        signer: h.signer.clone(),
        backend: Arc::new(bare),
        github: h.github.clone(),
        http: client(),
    }))
    .await;
    let r = client()
        .get(format!(
            "http://{proxy}/v1/git/github/acme/web.git/info/refs?service=git-upload-pack"
        ))
        .header("authorization", h.basic())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);

    assert_eq!(h.seen().len(), before, "a refused request reached GitHub");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repository_whose_installation_is_not_the_users_is_refused() {
    let h = Harness::new().await;
    let work = h.clone_work("work").await;
    let before = h.seen().len();
    // The link is removed after the thread was made: every route stops.
    h.backend.linked.lock().unwrap().clear();
    for (method, path) in [
        ("GET", "acme/web.git/info/refs?service=git-upload-pack"),
        ("GET", "acme/web.git/info/refs?service=git-receive-pack"),
        ("POST", "acme/web.git/git-upload-pack"),
        ("POST", "acme/web.git/git-receive-pack"),
    ] {
        let req = if method == "GET" {
            client().get(h.url(path))
        } else {
            client().post(h.url(path)).body("0000")
        };
        let r = req.header("authorization", h.basic()).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(error_code(r).await, "repo_not_accessible", "{method} {path}");
    }
    h.commit(&work, "change.txt", "change\n").await;
    let out = h.git(&work, &["push", "origin", "HEAD:refs/heads/side"]).await;
    assert!(!out.status.success());
    assert_eq!(h.seen().len(), before, "a refused request reached GitHub");
    // Another installation linked to the user does not help.
    h.backend.linked.lock().unwrap().push(INSTALLATION + 1);
    let out = h.git(&work, &["fetch", "origin"]).await;
    assert!(!out.status.success());
    assert_eq!(h.seen().len(), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn credentials_are_checked_on_every_route() {
    let h = Harness::new().await;
    let g = h.backend.grant.clone();
    let now = Utc::now();
    let basic =
        |user: &str, password: &str| format!("Basic {}", STANDARD.encode(format!("{user}:{password}")));
    let proxy_kind = h.signer.mint(TokenKind::Proxy, g.thread_id, g.user_id, 1, now).0;
    let session_kind = h
        .signer
        .mint(TokenKind::Session, g.thread_id, g.user_id, 1, now)
        .0;
    let expired = h
        .signer
        .mint(
            TokenKind::Git,
            g.thread_id,
            g.user_id,
            1,
            now - chrono::Duration::days(2),
        )
        .0;
    let other_thread = h.signer.mint(TokenKind::Git, Uuid::new_v4(), g.user_id, 1, now).0;
    let forged = TokenSigner::new(&[7u8; 32], &[8u8; 32])
        .unwrap()
        .mint(TokenKind::Git, g.thread_id, g.user_id, 1, now)
        .0;
    let token = h.git_token();

    let bad: Vec<Option<String>> = vec![
        None,
        Some(basic("x-access-token", &token)),
        Some(basic("", &token)),
        Some(basic(GIT_USERNAME, "")),
        Some(basic(GIT_USERNAME, "nanode-dummy-token")),
        Some(basic(GIT_USERNAME, &proxy_kind)),
        Some(basic(GIT_USERNAME, &session_kind)),
        Some(basic(GIT_USERNAME, &expired)),
        Some(basic(GIT_USERNAME, &other_thread)),
        Some(basic(GIT_USERNAME, &forged)),
        Some(format!("Bearer {token}")),
        Some("Basic !!!not-base64".to_owned()),
    ];
    let routes = [
        ("GET", "acme/web.git/info/refs?service=git-upload-pack"),
        ("GET", "acme/web.git/info/refs?service=git-receive-pack"),
        ("POST", "acme/web.git/git-upload-pack"),
        ("POST", "acme/web.git/git-receive-pack"),
    ];
    let send = |method: &str, path: &str, auth: Option<String>| {
        let mut req = if method == "GET" {
            client().get(h.url(path))
        } else {
            client().post(h.url(path)).body("0000")
        };
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        req.send()
    };
    for (method, path) in routes {
        for auth in &bad {
            let r = send(method, path, auth.clone()).await.unwrap();
            assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "{method} {path} {auth:?}");
            assert_eq!(r.headers()["www-authenticate"], "Basic realm=\"nanode\"");
            assert_eq!(error_code(r).await, "unauthorized");
        }
    }

    // A token of an earlier generation.
    h.backend.generation.store(2, Ordering::SeqCst);
    let r = send("GET", routes[0].1, Some(h.basic())).await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    h.backend.generation.store(1, Ordering::SeqCst);

    // A thread that is not running.
    h.backend.running.store(false, Ordering::SeqCst);
    for (method, path) in routes {
        let r = send(method, path, Some(h.basic())).await.unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(error_code(r).await, "thread_not_running");
    }
    assert!(h.seen().is_empty(), "an unauthorised request reached GitHub");

    // The good token, for contrast.
    h.backend.running.store(true, Ordering::SeqCst);
    let r = send("GET", routes[0].1, Some(h.basic())).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crafted_pushes() {
    let h = Harness::new().await;
    let main = h.upstream_ref("refs/heads/main").await.unwrap();
    // A feature branch at GitHub to delete later.
    let seed = h.dir.path().join("seed");
    h.git_ok(
        &seed,
        &[
            "push",
            "--quiet",
            h.bare().to_str().unwrap(),
            "main:refs/heads/feature",
        ],
    )
    .await;
    let other = "1234567890abcdef1234567890abcdef12345678";

    // No report-status: a plain 403.
    let r = h
        .push_raw(push_body(&[(&main, other, "refs/heads/main")], "agent=x"), false)
        .await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    assert_eq!(error_code(r).await, "approval_required");

    // report-status without side-band: the exact report.
    let r = h
        .push_raw(
            push_body(
                &[(&main, other, "refs/heads/main"), (ZERO, other, "refs/heads/new")],
                "report-status",
            ),
            false,
        )
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(
        r.headers()["content-type"],
        "application/x-git-receive-pack-result"
    );
    let expected = [
        pkt(b"unpack ok\n"),
        pkt(b"ng refs/heads/main approval_required: pushing to main needs approval (push_default_branch)\n"),
        pkt(b"ng refs/heads/new approval_required: pushing to main needs approval (push_default_branch)\n"),
        b"0000".to_vec(),
    ]
    .concat();
    assert_eq!(r.bytes().await.unwrap().to_vec(), expected);

    // With side-band-64k the report is in band 1.
    let r = h
        .push_raw(
            push_body(
                &[(&main, other, "refs/heads/main")],
                "report-status-v2 side-band-64k",
            ),
            false,
        )
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    let body = r.bytes().await.unwrap();
    assert_eq!(body[4], 1);
    assert!(body.ends_with(b"0000"));
    assert!(String::from_utf8_lossy(&body).contains("ng refs/heads/main approval_required"));

    // The same push gzip-compressed is refused the same way.
    let r = h
        .push_raw(
            push_body(&[(&main, other, "refs/heads/main")], "report-status"),
            true,
        )
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    assert!(String::from_utf8_lossy(&r.bytes().await.unwrap()).contains("approval_required"));
    assert_eq!(h.receive_posts(), 0);

    // A gzip-compressed delete of a feature branch goes through.
    let r = h
        .push_raw(
            push_body(
                &[(&main, ZERO, "refs/heads/feature")],
                "report-status delete-refs",
            ),
            true,
        )
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    let body = r.bytes().await.unwrap();
    assert!(
        String::from_utf8_lossy(&body).contains("ok refs/heads/feature"),
        "{body:?}"
    );
    assert_eq!(h.upstream_ref("refs/heads/feature").await, None);
    assert_eq!(h.receive_posts(), 1);
    let posted = h.seen().into_iter().rev().find(|s| s.method == "POST").unwrap();
    assert_eq!(posted.headers["content-encoding"], "gzip");

    // Malformed heads are refused before GitHub.
    let mut long = Vec::new();
    for i in 0..300 {
        long.extend(pkt(
            format!("{ZERO} {other} refs/heads/{i}{}", "x".repeat(4000)).as_bytes()
        ));
    }
    let cases: Vec<(Vec<u8>, StatusCode)> = vec![
        (b"".to_vec(), StatusCode::BAD_REQUEST),
        (b"00".to_vec(), StatusCode::BAD_REQUEST),
        (b"zzzz".to_vec(), StatusCode::BAD_REQUEST),
        (
            pkt(format!("{main} {other} refs/heads/main\0report-status").as_bytes()),
            StatusCode::BAD_REQUEST,
        ),
        (
            push_body(&[(&main, other, "HEAD")], "report-status"),
            StatusCode::BAD_REQUEST,
        ),
        (
            push_body(&[(&main, other, "refs/heads/../main")], "report-status"),
            StatusCode::BAD_REQUEST,
        ),
        (
            [pkt(b"push-cert\0report-status"), b"0000".to_vec()].concat(),
            StatusCode::BAD_REQUEST,
        ),
        (long, StatusCode::PAYLOAD_TOO_LARGE),
    ];
    for (body, status) in cases {
        let r = h.push_raw(body.clone(), false).await;
        assert_eq!(
            r.status(),
            status,
            "{:?}",
            String::from_utf8_lossy(&body[..body.len().min(80)])
        );
    }
    let r = client()
        .post(h.url("acme/web.git/git-receive-pack"))
        .header("authorization", h.basic())
        .header("content-encoding", "deflate")
        .body(push_body(&[(&main, other, "refs/heads/main")], "report-status"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(h.receive_posts(), 1);

    // The empty probe git sends before a large push is passed through.
    let r = h.push_raw(b"0000".to_vec(), false).await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(h.receive_posts(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_and_answers_are_filtered() {
    let h = Harness::new().await;

    for query in [
        "",
        "?service=git-upload-archive",
        "?service=git-upload-pack&service=git-receive-pack",
    ] {
        let r = client()
            .get(h.url(&format!("acme/web.git/info/refs{query}")))
            .header("authorization", h.basic())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(error_code(r).await, "invalid_request");
    }
    assert!(h.seen().is_empty());

    let r = client()
        .get(h.url("acme/web.git/info/refs?service=git-upload-pack&evil=1"))
        .header("authorization", h.basic())
        .header("cookie", "a=b")
        .header("x-forwarded-for", "10.0.0.1")
        .header("x-evil", "1")
        .header("git-protocol", "version=2")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let headers = r.headers().clone();
    let body = r.bytes().await.unwrap();
    assert_eq!(
        headers["content-type"],
        "application/x-git-upload-pack-advertisement"
    );
    for name in [
        "x-upstream-echo",
        "set-cookie",
        "x-github-request-id",
        "www-authenticate",
    ] {
        assert!(headers.get(name).is_none(), "{name} leaked");
    }
    for (_, v) in &headers {
        assert!(
            !v.as_bytes()
                .windows(8)
                .any(|w| w == &h.install_token.as_bytes()[..8])
        );
    }
    assert!(!String::from_utf8_lossy(&body).contains(&h.install_token));
    assert!(String::from_utf8_lossy(&body).contains("version 2"));

    let seen = h.seen();
    let s = seen.last().unwrap();
    assert_eq!(
        s.path_and_query,
        "/prefix/acme/web.git/info/refs?service=git-upload-pack"
    );
    for name in ["cookie", "x-forwarded-for", "x-evil"] {
        assert!(s.headers.get(name).is_none(), "{name} reached GitHub");
    }
    assert_eq!(s.headers["git-protocol"], "version=2");

    // GitHub failing is 502, whatever the failure.
    h.github.fail.store(true, Ordering::SeqCst);
    let r = client()
        .get(h.url("acme/web.git/info/refs?service=git-upload-pack"))
        .header("authorization", h.basic())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(error_code(r).await, "github_error");
    let r = h
        .push_raw(push_body(&[(ZERO, ZERO, "refs/heads/x")], "report-status"), false)
        .await;
    assert_eq!(r.status(), StatusCode::BAD_GATEWAY);
}
