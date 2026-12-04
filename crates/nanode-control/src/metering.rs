//! Meters and the usage endpoints (`docs/contracts/data-model.md`, "Usage").
//!
//! Three meters write to `usage_ledger`: `model` (the proxy's backend, since
//! phase 1), `sandbox` and `storage`. Money is integer micro-dollars
//! everywhere; nothing here uses floating point for a stored amount.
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
//! **Rates.** The built-in table holds Daytona's list prices for its three
//! stock sizes, read from <https://www.daytona.io/pricing> and
//! <https://www.daytona.io/docs/en/billing/> on 2026-12-03: $0.0504 per
//! vCPU-hour, $0.0162 per GiB-hour of memory and $0.000108 per GiB-hour of
//! disk while running; disk only while paused. (Daytona's first 5 GiB of
//! disk per organisation are free; that is not applied per thread.) Any
//! other provider, the local one included, is free. Storage is
//! $0.0213 per GiB-month, Supabase Storage's price over a plan's quota
//! (<https://supabase.com/docs/guides/platform/manage-your-usage/storage-size>,
//! read 2026-12-03; it is per GB there, applied here per GiB; the quota is
//! not applied). A JSON file named by `NANODE_RATES_FILE` overrides them:
//!
//! ```json
//! {
//!   "storage_usd_per_gib_month": 0.0213,
//!   "providers": {
//!     "daytona": {
//!       "running": { "vcpu_hour": 0.0504, "memory_gib_hour": 0.0162, "disk_gib_hour": 0.000108 },
//!       "paused": { "disk_gib_hour": 0.000108 },
//!       "sizes": {
//!         "medium": { "vcpus": 2, "memory_gib": 4, "disk_gib": 8 }
//!       }
//!     }
//!   }
//! }
//! ```
//!
//! Prices are US dollars. A provider named in the file replaces that
//! provider's entry whole; an omitted resource price is 0. Unknown fields
//! are refused, so a misspelt price is not silently zero. Rates are kept as
//! integer micro-dollars per hour; a span of `s` seconds at `r` per hour
//! costs `s × r / 3600`, rounded to the nearest micro-dollar.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Datelike as _, TimeZone as _, Utc};
use nanode_proto::client::{UsageQuery, UsageReport};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::{P, Q, User, visible_thread};
use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::store::{DueThreads, Store, StoreResult, ThreadRow};

/// How often a running machine gets a ledger row.
pub const METER_PERIOD: Duration = Duration::from_secs(5 * 60);

/// Bytes in a GiB.
pub const GIB: i64 = 1 << 30;

/// Seconds in the month that storage prices are quoted per (730 hours).
pub const STORAGE_MONTH_SECS: i64 = 730 * 3600;

// ---- Rates ------------------------------------------------------------------

/// Why the rate table could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum RatesError {
    /// The override file could not be read or parsed.
    #[error("rate table: {0}")]
    Invalid(String),
    /// The configured machine has no rate, so it would run free of charge.
    #[error(
        "rate table: no rate for provider {provider:?} at size {size:?} (NANODE_SANDBOX_SIZE); \
         add providers.{provider}.sizes.{size} to the file NANODE_RATES_FILE names"
    )]
    Unpriced {
        /// The provider.
        provider: String,
        /// The size.
        size: String,
    },
}

/// What a machine of one size costs in each billed state, in micro-dollars
/// per hour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StateRates {
    /// While running (and while being created, started or paused).
    pub running: i64,
    /// While paused.
    pub paused: i64,
}

/// A billed state of a machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BilledState {
    /// Running.
    Running,
    /// Paused.
    Paused,
}

impl BilledState {
    /// The name kept in a ledger row's `meta`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Paused => "paused",
        }
    }
}

impl StateRates {
    /// The rate in `state`.
    pub fn of(&self, state: BilledState) -> i64 {
        match state {
            BilledState::Running => self.running,
            BilledState::Paused => self.paused,
        }
    }
}

/// Sandbox rates per provider and size, and the storage price.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateTable {
    sandboxes: HashMap<String, HashMap<String, StateRates>>,
    storage_micros_per_gib_month: i64,
}

/// $0.0213 per GiB-month.
const STORAGE_MICROS_PER_GIB_MONTH: i64 = 21_300;

impl Default for RateTable {
    fn default() -> Self {
        Self::builtin()
    }
}

