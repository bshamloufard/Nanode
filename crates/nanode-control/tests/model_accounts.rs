//! Model accounts (client-protocol.md, Model accounts and Signing in with
//! ChatGPT; decision 0031) against the fake Anthropic and the fake OpenAI:
//! connecting a key, signing in with ChatGPT, refreshing, disconnecting,
//! and which models a user can run. These pass against fakes only; the
//! fakes follow OpenAI's and Anthropic's published shapes.

mod common;

use std::time::Duration;

use common::*;
use nanode_control::model_accounts::credential;
use nanode_control::seams::{PaidBy, UserCredential};
use nanode_control::secrets::{KEY_BYTES, KeyRing};
use nanode_fakes::anthropic::{FakeAnthropic, FakeAnthropicConfig};
use nanode_fakes::openai::{ChatgptUser, FakeOpenAi, FakeOpenAiConfig};
use nanode_proto::ModelProvider;
use serde_json::{Value, json};
use uuid::Uuid;

const REDIRECT: &str = "http://127.0.0.1:1455/auth/callback";

fn random_key() -> [u8; KEY_BYTES] {
    let mut key = [0u8; KEY_BYTES];
    aws_lc_rs::rand::fill(&mut key).unwrap();
    key
}

struct World {
    app: TestApp,
    anthropic: FakeAnthropic,
    openai: FakeOpenAi,
}

async fn start_with(
    db: TestDb,
    openai: FakeOpenAiConfig,
    configure: impl FnOnce(&mut nanode_control::config::Config),
) -> World {
    let anthropic = FakeAnthropic::start(FakeAnthropicConfig::default())
        .await
        .unwrap();
    let openai = FakeOpenAi::start(openai).await.unwrap();
    let (a_url, a_key) = (anthropic.base_url().clone(), anthropic.api_key().to_owned());
    let (o_api, o_auth) = (openai.api_url(), openai.auth_url());
    let ring = KeyRing::new(vec![(1, random_key())]).unwrap();
    let app = TestApp::start_full(
        db,
        |_| {},
        move |c| {
            c.secrets_keys = Some(ring);
            c.anthropic.base_url = a_url;
            c.anthropic.api_key = Some(nanode_proto::Secret::new(a_key));
            c.openai.base_url = o_api.parse().unwrap();
            c.openai.auth_url = o_auth.parse().unwrap();
            c.openai.chatgpt_sign_in = true;
            configure(c);
        },
        None,
    )
    .await;
    World {
        app,
        anthropic,
        openai,
    }
}

async fn start(db: TestDb) -> World {
    start_with(db, FakeOpenAiConfig::default(), |_| {}).await
}

