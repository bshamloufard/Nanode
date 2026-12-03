//! The fake of Apple's push service over h2c, driven with reqwest and
//! provider tokens signed here. Fake-only.

use std::time::Duration;

use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use nanode_fakes::apns::{Answer, FakeApns, FakeApnsConfig};
use serde_json::{Value, json};

const DEVICE: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90";

struct Apns {
    fake: FakeApns,
    http: reqwest::Client,
    key: EncodingKey,
}

/// A request's parts, each of which a test may change.
struct Push {
    path: String,
    bearer: Option<String>,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

impl Apns {
    async fn start() -> Self {
        let fake = FakeApns::start(FakeApnsConfig::default())
            .await
            .expect("fake starts");
        let key = EncodingKey::from_ec_pem(fake.private_key_pem().as_bytes()).expect("PEM loads");
        let http = reqwest::Client::builder()
            .no_proxy()
            .http2_prior_knowledge()
            .build()
            .expect("client");
        Self { fake, http, key }
    }

    fn token_with(&self, key: &EncodingKey, kid: &str, iss: &str, iat: i64) -> String {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(kid.to_owned());
        jsonwebtoken::encode(&header, &json!({ "iss": iss, "iat": iat }), key).expect("signs")
    }

    fn token(&self) -> String {
        self.token_with(
            &self.key,
            self.fake.key_id(),
            self.fake.team_id(),
            chrono::Utc::now().timestamp(),
        )
    }

    fn push(&self) -> Push {
        Push {
            path: format!("/3/device/{DEVICE}"),
            bearer: Some(self.token()),
            headers: vec![
                ("apns-topic", self.fake.topics()[0].clone()),
                ("apns-push-type", "alert".to_owned()),
                ("apns-priority", "10".to_owned()),
            ],
            body: json!({ "aps": { "alert": { "title": "t", "body": "b" } } })
                .to_string()
                .into_bytes(),
        }
    }

