//! Replaces the daemon's own tokens with `[redacted:<name>]` in everything
//! that leaves the sandbox as an event or a delta (daemon-protocol.md,
//! Secrets). Best effort: a token split across deltas passes through.

/// The token values the daemon has held, by name. Old values are kept: a
/// tool may print a token that has since been rotated.
#[derive(Default, Clone)]
pub struct Redactor {
    values: Vec<(String, &'static str)>,
}

/// Tokens shorter than this are not worth replacing (and would match
/// ordinary text).
const MIN_LEN: usize = 8;

/// How many values are kept; the oldest go first.
const MAX_VALUES: usize = 64;

impl Redactor {
    /// Remembers `value` under `name`.
    pub fn add(&mut self, name: &'static str, value: &str) {
        if value.len() < MIN_LEN || self.values.iter().any(|(v, _)| v == value) {
            return;
        }
        if self.values.len() >= MAX_VALUES {
            self.values.remove(0);
        }
        self.values.push((value.to_owned(), name));
        // Longer values first, so one that contains another is replaced whole.
        self.values.sort_by_key(|(v, _)| std::cmp::Reverse(v.len()));
    }

    /// `text` with every known value replaced.
    pub fn text(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for (value, name) in &self.values {
            if out.contains(value.as_str()) {
                out = out.replace(value.as_str(), &format!("[redacted:{name}]"));
            }
        }
        out
    }

    /// `value` with every string in it redacted, keys included.
    pub fn json(&self, value: &serde_json::Value) -> serde_json::Value {
        use serde_json::Value;
        match value {
            Value::String(s) => Value::String(self.text(s)),
            Value::Array(items) => Value::Array(items.iter().map(|v| self.json(v)).collect()),
            Value::Object(map) => {
                Value::Object(map.iter().map(|(k, v)| (self.text(k), self.json(v))).collect())
            }
            other => other.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_values_are_replaced_by_name() {
        let mut r = Redactor::default();
        r.add("proxy_token", "nanode-dummy-proxy-1");
        r.add("git_token", "nanode-dummy-git-1");
        r.add("short", "abc");
        assert_eq!(
            r.text("a nanode-dummy-proxy-1 b nanode-dummy-git-1 abc"),
            "a [redacted:proxy_token] b [redacted:git_token] abc"
        );
        let v = serde_json::json!({"x": ["nanode-dummy-git-1"], "nanode-dummy-git-1": 1});
        assert_eq!(
            r.json(&v),
            serde_json::json!({"x": ["[redacted:git_token]"], "[redacted:git_token]": 1})
        );
    }
}
