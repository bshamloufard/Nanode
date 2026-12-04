//! The fake Daytona's own HTTP surface, without the adapter. These pin the
//! fake's behaviour (fake-only: what real Daytona does here is in part a
//! guess, listed in the fake's module docs).

use std::time::Duration;

use nanode_fakes::daytona::{FakeDaytona, FakeDaytonaConfig};
use serde_json::{Value, json};

struct Api {
    fake: FakeDaytona,
    http: reqwest::Client,
}

impl Api {
    async fn start() -> Self {
        let cfg = FakeDaytonaConfig {
            transition: Duration::from_millis(50),
            destroyed_linger: Duration::from_millis(50),
            ..FakeDaytonaConfig::default()
        };
        let fake = FakeDaytona::start(cfg).await.expect("fake starts");
        let http = reqwest::Client::builder().no_proxy().build().expect("client");
        Self { fake, http }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.fake.api_url())
    }

    async fn call(&self, method: reqwest::Method, url: &str, body: Option<Value>) -> (u16, Value) {
        let mut rb = self.http.request(method, url).bearer_auth(self.fake.api_key());
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let r = rb.send().await.expect("request");
        let status = r.status().as_u16();
        let body = r.json().await.unwrap_or(Value::Null);
        (status, body)
    }

    async fn sandbox(&self, id: &str) -> Value {
        self.call(reqwest::Method::GET, &self.url(&format!("/sandbox/{id}")), None)
            .await
            .1
    }

    async fn started(&self, name: &str, snapshot: &str) -> Value {
        let (status, body) = self
            .call(
                reqwest::Method::POST,
                &self.url("/sandbox"),
                Some(json!({"name": name, "snapshot": snapshot})),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        let id = body["id"].as_str().expect("id").to_owned();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let sb = self.sandbox(&id).await;
            if sb["state"] == "started" {
                return sb;
            }
            assert!(tokio::time::Instant::now() < deadline, "never started: {sb}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test]
async fn a_wrong_key_is_401_on_both_apis_fake_only() {
    let api = Api::start().await;
    let sb = api.started("auth", "nanode-vm").await;
    let toolbox = format!(
        "{}/{}/process/execute",
        sb["toolboxProxyUrl"].as_str().expect("toolbox"),
        sb["id"].as_str().expect("id")
    );
    for url in [api.url("/sandbox"), toolbox] {
        let r = api
            .http
            .get(&url)
            .bearer_auth("nanode-dummy-wrong")
            .send()
            .await
            .expect("request");
        assert_eq!(r.status(), 401, "{url}");
        let r = api.http.get(&url).send().await.expect("request");
        assert_eq!(r.status(), 401, "{url}");
    }
    api.fake.shutdown().await;
}

#[tokio::test]
async fn names_are_unique_and_containers_cannot_pause_fake_only() {
    let api = Api::start().await;
    let vm = api.started("same-name", "nanode-vm").await;
    let (status, _) = api
        .call(
            reqwest::Method::POST,
            &api.url("/sandbox"),
            Some(json!({"name": "same-name", "snapshot": "nanode-vm"})),
        )
        .await;
    assert_eq!(status, 409);

    let ctr = api.started("ctr", "nanode-ctr").await;
    let pause = api.url(&format!("/sandbox/{}/pause", ctr["id"].as_str().expect("id")));
    assert_eq!(api.call(reqwest::Method::POST, &pause, None).await.0, 422);

    // While a VM is paused its toolbox does not answer, and a second
    // lifecycle call during the transition is 409.
    let id = vm["id"].as_str().expect("id");
    let pause = api.url(&format!("/sandbox/{id}/pause"));
    assert_eq!(api.call(reqwest::Method::POST, &pause, None).await.0, 200);
    assert_eq!(api.call(reqwest::Method::POST, &pause, None).await.0, 409);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while api.sandbox(id).await["state"] != "paused" {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let execute = format!(
        "{}/{id}/process/execute",
        vm["toolboxProxyUrl"].as_str().expect("toolbox")
    );
    let (status, _) = api
        .call(reqwest::Method::POST, &execute, Some(json!({"command": "true"})))
        .await;
    assert_eq!(status, 502);
    api.fake.shutdown().await;
}

/// The fake's sandboxes are processes on this computer: a daemon the
/// adapter starts with `NANODE_FIREWALL=metadata` must not change this
/// computer's firewall, so the fake runs it with `off`.
#[tokio::test]
async fn the_metadata_firewall_is_not_asked_of_this_computer_fake_only() {
    let api = Api::start().await;
    let sb = api.started("firewall", "nanode-vm").await;
    let execute = format!(
        "{}/{}/process/execute",
        sb["toolboxProxyUrl"].as_str().expect("toolbox"),
        sb["id"].as_str().expect("id")
    );
    let command = "/usr/bin/env NANODE_FIREWALL=metadata NANODE_FIREWALL_CLOSED_PORTS=2280,22222 \
                   sh -c 'echo fw=$NANODE_FIREWALL ports=$NANODE_FIREWALL_CLOSED_PORTS.'";
    let (status, body) = api
        .call(reqwest::Method::POST, &execute, Some(json!({"command": command})))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["result"].as_str().map(str::trim),
        Some("fw=off ports=."),
        "{body}"
    );
    api.fake.shutdown().await;
}

/// A container as seen on a real account (2026-12-04): it takes
/// `autoPauseInterval: 0` at create, its auto-archive cannot be turned off
/// (0 means the 30-day maximum, more is clamped to it, less than 0 is
/// refused), and a stopped one answers `pause` with 400, a started one 422.
#[tokio::test]
async fn a_containers_timers_and_pause_answers_follow_daytona_fake_only() {
    let api = Api::start().await;
    let (status, body) = api
        .call(
            reqwest::Method::POST,
            &api.url("/sandbox"),
            Some(
                json!({"name": "ctr-timers", "snapshot": "nanode-ctr", "autoPauseInterval": 0,
                        "autoStopInterval": 0, "autoArchiveInterval": 0, "autoDeleteInterval": -1}),
            ),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["autoArchiveInterval"], 43200);
    let id = body["id"].as_str().expect("id").to_owned();
    let view = api.fake.sandbox(&id).expect("in fake");
    assert!(view.create_fields.contains("autoPauseInterval"));
    assert_eq!(view.auto_archive, 43200);

    let archive = |m: &str| api.url(&format!("/sandbox/{id}/autoarchive/{m}"));
    assert_eq!(api.call(reqwest::Method::POST, &archive("-1"), None).await.0, 400);
    assert_eq!(api.call(reqwest::Method::POST, &archive("60"), None).await.0, 200);
    assert_eq!(api.sandbox(&id).await["autoArchiveInterval"], 60);
    assert_eq!(
        api.call(reqwest::Method::POST, &archive("50000"), None).await.0,
        200
    );
    assert_eq!(api.sandbox(&id).await["autoArchiveInterval"], 43200);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while api.sandbox(&id).await["state"] != "started" {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let pause = api.url(&format!("/sandbox/{id}/pause"));
    assert_eq!(api.call(reqwest::Method::POST, &pause, None).await.0, 422);
    let stop = api.url(&format!("/sandbox/{id}/stop"));
    assert_eq!(api.call(reqwest::Method::POST, &stop, None).await.0, 200);
    while api.sandbox(&id).await["state"] != "stopped" {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(api.call(reqwest::Method::POST, &pause, None).await.0, 400);
    assert_eq!(api.call(reqwest::Method::POST, &stop, None).await.0, 400);
    api.fake.shutdown().await;
}

impl Api {
    /// A started container whose OS user (the toolbox's) is `user`; its id
    /// and toolbox base URL.
    async fn started_as(&self, name: &str, user: &str) -> (String, String) {
        let (status, body) = self
            .call(
                reqwest::Method::POST,
                &self.url("/sandbox"),
                Some(json!({"name": name, "snapshot": "nanode-ctr", "user": user})),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        let id = body["id"].as_str().expect("id").to_owned();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let sb = self.sandbox(&id).await;
            if sb["state"] == "started" {
                let toolbox = format!("{}/{id}", sb["toolboxProxyUrl"].as_str().expect("toolbox"));
                return (id, toolbox);
            }
            assert!(tokio::time::Instant::now() < deadline, "never started: {sb}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn upload(&self, toolbox: &str, path: &str, data: &'static [u8]) -> (u16, Value) {
        let form = reqwest::multipart::Form::new().part("file", reqwest::multipart::Part::bytes(data));
        let r = self
            .http
            .post(format!("{toolbox}/files/upload-v2"))
            .query(&[("path", path)])
            .bearer_auth(self.fake.api_key())
            .multipart(form)
            .send()
            .await
            .expect("upload");
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    async fn file_call(&self, method: reqwest::Method, url: &str, query: &[(&str, &str)]) -> (u16, Value) {
        let r = self
            .http
            .request(method, url)
            .query(query)
            .bearer_auth(self.fake.api_key())
            .send()
            .await
            .expect("request");
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    async fn execute(&self, toolbox: &str, command: &str) -> (i64, String) {
        let (status, body) = self
            .call(
                reqwest::Method::POST,
                &format!("{toolbox}/process/execute"),
                Some(json!({ "command": command })),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        (
            body["exitCode"].as_i64().expect("exit code"),
            body["result"].as_str().unwrap_or("").to_owned(),
        )
    }
}

/// The file API acts as the sandbox's user, as on a real container made
/// from Nanode's image (2026-12-04): it cannot make `/run/nanode`, write
/// into `/run`, give a file to root, or read root's files, and the answers
/// carry the real ones' status and message. The fake used to act as root,
/// which is how the adapter's boot-file bug passed every fake test.
#[tokio::test]
async fn the_file_api_acts_as_the_sandboxs_user_fake_only() {
    use reqwest::Method;
    let api = Api::start().await;
    let (id, tb) = api.started_as("as-user", "daytona").await;
    let folder = format!("{tb}/files/folder");
    let perms = format!("{tb}/files/permissions");

    let (status, body) = api
        .file_call(
            Method::POST,
            &folder,
            &[("path", "/run/nanode"), ("mode", "0700")],
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(
        body["message"],
        "bad request: mkdir /run/nanode: permission denied"
    );
    let (status, body) = api.upload(&tb, "/run/x.json", b"{}").await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(
        body["message"],
        "bad request: open /run/x.json: permission denied"
    );

    // Its own file: it may change the mode, not give it to root (and, as
    // on the real one, the mode changes although the call fails).
    assert_eq!(api.upload(&tb, "/tmp/mine.txt", b"x").await.0, 200);
    assert_eq!(
        api.fake.file_owner(&id, "/tmp/mine.txt").as_deref(),
        Some("daytona")
    );
    let (status, body) = api
        .file_call(
            Method::POST,
            &perms,
            &[("path", "/tmp/mine.txt"), ("owner", "root"), ("mode", "0600")],
        )
        .await;
    assert_eq!(status, 403, "{body}");
    let message = body["message"].as_str().unwrap_or("");
    assert!(
        message.contains("chown /tmp/mine.txt: operation not permitted"),
        "{message}"
    );
    assert_eq!(
        api.fake.file_owner(&id, "/tmp/mine.txt").as_deref(),
        Some("daytona")
    );
    let (status, _) = api
        .file_call(
            Method::POST,
            &perms,
            &[("path", "/tmp/mine.txt"), ("mode", "0640")],
        )
        .await;
    assert_eq!(status, 200);
    let (status, _) = api
        .file_call(Method::POST, &perms, &[("path", "/run"), ("mode", "0777")])
        .await;
    assert_eq!(status, 403);
    let (status, _) = api
        .file_call(
            Method::POST,
            &format!("{tb}/files/move"),
            &[("source", "/tmp/mine.txt"), ("destination", "/run/x.json")],
        )
        .await;
    assert_eq!(status, 400);
    let (status, _) = api
        .file_call(
            Method::DELETE,
            &format!("{tb}/files"),
            &[("path", "/run/adduser")],
        )
        .await;
    assert!(status == 400 || status == 404, "{status}");

    // What root makes (through sudo in a command) is root's, and the file
    // API cannot read into root's 0700 directory.
    let (code, out) = api
        .execute(
            &tb,
            "sudo -n sh -c 'mkdir -m 0700 /run/nanode && echo s > /run/nanode/f && chown -- root:root /run/nanode'",
        )
        .await;
    assert_eq!(code, 0, "{out}");
    assert_eq!(api.fake.file_owner(&id, "/run/nanode").as_deref(), Some("root"));
    let (status, body) = api
        .file_call(
            Method::GET,
            &format!("{tb}/files/download"),
            &[("path", "/run/nanode/f")],
        )
        .await;
    assert_eq!(status, 403, "{body}");
    // Without sudo, a chown to root is refused, as Linux would.
    let (code, out) = api.execute(&tb, "chown -- root:root /tmp/mine.txt").await;
    assert_ne!(code, 0);
    assert!(out.contains("Operation not permitted"), "{out}");

    // A sandbox whose user is root may do all of it.
    let (rid, rtb) = api.started_as("as-root", "root").await;
    let (status, body) = api
        .file_call(
            Method::POST,
            &format!("{rtb}/files/folder"),
            &[("path", "/run/nanode"), ("mode", "0700")],
        )
        .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(api.upload(&rtb, "/run/nanode/f", b"x").await.0, 200);
    assert_eq!(
        api.fake.file_owner(&rid, "/run/nanode/f").as_deref(),
        Some("root")
    );
    api.fake.shutdown().await;
}
