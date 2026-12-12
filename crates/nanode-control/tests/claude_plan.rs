//! A Claude plan for Claude Code threads (decision 0032; client-protocol.md,
//! Model accounts; daemon-protocol.md, Claude plan): connecting it (its
//! shape only), the harness a new thread gets, the model a Claude Code
//! thread may change to, `claude_plan.get`, `claude_plan.report` and
//! `claude_plan.changed`. Anthropic is the fake; the server never calls it
//! with a plan's token.

mod common;

use std::time::Duration;

use chrono::Utc;
use common::*;
use nanode_control::secrets::{KEY_BYTES, KeyRing};
use nanode_control::tokens::TokenKind;
use nanode_fakes::anthropic::Endpoint;
use nanode_fakes::anthropic::{FakeAnthropic, FakeAnthropicConfig};
use nanode_proto::Empty;
use nanode_proto::daemon::{
    ClaudePlanReportParams, ClaudePlanReportStatus, ControlToDaemon, DaemonCall, DaemonRequest,
    DaemonToControl, Response,
};
use serde_json::{Value, json};
use uuid::Uuid;

const OPUS: &str = "claude-opus-5-5";
const SONNET: &str = "claude-sonnet-5-5";
const GPT: &str = "gpt-6.2-sol";

fn random_key() -> [u8; KEY_BYTES] {
    let mut key = [0u8; KEY_BYTES];
    aws_lc_rs::rand::fill(&mut key).unwrap();
    key
}

/// A token made at run time, distinct enough to search for.
fn plan_token() -> String {
    format!("sk-ant-oat01-nanode-dummy-{}", Uuid::new_v4().simple())
}

struct World {
    app: TestApp,
    anthropic: FakeAnthropic,
}

/// The service with Claude Code `on` (or not), a key ring (or not), the
/// server's Anthropic key (or not; always, with no key ring, for the
/// service to start), and Anthropic at the fake.
async fn start_with(db: TestDb, claude_code: bool, ring: bool) -> World {
    start_keyed(db, claude_code, ring, !ring).await
}

async fn start_keyed(db: TestDb, claude_code: bool, ring: bool, server_key: bool) -> World {
    let anthropic = FakeAnthropic::start(FakeAnthropicConfig::default())
        .await
        .unwrap();
    let a_url = anthropic.base_url().clone();
    let a_key = anthropic.api_key().to_owned();
    let keys = ring.then(|| KeyRing::new(vec![(1, random_key())]).unwrap());
    let app = TestApp::start_full(
        db,
        |_| {},
        move |c| {
            c.secrets_keys = keys;
            c.anthropic.base_url = a_url;
            c.anthropic.api_key = server_key.then(|| nanode_proto::Secret::new(a_key));
            c.anthropic.claude_code = claude_code;
        },
        None,
    )
    .await;
    World { app, anthropic }
}

async fn start(db: TestDb) -> World {
    start_with(db, true, true).await
}

