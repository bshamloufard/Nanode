//! What the server tells people about the models a thread may use: a name,
//! a line on what each is for, the efforts it accepts and its default
//! effort. `GET /v1/models` lists `ANTHROPIC_ALLOWED_MODELS` with these;
//! a model the catalog does not know is listed by its id alone, among the
//! "more models", with no effort setting.
//!
//! Effort is the Messages API's `output_config.effort`. The model proxy sets
//! a thread's effort on every call it makes (`model_proxy::request`).

use nanode_proto::client::ModelInfo;

/// The efforts of the current Claude models, least first.
pub const CLAUDE_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// One model the catalog knows.
struct Entry {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    efforts: &'static [&'static str],
    default_effort: &'static str,
    featured: bool,
}

/// In the order a client shows them. Defaults are the API's own: Opus 5.5
/// and Haiku 5.5 run at `medium` when a call names no effort, Fable 5.2 and
/// Sonnet 5.5 at `high`.
const CATALOG: &[Entry] = &[
    Entry {
        id: "claude-opus-5-5",
        name: "Opus 5.5",
        description: "For complex work and everyday tasks",
        efforts: CLAUDE_EFFORTS,
        default_effort: "medium",
        featured: true,
    },
    Entry {
        id: "claude-fable-5-2",
        name: "Fable 5.2",
        description: "For your toughest challenges",
        efforts: CLAUDE_EFFORTS,
        default_effort: "high",
        featured: true,
    },
    Entry {
        id: "claude-sonnet-5-5",
        name: "Sonnet 5.5",
        description: "Most efficient for simpler tasks",
        efforts: CLAUDE_EFFORTS,
        default_effort: "high",
        featured: true,
    },
    Entry {
        id: "claude-haiku-5-5",
        name: "Haiku 5.5",
        description: "Fastest for quick tasks",
        efforts: CLAUDE_EFFORTS,
        default_effort: "medium",
        featured: true,
    },
];

/// The models a deployment offers when `ANTHROPIC_ALLOWED_MODELS` is unset.
pub fn default_allowed() -> Vec<String> {
    CATALOG
        .iter()
        .filter(|e| e.featured)
        .map(|e| e.id.to_owned())
        .collect()
}

/// What `GET /v1/models` says about one allowed model.
pub fn info(id: &str) -> ModelInfo {
    match CATALOG.iter().find(|e| e.id == id) {
        Some(e) => ModelInfo {
            id: id.to_owned(),
            name: e.name.to_owned(),
            description: Some(e.description.to_owned()),
            efforts: e.efforts.iter().map(|&s| s.to_owned()).collect(),
            default_effort: Some(e.default_effort.to_owned()),
            featured: e.featured,
        },
        None => ModelInfo {
            id: id.to_owned(),
            name: id.to_owned(),
            description: None,
            efforts: Vec::new(),
            default_effort: None,
            featured: false,
        },
    }
}

/// The allowed models, catalog order first, then the rest as configured.
pub fn list(allowed: &[String]) -> Vec<ModelInfo> {
    let rank = |id: &str| CATALOG.iter().position(|e| e.id == id).unwrap_or(CATALOG.len());
    let mut ids: Vec<&String> = allowed.iter().collect();
    // Stable: unknown models keep their configured order after the catalog's.
    ids.sort_by_key(|id| rank(id));
    ids.into_iter().map(|id| info(id)).collect()
}

/// Whether `effort` is one `model` accepts.
pub fn accepts_effort(model: &str, effort: &str) -> bool {
    CATALOG
        .iter()
        .find(|e| e.id == model)
        .is_some_and(|e| e.efforts.contains(&effort))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_the_catalog_in_order_and_unknown_models_last() {
        let allowed = vec![
            "claude-opus-4-8".to_owned(),
            "claude-haiku-5-5".to_owned(),
            "claude-opus-5-5".to_owned(),
        ];
        let ids: Vec<String> = list(&allowed).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["claude-opus-5-5", "claude-haiku-5-5", "claude-opus-4-8"]);
    }

    #[test]
    fn an_unknown_model_is_listed_by_its_id_with_no_effort() {
        let m = info("claude-opus-4-8");
        assert_eq!(m.name, "claude-opus-4-8");
        assert!(m.efforts.is_empty() && m.default_effort.is_none() && !m.featured);
        assert!(!accepts_effort("claude-opus-4-8", "high"));
    }

    #[test]
    fn known_models_accept_their_efforts_only() {
        assert!(accepts_effort("claude-opus-5-5", "xhigh"));
        assert!(!accepts_effort("claude-opus-5-5", "extreme"));
        assert_eq!(info("claude-opus-5-5").default_effort.as_deref(), Some("medium"));
        assert_eq!(info("claude-sonnet-5-5").default_effort.as_deref(), Some("high"));
    }

    #[test]
    fn every_catalog_model_has_a_price() {
        let prices = crate::pricing::PriceTable::builtin();
        for id in default_allowed() {
            assert!(prices.knows(&id), "{id} has no price");
        }
    }
}