impl RateTable {
    /// The built-in table, with `NANODE_RATES_FILE`'s file laid over it
    /// when given.
    pub fn load(override_path: Option<&Path>) -> Result<Self, RatesError> {
        let mut table = Self::builtin();
        if let Some(path) = override_path {
            let text = std::fs::read_to_string(path)
                .map_err(|e| RatesError::Invalid(format!("cannot read {}: {e}", path.display())))?;
            table.apply_override(&text)?;
        }
        Ok(table)
    }

    /// The built-in table alone: Daytona's stock sizes at its list prices
    /// (the same figures as `nanode_sandbox::daytona::default_rates`).
    pub fn builtin() -> Self {
        let prices = nanode_sandbox::daytona::default_rates();
        let per_hour = |r: &nanode_sandbox::ResourceRates, size: &nanode_sandbox::SizeClass| {
            let micros = |v: u64| i128::from(v);
            let total = i128::from(size.vcpus) * micros(r.vcpu_hour_usd_micros)
                + (i128::from(size.memory_mib) * micros(r.memory_gib_hour_usd_micros) + 512) / 1024
                + i128::from(size.disk_gib) * micros(r.disk_gib_hour_usd_micros);
            i64::try_from(total).unwrap_or(i64::MAX)
        };
        let daytona = nanode_sandbox::daytona::default_sizes()
            .iter()
            .map(|size| {
                (
                    size.name.clone(),
                    StateRates {
                        running: per_hour(&prices.running, size),
                        paused: per_hour(&prices.paused, size),
                    },
                )
            })
            .collect();
        Self {
            sandboxes: HashMap::from([("daytona".to_owned(), daytona)]),
            storage_micros_per_gib_month: STORAGE_MICROS_PER_GIB_MONTH,
        }
    }

    /// Lay an override file's JSON over the table.
    pub fn apply_override(&mut self, json: &str) -> Result<(), RatesError> {
        let file: OverrideFile =
            serde_json::from_str(json).map_err(|e| RatesError::Invalid(format!("not a rate table: {e}")))?;
        if let Some(usd) = file.storage_usd_per_gib_month {
            self.storage_micros_per_gib_month = micros(usd, "storage_usd_per_gib_month")?;
        }
        for (provider, entry) in file.providers {
            let running = entry
                .running
                .unwrap_or_default()
                .to_micros(&provider, "running")?;
            let paused = entry.paused.unwrap_or_default().to_micros(&provider, "paused")?;
            let mut sizes = HashMap::new();
            for (name, size) in entry.sizes {
                let rates = StateRates {
                    running: size.per_hour(&running, &format!("{provider}.sizes.{name}"))?,
                    paused: size.per_hour(&paused, &format!("{provider}.sizes.{name}"))?,
                };
                sizes.insert(name, rates);
            }
            self.sandboxes.insert(provider, sizes);
        }
        Ok(())
    }

    /// The rates of a machine, or `None` when the table does not know its
    /// provider and size (it is then not charged).
    pub fn sandbox(&self, provider: &str, size: &str) -> Option<StateRates> {
        self.sandboxes.get(provider)?.get(size).copied()
    }

    /// Refuse a configured machine the table cannot price: any provider but
    /// `local` (which is free) must have a rate at `size`. Run at start-up.
    pub fn check_priced(&self, provider: &str, size: &str) -> Result<(), RatesError> {
        if provider == "local" || self.sandbox(provider, size).is_some() {
            return Ok(());
        }
        Err(RatesError::Unpriced {
            provider: provider.to_owned(),
            size: size.to_owned(),
        })
    }

    /// Micro-dollars per GiB-month of storage.
    pub fn storage_micros_per_gib_month(&self) -> i64 {
        self.storage_micros_per_gib_month
    }
}

