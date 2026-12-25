//! The control plane with its own GitHub client, on the fake GitHub.

use std::time::Duration;

use nanode_control::config::GitHubAppConfig;
use nanode_control::seams::PushedBranch;
use nanode_control::store::{CiRun, DeliveryAction, Recorded};
use nanode_fakes::github::{
    AppInfo, CiJob, CiScript, FakeGitHub, FakeGitHubConfig, RunOrigin, UserInfo, signature_256,
};
use nanode_proto::Secret;
use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ClientConn, DaemonConn, TestApp, TestDb, WAIT, capture_log_of, eventually};

pub const SECRET: &str = "nanode-dummy-webhook-secret";
pub const PERMS: &[(&str, &str)] = &[
    ("contents", "write"),
    ("pull_requests", "write"),
    ("actions", "read"),
    ("metadata", "read"),
];
/// The access check's cache in these tests.
pub const ACCESS_TTL: Duration = Duration::from_millis(300);

/// A watch as `Store::thread_watches` gives it: repository, branch, pull
/// request, commit, CI failures in a row.
pub type Watch = (String, String, Option<i64>, Option<String>, i32);

/// The control plane with its GitHub client on a fake GitHub where `acme`
/// (`web`, `api`) and `other` (`site`) have the App installed.
pub struct Gh {
    pub app: TestApp,
    pub fake: FakeGitHub,
    pub info: AppInfo,
    pub acme: u64,
    pub other: u64,
    pub browser: reqwest::Client,
}

impl Gh {
    pub async fn start(db: TestDb) -> Self {
        Self::start_with(db, |_| {}).await
    }

    pub async fn start_with(db: TestDb, tune: impl FnOnce(&mut nanode_control::Tunables)) -> Self {
        Self::start_configured(db, tune, |_| {}).await
    }

    pub async fn start_configured(
        db: TestDb,
        tune: impl FnOnce(&mut nanode_control::Tunables),
        configure: impl FnOnce(&mut nanode_control::config::Config),
    ) -> Self {
        let fake = FakeGitHub::start(FakeGitHubConfig::default())
            .await
            .expect("fake starts");
        fake.create_repo("acme", "web", "main", &[("README.md", "Hello\n")])
            .unwrap();
        fake.create_repo("acme", "api", "main", &[("README.md", "API\n")])
            .unwrap();
        fake.create_repo("other", "site", "main", &[("README.md", "Site\n")])
            .unwrap();
        let info = fake.create_app("nanode-test");
        let acme = fake.create_installation(info.id, "acme", None, PERMS).unwrap();
        let other = fake.create_installation(info.id, "other", None, PERMS).unwrap();
        let (api, git, app_cfg, client_secret) = (
            fake.api_url().clone(),
            fake.git_url().clone(),
            GitHubAppConfig {
                app_id: info.id.to_string(),
                client_id: Some(info.client_id.clone()),
                slug: Some(info.slug.clone()),
                private_key: Secret::new(info.private_key_pem.clone()),
                webhook_secret: Some(Secret::new(SECRET.to_owned())),
            },
            info.client_secret.clone(),
        );
        let app = TestApp::start_real_github(
            db,
            |t| {
                t.github_access_ttl = ACCESS_TTL;
                t.github_refusal_ttl = ACCESS_TTL;
                tune(t);
            },
            move |c| {
                c.github_api_url = api;
                c.github_git_url = git;
                c.github_app = Some(app_cfg);
                c.github_client_secret = Some(Secret::new(client_secret));
                configure(c);
            },
        )
        .await;
        fake.set_callback_url(info.id, &app.url("/v1/github/callback"));
        fake.set_webhook(info.id, &app.url("/v1/webhooks/github"), SECRET);
        let browser = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        Self {
            app,
            fake,
            info,
            acme,
            other,
            browser,
        }
    }

    /// A GitHub user with `write` on `acme/web` and `read` on `acme/api`.
    pub fn octo(&self, login: &str) -> UserInfo {
        let u = self.fake.create_user(login);
        self.fake.set_role("acme", "web", u.id, Some("write")).unwrap();
        self.fake.set_role("acme", "api", u.id, Some("read")).unwrap();
        u
    }

