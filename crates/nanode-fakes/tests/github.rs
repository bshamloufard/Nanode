//! The fake GitHub: REST over plain HTTP, git with the real `git` binary.
//! Fake-only.

use std::path::Path;
use std::process::Command;

use nanode_fakes::github::{AppInfo, Credential, FakeGitHub, FakeGitHubConfig, Surface};
use serde_json::{Value, json};

const UA: &str = "nanode-fakes-test";
const PERMS: &[(&str, &str)] = &[
    ("contents", "write"),
    ("pull_requests", "write"),
    ("metadata", "read"),
];

struct Hub {
    fake: FakeGitHub,
    app: AppInfo,
    installation: u64,
    http: reqwest::Client,
}

impl Hub {
    async fn start() -> Self {
        let fake = FakeGitHub::start(FakeGitHubConfig::default())
            .await
            .expect("fake starts");
        fake.create_repo(
            "acme",
            "web",
            "main",
            &[("README.md", "Hello\n"), ("src/lib.rs", "// lib\n")],
        )
        .expect("repo");
        fake.create_repo("acme", "api", "trunk", &[("README.md", "API\n")])
            .expect("repo");
        let app = fake.create_app("nanode-test");
        let installation = fake
            .create_installation(app.id, "acme", None, PERMS)
            .expect("installation");
        let http = reqwest::Client::builder()
            .no_proxy()
            .user_agent(UA)
            .build()
            .expect("client");
        Self {
            fake,
            app,
            installation,
            http,
        }
    }

    fn api(&self, path: &str) -> String {
        format!("{}{path}", self.fake.api_url())
    }

    async fn call(&self, rb: reqwest::RequestBuilder) -> (u16, Value) {
        let r = rb
            .header("accept", "application/vnd.github+json")
            .header("x-github-api-version", "2026-03-10")
            .send()
            .await
            .expect("request");
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    async fn get(&self, path: &str, auth: &str) -> (u16, Value) {
        self.call(self.http.get(self.api(path)).bearer_auth(auth)).await
    }

    async fn post(&self, path: &str, auth: &str, body: Value) -> (u16, Value) {
        self.call(self.http.post(self.api(path)).bearer_auth(auth).json(&body))
            .await
    }

    /// An installation token from the REST endpoint.
    async fn token(&self, body: Value) -> String {
        let jwt = self.fake.app_jwt(self.app.id);
        let (s, t) = self
            .post(
                &format!("app/installations/{}/access_tokens", self.installation),
                &jwt,
                body,
            )
            .await;
        assert_eq!(s, 201, "{t}");
        t["token"].as_str().unwrap().to_owned()
    }

    fn mint(&self, repos: &[&str], perms: &[(&str, &str)]) -> String {
        self.fake
            .mint_installation_token(self.installation, Some(repos), perms)
            .expect("token")
    }
}

/// An App JWT signed with `pem`, with these offsets from now.
fn jwt_from_pem(pem: &str, iss: Value, iat: i64, exp: i64) -> String {
    let now = chrono::Utc::now().timestamp();
    let key = jsonwebtoken::EncodingKey::from_rsa_pem(pem.as_bytes()).expect("PEM loads");
    jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256),
        &json!({"iss": iss, "iat": now + iat, "exp": now + exp}),
        &key,
    )
    .expect("signs")
}

// ---- git -------------------------------------------------------------