impl World {
    async fn put_plan(&self, token: &str, provider: &str, plan: &str) -> (u16, Value) {
        let r = self
            .app
            .http
            .put(
                self.app
                    .url(&format!("/v1/model-accounts/{provider}/claude-plan")),
            )
            .bearer_auth(token)
            .json(&json!({ "token": plan }))
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    async fn put_key(&self, token: &str, key: &str) -> (u16, Value) {
        let r = self
            .app
            .http
            .put(self.app.url("/v1/model-accounts/anthropic/api-key"))
            .bearer_auth(token)
            .json(&json!({ "key": key }))
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    async fn anthropic(&self, token: &str) -> Value {
        let (s, body) = self.app.get(token, "/v1/model-accounts").await;
        assert_eq!(s, 200, "{body}");
        body["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["provider"] == "anthropic")
            .cloned()
            .unwrap()
    }

    /// A new thread on `model`; its `Thread`.
    async fn thread_on(&self, token: &str, model: &str) -> (u16, Value) {
        self.app
            .post(
                token,
                "/v1/threads",
                json!({ "id": Uuid::new_v4(), "model": model }),
            )
            .await
    }

    async fn connected(&self, token: &str) -> String {
        let plan = plan_token();
        let (s, body) = self.put_plan(token, "anthropic", &plan).await;
        assert_eq!(s, 200, "{body}");
        plan
    }
}

/// Ask the control plane as the daemon does.
async fn ask(d: &mut DaemonConn, id: u64, call: DaemonCall) -> Response {
    d.send(&DaemonToControl::Req(DaemonRequest {
        id,
        key: format!("cp-{id}-{}", Uuid::new_v4().simple()),
        call,
    }))
    .await;
    d.until(|m| match m {
        ControlToDaemon::Res(r) if r.id == id => Some(r.clone()),
        _ => None,
    })
    .await
}

/// `claude_plan.get`'s answer, its `connected_at` checked (there exactly
/// when a token is) and taken out.
async fn plan_get(d: &mut DaemonConn, id: u64) -> Value {
    let res = ask(d, id, DaemonCall::ClaudePlanGet(Empty {})).await;
    assert!(res.ok, "{:?}", res.error);
    let mut v = res.result.unwrap();
    let at = v.as_object_mut().unwrap().remove("connected_at");
    assert_eq!(at.is_some(), v.get("token").is_some(), "{v}");
    v
}

/// A report about the plan connected at `at` (the page's `connected_at`).
async fn report(d: &mut DaemonConn, id: u64, at: &str, status: &str, resets_at: Option<&str>) -> Response {
    let params = ClaudePlanReportParams {
        status: ClaudePlanReportStatus::from(status),
        connected_at: nanode_proto::time::parse_ts(at).unwrap(),
        resets_at: resets_at.map(|t| nanode_proto::time::parse_ts(t).unwrap()),
    };
    ask(d, id, DaemonCall::ClaudePlanReport(params)).await
}

/// A time `hours` from now, as the wire writes it.
fn hence(hours: i64) -> String {
    nanode_proto::time::format_ts(&(chrono::Utc::now() + chrono::Duration::hours(hours)))
}

fn changes(m: &[ControlToDaemon]) -> usize {
    m.iter()
        .filter(|m| matches!(m, ControlToDaemon::ClaudePlanChanged(_)))
        .count()
}

#[tokio::test]
async fn the_plan_is_offered_only_when_on_with_a_key_ring() {
    let db = need_db!();
    let w = start_with(db, false, true).await;
    let (_, token) = w.app.user();
    assert_eq!(w.anthropic(&token).await["methods"], json!(["api_key"]));
    let (s, body) = w.put_plan(&token, "anthropic", &plan_token()).await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (503, Some("unavailable")),
        "{body}"
    );

    let db = need_db!();
    let w = start_with(db, true, false).await;
    let (_, token) = w.app.user();
    assert_eq!(w.anthropic(&token).await["methods"], json!(["api_key"]));
    let (s, body) = w.put_plan(&token, "anthropic", &plan_token()).await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (503, Some("unavailable")),
        "{body}"
    );
    // Removing works without a key ring.
    let (s, _) = w
        .app
        .delete(&token, "/v1/model-accounts/anthropic/claude-plan")
        .await;
    assert_eq!(s, 204);

    let db = need_db!();
    let w = start(db).await;
    let (_, token) = w.app.user();
    assert_eq!(
        w.anthropic(&token).await,
        json!({"provider": "anthropic", "name": "Anthropic", "methods": ["api_key", "claude_plan"], "server_key": false})
    );
}

#[tokio::test]
async fn only_the_tokens_shape_is_checked_and_it_is_kept_sealed() {
    let log = capture_log();
    let db = need_db!();
    let w = start(db).await;
    let (user, token) = w.app.user();
    for bad in [
        "",
        "sk-ant-api03-nanode-dummy",
        "sk-ant-oat01 nanode-dummy",
        &format!("sk-ant-oat{}", "a".repeat(503)),
    ] {
        let (s, body) = w.put_plan(&token, "anthropic", bad).await;
        assert_eq!(
            (s, body["error"]["code"].as_str()),
            (400, Some("invalid_request")),
            "{body}"
        );
    }
    let (s, body) = w.put_plan(&token, "openai", &plan_token()).await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (404, Some("not_found")),
        "{body}"
    );
    let (s, body) = w.put_plan(&token, "mistral", &plan_token()).await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (404, Some("not_found")),
        "{body}"
    );

    let calls_before = w.anthropic.calls().len();
    let plan = plan_token();
    let (s, body) = w.put_plan(&token, "anthropic", &plan).await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(body["provider"], "anthropic");
    assert_eq!(body["claude_plan"]["status"], "ok");
    assert!(body["claude_plan"]["connected_at"].is_string());
    assert!(body.get("account").is_none(), "{body}");
    assert!(!body.to_string().contains(&plan), "the token is never returned");
    assert_eq!(
        w.anthropic.calls().len(),
        calls_before,
        "Anthropic is never called with it"
    );
    assert_eq!(w.anthropic(&token).await["claude_plan"]["status"], "ok");
    assert!(
        rows_holding(&w.app.db.pool, &plan).await.is_empty(),
        "stored in the clear"
    );
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM claude_plans WHERE user_id = $1")
        .bind(user)
        .fetch_one(&w.app.db.pool)
        .await
        .unwrap();
    assert_eq!(stored, 1);
    assert!(!log.contains(&plan), "the token reached the log");

    assert_eq!(
        w.app
            .delete(&token, "/v1/model-accounts/anthropic/claude-plan")
            .await
            .0,
        204
    );
    assert_eq!(
        w.app
            .delete(&token, "/v1/model-accounts/anthropic/claude-plan")
            .await
            .0,
        204
    );
    assert_eq!(w.anthropic(&token).await.get("claude_plan"), None);
    assert_eq!(
        w.app
            .delete(&token, "/v1/model-accounts/openai/claude-plan")
            .await
            .0,
        404
    );
}