    /// `install-url`, then the fake's install page as `user`: the state
    /// and the callback URL the browser is sent to.
    pub async fn start_link(&self, token: &str, user: &UserInfo) -> (String, String) {
        let (s, body) = self.app.get(token, "/v1/github/install-url").await;
        assert_eq!(s, 200, "{body}");
        let url = body["url"].as_str().unwrap().to_owned();
        let state = url::Url::parse(&url)
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "state")
            .unwrap()
            .1
            .into_owned();
        let r = self
            .browser
            .get(&url)
            .header("cookie", user.cookie())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 302);
        let to = r.headers()["location"].to_str().unwrap().to_owned();
        assert!(to.starts_with(&self.app.url("/v1/github/callback?")), "{to}");
        (state, to)
    }

    pub async fn page(&self, rb: reqwest::RequestBuilder) -> Page {
        let r = rb.send().await.unwrap();
        Page {
            status: r.status().as_u16(),
            headers: r.headers().clone(),
            body: r.text().await.unwrap(),
        }
    }

    pub async fn callback(&self, url: &str) -> Page {
        self.page(self.browser.get(url)).await
    }

    /// `POST /v1/github/link` with a link code, as the signed-in client.
    pub async fn post_link(&self, token: &str, code: &str) -> (u16, Value) {
        self.app
            .post(token, "/v1/github/link", json!({ "code": code }))
            .await
    }

    /// The whole flow: the browser reaches the page, the client sends its
    /// code.
    pub async fn link(&self, token: &str, user: &UserInfo) {
        let (_, to) = self.start_link(token, user).await;
        let page = self.callback(&to).await;
        assert_eq!(page.status, 200, "{}", page.body);
        let (s, body) = self.post_link(token, &page.link_code()).await;
        assert_eq!(s, 204, "{body}");
    }

    pub async fn new_thread(&self, token: &str, owner: &str, name: &str) -> (u16, Value) {
        self.app
            .post(
                token,
                "/v1/threads",
                json!({ "id": Uuid::new_v4(), "repo": { "provider": "github", "owner": owner, "name": name } }),
            )
            .await
    }

    pub async fn thread_on_web(&self, token: &str) -> Uuid {
        let id = Uuid::new_v4();
        let (s, body) = self
            .app
            .post(
                token,
                "/v1/threads",
                json!({ "id": id, "repo": { "provider": "github", "owner": "acme", "name": "web" } }),
            )
            .await;
        assert_eq!(s, 201, "{body}");
        id
    }

    /// `info/refs` of `acme/web` through the git proxy with a thread's git
    /// token: the status and the error code.
    pub async fn git_refs(&self, git_token: &str) -> (u16, String) {
        let r = self
            .browser
            .get(
                self.app
                    .url("/v1/git/github/acme/web.git/info/refs?service=git-upload-pack"),
            )
            .basic_auth("x-nanode", Some(git_token))
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        let code = if status == 200 {
            String::new()
        } else {
            r.json::<Value>().await.unwrap_or(Value::Null)["error"]["code"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        };
        (status, code)
    }

    /// A raw delivery to the webhook route.
    pub async fn deliver(
        &self,
        id: &str,
        event: &str,
        body: &[u8],
        headers: &[(&str, String)],
    ) -> (u16, Value) {
        let mut rb = self
            .browser
            .post(self.app.url("/v1/webhooks/github"))
            .header("content-type", "application/json")
            .header("x-github-delivery", id)
            .header("x-github-event", event)
            .body(body.to_vec());
        for (k, v) in headers {
            rb = rb.header(*k, v);
        }
        let r = rb.send().await.unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }

    /// A delivery signed with the secret.
    pub async fn deliver_signed(&self, id: &str, event: &str, body: &[u8]) -> (u16, Value) {
        self.deliver(
            id,
            event,
            body,
            &[("x-hub-signature-256", signature_256(SECRET, body))],
        )
        .await
    }

    pub async fn delivery_rows(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM webhook_deliveries")
            .fetch_one(&self.app.db.pool)
            .await
            .unwrap()
    }

    /// Watch `branch` of `acme/web` for the thread at `sha`, as an accepted
    /// push through the git proxy does.
    pub async fn watch(&self, thread: Uuid, branch: &str, sha: Option<&str>) {
        self.app
            .core
            .store
            .record_pushed_branches(thread, "acme/web", &[pushed(branch, sha)], chrono::Utc::now())
            .await
            .unwrap();
    }

    /// A new user linked as `octo` with a thread on `acme/web`, which
    /// watches `nanode/fix` at its first commit: the token, the thread and
    /// the commit.
    pub async fn thread_on_fix(&self, octo: &UserInfo) -> (String, Uuid, String) {
        let (_, token) = self.app.user().await;
        self.link(&token, octo).await;
        let thread = self.thread_on_web(&token).await;
        let head = self
            .fake
            .commit("acme", "web", "nanode/fix", &[("a.txt", "a\n")], "A")
            .unwrap();
        self.watch(thread, "nanode/fix", Some(&head)).await;
        (token, thread, head)
    }

    /// A run of `nanode/fix` at `head` whose job `test` fails with `boom`.
    pub async fn fail_ci(&self, head: &str) {
        self.fake
            .script_ci("acme", "web", "nanode/fix", CiScript::fails("test", b"boom\n"))
            .unwrap();
        self.fake
            .run_ci_at("acme", "web", "nanode/fix", head)
            .await
            .unwrap();
    }

    pub async fn watches(&self, thread: Uuid) -> Vec<(String, String, Option<i64>, Option<String>, i32)> {
        self.app.core.store.thread_watches(thread).await.unwrap()
    }

    /// The thread's `trigger.received` and `ci_trigger_limit` notices'
    /// data, in order.
    pub async fn ci_events(&self, thread: Uuid) -> Vec<(String, Value)> {
        sqlx::query_as(
            "SELECT type, data FROM events WHERE thread_id = $1
               AND (type = 'trigger.received' OR (type = 'notice' AND data->>'code' = 'ci_trigger_limit'))
             ORDER BY seq",
        )
        .bind(thread)
        .fetch_all(&self.app.db.pool)
        .await
        .unwrap()
    }

    /// Waits until every delivery's work is done.
    pub async fn settled(&self) {
        self.fake.settle().await;
        eventually("deliveries processed", || async {
            let left: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM webhook_deliveries WHERE work IS NOT NULL AND processed_at IS NULL",
            )
            .fetch_one(&self.app.db.pool)
            .await
            .unwrap();
            left == 0
        })
        .await;
    }
}

