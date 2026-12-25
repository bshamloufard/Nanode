//! The service sending its pushes to the fake of Apple's service.

use std::sync::Arc;
use std::time::{Duration, Instant};

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use nanode_control::config::ApnsConfig;
use nanode_control::push::live::LiveTimings;
use nanode_control::push::{ApnsSettings, Pusher, apns::ApnsSender};
use nanode_control::store::LastLook;
use nanode_fakes::apns::{Answer, ApnsPush, FakeApns, FakeApnsConfig};
use nanode_proto::Secret;
use nanode_proto::client::{LIVE_NEWS_SEAL_CONTEXT, LiveNews, LivePhase, LiveThread};
use nanode_proto::daemon::DaemonToControl;
use nanode_proto::events::ItemDetail;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ClientConn, DaemonConn, TestApp, TestDb, WAIT, capture_log_of, eventually};

pub const TOPIC: &str = nanode_fakes::apns::DEFAULT_TOPIC;

/// The fake's settings as the control plane's configuration holds them.
pub fn apns_config(fake: &FakeApns) -> ApnsConfig {
    ApnsConfig {
        team_id: fake.team_id().to_owned(),
        key_id: fake.key_id().to_owned(),
        private_key: Secret::new(fake.private_key_pem()),
        base_url: fake.url().clone(),
        sandbox_base_url: fake.sandbox_url().clone(),
        topics: vec![TOPIC.to_owned()],
    }
}

/// Test timings: one job at a time (so a later push proves an earlier job
/// is done), short retries.
pub fn fast_settings(fake: &FakeApns) -> ApnsSettings {
    ApnsSettings {
        concurrency: 1,
        request_timeout: Duration::from_secs(5),
        retries: 2,
        retry_backoff: Duration::from_millis(20),
        ..ApnsSettings::from_config(&apns_config(fake))
    }
}

pub struct World {
    pub app: TestApp,
    pub apns: FakeApns,
}

impl World {
    /// The service with the sender built by [`fast_settings`].
    pub async fn start(db: TestDb) -> Self {
        Self::start_tuned(db, |_| {}).await
    }

    pub async fn start_tuned(db: TestDb, tune: impl FnOnce(&mut ApnsSettings)) -> Self {
        let apns = FakeApns::start(FakeApnsConfig::default())
            .await
            .expect("fake apns");
        let mut settings = fast_settings(&apns);
        tune(&mut settings);
        let sender: Arc<dyn Pusher> = Arc::new(ApnsSender::new(settings).expect("sender"));
        // The configuration too: the device routes read the topics from it.
        let config = apns_config(&apns);
        let app = TestApp::start_with_push(db, move |c| c.apns = Some(config), sender).await;
        Self { app, apns }
    }

    pub async fn put_device(&self, token: &str, device: Uuid, body: Value) -> u16 {
        self.app
            .put(token, &format!("/v1/devices/{device}"), body)
            .await
            .0
    }

    /// Register a device; returns its id.
    pub async fn device(&self, token: &str, apns_token: &str, environment: &str) -> Uuid {
        let device = Uuid::new_v4();
        let status = self
            .put_device(
                token,
                device,
                json!({ "apns_token": apns_token, "environment": environment, "bundle_id": TOPIC }),
            )
            .await;
        assert_eq!(status, 204);
        device
    }

    /// Wait until the fake has `n` requests; return them.
    pub async fn pushes(&self, n: usize) -> Vec<ApnsPush> {
        let deadline = Instant::now() + WAIT;
        loop {
            let pushes = self.apns.pushes();
            if pushes.len() >= n {
                return pushes;
            }
            assert!(Instant::now() < deadline, "expected {n} pushes, have {pushes:#?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub async fn stored_token(&self, device: Uuid) -> Option<String> {
        sqlx::query_scalar("SELECT apns_token FROM devices WHERE device_id = $1")
            .bind(device)
            .fetch_one(&self.app.db.pool)
            .await
            .unwrap()
    }
}

pub fn tok(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

/// A daemon request; waits for its answer.
pub async fn request(d: &mut DaemonConn, id: u64, method: &str, params: Value) -> Value {
    d.send_raw(
        &json!({ "t": "req", "id": id, "key": format!("k-{id}-{}", Uuid::new_v4().simple()),
        "method": method, "params": params })
        .to_string(),
    )
    .await;
    let res = d.response(id).await;
    assert!(res.ok, "{method}: {:?}", res.error);
    res.result.unwrap_or(Value::Null)
}

pub async fn approval(d: &mut DaemonConn, id: u64) {
    request(
        d,
        id,
        "approval.request",
        json!({ "kind": "other", "summary": "May I?", "details": {} }),
    )
    .await;
}

/// The seq of the thread's newest event of `event_type`.
pub async fn seq_of(app: &TestApp, thread: Uuid, event_type: &str) -> i64 {
    sqlx::query_scalar("SELECT max(seq) FROM events WHERE thread_id = $1 AND type = $2")
        .bind(thread)
        .bind(event_type)
        .fetch_one(&app.db.pool)
        .await
        .unwrap()
}