impl World {
    async fn put_key(&self, token: &str, provider: &str, key: &str) -> (u16, Value) {
        let r = self
            .app
            .http
            .put(self.app.url(&format!("/v1/model-accounts/{provider}/api-key")))
            .bearer_auth(token)
            .json(&json!({ "key": key }))
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    async fn account(&self, token: &str, provider: &str) -> Value {
        let (s, body) = self.app.get(token, "/v1/model-accounts").await;
        assert_eq!(s, 200, "{body}");
        body["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["provider"] == provider)
            .cloned()
            .unwrap_or(Value::Null)
    }

    async fn available(&self, token: &str, model: &str) -> bool {
        let (s, body) = self.app.get(token, "/v1/models").await;
        assert_eq!(s, 200, "{body}");
        let m = body["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == model)
            .cloned()
            .unwrap();
        m["available"].as_bool().unwrap()
    }

    /// Start a sign-in and play the user at OpenAI; the callback's query.
    async fn sign_in_at_openai(&self, token: &str, user: &ChatgptUser) -> nanode_fakes::openai::Callback {
        let (s, body) = self
            .app
            .post(
                token,
                "/v1/model-accounts/openai/chatgpt",
                json!({ "redirect_uri": REDIRECT }),
            )
            .await;
        assert_eq!(s, 200, "{body}");
        self.openai
            .approve(body["authorize_url"].as_str().unwrap(), user)
            .unwrap()
    }

    async fn finish(&self, token: &str, cb: &nanode_fakes::openai::Callback) -> (u16, Value) {
        let mut body = json!({ "state": cb.state, "code": cb.code });
        if let Some(id) = &cb.client_id {
            body["client_id"] = json!(id);
        }
        self.app
            .post(token, "/v1/model-accounts/openai/chatgpt/finish", body)
            .await
    }

    async fn sign_in(&self, token: &str, user: &ChatgptUser) -> Value {
        let cb = self.sign_in_at_openai(token, user).await;
        let (s, body) = self.finish(token, &cb).await;
        assert_eq!(s, 200, "{body}");
        body
    }

    async fn credential(&self, user: Uuid, provider: ModelProvider) -> UserCredential {
        credential(&self.app.core, user, &provider).await.unwrap()
    }

    /// Make the stored access token of `user`'s sign-in about to expire.
    async fn expire_soon(&self, user: Uuid) {
        sqlx::query(
            "UPDATE model_accounts SET access_expires_at = now() + interval '1 minute'
             WHERE user_id = $1 AND provider = 'openai'",
        )
        .bind(user)
        .execute(&self.app.db.pool)
        .await
        .unwrap();
    }
}

fn usable(c: &UserCredential) -> (&str, PaidBy) {
    match c {
        UserCredential::Usable(c) => (c.secret.expose(), c.paid_by),
        other => panic!("not usable: {other:?}"),
    }
}

#[tokio::test]
async fn the_list_names_each_provider_and_the_ways_to_connect_it() {
    let db = need_db!();
    let w = start(db).await;
    let (_, token) = w.app.user();
    let (s, body) = w.app.get(&token, "/v1/model-accounts").await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(
        body,
        json!({"providers": [
            {"provider": "anthropic", "name": "Anthropic", "methods": ["api_key"], "server_key": true},
            {"provider": "openai", "name": "OpenAI", "methods": ["chatgpt", "api_key"], "server_key": false},
        ]})
    );
    // Anthropic's models run on the server's key; OpenAI's need an account.
    assert!(w.available(&token, "claude-opus-5-5").await);
    assert!(!w.available(&token, "gpt-6.2-sol").await);
    let (s, models) = w.app.get(&token, "/v1/models").await;
    assert_eq!(s, 200);
    let sol = models["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "gpt-6.2-sol")
        .unwrap();
    assert_eq!(sol["provider"], "openai");
    // An unknown provider is not found.
    let (s, body) = w.put_key(&token, "mistral", "k").await;
    assert_eq!((s, body["error"]["code"].as_str()), (404, Some("not_found")));
}

#[tokio::test]
async fn a_key_is_checked_with_the_provider_then_kept_sealed() {
    let db = need_db!();
    let w = start(db).await;
    let (user, token) = w.app.user();
    let good = format!("sk-ant-api03-fake-{}", Uuid::new_v4().simple());
    w.anthropic.accept_key(&good);

    let (s, body) = w
        .put_key(&token, "anthropic", "sk-ant-api03-fake-refused-key-0000")
        .await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("invalid_api_key")),
        "{body}"
    );
    let (s, body) = w.put_key(&token, "anthropic", "has space").await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("invalid_request")),
        "{body}"
    );
    assert_eq!(w.account(&token, "anthropic").await.get("account"), None);

