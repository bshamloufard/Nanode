//! The fake GitHub's users, linking pages, code exchange, user routes,
//! collaborator permission, CI and webhooks. Fake-only.

use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::http::HeaderMap;
use nanode_fakes::github::{AppInfo, CiJob, CiScript, FakeGitHub, FakeGitHubConfig, Surface, signature_256};
use nanode_fakes::serve::{Served, serve_listener};
use serde_json::Value;

const UA: &str = "nanode-fakes-test";
const PERMS: &[(&str, &str)] = &[
    ("contents", "write"),
    ("pull_requests", "write"),
    ("actions", "read"),
    ("metadata", "read"),
];
const CALLBACK: &str = "http://127.0.0.1:9/v1/github/callback";
const SECRET: &str = "whsec-fake-1";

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
        fake.create_repo("acme", "web", "main", &[("README.md", "Hello\n")])
            .expect("repo");
        fake.create_repo("acme", "api", "main", &[("README.md", "API\n")])
            .expect("repo");
        fake.create_repo("other", "site", "main", &[("README.md", "Site\n")])
            .expect("repo");
        let app = fake.create_app("nanode-test");
        fake.set_callback_url(app.id, CALLBACK);
        let installation = fake
            .create_installation(app.id, "acme", None, PERMS)
            .expect("installation");
        fake.create_installation(app.id, "other", None, PERMS)
            .expect("installation");
        let http = reqwest::Client::builder()
            .no_proxy()
            .user_agent(UA)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("client");
        Self {
            fake,
            app,
            installation,
            http,
        }
    }

    async fn get(&self, path: &str, auth: &str) -> (u16, Value) {
        let r = self
            .http
            .get(format!("{}{path}", self.fake.api_url()))
            .bearer_auth(auth)
            .header("accept", "application/vnd.github+json")
            .send()
            .await
            .expect("request");
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    /// A web page on the git listener: status and `Location`.
    async fn page(&self, path_and_query: &str, cookie: Option<&str>) -> (u16, Option<url::Url>) {
        let mut rb = self.http.get(format!("{}{path_and_query}", self.fake.git_url()));
        if let Some(c) = cookie {
            rb = rb.header("cookie", c);
        }
        let r = rb.send().await.expect("request");
        let location = r
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(|l| self.fake.git_url().join(l).expect("location parses"));
        (r.status().as_u16(), location)
    }

    async fn exchange(&self, form: &[(&str, &str)], json: bool) -> (u16, String) {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let mut rb = self
            .http
            .post(format!("{}login/oauth/access_token", self.fake.git_url()))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body);
        if json {
            rb = rb.header("accept", "application/json");
        }
        let r = rb.send().await.expect("request");
        (r.status().as_u16(), r.text().await.unwrap_or_default())
    }
}

