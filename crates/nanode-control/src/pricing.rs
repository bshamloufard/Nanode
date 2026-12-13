//! The price table: model id to prices and flags.
//!
//! Prices are kept as integer micro-dollars per million tokens, so a cost is
//! exact integer arithmetic, rounded up once at the end. The built-in table
//! holds the first-party list prices read from
//! <https://platform.claude.com/docs/en/about-claude/pricing> on 2026-12-03,
//! and OpenAI's list prices as Pi 1.7.0's model data records them
//! (`pi-ai/dist/providers/data/openai.json`, read 2026-12-11; not checked
//! against OpenAI's pricing page). OpenAI reports one kind of cache write,
//! priced here as the 5-minute one;
//! a JSON file named by `PRICING_TABLE_PATH` replaces or adds whole model
//! entries (format below).
//!
//! What a call costs:
//!
//! - each token category at its price: uncached input, output, cache read,
//!   cache write with a 5-minute lifetime, cache write with a 1-hour lifetime;
//! - a model with a long-context tier (Haiku 5.5) uses its higher prices when
//!   the prompt (input plus cache read plus cache write) is over the
//!   threshold;
//! - fast mode (`usage.speed == "fast"`) and US-only inference
//!   (`usage.inference_geo == "us"`) multiply every token category, and stack;
//! - each web search costs a fixed amount on top, unmultiplied.
//!
//! Code-execution container time is billed per organisation with free hours
//! and is not attributed to calls here.
//!
//! The override file:
//!
//! ```json
//! {
//!   "web_search_usd_per_1000": 10,
//!   "models": {
//!     "claude-opus-5-5": {
//!       "input": 4, "output": 20, "cache_read": 0.2,
//!       "cache_write_5m": 5, "cache_write_1h": 8,
//!       "fast_multiplier": 2, "us_inference_multiplier": 1.1,
//!       "rejects_disabled_thinking": true
//!     },
//!     "claude-haiku-5-5": {
//!       "input": 0.1, "output": 0.5, "cache_read": 0.01,
//!       "cache_write_5m": 0.125, "cache_write_1h": 0.2,
//!       "long_context": { "above_prompt_tokens": 100000,
//!         "input": 0.5, "output": 2.5, "cache_read": 0.05,
//!         "cache_write_5m": 0.625, "cache_write_1h": 1 }
//!     }
//!   }
//! }
//! ```
//!
//! Prices are US dollars per million tokens. Omitted multipliers are 1,
//! omitted flags false. Unknown fields are refused, so a misspelt price is
//! not silently zero.

use std::collections::HashMap;
use std::path::Path;

use serde::Deserialize;

use crate::seams::ModelUsage;

/// Why the price table could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum PricingError {
    /// The override file could not be read or parsed.
    #[error("price table: {0}")]
    Invalid(String),
}

/// Prices of one tier, in micro-dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prices {
    /// Uncached input.
    pub input: i64,
    /// Output (thinking included).
    pub output: i64,
    /// Cache hits and refreshes.
    pub cache_read: i64,
    /// Writes to the 5-minute cache.
    pub cache_write_5m: i64,
    /// Writes to the 1-hour cache.
    pub cache_write_1h: i64,
}

/// Higher prices for a prompt over a length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LongContext {
    /// A prompt of more tokens than this pays [`LongContext::prices`].
    pub above_prompt_tokens: i64,
    /// The prices above the threshold.
    pub prices: Prices,
}

/// One model's entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelPrices {
    /// Prices at standard speed, global inference, under any threshold.
    pub standard: Prices,
    /// A long-context tier, when the model has one.
    pub long_context: Option<LongContext>,
    /// Fast-mode multiplier in thousandths (2000 = twice), when the model
    /// offers fast mode.
    pub fast_multiplier_permille: Option<i64>,
    /// US-only inference multiplier in thousandths (1100 = 1.1×); 1000 when
    /// the model has no such surcharge.
    pub us_inference_multiplier_permille: i64,
    /// The model answers 400 to `thinking: {type: "disabled"}` and to
    /// `{type: "enabled", budget_tokens}`; the model proxy rewrites those
    /// (decision 0010).
    pub rejects_disabled_thinking: bool,
}