    let (s, body) = w.put_key(&token, "anthropic", &good).await;
    assert_eq!(s, 200, "{body}");
    let account = &body["account"];
    assert_eq!(account["kind"], "api_key");
    assert_eq!(account["status"], "ok");
    let label = account["label"].as_str().unwrap();
    assert!(
        label.starts_with("sk-ant-api03") && label.ends_with(&good[good.len() - 4..]),
        "{label}"
    );
    assert!(!body.to_string().contains(&good), "the key is never returned");
    // Not stored in the clear.
    let stored: Vec<u8> = sqlx::query_scalar("SELECT ciphertext FROM model_accounts WHERE user_id = $1")
        .bind(user)
        .fetch_one(&w.app.db.pool)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&stored).contains(&good));

    // The proxy now uses the user's key, at list price.
    let c = w.credential(user, ModelProvider::Anthropic).await;
    assert_eq!(usable(&c), (good.as_str(), PaidBy::UserKey));

    // An OpenAI key, likewise; OpenAI's models become available.
    let okey = format!("sk-proj-fake-{}", Uuid::new_v4().simple());
    let (s, body) = w.put_key(&token, "openai", &okey).await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("invalid_api_key")),
        "{body}"
    );
    w.openai.accept_key(&okey);
    assert_eq!(w.put_key(&token, "openai", &okey).await.0, 200);
    assert!(w.available(&token, "gpt-6.2-sol").await);
    assert_eq!(
        usable(&w.credential(user, ModelProvider::Openai).await),
        (okey.as_str(), PaidBy::UserKey)
    );

    // Disconnecting goes back to the server's key for Anthropic, and to
    // nothing for OpenAI.
    assert_eq!(w.app.delete(&token, "/v1/model-accounts/anthropic").await.0, 204);
    assert_eq!(w.app.delete(&token, "/v1/model-accounts/anthropic").await.0, 204);
    assert_eq!(w.app.delete(&token, "/v1/model-accounts/openai").await.0, 204);
    let c = w.credential(user, ModelProvider::Anthropic).await;
    assert_eq!(usable(&c).1, PaidBy::Server);
    assert!(matches!(
        w.credential(user, ModelProvider::Openai).await,
        UserCredential::None
    ));
    assert!(!w.available(&token, "gpt-6.2-sol").await);
}

#[tokio::test]
async fn key_checks_are_limited_to_ten_a_minute() {
    let db = need_db!();
    let w = start(db).await;
    let (_, token) = w.app.user();
    for _ in 0..10 {
        assert_eq!(w.put_key(&token, "anthropic", "sk-ant-refused-0000").await.0, 400);
    }
    let (s, body) = w.put_key(&token, "anthropic", "sk-ant-refused-0000").await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (429, Some("rate_limited")),
        "{body}"
    );
}

#[tokio::test]
async fn without_an_encryption_key_only_listing_and_disconnecting_answer() {
    let db = need_db!();
    let w = start_with(db, FakeOpenAiConfig::default(), |c| c.secrets_keys = None).await;
    let (_, token) = w.app.user();
    assert_eq!(w.app.get(&token, "/v1/model-accounts").await.0, 200);
    let (s, body) = w.put_key(&token, "anthropic", "sk-ant-x-0000").await;
    assert_eq!((s, body["error"]["code"].as_str()), (503, Some("unavailable")));
    let (s, _) = w
        .app
        .post(
            &token,
            "/v1/model-accounts/openai/chatgpt",
            json!({ "redirect_uri": REDIRECT }),
        )
        .await;
    assert_eq!(s, 503);
    // An account the user wants gone is not kept for want of a key.
    assert_eq!(w.app.delete(&token, "/v1/model-accounts/openai").await.0, 204);
}