#[tokio::test]
async fn plan_tokens_are_limited_to_ten_a_minute() {
    let db = need_db!();
    let w = start(db).await;
    let (_, token) = w.app.user();
    for _ in 0..10 {
        assert_eq!(w.put_plan(&token, "anthropic", &plan_token()).await.0, 200);
    }
    let (s, body) = w.put_plan(&token, "anthropic", &plan_token()).await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (429, Some("rate_limited")),
        "{body}"
    );
}

#[tokio::test]
async fn an_anthropic_thread_of_a_user_with_a_plan_runs_claude_code_for_life() {
    let db = need_db!();
    let w = start(db).await;
    let (_, token) = w.app.user();
    // No plan, no key, no server key: nothing runs Anthropic's models.
    let (s, body) = w.thread_on(&token, OPUS).await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("model_account_missing")),
        "{body}"
    );

    w.connected(&token).await;
    let (s, models) = w.app.get(&token, "/v1/models").await;
    assert_eq!(s, 200);
    let opus = models["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == OPUS)
        .unwrap();
    assert_eq!(opus["available"], true, "the plan runs it");
    let (s, thread) = w.thread_on(&token, OPUS).await;
    assert_eq!(s, 201, "{thread}");
    assert_eq!(thread["harness"], "claude_code");
    // A thread with no model gets the default, Anthropic's, on the plan.
    let id = Uuid::new_v4();
    let (s, thread) = w.app.post(&token, "/v1/threads", json!({ "id": id })).await;
    assert_eq!(
        (s, thread["harness"].as_str()),
        (201, Some("claude_code")),
        "{thread}"
    );

    // It may change to another of Anthropic's models, and to no other.
    let (s, body) = w
        .app
        .patch(&token, &format!("/v1/threads/{id}"), json!({ "model": SONNET }))
        .await;
    assert_eq!(s, 200, "{body}");
    let (s, body) = w
        .app
        .patch(&token, &format!("/v1/threads/{id}"), json!({ "model": GPT }))
        .await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("invalid_request")),
        "{body}"
    );

    // A plan Anthropic refused: new threads run Pi (and here, with no key
    // anywhere, cannot run), while the Claude Code thread keeps its harness.
    sqlx::query("UPDATE claude_plans SET status = 'needs_sign_in'")
        .execute(&w.app.db.pool)
        .await
        .unwrap();
    let (s, body) = w.thread_on(&token, OPUS).await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("model_account_missing")),
        "{body}"
    );
    let (s, thread) = w.app.get(&token, &format!("/v1/threads/{id}")).await;
    assert_eq!((s, thread["harness"].as_str()), (200, Some("claude_code")));
    // With no plan and no key of their own it cannot change model either.
    let (s, body) = w
        .app
        .patch(&token, &format!("/v1/threads/{id}"), json!({ "model": OPUS }))
        .await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("model_account_missing")),
        "{body}"
    );

    // With a key of their own, a new thread runs Pi on it.
    let key = format!("sk-ant-api03-fake-{}", Uuid::new_v4().simple());
    w.anthropic.accept_key(&key);
    assert_eq!(w.put_key(&token, &key).await.0, 200);
    let (s, thread) = w.thread_on(&token, OPUS).await;
    assert_eq!((s, thread["harness"].as_str()), (201, Some("pi")), "{thread}");
    // And the Claude Code thread may change model again, on that key.
    let (s, body) = w
        .app
        .patch(&token, &format!("/v1/threads/{id}"), json!({ "model": OPUS }))
        .await;
    assert_eq!(s, 200, "{body}");
}