/// What a call used, as the model proxy read it from the provider's `usage`.
/// Finer than [`ModelUsage`]: it keeps the two cache lifetimes apart and the
/// modifiers that change the price.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MeteredUsage {
    /// Uncached input tokens.
    pub input_tokens: i64,
    /// Output tokens.
    pub output_tokens: i64,
    /// Input tokens read from the cache.
    pub cache_read_tokens: i64,
    /// Input tokens written to the 5-minute cache (also any cache write the
    /// provider did not break down by lifetime).
    pub cache_write_5m_tokens: i64,
    /// Input tokens written to the 1-hour cache.
    pub cache_write_1h_tokens: i64,
    /// Web searches the provider ran.
    pub web_search_requests: i64,
    /// The call ran in fast mode.
    pub fast: bool,
    /// The call ran with US-only inference.
    pub us_only: bool,
}

impl MeteredUsage {
    /// The counts the usage ledger keeps.
    pub fn model_usage(&self) -> ModelUsage {
        ModelUsage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self
                .cache_write_5m_tokens
                .saturating_add(self.cache_write_1h_tokens),
        }
    }
}

/// Prices and flags per model.
#[derive(Debug, Clone, Default)]
pub struct PriceTable {
    models: HashMap<String, ModelPrices>,
    web_search_micros_per_request: i64,
}

/// Micro-dollars per million tokens from dollars per million tokens, for the
/// built-in table (`usd!(0.125)` is 125 000).
macro_rules! usd {
    ($dollars:expr) => {
        ($dollars as f64 * 1_000_000.0).round() as i64
    };
}

const fn prices(
    input: i64,
    cache_write_5m: i64,
    cache_write_1h: i64,
    cache_read: i64,
    output: i64,
) -> Prices {
    Prices {
        input,
        output,
        cache_read,
        cache_write_5m,
        cache_write_1h,
    }
}

