//! The GitHub client against a small in-test GitHub. The App's RSA key is
//! made at run time with the `openssl` binary.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use chrono::Utc;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use serde_json::{Value, json};

use super::*;
use crate::config::GitHubAppConfig;
use crate::model_proxy::test_support::{client, serve};
use nanode_proto::Secret;

const API_VERSION: &str = "2026-03-10";

struct Keys {
    pkcs8: String,
    pkcs1: String,
    public: String,
}

fn openssl(dir: &Path, args: &[&str]) {
    let out = Command::new("openssl")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run openssl");
    assert!(
        out.status.success(),
        "openssl {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn keys() -> Keys {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    openssl(
        d,
        &[
            "genpkey",
            "-algorithm",
            "RSA",
            "-pkeyopt",
            "rsa_keygen_bits:2048",
            "-out",
            "k8.pem",
        ],
    );
    openssl(d, &["pkey", "-in", "k8.pem", "-traditional", "-out", "k1.pem"]);
    openssl(d, &["pkey", "-in", "k8.pem", "-pubout", "-out", "pub.pem"]);
    let read = |f: &str| std::fs::read_to_string(d.join(f)).unwrap();
    Keys {
        pkcs8: read("k8.pem"),
        pkcs1: read("k1.pem"),
        public: read("pub.pem"),
    }
}

#[derive(Default)]
struct Fake {
    public_key: String,
    issuer: String,
    /// Repositories with an installation: lower-case full name to default branch.
    repos: HashMap<String, String>,
    /// Minted tokens, with the repositories they are scoped to.
    tokens: Vec<(String, Vec<String>)>,
    mint_bodies: Vec<Value>,
    /// Seconds a minted token lives.
    token_life_secs: i64,
    repo_reads: usize,
    /// Open pull requests: (head, base, number).
    pulls: Vec<(String, String, u64)>,
    /// Every request: method, path, and whether it carried the API version.
    log: Vec<(String, String, bool)>,
    /// Answer the next repository read with 401, as for a revoked token.
    revoke_next: bool,
    /// Where "Download job logs" redirects to; 404 without.
    log_location: Option<String>,
}

type Shared = Arc<Mutex<Fake>>;

fn check_jwt(fake: &Fake, headers: &HeaderMap) -> bool {
    let Some(token) = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    else {
        return false;
    };
    let key = DecodingKey::from_rsa_pem(fake.public_key.as_bytes()).unwrap();
    let mut v = Validation::new(Algorithm::RS256);
    v.set_issuer(&[&fake.issuer]);
    v.set_required_spec_claims(&["exp", "iat", "iss"]);
    #[derive(Deserialize)]
    struct C {
        iat: i64,
        exp: i64,
    }
    match jsonwebtoken::decode::<C>(token, &key, &v) {
        Ok(d) => d.claims.exp - d.claims.iat <= 600 && d.claims.iat <= Utc::now().timestamp(),
        Err(_) => false,
    }
}

fn token_scope<'a>(fake: &'a Fake, headers: &HeaderMap) -> Option<&'a Vec<String>> {
    let token = headers
        .get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?;
    fake.tokens
        .iter()
        .find(|(t, _)| t == token)
        .map(|(_, scope)| scope)
}

fn note(fake: &mut Fake, method: &str, path: String, headers: &HeaderMap) {
    let versioned = headers.get("x-github-api-version").and_then(|v| v.to_str().ok()) == Some(API_VERSION)
        && headers.get("user-agent").is_some();
    fake.log.push((method.to_owned(), path, versioned));
}

