//! A fake of GitHub for a GitHub App: the REST calls Nanode makes and git
//! smart HTTP, on two local listeners.
//!
//! - **REST** at [`FakeGitHub::api_url`] (what `GITHUB_API_URL` should be):
//!   `GET /app`, `GET /repos/{owner}/{repo}/installation`,
//!   `POST /app/installations/{id}/access_tokens` (App JWT);
//!   `GET /installation/repositories`, `GET /repos/{owner}/{repo}`,
//!   `POST` and `GET /repos/{owner}/{repo}/pulls` (installation token).
//!   GitHub's shapes, statuses and error bodies
//!   (`{"message", "documentation_url", "status"}`); a `User-Agent` is
//!   required and `X-GitHub-Api-Version`, when sent, must be supported.
//! - **Git** at [`FakeGitHub::git_url`] (what `GITHUB_GIT_URL` should be):
//!   `{git_url}{owner}/{repo}.git/info/refs`, `git-upload-pack`,
//!   `git-receive-pack`, served by the real `git http-backend` over bare
//!   repositories in a temporary directory. Basic authentication,
//!   `x-access-token:<installation token>`. Protocol v2 and gzip request
//!   bodies pass straight to `git http-backend`, which handles both.
//!
//! **App JWTs** are RS256 and checked against the App's public key: `iss`
//! (the App id or client id), `iat` not in the future, `exp` in the future
//! and at most 10 minutes ahead of now and of `iat`.
//!
//! **Installation tokens** look like GitHub's stateless ones (`ghs_`, the
//! App id, a dotted body, at least 520 characters) and are opaque. Every
//! call checks them: expiry (401 `Bad credentials`), the repositories they
//! were scoped to (others are 404), and the permission the operation needs
//! (403 `Resource not accessible by integration`; for git, `contents` read
//! to fetch and write to push).
//!
//! Git refusals follow GitHub rather than a blanket 401: no, malformed,
//! unknown or expired credentials get 401 with
//! `WWW-Authenticate: Basic realm="GitHub"`; a valid token for another
//! repository gets 404 (`Repository not found.`); a token without the
//! permission gets 403 (`Write access to repository not granted.` for a
//! push).
//!
//! Every request on both listeners is recorded with the credential it
//! used ([`Credential`]).
//!
//! **Users and linking** (`users`): GitHub users ([`FakeGitHub::create_user`])
//! with a browser session a test sends as a cookie; the App's install page
//! and authorise page on the git listener (it stands for
//! `https://github.com`), which redirect at once to the App's callback URL
//! with a `code`; the code exchange `POST /login/oauth/access_token`;
//! `GET /user`, `GET /user/installations`,
//! `GET /user/installations/{id}/repositories` with the user's token; and
//! `GET /repos/{owner}/{repo}/collaborators/{username}/permission` with an
//! installation token. A user's role on a repository is what a test sets
//! ([`FakeGitHub::set_role`]); the owner account's user is admin.
//!
//! **CI and webhooks** (`ci`): a CI a test scripts per branch
//! ([`FakeGitHub::script_ci`]) that runs when a push moves the branch (or
//! on [`FakeGitHub::run_ci`]); the run's jobs and logs routes; and webhook
//! deliveries signed with the App's webhook secret, including the same
//! delivery again and one with a bad signature.
//!
//! Where the fake guessed, the code says "Guess:".

mod ci;
mod git;
mod rest;
mod users;

pub use ci::{CiJob, CiScript, DeliveryInfo, RunInfo, RunOrigin, signature_256};
pub use users::{SESSION_COOKIE, UserInfo};

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::http::{HeaderMap, Method, Uri};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use url::Url;

use crate::http::{lock, path_and_query, recorded_header, recorded_headers};
use crate::keys::{RsaKey, b64url, random_hex};
use crate::serve::{Served, bind, serve_listener};

/// API versions GitHub supports today.
pub const API_VERSIONS: &[&str] = &["2022-11-28", "2026-03-10"];

/// Where GitHub's error bodies point.
pub const DOCS_URL: &str = "https://docs.github.com/rest";