#[tokio::test]
async fn signing_in_with_chatgpt_stores_the_plan_and_refuses_bad_finishes() {
    let db = need_db!();
    let w = start(db).await;
    let (user, token) = w.app.user();
    let (_, other_token) = w.app.user();
    let maya = ChatgptUser::plus("maya@example.com");

    // A redirect that is not a loopback callback.
    for bad in [
        "http://localhost:1455/auth/callback",
        "https://127.0.0.1:1455/auth/callback",
    ] {
        let (s, _) = w
            .app
            .post(
                &token,
                "/v1/model-accounts/openai/chatgpt",
                json!({ "redirect_uri": bad }),
            )
            .await;
        assert_eq!(s, 400, "{bad}");
    }

    // Another user's state is refused, and stays usable by its own user.
    let cb = w.sign_in_at_openai(&token, &maya).await;
    let (s, body) = w.finish(&other_token, &cb).await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("invalid_request")),
        "{body}"
    );
    // A state that is not one: refused.
    let mut wrong = cb.clone();
    wrong.state = "nanode-dummy-state".to_owned();
    assert_eq!(w.finish(&token, &wrong).await.0, 400);

    let (s, body) = w.finish(&token, &cb).await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(body["provider"], "openai");
    let account = &body["account"];
    assert_eq!(
        (
            account["kind"].as_str(),
            account["label"].as_str(),
            account["plan"].as_str(),
            account["status"].as_str()
        ),
        (
            Some("chatgpt"),
            Some("maya@example.com"),
            Some("plus"),
            Some("ok")
        )
    );
    // A state works once.
    assert_eq!(w.finish(&token, &cb).await.0, 400);
    assert!(w.available(&token, "gpt-6.2-sol").await);
    let c = w.credential(user, ModelProvider::Openai).await;
    let expected = w.openai.access_token_of("maya@example.com").unwrap();
    assert_eq!(usable(&c), (expected.as_str(), PaidBy::Plan));

    // A later sign-in names the issued client id (the fake refuses
    // `dynamic_agent_client` or a hint for a registered host), and its
    // callback may leave the client id out.
    let mut cb = w.sign_in_at_openai(&token, &maya).await;
    assert_eq!(cb.client_id, None);
    cb.client_id = None;
    assert_eq!(w.finish(&token, &cb).await.0, 200);

    // An expired state.
    let cb = w.sign_in_at_openai(&token, &maya).await;
    sqlx::query("UPDATE chatgpt_sign_ins SET expires_at = now() - interval '1 second' WHERE user_id = $1")
        .bind(user)
        .execute(&w.app.db.pool)
        .await
        .unwrap();
    assert_eq!(w.finish(&token, &cb).await.0, 400);

    // No plan scope granted.
    let (user2, token2) = w.app.user();
    let mut no_plan = ChatgptUser::plus("noplan@example.com");
    no_plan.grant_plan = false;
    let cb = w.sign_in_at_openai(&token2, &no_plan).await;
    let (s, body) = w.finish(&token2, &cb).await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("plan_not_eligible")),
        "{body}"
    );
    assert!(!body.to_string().contains("Business"));
    assert!(matches!(
        w.credential(user2, ModelProvider::Openai).await,
        UserCredential::None
    ));
}

#[tokio::test]
async fn chatgpt_sign_in_off_answers_unavailable() {
    let db = need_db!();
    let w = start_with(db, FakeOpenAiConfig::default(), |c| {
        c.openai.chatgpt_sign_in = false
    })
    .await;
    let (_, token) = w.app.user();
    assert_eq!(w.account(&token, "openai").await["methods"], json!(["api_key"]));
    let (s, body) = w
        .app
        .post(
            &token,
            "/v1/model-accounts/openai/chatgpt",
            json!({ "redirect_uri": REDIRECT }),
        )
        .await;
    assert_eq!((s, body["error"]["code"].as_str()), (503, Some("unavailable")));
}

#[tokio::test]
async fn a_sign_in_is_refreshed_once_at_a_time_and_rotates() {
    let db = need_db!();
    let cfg = FakeOpenAiConfig {
        refresh_delay: Duration::from_millis(300),
        ..FakeOpenAiConfig::default()
    };
    let w = start_with(db, cfg, |_| {}).await;
    let (user, token) = w.app.user();
    w.sign_in(&token, &ChatgptUser::plus("maya@example.com")).await;
    let first = w.openai.access_token_of("maya@example.com").unwrap();

    // Fresh: no refresh.
    assert_eq!(usable(&w.credential(user, ModelProvider::Openai).await).0, first);
    assert_eq!(w.openai.refreshes(), 0);

    // About to expire: two calls at once refresh once; the second waits
    // for the first and uses what it stored. Two refreshes with one refresh
    // token would end the sign-in.
    w.expire_soon(user).await;
    let (a, b) = tokio::join!(
        w.credential(user, ModelProvider::Openai),
        w.credential(user, ModelProvider::Openai)
    );
    let second = w.openai.access_token_of("maya@example.com").unwrap();
    assert_ne!(first, second);
    assert_eq!(usable(&a).0, second);
    assert_eq!(usable(&b).0, second);
    assert_eq!(w.openai.refreshes(), 1);

    // Again: the rotated refresh token works.
    w.expire_soon(user).await;
    let third = w.credential(user, ModelProvider::Openai).await;
    assert_eq!(w.openai.refreshes(), 2);
    assert_eq!(
        usable(&third).0,
        w.openai.access_token_of("maya@example.com").unwrap()
    );
    assert_eq!(w.account(&token, "openai").await["account"]["status"], "ok");
}