/// `usd` dollars in micro-dollars, refusing what cannot be a price.
fn micros(usd: f64, what: &str) -> Result<i64, RatesError> {
    let scaled = (usd * 1_000_000.0).round();
    if !usd.is_finite() || usd < 0.0 || scaled > 1e15 {
        return Err(RatesError::Invalid(format!(
            "{what} must be a non-negative number"
        )));
    }
    Ok(scaled as i64)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OverrideFile {
    #[serde(default)]
    storage_usd_per_gib_month: Option<f64>,
    #[serde(default)]
    providers: HashMap<String, OverrideProvider>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OverrideProvider {
    #[serde(default)]
    running: Option<OverrideResources>,
    #[serde(default)]
    paused: Option<OverrideResources>,
    #[serde(default)]
    sizes: HashMap<String, OverrideSize>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct OverrideResources {
    #[serde(default)]
    vcpu_hour: f64,
    #[serde(default)]
    memory_gib_hour: f64,
    #[serde(default)]
    disk_gib_hour: f64,
}

/// Resource prices in micro-dollars per hour.
struct ResourceMicros {
    vcpu: i64,
    memory_gib: i64,
    disk_gib: i64,
}

impl OverrideResources {
    fn to_micros(&self, provider: &str, state: &str) -> Result<ResourceMicros, RatesError> {
        let f = |v: f64, field: &str| micros(v, &format!("{provider}.{state}.{field}"));
        Ok(ResourceMicros {
            vcpu: f(self.vcpu_hour, "vcpu_hour")?,
            memory_gib: f(self.memory_gib_hour, "memory_gib_hour")?,
            disk_gib: f(self.disk_gib_hour, "disk_gib_hour")?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OverrideSize {
    vcpus: f64,
    memory_gib: f64,
    disk_gib: f64,
}

impl OverrideSize {
    fn per_hour(&self, r: &ResourceMicros, what: &str) -> Result<i64, RatesError> {
        // Each field on its own: a negative one could hide in a positive
        // total.
        for (field, v) in [
            ("vcpus", self.vcpus),
            ("memory_gib", self.memory_gib),
            ("disk_gib", self.disk_gib),
        ] {
            if !v.is_finite() || v < 0.0 {
                return Err(RatesError::Invalid(format!(
                    "{what}.{field} must be a non-negative number"
                )));
            }
        }
        let total = self.vcpus * r.vcpu as f64
            + self.memory_gib * r.memory_gib as f64
            + self.disk_gib * r.disk_gib as f64;
        if !(0.0..=1e15).contains(&total) {
            return Err(RatesError::Invalid(format!(
                "{what} must hold non-negative sizes"
            )));
        }
        Ok(total.round() as i64)
    }
}

// ---- Arithmetic -------------------------------------------------------------

/// What `secs` seconds cost at `micros_per_hour`, to the nearest
/// micro-dollar.
pub fn span_cost(secs: i64, micros_per_hour: i64) -> i64 {
    let c = (i128::from(secs.max(0)) * i128::from(micros_per_hour.max(0)) + 1800) / 3600;
    i64::try_from(c).unwrap_or(i64::MAX)
}

/// The first instant of the calendar month (UTC) holding `at`.
pub fn month_start(at: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(at.year(), at.month(), 1, 0, 0, 0)
        .single()
        .unwrap_or(at)
}

/// The first instant of the calendar month (UTC) after the one holding `at`.
pub fn next_month_start(at: DateTime<Utc>) -> DateTime<Utc> {
    let (y, m) = if at.month() == 12 {
        (at.year() + 1, 1)
    } else {
        (at.year(), at.month() + 1)
    };
    Utc.with_ymd_and_hms(y, m, 1, 0, 0, 0).single().unwrap_or(at)
}

/// One ledger row's worth of a machine's time: `secs` whole seconds from
/// `from`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// Its state.
    pub state: BilledState,
    /// Where it starts.
    pub from: DateTime<Utc>,
    /// Its length.
    pub secs: i64,
}

impl Span {
    /// Where it ends. (The row's `ts` is where it starts.)
    pub fn to(&self) -> DateTime<Utc> {
        self.from + chrono::Duration::seconds(self.secs)
    }
}

/// Cut `[from, to)` in `state` into whole-second spans, split at each
/// start of a calendar month. Returns the spans and where the next span
/// starts: `to` less the fraction of a second not yet counted.
///
/// A span is dated by its start, so no span may start before a month's
/// start and run past it. The span cut at a month's start is rounded up to
/// whole seconds, so it ends at the boundary or less than a second after
/// it, and the next starts there: no time is lost or counted twice, and up
/// to a second of the new month is counted in the old. When rounding up
/// would pass `to`, the span stops short of the boundary and the fraction
/// waits for the next write.
pub fn whole_seconds(
    state: BilledState,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> (Vec<Span>, DateTime<Utc>) {
    let mut spans = Vec::new();
    let mut cur = from;
    if to <= from {
        return (spans, cur);
    }
    let mut boundary = next_month_start(from);
    loop {
        let cut = boundary < to;
        let end = if cut { boundary } else { to };
        let mut secs = (end - cur).num_seconds().max(0);
        let short = cut && cur + chrono::Duration::seconds(secs) < boundary;
        let rounded_up = short && cur + chrono::Duration::seconds(secs + 1) <= to;
        if rounded_up {
            secs += 1;
        }
        if secs > 0 {
            spans.push(Span {
                state,
                from: cur,
                secs,
            });
            cur += chrono::Duration::seconds(secs);
        }
        if !cut || (short && !rounded_up) {
            return (spans, cur);
        }
        boundary = next_month_start(boundary);
    }
}

/// The spans of a machine's billed time from `metered_at` up to `now`:
/// running until `paused_at` (when set), paused from there.
pub fn billed_spans(
    metered_at: DateTime<Utc>,
    paused_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> (Vec<Span>, DateTime<Utc>) {
    match paused_at {
        None => whole_seconds(BilledState::Running, metered_at, now),
        Some(paused) => {
            let (mut spans, cur) = whole_seconds(BilledState::Running, metered_at, paused.min(now));
            let (more, cur) = whole_seconds(BilledState::Paused, cur, now);
            spans.extend(more);
            (spans, cur)
        }
    }
}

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
        core.hub.thread_patch(&thread.to_api(), thread.user_id);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn builtin_rates_are_daytonas_list_prices() {
        let rates = RateTable::builtin();
        // 2 vCPU × 50 400 + 4 GiB × 16 200 + 8 GiB × 108.
        assert_eq!(
            rates.sandbox("daytona", "medium"),
            Some(StateRates {
                running: 166_464,
                paused: 864
            })
        );
        assert_eq!(rates.sandbox("daytona", "small").unwrap().running, 66_924);
        assert_eq!(rates.sandbox("daytona", "large").unwrap().running, 332_280);
        assert_eq!(rates.sandbox("local", "medium"), None);
        assert_eq!(rates.storage_micros_per_gib_month(), 21_300);
    }

    #[test]
    fn an_override_replaces_a_provider_and_refuses_misspellings() {
        let mut rates = RateTable::builtin();
        rates
            .apply_override(
                r#"{"storage_usd_per_gib_month": 0.05,
                    "providers": {"stub": {"running": {"vcpu_hour": 3.6}, "paused": {"disk_gib_hour": 0.36},
                                           "sizes": {"medium": {"vcpus": 1, "memory_gib": 1, "disk_gib": 1}}}}}"#,
            )
            .unwrap();
        assert_eq!(
            rates.sandbox("stub", "medium"),
            Some(StateRates {
                running: 3_600_000,
                paused: 360_000
            })
        );
        assert_eq!(rates.storage_micros_per_gib_month(), 50_000);
        assert!(rates.sandbox("daytona", "medium").is_some());
        assert!(
            rates
                .apply_override(r#"{"providers": {"x": {"runing": {}}}}"#)
                .is_err()
        );
        assert!(
            rates
                .apply_override(r#"{"storage_usd_per_gib_month": -1}"#)
                .is_err()
        );
    }

    #[test]
    fn sizes_with_a_negative_field_are_refused() {
        let mut rates = RateTable::builtin();
        let err = rates
            .apply_override(
                r#"{"providers": {"daytona": {"running": {"vcpu_hour": 1, "memory_gib_hour": 1},
                    "sizes": {"medium": {"vcpus": -1, "memory_gib": 8, "disk_gib": 0}}}}}"#,
            )
            .unwrap_err();
        assert!(err.to_string().contains("daytona.sizes.medium.vcpus"), "{err}");
    }

    #[test]
    fn only_the_local_provider_may_run_unpriced() {
        let mut rates = RateTable::builtin();
        assert!(rates.check_priced("daytona", "medium").is_ok());
        assert!(rates.check_priced("local", "anything").is_ok());
        let err = rates.check_priced("daytona", "huge").unwrap_err();
        assert!(err.to_string().contains("\"daytona\""), "{err}");
        assert!(err.to_string().contains("\"huge\""), "{err}");
        // A file that names a provider replaces its sizes: medium is gone.
        rates
            .apply_override(
                r#"{"providers": {"daytona": {"running": {"vcpu_hour": 1},
                    "sizes": {"small": {"vcpus": 1, "memory_gib": 1, "disk_gib": 1}}}}}"#,
            )
            .unwrap();
        assert!(rates.check_priced("daytona", "small").is_ok());
        assert!(rates.check_priced("daytona", "medium").is_err());
        assert!(rates.check_priced("other", "medium").is_err());
    }

    #[test]
    fn costs_round_to_the_nearest_micro_dollar() {
        assert_eq!(span_cost(300, 166_464), 13_872);
        assert_eq!(span_cost(1, 864), 0);
        assert_eq!(span_cost(3, 864), 1);
        assert_eq!(span_cost(0, 1_000_000), 0);
        assert_eq!(span_cost(-5, 1_000_000), 0);
    }

    #[test]
    fn spans_are_whole_seconds_and_split_at_months() {
        let (spans, next) = whole_seconds(
            BilledState::Running,
            t("2026-11-30T23:59:00.250Z"),
            t("2026-12-01T00:01:00.900Z"),
        );
        assert_eq!(
            spans,
            vec![
                Span {
                    state: BilledState::Running,
                    from: t("2026-11-30T23:59:00.250Z"),
                    secs: 60
                },
                Span {
                    state: BilledState::Running,
                    from: t("2026-12-01T00:00:00.250Z"),
                    secs: 60
                },
            ]
        );
        assert_eq!(next, t("2026-12-01T00:01:00.250Z"));
        // No span starts before the boundary and runs past it.
        assert!(spans[1].from >= t("2026-12-01T00:00:00Z"));
        // Ending a fraction of a second past the boundary, before the
        // rounded-up span would end: it stops short, and the fraction waits.
        let (spans, next) = whole_seconds(
            BilledState::Running,
            t("2026-11-30T23:59:58.250Z"),
            t("2026-12-01T00:00:00.100Z"),
        );
        assert_eq!(spans.iter().map(|s| s.secs).collect::<Vec<_>>(), vec![1]);
        assert_eq!(next, t("2026-11-30T23:59:59.250Z"));
        let (spans, next) = whole_seconds(BilledState::Running, next, t("2026-12-01T00:00:03Z"));
        assert_eq!(
            spans.iter().map(|s| (s.from, s.secs)).collect::<Vec<_>>(),
            vec![
                (t("2026-11-30T23:59:59.250Z"), 1),
                (t("2026-12-01T00:00:00.250Z"), 2)
            ]
        );
        assert_eq!(next, t("2026-12-01T00:00:02.250Z"));
        // Whole seconds at the boundary are cut exactly there.
        let (spans, _) = whole_seconds(
            BilledState::Running,
            t("2026-11-30T23:58:00Z"),
            t("2026-12-01T00:03:00Z"),
        );
        assert_eq!(
            spans.iter().map(|s| (s.from, s.secs)).collect::<Vec<_>>(),
            vec![(t("2026-11-30T23:58:00Z"), 120), (t("2026-12-01T00:00:00Z"), 180)]
        );
        // Nothing for an empty or backwards span.
        let at = t("2026-12-03T00:00:00Z");
        assert_eq!(whole_seconds(BilledState::Paused, at, at), (vec![], at));
        assert_eq!(
            whole_seconds(BilledState::Paused, at, at - chrono::Duration::seconds(5)),
            (vec![], at)
        );
        // A year boundary.
        let (spans, _) = whole_seconds(
            BilledState::Paused,
            t("2026-12-31T23:00:00Z"),
            t("2027-01-01T01:00:00Z"),
        );
        assert_eq!(spans.iter().map(|s| s.secs).collect::<Vec<_>>(), vec![3600, 3600]);
    }

    #[test]
    fn a_paused_machine_is_running_until_paused_at() {
        let (spans, next) = billed_spans(
            t("2026-12-03T00:00:00Z"),
            Some(t("2026-12-03T00:10:00Z")),
            t("2026-12-03T01:00:00Z"),
        );
        assert_eq!(
            spans.iter().map(|s| (s.state, s.secs)).collect::<Vec<_>>(),
            vec![(BilledState::Running, 600), (BilledState::Paused, 3000)]
        );
        assert_eq!(next, t("2026-12-03T01:00:00Z"));
    }

    #[test]
    fn month_bounds() {
        assert_eq!(month_start(t("2026-12-03T05:00:00Z")), t("2026-12-01T00:00:00Z"));
        assert_eq!(
            next_month_start(t("2026-12-03T05:00:00Z")),
            t("2027-01-01T00:00:00Z")
        );
        assert_eq!(
            next_month_start(t("2026-02-01T00:00:00Z")),
            t("2026-03-01T00:00:00Z")
        );
    }
}