/// The built-in table. Columns in the pricing page's order: input, 5-minute
/// cache write, 1-hour cache write, cache read, output.
fn builtin() -> HashMap<String, ModelPrices> {
    // Fast mode costs twice the standard price on every model that has it
    // (Opus 5.5 $8/$40, Opus 5 $10/$50, Fable and Mythos 5.2 $16/$80).
    const FAST: Option<i64> = Some(2000);
    // "Claude 4.6 and later models": 1.1× for US-only inference.
    const US: i64 = 1100;

    let entry = |standard: Prices, fast: Option<i64>, us: i64, rejects: bool| ModelPrices {
        standard,
        long_context: None,
        fast_multiplier_permille: fast,
        us_inference_multiplier_permille: us,
        rejects_disabled_thinking: rejects,
    };

    let fable_5_2 = prices(usd!(8), usd!(10), usd!(16), usd!(0.20), usd!(40));
    let fable_5_1 = prices(usd!(10), usd!(12.50), usd!(20), usd!(0.25), usd!(50));
    let fable_5 = prices(usd!(10), usd!(12.50), usd!(20), usd!(1), usd!(50));
    let opus_5_5 = prices(usd!(4), usd!(5), usd!(8), usd!(0.20), usd!(20));
    let opus_5 = prices(usd!(5), usd!(6.25), usd!(10), usd!(0.50), usd!(25));
    let sonnet_5_5 = prices(usd!(2), usd!(2.50), usd!(4), usd!(0.10), usd!(10));
    let sonnet_5 = prices(usd!(2), usd!(2.50), usd!(4), usd!(0.20), usd!(10));
    let sonnet_4_6 = prices(usd!(3), usd!(3.75), usd!(6), usd!(0.30), usd!(15));
    let haiku_5_5 = prices(usd!(0.10), usd!(0.125), usd!(0.20), usd!(0.01), usd!(0.50));
    let haiku_5_5_long = prices(usd!(0.50), usd!(0.625), usd!(1), usd!(0.05), usd!(2.50));
    let haiku_4_5 = prices(usd!(1), usd!(1.25), usd!(2), usd!(0.10), usd!(5));

    let mut m = HashMap::new();
    // Thinking cannot be disabled on Fable and Mythos 5 to 5.2, Opus 5.5 and
    // Sonnet 5.5: both legacy shapes answer 400.
    m.insert("claude-fable-5-2".into(), entry(fable_5_2, FAST, US, true));
    m.insert("claude-mythos-5-2".into(), entry(fable_5_2, FAST, US, true));
    m.insert("claude-fable-5-1".into(), entry(fable_5_1, None, US, true));
    m.insert("claude-mythos-5-1".into(), entry(fable_5_1, None, US, true));
    m.insert("claude-fable-5".into(), entry(fable_5, None, US, true));
    m.insert("claude-opus-5-5".into(), entry(opus_5_5, FAST, US, true));
    m.insert("claude-sonnet-5-5".into(), entry(sonnet_5_5, None, US, true));
    // These accept `{type: "disabled"}`, so the rewrite would change what the
    // caller asked for; they are left alone.
    m.insert("claude-opus-5".into(), entry(opus_5, FAST, US, false));
    m.insert("claude-opus-4-8".into(), entry(opus_5, None, US, false));
    m.insert("claude-opus-4-7".into(), entry(opus_5, None, US, false));
    m.insert("claude-opus-4-6".into(), entry(opus_5, None, US, false));
    m.insert("claude-sonnet-5".into(), entry(sonnet_5, None, US, false));
    m.insert("claude-sonnet-4-6".into(), entry(sonnet_4_6, None, US, false));
    m.insert(
        "claude-haiku-5-5".into(),
        ModelPrices {
            long_context: Some(LongContext {
                above_prompt_tokens: 100_000,
                prices: haiku_5_5_long,
            }),
            ..entry(haiku_5_5, None, US, false)
        },
    );
    // Older than 4.6: no US-only surcharge.
    m.insert("claude-haiku-4-5".into(), entry(haiku_4_5, None, 1000, false));

    // OpenAI (module docs): one cache-write price, in both columns. A
    // prompt over 272,000 tokens pays the higher tier.
    let openai = |input: f64, cache_write: f64, cache_read: f64, output: f64, long: Prices| ModelPrices {
        long_context: Some(LongContext {
            above_prompt_tokens: 272_000,
            prices: long,
        }),
        ..entry(
            prices(
                usd!(input),
                usd!(cache_write),
                usd!(cache_write),
                usd!(cache_read),
                usd!(output),
            ),
            None,
            1000,
            false,
        )
    };
    let long = |input: f64, cache_write: f64, cache_read: f64, output: f64| {
        prices(
            usd!(input),
            usd!(cache_write),
            usd!(cache_write),
            usd!(cache_read),
            usd!(output),
        )
    };
    // developers.openai.com, GPT-6.3 Astra's model page, 2026-12-11:
    // unchanged from GPT-6.2 Astra.
    m.insert(
        "gpt-6.3-astra".into(),
        openai(8.0, 10.0, 0.40, 40.0, long(16.0, 20.0, 0.80, 60.0)),
    );
    m.insert(
        "gpt-6.2-astra".into(),
        openai(8.0, 10.0, 0.40, 40.0, long(16.0, 20.0, 0.80, 60.0)),
    );
    m.insert(
        "gpt-6.2-sol".into(),
        openai(2.0, 2.50, 0.10, 10.0, long(4.0, 5.0, 0.20, 15.0)),
    );
    m.insert(
        "gpt-6.1-sol".into(),
        openai(2.0, 2.50, 0.10, 10.0, long(4.0, 5.0, 0.20, 15.0)),
    );
    m.insert(
        "gpt-6.1-terra".into(),
        openai(1.0, 1.25, 0.05, 5.0, long(2.0, 2.50, 0.10, 7.50)),
    );
    m.insert(
        "gpt-6-luna".into(),
        openai(0.10, 0.125, 0.01, 0.50, long(0.20, 0.25, 0.02, 0.75)),
    );
    m
}