#[tokio::test]
async fn with_claude_code_off_every_thread_runs_pi() {
    let db = need_db!();
    let w = start_with(db, false, true).await;
    let (user, token) = w.app.user();
    let key = format!("sk-ant-api03-fake-{}", Uuid::new_v4().simple());
    w.anthropic.accept_key(&key);
    assert_eq!(w.put_key(&token, &key).await.0, 200);
    // A plan left from when it was on.
    sqlx::query(
        "INSERT INTO claude_plans (user_id, ciphertext, nonce, key_version)
         VALUES ($1, decode(repeat('00', 17), 'hex'), decode(repeat('00', 12), 'hex'), 1)",
    )
    .bind(user)
    .execute(&w.app.db.pool)
    .await
    .unwrap();
    let (s, thread) = w.thread_on(&token, OPUS).await;
    assert_eq!((s, thread["harness"].as_str()), (201, Some("pi")), "{thread}");
    // Still shown, so the user can remove it.
    let a = w.anthropic(&token).await;
    assert_eq!(a["methods"], json!(["api_key"]));
    assert_eq!(a["claude_plan"]["status"], "ok");
    // A Claude Code thread from when it was on gets no token now: it goes
    // on on the user's own key.
    let id: Uuid = thread["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("UPDATE threads SET harness = 'claude_code' WHERE id = $1")
        .bind(id)
        .execute(&w.app.db.pool)
        .await
        .unwrap();
    let (mut d, _) = w.app.running_daemon(&token, id).await;
    assert_eq!(plan_get(&mut d, 1).await, json!({ "user_key": true }));
}

#[tokio::test]
async fn the_plan_token_goes_only_to_the_owners_claude_code_threads() {
    let log = capture_log();
    let db = need_db!();
    let w = start(db).await;
    let (_, alice) = w.app.user();
    let (_, bob) = w.app.user();
    let key = format!("sk-ant-api03-fake-{}", Uuid::new_v4().simple());
    w.anthropic.accept_key(&key);
    // Alice's Pi thread, on her key, from before her plan.
    assert_eq!(w.put_key(&alice, &key).await.0, 200);
    let (_, pi) = w.thread_on(&alice, OPUS).await;
    assert_eq!(pi["harness"], "pi");
    let alice_plan = w.connected(&alice).await;
    let bob_plan = w.connected(&bob).await;
    let (_, cc) = w.thread_on(&alice, OPUS).await;
    let (_, bob_cc) = w.thread_on(&bob, OPUS).await;
    let id = |t: &Value| t["id"].as_str().unwrap().parse::<Uuid>().unwrap();

    let (mut d, welcome) = w.app.running_daemon(&alice, id(&cc)).await;
    assert_eq!(welcome.config.harness, nanode_proto::Harness::ClaudeCode);
    assert!(!welcome.config.models.is_empty());
    assert!(
        welcome.config.models.iter().all(|m| m.starts_with("claude-")),
        "{:?}",
        welcome.config.models
    );
    assert!(welcome.config.model_providers.is_empty());
    let got = plan_get(&mut d, 1).await;
    assert_eq!(got, json!({ "token": alice_plan, "user_key": true }));

    let (mut pd, welcome) = w.app.running_daemon(&alice, id(&pi)).await;
    assert_eq!(welcome.config.harness, nanode_proto::Harness::Pi);
    assert!(
        welcome.config.models.iter().any(|m| m == GPT),
        "{:?}",
        welcome.config.models
    );
    assert_eq!(plan_get(&mut pd, 1).await, json!({ "user_key": true }));

    let (mut bd, _) = w.app.running_daemon(&bob, id(&bob_cc)).await;
    assert_eq!(
        plan_get(&mut bd, 1).await,
        json!({ "token": bob_plan, "user_key": false })
    );

    // Never stored as a request's answer, never logged.
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM daemon_requests WHERE key LIKE 'cp-%'")
        .fetch_one(&w.app.db.pool)
        .await
        .unwrap();
    assert_eq!(stored, 0);
    for t in [&alice_plan, &bob_plan] {
        assert!(rows_holding(&w.app.db.pool, t).await.is_empty());
        assert!(!log.contains(t), "a plan token reached the log");
    }

    // A refused plan gives no token.
    sqlx::query("UPDATE claude_plans SET status = 'needs_sign_in'")
        .execute(&w.app.db.pool)
        .await
        .unwrap();
    assert_eq!(plan_get(&mut d, 2).await, json!({ "user_key": true }));
}

#[tokio::test]
async fn reports_move_the_plans_status() {
    let db = need_db!();
    let w = start(db).await;
    let (_, token) = w.app.user();
    let plan = w.connected(&token).await;
    let (_, cc) = w.thread_on(&token, OPUS).await;
    let thread = cc["id"].as_str().unwrap().parse().unwrap();
    let (mut d, _) = w.app.running_daemon(&token, thread).await;
    let at = w.anthropic(&token).await["claude_plan"]["connected_at"]
        .as_str()
        .unwrap()
        .to_owned();

    let resets = hence(3);
    assert!(report(&mut d, 1, &at, "limited", Some(&resets)).await.ok);
    let p = &w.anthropic(&token).await["claude_plan"];
    assert_eq!(
        (p["status"].as_str(), p["resets_at"].as_str()),
        (Some("limited"), Some(resets.as_str()))
    );
    // Still given out while limited: the daemon goes back to it at reset.
    assert_eq!(
        plan_get(&mut d, 2).await,
        json!({ "token": plan, "resets_at": resets, "user_key": false })
    );
    // A limited plan still makes Claude Code threads.
    assert_eq!(w.thread_on(&token, OPUS).await.1["harness"], "claude_code");

    assert!(report(&mut d, 3, &at, "ok", None).await.ok);
    let p = &w.anthropic(&token).await["claude_plan"];
    assert_eq!((p["status"].as_str(), p.get("resets_at")), (Some("ok"), None));

    // `limited` takes a reset time to come: none, or one gone, is refused.
    for (id, resets_at) in [(4, None), (5, Some("2020-01-01T00:00:00.000Z"))] {
        let res = report(&mut d, id, &at, "limited", resets_at).await;
        assert_eq!(
            res.error.map(|e| e.code.as_str().to_owned()).as_deref(),
            Some("invalid_request")
        );
    }
    // One past any plan's window is cut to eight days.
    assert!(
        report(&mut d, 6, &at, "limited", Some("2999-01-01T00:00:00.000Z"))
            .await
            .ok
    );
    let p = &w.anthropic(&token).await["claude_plan"];
    let until = nanode_proto::time::parse_ts(p["resets_at"].as_str().unwrap()).unwrap();
    assert!(until <= chrono::Utc::now() + chrono::Duration::days(8), "{p}");
    assert!(report(&mut d, 7, &at, "ok", None).await.ok);
    assert_eq!(
        plan_get(&mut d, 8).await,
        json!({ "token": plan, "user_key": false })
    );

    assert!(report(&mut d, 9, &at, "refused", None).await.ok);
    assert_eq!(
        w.anthropic(&token).await["claude_plan"]["status"],
        "needs_sign_in"
    );
    // New threads no longer run Claude Code.
    let (s, body) = w.thread_on(&token, OPUS).await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("model_account_missing")),
        "{body}"
    );
    // Connecting again starts over.
    w.connected(&token).await;
    assert_eq!(w.anthropic(&token).await["claude_plan"]["status"], "ok");
}

