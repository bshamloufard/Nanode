//! Token counts, worked out from sizes as the module docs of
//! [`super`] say.

use serde::Serialize;
use serde_json::{Value, json};

/// Token counts as the fake reported them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    /// `input_tokens`.
    pub input_tokens: u64,
    /// `output_tokens`.
    pub output_tokens: u64,
    /// `cache_creation_input_tokens`.
    pub cache_creation_input_tokens: u64,
    /// `cache_read_input_tokens`.
    pub cache_read_input_tokens: u64,
    /// `cache_creation.ephemeral_5m_input_tokens`.
    pub cache_creation_5m: u64,
    /// `cache_creation.ephemeral_1h_input_tokens`.
    pub cache_creation_1h: u64,
}

impl Usage {
    pub(super) fn to_json(self) -> Value {
        json!({
            "input_tokens": self.input_tokens,
            "cache_creation_input_tokens": self.cache_creation_input_tokens,
            "cache_read_input_tokens": self.cache_read_input_tokens,
            "cache_creation": {
                "ephemeral_5m_input_tokens": self.cache_creation_5m,
                "ephemeral_1h_input_tokens": self.cache_creation_1h,
            },
            "output_tokens": self.output_tokens,
            "service_tier": "standard",
        })
    }
}

/// The usage the fake reports for a request body and `output_bytes` of
/// generated content (see the module docs for the formula).
pub fn usage_for(body: &[u8], parsed: &Value, output_bytes: usize) -> Usage {
    let t = (body.len() as u64).div_ceil(4);
    let mut u = Usage {
        input_tokens: t,
        output_tokens: (output_bytes as u64).div_ceil(4).max(1),
        ..Usage::default()
    };
    let (cached, one_hour) = cache_controls(parsed);
    if cached {
        let quarter = t / 4;
        u.cache_creation_input_tokens = quarter;
        u.cache_read_input_tokens = quarter;
        u.input_tokens = t - 2 * quarter;
        if one_hour {
            u.cache_creation_1h = quarter;
        } else {
            u.cache_creation_5m = quarter;
        }
    }
    u
}

/// Whether the body has any `cache_control`, and whether any asks for 1h.
fn cache_controls(v: &Value) -> (bool, bool) {
    match v {
        Value::Object(o) => o.iter().fold((false, false), |(any, hour), (k, x)| {
            let (a, h) = if k == "cache_control" {
                (true, x.get("ttl").and_then(Value::as_str) == Some("1h"))
            } else {
                cache_controls(x)
            };
            (any || a, hour || h)
        }),
        Value::Array(a) => a.iter().fold((false, false), |(any, hour), x| {
            let (a, h) = cache_controls(x);
            (any || a, hour || h)
        }),
        _ => (false, false),
    }
}
