//! What machines and storage cost.
//!
//! The built-in table holds Daytona's list prices for its three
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

use serde::Deserialize;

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