/// A push that left `branch` at `sha`, or deleted it.
pub fn pushed(branch: &str, sha: Option<&str>) -> PushedBranch {
    PushedBranch {
        branch: branch.to_owned(),
        head_sha: sha.map(str::to_owned),
        old_sha: "0".repeat(40),
        new_sha: sha.map_or_else(|| "0".repeat(40), str::to_owned),
        approval_id: None,
    }
}

pub struct Page {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: String,
}

impl Page {
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    }

    /// The pages' required headers, and no script.
    pub fn assert_safe(&self) {
        assert_eq!(
            self.header("content-security-policy"),
            "default-src 'none'; frame-ancestors 'none'; form-action 'self'; base-uri 'none'"
        );
        assert_eq!(self.header("x-frame-options"), "DENY");
        assert_eq!(self.header("referrer-policy"), "no-referrer");
        assert_eq!(self.header("cache-control"), "no-store");
        assert!(
            !self.body.to_ascii_lowercase().contains("<script"),
            "{}",
            self.body
        );
    }

    /// The link code: the text of the element `id="link-code"`.
    pub fn link_code(&self) -> String {
        const AT: &str = "id=\"link-code\">";
        let at = self.body.find(AT).expect("a link code") + AT.len();
        let rest = &self.body[at..];
        rest[..rest.find('<').unwrap()].to_owned()
    }

    /// Nothing on the page can finish the link: no form, no button.
    pub fn assert_no_form(&self) {
        let body = self.body.to_ascii_lowercase();
        assert!(
            !body.contains("<form") && !body.contains("<button"),
            "{}",
            self.body
        );
    }

    pub fn is_failure(&self) -> bool {
        self.status == 400 && self.body.contains("Linking did not happen")
    }
}