fn param(u: &url::Url, name: &str) -> Option<String> {
    u.query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_install_and_authorise_pages_send_a_code_that_exchanges_once() {
    let hub = Hub::start().await;
    let octo = hub.fake.create_user("octo");
    hub.fake.set_role("acme", "web", octo.id, Some("write")).unwrap();
    hub.fake.set_role("acme", "api", octo.id, Some("read")).unwrap();

    // Not signed in: to the login page.
    let path = "apps/nanode-test/installations/new?state=st-1";
    let (s, to) = hub.page(path, None).await;
    assert_eq!(s, 302);
    assert_eq!(to.unwrap().path(), "/login");

    // Signed in: straight back to the callback.
    let (s, to) = hub.page(path, Some(&octo.cookie())).await;
    assert_eq!(s, 302);
    let to = to.unwrap();
    assert!(to.as_str().starts_with(CALLBACK), "{to}");
    assert_eq!(param(&to, "state").as_deref(), Some("st-1"));
    assert_eq!(param(&to, "setup_action").as_deref(), Some("install"));
    assert_eq!(param(&to, "installation_id"), Some(hub.installation.to_string()));
    let install_code = param(&to, "code").expect("code");

    // The authorise page.
    let authorize = |redirect: &str| {
        format!(
            "login/oauth/authorize?client_id={}&redirect_uri={}&state=st-2",
            hub.app.client_id,
            url::form_urlencoded::byte_serialize(redirect.as_bytes()).collect::<String>()
        )
    };
    let (s, to) = hub.page(&authorize(CALLBACK), Some(&octo.cookie())).await;
    assert_eq!(s, 302);
    let to = to.unwrap();
    assert_eq!(param(&to, "state").as_deref(), Some("st-2"));
    let code = param(&to, "code").expect("code");
    // A redirect_uri elsewhere: back to the registered callback with an error.
    let (s, to) = hub
        .page(&authorize("http://evil.example/cb"), Some(&octo.cookie()))
        .await;
    assert_eq!(s, 302);
    let to = to.unwrap();
    assert!(to.as_str().starts_with(CALLBACK));
    assert_eq!(param(&to, "error").as_deref(), Some("redirect_uri_mismatch"));
    assert!(param(&to, "code").is_none());

    // The exchange: a wrong secret, then the code, then the code again.
    let (s, body) = hub
        .exchange(
            &[
                ("client_id", &hub.app.client_id),
                ("client_secret", "wrong"),
                ("code", &code),
            ],
            true,
        )
        .await;
    assert_eq!(s, 200);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["error"], "incorrect_client_credentials");
    let good = [
        ("client_id", hub.app.client_id.as_str()),
        ("client_secret", hub.app.client_secret.as_str()),
        ("code", code.as_str()),
        ("redirect_uri", CALLBACK),
    ];
    let (s, body) = hub.exchange(&good, true).await;
    assert_eq!(s, 200);
    let v: Value = serde_json::from_str(&body).unwrap();
    let token = v["access_token"].as_str().expect("token").to_owned();
    assert!(token.starts_with("ghu_") && token.len() == 40, "{token}");
    assert_eq!(v["expires_in"], 28_800);
    assert_eq!(v["token_type"], "bearer");
    assert!(v["refresh_token"].as_str().unwrap().starts_with("ghr_"));
    let (s, body) = hub.exchange(&good, true).await;
    assert_eq!(s, 200);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["error"], "bad_verification_code");
    // Without Accept: JSON, the answer is form-encoded.
    let (_, body) = hub
        .exchange(
            &[
                ("client_id", &hub.app.client_id),
                ("client_secret", &hub.app.client_secret),
                ("code", &install_code),
            ],
            false,
        )
        .await;
    assert!(body.starts_with("access_token=ghu_"), "{body}");

    // The user's routes.
    let (s, me) = hub.get("user", &token).await;
    assert_eq!(s, 200);
    assert_eq!(me["login"], "octo");
    assert_eq!(me["id"], octo.id);
    let (s, list) = hub.get("user/installations?per_page=100", &token).await;
    assert_eq!(s, 200);
    assert_eq!(list["total_count"], 1, "{list}");
    assert_eq!(list["installations"][0]["id"], hub.installation);
    let (s, repos) = hub
        .get(
            &format!("user/installations/{}/repositories", hub.installation),
            &token,
        )
        .await;
    assert_eq!(s, 200);
    let by_name = |n: &str| {
        repos["repositories"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["full_name"] == n)
            .cloned()
    };
    assert_eq!(by_name("acme/web").unwrap()["permissions"]["push"], true);
    let api = by_name("acme/api").unwrap();
    assert_eq!(api["permissions"]["push"], false);
    assert_eq!(api["permissions"]["pull"], true);
    // The other account's installation is not the user's.
    let other = hub.installation + 1;
    let (s, _) = hub
        .get(&format!("user/installations/{other}/repositories"), &token)
        .await;
    assert_eq!(s, 404);
    // A user token is not an App JWT.
    assert_eq!(hub.get("app", &token).await.0, 401);

    // Every page and the exchange were recorded on the web surface.
    assert!(
        hub.fake
            .requests()
            .iter()
            .filter(|r| r.surface == Surface::Web)
            .count()
            >= 7
    );
    hub.fake.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collaborator_permission_follows_the_role_a_test_sets() {
    let hub = Hub::start().await;
    let octo = hub.fake.create_user("octo");
    let token = hub
        .fake
        .mint_installation_token(hub.installation, Some(&["web"]), &[("metadata", "read")])
        .unwrap();
    let ask = |login: &str| format!("repos/acme/web/collaborators/{login}/permission");

    let (s, v) = hub.get(&ask("octo"), &token).await;
    assert_eq!(s, 200);
    assert_eq!(v["permission"], "none");
    for (role, permission) in [
        ("admin", "admin"),
        ("maintain", "write"),
        ("write", "write"),
        ("triage", "read"),
        ("read", "read"),
    ] {
        hub.fake.set_role("acme", "web", octo.id, Some(role)).unwrap();
        let (s, v) = hub.get(&ask("OCTO"), &token).await;
        assert_eq!(s, 200);
        assert_eq!(v["permission"], permission, "{role}");
        assert_eq!(v["role_name"], role);
        assert_eq!(v["user"]["id"], octo.id);
    }
    hub.fake.set_role("acme", "web", octo.id, None).unwrap();
    assert_eq!(hub.get(&ask("octo"), &token).await.1["permission"], "none");
    assert_eq!(hub.get(&ask("nobody"), &token).await.0, 404);

    // A login taken over: the answer names the new holder.
    hub.fake.set_role("acme", "web", octo.id, Some("write")).unwrap();
    assert!(hub.fake.rename_user(octo.id, "octo-old"));
    let usurper = hub.fake.create_user("octo");
    let (_, v) = hub.get(&ask("octo"), &token).await;
    assert_eq!(v["user"]["id"], usurper.id);
    assert_eq!(v["permission"], "none");

    // The owner account's user is admin; another repository is 404.
    let acme = hub.fake.create_user("acme");
    assert_eq!(hub.get(&ask(&acme.login), &token).await.1["permission"], "admin");
    assert_eq!(
        hub.get("repos/acme/api/collaborators/octo/permission", &token)
            .await
            .0,
        404
    );
    hub.fake.shutdown().await;
}

