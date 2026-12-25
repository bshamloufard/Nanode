//! Model accounts (client-protocol.md, Model accounts and Signing in with
//! ChatGPT; decisions 0031 and 0033) against the fake Anthropic and the
//! fake OpenAI: connecting a key, signing in with ChatGPT, both at once,
//! the plan first and the key once it is used up, refreshing,
//! disconnecting each, and which models a user can run. There is no server
//! key. These pass against fakes only; the fakes follow OpenAI's and
//! Anthropic's published shapes, and where those say nothing, a guess.

mod common;

use std::time::Duration;

use common::*;
use nanode_control::model_accounts::{credential, key_credential};
use nanode_control::seams::{PaidBy, UserCredential};
use nanode_control::secrets::{KEY_BYTES, KeyRing};
use nanode_control::tokens::TokenKind;
use nanode_fakes::anthropic::{FakeAnthropic, FakeAnthropicConfig};
use nanode_fakes::openai::{ChatgptUser, FakeOpenAi, FakeOpenAiConfig, PlanLimit};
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
    let a_url = anthropic.base_url().clone();
    let (o_api, o_auth) = (openai.api_url(), openai.auth_url());
    let ring = KeyRing::new(vec![(1, random_key())]).unwrap();
    let app = TestApp::start_full(
        db,
        |_| {},
        move |c| {
            c.secrets_keys = ring;
            c.anthropic.base_url = a_url;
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

    /// Start a sign-in; its authorize URL.
    async fn start_sign_in(&self, token: &str) -> String {
        let (s, body) = self
            .app
            .post(
                token,
                "/v1/model-accounts/openai/chatgpt",
                json!({ "redirect_uri": REDIRECT }),
            )
            .await;
        assert_eq!(s, 200, "{body}");
        body["authorize_url"].as_str().unwrap().to_owned()
    }

    /// Start a sign-in and play the user at OpenAI; the callback's query.
    async fn sign_in_at_openai(&self, token: &str, user: &ChatgptUser) -> nanode_fakes::openai::Callback {
        let url = self.start_sign_in(token).await;
        self.openai.approve(&url, user).unwrap()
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

    /// Connect an OpenAI key the fake takes; the key.
    async fn openai_key(&self, token: &str) -> String {
        let key = format!("sk-proj-fake-{}", Uuid::new_v4().simple());
        self.openai.accept_key(&key);
        let (s, body) = self.put_key(token, "openai", &key).await;
        assert_eq!(s, 200, "{body}");
        key
    }

    /// The stored nonce of `user`'s ChatGPT plan, as a call made on it
    /// carries it.
    async fn plan_nonce(&self, user: Uuid) -> Vec<u8> {
        match self.credential(user, ModelProvider::Openai).await {
            UserCredential::Usable(c) => {
                assert_eq!(c.paid_by, PaidBy::Plan);
                c.stored.unwrap()
            }
            other => panic!("not the plan: {other:?}"),
        }
    }

    /// The plan's reset time moved to the past, as if it had reset.
    async fn plan_resets(&self, user: Uuid) {
        sqlx::query(
            "UPDATE model_accounts SET resets_at = now() - interval '1 second'
             WHERE user_id = $1 AND provider = 'openai' AND kind = 'chatgpt'",
        )
        .bind(user)
        .execute(&self.app.db.pool)
        .await
        .unwrap();
    }

    /// Wait until the user's thread has no model call in flight (its rows
    /// written).
    async fn idle(&self, thread: Uuid) {
        assert!(
            self.app
                .core
                .in_flight
                .wait_idle(thread, Duration::from_secs(10))
                .await,
            "a call stayed in flight"
        );
    }

    /// One Responses call through the model proxy for `thread`, streamed.
    async fn respond(&self, thread: Uuid) -> reqwest::Response {
        let row = self.app.core.store.thread(thread).await.unwrap().unwrap();
        let proxy_token = self
            .app
            .core
            .signer
            .mint(
                TokenKind::Proxy,
                thread,
                row.user_id,
                row.generation,
                chrono::Utc::now(),
            )
            .0;
        self.app
            .http
            .post(self.app.url(nanode_proto::daemon::OPENAI_RESPONSES_PATH))
            .bearer_auth(proxy_token)
            .json(&json!({
                "model": row.model,
                "input": [{"role": "user", "content": "hi"}],
                "stream": true,
                "store": false,
                "temperature": 0.2,
            }))
            .send()
            .await
            .unwrap()
    }

    /// `(paid_by, status)` of the thread's model rows, oldest first.
    async fn ledger(&self, thread: Uuid) -> Vec<(String, i32)> {
        sqlx::query_as(
            "SELECT paid_by, (meta->>'status')::int FROM usage_ledger
             WHERE thread_id = $1 AND kind = 'model' ORDER BY ts, paid_by",
        )
        .bind(thread)
        .fetch_all(&self.app.db.pool)
        .await
        .unwrap()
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
    let (user, token) = w.app.bare_user();
    let (s, body) = w.app.get(&token, "/v1/model-accounts").await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(
        body,
        json!({"providers": [
            {"provider": "anthropic", "name": "Anthropic", "methods": ["claude_plan", "api_key"]},
            {"provider": "openai", "name": "OpenAI", "methods": ["chatgpt", "api_key"]},
        ]})
    );
    // No server key: with nothing connected, no model runs.
    assert!(!w.available(&token, "claude-opus-5-5").await);
    assert!(!w.available(&token, "gpt-6.2-sol").await);
    for provider in [ModelProvider::Anthropic, ModelProvider::Openai] {
        assert!(matches!(w.credential(user, provider).await, UserCredential::None));
    }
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
    assert_eq!(
        w.app.delete(&token, "/v1/model-accounts/mistral/api-key").await.0,
        404
    );
}

#[tokio::test]
async fn a_key_is_checked_with_the_provider_then_kept_sealed() {
    let db = need_db!();
    let w = start(db).await;
    let (user, token) = w.app.bare_user();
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
    assert_eq!(w.account(&token, "anthropic").await.get("key"), None);

    let (s, body) = w.put_key(&token, "anthropic", &good).await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(body["provider"], "anthropic");
    assert_eq!(body.get("plan"), None);
    let key = &body["key"];
    assert_eq!(key["status"], "ok");
    assert!(key["connected_at"].is_string());
    let label = key["label"].as_str().unwrap();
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
    assert!(w.available(&token, "claude-opus-5-5").await);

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

    // Disconnecting leaves nothing to run on: there is no server key.
    let anthropic_key = "/v1/model-accounts/anthropic/api-key";
    assert_eq!(w.app.delete(&token, anthropic_key).await.0, 204);
    assert_eq!(w.app.delete(&token, anthropic_key).await.0, 204);
    assert_eq!(
        w.app.delete(&token, "/v1/model-accounts/openai/api-key").await.0,
        204
    );
    for provider in [ModelProvider::Anthropic, ModelProvider::Openai] {
        assert!(matches!(w.credential(user, provider).await, UserCredential::None));
    }
    assert!(!w.available(&token, "claude-opus-5-5").await);
    assert!(!w.available(&token, "gpt-6.2-sol").await);
}

#[tokio::test]
async fn key_checks_are_limited_to_ten_a_minute() {
    let db = need_db!();
    let w = start(db).await;
    let (_, token) = w.app.bare_user();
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
async fn signing_in_with_chatgpt_stores_the_plan_and_refuses_bad_finishes() {
    let db = need_db!();
    let w = start(db).await;
    let (user, token) = w.app.bare_user();
    let (_, other_token) = w.app.bare_user();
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
    let plan = &body["plan"];
    assert_eq!(
        (
            plan["kind"].as_str(),
            plan["label"].as_str(),
            plan["name"].as_str(),
            plan["status"].as_str()
        ),
        (
            Some("chatgpt"),
            Some("maya@example.com"),
            Some("plus"),
            Some("ok")
        )
    );
    assert_eq!(plan.get("resets_at"), None);
    assert_eq!(body.get("key"), None);
    // A state works once.
    assert_eq!(w.finish(&token, &cb).await.0, 400);
    assert!(w.available(&token, "gpt-6.2-sol").await);
    let c = w.credential(user, ModelProvider::Openai).await;
    let expected = w.openai.access_token_of("maya@example.com").unwrap();
    assert_eq!(usable(&c), (expected.as_str(), PaidBy::Plan));

    // Signing in again to the connected account names its issued client
    // id (the fake refuses a hint with it), and its callback may leave the
    // client id out.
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
    let (user2, token2) = w.app.bare_user();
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
    let (_, token) = w.app.bare_user();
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
    let (user, token) = w.app.bare_user();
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
    assert_eq!(w.account(&token, "openai").await["plan"]["status"], "ok");
}

#[tokio::test]
async fn an_ended_sign_in_needs_signing_in_again_and_disconnect_revokes() {
    let db = need_db!();
    let w = start(db).await;
    let (user, token) = w.app.bare_user();
    w.sign_in(&token, &ChatgptUser::plus("maya@example.com")).await;

    w.openai.end_sign_ins("maya@example.com");
    w.expire_soon(user).await;
    assert!(matches!(
        w.credential(user, ModelProvider::Openai).await,
        UserCredential::Refused
    ));
    assert_eq!(
        w.account(&token, "openai").await["plan"]["status"],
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
    assert_eq!(w.account(&token, "openai").await["plan"]["status"], "ok");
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
    assert_eq!(
        w.app.delete(&token, "/v1/model-accounts/openai/chatgpt").await.0,
        204
    );
    assert_eq!(w.account(&token, "openai").await.get("plan"), None);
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

/// The client id OpenAI issues is bound to the ChatGPT account that
/// registered it: signing in again while connected reuses it, and after a
/// disconnect a sign-in registers anew, so another ChatGPT account can be
/// connected (it was refused with `3p_login_workspace_scope_denied` when
/// the first account's client id outlived the disconnect).
#[tokio::test]
async fn another_chatgpt_account_after_a_disconnect_registers_anew() {
    let db = need_db!();
    let w = start(db).await;
    let (user, token) = w.app.bare_user();
    let maya = ChatgptUser::plus("maya@example.com");
    let ben = ChatgptUser::plus("ben@example.com");

    let first = w.sign_in_at_openai(&token, &maya).await;
    let maya_client = first
        .client_id
        .clone()
        .expect("a registration issues a client id");
    assert_eq!(w.finish(&token, &first).await.0, 200);

    // While Maya is connected, a sign-in names her client: as Maya it
    // goes through; as anyone else OpenAI refuses it.
    let url = w.start_sign_in(&token).await;
    assert!(url.contains(&format!("client_id={maya_client}")), "{url}");
    let refused = w.openai.approve(&url, &ben).unwrap_err();
    assert!(refused.contains("3p_login_workspace_scope_denied"), "{refused}");
    let again = w.openai.approve(&w.start_sign_in(&token).await, &maya).unwrap();
    assert_eq!(again.client_id, None);
    assert_eq!(w.finish(&token, &again).await.0, 200);

    // Disconnected, the next sign-in registers, so Ben can connect.
    assert_eq!(
        w.app.delete(&token, "/v1/model-accounts/openai/chatgpt").await.0,
        204
    );
    let url = w.start_sign_in(&token).await;
    assert!(url.contains("client_id=dynamic_agent_client"), "{url}");
    let cb = w.openai.approve(&url, &ben).unwrap();
    let ben_client = cb.client_id.clone().expect("a registration issues a client id");
    assert_ne!(ben_client, maya_client);
    let (s, body) = w.finish(&token, &cb).await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(body["plan"]["label"], "ben@example.com");
    let c = w.credential(user, ModelProvider::Openai).await;
    let expected = w.openai.access_token_of("ben@example.com").unwrap();
    assert_eq!(usable(&c), (expected.as_str(), PaidBy::Plan));

    // Ben's sign-in now holds Ben's client id, and a sign-in again names it.
    let url = w.start_sign_in(&token).await;
    assert!(url.contains(&format!("client_id={ben_client}")), "{url}");
}

#[tokio::test]
async fn a_thread_needs_a_model_the_user_can_run() {
    let db = need_db!();
    let w = start(db).await;
    let (user, token) = w.app.bare_user();
    // No plan, no key: nothing runs.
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
    w.openai_key(&token).await;
    let model = nanode_control::model_accounts::default_model(&w.app.core, user)
        .await
        .unwrap();
    assert_eq!(model.as_deref(), Some("gpt-6.3-astra"));
}

/// Decision 0033: a ChatGPT sign-in and an OpenAI key side by side, the
/// plan first, the key while the plan is used up, the plan again once it
/// resets; each disconnected on its own.
#[tokio::test]
async fn a_chatgpt_plan_and_an_openai_key_at_once_plan_first() {
    let db = need_db!();
    let w = start(db).await;
    let (user, token) = w.app.bare_user();

    // A key first, then a sign-in: neither replaces the other.
    let key = w.openai_key(&token).await;
    let body = w.sign_in(&token, &ChatgptUser::plus("maya@example.com")).await;
    assert_eq!(body["plan"]["kind"], "chatgpt");
    assert_eq!(body["key"]["status"], "ok", "{body}");
    let account = w.account(&token, "openai").await;
    assert_eq!(account["methods"], json!(["chatgpt", "api_key"]));
    assert_eq!(account["plan"]["status"], "ok");
    assert!(
        account["key"]["label"]
            .as_str()
            .unwrap()
            .ends_with(&key[key.len() - 4..])
    );
    // And a key put again keeps the sign-in.
    let (s, body) = w.put_key(&token, "openai", &key).await;
    assert_eq!(s, 200);
    assert_eq!(body["plan"]["status"], "ok", "{body}");
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM model_accounts WHERE user_id = $1")
        .bind(user)
        .fetch_one(&w.app.db.pool)
        .await
        .unwrap();
    assert_eq!(rows, 2);

    // The plan first.
    let token_now = w.openai.access_token_of("maya@example.com").unwrap();
    assert_eq!(
        usable(&w.credential(user, ModelProvider::Openai).await),
        (token_now.as_str(), PaidBy::Plan)
    );
    assert_eq!(
        usable(
            &key_credential(&w.app.core, user, &ModelProvider::Openai)
                .await
                .unwrap()
        ),
        (key.as_str(), PaidBy::UserKey)
    );

    // Used up: a mark with another write's nonce changes nothing.
    let nonce = w.plan_nonce(user).await;
    let resets_at = chrono::Utc::now() + chrono::Duration::hours(3);
    let store = &w.app.core.store;
    assert!(
        !store
            .model_plan_limited(user, "openai", &[0u8; 12], resets_at)
            .await
            .unwrap()
    );
    assert!(
        store
            .model_plan_limited(user, "openai", &nonce, resets_at)
            .await
            .unwrap()
    );
    let plan = &w.account(&token, "openai").await["plan"];
    assert_eq!(plan["status"], "limited");
    let shown: chrono::DateTime<chrono::Utc> = plan["resets_at"].as_str().unwrap().parse().unwrap();
    assert!(
        (shown - resets_at).num_seconds().abs() <= 1,
        "{shown} {resets_at}"
    );
    // Until it resets, calls run on the key, and OpenAI's models stay
    // available.
    assert_eq!(
        usable(&w.credential(user, ModelProvider::Openai).await),
        (key.as_str(), PaidBy::UserKey)
    );
    assert!(w.available(&token, "gpt-6.2-sol").await);
    // A refresh while it is used up leaves it used up.
    w.expire_soon(user).await;
    assert_eq!(
        usable(&w.credential(user, ModelProvider::Openai).await).1,
        PaidBy::UserKey
    );
    assert_eq!(w.account(&token, "openai").await["plan"]["status"], "limited");

    // With no key: the reset time, and still available (it comes back).
    assert_eq!(
        w.app.delete(&token, "/v1/model-accounts/openai/api-key").await.0,
        204
    );
    match w.credential(user, ModelProvider::Openai).await {
        UserCredential::Limited { resets_at: at } => assert!((at - resets_at).num_seconds().abs() <= 1),
        other => panic!("not limited: {other:?}"),
    }
    assert!(w.available(&token, "gpt-6.2-sol").await);
    let account = w.account(&token, "openai").await;
    assert_eq!(account.get("key"), None);
    assert_eq!(account["plan"]["status"], "limited");

    // Reset: the plan again.
    w.plan_resets(user).await;
    let plan = &w.account(&token, "openai").await["plan"];
    assert_eq!(plan["status"], "ok");
    assert_eq!(plan.get("resets_at"), None);
    assert_eq!(
        usable(&w.credential(user, ModelProvider::Openai).await).1,
        PaidBy::Plan
    );

    // Disconnecting the sign-in leaves the key.
    let key = w.openai_key(&token).await;
    assert_eq!(
        w.app.delete(&token, "/v1/model-accounts/openai/chatgpt").await.0,
        204
    );
    assert_eq!(
        w.app.delete(&token, "/v1/model-accounts/openai/chatgpt").await.0,
        204
    );
    let account = w.account(&token, "openai").await;
    assert_eq!(account.get("plan"), None);
    assert_eq!(account["key"]["status"], "ok");
    assert_eq!(
        usable(&w.credential(user, ModelProvider::Openai).await),
        (key.as_str(), PaidBy::UserKey)
    );
}

/// An OpenAI thread through the model proxy (daemon-protocol.md, Model
/// proxy): the plan used up before its answer, then the same call on the
/// user's key; the next call straight to the key; the plan again once it
/// resets. Then, with no key, the final answer.
#[tokio::test]
async fn a_used_up_plan_goes_on_on_the_users_key_through_the_proxy() {
    let db = need_db!();
    let w = start(db).await;
    let (user, token) = w.app.bare_user();
    w.sign_in(&token, &ChatgptUser::plus("maya@example.com")).await;
    let key = w.openai_key(&token).await;
    let (s, body) = w
        .app
        .post(
            &token,
            "/v1/threads",
            json!({ "id": Uuid::new_v4(), "model": "gpt-6.2-sol" }),
        )
        .await;
    assert_eq!(s, 201, "{body}");
    let thread: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let (_daemon, _) = w.app.running_daemon(&token, thread).await;

    // On the plan.
    let r = w.respond(thread).await;
    assert_eq!(r.status(), 200);
    assert!(r.text().await.unwrap().contains("response.completed"));
    w.idle(thread).await;
    assert_eq!(w.ledger(thread).await, [("plan".to_owned(), 200)]);

    // Used up before the answer: the same call goes on on the key.
    w.openai.set_plan_limit(PlanLimit::Before);
    let r = w.respond(thread).await;
    assert_eq!(r.status(), 200);
    let text = r.text().await.unwrap();
    assert!(text.contains("response.completed"), "{text}");
    assert!(!text.contains("usage_limit"), "{text}");
    w.idle(thread).await;
    let calls = w.openai.calls();
    let (plan_call, key_call) = (&calls[calls.len() - 2], &calls[calls.len() - 1]);
    assert!(plan_call.plan && plan_call.status == 429);
    assert_eq!((key_call.plan, key_call.status), (false, 200));
    assert_eq!(key_call.bearer, key);
    assert_eq!(key_call.body["temperature"], 0.2, "the key's call is a key call");
    let ledger = w.ledger(thread).await;
    assert_eq!(ledger.len(), 3);
    assert!(ledger.contains(&("plan".to_owned(), 429)) && ledger.contains(&("user_key".to_owned(), 200)));
    let plan = &w.account(&token, "openai").await["plan"];
    assert_eq!(plan["status"], "limited");
    let resets: chrono::DateTime<chrono::Utc> = plan["resets_at"].as_str().unwrap().parse().unwrap();
    let five = chrono::Utc::now() + chrono::Duration::hours(5);
    assert!(
        (resets - five).num_minutes().abs() <= 1,
        "five hours when OpenAI gives none: {resets}"
    );

    // The next call goes straight to the key.
    let before = w.openai.calls().len();
    let r = w.respond(thread).await;
    assert_eq!(r.status(), 200);
    r.text().await.unwrap();
    let calls = w.openai.calls();
    assert_eq!(calls.len(), before + 1);
    assert!(!calls[before].plan);

    // Reset: the plan again (still used up at OpenAI, so on to the key).
    w.plan_resets(user).await;
    let before = w.openai.calls().len();
    let r = w.respond(thread).await;
    assert_eq!(r.status(), 200);
    r.text().await.unwrap();
    let calls = w.openai.calls();
    assert_eq!(calls.len(), before + 2);
    assert!(calls[before].plan && !calls[before + 1].plan);

    // No key: the final answer, which is not to be retried.
    w.idle(thread).await;
    w.plan_resets(user).await;
    assert_eq!(
        w.app.delete(&token, "/v1/model-accounts/openai/api-key").await.0,
        204
    );
    for _ in 0..2 {
        let r = w.respond(thread).await;
        assert_eq!(r.status(), 429);
        assert_eq!(r.headers()["x-should-retry"], "false");
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error"]["code"], "usage_limit");
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap()
                .contains("subscription_sharing_usage_limit_exceeded"),
            "{v}"
        );
    }
    // The first reached OpenAI; the second did not.
    assert_eq!(w.openai.calls().len(), before + 3);
}

/// The plan used up once its stream has begun, after some output: too late
/// to go on on the key; the answer passes through, the plan is marked, and
/// the next call takes the key.
#[tokio::test]
async fn a_plan_used_up_mid_answer_passes_through_and_is_marked() {
    let db = need_db!();
    let w = start(db).await;
    let (_, token) = w.app.bare_user();
    w.sign_in(&token, &ChatgptUser::plus("maya@example.com")).await;
    w.openai_key(&token).await;
    let (s, body) = w
        .app
        .post(
            &token,
            "/v1/threads",
            json!({ "id": Uuid::new_v4(), "model": "gpt-6.2-sol" }),
        )
        .await;
    assert_eq!(s, 201, "{body}");
    let thread: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let (_daemon, _) = w.app.running_daemon(&token, thread).await;

    w.openai.set_plan_limit(PlanLimit::MidStream);
    let r = w.respond(thread).await;
    assert_eq!(r.status(), 200);
    let text = r.text().await.unwrap();
    assert!(text.contains("response.failed") && text.contains("subscription_sharing_usage_limit_exceeded"));
    w.idle(thread).await;
    assert_eq!(w.account(&token, "openai").await["plan"]["status"], "limited");
    let before = w.openai.calls().len();
    let r = w.respond(thread).await;
    assert_eq!(r.status(), 200);
    r.text().await.unwrap();
    assert!(!w.openai.calls()[before].plan);
}

/// A plan once used up keeps the `limited` status after its reset (only
/// the reading takes it as usable again): a token OpenAI refuses then is
/// still refreshed at the next call, and a refresh OpenAI refuses still
/// ends the sign-in.
#[tokio::test]
async fn a_plan_past_its_reset_still_has_a_refused_token_refreshed() {
    let db = need_db!();
    let w = start(db).await;
    let (user, token) = w.app.bare_user();
    w.sign_in(&token, &ChatgptUser::plus("maya@example.com")).await;
    let store = &w.app.core.store;
    let nonce = w.plan_nonce(user).await;
    let resets_at = chrono::Utc::now() + chrono::Duration::hours(1);
    assert!(
        store
            .model_plan_limited(user, "openai", &nonce, resets_at)
            .await
            .unwrap()
    );
    w.plan_resets(user).await;

    // OpenAI refuses the access token (a 401 to a call on it).
    let nonce = w.plan_nonce(user).await;
    assert!(
        store
            .model_account_token_expired(user, "openai", &nonce)
            .await
            .unwrap(),
        "a plan past its reset is marked for refreshing"
    );
    let before = w.openai.refreshes();
    let c = w.credential(user, ModelProvider::Openai).await;
    assert_eq!(w.openai.refreshes(), before + 1);
    assert_eq!(
        usable(&c),
        (
            w.openai.access_token_of("maya@example.com").unwrap().as_str(),
            PaidBy::Plan
        )
    );

    // Refused again, and OpenAI ended the sign-in meanwhile.
    let nonce = w.plan_nonce(user).await;
    assert!(
        store
            .model_account_token_expired(user, "openai", &nonce)
            .await
            .unwrap()
    );
    w.openai.end_sign_ins("maya@example.com");
    assert!(matches!(
        w.credential(user, ModelProvider::Openai).await,
        UserCredential::Refused
    ));
    assert_eq!(
        w.account(&token, "openai").await["plan"]["status"],
        "needs_sign_in"
    );
}

/// Two calls find the plan used up with different windows: the later reset
/// is kept, whichever is marked last.
#[tokio::test]
async fn a_plan_marked_used_up_twice_keeps_the_later_reset() {
    let db = need_db!();
    let w = start(db).await;
    let (user, token) = w.app.bare_user();
    w.sign_in(&token, &ChatgptUser::plus("maya@example.com")).await;
    let store = &w.app.core.store;
    let nonce = w.plan_nonce(user).await;
    let now = chrono::Utc::now();
    let weekly = now + chrono::Duration::days(3);
    let five_hours = now + chrono::Duration::hours(5);
    assert!(
        store
            .model_plan_limited(user, "openai", &nonce, weekly)
            .await
            .unwrap()
    );
    assert!(
        store
            .model_plan_limited(user, "openai", &nonce, five_hours)
            .await
            .unwrap()
    );
    let shown = |plan: &Value| -> chrono::DateTime<chrono::Utc> {
        plan["resets_at"].as_str().unwrap().parse().unwrap()
    };
    let plan = &w.account(&token, "openai").await["plan"];
    assert_eq!(plan["status"], "limited");
    assert!((shown(plan) - weekly).num_seconds().abs() <= 1, "{plan}");

    // Once that reset has passed, a new mark sets its own.
    w.plan_resets(user).await;
    assert!(
        store
            .model_plan_limited(user, "openai", &nonce, five_hours)
            .await
            .unwrap()
    );
    let plan = &w.account(&token, "openai").await["plan"];
    assert!((shown(plan) - five_hours).num_seconds().abs() <= 1, "{plan}");
}

/// A plan that cannot be used just now (here: sealed with a key the server
/// no longer has) does not keep a working key from running the call; with
/// no key, the error stands.
#[tokio::test]
async fn a_plan_that_cannot_be_opened_falls_back_to_the_users_key() {
    let db = need_db!();
    let w = start(db).await;
    let (user, token) = w.app.bare_user();
    w.sign_in(&token, &ChatgptUser::plus("maya@example.com")).await;
    let key = w.openai_key(&token).await;
    sqlx::query("UPDATE model_accounts SET key_version = 99 WHERE user_id = $1 AND kind = 'chatgpt'")
        .bind(user)
        .execute(&w.app.db.pool)
        .await
        .unwrap();
    assert_eq!(
        usable(&w.credential(user, ModelProvider::Openai).await),
        (key.as_str(), PaidBy::UserKey)
    );

    assert_eq!(
        w.app.delete(&token, "/v1/model-accounts/openai/api-key").await.0,
        204
    );
    assert!(matches!(
        credential(&w.app.core, user, &ModelProvider::Openai).await,
        Err(nanode_control::model_accounts::CredentialError::Unreadable)
    ));
}