    async fn send_with(&self, http: &reqwest::Client, p: Push) -> (u16, Option<String>, Value) {
        let base = self.fake.url().as_str().trim_end_matches('/');
        let mut req = http.post(format!("{base}{}", p.path)).body(p.body);
        if let Some(b) = p.bearer {
            req = req.header("authorization", format!("bearer {b}"));
        }
        for (name, value) in p.headers {
            req = req.header(name, value);
        }
        let r = req.send().await.expect("request");
        let status = r.status().as_u16();
        let id = r
            .headers()
            .get("apns-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let text = r.text().await.unwrap_or_default();
        (status, id, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn send(&self, p: Push) -> (u16, Option<String>, Value) {
        self.send_with(&self.http, p).await
    }

    async fn reason(&self, p: Push) -> (u16, String) {
        let (status, _, body) = self.send(p).await;
        (status, body["reason"].as_str().unwrap_or_default().to_owned())
    }
}

fn without(p: &mut Push, name: &str) {
    p.headers.retain(|(n, _)| *n != name);
}

fn set(p: &mut Push, name: &'static str, value: &str) {
    without(p, name);
    p.headers.push((name, value.to_owned()));
}

#[tokio::test]
async fn a_valid_push_is_delivered_recorded_and_its_id_echoed() {
    let a = Apns::start().await;
    let mut p = a.push();
    let id = uuid::Uuid::new_v4().to_string();
    set(&mut p, "apns-id", &id);
    set(&mut p, "apns-collapse-id", "c-1");
    set(&mut p, "apns-expiration", "0");
    let (status, echoed, body) = a.send(p).await;
    assert_eq!(status, 200);
    assert_eq!(echoed.as_deref(), Some(id.as_str()));
    assert_eq!(body, Value::Null, "empty body");

    // Without an apns-id the fake makes one.
    let (status, made, _) = a.send(a.push()).await;
    assert_eq!(status, 200);
    assert!(uuid::Uuid::parse_str(&made.unwrap()).is_ok());

    let pushes = a.fake.delivered();
    assert_eq!(pushes.len(), 2);
    let first = &pushes[0];
    assert!(first.http2);
    assert_eq!(first.environment, "production");
    assert_eq!(first.device_token, DEVICE);
    assert_eq!(first.collapse_id.as_deref(), Some("c-1"));
    assert_eq!(first.payload.as_ref().unwrap()["aps"]["alert"]["title"], "t");
    assert!(first.token_iat.is_some());
}

#[tokio::test]
async fn the_sandbox_prefix_is_the_development_environment() {
    let a = Apns::start().await;
    let mut p = a.push();
    p.path = format!("/sandbox/3/device/{DEVICE}");
    assert_eq!(a.send(p).await.0, 200);
    assert_eq!(
        a.fake.sandbox_url().as_str(),
        format!("{}/sandbox", a.fake.url().as_str().trim_end_matches('/'))
    );
    assert_eq!(a.fake.pushes()[0].environment, "sandbox");
}

#[tokio::test]
async fn provider_tokens_are_checked() {
    let a = Apns::start().await;
    let now = chrono::Utc::now().timestamp();

    // Signed with another key.
    let other = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
    let other = EncodingKey::from_ec_der(other.to_pkcs8v1().unwrap().as_ref());
    let mut p = a.push();
    p.bearer = Some(a.token_with(&other, a.fake.key_id(), a.fake.team_id(), now));
    assert_eq!(a.reason(p).await, (403, "InvalidProviderToken".to_owned()));

    // Another key id, another team.
    let mut p = a.push();
    p.bearer = Some(a.token_with(&a.key, "OTHERKEY01", a.fake.team_id(), now));
    assert_eq!(a.reason(p).await, (403, "InvalidProviderToken".to_owned()));
    let mut p = a.push();
    p.bearer = Some(a.token_with(&a.key, a.fake.key_id(), "OTHERTEAM1", now));
    assert_eq!(a.reason(p).await, (403, "InvalidProviderToken".to_owned()));

    // Not a JWT, and none at all.
    let mut p = a.push();
    p.bearer = Some("tok-1".to_owned());
    assert_eq!(a.reason(p).await, (403, "InvalidProviderToken".to_owned()));
    let mut p = a.push();
    p.bearer = None;
    assert_eq!(a.reason(p).await, (403, "MissingProviderToken".to_owned()));

    // Older than an hour.
    let mut p = a.push();
    p.bearer = Some(a.token_with(&a.key, a.fake.key_id(), a.fake.team_id(), now - 3601));
    assert_eq!(a.reason(p).await, (403, "ExpiredProviderToken".to_owned()));
    // Fifty-nine minutes is still good.
    let mut p = a.push();
    p.bearer = Some(a.token_with(&a.key, a.fake.key_id(), a.fake.team_id(), now - 3540));
    assert_eq!(a.send(p).await.0, 200);
}

#[tokio::test]
async fn tokens_can_be_expired_on_demand() {
    let a = Apns::start().await;
    let old = a.push();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    a.fake.expire_tokens_issued_before_now();
    assert_eq!(a.reason(old).await, (403, "ExpiredProviderToken".to_owned()));
    assert_eq!(a.send(a.push()).await.0, 200);
}

#[tokio::test]
async fn headers_and_payload_are_checked() {
    let a = Apns::start().await;

    let mut p = a.push();
    without(&mut p, "apns-topic");
    assert_eq!(a.reason(p).await, (400, "MissingTopic".to_owned()));
    let mut p = a.push();
    set(&mut p, "apns-topic", "com.example.other");
    assert_eq!(a.reason(p).await, (400, "TopicDisallowed".to_owned()));

    let mut p = a.push();
    without(&mut p, "apns-push-type");
    assert_eq!(a.reason(p).await, (400, "InvalidPushType".to_owned()));
    let mut p = a.push();
    set(&mut p, "apns-push-type", "background");
    assert_eq!(a.reason(p).await, (400, "BadPriority".to_owned()));
    let mut p = a.push();
    set(&mut p, "apns-push-type", "background");
    set(&mut p, "apns-priority", "5");
    assert_eq!(a.send(p).await.0, 200);
    let mut p = a.push();
    set(&mut p, "apns-priority", "7");
    assert_eq!(a.reason(p).await, (400, "BadPriority".to_owned()));

    let mut p = a.push();
    set(&mut p, "apns-collapse-id", &"c".repeat(65));
    assert_eq!(a.reason(p).await, (400, "BadCollapseId".to_owned()));
    let mut p = a.push();
    set(&mut p, "apns-id", "not-a-uuid");
    assert_eq!(a.reason(p).await, (400, "BadMessageId".to_owned()));
    let mut p = a.push();
    set(&mut p, "apns-expiration", "soon");
    assert_eq!(a.reason(p).await, (400, "BadExpirationDate".to_owned()));
    let mut p = a.push();
    p.headers.push(("apns-topic", a.fake.topics()[0].clone()));
    assert_eq!(a.reason(p).await, (400, "DuplicateHeaders".to_owned()));

    // 4096 bytes is the limit.
    let pad = |n: usize| {
        let base = json!({ "aps": {}, "x": "" }).to_string().len();
        json!({ "aps": {}, "x": "y".repeat(n - base) })
            .to_string()
            .into_bytes()
    };
    let mut p = a.push();
    p.body = pad(4096);
    assert_eq!(a.send(p).await.0, 200);
    let mut p = a.push();
    p.body = pad(4097);
    assert_eq!(a.reason(p).await, (413, "PayloadTooLarge".to_owned()));
    let mut p = a.push();
    p.body = Vec::new();
    assert_eq!(a.reason(p).await, (400, "PayloadEmpty".to_owned()));
    let mut p = a.push();
    p.body = b"[1]".to_vec();
    assert_eq!(a.reason(p).await, (400, "BadPayload".to_owned()));

    let mut p = a.push();
    p.path = "/3/device/not-hex".to_owned();
    assert_eq!(a.reason(p).await, (400, "BadDeviceToken".to_owned()));
    let mut p = a.push();
    p.path = "/3/other".to_owned();
    assert_eq!(a.reason(p).await, (404, "BadPath".to_owned()));
    let base = a.fake.url().as_str().trim_end_matches('/').to_owned();
    let r = a
        .http
        .get(format!("{base}/3/device/{DEVICE}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 405);
}

#[tokio::test]
async fn http1_is_refused() {
    let a = Apns::start().await;
    let http1 = reqwest::Client::builder()
        .no_proxy()
        .http1_only()
        .build()
        .unwrap();
    let (status, _, _) = a.send_with(&http1, a.push()).await;
    assert_eq!(status, 505);
    assert!(!a.fake.pushes()[0].http2);
}

#[tokio::test]
async fn programmed_answers_apply_to_valid_requests_only() {
    let a = Apns::start().await;
    a.fake.answer(DEVICE, Answer::error(410, "Unregistered"));
    let (status, _, body) = a.send(a.push()).await;
    assert_eq!(status, 410);
    assert_eq!(body["reason"], "Unregistered");
    assert!(body["timestamp"].as_i64().unwrap() > 1_700_000_000_000);
    // A request that fails a check gets that failure, not the answer.
    let mut p = a.push();
    without(&mut p, "apns-topic");
    assert_eq!(a.reason(p).await, (400, "MissingTopic".to_owned()));

    a.fake
        .answer_times(DEVICE, Answer::error(503, "ServiceUnavailable"), 2);
    assert_eq!(a.reason(a.push()).await, (503, "ServiceUnavailable".to_owned()));
    assert_eq!(a.reason(a.push()).await, (503, "ServiceUnavailable".to_owned()));
    assert_eq!(a.send(a.push()).await.0, 200);

    a.fake.answer(DEVICE, Answer::error(400, "BadDeviceToken"));
    a.fake.clear_answer(DEVICE);
    assert_eq!(a.send(a.push()).await.0, 200);
}

#[tokio::test]
async fn a_hanging_answer_counts_a_client_that_gives_up_and_ends_at_shutdown() {
    let a = Apns::start().await;
    a.fake.answer(DEVICE, Answer::Hang);
    let gave_up = tokio::time::timeout(Duration::from_millis(300), a.send(a.push())).await;
    assert!(gave_up.is_err(), "no answer");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while a.fake.abandoned() == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the dropped request is noticed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(a.fake.pushes()[0].status, 0);

    // A request still hanging is answered 503 when the fake stops.
    let http = a.http.clone();
    let push = a.push();
    let url = format!("{}{}", a.fake.url().as_str().trim_end_matches('/'), push.path);
    let mut req = http.post(url).body(push.body);
    req = req.header("authorization", format!("bearer {}", push.bearer.unwrap()));
    for (n, v) in push.headers {
        req = req.header(n, v);
    }
    let pending = tokio::spawn(req.send());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while a.fake.pushes().len() < 2 {
        assert!(tokio::time::Instant::now() < deadline, "second request arrives");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let started = std::time::Instant::now();
    a.fake.shutdown().await;
    assert!(started.elapsed() < Duration::from_secs(5));
    let r = pending.await.unwrap().unwrap();
    assert_eq!(r.status().as_u16(), 503);
}

#[tokio::test]
async fn a_held_answer_is_given_when_released() {
    let a = Apns::start().await;
    a.fake.answer(DEVICE, Answer::held(410, "Unregistered"));
    let release = async {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while a.fake.pushes().is_empty() {
            assert!(tokio::time::Instant::now() < deadline, "the request arrives");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(a.fake.pushes()[0].status, 0, "still held");
        a.fake.release_held();
    };
    let ((status, _, body), ()) = tokio::join!(a.send(a.push()), release);
    assert_eq!(status, 410);
    assert_eq!(body["reason"], "Unregistered");
    assert!(body["timestamp"].is_i64(), "{body}");
    let recorded = &a.fake.pushes()[0];
    assert_eq!(recorded.status, 410);
    assert_eq!(recorded.reason.as_deref(), Some("Unregistered"));
}
