//! Meters and the usage endpoints (`docs/contracts/data-model.md`, "Usage").
//!
//! Three meters write to `usage_ledger`: `model` (the proxy's backend),
//! `sandbox` and `storage`. Money is integer micro-dollars everywhere;
//! nothing here uses floating point for a stored amount.
//!
//! **Sandbox.** A machine is billed from its row's `created_at` (Daytona
//! bills a sandbox that is being created as a running one) until it is
//! destroyed, at its provider's rate for its size and state. A row is
//! written when the machine is paused, resumed or destroyed, in the same
//! transaction as that change (`store/sandboxes.rs`), and every
//! [`METER_PERIOD`] while it runs ([`tick`]). `sandboxes.metered_at` is
//! where the ledger stops; each row covers whole seconds from there and is
//! unique by machine and start, so a repeated write changes nothing. A row
//! is dated (`ts`) by the start of its span, and a span that crosses the
//! start of a calendar month (UTC) is split there, so a month's budget and
//! `/v1/usage` see its own time (to within the second [`whole_seconds`]
//! rounds). Spans end at the database's clock; the process's clock only
//! decides when the periodic write looks for machines.
//!
//! **Storage.** A row is written when the bytes a thread holds change: a
//! capsule committed, blobs swept, the thread's objects deleted. Its cost
//! is not stored; it is worked out when read from the byte-seconds between
//! rows at the configured price per GiB-month (a month being 730 hours).
//!
//! What each costs is [`RateTable`]'s, and the arithmetic of a machine's
//! time is in `spans`.

use std::sync::Mutex;
use std::time::Duration;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use nanode_proto::client::{UsageQuery, UsageReport};
use uuid::Uuid;

use crate::api::{P, Q, User, visible_thread};
use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::store::{DueThreads, Store, StoreResult, ThreadRow};

mod rates;
mod spans;

pub use rates::{BilledState, RateTable, RatesError, StateRates};
pub use spans::{Span, billed_spans, month_start, next_month_start, span_cost, whole_seconds};

/// How often a running machine gets a ledger row.
pub const METER_PERIOD: Duration = Duration::from_secs(5 * 60);

/// Bytes in a GiB.
pub const GIB: i64 = 1 << 30;

/// Seconds in the month that storage prices are quoted per (730 hours).
pub const STORAGE_MONTH_SECS: i64 = 730 * 3600;

// ---- The meter's state ------------------------------------------------------

/// The rate table and the periodic write's clock, one per store.
#[derive(Debug, Default)]
pub struct Meter {
    rates: RateTable,
    /// Before this time no running machine is due a row, so a tick makes
    /// no query. `None`: look now.
    next_due: Mutex<Option<DateTime<Utc>>>,
}

impl Meter {
    /// A meter with these rates.
    pub fn new(rates: RateTable) -> Self {
        Self {
            rates,
            next_due: Mutex::new(None),
        }
    }

    /// The rates.
    pub fn rates(&self) -> &RateTable {
        &self.rates
    }

    fn due(&self, now: DateTime<Utc>) -> bool {
        self.next_due
            .lock()
            .map(|n| n.is_none_or(|at| at <= now))
            .unwrap_or(true)
    }

    fn set_next_due(&self, at: Option<DateTime<Utc>>) {
        if let Ok(mut n) = self.next_due.lock() {
            *n = at;
        }
    }
}

// ---- The periodic write -----------------------------------------------------

/// The meter's share of a reaper tick: the periodic `sandbox` rows for
/// machines that are running. `due` is what the tick's first query found;
/// when it shows nothing running this makes no query.
pub async fn tick(core: &Core, due: &DueThreads) -> StoreResult<()> {
    for thread in meter_running(&core.store, due, Utc::now()).await? {
        core.hub.thread_patch(&thread);
    }
    Ok(())
}

/// Write a row for every running machine whose last row is
/// [`METER_PERIOD`] old at `now`; return the threads whose totals moved.
/// No query when no thread is busy, nor before the earliest machine is
/// due by the meter's own clock. A failed write is logged and tried again
/// at the next tick.
///
/// `now` is the process's clock and only decides whether a machine is
/// due. The rows end at the database's clock, as every other span does,
/// so a process clock ahead of the database bills no time that has not
/// happened.
pub async fn meter_running(
    store: &Store,
    due: &DueThreads,
    now: DateTime<Utc>,
) -> StoreResult<Vec<ThreadRow>> {
    meter_running_to(store, due, now, None).await
}

/// [`meter_running`], with the rows ending at `to` instead of the
/// database's clock (`None`). For tests that set the time.
pub async fn meter_running_to(
    store: &Store,
    due: &DueThreads,
    now: DateTime<Utc>,
    to: Option<DateTime<Utc>>,
) -> StoreResult<Vec<ThreadRow>> {
    let meter = store.meter();
    if due.busy == 0 || !meter.due(now) {
        return Ok(Vec::new());
    }
    let period = chrono::Duration::from_std(METER_PERIOD).unwrap_or_else(|_| chrono::Duration::minutes(5));
    let mut next = Some(now + period);
    let mut moved = Vec::new();
    for (sandbox_id, metered_at) in store.running_sandboxes().await? {
        let due_at = metered_at + period;
        if due_at > now {
            next = next.map(|n| n.min(due_at));
            continue;
        }
        match store.sandbox_tick_to(sandbox_id, to).await {
            Ok(Some(thread)) => moved.push(thread),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(%sandbox_id, error = %e, "sandbox meter: write failed; trying again next tick");
                next = None;
            }
        }
    }
    meter.set_next_due(next);
    Ok(moved)
}

// ---- The usage endpoints ----------------------------------------------------

/// The usage routes, merged into the API router.
pub fn routes() -> Router<Core> {
    Router::new()
        .route("/v1/usage", get(account_usage))
        .route("/v1/threads/{id}/usage", get(thread_usage))
}

/// `GET /v1/threads/{id}/usage`: the thread's ledger rows, summed.
async fn thread_usage(
    State(core): State<Core>,
    User(user): User,
    P(id): P<Uuid>,
) -> ApiResult<Json<nanode_proto::common::Usage>> {
    let thread = visible_thread(&core, user, id).await?;
    Ok(Json(core.store.thread_ledger_usage(&thread).await?))
}

/// `GET /v1/usage`: the user's ledger rows in `[from, to)`, by thread. The
/// rows of deleted threads count in `total` only.
async fn account_usage(
    State(core): State<Core>,
    User(user): User,
    Q(query): Q<UsageQuery>,
) -> ApiResult<Json<UsageReport>> {
    if let (Some(from), Some(to)) = (query.from, query.to)
        && from > to
    {
        return Err(ApiError::invalid("`from` is after `to`."));
    }
    Ok(Json(core.store.usage_report(user, query.from, query.to).await?))
}
