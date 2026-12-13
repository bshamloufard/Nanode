//! What the server tells people about the models a thread may use: a name,
//! a line on what each is for, the efforts it accepts and its default
//! effort. `GET /v1/models` lists `ANTHROPIC_ALLOWED_MODELS` and
//! `OPENAI_ALLOWED_MODELS` with these; a model the catalog does not know is
//! listed by its id alone, among the "more models", with no effort setting.
//!
//! Effort is the Messages API's `output_config.effort` and the Responses
//! API's `reasoning.effort`. The model proxy sets a thread's effort on
//! every call it makes (`model_proxy::request`).

use nanode_proto::ModelProvider;
use nanode_proto::client::ModelInfo;

/// The efforts of the current Claude models, least first.
pub const CLAUDE_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// The efforts of the current OpenAI models, least first: Pi's levels, which
/// it sends as `reasoning.effort` unchanged (`thinkingLevelMap` in Pi's
/// model data).
pub const OPENAI_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// One model the catalog knows.
struct Entry {
    id: &'static str,
    provider: ModelProvider,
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
        provider: ModelProvider::Anthropic,
        name: "Opus 5.5",
        description: "For complex work and everyday tasks",
        efforts: CLAUDE_EFFORTS,
        default_effort: "medium",
        featured: true,
    },
    Entry {
        id: "claude-fable-5-2",
        provider: ModelProvider::Anthropic,
        name: "Fable 5.2",
        description: "For your toughest challenges",
        efforts: CLAUDE_EFFORTS,
        default_effort: "high",
        featured: true,
    },
    Entry {
        id: "claude-sonnet-5-5",
        provider: ModelProvider::Anthropic,
        name: "Sonnet 5.5",
        description: "Most efficient for simpler tasks",
        efforts: CLAUDE_EFFORTS,
        default_effort: "high",
        featured: true,
    },
    Entry {
        id: "claude-haiku-5-5",
        provider: ModelProvider::Anthropic,
        name: "Haiku 5.5",
        description: "Fastest for quick tasks",
        efforts: CLAUDE_EFFORTS,
        default_effort: "medium",
        featured: true,
    },
    // OpenAI's: the newest of each family, run on both the API and
    // ChatGPT plans (GPT-6.3 Astra: developers.openai.com, models,
    // 2026-12-11). OpenAI documents `medium` as the default reasoning effort.
    Entry {
        id: "gpt-6.3-astra",
        provider: ModelProvider::Openai,
        name: "GPT-6.3 Astra",
        description: "OpenAI's most capable model",
        efforts: OPENAI_EFFORTS,
        default_effort: "medium",
        featured: true,
    },
    // Named for a deployment that still allows it, and its threads.
    Entry {
        id: "gpt-6.2-astra",
        provider: ModelProvider::Openai,
        name: "GPT-6.2 Astra",
        description: "OpenAI's previous flagship",
        efforts: OPENAI_EFFORTS,
        default_effort: "medium",
        featured: false,
    },
    Entry {
        id: "gpt-6.2-sol",
        provider: ModelProvider::Openai,
        name: "GPT-6.2 Sol",
        description: "OpenAI's model for everyday work",
        efforts: OPENAI_EFFORTS,
        default_effort: "medium",
        featured: true,
    },
    Entry {
        id: "gpt-6.1-terra",
        provider: ModelProvider::Openai,
        name: "GPT-6.1 Terra",
        description: "Lighter and cheaper",
        efforts: OPENAI_EFFORTS,
        default_effort: "medium",
        featured: true,
    },
    Entry {
        id: "gpt-6-luna",
        provider: ModelProvider::Openai,
        name: "GPT-6 Luna",
        description: "Fastest for quick tasks",
        efforts: OPENAI_EFFORTS,
        default_effort: "medium",
        featured: true,
    },
];

/// The models of `provider` a deployment offers when its
/// `…_ALLOWED_MODELS` is unset.
pub fn default_allowed(provider: &ModelProvider) -> Vec<String> {
    CATALOG
        .iter()
        .filter(|e| e.featured && &e.provider == provider)
        .map(|e| e.id.to_owned())
        .collect()
}