/// How the fake behaves.
#[derive(Debug, Clone)]
pub struct FakeGitHubConfig {
    /// Where the REST API listens; port 0 picks a free port.
    pub api_addr: SocketAddr,
    /// Where git listens; port 0 picks a free port.
    pub git_addr: SocketAddr,
    /// Where bare repositories live; a temporary directory when `None`.
    pub root: Option<PathBuf>,
    /// Lifetime of installation tokens (GitHub: one hour).
    pub token_ttl: Duration,
    /// The `git` executable.
    pub git_bin: PathBuf,
}

impl Default for FakeGitHubConfig {
    fn default() -> Self {
        Self {
            api_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            git_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            root: None,
            token_ttl: Duration::from_secs(3600),
            git_bin: PathBuf::from("git"),
        }
    }
}

/// Why the fake could not start, or a helper failed.
#[derive(Debug, thiserror::Error)]
pub enum FakeError {
    /// Binding, directories, running git.
    #[error("fake GitHub: {0}")]
    Io(#[from] std::io::Error),
    /// A URL that does not parse.
    #[error("fake GitHub built a bad URL: {0}")]
    Url(#[from] url::ParseError),
    /// A git command failed.
    #[error("fake GitHub: git {args} failed: {stderr}")]
    Git {
        /// The arguments.
        args: String,
        /// What git said.
        stderr: String,
    },
    /// A helper named something that does not exist.
    #[error("fake GitHub: {0}")]
    NotFound(String),
}

/// A GitHub App, as [`FakeGitHub::create_app`] returns it.
#[derive(Clone)]
pub struct AppInfo {
    /// The App id (`GITHUB_APP_ID`).
    pub id: u64,
    /// The client id (`GITHUB_APP_CLIENT_ID`), also accepted as `iss`.
    pub client_id: String,
    /// The slug (`GITHUB_APP_SLUG`).
    pub slug: String,
    /// The private key, PKCS#1 PEM as GitHub hands it out
    /// (`GITHUB_APP_PRIVATE_KEY`).
    pub private_key_pem: String,
    /// The OAuth client secret (`GITHUB_APP_CLIENT_SECRET`), made at run
    /// time.
    pub client_secret: String,
}

impl std::fmt::Debug for AppInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppInfo")
            .field("id", &self.id)
            .field("client_id", &self.client_id)
            .field("slug", &self.slug)
            .finish_non_exhaustive()
    }
}

/// A repository, as [`FakeGitHub::create_repo`] returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoInfo {
    /// The numeric id.
    pub id: u64,
    /// The owner, as created.
    pub owner: String,
    /// The name, as created.
    pub name: String,
    /// The default branch.
    pub default_branch: String,
}

impl RepoInfo {
    /// `owner/name`.
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

/// A commit in a fake repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    /// Its sha.
    pub sha: String,
    /// Its parents' shas.
    pub parents: Vec<String>,
    /// The full message.
    pub message: String,
    /// `Name <email>` of the author.
    pub author: String,
    /// Paths changed against the first parent (all paths for a root commit).
    pub changed_paths: Vec<String>,
}

/// A pull request in the fake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestView {
    /// Its number in the repository.
    pub number: u64,
    /// `open` or `closed`.
    pub state: String,
    /// The title.
    pub title: String,
    /// The body.
    pub body: Option<String>,
    /// The head branch.
    pub head_ref: String,
    /// The base branch.
    pub base_ref: String,
    /// The head sha when it was opened.
    pub head_sha: String,
    /// Whether it is a draft.
    pub draft: bool,
    /// Its `html_url`.
    pub html_url: String,
    /// Who opened it (`<slug>[bot]` for an App).
    pub user: String,
}

/// The credential a request carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credential {
    /// None.
    None,
    /// A valid App JWT for this App.
    AppJwt {
        /// The App.
        app_id: u64,
    },
    /// A known installation token (valid or expired: see the status).
    InstallationToken {
        /// The installation it belongs to.
        installation_id: u64,
        /// Whether it had expired.
        expired: bool,
    },
    /// A known user access token of a GitHub App (`ghu_`).
    UserToken {
        /// The user it acts for.
        user_id: u64,
        /// Whether it had expired.
        expired: bool,
    },
    /// A browser session cookie of a user.
    Session {
        /// The user.
        user_id: u64,
    },
    /// Something that is neither: a bad JWT, an unknown token, a malformed
    /// header. The reason is the fake's own words.
    Invalid(String),
}

