//! The sandbox and storage meters, the usage endpoints and budgets, against
//! real Postgres, with time supplied by the test where it matters.
//!
//! The rates are the test's own (`NANODE_RATES_FILE`): a `stub` machine of
//! size `medium` costs 1000 micro-dollars a second running and 100 paused,
//! and storage costs 1 micro-dollar per GiB-second, so every amount is
//! easy to check by hand.

mod common;

use std::collections::{BTreeSet, HashMap};
use std::io::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use common::{TestApp, TestDb, WAIT};
use futures_util::StreamExt as _;
use nanode_control::backend::StoreBackend;
use nanode_control::capsule::{CapsuleLimits, CapsuleThread, Capsules, service};
use nanode_control::metering::{RateTable, meter_running, meter_running_to};
use nanode_control::objects::ObjectStore;
use nanode_control::objects::memory::MemoryStore;
use nanode_control::seams::{GateError, ModelCall, ModelUsage, PaidBy, ThreadGrant};
use nanode_control::store::{DueThreads, Store};
use nanode_control::tokens::TokenKind;
use nanode_fakes::anthropic::{FakeAnthropic, FakeAnthropicConfig, script};
use nanode_proto::capsule::{MANIFEST_SCHEMA, Manifest, Sha256Hex};
use nanode_proto::daemon::{BlobSize, CapsuleBegin, CapsuleCommit};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

const RATES: &str = r#"{
  "storage_usd_per_gib_month": 2.628,
  "providers": {
    "stub": {
      "running": { "vcpu_hour": 3.6 },
      "paused": { "disk_gib_hour": 0.36 },
      "sizes": { "medium": { "vcpus": 1, "memory_gib": 1, "disk_gib": 1 } }
    }
  }
}"#;

/// Micro-dollars a second.
const RUNNING: i64 = 1000;
const PAUSED: i64 = 100;
const GIB: i64 = 1 << 30;

fn rates() -> RateTable {
    let mut table = RateTable::builtin();
    table.apply_override(RATES).expect("test rates");
    table
}

fn t(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

fn secs(n: i64) -> chrono::Duration {
    chrono::Duration::seconds(n)
}

/// The periodic write as at `now`, by a database whose clock reads `now`
/// too.
async fn meter_at(
    store: &Store,
    due: &DueThreads,
    now: DateTime<Utc>,
) -> nanode_control::store::StoreResult<Vec<nanode_control::store::ThreadRow>> {
    meter_running_to(store, due, now, Some(now)).await
}

fn busy() -> DueThreads {
    DueThreads {
        due: 1,
        busy: 1,
        next_at: None,
    }
}

// ---- Fixtures ---------------------------------------------------------------

/// A user and a thread written straight into the database.
async fn user_and_thread(pool: &PgPool) -> (Uuid, Uuid) {
    let user = Uuid::new_v4();
    sqlx::query("INSERT INTO auth.users (id) VALUES ($1)")
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
    (user, thread_of(pool, user).await)
}

/// Another thread of `user`, `active` at generation 0.
async fn thread_of(pool: &PgPool, user: Uuid) -> Uuid {
    let thread = Uuid::new_v4();
    sqlx::query("INSERT INTO threads (id, user_id, title, model, state) VALUES ($1, $2, 't', 'm', 'active')")
        .bind(thread)
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
    thread
}

/// A `stub` machine of size `medium` for the thread, created at `at`.
async fn machine(store: &Store, thread: Uuid, generation: i64, at: DateTime<Utc>) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sandboxes (id, thread_id, generation, key, provider, state, size, created_at)
         VALUES ($1, $2, $3, $4, 'stub', 'creating', 'medium', $5)",
    )
    .bind(id)
    .bind(thread)
    .bind(generation)
    .bind(format!("nanode-{thread}-{generation}"))
    .bind(at)
    .execute(store.pool())
    .await
    .unwrap();
    store
        .sandbox_created(id, "stub", &format!("ref-{id}"))
        .await
        .unwrap();
    id
}

fn model_call(thread: Uuid, user: Uuid, cost: i64, at: DateTime<Utc>) -> ModelCall {
    ModelCall {
        thread_id: thread,
        user_id: user,
        turn_id: Some(Uuid::new_v4()),
        model: "m".to_owned(),
        usage: ModelUsage {
            input_tokens: cost / 10,
            output_tokens: cost / 100,
            cache_read_tokens: 3,
            cache_write_tokens: 1,
        },
        cost_usd_micros: cost,
        status: 200,
        provider_request_id: None,
        started_at: at - secs(2),
        finished_at: at,
        estimated: false,
        paid_by: PaidBy::UserKey,
    }
}

/// `(state, seconds, cost)` of the machine's ledger rows, oldest first.
async fn sandbox_rows(pool: &PgPool, sandbox: Uuid) -> Vec<(String, i64, i64)> {
    sqlx::query_as(
        "SELECT meta->>'state', seconds, cost_usd_micros FROM usage_ledger
         WHERE sandbox_id = $1 ORDER BY span_from",
    )
    .bind(sandbox)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The thread's totals columns: model cost, sandbox seconds, sandbox cost,
/// stored bytes.
async fn totals(pool: &PgPool, thread: Uuid) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT model_cost_usd_micros, sandbox_secs, sandbox_cost_usd_micros, stored_bytes
         FROM threads WHERE id = $1",
    )
    .bind(thread)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The same four amounts summed from the ledger.
async fn ledger_sums(pool: &PgPool, thread: Uuid) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT COALESCE(sum(cost_usd_micros) FILTER (WHERE kind = 'model'), 0)::bigint,
                COALESCE(sum(seconds) FILTER (WHERE kind = 'sandbox'), 0)::bigint,
                COALESCE(sum(cost_usd_micros) FILTER (WHERE kind = 'sandbox'), 0)::bigint,
                COALESCE((SELECT bytes FROM usage_ledger WHERE thread_id = $1 AND kind = 'storage'
                          ORDER BY ts DESC LIMIT 1), 0)
         FROM usage_ledger WHERE thread_id = $1",
    )
    .bind(thread)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The service with the test's rates. A deleted thread's daemon is not
/// waited for long.
async fn app(db: TestDb) -> (TestApp, tempfile::NamedTempFile) {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(RATES.as_bytes()).unwrap();
    let app = start(db, &file).await;
    (app, file)
}

async fn start(db: TestDb, rates: &tempfile::NamedTempFile) -> TestApp {
    let path = rates.path().to_owned();
    TestApp::start_full(
        db,
        |t| t.shutdown_wait = Duration::from_millis(100),
        move |c| c.rates_path = Some(path),
        None,
    )
    .await
}

/// Stop the service and build another on the same database.
async fn restart(app: TestApp, rates: &tempfile::NamedTempFile) -> TestApp {
    let TestApp { db, core, .. } = app;
    core.shutdown.cancel();
    start(db, rates).await
}