/// $10 per 1,000 web searches.
const WEB_SEARCH_MICROS_PER_REQUEST: i64 = 10_000;

impl PriceTable {
    /// The built-in table, with `PRICING_TABLE_PATH`'s file laid over it
    /// when given.
    pub fn load(override_path: Option<&Path>) -> Result<Self, PricingError> {
        let mut table = Self::builtin();
        if let Some(path) = override_path {
            let text = std::fs::read_to_string(path)
                .map_err(|e| PricingError::Invalid(format!("cannot read {}: {e}", path.display())))?;
            table.apply_override(&text)?;
        }
        Ok(table)
    }

    /// The built-in table alone.
    pub fn builtin() -> Self {
        Self {
            models: builtin(),
            web_search_micros_per_request: WEB_SEARCH_MICROS_PER_REQUEST,
        }
    }

    /// Lay an override file's JSON over the table: each model it names
    /// replaces that model's entry whole.
    pub fn apply_override(&mut self, json: &str) -> Result<(), PricingError> {
        let file: OverrideFile = serde_json::from_str(json)
            .map_err(|e| PricingError::Invalid(format!("not a price table: {e}")))?;
        if let Some(usd) = file.web_search_usd_per_1000 {
            // Per 1,000 searches in dollars is per search in thousandths of a
            // dollar, so dollars × 1000 is micro-dollars per search.
            self.web_search_micros_per_request = to_scaled(usd, 1_000.0, "web_search_usd_per_1000")?;
        }
        for (model, entry) in file.models {
            let parsed = entry.parse(&model)?;
            self.models.insert(model, parsed);
        }
        Ok(())
    }

    /// Whether the table knows the model.
    pub fn knows(&self, model: &str) -> bool {
        self.models.contains_key(model)
    }

    /// The model's entry.
    pub fn model(&self, model: &str) -> Option<&ModelPrices> {
        self.models.get(model)
    }

    /// Whether the model proxy rewrites legacy thinking shapes for the model.
    pub fn rejects_disabled_thinking(&self, model: &str) -> bool {
        self.models
            .get(model)
            .is_some_and(|m| m.rejects_disabled_thinking)
    }

    /// The cost of one call in micro-dollars, rounded up; 0 for a model the
    /// table does not know. Every cache write is priced as a 5-minute write,
    /// because [`ModelUsage`] does not split them; the model proxy uses
    /// [`PriceTable::cost_of`].
    pub fn cost_usd_micros(&self, model: &str, usage: &ModelUsage) -> i64 {
        self.cost_of(
            model,
            &MeteredUsage {
                input_tokens: usage.input_tokens,
                output_tokens: usage.output_tokens,
                cache_read_tokens: usage.cache_read_tokens,
                cache_write_5m_tokens: usage.cache_write_tokens,
                ..MeteredUsage::default()
            },
        )
    }

    /// The cost of one call in micro-dollars, rounded up, from the full
    /// metered usage; 0 for a model the table does not know.
    pub fn cost_of(&self, model: &str, usage: &MeteredUsage) -> i64 {
        let Some(entry) = self.models.get(model) else {
            return 0;
        };
        let n = |v: i64| i128::from(v.max(0));
        let prompt = n(usage.input_tokens)
            + n(usage.cache_read_tokens)
            + n(usage.cache_write_5m_tokens)
            + n(usage.cache_write_1h_tokens);
        let p = match entry.long_context {
            Some(lc) if prompt > i128::from(lc.above_prompt_tokens) => lc.prices,
            _ => entry.standard,
        };
        // Token counts times micro-dollars per million tokens.
        let tokens = n(usage.input_tokens) * i128::from(p.input)
            + n(usage.output_tokens) * i128::from(p.output)
            + n(usage.cache_read_tokens) * i128::from(p.cache_read)
            + n(usage.cache_write_5m_tokens) * i128::from(p.cache_write_5m)
            + n(usage.cache_write_1h_tokens) * i128::from(p.cache_write_1h);
        let fast = if usage.fast {
            entry.fast_multiplier_permille.unwrap_or(1000)
        } else {
            1000
        };
        let geo = if usage.us_only {
            entry.us_inference_multiplier_permille
        } else {
            1000
        };
        let numerator = tokens * i128::from(fast) * i128::from(geo);
        let denominator: i128 = 1_000_000 * 1000 * 1000;
        let token_cost = div_ceil(numerator, denominator);
        let searches = n(usage.web_search_requests) * i128::from(self.web_search_micros_per_request);
        i64::try_from(token_cost + searches).unwrap_or(i64::MAX)
    }
}