/// Which listener a request reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// REST.
    Api,
    /// Git smart HTTP.
    Git,
    /// The web pages and the OAuth routes on the git listener.
    Web,
    /// The short-lived log download URLs on the REST listener.
    Logs,
}

/// One request as the fake received it.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    /// Order of arrival across both listeners, from 1.
    pub seq: u64,
    /// The listener.
    pub surface: Surface,
    /// The method.
    pub method: String,
    /// Path and query.
    pub path: String,
    /// Every header, names lowercase.
    pub headers: Vec<(String, String)>,
    /// The credential.
    pub credential: Credential,
    /// For Basic authentication, the user name.
    pub basic_user: Option<String>,
    /// The status answered.
    pub status: u16,
    /// REST: the body as JSON (`Null` when none). Git: `Null`.
    pub body: Value,
}

impl RecordedRequest {
    /// A request on `surface` as it came, with nothing yet of what the fake
    /// made of it: no credential, status 0, no body.
    pub(crate) fn received(surface: Surface, method: &Method, uri: &Uri, headers: &HeaderMap) -> Self {
        Self {
            seq: 0,
            surface,
            method: method.to_string(),
            path: path_and_query(uri),
            headers: recorded_headers(headers),
            credential: Credential::None,
            basic_user: None,
            status: 0,
            body: Value::Null,
        }
    }

    /// The first value of a header (name in any case).
    pub fn header(&self, name: &str) -> Option<&str> {
        recorded_header(&self.headers, name)
    }
}

/// A permission level, ordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Level {
    Read,
    Write,
    Admin,
}

impl Level {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }
}

/// Repository permissions GitHub Apps can hold. Guess: the full list is
/// longer; these are the ones a Nanode App could ask for.
pub(crate) const KNOWN_PERMISSIONS: &[&str] = &[
    "actions",
    "administration",
    "checks",
    "contents",
    "deployments",
    "issues",
    "metadata",
    "pull_requests",
    "statuses",
    "workflows",
];

pub(crate) struct App {
    pub id: u64,
    pub client_id: String,
    pub client_secret: String,
    pub slug: String,
    pub key: RsaKey,
    /// The first callback URL.
    pub callback_url: Option<String>,
    /// Webhook URL and secret.
    pub webhook: Option<(String, String)>,
}

pub(crate) struct Installation {
    pub id: u64,
    pub app_id: u64,
    pub account: String,
    /// `None`: every repository of the account.
    pub repos: Option<Vec<u64>>,
    pub permissions: BTreeMap<String, String>,
    pub created_at: DateTime<Utc>,
}

pub(crate) struct Repo {
    pub id: u64,
    pub owner: String,
    pub name: String,
    pub default_branch: String,
    pub path: PathBuf,
}

pub(crate) struct Token {
    pub installation_id: u64,
    /// `None`: whatever the installation can reach.
    pub repos: Option<Vec<u64>>,
    pub permissions: BTreeMap<String, String>,
    pub expires_at: DateTime<Utc>,
}

pub(crate) struct Pull {
    pub repo_id: u64,
    pub number: u64,
    pub id: u64,
    pub state: String,
    pub title: String,
    pub body: Option<String>,
    pub head_ref: String,
    pub base_ref: String,
    pub head_sha: String,
    pub draft: bool,
    pub user: String,
    pub created_at: DateTime<Utc>,
}

pub(crate) struct World {
    pub apps: Vec<App>,
    pub installations: Vec<Installation>,
    pub repos: Vec<Repo>,
    pub tokens: BTreeMap<String, Token>,
    pub pulls: Vec<Pull>,
    pub requests: Vec<RecordedRequest>,
    pub next_id: u64,
    pub users: Vec<users::User>,
    /// `(repo id, user id)` to role (`admin`, `maintain`, `write`,
    /// `triage`, `read`).
    pub roles: BTreeMap<(u64, u64), String>,
    pub codes: BTreeMap<String, users::OAuthCode>,
    pub user_tokens: BTreeMap<String, users::UserToken>,
    pub ci_scripts: Vec<ci::Script>,
    pub runs: Vec<ci::Run>,
    pub log_urls: BTreeMap<String, (u64, DateTime<Utc>)>,
    pub deliveries: Vec<ci::Delivery>,
}