// ---- The sandbox meter ------------------------------------------------------

#[tokio::test]
async fn sandbox_rows_add_up_to_the_time_in_each_state_across_a_restart() {
    let db = need_db!();
    let (app, rates_file) = app(db).await;
    let pool = app.db.pool.clone();
    let (_, thread) = user_and_thread(&pool).await;
    let t0 = t("2031-03-03T10:00:00.400Z");
    let store = app.core.store.clone();
    let sandbox = machine(&store, thread, 1, t0).await;

    // Runs 7 minutes (a periodic row), then 3 more until it pauses.
    let moved = meter_at(&store, &busy(), t0 + secs(420)).await.unwrap();
    assert_eq!(moved.len(), 1, "the periodic row moves the thread's totals");
    store.sandbox_paused_at(sandbox, t0 + secs(600)).await.unwrap();

    // A restart in the middle: the new service repeats both writes and
    // nothing changes.
    let app = restart(app, &rates_file).await;
    let store = app.core.store.clone();
    assert!(
        store
            .sandbox_paused_at(sandbox, t0 + secs(600))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        meter_at(&store, &busy(), t0 + secs(420))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(sandbox_rows(&pool, sandbox).await.len(), 2);

    // Paused 30 minutes, then runs 12 minutes and 0.7 seconds, with a
    // periodic row after 10, and is destroyed.
    store.sandbox_resumed_at(sandbox, t0 + secs(2400)).await.unwrap();
    assert!(
        store
            .sandbox_resumed_at(sandbox, t0 + secs(2400))
            .await
            .unwrap()
            .is_none()
    );
    meter_at(&store, &busy(), t0 + secs(3000)).await.unwrap();
    let end = t0 + secs(3120) + chrono::Duration::milliseconds(700);
    store.sandbox_destroyed_at(sandbox, end).await.unwrap();
    assert!(
        store
            .sandbox_destroyed_at(sandbox, end + secs(60))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .sandbox_paused_at(sandbox, end + secs(60))
            .await
            .unwrap()
            .is_none()
    );

    let rows = sandbox_rows(&pool, sandbox).await;
    let r = |s: i64| ("running".to_owned(), s, s * RUNNING);
    let p = |s: i64| ("paused".to_owned(), s, s * PAUSED);
    assert_eq!(rows, vec![r(420), r(180), p(1800), r(600), r(120)]);
    let running: i64 = rows.iter().filter(|r| r.0 == "running").map(|r| r.1).sum();
    assert_eq!(running, 600 + 720, "running wall time, to the second");
    assert_eq!(totals(&pool, thread).await, ledger_sums(&pool, thread).await);
    let (_, secs_total, cost, _) = totals(&pool, thread).await;
    assert_eq!((secs_total, cost), (3120, 1320 * RUNNING + 1800 * PAUSED));
}

#[tokio::test]
async fn a_span_across_the_start_of_a_month_is_split_there() {
    let db = need_db!();
    let store = Store::new(db.pool.clone()).with_rates(rates());
    let (_, thread) = user_and_thread(&db.pool).await;
    let sandbox = machine(&store, thread, 1, t("2031-03-31T23:58:00Z")).await;
    store
        .sandbox_paused_at(sandbox, t("2031-04-01T00:03:00Z"))
        .await
        .unwrap();
    let ts: Vec<(DateTime<Utc>, i64)> =
        sqlx::query_as("SELECT ts, seconds FROM usage_ledger WHERE sandbox_id = $1 ORDER BY ts")
            .bind(sandbox)
            .fetch_all(&db.pool)
            .await
            .unwrap();
    // Each row is dated by its start, so each lies in its own month.
    assert_eq!(
        ts,
        vec![(t("2031-03-31T23:58:00Z"), 120), (t("2031-04-01T00:00:00Z"), 180)]
    );
    let report = store
        .usage_report(
            sqlx::query_scalar("SELECT user_id FROM threads WHERE id = $1")
                .bind(thread)
                .fetch_one(&db.pool)
                .await
                .unwrap(),
            Some(t("2031-04-01T00:00:00Z")),
            None,
        )
        .await
        .unwrap();
    assert_eq!(report.total.sandbox_secs, 180, "April holds April's seconds only");
    let march = store
        .usage_report(
            report_user(&db.pool, thread).await,
            Some(t("2031-03-01T00:00:00Z")),
            Some(t("2031-04-01T00:00:00Z")),
        )
        .await
        .unwrap();
    assert_eq!(march.total.sandbox_secs, 120, "and March March's");
    // The monthly budget agrees with the report.
    let user = report_user(&db.pool, thread).await;
    assert_eq!(
        store
            .month_spend_at(user, t("2031-04-01T00:05:00Z"))
            .await
            .unwrap(),
        180 * RUNNING
    );
}

async fn report_user(pool: &PgPool, thread: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT user_id FROM threads WHERE id = $1")
        .bind(thread)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn two_ticks_at_once_write_one_row() {
    let db = need_db!();
    let (_, thread) = user_and_thread(&db.pool).await;
    let a = Store::new(db.pool.clone()).with_rates(rates());
    let b = Store::new(db.pool.clone()).with_rates(rates());
    let t0 = t("2031-03-03T10:00:00Z");
    let sandbox = machine(&a, thread, 1, t0).await;

    // Two control planes, a fraction of a second apart.
    let late = t0 + secs(400) + chrono::Duration::milliseconds(300);
    let due = busy();
    let (x, y) = tokio::join!(meter_at(&a, &due, t0 + secs(400)), meter_at(&b, &due, late));
    x.unwrap();
    y.unwrap();
    assert_eq!(
        sandbox_rows(&db.pool, sandbox).await,
        vec![("running".to_owned(), 400, 400 * RUNNING)]
    );

    // The same machine's row, asked for twice at once.
    let (x, y) = tokio::join!(
        a.sandbox_tick_at(sandbox, t0 + secs(800)),
        b.sandbox_tick_at(sandbox, t0 + secs(800))
    );
    assert_eq!(
        [x.unwrap().is_some(), y.unwrap().is_some()]
            .iter()
            .filter(|w| **w)
            .count(),
        1
    );
    assert_eq!(sandbox_rows(&db.pool, sandbox).await.len(), 2);
    assert_eq!(
        totals(&db.pool, thread).await,
        ledger_sums(&db.pool, thread).await
    );
}

#[tokio::test]
async fn the_periodic_write_makes_no_query_when_nothing_runs() {
    let db = need_db!();
    let count = Arc::new(AtomicU64::new(0));
    let counted = Store::new(db.counting_pool(count.clone()).await).with_rates(rates());
    // Connecting the pool counts once; only what follows matters.
    let base = count.load(Ordering::SeqCst);
    let n = || count.load(Ordering::SeqCst) - base;
    let now = t("2031-03-03T10:00:00Z");

    // Nothing busy: no query.
    let idle = DueThreads::default();
    for i in 0..5 {
        assert!(
            meter_at(&counted, &idle, now + secs(i * 600))
                .await
                .unwrap()
                .is_empty()
        );
    }
    assert_eq!(n(), 0);

    // Busy, but no machine running yet: one query, then none until the
    // meter's own clock says one could be due.
    meter_at(&counted, &busy(), now).await.unwrap();
    let after_first = n();
    assert!(after_first > 0);
    meter_at(&counted, &busy(), now + secs(60)).await.unwrap();
    meter_at(&counted, &busy(), now + secs(299)).await.unwrap();
    assert_eq!(n(), after_first);

    // A machine started meanwhile is found at the next look.
    let (_, thread) = user_and_thread(&db.pool).await;
    let plain = Store::new(db.pool.clone()).with_rates(rates());
    let sandbox = machine(&plain, thread, 1, now + secs(10)).await;
    meter_at(&counted, &busy(), now + secs(300)).await.unwrap();
    assert!(n() > after_first);
    assert!(
        sandbox_rows(&db.pool, sandbox).await.is_empty(),
        "not due until 5 minutes old"
    );
    // Its row comes due at 310 s; nothing is asked before then.
    let before = n();
    meter_at(&counted, &busy(), now + secs(309)).await.unwrap();
    assert_eq!(n(), before);
    meter_at(&counted, &busy(), now + secs(310)).await.unwrap();
    assert_eq!(
        sandbox_rows(&db.pool, sandbox).await,
        vec![("running".to_owned(), 300, 300 * RUNNING)]
    );
}

#[tokio::test]
async fn a_machine_that_runs_through_the_lifecycle_is_metered() {
    let db = need_db!();
    let (app, _rates) = app(db).await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (_d, _) = app.running_daemon(&token, thread).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let (status, _) = app.delete(&token, &format!("/v1/threads/{thread}")).await;
    assert_eq!(status, 202);
    wait_gone(&app, thread).await;

    // Its machine's time is kept with no thread, and still in the total.
    let (rows, secs_total): (i64, i64) = sqlx::query_as(
        "SELECT count(*), COALESCE(sum(seconds), 0)::bigint FROM usage_ledger
         WHERE user_id = $1 AND kind = 'sandbox' AND thread_id IS NULL",
    )
    .bind(user)
    .fetch_one(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(rows, 1);
    assert!(secs_total >= 1, "{secs_total}");
    let (status, body) = app.get(&token, "/v1/usage").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["threads"], json!([]));
    assert_eq!(body["total"]["sandbox_secs"], json!(secs_total));
    assert_eq!(
        body["total"]["sandbox_cost_usd_micros"],
        json!(secs_total * RUNNING)
    );
}

async fn wait_gone(app: &TestApp, thread: Uuid) {
    tokio::time::timeout(WAIT, async {
        loop {
            let left: i64 = sqlx::query_scalar("SELECT count(*) FROM threads WHERE id = $1")
                .bind(thread)
                .fetch_one(&app.db.pool)
                .await
                .unwrap();
            if left == 0 {
                return;
            }
            app.core.tick().await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("thread deleted in time");
}

// ---- The storage meter ------------------------------------------------------

struct Blob {
    sha: String,
    data: Vec<u8>,
}

fn blob(content: &str) -> Blob {
    let data = content.as_bytes().to_vec();
    Blob {
        sha: hex::encode(Sha256::digest(&data)),
        data,
    }
}

/// A manifest whose session is `blobs[0]` and whose repositories hold the
/// rest.
fn manifest(thread_id: Uuid, blobs: &[&Blob]) -> Manifest {
    let part = |b: &Blob, format: &str| json!({"blob": format!("sha256:{}", b.sha), "bytes": b.data.len(), "format": format});
    let repos: Vec<Value> = blobs[1..]
        .iter()
        .enumerate()
        .map(|(i, b)| {
            json!({
                "path": format!("repo{i}"),
                "pushed": false,
                "bundle": part(b, "git-bundle"),
                "wip_index_commit": "a71b0c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b",
                "wip_worktree_commit": "0d3c4b5a69788796a5b4c3d2e1f0a9b8c7d6e5f4",
            })
        })
        .collect();
    let total: usize = blobs.iter().map(|b| b.data.len()).sum();
    serde_json::from_value(json!({
        "schema": MANIFEST_SCHEMA,
        "thread_id": thread_id,
        "created_at": "2026-12-03T01:02:03.123Z",
        "at_seq": 5,
        "last_input_seq": 0,
        "daemon_version": "0.1.0",
        "harness": {"name": "pi", "version": "1.7.0", "session": part(blobs[0], "tar+zstd"), "session_id": "s-1"},
        "repos": repos,
        "env": {"base_image": "nanode-base:2026-12-01", "installed": {"apt": [], "npm_global": [], "pip": [], "steps": []}},
        "omitted": [],
        "total_bytes": total,
    }))
    .expect("test manifest")
}

async fn write_capsule(caps: &Arc<dyn Capsules>, mem: &MemoryStore, thread: CapsuleThread, blobs: &[&Blob]) {
    let begin = CapsuleBegin {
        blobs: blobs
            .iter()
            .map(|b| BlobSize {
                sha256: Sha256Hex::parse(&b.sha).unwrap(),
                bytes: b.data.len() as u64,
            })
            .collect(),
    };
    let begun = caps.begin(thread, begin).await.unwrap();
    for m in &begun.missing {
        let b = blobs.iter().find(|b| b.sha == m.sha256.as_str()).unwrap();
        mem.insert(
            &nanode_control::objects::blob_key(thread.user_id, thread.thread_id, &b.sha),
            b.data.clone(),
        );
    }
    caps.commit(
        thread,
        CapsuleCommit {
            manifest: manifest(thread.thread_id, blobs),
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn storage_rows_follow_capsules_sweeps_and_deletion() {
    let db = need_db!();
    let store = Store::new(db.pool.clone()).with_rates(rates());
    let mem = Arc::new(MemoryStore::new());
    let limits = CapsuleLimits {
        manifests_kept: 1,
        unreferenced_blob_ttl: Duration::ZERO,
        ..CapsuleLimits::default()
    };
    let caps = service(store.clone(), mem.clone() as Arc<dyn ObjectStore>, limits);
    let (user_id, thread_id) = user_and_thread(&db.pool).await;
    let thread = CapsuleThread {
        thread_id,
        user_id,
        generation: 0,
    };
    let (a, b, c) = (
        blob("session one"),
        blob("bundle shared by both"),
        blob("a later bundle"),
    );
    let len = |x: &Blob| x.data.len() as i64;

    write_capsule(&caps, &mem, thread, &[&a, &b]).await;
    write_capsule(&caps, &mem, thread, &[&c, &b]).await;
    // The first capsule is no longer kept; its session blob goes at the
    // sweep.
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(caps.sweep_blobs().await.unwrap(), 1);
    caps.delete_all(thread).await.unwrap();

    let rows: Vec<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT bytes, span_bytes FROM usage_ledger WHERE thread_id = $1 AND kind = 'storage' ORDER BY ts, bytes",
    )
    .bind(thread_id)
    .fetch_all(&db.pool)
    .await
    .unwrap();
    let ab = len(&a) + len(&b);
    let abc = ab + len(&c);
    let bc = len(&b) + len(&c);
    assert_eq!(
        rows,
        vec![(ab, None), (abc, Some(ab)), (bc, Some(abc)), (0, Some(bc))]
    );
    assert_eq!(totals(&db.pool, thread_id).await.3, 0);
    // Deleting again writes nothing more.
    caps.delete_all(thread).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM usage_ledger WHERE thread_id = $1")
        .bind(thread_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(n, 4);
}

#[tokio::test]
async fn storage_cost_is_byte_seconds_at_the_price() {
    let db = need_db!();
    let store = Store::new(db.pool.clone()).with_rates(rates());
    let (user, thread) = user_and_thread(&db.pool).await;
    let other = thread_of(&db.pool, user).await;
    let t0 = t("2031-03-03T10:00:00Z");
    store.storage_changed(thread, GIB, Some(t0)).await.unwrap();
    store
        .storage_changed(thread, 3 * GIB, Some(t0 + secs(100)))
        .await
        .unwrap();
    // The same bytes again: no row.
    assert!(
        store
            .storage_changed(thread, 3 * GIB, Some(t0 + secs(150)))
            .await
            .unwrap()
            .is_none()
    );
    store
        .storage_changed(thread, 0, Some(t0 + secs(200)))
        .await
        .unwrap();
    store
        .storage_changed(other, 2 * GIB, Some(t0 + secs(300)))
        .await
        .unwrap();

    let cost = |from: i64, to: i64| store.storage_cost(user, t0 + secs(from), t0 + secs(to));
    assert_eq!(cost(0, 200).await.unwrap(), 100 + 300);
    assert_eq!(cost(50, 150).await.unwrap(), 50 + 150);
    // The other thread's open span runs to the end of the range.
    assert_eq!(cost(0, 400).await.unwrap(), 400 + 200);
    assert_eq!(cost(400, 400).await.unwrap(), 0);
    // A deleted thread's spans still count.
    sqlx::query("DELETE FROM threads WHERE id = $1")
        .bind(thread)
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(cost(0, 200).await.unwrap(), 400);
    // Half a GiB for 3 seconds rounds to the nearest micro-dollar.
    store
        .storage_changed(other, GIB / 2, Some(t0 + secs(1000)))
        .await
        .unwrap();
    assert_eq!(cost(1000, 1003).await.unwrap(), 2);
}

// ---- The usage endpoints ----------------------------------------------------

#[tokio::test]
async fn the_usage_endpoints_sum_the_ledger() {
    let db = need_db!();
    let (app, _rates) = app(db).await;
    let store = app.core.store.clone();
    let (user, token) = app.user().await;
    let (stranger, stranger_token) = app.user().await;
    let one = app.thread(&token).await;
    let two = app.thread(&token).await;
    let theirs = app.thread(&stranger_token).await;
    let x = t("2031-03-03T10:00:00Z");

    for (thread, owner, cost, at) in [
        (one, user, 1_000, x - secs(1)),
        (one, user, 2_000, x),
        (two, user, 4_000, x + secs(1)),
        (two, user, 8_000, x + secs(10)),
        (theirs, stranger, 16_000, x),
    ] {
        store
            .record_model_call(&model_call(thread, owner, cost, at))
            .await
            .unwrap();
    }
    // Thread two runs a machine for 50 seconds, from x - 30.
    let sandbox = machine(&store, two, 1, x - secs(30)).await;
    store.sandbox_destroyed_at(sandbox, x + secs(20)).await.unwrap();
    store.storage_changed(one, 4096, Some(x)).await.unwrap();

    let usage = |q: &'static str| {
        let (app, token) = (&app, token.clone());
        async move {
            let (status, body) = app.get(&token, &format!("/v1/usage{q}")).await;
            assert_eq!(status, 200, "{body}");
            body
        }
    };
    let all = usage("").await;
    let listed: Vec<Value> = all["threads"].as_array().unwrap().clone();
    let ids: BTreeSet<String> = listed
        .iter()
        .map(|t| t["thread_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        ids,
        BTreeSet::from([one.to_string(), two.to_string()]),
        "another user's threads never appear"
    );
    let by_id: HashMap<String, Value> = listed
        .iter()
        .map(|t| (t["thread_id"].as_str().unwrap().to_owned(), t["usage"].clone()))
        .collect();
    assert_eq!(by_id[&one.to_string()]["model_cost_usd_micros"], json!(3_000));
    assert_eq!(by_id[&one.to_string()]["model_calls"], json!(2));
    assert_eq!(by_id[&one.to_string()]["stored_bytes"], json!(4096));
    assert_eq!(by_id[&two.to_string()]["model_cost_usd_micros"], json!(12_000));
    assert_eq!(by_id[&two.to_string()]["sandbox_secs"], json!(50));
    assert_eq!(
        by_id[&two.to_string()]["sandbox_cost_usd_micros"],
        json!(50 * RUNNING)
    );
    // The total is the sum of the rows.
    for field in [
        "input_tokens",
        "output_tokens",
        "cache_read_tokens",
        "cache_write_tokens",
        "model_calls",
        "model_cost_usd_micros",
        "sandbox_secs",
        "sandbox_cost_usd_micros",
        "stored_bytes",
    ] {
        let sum: i64 = listed.iter().map(|t| t["usage"][field].as_i64().unwrap()).sum();
        assert_eq!(all["total"][field].as_i64().unwrap(), sum, "{field}");
    }
    // Each thread's own endpoint agrees with its line, and with its totals.
    for thread in [one, two] {
        let (status, body) = app.get(&token, &format!("/v1/threads/{thread}/usage")).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body, by_id[&thread.to_string()]);
        let (_, thread_body) = app.get(&token, &format!("/v1/threads/{thread}")).await;
        assert_eq!(thread_body["usage"], body);
    }
    let (status, _) = app.get(&token, &format!("/v1/threads/{theirs}/usage")).await;
    assert_eq!(status, 404);

    // `from` is inclusive and `to` exclusive, at the exact instant.
    let at_x = usage("?from=2031-03-03T10:00:00Z&to=2031-03-03T10:00:01Z").await;
    assert_eq!(at_x["total"]["model_cost_usd_micros"], json!(2_000));
    let before_x = usage("?to=2031-03-03T10:00:00Z").await;
    assert_eq!(before_x["total"]["model_cost_usd_micros"], json!(1_000));
    let from_x = usage("?from=2031-03-03T10:00:00Z").await;
    assert_eq!(from_x["total"]["model_cost_usd_micros"], json!(14_000));
    assert_eq!(
        from_x["total"]["sandbox_secs"],
        json!(0),
        "the machine's row is dated by its start, x - 30"
    );
    assert_eq!(before_x["total"]["sandbox_secs"], json!(50));
    let empty = usage("?from=2031-03-03T10:00:00Z&to=2031-03-03T10:00:00Z").await;
    assert_eq!(empty["total"]["model_calls"], json!(0));
    let (status, body) = app
        .get(
            &token,
            "/v1/usage?from=2031-03-03T10:00:01Z&to=2031-03-03T10:00:00Z",
        )
        .await;
    assert_eq!(
        (status, body["error"]["code"].clone()),
        (400, json!("invalid_request"))
    );
    let (status, _) = app.get(&token, "/v1/usage?from=yesterday").await;
    assert_eq!(status, 400);

    // A deleted thread's spend stays in the total; it is not listed.
    let (status, _) = app.delete(&token, &format!("/v1/threads/{two}")).await;
    assert_eq!(status, 202);
    wait_gone(&app, two).await;
    let after = usage("").await;
    let ids: Vec<&str> = after["threads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["thread_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![one.to_string().as_str()]);
    assert_eq!(after["total"]["model_cost_usd_micros"], json!(15_000));
    assert_eq!(after["total"]["sandbox_secs"], json!(50));
    assert_eq!(after["total"]["model_calls"], json!(4));

    // The stranger sees only their own.
    let (_, theirs_body) = app.get(&stranger_token, "/v1/usage").await;
    assert_eq!(theirs_body["total"]["model_cost_usd_micros"], json!(16_000));
    let _ = stranger;
}

// ---- Budgets ----------------------------------------------------------------

async fn notices(pool: &PgPool, thread: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT data->>'message' FROM events
         WHERE thread_id = $1 AND type = 'notice' AND data->>'code' = 'budget_exceeded' ORDER BY seq",
    )
    .bind(thread)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn set_budgets(app: &TestApp, token: &str, thread_budget: i64, monthly: i64) {
    let (status, body) = app
        .patch(
            token,
            "/v1/me/settings",
            json!({ "thread_budget_usd_micros": thread_budget, "monthly_budget_usd_micros": monthly }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
}

fn grant(thread: Uuid, user: Uuid) -> ThreadGrant {
    ThreadGrant {
        thread_id: thread,
        user_id: user,
        model: "m".to_owned(),
        effort: None,
        repo: None,
        harness: nanode_proto::Harness::Pi,
    }
}

#[tokio::test]
async fn a_thread_budget_stops_its_thread_once_and_a_raise_lets_it_run() {
    let db = need_db!();
    let (app, _rates) = app(db).await;
    let (pool, store) = (app.db.pool.clone(), app.core.store.clone());
    let backend = StoreBackend::new(app.core.clone());
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let sibling = app.thread(&token).await;
    let now = t("2031-03-03T10:00:00Z");
    let check = |thread: Uuid| {
        let backend = &backend;
        async move { backend.check_budget_at(&grant(thread, user), now).await }
    };

    // No budget: anything goes.
    store
        .record_model_call(&model_call(thread, user, 40_000, now))
        .await
        .unwrap();
    assert_eq!(check(thread).await, Ok(()));

    set_budgets(&app, &token, 50_000, 0).await;
    assert_eq!(check(thread).await, Ok(()));
    // A call in flight when the budget is crossed is charged in full; the
    // next is refused. The sandbox's cost counts too.
    let sandbox = machine(&store, thread, 1, now - secs(5)).await;
    store.sandbox_destroyed_at(sandbox, now).await.unwrap();
    assert_eq!(check(thread).await, Ok(()), "45 000 of 50 000");
    store
        .record_model_call(&model_call(thread, user, 20_000, now))
        .await
        .unwrap();
    assert_eq!(check(thread).await, Err(GateError::BudgetExceeded));
    assert_eq!(check(thread).await, Err(GateError::BudgetExceeded));
    let posted = notices(&pool, thread).await;
    assert_eq!(posted.len(), 1, "one notice per period: {posted:?}");
    assert!(posted[0].contains("$0.05"), "{}", posted[0]);
    // The budget is per thread.
    assert_eq!(check(sibling).await, Ok(()));
    assert!(notices(&pool, sibling).await.is_empty());

    // Raised: it runs again at once, and a new budget spent is a new notice.
    set_budgets(&app, &token, 100_000, 0).await;
    assert_eq!(check(thread).await, Ok(()));
    store
        .record_model_call(&model_call(thread, user, 40_000, now))
        .await
        .unwrap();
    assert_eq!(check(thread).await, Err(GateError::BudgetExceeded));
    assert_eq!(notices(&pool, thread).await.len(), 2);

    // Zero means none.
    set_budgets(&app, &token, 0, 0).await;
    assert_eq!(check(thread).await, Ok(()));
    assert_eq!(notices(&pool, thread).await.len(), 2);
}

#[tokio::test]
async fn a_monthly_budget_counts_the_calendar_month_and_resets() {
    let db = need_db!();
    let (app, _rates) = app(db).await;
    let (pool, store) = (app.db.pool.clone(), app.core.store.clone());
    let backend = StoreBackend::new(app.core.clone());
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let other = app.thread(&token).await;
    let check = |thread: Uuid, now: DateTime<Utc>| {
        let backend = &backend;
        async move { backend.check_budget_at(&grant(thread, user), now).await }
    };
    set_budgets(&app, &token, 0, 100_000).await;

    // Last month's spend does not count this month.
    store
        .record_model_call(&model_call(thread, user, 500_000, t("2031-02-28T23:59:59Z")))
        .await
        .unwrap();
    let march = t("2031-03-10T00:00:00Z");
    assert_eq!(check(thread, march).await, Ok(()));
    // This month's spend, on any thread of the user, does; the one notice
    // goes on the thread that asked.
    store
        .record_model_call(&model_call(other, user, 60_000, t("2031-03-01T00:00:00Z")))
        .await
        .unwrap();
    assert_eq!(check(thread, march).await, Ok(()));
    store
        .record_model_call(&model_call(thread, user, 40_000, t("2031-03-09T00:00:00Z")))
        .await
        .unwrap();
    assert_eq!(check(thread, march).await, Err(GateError::BudgetExceeded));
    assert_eq!(
        check(thread, march + secs(60)).await,
        Err(GateError::BudgetExceeded)
    );
    assert_eq!(check(other, march).await, Err(GateError::BudgetExceeded));
    let posted = notices(&pool, thread).await;
    assert_eq!(posted.len(), 1);
    assert!(posted[0].contains("March 2031"), "{}", posted[0]);
    assert_eq!(notices(&pool, other).await.len(), 1);

    // The next month starts from nothing and may post again.
    let april = t("2031-04-01T00:00:00Z");
    assert_eq!(check(thread, april).await, Ok(()));
    store
        .record_model_call(&model_call(thread, user, 100_000, april))
        .await
        .unwrap();
    assert_eq!(
        check(thread, april + secs(1)).await,
        Err(GateError::BudgetExceeded)
    );
    assert_eq!(notices(&pool, thread).await.len(), 2);

    // Raised: runs again.
    set_budgets(&app, &token, 0, 1_000_000).await;
    assert_eq!(check(thread, april + secs(2)).await, Ok(()));
}

#[tokio::test]
async fn a_monthly_budget_counts_sandbox_and_storage_cost() {
    let db = need_db!();
    let (app, _rates) = app(db).await;
    let store = app.core.store.clone();
    let backend = StoreBackend::new(app.core.clone());
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    set_budgets(&app, &token, 0, 10_000).await;
    let may = t("2031-05-01T00:00:00Z");

    // 9 seconds running: 9000.
    let sandbox = machine(&store, thread, 1, may).await;
    store.sandbox_destroyed_at(sandbox, may + secs(9)).await.unwrap();
    assert_eq!(
        backend
            .check_budget_at(&grant(thread, user), may + secs(10))
            .await,
        Ok(())
    );
    // A GiB held from the start of the month: 1 a second.
    store.storage_changed(thread, GIB, Some(may)).await.unwrap();
    assert_eq!(
        store.month_spend_at(user, may + secs(999)).await.unwrap(),
        9_000 + 999
    );
    assert_eq!(
        backend
            .check_budget_at(&grant(thread, user), may + secs(999))
            .await,
        Ok(())
    );
    assert_eq!(
        backend
            .check_budget_at(&grant(thread, user), may + secs(1000))
            .await,
        Err(GateError::BudgetExceeded)
    );
    // Storage held across the month boundary counts from the boundary.
    let june = t("2031-06-01T00:00:00Z");
    assert_eq!(store.month_spend_at(user, june + secs(10)).await.unwrap(), 10);
}

// ---- Money is exact ---------------------------------------------------------

#[tokio::test]
async fn ledger_rows_summed_in_any_order_equal_the_totals() {
    let db = need_db!();
    let store = Store::new(db.pool.clone()).with_rates(rates());
    let (user, first) = user_and_thread(&db.pool).await;
    let mut threads = vec![first];
    for _ in 0..2 {
        threads.push(thread_of(&db.pool, user).await);
    }
    // A fixed-seed generator keeps the test repeatable.
    let mut state: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let t0 = t("2031-07-01T00:00:00Z");
    let mut clock = 0i64;
    let mut machines: HashMap<Uuid, (Uuid, bool)> = HashMap::new();
    let mut generation = 0;
    for round in 0..12 {
        // A batch of writes on all threads at once, in a random order.
        let mut batch = Vec::new();
        for _ in 0..8 {
            clock += (next() % 400) as i64 + 1;
            let at = t0 + secs(clock) + chrono::Duration::microseconds((next() % 1_000_000) as i64);
            let thread = threads[(next() % threads.len() as u64) as usize];
            let store = store.clone();
            match next() % 5 {
                0 | 1 => {
                    let cost = (next() % 1_000_003) as i64;
                    batch.push(tokio::spawn(async move {
                        store
                            .record_model_call(&model_call(thread, user, cost, at))
                            .await
                            .map(drop)
                    }));
                }
                2 => {
                    let bytes = (next() % (4 * GIB as u64)) as i64;
                    batch.push(tokio::spawn(async move {
                        store.storage_changed(thread, bytes, Some(at)).await.map(drop)
                    }));
                }
                _ => {
                    let entry = machines.get(&thread).copied();
                    match entry {
                        None => {
                            generation += 1;
                            let id = machine(&store, thread, generation, at).await;
                            machines.insert(thread, (id, false));
                        }
                        Some((id, paused)) => {
                            let step = next() % 3;
                            match step {
                                0 => machines.insert(thread, (id, !paused)),
                                1 => None,
                                _ => machines.remove(&thread),
                            };
                            batch.push(tokio::spawn(async move {
                                match step {
                                    0 if !paused => store.sandbox_paused_at(id, at).await.map(drop),
                                    0 => store.sandbox_resumed_at(id, at).await.map(drop),
                                    1 => store.sandbox_tick_at(id, at).await.map(drop),
                                    _ => store.sandbox_destroyed_at(id, at).await.map(drop),
                                }
                            }));
                        }
                    }
                }
            }
        }
        for task in batch {
            task.await
                .unwrap()
                .unwrap_or_else(|e| panic!("round {round}: {e}"));
        }
    }

    for thread in &threads {
        let mut rows: Vec<(String, i64, i64)> =
            sqlx::query_as("SELECT kind, seconds, cost_usd_micros FROM usage_ledger WHERE thread_id = $1")
                .bind(thread)
                .fetch_all(&db.pool)
                .await
                .unwrap();
        let (model_cost, sandbox_secs, sandbox_cost, _) = totals(&db.pool, *thread).await;
        for _ in 0..5 {
            // Shuffle (Fisher–Yates) and sum.
            for i in (1..rows.len()).rev() {
                rows.swap(i, (next() % (i as u64 + 1)) as usize);
            }
            let (mut m, mut s, mut c) = (0i64, 0i64, 0i64);
            for (kind, seconds, cost) in &rows {
                match kind.as_str() {
                    "model" => m += cost,
                    "sandbox" => {
                        s += seconds;
                        c += cost;
                    }
                    _ => assert_eq!(*cost, 0, "storage rows carry no cost"),
                }
            }
            assert_eq!((m, s, c), (model_cost, sandbox_secs, sandbox_cost));
        }
        assert_eq!(
            totals(&db.pool, *thread).await,
            ledger_sums(&db.pool, *thread).await
        );
    }
}

// ---- Budget notices, each remembered on its own -------------------------------

#[tokio::test]
async fn thread_and_month_notices_are_each_posted_once() {
    let db = need_db!();
    let (app, _rates) = app(db).await;
    let (pool, store) = (app.db.pool.clone(), app.core.store.clone());
    let backend = StoreBackend::new(app.core.clone());
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let now = t("2031-03-03T10:00:00Z");
    let check = || {
        let backend = &backend;
        async move { backend.check_budget_at(&grant(thread, user), now).await }
    };
    store
        .record_model_call(&model_call(thread, user, 120_000, now))
        .await
        .unwrap();

    // The thread's budget is spent: its notice.
    set_budgets(&app, &token, 50_000, 100_000).await;
    assert_eq!(check().await, Err(GateError::BudgetExceeded));
    // The thread's raised; the month's is spent too: its notice.
    set_budgets(&app, &token, 1_000_000, 100_000).await;
    assert_eq!(check().await, Err(GateError::BudgetExceeded));
    assert_eq!(notices(&pool, thread).await.len(), 2);
    // Back and forth between the two posts nothing more: each budget
    // remembers its own notice.
    for _ in 0..2 {
        set_budgets(&app, &token, 50_000, 100_000).await;
        assert_eq!(check().await, Err(GateError::BudgetExceeded));
        set_budgets(&app, &token, 1_000_000, 100_000).await;
        assert_eq!(check().await, Err(GateError::BudgetExceeded));
    }
    assert_eq!(notices(&pool, thread).await.len(), 2);
}

#[tokio::test]
async fn a_call_refused_after_its_notice_takes_no_lock() {
    let db = need_db!();
    let (app, _rates) = app(db).await;
    let (pool, store) = (app.db.pool.clone(), app.core.store.clone());
    let backend = StoreBackend::new(app.core.clone());
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let now = t("2031-03-03T10:00:00Z");
    set_budgets(&app, &token, 50_000, 0).await;
    store
        .record_model_call(&model_call(thread, user, 60_000, now))
        .await
        .unwrap();
    assert_eq!(
        backend.check_budget_at(&grant(thread, user), now).await,
        Err(GateError::BudgetExceeded)
    );

    // Something else holds the thread's row (and its user's) for a while.
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM auth.users WHERE id = $1 FOR UPDATE")
        .bind(user)
        .execute(&mut *holder)
        .await
        .unwrap();
    sqlx::query("SELECT 1 FROM threads WHERE id = $1 FOR UPDATE")
        .bind(thread)
        .execute(&mut *holder)
        .await
        .unwrap();
    // A storm of refused calls is answered without waiting for it.
    for _ in 0..20 {
        let refused = tokio::time::timeout(
            Duration::from_secs(2),
            backend.check_budget_at(&grant(thread, user), now),
        )
        .await
        .expect("a refused call waited on a lock");
        assert_eq!(refused, Err(GateError::BudgetExceeded));
    }
    holder.rollback().await.unwrap();
    assert_eq!(notices(&pool, thread).await.len(), 1);
}

// ---- Who a ledger row belongs to ---------------------------------------------

#[tokio::test]
async fn a_model_call_is_never_put_on_another_users_thread() {
    let db = need_db!();
    let store = Store::new(db.pool.clone()).with_rates(rates());
    let (mine, _) = user_and_thread(&db.pool).await;
    let (_, theirs) = user_and_thread(&db.pool).await;
    let now = t("2031-03-03T10:00:00Z");
    let moved = store
        .record_model_call(&model_call(theirs, mine, 5_000, now))
        .await
        .unwrap();
    assert!(moved.is_none(), "another user's thread is not moved");
    assert_eq!(totals(&db.pool, theirs).await.0, 0);
    let row: (Option<Uuid>, Option<Uuid>, i64) = sqlx::query_as(
        "SELECT user_id, thread_id, cost_usd_micros FROM usage_ledger WHERE kind = 'model' AND user_id = $1",
    )
    .bind(mine)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(row, (Some(mine), None, 5_000), "the spend stays the caller's");
}

#[tokio::test]
async fn a_user_deleted_while_rows_are_written_loses_no_write_and_fails_none() {
    let db = need_db!();
    let store = Store::new(db.pool.clone()).with_rates(rates());
    let (user, thread) = user_and_thread(&db.pool).await;
    let now = t("2031-03-03T10:00:00Z");

    // Rows being written for the user while the user is deleted.
    let mut writes = Vec::new();
    for i in 0..30 {
        let store = store.clone();
        writes.push(tokio::spawn(async move {
            if i % 3 == 0 {
                store
                    .storage_changed(thread, 1000 + i, Some(now + secs(i)))
                    .await
                    .map(drop)
            } else {
                store
                    .record_model_call(&model_call(thread, user, 1_000, now + secs(i)))
                    .await
                    .map(drop)
            }
        }));
    }
    tokio::time::sleep(Duration::from_millis(5)).await;
    sqlx::query("DELETE FROM auth.users WHERE id = $1")
        .bind(user)
        .execute(&db.pool)
        .await
        .unwrap();
    for w in writes {
        tokio::time::timeout(WAIT, w)
            .await
            .expect("a write stuck behind the deletion")
            .unwrap()
            .expect("a write failed because its user went");
    }
    // A call that ends after the user is gone writes nothing.
    assert!(
        store
            .record_model_call(&model_call(thread, user, 1_000, now + secs(60)))
            .await
            .unwrap()
            .is_none()
    );
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM usage_ledger WHERE user_id = $1 OR (user_id IS NULL AND ts >= $2)",
    )
    .bind(user)
    .bind(now + secs(60))
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
}

// ---- Whose clock --------------------------------------------------------------

#[tokio::test]
async fn an_app_clock_ahead_of_the_database_bills_no_time_to_come() {
    let db = need_db!();
    let store = Store::new(db.pool.clone()).with_rates(rates());
    let (_, thread) = user_and_thread(&db.pool).await;
    let db_now: DateTime<Utc> = sqlx::query_scalar("SELECT now()")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let sandbox = machine(&store, thread, 1, db_now - secs(400)).await;

    // The control plane's clock reads an hour ahead.
    let moved = meter_running(&store, &busy(), Utc::now() + secs(3600))
        .await
        .unwrap();
    assert_eq!(moved.len(), 1);
    let rows = sandbox_rows(&db.pool, sandbox).await;
    assert_eq!(rows.len(), 1);
    assert!(
        (400..420).contains(&rows[0].1),
        "the row ends at the database's clock: {rows:?}"
    );
    // Behind, it is not yet due and writes nothing.
    assert!(
        meter_running(&store, &busy(), Utc::now() - secs(3600))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(sandbox_rows(&db.pool, sandbox).await.len(), 1);
}

// ---- Start-up checks --------------------------------------------------------

#[tokio::test]
async fn the_service_refuses_to_start_with_an_unpriced_machine() {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(RATES.as_bytes()).unwrap();
    let mut config = nanode_control::config::Config::for_tests();
    config.sandbox = nanode_control::config::SandboxProviderConfig::Daytona;
    config.sandbox_size = "enormous".to_owned();
    config.rates_path = Some(file.path().to_owned());
    let Err(refused) = nanode_control::build(config, nanode_control::Deps::default()).await else {
        panic!("an unpriced size is refused");
    };
    let message = format!("{refused:#}");
    assert!(
        message.contains("daytona") && message.contains("enormous"),
        "{message}"
    );
}

// ---- The model proxy's meter, end to end -----------------------------------

struct ProxyApp {
    app: TestApp,
    fake: FakeAnthropic,
    _rates: tempfile::NamedTempFile,
    token: String,
    thread: Uuid,
    _daemon: common::DaemonConn,
}

/// The service in front of the fake model API, with a running thread.
async fn proxy_app(db: TestDb, calls_per_thread: usize) -> ProxyApp {
    let fake = FakeAnthropic::start(FakeAnthropicConfig::default())
        .await
        .expect("fake model API");
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(RATES.as_bytes()).unwrap();
    let (path, base, key) = (
        file.path().to_owned(),
        fake.base_url().clone(),
        fake.api_key().to_owned(),
    );
    let app = TestApp::start_full(
        db,
        |t| {
            t.shutdown_wait = Duration::from_millis(100);
            t.model_calls_per_thread = calls_per_thread;
        },
        move |c| {
            c.rates_path = Some(path);
            c.anthropic.base_url = base;
        },
        None,
    )
    .await;
    // The user's own key, which the fake takes: there is no server key.
    let (user, token) = app.bare_user();
    app.connect_key(user, &nanode_proto::ModelProvider::Anthropic, &key)
        .await;
    let thread = app.thread(&token).await;
    let (daemon, _) = app.running_daemon(&token, thread).await;
    ProxyApp {
        app,
        fake,
        _rates: file,
        token,
        thread,
        _daemon: daemon,
    }
}

impl ProxyApp {
    fn proxy_token(&self, row: &nanode_control::store::ThreadRow) -> String {
        self.app
            .core
            .signer
            .mint(TokenKind::Proxy, row.id, row.user_id, row.generation, Utc::now())
            .0
    }

    /// Send one model call through the proxy with `steps` as its script.
    async fn call(&self, steps: &[&str], stream: bool) -> reqwest::Response {
        let row = self.app.core.store.thread(self.thread).await.unwrap().unwrap();
        let body = json!({
            "model": row.model,
            "max_tokens": 4096,
            "stream": stream,
            "messages": [{"role": "user", "content": script(steps)}],
        });
        self.app
            .http
            .post(self.app.url(nanode_control::model_proxy::PATH))
            .bearer_auth(self.proxy_token(&row))
            .json(&body)
            .send()
            .await
            .expect("proxy answers")
    }

    async fn idle(&self) {
        assert!(
            self.app
                .core
                .in_flight
                .wait_idle(self.thread, Duration::from_secs(10))
                .await,
            "a call stayed in flight"
        );
    }

    /// `(input, output, estimated, cost)` of the thread's model rows, oldest
    /// first.
    async fn model_rows(&self) -> Vec<(i64, i64, bool, i64)> {
        sqlx::query_as(
            "SELECT input_tokens, output_tokens, estimated, cost_usd_micros FROM usage_ledger
             WHERE thread_id = $1 AND kind = 'model' ORDER BY ts",
        )
        .bind(self.thread)
        .fetch_all(&self.app.db.pool)
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn a_stream_dropped_before_its_final_usage_is_charged_close_to_real() {
    let db = need_db!();
    let p = proxy_app(db, 4).await;
    // 600 bytes of text, then the provider would stall; the client reads
    // all the text and goes.
    let text = "z".repeat(600);
    let resp = p.call(&[&format!("say: {text}\nhang")], true).await;
    assert_eq!(resp.status(), 200);
    let mut stream = resp.bytes_stream();
    let mut seen = String::new();
    while seen.matches('z').count() < 600 || !seen.contains("content_block_stop") {
        let chunk = tokio::time::timeout(WAIT, stream.next())
            .await
            .expect("the text arrives")
            .unwrap()
            .unwrap();
        seen.push_str(std::str::from_utf8(&chunk).unwrap());
    }
    assert!(!seen.contains("message_delta"));
    drop(stream);
    p.idle().await;

    let rows = p.model_rows().await;
    assert_eq!(rows.len(), 1);
    let (input, output, estimated, cost) = rows[0];
    assert!(estimated);
    // What the provider would have reported for the whole answer.
    let real_output = 600 / 4;
    assert!(
        output >= real_output && output <= 600 / 3,
        "estimated {output} for a real {real_output}"
    );
    assert!(input > 0 && cost > 0);
    // The provider's stream was closed: nothing is left generating.
    for _ in 0..100 {
        if p.fake.open_streams() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(p.fake.open_streams(), 0, "the provider was left generating");
}

#[tokio::test]
async fn an_answer_read_in_full_is_charged_what_the_provider_reports() {
    let db = need_db!();
    let p = proxy_app(db, 4).await;
    let resp = p.call(&["say: hello there"], true).await;
    assert_eq!(resp.status(), 200);
    resp.bytes().await.unwrap();
    let resp = p.call(&["say: hello there"], false).await;
    assert_eq!(resp.status(), 200);
    resp.bytes().await.unwrap();
    p.idle().await;
    let rows = p.model_rows().await;
    let recorded = p.fake.message_calls();
    assert_eq!(rows.len(), 2);
    for (row, call) in rows.iter().zip(&recorded) {
        let usage = call.usage.as_ref().expect("final usage");
        assert!(!row.2);
        assert_eq!(
            (row.0, row.1),
            (usage.input_tokens as i64, usage.output_tokens as i64)
        );
    }
}

#[tokio::test]
async fn concurrent_calls_at_the_edge_of_a_budget_overrun_by_at_most_the_cap() {
    let db = need_db!();
    let p = proxy_app(db, 4).await;
    // A budget that any one call spends.
    set_budgets(&p.app, &p.token, 1, 0).await;

    // Fifty calls at once, each slow enough to still be running when the
    // last arrives.
    let calls = (0..50).map(|_| async {
        let resp = p.call(&["slow: 1500\nsay: hello there"], true).await;
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("retry-after")
            .map(|v| v.to_str().unwrap().to_owned());
        let body = resp.bytes().await.unwrap();
        (status, retry_after, body)
    });
    let answers = futures_util::future::join_all(calls).await;
    p.idle().await;

    let ok = answers.iter().filter(|a| a.0 == 200).count();
    let capped: Vec<_> = answers.iter().filter(|a| a.0 == 429).collect();
    assert!((1..=4).contains(&ok), "{ok} calls went through");
    assert_eq!(ok + capped.len(), 50, "every other call was capped");
    for (_, retry_after, body) in &capped {
        assert_eq!(retry_after.as_deref(), Some("1"));
        let body: Value = serde_json::from_slice(body).unwrap();
        // The harness retries this type; it is not a billing error.
        assert_eq!(body["error"]["type"], "api_error", "{body}");
        assert_eq!(body["error"]["code"], "rate_limited", "{body}");
    }
    assert_eq!(p.fake.message_calls().len(), ok, "the provider saw only those");
    assert_eq!(p.model_rows().await.len(), ok);

    // The budget is spent now: the next call is refused, with one notice.
    for _ in 0..3 {
        let resp = p.call(&["say: more"], true).await;
        assert_eq!(resp.status(), 402);
    }
    assert_eq!(notices(&p.app.db.pool, p.thread).await.len(), 1);
    assert_eq!(p.fake.message_calls().len(), ok);
}
