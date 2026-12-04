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