impl World {
    pub fn next(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn repo(&self, owner: &str, name: &str) -> Option<&Repo> {
        self.repos
            .iter()
            .find(|r| r.owner.eq_ignore_ascii_case(owner) && r.name.eq_ignore_ascii_case(name))
    }

    /// The repositories an installation can reach now.
    pub fn installation_repos(&self, inst: &Installation) -> Vec<u64> {
        match &inst.repos {
            Some(ids) => ids.clone(),
            None => self
                .repos
                .iter()
                .filter(|r| r.owner.eq_ignore_ascii_case(&inst.account))
                .map(|r| r.id)
                .collect(),
        }
    }

    /// The repositories a token can reach now.
    pub fn token_repos(&self, token: &Token) -> Vec<u64> {
        let Some(inst) = self.installations.iter().find(|i| i.id == token.installation_id) else {
            return Vec::new();
        };
        let reach = self.installation_repos(inst);
        match &token.repos {
            Some(ids) => ids.iter().copied().filter(|id| reach.contains(id)).collect(),
            None => reach,
        }
    }

    pub fn record(&mut self, mut r: RecordedRequest) {
        r.seq = self.requests.len() as u64 + 1;
        self.requests.push(r);
    }
}

/// Whether `perms` grants `name` at `level` or above. `metadata: read` is
/// always granted.
pub(crate) fn grants(perms: &BTreeMap<String, String>, name: &str, level: Level) -> bool {
    if name == "metadata" && level == Level::Read {
        return true;
    }
    perms
        .get(name)
        .and_then(|l| Level::parse(l))
        .is_some_and(|l| l >= level)
}

pub(crate) struct Shared {
    pub cfg: FakeGitHubConfig,
    pub root: PathBuf,
    pub api_url: Url,
    pub git_url: Url,
    pub world: Mutex<World>,
    /// Sends webhook deliveries.
    pub hooks: reqwest::Client,
    /// Pushes and deliveries still being handled in the background.
    pub pending: std::sync::atomic::AtomicUsize,
}

impl Shared {
    pub fn world(&self) -> MutexGuard<'_, World> {
        lock(&self.world)
    }
}

/// A running fake GitHub.
pub struct FakeGitHub {
    shared: Arc<Shared>,
    api: Served,
    git: Served,
    _tmp: Option<tempfile::TempDir>,
}

impl std::fmt::Debug for FakeGitHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeGitHub")
            .field("api_url", &self.shared.api_url.as_str())
            .field("git_url", &self.shared.git_url.as_str())
            .finish_non_exhaustive()
    }
}