fn div_ceil(a: i128, b: i128) -> i128 {
    // Both are non-negative here.
    (a + b - 1) / b
}

/// `value × scale`, rounded, refusing what cannot be a price.
fn to_scaled(value: f64, scale: f64, what: &str) -> Result<i64, PricingError> {
    let scaled = (value * scale).round();
    if !value.is_finite() || value < 0.0 || scaled > 1e15 {
        return Err(PricingError::Invalid(format!(
            "{what} must be a non-negative number"
        )));
    }
    Ok(scaled as i64)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OverrideFile {
    #[serde(default)]
    web_search_usd_per_1000: Option<f64>,
    #[serde(default)]
    models: HashMap<String, OverrideModel>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OverridePrices {
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write_5m: f64,
    cache_write_1h: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OverrideLongContext {
    above_prompt_tokens: i64,
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write_5m: f64,
    cache_write_1h: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OverrideModel {
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write_5m: f64,
    cache_write_1h: f64,
    #[serde(default)]
    long_context: Option<OverrideLongContext>,
    #[serde(default)]
    fast_multiplier: Option<f64>,
    #[serde(default)]
    us_inference_multiplier: Option<f64>,
    #[serde(default)]
    rejects_disabled_thinking: bool,
}

impl OverridePrices {
    fn parse(&self, model: &str) -> Result<Prices, PricingError> {
        let f = |v: f64, field: &str| to_scaled(v, 1_000_000.0, &format!("{model}.{field}"));
        Ok(Prices {
            input: f(self.input, "input")?,
            output: f(self.output, "output")?,
            cache_read: f(self.cache_read, "cache_read")?,
            cache_write_5m: f(self.cache_write_5m, "cache_write_5m")?,
            cache_write_1h: f(self.cache_write_1h, "cache_write_1h")?,
        })
    }
}

impl OverrideModel {
    fn parse(&self, model: &str) -> Result<ModelPrices, PricingError> {
        let standard = OverridePrices {
            input: self.input,
            output: self.output,
            cache_read: self.cache_read,
            cache_write_5m: self.cache_write_5m,
            cache_write_1h: self.cache_write_1h,
        }
        .parse(model)?;
        let long_context = match &self.long_context {
            None => None,
            Some(lc) => {
                if lc.above_prompt_tokens < 0 {
                    return Err(PricingError::Invalid(format!(
                        "{model}.long_context.above_prompt_tokens must not be negative"
                    )));
                }
                let prices = OverridePrices {
                    input: lc.input,
                    output: lc.output,
                    cache_read: lc.cache_read,
                    cache_write_5m: lc.cache_write_5m,
                    cache_write_1h: lc.cache_write_1h,
                }
                .parse(&format!("{model}.long_context"))?;
                Some(LongContext {
                    above_prompt_tokens: lc.above_prompt_tokens,
                    prices,
                })
            }
        };
        let fast = self
            .fast_multiplier
            .map(|m| to_scaled(m, 1000.0, &format!("{model}.fast_multiplier")))
            .transpose()?;
        let us = self
            .us_inference_multiplier
            .map(|m| to_scaled(m, 1000.0, &format!("{model}.us_inference_multiplier")))
            .transpose()?
            .unwrap_or(1000);
        Ok(ModelPrices {
            standard,
            long_context,
            fast_multiplier_permille: fast,
            us_inference_multiplier_permille: us,
            rejects_disabled_thinking: self.rejects_disabled_thinking,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(input: i64, output: i64, cache_read: i64, w5: i64, w1h: i64) -> MeteredUsage {
        MeteredUsage {
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: cache_read,
            cache_write_5m_tokens: w5,
            cache_write_1h_tokens: w1h,
            ..MeteredUsage::default()
        }
    }

    #[test]
    fn default_model_prices_match_the_pricing_page() {
        let t = PriceTable::builtin();
        let opus = t.model("claude-opus-5-5").unwrap();
        assert_eq!(
            opus.standard,
            Prices {
                input: 4_000_000,
                output: 20_000_000,
                cache_read: 200_000,
                cache_write_5m: 5_000_000,
                cache_write_1h: 8_000_000,
            }
        );
        assert!(opus.rejects_disabled_thinking);
        assert!(!t.rejects_disabled_thinking("claude-opus-4-8"));
        assert!(!t.rejects_disabled_thinking("no-such-model"));
        // Two models with fractional cents.
        assert_eq!(
            t.model("claude-haiku-5-5").unwrap().standard.cache_write_5m,
            125_000
        );
        assert_eq!(t.model("claude-haiku-5-5").unwrap().standard.cache_read, 10_000);
    }

    #[test]
    fn arithmetic() {
        let t = PriceTable::builtin();
        // 1M input at $4 and 1M output at $20.
        assert_eq!(
            t.cost_of("claude-opus-5-5", &usage(1_000_000, 1_000_000, 0, 0, 0)),
            24_000_000
        );
        // 1000 input, 500 output, 2000 cache read, 100 5m write, 10 1h write:
        // 4000 + 10000 + 400 + 500 + 80 = 14980 micro-dollars.
        assert_eq!(
            t.cost_of("claude-opus-5-5", &usage(1000, 500, 2000, 100, 10)),
            14_980
        );
        // The ledger's coarse usage prices every cache write as 5-minute.
        let coarse = ModelUsage {
            input_tokens: 1000,
            output_tokens: 500,
            cache_read_tokens: 2000,
            cache_write_tokens: 110,
        };
        assert_eq!(t.cost_usd_micros("claude-opus-5-5", &coarse), 14_950);
        assert_eq!(usage(1, 2, 3, 4, 5).model_usage().cache_write_tokens, 9);
    }

    #[test]
    fn rounds_up() {
        let t = PriceTable::builtin();
        // One input token on Opus 5.5 is exactly 4 micro-dollars.
        assert_eq!(t.cost_of("claude-opus-5-5", &usage(1, 0, 0, 0, 0)), 4);
        // One cache-read token is 0.2 micro-dollars: rounds up to 1.
        assert_eq!(t.cost_of("claude-opus-5-5", &usage(0, 0, 1, 0, 0)), 1);
        // Five are exactly 1; six are 1.2, so 2.
        assert_eq!(t.cost_of("claude-opus-5-5", &usage(0, 0, 5, 0, 0)), 1);
        assert_eq!(t.cost_of("claude-opus-5-5", &usage(0, 0, 6, 0, 0)), 2);
        assert_eq!(t.cost_of("claude-opus-5-5", &MeteredUsage::default()), 0);
    }

    #[test]
    fn unknown_model_costs_nothing() {
        let t = PriceTable::builtin();
        assert!(!t.knows("claude-unknown-1"));
        assert_eq!(
            t.cost_of("claude-unknown-1", &usage(1_000_000, 1_000_000, 0, 0, 0)),
            0
        );
        assert_eq!(t.cost_usd_micros("claude-unknown-1", &ModelUsage::default()), 0);
    }

    #[test]
    fn modifiers() {
        let t = PriceTable::builtin();
        let base = usage(1_000_000, 0, 0, 0, 0);
        let fast = MeteredUsage { fast: true, ..base };
        let us = MeteredUsage {
            us_only: true,
            ..base
        };
        let both = MeteredUsage {
            fast: true,
            us_only: true,
            ..base
        };
        assert_eq!(t.cost_of("claude-opus-5-5", &fast), 8_000_000);
        assert_eq!(t.cost_of("claude-opus-5-5", &us), 4_400_000);
        assert_eq!(t.cost_of("claude-opus-5-5", &both), 8_800_000);
        // No fast mode on Sonnet 5.5: the flag changes nothing.
        assert_eq!(t.cost_of("claude-sonnet-5-5", &fast), 2_000_000);
        // No US surcharge before 4.6.
        assert_eq!(t.cost_of("claude-haiku-4-5", &us), 1_000_000);
        // Web searches: $10 per 1000, unmultiplied.
        let search = MeteredUsage {
            web_search_requests: 3,
            fast: true,
            ..MeteredUsage::default()
        };
        assert_eq!(t.cost_of("claude-opus-5-5", &search), 30_000);
    }

    #[test]
    fn long_context_tier() {
        let t = PriceTable::builtin();
        // Exactly at the threshold: standard prices.
        assert_eq!(t.cost_of("claude-haiku-5-5", &usage(100_000, 0, 0, 0, 0)), 10_000);
        // Over it, counting cache reads into the prompt: all at the higher prices.
        assert_eq!(
            t.cost_of("claude-haiku-5-5", &usage(100_000, 0, 1, 0, 0)),
            50_000 + 1
        );
    }

    #[test]
    fn override_file_replaces_and_adds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prices.json");
        std::fs::write(
            &path,
            r#"{
              "web_search_usd_per_1000": 5,
              "models": {
                "claude-opus-5-5": {"input": 1, "output": 2, "cache_read": 0.1, "cache_write_5m": 1.25, "cache_write_1h": 2},
                "claude-new-1": {"input": 0.5, "output": 1, "cache_read": 0, "cache_write_5m": 0, "cache_write_1h": 0,
                                 "fast_multiplier": 3, "rejects_disabled_thinking": true}
              }
            }"#,
        )
        .unwrap();
        let t = PriceTable::load(Some(&path)).unwrap();
        assert_eq!(
            t.cost_of("claude-opus-5-5", &usage(1_000_000, 0, 0, 0, 0)),
            1_000_000
        );
        // The replaced entry lost the built-in flag: entries are replaced whole.
        assert!(!t.rejects_disabled_thinking("claude-opus-5-5"));
        assert!(t.rejects_disabled_thinking("claude-new-1"));
        let fast = MeteredUsage {
            fast: true,
            ..usage(1_000_000, 0, 0, 0, 0)
        };
        assert_eq!(t.cost_of("claude-new-1", &fast), 1_500_000);
        // Untouched entries keep their built-in prices.
        assert_eq!(
            t.cost_of("claude-sonnet-5-5", &usage(1_000_000, 0, 0, 0, 0)),
            2_000_000
        );
        let search = MeteredUsage {
            web_search_requests: 1,
            ..MeteredUsage::default()
        };
        assert_eq!(t.cost_of("claude-new-1", &search), 5_000);
    }

    #[test]
    fn bad_override_files_are_refused() {
        let mut t = PriceTable::builtin();
        for bad in [
            "not json",
            r#"{"models": {"m": {"input": 1}}}"#,
            r#"{"models": {"m": {"input": 1, "output": 1, "cache_read": 1, "cache_write_5m": 1, "cache_write_1h": 1, "inptu": 2}}}"#,
            r#"{"models": {"m": {"input": -1, "output": 1, "cache_read": 1, "cache_write_5m": 1, "cache_write_1h": 1}}}"#,
            r#"{"model": {}}"#,
        ] {
            assert!(t.apply_override(bad).is_err(), "{bad}");
        }
        let missing = std::path::Path::new("/nonexistent/nanode-prices.json");
        assert!(PriceTable::load(Some(missing)).is_err());
    }
}