/// A webhook receiver that answers 200 and keeps what it got.
struct Receiver {
    url: String,
    got: Arc<Mutex<Vec<(HeaderMap, Bytes)>>>,
    served: Served,
}

impl Receiver {
    async fn start() -> Self {
        let got: Arc<Mutex<Vec<(HeaderMap, Bytes)>>> = Arc::default();
        let keep = got.clone();
        let router = axum::Router::new().route(
            "/hook",
            axum::routing::post(move |headers: HeaderMap, body: Bytes| {
                let keep = keep.clone();
                async move {
                    keep.lock().unwrap().push((headers, body));
                    "{}"
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hook", listener.local_addr().unwrap());
        let served = serve_listener(router, listener).unwrap();
        Self { url, got, served }
    }

    fn got(&self) -> Vec<(HeaderMap, Bytes)> {
        self.got.lock().unwrap().clone()
    }
}

fn header(h: &HeaderMap, name: &str) -> String {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

fn git(dir: &Path, args: &[&str]) -> String {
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
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_push_runs_the_scripted_ci_and_its_webhook_is_signed() {
    let hub = Hub::start().await;
    let hook = Receiver::start().await;
    hub.fake.set_webhook(hub.app.id, &hook.url, SECRET);
    hub.fake
        .script_ci(
            "acme",
            "web",
            "feature",
            CiScript::fails("test", b"line 1\nboom\n"),
        )
        .unwrap();

    let token = hub
        .fake
        .mint_installation_token(hub.installation, Some(&["web"]), &[("contents", "write")])
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let url = hub.fake.clone_url_with_token("acme", "web", &token);
    git(dir.path(), &["clone", "--quiet", &url, "a"]);
    let a = dir.path().join("a");
    git(&a, &["checkout", "--quiet", "-b", "feature"]);
    std::fs::write(a.join("README.md"), "Hi\n").unwrap();
    git(&a, &["commit", "--quiet", "-am", "Change"]);
    git(&a, &["push", "--quiet", "origin", "feature"]);
    let head = git(&a, &["rev-parse", "HEAD"]);
    hub.fake.settle().await;

    let runs = hub.fake.runs();
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
    assert_eq!(
        (run.branch.as_str(), run.head_sha.as_str()),
        ("feature", head.as_str())
    );
    assert_eq!(run.conclusion, "failure");
    let deliveries = hub.fake.deliveries();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].status(), Some(200));
    let got = hook.got();
    assert_eq!(got.len(), 1);
    let (h, body) = &got[0];
    assert_eq!(header(h, "x-github-event"), "workflow_run");
    assert_eq!(header(h, "x-github-delivery"), deliveries[0].guid);
    assert_eq!(header(h, "x-hub-signature-256"), signature_256(SECRET, body));
    assert!(header(h, "user-agent").starts_with("GitHub-Hookshot/"));
    assert_eq!(header(h, "content-type"), "application/json");
    let p: Value = serde_json::from_slice(body).unwrap();
    assert_eq!(p["action"], "completed");
    assert_eq!(p["installation"]["id"], hub.installation);
    assert_eq!(p["repository"]["full_name"], "acme/web");
    assert_eq!(p["workflow_run"]["id"], run.id);
    assert_eq!(p["workflow_run"]["run_attempt"], 1);
    assert_eq!(p["workflow_run"]["head_branch"], "feature");
    assert_eq!(p["workflow_run"]["head_sha"], head.as_str());
    assert_eq!(p["workflow_run"]["conclusion"], "failure");
    assert_eq!(p["workflow_run"]["name"], "CI");
    assert_eq!(p["workflow_run"]["html_url"], run.html_url.as_str());

    // A push with nothing scripted runs nothing.
    std::fs::write(a.join("README.md"), "Hey\n").unwrap();
    git(&a, &["commit", "--quiet", "-am", "Again"]);
    git(&a, &["push", "--quiet", "origin", "feature"]);
    hub.fake.settle().await;
    assert_eq!(hub.fake.runs().len(), 1);

    // The jobs and the log.
    let actions = hub
        .fake
        .mint_installation_token(hub.installation, Some(&["web"]), &[("actions", "read")])
        .unwrap();
    let jobs_path = format!("repos/acme/web/actions/runs/{}/attempts/1/jobs", run.id);
    let (s, jobs) = hub.get(&jobs_path, &actions).await;
    assert_eq!(s, 200);
    assert_eq!(jobs["total_count"], 1);
    assert_eq!(jobs["jobs"][0]["name"], "test");
    assert_eq!(jobs["jobs"][0]["conclusion"], "failure");
    assert_eq!(hub.get(&jobs_path, &token).await.0, 403, "actions read is needed");
    let logs = format!(
        "{}repos/acme/web/actions/jobs/{}/logs",
        hub.fake.api_url(),
        run.job_ids[0]
    );
    let r = hub.http.get(&logs).bearer_auth(&actions).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 302);
    let location = r.headers()["location"].to_str().unwrap().to_owned();
    let with_token = hub
        .http
        .get(&location)
        .bearer_auth(&actions)
        .send()
        .await
        .unwrap();
    assert_eq!(with_token.status().as_u16(), 400, "the token must not follow");
    let r = hub.http.get(&location).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    // As GitHub serves it: a timestamp before each line.
    let text = r.text().await.unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    for (line, rest) in lines.iter().zip(["line 1", "boom"]) {
        let (stamp, after) = line.split_once(' ').unwrap();
        assert_eq!(after, rest);
        assert_eq!(stamp.len(), 28, "{stamp}");
        assert!(stamp.ends_with('Z') && stamp.as_bytes()[19] == b'.', "{stamp}");
        assert!(chrono::DateTime::parse_from_rfc3339(stamp).is_ok(), "{stamp}");
    }
    assert!(text.ends_with('\n'));

    // The same delivery again, and one badly signed.
    let again = hub.fake.redeliver(&deliveries[0].guid).await.unwrap();
    assert_eq!(again.statuses, vec![Some(200), Some(200)]);
    let p2 = serde_json::json!({"zen": "Keep it logically awesome."});
    let bad = hub.fake.send_badly_signed(hub.app.id, "ping", &p2).await.unwrap();
    let got = hook.got();
    assert_eq!(got.len(), 3);
    assert_eq!(header(&got[1].0, "x-github-delivery"), deliveries[0].guid);
    assert_eq!(got[1].1, got[0].1);
    assert_eq!(header(&got[2].0, "x-github-delivery"), bad.guid);
    assert_ne!(
        header(&got[2].0, "x-hub-signature-256"),
        signature_256(SECRET, &got[2].1)
    );

    // An explicit run with nothing scripted passes; a job without a log.
    let pass = hub.fake.run_ci("acme", "web", "main").await.unwrap();
    assert_eq!(pass.conclusion, "success");
    hub.fake
        .script_ci(
            "acme",
            "web",
            "main",
            CiScript {
                workflow: "Lint".to_owned(),
                conclusion: "failure".to_owned(),
                jobs: vec![CiJob {
                    name: "lint".to_owned(),
                    conclusion: "failure".to_owned(),
                    log: None,
                }],
            },
        )
        .unwrap();
    let failed = hub.fake.run_ci("acme", "web", "main").await.unwrap();
    let logs = format!("repos/acme/web/actions/jobs/{}/logs", failed.job_ids[0]);
    assert_eq!(hub.get(&logs, &actions).await.0, 404);
    assert_eq!(hook.got().len(), 5);

    hook.served.shutdown().await;
    hub.fake.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uninstalling_and_removing_repositories_are_delivered() {
    let hub = Hub::start().await;
    let hook = Receiver::start().await;
    hub.fake.set_webhook(hub.app.id, &hook.url, SECRET);

    let sent = hub
        .fake
        .remove_installation_repos(hub.installation, &["api"])
        .await
        .unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].event, "installation_repositories");
    assert_eq!(sent[0].payload["action"], "removed");
    assert_eq!(sent[0].payload["installation"]["id"], hub.installation);
    assert_eq!(
        sent[0].payload["repositories_removed"][0]["full_name"],
        "acme/api"
    );
    let token = hub
        .fake
        .mint_installation_token(hub.installation, None, &[])
        .unwrap();
    let (_, list) = hub.get("installation/repositories", &token).await;
    assert_eq!(list["total_count"], 1);

    let sent = hub.fake.delete_installation(hub.installation).await.unwrap();
    assert_eq!(sent[0].event, "installation");
    assert_eq!(sent[0].payload["action"], "deleted");
    assert_eq!(sent[0].status(), Some(200));
    // Its tokens are gone with it.
    assert_eq!(hub.get("installation/repositories", &token).await.0, 401);
    assert_eq!(hook.got().len(), 2);

    hook.served.shutdown().await;
    hub.fake.shutdown().await;
}