/// Runs git with a clean configuration; returns stdout.
pub(crate) fn run_git(
    git: &Path,
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    stdin: Option<&[u8]>,
) -> Result<String, FakeError> {
    use std::io::Write;
    let mut cmd = Command::new(git);
    cmd.args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Fake GitHub")
        .env("GIT_AUTHOR_EMAIL", "fake@github.invalid")
        .env("GIT_COMMITTER_NAME", "Fake GitHub")
        .env("GIT_COMMITTER_EMAIL", "fake@github.invalid")
        .envs(env.iter().copied())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    if let (Some(data), Some(mut si)) = (stdin, child.stdin.take()) {
        si.write_all(data)?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(FakeError::Git {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .trim_end_matches('\n')
        .to_owned())
}

/// A fresh opaque installation token in GitHub's stateless shape.
pub(crate) fn new_token(app_id: u64) -> String {
    let header = b64url(br#"{"alg":"HS256","typ":"JWT"}"#);
    let body = b64url(
        json!({"iid": random_hex(8), "n": random_hex(360), "v": 1})
            .to_string()
            .as_bytes(),
    );
    format!(
        "ghs_{app_id}_{header}.{body}.{}",
        b64url(random_hex(32).as_bytes())
    )
}

impl FakeGitHub {
    /// Starts both listeners.
    pub async fn start(cfg: FakeGitHubConfig) -> Result<Self, FakeError> {
        let (tmp, root) = match &cfg.root {
            Some(r) => {
                std::fs::create_dir_all(r)?;
                (None, r.clone())
            }
            None => {
                let t = tempfile::Builder::new().prefix("fake-github-").tempdir()?;
                let p = t.path().to_path_buf();
                (Some(t), p)
            }
        };
        std::fs::create_dir_all(root.join("home"))?;
        let (api_listener, api_url) = bind(cfg.api_addr).await?;
        let (git_listener, git_url) = bind(cfg.git_addr).await?;
        let shared = Arc::new(Shared {
            cfg,
            root,
            api_url: api_url.clone(),
            git_url: git_url.clone(),
            world: Mutex::new(World {
                apps: Vec::new(),
                installations: Vec::new(),
                repos: Vec::new(),
                tokens: BTreeMap::new(),
                pulls: Vec::new(),
                requests: Vec::new(),
                next_id: 1000,
                users: Vec::new(),
                roles: BTreeMap::new(),
                codes: BTreeMap::new(),
                user_tokens: BTreeMap::new(),
                ci_scripts: Vec::new(),
                runs: Vec::new(),
                log_urls: BTreeMap::new(),
                deliveries: Vec::new(),
            }),
            hooks: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(ci::DELIVERY_TIMEOUT)
                .build()
                .map_err(std::io::Error::other)?,
            pending: std::sync::atomic::AtomicUsize::new(0),
        });
        let api = serve_listener(rest::router(shared.clone()), api_listener)?;
        let git = serve_listener(git::router(shared.clone()), git_listener)?;
        tracing::info!(api = %api_url, git = %git_url, "fake github listening");
        Ok(Self {
            shared,
            api,
            git,
            _tmp: tmp,
        })
    }

    /// `http://127.0.0.1:<port>/` of the REST API (`GITHUB_API_URL`).
    pub fn api_url(&self) -> &Url {
        &self.shared.api_url
    }

    /// `http://127.0.0.1:<port>/` of git (`GITHUB_GIT_URL`).
    pub fn git_url(&self) -> &Url {
        &self.shared.git_url
    }

    /// `{git_url}{owner}/{name}.git`.
    pub fn clone_url(&self, owner: &str, name: &str) -> String {
        format!("{}{owner}/{name}.git", self.shared.git_url)
    }

    /// The same with `x-access-token:<token>@` in it, for a git client.
    pub fn clone_url_with_token(&self, owner: &str, name: &str, token: &str) -> String {
        let mut u = self.shared.git_url.clone();
        let _ = u.set_username("x-access-token");
        let _ = u.set_password(Some(token));
        format!("{u}{owner}/{name}.git")
    }

    /// Creates an App with a fresh RSA key.
    pub fn create_app(&self, slug: &str) -> AppInfo {
        let key = RsaKey::generate();
        let mut w = self.shared.world();
        let id = w.next();
        let info = AppInfo {
            id,
            client_id: format!("Iv23fake{}", random_hex(12)),
            slug: slug.to_owned(),
            private_key_pem: key.private_pem(),
            client_secret: random_hex(20),
        };
        w.apps.push(App {
            id,
            client_id: info.client_id.clone(),
            client_secret: info.client_secret.clone(),
            slug: slug.to_owned(),
            key,
            callback_url: None,
            webhook: None,
        });
        info
    }

    /// Sets the App's (first) callback URL, where the install and
    /// authorise pages send the browser.
    pub fn set_callback_url(&self, app_id: u64, url: &str) {
        if let Some(app) = self.shared.world().apps.iter_mut().find(|a| a.id == app_id) {
            app.callback_url = Some(url.to_owned());
        }
    }

    /// Sets the App's webhook URL and secret; deliveries go there from now
    /// on.
    pub fn set_webhook(&self, app_id: u64, url: &str, secret: &str) {
        if let Some(app) = self.shared.world().apps.iter_mut().find(|a| a.id == app_id) {
            app.webhook = Some((url.to_owned(), secret.to_owned()));
        }
    }

    /// A valid App JWT for `app_id` (`iat` 60 s ago, `exp` in 9 minutes).
    pub fn app_jwt(&self, app_id: u64) -> String {
        let w = self.shared.world();
        let app = w.apps.iter().find(|a| a.id == app_id).expect("app exists");
        let now = Utc::now().timestamp();
        let claims = json!({"iat": now - 60, "exp": now + 540, "iss": app_id.to_string()});
        jsonwebtoken::encode(
            &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256),
            &claims,
            &app.key.encoding_key(),
        )
        .expect("app jwt signs")
    }

    /// Installs `app_id` on `account`, for the named repositories (`None`:
    /// all of the account's, now and later) with these permissions
    /// (`[("contents", "write"), …]`). Returns the installation id.
    pub fn create_installation(
        &self,
        app_id: u64,
        account: &str,
        repos: Option<&[&str]>,
        permissions: &[(&str, &str)],
    ) -> Result<u64, FakeError> {
        let mut w = self.shared.world();
        if !w.apps.iter().any(|a| a.id == app_id) {
            return Err(FakeError::NotFound(format!("app {app_id}")));
        }
        let repo_ids = match repos {
            None => None,
            Some(names) => Some(
                names
                    .iter()
                    .map(|n| {
                        w.repo(account, n)
                            .map(|r| r.id)
                            .ok_or_else(|| FakeError::NotFound(format!("repository {account}/{n}")))
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
        };
        let id = w.next();
        w.installations.push(Installation {
            id,
            app_id,
            account: account.to_owned(),
            repos: repo_ids,
            permissions: permissions
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            created_at: Utc::now(),
        });
        Ok(id)
    }

    /// Creates a bare repository whose default branch holds one commit with
    /// `files` (`[(path, contents)]`).
    pub fn create_repo(
        &self,
        owner: &str,
        name: &str,
        default_branch: &str,
        files: &[(&str, &str)],
    ) -> Result<RepoInfo, FakeError> {
        if self.shared.world().repo(owner, name).is_some() {
            return Err(FakeError::NotFound(format!("{owner}/{name} exists already")));
        }
        let path = self
            .shared
            .root
            .join("repos")
            .join(owner)
            .join(format!("{name}.git"));
        std::fs::create_dir_all(&path)?;
        let git = &self.shared.cfg.git_bin;
        run_git(git, &path, &["init", "--bare", "--quiet"], &[], None)?;
        run_git(
            git,
            &path,
            &["symbolic-ref", "HEAD", &format!("refs/heads/{default_branch}")],
            &[],
            None,
        )?;
        run_git(git, &path, &["config", "http.receivepack", "true"], &[], None)?;
        run_git(git, &path, &["config", "http.uploadpack", "true"], &[], None)?;
        // GitHub accepts any object a client sends that the pack holds.
        run_git(git, &path, &["config", "receive.fsckObjects", "false"], &[], None)?;
        commit_files(git, &path, default_branch, None, files, "Initial commit")?;
        let mut w = self.shared.world();
        let id = w.next();
        w.repos.push(Repo {
            id,
            owner: owner.to_owned(),
            name: name.to_owned(),
            default_branch: default_branch.to_owned(),
            path,
        });
        Ok(RepoInfo {
            id,
            owner: owner.to_owned(),
            name: name.to_owned(),
            default_branch: default_branch.to_owned(),
        })
    }

    fn repo_path(&self, owner: &str, name: &str) -> Result<PathBuf, FakeError> {
        self.shared
            .world()
            .repo(owner, name)
            .map(|r| r.path.clone())
            .ok_or_else(|| FakeError::NotFound(format!("repository {owner}/{name}")))
    }

    /// The bare repository's directory.
    pub fn bare_repo_path(&self, owner: &str, name: &str) -> Option<PathBuf> {
        self.repo_path(owner, name).ok()
    }

    /// Adds a commit with `files` on `branch` (made from the default
    /// branch's head when missing). Returns its sha.
    pub fn commit(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
        files: &[(&str, &str)],
        message: &str,
    ) -> Result<String, FakeError> {
        let path = self.repo_path(owner, name)?;
        let parent = match self.branch_head(owner, name, branch) {
            Some(h) => h,
            None => {
                let default = self
                    .shared
                    .world()
                    .repo(owner, name)
                    .map(|r| r.default_branch.clone())
                    .unwrap_or_default();
                self.branch_head(owner, name, &default)
                    .ok_or_else(|| FakeError::NotFound(format!("branch {default}")))?
            }
        };
        commit_files(
            &self.shared.cfg.git_bin,
            &path,
            branch,
            Some(&parent),
            files,
            message,
        )
    }

    /// Points a new or existing branch at `from` (a branch or sha);
    /// returns the sha.
    pub fn create_branch(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
        from: &str,
    ) -> Result<String, FakeError> {
        let path = self.repo_path(owner, name)?;
        let git = &self.shared.cfg.git_bin;
        let sha = run_git(
            git,
            &path,
            &["rev-parse", "--verify", &format!("{from}^{{commit}}")],
            &[],
            None,
        )?;
        run_git(
            git,
            &path,
            &["update-ref", &format!("refs/heads/{branch}"), &sha],
            &[],
            None,
        )?;
        Ok(sha)
    }

    /// The sha a branch points at.
    pub fn branch_head(&self, owner: &str, name: &str, branch: &str) -> Option<String> {
        let path = self.repo_path(owner, name).ok()?;
        run_git(
            &self.shared.cfg.git_bin,
            &path,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}^{{commit}}"),
            ],
            &[],
            None,
        )
        .ok()
        .filter(|s| !s.is_empty())
    }

    /// Every branch, sorted.
    pub fn branches(&self, owner: &str, name: &str) -> Vec<String> {
        let Ok(path) = self.repo_path(owner, name) else {
            return Vec::new();
        };
        run_git(
            &self.shared.cfg.git_bin,
            &path,
            &["for-each-ref", "--format=%(refname:strip=2)", "refs/heads/"],
            &[],
            None,
        )
        .map(|s| s.lines().map(str::to_owned).collect())
        .unwrap_or_default()
    }

    /// A file's bytes at a ref (branch, tag or sha).
    pub fn file_bytes_at(&self, owner: &str, name: &str, git_ref: &str, file: &str) -> Option<Vec<u8>> {
        let path = self.repo_path(owner, name).ok()?;
        let out = Command::new(&self.shared.cfg.git_bin)
            .args(["cat-file", "blob", &format!("{git_ref}:{file}")])
            .current_dir(&path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status.success().then_some(out.stdout)
    }

    /// A file's text at a ref (lossy UTF-8).
    pub fn file_at(&self, owner: &str, name: &str, git_ref: &str, file: &str) -> Option<String> {
        self.file_bytes_at(owner, name, git_ref, file)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    /// A commit's details.
    pub fn commit_info(&self, owner: &str, name: &str, rev: &str) -> Option<CommitInfo> {
        let path = self.repo_path(owner, name).ok()?;
        let git = &self.shared.cfg.git_bin;
        let raw = run_git(
            git,
            &path,
            &[
                "show",
                "-s",
                "--format=%H%n%P%n%an <%ae>%n%B",
                &format!("{rev}^{{commit}}"),
            ],
            &[],
            None,
        )
        .ok()?;
        let mut lines = raw.splitn(4, '\n');
        let sha = lines.next()?.to_owned();
        let parents: Vec<String> = lines.next()?.split_whitespace().map(str::to_owned).collect();
        let author = lines.next()?.to_owned();
        let message = lines.next().unwrap_or_default().trim_end().to_owned();
        let changed = match parents.first() {
            Some(p) => run_git(git, &path, &["diff", "--name-only", p, &sha], &[], None).ok()?,
            None => run_git(git, &path, &["ls-tree", "-r", "--name-only", &sha], &[], None).ok()?,
        };
        Some(CommitInfo {
            sha,
            parents,
            message,
            author,
            changed_paths: changed.lines().map(str::to_owned).collect(),
        })
    }

    /// A token straight from the fake, as `access_tokens` would issue it:
    /// scoped to `repos` (`None`: all the installation reaches) with
    /// `permissions` (empty: the installation's).
    pub fn mint_installation_token(
        &self,
        installation_id: u64,
        repos: Option<&[&str]>,
        permissions: &[(&str, &str)],
    ) -> Result<String, FakeError> {
        let mut w = self.shared.world();
        let inst = w
            .installations
            .iter()
            .find(|i| i.id == installation_id)
            .ok_or_else(|| FakeError::NotFound(format!("installation {installation_id}")))?;
        let app_id = inst.app_id;
        let account = inst.account.clone();
        let mut perms: BTreeMap<String, String> = permissions
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        if perms.is_empty() {
            perms = inst.permissions.clone();
        }
        let repo_ids = match repos {
            None => None,
            Some(names) => Some(
                names
                    .iter()
                    .map(|n| {
                        w.repo(&account, n)
                            .map(|r| r.id)
                            .ok_or_else(|| FakeError::NotFound(format!("repository {account}/{n}")))
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
        };
        let token = new_token(app_id);
        let ttl = chrono::Duration::from_std(self.shared.cfg.token_ttl).unwrap_or(chrono::Duration::hours(1));
        w.tokens.insert(
            token.clone(),
            Token {
                installation_id,
                repos: repo_ids,
                permissions: perms,
                expires_at: Utc::now() + ttl,
            },
        );
        Ok(token)
    }

    /// Makes a token expire now. False when unknown.
    pub fn expire_token(&self, token: &str) -> bool {
        let mut w = self.shared.world();
        match w.tokens.get_mut(token) {
            Some(t) => {
                t.expires_at = Utc::now() - chrono::Duration::seconds(1);
                true
            }
            None => false,
        }
    }

    /// Every token issued so far (from REST or [`Self::mint_installation_token`]).
    pub fn issued_tokens(&self) -> Vec<String> {
        self.shared.world().tokens.keys().cloned().collect()
    }

    /// The pull requests of a repository, by number.
    pub fn pull_requests(&self, owner: &str, name: &str) -> Vec<PullRequestView> {
        let w = self.shared.world();
        let Some(repo) = w.repo(owner, name) else {
            return Vec::new();
        };
        w.pulls
            .iter()
            .filter(|p| p.repo_id == repo.id)
            .map(|p| PullRequestView {
                number: p.number,
                state: p.state.clone(),
                title: p.title.clone(),
                body: p.body.clone(),
                head_ref: p.head_ref.clone(),
                base_ref: p.base_ref.clone(),
                head_sha: p.head_sha.clone(),
                draft: p.draft,
                html_url: rest::pull_html_url(&self.shared, repo, p.number),
                user: p.user.clone(),
            })
            .collect()
    }

    /// Closes a pull request. False when unknown. When it was open,
    /// `pull_request` `closed` is sent in the background (see
    /// [`Self::settle`]).
    pub fn close_pull_request(&self, owner: &str, name: &str, number: u64) -> bool {
        let (repo_id, was_open) = {
            let mut w = self.shared.world();
            let Some(repo_id) = w.repo(owner, name).map(|r| r.id) else {
                return false;
            };
            match w
                .pulls
                .iter_mut()
                .find(|p| p.repo_id == repo_id && p.number == number)
            {
                Some(p) => {
                    let was_open = p.state == "open";
                    p.state = "closed".to_owned();
                    (repo_id, was_open)
                }
                None => return false,
            }
        };
        if was_open {
            ci::pull_closed(&self.shared, repo_id, number);
        }
        true
    }

    /// Every request so far on both listeners, in order.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.shared.world().requests.clone()
    }

    /// Stops both listeners.
    pub async fn shutdown(self) {
        self.api.shutdown().await;
        self.git.shutdown().await;
    }
}

/// Writes `files` over `parent`'s tree (or an empty one) as a commit on
/// `branch`, with plumbing only, so no working tree is needed.
fn commit_files(
    git: &Path,
    bare: &Path,
    branch: &str,
    parent: Option<&str>,
    files: &[(&str, &str)],
    message: &str,
) -> Result<String, FakeError> {
    let index = tempfile::Builder::new().prefix("fake-github-index-").tempdir()?;
    let index_file = index.path().join("index");
    let index_str = index_file.to_string_lossy().into_owned();
    let env = [("GIT_INDEX_FILE", index_str.as_str())];
    match parent {
        Some(p) => run_git(git, bare, &["read-tree", p], &env, None)?,
        None => run_git(git, bare, &["read-tree", "--empty"], &env, None)?,
    };
    for (path, contents) in files {
        let blob = run_git(
            git,
            bare,
            &["hash-object", "-w", "--stdin"],
            &env,
            Some(contents.as_bytes()),
        )?;
        run_git(
            git,
            bare,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("100644,{blob},{path}"),
            ],
            &env,
            None,
        )?;
    }
    let tree = run_git(git, bare, &["write-tree"], &env, None)?;
    let mut args = vec!["commit-tree", tree.as_str(), "-m", message];
    if let Some(p) = parent {
        args.extend(["-p", p]);
    }
    let sha = run_git(git, bare, &args, &env, None)?;
    let reference = format!("refs/heads/{branch}");
    run_git(
        git,
        bare,
        &["update-ref", reference.as_str(), sha.as_str()],
        &env,
        None,
    )?;
    Ok(sha)
}
