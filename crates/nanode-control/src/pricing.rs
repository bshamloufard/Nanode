//! The price table: model id to prices and flags. Placeholder holding the
//! signatures the rest of the control plane calls; `docs/specs/p1-proxies.md`
//! fills it in.

use std::path::Path;

use crate::seams::ModelUsage;

/// Why the price table could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum PricingError {
    /// The override file could not be read or parsed.
    #[error("price table: {0}")]
    Invalid(String),
}

/// Prices and flags per model.
#[derive(Debug, Clone, Default)]
pub struct PriceTable {}

impl PriceTable {
    /// The built-in table, with `PRICING_TABLE_PATH`'s file laid over it
    /// when given.
    pub fn load(_override_path: Option<&Path>) -> Result<Self, PricingError> {
        Ok(Self::default())
    }

    /// Whether the table knows the model.
    pub fn knows(&self, _model: &str) -> bool {
        false
    }

    /// The cost of one call in micro-dollars, rounded up; 0 for a model the
    /// table does not know.
    pub fn cost_usd_micros(&self, _model: &str, _usage: &ModelUsage) -> i64 {
        0
    }
}