async fn installation(
    State(s): State<Shared>,
    UrlPath((owner, repo)): UrlPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let mut f = s.lock().unwrap();
    note(
        &mut f,
        "GET",
        format!("/repos/{owner}/{repo}/installation"),
        &headers,
    );
    if !check_jwt(&f, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if f.repos.contains_key(&format!("{owner}/{repo}").to_lowercase()) {
        axum::Json(json!({"id": 77})).into_response()
    } else {
        (StatusCode::NOT_FOUND, axum::Json(json!({"message": "Not Found"}))).into_response()
    }
}

async fn access_tokens(
    State(s): State<Shared>,
    UrlPath(id): UrlPath<u64>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    let mut f = s.lock().unwrap();
    note(
        &mut f,
        "POST",
        format!("/app/installations/{id}/access_tokens"),
        &headers,
    );
    if !check_jwt(&f, &headers) || id != 77 {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let scope: Vec<String> = body["repositories"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    // Long, with dots, like the stateless tokens.
    let n = f.tokens.len();
    let token = format!("ghs_1.{}.{n}", "x".repeat(520));
    f.tokens.push((token.clone(), scope));
    f.mint_bodies.push(body);
    let expires_at = Utc::now() + chrono::Duration::seconds(f.token_life_secs);
    (
        StatusCode::CREATED,
        axum::Json(json!({"token": token, "expires_at": expires_at})),
    )
        .into_response()
}

fn scoped(f: &Fake, headers: &HeaderMap, repo: &str) -> bool {
    token_scope(f, headers).is_some_and(|s| s.iter().any(|r| r == repo))
}

async fn repository(
    State(s): State<Shared>,
    UrlPath((owner, repo)): UrlPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let mut f = s.lock().unwrap();
    note(&mut f, "GET", format!("/repos/{owner}/{repo}"), &headers);
    if std::mem::take(&mut f.revoke_next) || !scoped(&f, &headers, &repo) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    f.repo_reads += 1;
    match f.repos.get(&format!("{owner}/{repo}").to_lowercase()) {
        Some(branch) => axum::Json(json!({"default_branch": branch})).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn job_logs(State(s): State<Shared>) -> Response {
    match s.lock().unwrap().log_location.clone() {
        Some(at) => (StatusCode::FOUND, [("location", at)]).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn create_pull(
    State(s): State<Shared>,
    UrlPath((owner, repo)): UrlPath<(String, String)>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    let mut f = s.lock().unwrap();
    note(&mut f, "POST", format!("/repos/{owner}/{repo}/pulls"), &headers);
    if !scoped(&f, &headers, &repo) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let head = body["head"].as_str().unwrap_or_default().to_owned();
    let base = body["base"].as_str().unwrap_or_default().to_owned();
    let invalid = |message: String| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            axum::Json(json!({"message": "Validation Failed", "errors": [{"resource": "PullRequest", "code": "custom", "message": message}]})),
        )
            .into_response()
    };
    if head == base {
        return invalid(format!("No commits between {base} and {head}"));
    }
    if f.pulls.iter().any(|(h, b, _)| *h == head && *b == base) {
        return invalid(format!("A pull request already exists for {owner}:{head}."));
    }
    let number = f.pulls.len() as u64 + 1;
    f.pulls.push((head, base, number));
    (
        StatusCode::CREATED,
        axum::Json(json!({"number": number, "html_url": format!("https://github.test/{owner}/{repo}/pull/{number}")})),
    )
        .into_response()
}

async fn list_pulls(
    State(s): State<Shared>,
    UrlPath((owner, repo)): UrlPath<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let mut f = s.lock().unwrap();
    note(&mut f, "GET", format!("/repos/{owner}/{repo}/pulls"), &headers);
    if !scoped(&f, &headers, &repo) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let list: Vec<Value> = f
        .pulls
        .iter()
        .filter(|(h, b, _)| {
            q.get("head") == Some(&format!("{owner}:{h}")) && q.get("base").is_none_or(|qb| qb == b)
        })
        .map(|(_, _, n)| json!({"number": n, "html_url": format!("https://github.test/{owner}/{repo}/pull/{n}")}))
        .collect();
    axum::Json(list).into_response()
}

struct Setup {
    client: GitHubClient,
    fake: Shared,
    keys: Keys,
}

async fn setup(pkcs1: bool, client_id: Option<&str>) -> Setup {
    let keys = keys();
    let issuer = client_id.unwrap_or("12345").to_owned();
    let fake = Arc::new(Mutex::new(Fake {
        public_key: keys.public.clone(),
        issuer,
        repos: HashMap::from([("acme/web".to_owned(), "main".to_owned())]),
        token_life_secs: 3600,
        ..Fake::default()
    }));
    let routes = Router::new()
        .route("/repos/{owner}/{repo}/installation", get(installation))
        .route("/app/installations/{id}/access_tokens", post(access_tokens))
        .route("/repos/{owner}/{repo}", get(repository))
        .route("/repos/{owner}/{repo}/pulls", post(create_pull).get(list_pulls))
        .route("/repos/{owner}/{repo}/actions/jobs/{job}/logs", get(job_logs))
        .with_state(Arc::clone(&fake));
    // Under a path prefix, as GitHub Enterprise Server serves its API.
    let addr = serve(Router::new().nest("/api/v3", routes)).await;
    let mut config = Config::for_tests();
    config.github_api_url = format!("http://{addr}/api/v3").parse().unwrap();
    config.github_api_version = API_VERSION.to_owned();
    config.github_app = Some(GitHubAppConfig {
        app_id: "12345".to_owned(),
        client_id: client_id.map(str::to_owned),
        slug: None,
        private_key: Secret::new(if pkcs1 {
            keys.pkcs1.clone()
        } else {
            keys.pkcs8.clone()
        }),
        webhook_secret: None,
    });
    Setup {
        client: GitHubClient::new(&config, client()).unwrap(),
        fake,
        keys,
    }
}

fn repo(owner: &str, name: &str) -> RepoName {
    RepoName {
        owner: owner.to_owned(),
        name: name.to_owned(),
    }
}

#[tokio::test]
async fn not_configured_answers_not_configured() {
    let c = GitHubClient::new(&Config::for_tests(), client()).unwrap();
    let r = repo("acme", "web");
    assert_eq!(c.installation(&r).await, Err(GitHubError::NotConfigured));
    assert_eq!(c.git_token(&r).await, Err(GitHubError::NotConfigured));
    assert_eq!(c.default_branch(&r).await, Err(GitHubError::NotConfigured));
}

#[tokio::test]
async fn a_bad_key_is_refused() {
    let mut config = Config::for_tests();
    config.github_app = Some(GitHubAppConfig {
        app_id: "1".to_owned(),
        client_id: None,
        slug: None,
        private_key: Secret::new("not a key".to_owned()),
        webhook_secret: None,
    });
    assert_eq!(
        GitHubClient::new(&config, client()).unwrap_err(),
        GitHubError::NotConfigured
    );
}

#[tokio::test]
async fn jwt_verifies_and_tokens_are_scoped_and_cached() {
    for (pkcs1, client_id) in [(true, None), (false, Some("Iv1.client"))] {
        let s = setup(pkcs1, client_id).await;
        let r = repo("acme", "web");
        assert_eq!(s.client.installation(&r).await.unwrap(), Some(77));
        assert_eq!(s.client.installation(&repo("acme", "other")).await.unwrap(), None);
        let t1 = s.client.git_token(&r).await.unwrap();
        assert!(t1.token.len() > 520 && t1.token.contains('.'));
        assert_eq!(t1.installation_id, 77);
        assert!(!format!("{t1:?}").contains("ghs_"), "token in Debug");
        let t2 = s.client.git_token(&r).await.unwrap();
        assert_eq!(t1, t2, "token not cached");
        // The same repository in other case shares the cache.
        assert_eq!(s.client.git_token(&repo("ACME", "Web")).await.unwrap(), t1);
        let f = s.fake.lock().unwrap();
        assert_eq!(f.tokens.len(), 1);
        assert_eq!(
            f.mint_bodies[0],
            json!({"repositories": ["web"], "permissions": {"contents": "write", "pull_requests": "write"}})
        );
        // Without `workflows`, GitHub refuses pushes that change CI.
        assert!(
            f.mint_bodies
                .iter()
                .all(|b| b["permissions"].get("workflows").is_none())
        );
        assert!(f.log.iter().all(|(_, _, versioned)| *versioned), "{:?}", f.log);
        drop(f);
        // The public key is the one the JWT verified with.
        assert!(s.keys.public.contains("PUBLIC KEY"));
    }
}

#[tokio::test]
async fn tokens_near_expiry_are_replaced() {
    let s = setup(true, None).await;
    // Four minutes of life: inside the five-minute margin.
    s.fake.lock().unwrap().token_life_secs = 240;
    let r = repo("acme", "web");
    let t1 = s.client.git_token(&r).await.unwrap();
    let t2 = s.client.git_token(&r).await.unwrap();
    assert_ne!(t1, t2);
    assert_eq!(s.fake.lock().unwrap().tokens.len(), 2);
}

#[tokio::test]
async fn unknown_repositories_and_bad_names() {
    let s = setup(true, None).await;
    assert_eq!(
        s.client.git_token(&repo("acme", "other")).await,
        Err(GitHubError::NotAccessible)
    );
    for (owner, name) in [
        ("acme", ".."),
        ("ac/me", "web"),
        ("acme", "we b"),
        ("-acme", "web"),
        ("", "web"),
    ] {
        assert_eq!(
            s.client.git_token(&repo(owner, name)).await,
            Err(GitHubError::NotAccessible),
            "{owner}/{name}"
        );
        assert_eq!(s.client.installation(&repo(owner, name)).await.unwrap(), None);
    }
    // Nothing with a bad name reached GitHub.
    assert!(
        s.fake
            .lock()
            .unwrap()
            .log
            .iter()
            .all(|(_, p, _)| p.contains("acme/other"))
    );
}

#[tokio::test]
async fn default_branch_is_cached_and_a_revoked_token_is_replaced() {
    let s = setup(true, None).await;
    let r = repo("acme", "web");
    s.client.git_token(&r).await.unwrap();
    s.fake.lock().unwrap().revoke_next = true;
    assert_eq!(s.client.default_branch(&r).await.unwrap(), "main");
    assert_eq!(s.client.default_branch(&r).await.unwrap(), "main");
    let f = s.fake.lock().unwrap();
    assert_eq!(f.repo_reads, 1, "default branch not cached");
    assert_eq!(f.tokens.len(), 2, "the 401 did not bring a fresh token");
}

#[tokio::test]
async fn opening_a_pull_request_is_idempotent() {
    let s = setup(true, None).await;
    let r = repo("acme", "web");
    let pr = NewPullRequest {
        head: "nanode/feature".to_owned(),
        base: "main".to_owned(),
        title: "Change".to_owned(),
        body: "Body".to_owned(),
        draft: false,
    };
    let first = s.client.open_pull_request(&r, &pr).await.unwrap();
    let again = s.client.open_pull_request(&r, &pr).await.unwrap();
    assert_eq!(first, again);
    assert_eq!(first.number, 1);
    assert_eq!(first.url, "https://github.test/acme/web/pull/1");
    assert_eq!(s.fake.lock().unwrap().pulls.len(), 1);

    let same = NewPullRequest {
        head: "main".to_owned(),
        ..pr
    };
    assert_eq!(
        s.client.open_pull_request(&r, &same).await,
        Err(GitHubError::Rejected {
            message: "No commits between main and main".to_owned()
        })
    );
}

#[test]
fn name_rules() {
    for ok in ["acme", "a", "Acme-Co", "user_emu", &"a".repeat(39)] {
        assert!(valid_owner(ok), "{ok}");
    }
    for bad in ["", "-a", "a/b", "a.b", "a b", "a%2Fb", &"a".repeat(40)] {
        assert!(!valid_owner(bad), "{bad}");
    }
    for ok in ["web", ".github", "a.b-c_d", "..x"] {
        assert!(valid_repo_name(ok), "{ok}");
    }
    for bad in ["", ".", "..", "a/b", "a b", "a\\b", "a?b", &"a".repeat(101)] {
        assert!(!valid_repo_name(bad), "{bad}");
    }
}

#[test]
fn rejection_messages_are_bounded() {
    let long = json!({"message": "x".repeat(2000)});
    assert_eq!(rejection_message(&long).len(), MAX_MESSAGE);
    assert_eq!(rejection_message(&json!({})), "GitHub refused the request");
    assert_eq!(
        rejection_message(
            &json!({"message": "Validation Failed", "errors": [{"message": "a"}, {"code": "x"}, {"message": "b"}]})
        ),
        "a; b"
    );
}

#[test]
fn debug_shows_no_key() {
    let shown = format!("{:?}", GitHubClient { inner: None });
    assert_eq!(shown, "GitHubClient { configured: false, .. }");
}

/// Review finding S11: the log's address is followed over `https` only,
/// or over `http` when the API itself is configured so (the fake).
#[test]
fn a_log_is_fetched_over_https_unless_the_api_is_plain_http() {
    let real = url::Url::parse("https://api.github.com").unwrap();
    let fake = url::Url::parse("http://127.0.0.1:4000").unwrap();
    let at = |s: &str| url::Url::parse(s).unwrap();
    assert!(log_location_allowed(&at("https://logs.example/x?sig=1"), &real));
    assert!(!log_location_allowed(&at("http://logs.example/x"), &real));
    assert!(!log_location_allowed(&at("ftp://logs.example/x"), &real));
    assert!(!log_location_allowed(&at("file:///etc/passwd"), &real));
    assert!(log_location_allowed(
        &at("http://127.0.0.1:4000/_fake/job-logs/k"),
        &fake
    ));
    assert!(log_location_allowed(&at("https://logs.example/x"), &fake));
    assert!(!log_location_allowed(&at("data:text/plain,x"), &fake));
}

/// Lines logged, for a test that reads them.
#[derive(Clone, Default)]
struct LogBuf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// N2: a job log whose download fails is logged, without the address
/// GitHub redirected to (a signed URL that reads the log).
#[tokio::test]
async fn a_failed_log_download_is_logged_without_its_address() {
    let s = setup(false, None).await;
    let marker = "nanode-dummy-signature";
    // Nothing listens there: the download fails to connect.
    s.fake.lock().unwrap().log_location = Some(format!("http://127.0.0.1:1/signed-log?sig={marker}"));
    let buf = LogBuf::default();
    let writer = buf.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let r = s.client.job_log(&repo("acme", "web"), 7, 1024).await;
    assert!(matches!(r, Err(GitHubError::Upstream { status: None })), "{r:?}");
    let logged = String::from_utf8_lossy(&buf.0.lock().unwrap()).into_owned();
    assert!(logged.contains("the job log's download failed"), "{logged}");
    assert!(
        !logged.contains(marker) && !logged.contains("signed-log"),
        "{logged}"
    );
}

/// A GitHub that takes the connection and never answers holds up a
/// repository's calls for the deadline, not for good: the lock on its token
/// is let go for the next one. Time is paused, so no real time passes.
#[tokio::test(start_paused = true)]
async fn a_github_that_never_answers_does_not_hold_a_repository_for_good() {
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = Config::for_tests();
    config.github_api_url = format!("http://{}", silent.local_addr().unwrap())
        .parse()
        .unwrap();
    config.github_app = Some(GitHubAppConfig {
        app_id: "12345".to_owned(),
        client_id: None,
        slug: None,
        private_key: Secret::new(keys().pkcs8),
        webhook_secret: None,
    });
    let github = GitHubClient::new(&config, client()).unwrap();
    let web = repo("acme", "web");
    let both = async { tokio::join!(github.git_token(&web), github.git_token(&web)) };
    let (first, second) = tokio::time::timeout(Duration::from_secs(120), both)
        .await
        .expect("both calls are answered");
    let unanswered = Err(GitHubError::Upstream { status: None });
    assert_eq!((first, second), (unanswered.clone(), unanswered));
}

/// An answer is read up to a limit, so nothing at GitHub's address can fill
/// the memory.
#[tokio::test]
async fn an_answer_without_an_end_is_not_read_to_it() {
    use futures_util::StreamExt as _;
    let endless = || async {
        let filler = futures_util::stream::repeat_with(|| Ok::<_, std::io::Error>(vec![b' '; 64 << 10]));
        // Many times the limit, so that a client with none ends too.
        axum::body::Body::from_stream(
            filler
                .take(8 * MAX_ANSWER / (64 << 10))
                .chain(futures_util::stream::once(async { Ok(br#"{"id":1}"#.to_vec()) })),
        )
    };
    let router = Router::new().route("/repos/{owner}/{repo}/installation", get(endless));
    let addr = serve(router).await;
    let mut config = Config::for_tests();
    config.github_api_url = format!("http://{addr}").parse().unwrap();
    config.github_app = Some(GitHubAppConfig {
        app_id: "12345".to_owned(),
        client_id: None,
        slug: None,
        private_key: Secret::new(keys().pkcs8),
        webhook_secret: None,
    });
    let github = GitHubClient::new(&config, client()).unwrap();
    let answer = github.installation(&repo("acme", "web")).await;
    assert_eq!(answer, Err(GitHubError::Upstream { status: Some(200) }));
}

/// What is kept of a repository goes once it is of no more use and another
/// repository is asked about.
#[tokio::test]
async fn repositories_not_asked_about_lately_are_forgotten() {
    let s = setup(false, None).await;
    {
        let mut fake = s.fake.lock().unwrap();
        fake.token_life_secs = 60;
        for i in 0..5 {
            fake.repos.insert(format!("acme/old-{i}"), "main".to_owned());
        }
    }
    for i in 0..5 {
        s.client
            .default_branch(&repo("acme", &format!("old-{i}")))
            .await
            .unwrap();
    }
    let kept = |s: &Setup| {
        let inner = s.client.inner().unwrap();
        (
            inner.tokens.lock().unwrap().len(),
            inner.branches.lock().unwrap().len(),
        )
    };
    // Tokens this close to their end are not used again; branches are.
    assert_eq!(kept(&s), (1, 5));
    s.fake.lock().unwrap().token_life_secs = 3600;
    s.client.git_token(&repo("acme", "web")).await.unwrap();
    s.client.git_token(&repo("acme", "old-0")).await.unwrap();
    assert_eq!(kept(&s), (2, 5));
}

fn response(chunks: Vec<&'static [u8]>) -> reqwest::Response {
    let stream = futures_util::stream::iter(chunks.into_iter().map(|c| Ok::<_, std::io::Error>(c.to_vec())));
    reqwest::Response::from(
        axum::http::Response::builder()
            .body(reqwest::Body::wrap_stream(stream))
            .unwrap(),
    )
}

/// Review finding C16: the log is read to its end (up to the cap) and only
/// its tail is kept.
#[tokio::test]
async fn the_tail_of_a_log_is_kept() {
    let log = response(vec![b"aaaa", b"bbbb", b"cc", b"dddddd"]);
    assert_eq!(read_tail(log.bytes_stream(), 100, 5).await.unwrap(), b"ddddd");
    let log = response(vec![b"aaaa", b"bbbb", b"cc", b"dddddd"]);
    assert_eq!(read_tail(log.bytes_stream(), 100, 7).await.unwrap(), b"cdddddd");
    // Past the cap, the end of what was read.
    let log = response(vec![b"aaaa", b"bbbb", b"cc", b"dddddd"]);
    assert_eq!(read_tail(log.bytes_stream(), 9, 5).await.unwrap(), b"bbbbc");
    let log = response(vec![b"ab"]);
    assert_eq!(read_tail(log.bytes_stream(), 100, 5).await.unwrap(), b"ab");
}

/// Review finding S11: GitHub's answers while linking are read up to
/// 1 MiB each; a longer one fails the linking.
#[tokio::test]
async fn linking_reads_githubs_answers_with_a_size_cap() {
    async fn run(pad: usize) -> Result<crate::store::FoundLink, oauth::ReadError> {
        let user = json!({ "login": "octo", "id": 7, "pad": "a".repeat(pad) }).to_string();
        let router = Router::new()
            .route(
                "/login/oauth/access_token",
                post(|| async { axum::Json(json!({ "access_token": "tok-1" })) }),
            )
            .route("/user", get(move || async move { user }))
            .route(
                "/user/installations",
                get(|| async { axum::Json(json!({ "installations": [] })) }),
            );
        let addr = serve(router).await;
        let base = url::Url::parse(&format!("http://{addr}")).unwrap();
        let http = client();
        let app = oauth::OAuthApp {
            http: &http,
            web: &base,
            api: &base,
            api_version: API_VERSION,
            client_id: "client-1",
            client_secret: "client-secret-1",
            redirect_uri: "http://127.0.0.1:1/v1/github/callback",
        };
        oauth::read_link(&app, "code-1").await
    }
    let found = run(1000).await.unwrap();
    assert_eq!((found.github_login.as_str(), found.github_user_id), ("octo", 7));
    assert_eq!(
        run(oauth::MAX_ANSWER).await.unwrap_err(),
        oauth::ReadError::Failed
    );
}