#[tokio::test]
async fn an_ended_sign_in_needs_signing_in_again_and_disconnect_revokes() {
    let db = need_db!();
    let w = start(db).await;
    let (user, token) = w.app.user();
    w.sign_in(&token, &ChatgptUser::plus("maya@example.com")).await;

    w.openai.end_sign_ins("maya@example.com");
    w.expire_soon(user).await;
    assert!(matches!(
        w.credential(user, ModelProvider::Openai).await,
        UserCredential::Refused
    ));
    assert_eq!(
        w.account(&token, "openai").await["account"]["status"],
        "needs_sign_in"
    );
    assert!(!w.available(&token, "gpt-6.2-sol").await);
    // Choosing an OpenAI model is refused until the user connects again.
    let (s, body) = w
        .app
        .patch(
            &token,
            "/v1/me/settings",
            json!({ "default_model": "gpt-6.2-sol" }),
        )
        .await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("model_account_missing")),
        "{body}"
    );

    // Signing in again replaces it.
    w.sign_in(&token, &ChatgptUser::plus("maya@example.com")).await;
    assert_eq!(w.account(&token, "openai").await["account"]["status"], "ok");
    let (s, body) = w
        .app
        .patch(
            &token,
            "/v1/me/settings",
            json!({ "default_model": "gpt-6.2-sol" }),
        )
        .await;
    assert_eq!(s, 200, "{body}");

    // Disconnecting forgets it and revokes the refresh token with OpenAI.
    assert_eq!(w.app.delete(&token, "/v1/model-accounts/openai").await.0, 204);
    assert_eq!(w.account(&token, "openai").await.get("account"), None);
    let revoked = tokio::time::timeout(WAIT, async {
        loop {
            if !w.openai.revoked().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(revoked.is_ok(), "nothing was revoked");
    // The host id stays for the next sign-in.
    let hosts: i64 = sqlx::query_scalar("SELECT count(*) FROM chatgpt_hosts WHERE user_id = $1")
        .bind(user)
        .fetch_one(&w.app.db.pool)
        .await
        .unwrap();
    assert_eq!(hosts, 1);
}

#[tokio::test]
async fn a_thread_needs_a_model_the_user_can_run() {
    let db = need_db!();
    let w = start_with(db, FakeOpenAiConfig::default(), |c| c.anthropic.api_key = None).await;
    let (user, token) = w.app.user();
    // No server key, no account: nothing runs.
    assert!(!w.available(&token, "claude-opus-5-5").await);
    let (s, body) = w
        .app
        .post(
            &token,
            "/v1/threads",
            json!({ "id": Uuid::new_v4(), "model": "gpt-6.2-sol" }),
        )
        .await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("model_account_missing")),
        "{body}"
    );
    let (s, body) = w
        .app
        .post(&token, "/v1/threads", json!({ "id": Uuid::new_v4() }))
        .await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("model_account_missing")),
        "{body}"
    );
    assert!(matches!(
        w.credential(user, ModelProvider::Anthropic).await,
        UserCredential::None
    ));

    // With an OpenAI key, a thread made without a model runs on OpenAI's
    // first model, since the server's default (Anthropic's) cannot run.
    let okey = format!("sk-proj-fake-{}", Uuid::new_v4().simple());
    w.openai.accept_key(&okey);
    assert_eq!(w.put_key(&token, "openai", &okey).await.0, 200);
    let model = nanode_control::model_accounts::default_model(&w.app.core, user)
        .await
        .unwrap();
    assert_eq!(model.as_deref(), Some("gpt-6.2-astra"));
}