#[tokio::test]
async fn a_report_about_a_replaced_token_changes_nothing() {
    let db = need_db!();
    let w = start(db).await;
    let (_, token) = w.app.user();
    w.connected(&token).await;
    let (_, cc) = w.thread_on(&token, OPUS).await;
    let thread = cc["id"].as_str().unwrap().parse().unwrap();
    let (mut d, _) = w.app.running_daemon(&token, thread).await;
    let old = w.anthropic(&token).await["claude_plan"]["connected_at"]
        .as_str()
        .unwrap()
        .to_owned();
    // The user pastes a new token while a run on the old one goes on.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let new = w.connected(&token).await;
    let now = w.anthropic(&token).await["claude_plan"]["connected_at"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(old, now);
    // The old run's refusal is taken and does not touch the new plan.
    assert!(report(&mut d, 1, &old, "refused", None).await.ok);
    assert!(report(&mut d, 2, &old, "limited", Some(&hence(2))).await.ok);
    assert_eq!(w.anthropic(&token).await["claude_plan"]["status"], "ok");
    assert_eq!(plan_get(&mut d, 3).await["token"], json!(new));
}

#[tokio::test]
async fn only_a_claude_code_thread_reports() {
    let db = need_db!();
    let w = start(db).await;
    let (_, token) = w.app.user();
    let key = format!("sk-ant-api03-fake-{}", Uuid::new_v4().simple());
    w.anthropic.accept_key(&key);
    assert_eq!(w.put_key(&token, &key).await.0, 200);
    let (_, pi) = w.thread_on(&token, OPUS).await;
    w.connected(&token).await;
    let (mut d, _) = w
        .app
        .running_daemon(&token, pi["id"].as_str().unwrap().parse().unwrap())
        .await;
    let at = w.anthropic(&token).await["claude_plan"]["connected_at"]
        .as_str()
        .unwrap()
        .to_owned();
    let res = report(&mut d, 1, &at, "refused", None).await;
    assert!(!res.ok);
    assert_eq!(res.error.unwrap().code.as_str(), "invalid_request");
    assert_eq!(w.anthropic(&token).await["claude_plan"]["status"], "ok");
}

#[tokio::test]
async fn claude_plan_changed_reaches_the_users_claude_code_daemons_only() {
    let db = need_db!();
    let w = start(db).await;
    let (_, alice) = w.app.user();
    let (_, bob) = w.app.user();
    let key = format!("sk-ant-api03-fake-{}", Uuid::new_v4().simple());
    w.anthropic.accept_key(&key);
    assert_eq!(w.put_key(&alice, &key).await.0, 200);
    let (_, pi) = w.thread_on(&alice, OPUS).await;
    w.connected(&alice).await;
    w.connected(&bob).await;
    let (_, cc) = w.thread_on(&alice, OPUS).await;
    let (_, bob_cc) = w.thread_on(&bob, OPUS).await;
    let id = |t: &Value| t["id"].as_str().unwrap().parse::<Uuid>().unwrap();
    let (mut ad, _) = w.app.running_daemon(&alice, id(&cc)).await;
    let (mut pd, _) = w.app.running_daemon(&alice, id(&pi)).await;
    let (mut bd, _) = w.app.running_daemon(&bob, id(&bob_cc)).await;
    let quiet = Duration::from_millis(300);
    let bob_at = nanode_proto::time::parse_ts(
        w.anthropic(&bob).await["claude_plan"]["connected_at"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    for d in [&mut ad, &mut pd, &mut bd] {
        d.drain(quiet).await;
    }

    // A new plan, removing it, a new key, removing the key: each tells
    // Alice's Claude Code daemon, and no other.
    w.connected(&alice).await;
    assert_eq!(changes(&ad.drain(quiet).await), 1);
    assert_eq!(
        w.app
            .delete(&alice, "/v1/model-accounts/anthropic/claude-plan")
            .await
            .0,
        204
    );
    assert_eq!(changes(&ad.drain(quiet).await), 1);
    assert_eq!(w.put_key(&alice, &key).await.0, 200);
    assert_eq!(changes(&ad.drain(quiet).await), 1);
    assert_eq!(w.app.delete(&alice, "/v1/model-accounts/anthropic").await.0, 204);
    assert_eq!(changes(&ad.drain(quiet).await), 1);
    // Nothing removed, nothing sent.
    assert_eq!(
        w.app
            .delete(&alice, "/v1/model-accounts/anthropic/claude-plan")
            .await
            .0,
        204
    );
    assert_eq!(changes(&ad.drain(quiet).await), 0);
    assert_eq!(changes(&pd.drain(quiet).await), 0);
    assert_eq!(changes(&bd.drain(quiet).await), 0);

    // A report that moves Bob's plan tells his Claude Code daemons; one
    // that changes nothing does not. (The notice may come before the
    // answer, so both are counted from one drain.)
    let send = |id: u64, status: &str, resets_at: Option<&str>| {
        DaemonToControl::Req(DaemonRequest {
            id,
            key: format!("cp-{id}-{}", Uuid::new_v4().simple()),
            call: DaemonCall::ClaudePlanReport(ClaudePlanReportParams {
                status: ClaudePlanReportStatus::from(status),
                connected_at: bob_at,
                resets_at: resets_at.map(|t| nanode_proto::time::parse_ts(t).unwrap()),
            }),
        })
    };
    let answered = |m: &[ControlToDaemon], id: u64| {
        m.iter()
            .any(|m| matches!(m, ControlToDaemon::Res(r) if r.id == id && r.ok))
    };
    bd.send(&send(1, "ok", None)).await;
    let got = bd.drain(quiet).await;
    assert!(answered(&got, 1));
    assert_eq!(changes(&got), 0);
    bd.send(&send(2, "limited", Some(&hence(4)))).await;
    let got = bd.drain(quiet).await;
    assert!(answered(&got, 2));
    assert_eq!(changes(&got), 1);
}

#[tokio::test]
async fn deleting_the_user_removes_the_plan() {
    let db = need_db!();
    let w = start(db).await;
    let (user, token) = w.app.user();
    w.connected(&token).await;
    sqlx::query("DELETE FROM auth.users WHERE id = $1")
        .bind(user)
        .execute(&w.app.db.pool)
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM claude_plans WHERE user_id = $1")
        .bind(user)
        .fetch_one(&w.app.db.pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn the_tables_refuse_what_is_not_a_plan_or_a_harness() {
    let db = need_db!();
    let w = start(db).await;
    let (user, _) = w.app.user();
    let (_, other) = w.app.user();
    w.connected(&other).await;
    for sql in [
        "INSERT INTO claude_plans (user_id, status, ciphertext, nonce, key_version)
         VALUES ($1, 'paused', decode(repeat('00', 17), 'hex'), decode(repeat('00', 12), 'hex'), 1)",
        "INSERT INTO claude_plans (user_id, ciphertext, nonce, key_version)
         VALUES ($1, decode(repeat('00', 529), 'hex'), decode(repeat('00', 12), 'hex'), 1)",
    ] {
        assert!(
            sqlx::query(sql).bind(user).execute(&w.app.db.pool).await.is_err(),
            "{sql}"
        );
    }
    let thread = w.app.thread(&other).await;
    let bad = sqlx::query("UPDATE threads SET harness = 'codex' WHERE id = $1")
        .bind(thread)
        .execute(&w.app.db.pool)
        .await;
    assert!(bad.is_err());
}

/// Decision 0032, rule 4: a Claude Code thread's calls through the proxy
/// run on the user's own key, never the server's, though the server has one.
#[tokio::test]
async fn a_claude_code_threads_calls_never_run_on_the_servers_key() {
    let db = need_db!();
    let w = start_keyed(db, true, true, true).await;
    let (user, token) = w.app.user();
    w.connected(&token).await;
    let (_, cc) = w.thread_on(&token, OPUS).await;
    assert_eq!(cc["harness"], "claude_code");
    let thread: Uuid = cc["id"].as_str().unwrap().parse().unwrap();
    let (_d, _) = w.app.running_daemon(&token, thread).await;
    let row = w.app.core.store.thread(thread).await.unwrap().unwrap();
    let proxy_token = w
        .app
        .core
        .signer
        .mint(TokenKind::Proxy, thread, user, row.generation, Utc::now())
        .0;
    let body = json!({
        "model": OPUS,
        "max_tokens": 64,
        "messages": [{"role": "user", "content": "hi"}],
    });
    let call = |path: &'static str| {
        w.app
            .http
            .post(w.app.url(path))
            .bearer_auth(&proxy_token)
            .header(
                "anthropic-beta",
                "oauth-2025-04-20,interleaved-thinking-2025-05-14",
            )
            .json(&body)
            .send()
    };
    let messages = "/v1/proxy/anthropic/v1/messages?beta=true";
    let count = "/v1/proxy/anthropic/v1/messages/count_tokens?beta=true";
    w.anthropic.clear();
    for path in [messages, count] {
        let r = call(path).await.unwrap();
        assert_eq!(r.status(), 403, "{path}");
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error"]["code"], "model_account_missing", "{v}");
    }
    assert!(w.anthropic.calls().is_empty(), "nothing reached Anthropic");

    // With a key of their own, both run on it; only the call is metered.
    let key = format!("sk-ant-api03-fake-{}", Uuid::new_v4().simple());
    w.anthropic.accept_key(&key);
    assert_eq!(w.put_key(&token, &key).await.0, 200);
    w.anthropic.clear();
    for path in [messages, count] {
        let r = call(path).await.unwrap();
        assert_eq!(r.status(), 200, "{path}");
        let _ = r.bytes().await.unwrap();
    }
    assert!(
        w.app
            .core
            .in_flight
            .wait_idle(thread, Duration::from_secs(10))
            .await
    );
    let calls = w.anthropic.calls();
    assert_eq!(
        calls.iter().map(|c| c.endpoint).collect::<Vec<_>>(),
        [Endpoint::Messages, Endpoint::CountTokens]
    );
    for c in &calls {
        let header = |name: &str| c.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
        assert_eq!(header("x-api-key"), Some(key.as_str()));
        assert_eq!(header("anthropic-beta"), Some("interleaved-thinking-2025-05-14"));
    }
    let paid: Vec<String> = sqlx::query_scalar("SELECT paid_by FROM usage_ledger WHERE thread_id = $1")
        .bind(thread)
        .fetch_all(&w.app.db.pool)
        .await
        .unwrap();
    assert_eq!(paid, ["user_key"]);
}