/// Runs git with an isolated configuration; returns (success, stdout+stderr).
fn git(dir: &Path, args: &[&str]) -> (bool, String) {
    let home = dir.join(".home");
    let _ = std::fs::create_dir_all(&home);
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("HOME", &home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Agent")
        .env("GIT_AUTHOR_EMAIL", "agent@example.test")
        .env("GIT_COMMITTER_NAME", "Agent")
        .env("GIT_COMMITTER_EMAIL", "agent@example.test")
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .env_remove("http_proxy")
        .env_remove("HTTP_PROXY")
        .output()
        .expect("git runs");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

fn git_ok(dir: &Path, args: &[&str]) -> String {
    let (ok, out) = git(dir, args);
    assert!(ok, "git {args:?} failed: {out}");
    out
}

/// `-c http.extraHeader=Authorization: Basic …` for a token.
fn auth_header(token: &str) -> String {
    use base64::Engine;
    let b = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}"));
    format!("http.extraHeader=Authorization: Basic {b}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clone_commit_push_and_fetch_back_with_an_installation_token() {
    let hub = Hub::start().await;
    let token = hub
        .token(json!({"repositories": ["web"], "permissions": {"contents": "write"}}))
        .await;
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    // Credentials in the URL: git first gets the 401 challenge, then retries.
    let url = hub.fake.clone_url_with_token("acme", "web", &token);
    let out = git_ok(work, &["-c", "protocol.version=2", "clone", &url, "a"]);
    assert!(!out.contains(&token), "git never prints the token");
    let a = work.join("a");
    assert_eq!(std::fs::read_to_string(a.join("README.md")).unwrap(), "Hello\n");

    git_ok(&a, &["checkout", "-b", "nanode/greeting"]);
    std::fs::write(a.join("README.md"), "Hi\n").unwrap();
    git_ok(&a, &["commit", "-am", "Change the greeting"]);
    git_ok(&a, &["push", "origin", "nanode/greeting"]);
    let local = git_ok(&a, &["rev-parse", "HEAD"]).trim().to_owned();

    assert_eq!(
        hub.fake.branch_head("acme", "web", "nanode/greeting").as_deref(),
        Some(local.as_str())
    );
    assert_eq!(hub.fake.branches("acme", "web"), vec!["main", "nanode/greeting"]);
    assert_eq!(
        hub.fake
            .file_at("acme", "web", "nanode/greeting", "README.md")
            .as_deref(),
        Some("Hi\n")
    );
    assert_eq!(
        hub.fake.file_at("acme", "web", "main", "README.md").as_deref(),
        Some("Hello\n")
    );
    let c = hub.fake.commit_info("acme", "web", "nanode/greeting").unwrap();
    assert_eq!(c.sha, local);
    assert_eq!(c.message, "Change the greeting");
    assert_eq!(c.author, "Agent <agent@example.test>");
    assert_eq!(c.changed_paths, vec!["README.md"]);

    // Fetch it back into a second clone, with the token in a header.
    let header = auth_header(&token);
    let plain = hub.fake.clone_url("acme", "web");
    git_ok(work, &["-c", &header, "clone", &plain, "b"]);
    let b = work.join("b");
    git_ok(&b, &["-c", &header, "fetch", "origin", "nanode/greeting"]);
    assert_eq!(git_ok(&b, &["rev-parse", "FETCH_HEAD"]).trim(), local);

    let reqs: Vec<_> = hub
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.surface == Surface::Git)
        .collect();
    assert!(
        reqs.iter()
            .any(|r| r.status == 401 && r.credential == Credential::None)
    );
    assert!(
        reqs.iter()
            .any(|r| r.path.contains("git-receive-pack") && r.method == "POST" && r.status == 200)
    );
    assert!(
        reqs.iter()
            .filter(|r| r.status == 200)
            .all(|r| r.basic_user.as_deref() == Some("x-access-token")
                && r.credential
                    == Credential::InstallationToken {
                        installation_id: hub.installation,
                        expired: false
                    })
    );
    assert!(
        reqs.iter().any(|r| r.header("git-protocol") == Some("version=2")),
        "protocol v2 was used"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gzip_request_bodies_work() {
    let hub = Hub::start().await;
    let token = hub.mint(&["web"], &[("contents", "write")]);
    let header = auth_header(&token);
    let dir = tempfile::tempdir().unwrap();
    let url = hub.fake.clone_url("acme", "web");
    git_ok(dir.path(), &["-c", &header, "clone", &url, "a"]);
    let a = dir.path().join("a");
    // Many local commits the server lacks make the fetch negotiation long
    // enough that git gzips it.
    for i in 0..120 {
        std::fs::write(a.join("n.txt"), format!("{i}\n")).unwrap();
        git_ok(&a, &["add", "n.txt"]);
        git_ok(&a, &["commit", "-qm", &format!("local {i}")]);
    }
    let pushed = hub
        .fake
        .commit("acme", "web", "other", &[("o.txt", "o\n")], "Server-side commit")
        .unwrap();
    git_ok(&a, &["-c", &header, "fetch", "origin", "other"]);
    assert_eq!(git_ok(&a, &["rev-parse", "FETCH_HEAD"]).trim(), pushed);
    assert!(
        hub.fake
            .requests()
            .iter()
            .any(|r| r.header("content-encoding") == Some("gzip") && r.status == 200),
        "a gzip request body was sent and served"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tokens_are_refused_where_they_should_be() {
    let hub = Hub::start().await;
    let dir = tempfile::tempdir().unwrap();
    let url = hub.fake.clone_url("acme", "web");

    // No credentials at all: the challenge.
    let r = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("{url}/info/refs?service=git-upload-pack"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    assert_eq!(r.headers()["www-authenticate"], "Basic realm=\"GitHub\"");

    // A token for another repository: not found.
    let other = hub.mint(&["api"], &[("contents", "write")]);
    let (ok, out) = git(dir.path(), &["-c", &auth_header(&other), "clone", &url, "x"]);
    assert!(!ok);
    assert!(out.contains("not found") || out.contains("404"), "{out}");
    assert!(hub.fake.requests().iter().any(|r| r.status == 404));

    // An expired token: 401.
    let expired = hub.mint(&["web"], &[("contents", "write")]);
    assert!(hub.fake.expire_token(&expired));
    let (ok, _) = git(dir.path(), &["-c", &auth_header(&expired), "clone", &url, "y"]);
    assert!(!ok);
    assert!(hub.fake.requests().iter().any(|r| r.status == 401
        && r.credential
            == Credential::InstallationToken {
                installation_id: hub.installation,
                expired: true
            }));

    // An unknown token: 401.
    let (ok, _) = git(
        dir.path(),
        &["-c", &auth_header("ghs_1_tok-1"), "clone", &url, "z"],
    );
    assert!(!ok);

    // A read-only token: clone works, push is refused.
    let read = hub.mint(&["web"], &[("contents", "read")]);
    let header = auth_header(&read);
    git_ok(dir.path(), &["-c", &header, "clone", &url, "r"]);
    let r = dir.path().join("r");
    git_ok(&r, &["checkout", "-b", "feature"]);
    std::fs::write(r.join("f.txt"), "f\n").unwrap();
    git_ok(&r, &["add", "f.txt"]);
    git_ok(&r, &["commit", "-m", "f"]);
    let (ok, out) = git(&r, &["-c", &header, "push", "origin", "feature"]);
    assert!(!ok);
    assert!(out.contains("403") || out.contains("Write access"), "{out}");
    assert_eq!(hub.fake.branch_head("acme", "web", "feature"), None);

    // A token without contents at all cannot even fetch.
    let none = hub.mint(&["web"], &[("pull_requests", "write")]);
    let (ok, _) = git(dir.path(), &["-c", &auth_header(&none), "clone", &url, "n"]);
    assert!(!ok);
}

// ---- REST: App authentication -------------------------------------------

#[tokio::test]
async fn app_jwt_checks() {
    let hub = Hub::start().await;
    let pem = &hub.app.private_key_pem;
    let id = json!(hub.app.id.to_string());

    let ok = jwt_from_pem(pem, id.clone(), -60, 540);
    let (s, app) = hub.get("app", &ok).await;
    assert_eq!(s, 200, "{app}");
    assert_eq!(app["id"], hub.app.id);
    assert_eq!(app["slug"], "nanode-test");
    // The client id is accepted as iss too.
    let by_client = jwt_from_pem(pem, json!(hub.app.client_id), -60, 540);
    assert_eq!(hub.get("app", &by_client).await.0, 200);

    let too_far = jwt_from_pem(pem, id.clone(), 0, 660);
    let (s, e) = hub.get("app", &too_far).await;
    assert_eq!(s, 401);
    assert_eq!(
        e["message"],
        "'Expiration time' claim ('exp') is too far in the future"
    );
    assert_eq!(e["status"], "401");
    assert_eq!(e["documentation_url"], "https://docs.github.com/rest");

    let future_iat = jwt_from_pem(pem, id.clone(), 120, 540);
    let (s, e) = hub.get("app", &future_iat).await;
    assert_eq!(s, 401);
    assert_eq!(e["message"], "'Issued at' claim ('iat') is in the future");

    let expired = jwt_from_pem(pem, id.clone(), -700, -100);
    let (s, e) = hub.get("app", &expired).await;
    assert_eq!(s, 401);
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .starts_with("'Expiration time' claim ('exp') must be")
    );

    let stranger = hub.fake.create_app("stranger");
    let wrong_key = jwt_from_pem(&stranger.private_key_pem, id.clone(), -60, 540);
    let (s, e) = hub.get("app", &wrong_key).await;
    assert_eq!(s, 401);
    assert_eq!(e["message"], "A JSON web token could not be decoded");

    let unknown = jwt_from_pem(pem, json!("999999"), -60, 540);
    let (s, e) = hub.get("app", &unknown).await;
    assert_eq!(s, 404);
    assert_eq!(e["message"], "Integration not found");

    let hs = jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
        &json!({"iss": id, "iat": 0, "exp": 1}),
        &jsonwebtoken::EncodingKey::from_secret(b"k").unwrap(),
    )
    .unwrap();
    assert_eq!(hub.get("app", &hs).await.0, 401);
    let as_token = hub
        .call(
            hub.http
                .get(hub.api("app"))
                .header("authorization", format!("token {ok}")),
        )
        .await;
    assert_eq!(as_token.0, 401, "a JWT must be sent as Bearer");
    assert_eq!(hub.call(hub.http.get(hub.api("app"))).await.0, 401);

    let creds: Vec<Credential> = hub.fake.requests().iter().map(|r| r.credential.clone()).collect();
    assert_eq!(creds[0], Credential::AppJwt { app_id: hub.app.id });
    assert!(matches!(creds[2], Credential::Invalid(_)));
    assert_eq!(creds.last().unwrap(), &Credential::None);
}

#[tokio::test]
async fn installation_and_access_tokens() {
    let hub = Hub::start().await;
    let jwt = hub.fake.app_jwt(hub.app.id);
    let (s, inst) = hub.get("repos/acme/web/installation", &jwt).await;
    assert_eq!(s, 200);
    assert_eq!(inst["id"], hub.installation);
    assert_eq!(inst["account"]["login"], "acme");
    assert_eq!(
        hub.get("repos/ACME/Web/installation", &jwt).await.0,
        200,
        "names ignore case"
    );
    assert_eq!(hub.get("repos/acme/missing/installation", &jwt).await.0, 404);

    let path = format!("app/installations/{}/access_tokens", hub.installation);
    let (s, t) = hub
        .post(
            &path,
            &jwt,
            json!({"repositories": ["web"], "permissions": {"contents": "write", "pull_requests": "write"}}),
        )
        .await;
    assert_eq!(s, 201);
    let token = t["token"].as_str().unwrap();
    assert!(token.starts_with(&format!("ghs_{}_", hub.app.id)));
    assert!(token.len() >= 520, "{}", token.len());
    assert!(token.contains('.'));
    let expires = chrono::DateTime::parse_from_rfc3339(t["expires_at"].as_str().unwrap()).unwrap();
    let left = expires.timestamp() - chrono::Utc::now().timestamp();
    assert!((3590..=3600).contains(&left), "{left}");
    assert_eq!(
        t["permissions"],
        json!({"contents": "write", "pull_requests": "write"})
    );
    assert_eq!(t["repository_selection"], "selected");
    assert_eq!(t["repositories"][0]["full_name"], "acme/web");

    // The token reaches what it was scoped to and nothing else.
    let (s, list) = hub.get("installation/repositories", token).await;
    assert_eq!(s, 200);
    assert_eq!(list["total_count"], 1);
    assert_eq!(list["repositories"][0]["name"], "web");
    let (s, repo) = hub.get("repos/acme/web", token).await;
    assert_eq!(s, 200);
    assert_eq!(repo["default_branch"], "main");
    assert_eq!(repo["private"], true);
    assert_eq!(hub.get("repos/acme/api", token).await.0, 404);

    let (s, e) = hub.post(&path, &jwt, json!({"repositories": ["nope"]})).await;
    assert_eq!(s, 422);
    assert_eq!(
        e["message"],
        "There is at least one repository that does not exist or is not accessible to the parent installation."
    );
    let (s, _) = hub
        .post(&path, &jwt, json!({"permissions": {"administration": "write"}}))
        .await;
    assert_eq!(s, 422);
    let (s, _) = hub
        .post(&path, &jwt, json!({"permissions": {"contents": "admin"}}))
        .await;
    assert_eq!(s, 422);
    let (s, all) = hub.post(&path, &jwt, json!({})).await;
    assert_eq!(s, 201);
    assert_eq!(all["repository_selection"], "all");
    assert!(all.get("repositories").is_none());

    // Wrong kinds of credential.
    assert_eq!(hub.post(&path, token, json!({})).await.0, 401);
    assert_eq!(hub.get("repos/acme/web", &jwt).await.0, 403);
    let stranger = hub.fake.create_app("stranger");
    let other_jwt = hub.fake.app_jwt(stranger.id);
    assert_eq!(hub.post(&path, &other_jwt, json!({})).await.0, 404);

    // Expired tokens are bad credentials.
    assert!(hub.fake.expire_token(token));
    let (s, e) = hub.get("repos/acme/web", token).await;
    assert_eq!(s, 401);
    assert_eq!(e["message"], "Bad credentials");
}

#[tokio::test]
async fn user_agent_and_api_version_are_checked() {
    let hub = Hub::start().await;
    let token = hub.mint(&["web"], &[]);
    let bare = reqwest::Client::builder().no_proxy().build().unwrap();
    let r = bare
        .get(hub.api("repos/acme/web"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    assert!(r.text().await.unwrap().contains("User-Agent"));

    let r = hub
        .http
        .get(hub.api("repos/acme/web"))
        .bearer_auth(&token)
        .header("x-github-api-version", "2020-01-01")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    // Without the header the default version applies.
    let r = hub
        .http
        .get(hub.api("repos/acme/web"))
        .header("authorization", format!("token {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-github-api-version-selected"], "2022-11-28");
}

// ---- REST: pull requests --------------------------------------------------

#[tokio::test]
async fn pull_request_rules() {
    let hub = Hub::start().await;
    let token = hub.mint(&["web"], &[]);
    let feature = hub
        .fake
        .commit("acme", "web", "nanode/feature", &[("README.md", "Hi\n")], "Greet")
        .unwrap();
    let new =
        json!({"title": "Greet", "head": "nanode/feature", "base": "main", "body": "Body", "draft": true});
    let (s, pr) = hub.post("repos/acme/web/pulls", &token, new.clone()).await;
    assert_eq!(s, 201, "{pr}");
    assert_eq!(pr["number"], 1);
    assert_eq!(pr["state"], "open");
    assert_eq!(pr["draft"], true);
    assert_eq!(pr["head"]["ref"], "nanode/feature");
    assert_eq!(pr["head"]["sha"], feature);
    assert_eq!(pr["head"]["label"], "acme:nanode/feature");
    assert_eq!(pr["base"]["ref"], "main");
    assert_eq!(pr["user"]["login"], "nanode-test[bot]");
    let html = pr["html_url"].as_str().unwrap();
    assert!(html.ends_with("acme/web/pull/1"));

    // The same head again.
    let (s, e) = hub.post("repos/acme/web/pulls", &token, new.clone()).await;
    assert_eq!(s, 422);
    assert_eq!(e["message"], "Validation Failed");
    assert_eq!(
        e["errors"][0],
        json!({"resource": "PullRequest", "code": "custom", "message": "A pull request already exists for acme:nanode/feature."})
    );
    assert_eq!(
        e["documentation_url"],
        "https://docs.github.com/rest/pulls/pulls#create-a-pull-request"
    );
    let mut owner_head = new.clone();
    owner_head["head"] = json!("acme:nanode/feature");
    assert_eq!(hub.post("repos/acme/web/pulls", &token, owner_head).await.0, 422);

    // Head equal to base.
    let (s, e) = hub
        .post(
            "repos/acme/web/pulls",
            &token,
            json!({"title": "x", "head": "main", "base": "main"}),
        )
        .await;
    assert_eq!(s, 422);
    assert_eq!(e["errors"][0]["message"], "No commits between main and main");

    // A head with nothing the base lacks.
    hub.fake.create_branch("acme", "web", "same", "main").unwrap();
    let (s, e) = hub
        .post(
            "repos/acme/web/pulls",
            &token,
            json!({"title": "x", "head": "same", "base": "main"}),
        )
        .await;
    assert_eq!(s, 422);
    assert_eq!(e["errors"][0]["message"], "No commits between main and same");
    // A head behind the base is no better.
    hub.fake
        .commit("acme", "web", "main", &[("later.txt", "x\n")], "Main moves on")
        .unwrap();
    let (s, _) = hub
        .post(
            "repos/acme/web/pulls",
            &token,
            json!({"title": "x", "head": "same", "base": "main"}),
        )
        .await;
    assert_eq!(s, 422);
    let (s, e) = hub
        .post(
            "repos/acme/web/pulls",
            &token,
            json!({"title": "x", "head": "nanode/missing", "base": "main"}),
        )
        .await;
    assert_eq!(s, 422);
    assert_eq!(
        e["errors"][0],
        json!({"resource": "PullRequest", "field": "head", "code": "invalid"})
    );
    let (s, e) = hub
        .post(
            "repos/acme/web/pulls",
            &token,
            json!({"title": "x", "head": "nanode/feature", "base": "nope"}),
        )
        .await;
    assert_eq!(s, 422);
    assert_eq!(e["errors"][0]["field"], "base");
    let (s, e) = hub
        .post(
            "repos/acme/web/pulls",
            &token,
            json!({"head": "nanode/feature", "base": "main"}),
        )
        .await;
    assert_eq!(s, 422);
    assert_eq!(e["errors"][0]["code"], "missing_field");

    // Permissions and scope.
    let read_only = hub.mint(&["web"], &[("pull_requests", "read"), ("contents", "write")]);
    assert_eq!(
        hub.post("repos/acme/web/pulls", &read_only, new.clone()).await.0,
        403
    );
    let other = hub.mint(&["api"], &[]);
    assert_eq!(hub.post("repos/acme/web/pulls", &other, new.clone()).await.0, 404);

    // Listing with filters.
    let (s, list) = hub
        .get("repos/acme/web/pulls?head=acme:nanode/feature&state=open", &token)
        .await;
    assert_eq!(s, 200);
    assert_eq!(list.as_array().unwrap().len(), 1);
    let (_, list) = hub.get("repos/acme/web/pulls?head=acme:other", &token).await;
    assert!(list.as_array().unwrap().is_empty());
    let (_, list) = hub.get("repos/acme/web/pulls?head=other", &token).await;
    assert_eq!(
        list.as_array().unwrap().len(),
        1,
        "a head without owner is ignored"
    );
    let (_, list) = hub.get("repos/acme/web/pulls?state=closed", &token).await;
    assert!(list.as_array().unwrap().is_empty());
    assert_eq!(hub.get("repos/acme/web/pulls?state=bogus", &token).await.0, 422);
    assert_eq!(hub.get("repos/acme/web/pulls/1", &token).await.0, 200);
    assert_eq!(hub.get("repos/acme/web/pulls/9", &token).await.0, 404);

    // Once closed, a new one may be opened for the same head.
    assert!(hub.fake.close_pull_request("acme", "web", 1));
    let (_, list) = hub.get("repos/acme/web/pulls?state=closed", &token).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    let (s, pr2) = hub.post("repos/acme/web/pulls", &token, new).await;
    assert_eq!(s, 201);
    assert_eq!(pr2["number"], 2);

    let views = hub.fake.pull_requests("acme", "web");
    assert_eq!(views.len(), 2);
    assert_eq!(views[0].state, "closed");
    assert_eq!(views[1].head_ref, "nanode/feature");
    assert_eq!(views[1].head_sha, feature);
    assert_eq!(views[1].body.as_deref(), Some("Body"));
    assert!(views[1].draft);

    let posts: Vec<_> = hub
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.status == 201)
        .collect();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[0].body["title"], "Greet");
    assert!(matches!(
        posts[0].credential,
        Credential::InstallationToken { expired: false, .. }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_pushes_stream_without_a_length() {
    let hub = Hub::start().await;
    let token = hub.mint(&["web"], &[("contents", "write")]);
    let header = auth_header(&token);
    let dir = tempfile::tempdir().unwrap();
    let url = hub.fake.clone_url("acme", "web");
    git_ok(dir.path(), &["-c", &header, "clone", &url, "a"]);
    let a = dir.path().join("a");
    // Incompressible data past git's 1 MiB post buffer: a chunked body.
    let blob: String = (0..120_000)
        .map(|_| uuid::Uuid::new_v4().simple().to_string())
        .collect();
    std::fs::write(a.join("big.txt"), &blob).unwrap();
    git_ok(&a, &["checkout", "-b", "big"]);
    git_ok(&a, &["add", "big.txt"]);
    git_ok(&a, &["commit", "-qm", "big"]);
    git_ok(&a, &["-c", &header, "push", "origin", "big"]);
    assert_eq!(
        hub.fake.file_at("acme", "web", "big", "big.txt").unwrap().len(),
        blob.len()
    );
    assert!(
        hub.fake
            .requests()
            .iter()
            .any(|r| r.path.ends_with("git-receive-pack")
                && r.header("transfer-encoding") == Some("chunked")
                && r.status == 200)
    );
}