/// The provider the catalog gives `id`, when it knows the model.
pub fn catalog_provider(id: &str) -> Option<ModelProvider> {
    CATALOG.iter().find(|e| e.id == id).map(|e| e.provider.clone())
}

/// What `GET /v1/models` says about one allowed model of `provider`, which
/// the user can run or not.
pub fn info(id: &str, provider: ModelProvider, available: bool) -> ModelInfo {
    match CATALOG.iter().find(|e| e.id == id) {
        Some(e) => ModelInfo {
            id: id.to_owned(),
            name: e.name.to_owned(),
            provider,
            available,
            description: Some(e.description.to_owned()),
            efforts: e.efforts.iter().map(|&s| s.to_owned()).collect(),
            default_effort: Some(e.default_effort.to_owned()),
            featured: e.featured,
        },
        None => ModelInfo {
            id: id.to_owned(),
            name: id.to_owned(),
            provider,
            available,
            description: None,
            efforts: Vec::new(),
            default_effort: None,
            featured: false,
        },
    }
}

/// The allowed models with their providers, catalog order first, then the
/// rest as configured; `available` says which providers the user can run.
pub fn list<'a>(
    allowed: impl IntoIterator<Item = (&'a str, ModelProvider)>,
    available: impl Fn(&ModelProvider) -> bool,
) -> Vec<ModelInfo> {
    let rank = |id: &str| CATALOG.iter().position(|e| e.id == id).unwrap_or(CATALOG.len());
    let mut models: Vec<(&str, ModelProvider)> = allowed.into_iter().collect();
    // Stable: unknown models keep their configured order after the catalog's.
    models.sort_by_key(|(id, _)| rank(id));
    models
        .into_iter()
        .map(|(id, provider)| {
            let ok = available(&provider);
            info(id, provider, ok)
        })
        .collect()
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
        let a = ModelProvider::Anthropic;
        let allowed = [
            ("claude-opus-4-8", a.clone()),
            ("gpt-6-luna", ModelProvider::Openai),
            ("claude-haiku-5-5", a.clone()),
            ("claude-opus-5-5", a.clone()),
        ];
        let listed = list(allowed, |p| *p == ModelProvider::Anthropic);
        let ids: Vec<(&str, bool)> = listed.iter().map(|m| (m.id.as_str(), m.available)).collect();
        assert_eq!(
            ids,
            [
                ("claude-opus-5-5", true),
                ("claude-haiku-5-5", true),
                ("gpt-6-luna", false),
                ("claude-opus-4-8", true)
            ]
        );
        assert_eq!(listed[2].provider, ModelProvider::Openai);
    }

    #[test]
    fn an_unknown_model_is_listed_by_its_id_with_no_effort() {
        let m = info("claude-opus-4-8", ModelProvider::Anthropic, true);
        assert_eq!(m.name, "claude-opus-4-8");
        assert!(m.efforts.is_empty() && m.default_effort.is_none() && !m.featured);
        assert!(!accepts_effort("claude-opus-4-8", "high"));
    }

    #[test]
    fn known_models_accept_their_efforts_only() {
        assert!(accepts_effort("claude-opus-5-5", "xhigh"));
        assert!(!accepts_effort("claude-opus-5-5", "extreme"));
        let a = || ModelProvider::Anthropic;
        assert_eq!(
            info("claude-opus-5-5", a(), true).default_effort.as_deref(),
            Some("medium")
        );
        assert_eq!(
            info("claude-sonnet-5-5", a(), true).default_effort.as_deref(),
            Some("high")
        );
        assert!(accepts_effort("gpt-6.2-sol", "max"));
    }

    #[test]
    fn every_catalog_model_has_a_price() {
        let prices = crate::pricing::PriceTable::builtin();
        for e in CATALOG {
            assert!(prices.knows(e.id), "{} has no price", e.id);
        }
    }
}
