//! The models and the accounts that pay for them (client-protocol.md, Account).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::common::ModelProvider;
use crate::secret::Secret;

/// `GET /v1/models`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelList {
    /// The models a thread may use.
    pub models: Vec<ModelInfo>,
}

/// A model a thread may use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    /// What `model` fields hold.
    pub id: String,
    /// For people.
    pub name: String,
    /// Who runs it.
    pub provider: ModelProvider,
    /// Whether this user can run it now: they have a plan or an API key of
    /// their own connected for its provider that it has not refused.
    pub available: bool,
    /// One line on what it is for; omitted when the server knows none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The efforts a thread may ask of it, least first; empty when it has
    /// no effort setting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    /// The effort it runs at when a thread names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    /// Shown first, where a client picks a model; the rest are "more models".
    #[serde(default)]
    pub featured: bool,
}

/// `GET /v1/model-accounts`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelAccountList {
    /// One per provider the server runs, in the order a page shows them.
    pub providers: Vec<ProviderAccount>,
}

/// A model provider and what the user has connected for it
/// (client-protocol.md, Model accounts; decision 0033). What `GET
/// /v1/model-accounts` lists and every connecting route returns.
///
/// Nanode holds no model key of its own: every call runs on the user's
/// plan, else on their own API key. A user may have both at once; the plan
/// pays first, and the key takes over while the plan is used up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccount {
    /// The provider.
    pub provider: ModelProvider,
    /// For people: `Anthropic`, `OpenAI`.
    pub name: String,
    /// The ways this server lets the user connect, in the order a page
    /// offers them: the plan's way first, then `api_key`.
    pub methods: Vec<ModelAccountKind>,
    /// The user's subscription: a Claude plan (Anthropic) or a ChatGPT
    /// sign-in (OpenAI). Absent when none is connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Plan>,
    /// The user's own API key. Absent when none is connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<ApiKey>,
}

string_enum! {
    /// A way to connect a model provider.
    pub enum ModelAccountKind {
        /// An API key of the provider's.
        ApiKey => "api_key",
        /// A ChatGPT sign-in, whose plan pays (OpenAI).
        Chatgpt => "chatgpt",
        /// A Claude plan's setup token, which Claude Code runs on
        /// (Anthropic; decision 0032).
        ClaudePlan => "claude_plan",
    }
}

string_enum! {
    /// Where a connected plan stands.
    pub enum PlanStatus {
        /// Usable, as far as the server knows.
        Ok => "ok",
        /// The provider refused it: connect it again (a ChatGPT sign-in
        /// ended, or `claude setup-token` must be run again).
        NeedsSignIn => "needs_sign_in",
        /// Used up until `resets_at`; the user's own API key, if any, pays
        /// meanwhile.
        Limited => "limited",
    }
}

/// A user's subscription with a provider. Its token is never sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// `chatgpt` or `claude_plan`.
    pub kind: ModelAccountKind,
    /// What a person recognises it by: a ChatGPT account's email, or a
    /// Claude plan token's first characters and last four.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The plan's name as the provider writes it (`plus`), when it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// When it was connected.
    #[serde(with = "crate::time::ts")]
    pub connected_at: DateTime<Utc>,
    /// Where it stands.
    pub status: PlanStatus,
    /// When a `limited` plan is usable again.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::ts_opt"
    )]
    pub resets_at: Option<DateTime<Utc>>,
}

string_enum! {
    /// Whether the provider still accepts a user's API key.
    pub enum ModelAccountStatus {
        /// It does, as far as the server knows.
        Ok => "ok",
        /// It refused it (the key was revoked): connect one again.
        NeedsSignIn => "needs_sign_in",
    }
}

/// A user's own API key with a provider. The key is never sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKey {
    /// Its first characters and last four (`sk-ant-api03…a1b2`).
    pub label: String,
    /// When it was connected.
    #[serde(with = "crate::time::ts")]
    pub connected_at: DateTime<Utc>,
    /// Whether the provider still accepts it.
    pub status: ModelAccountStatus,
}

/// `PUT /v1/model-accounts/{provider}/api-key`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutModelApiKey {
    /// The provider's API key: 1 to 512 bytes, no whitespace.
    pub key: Secret,
}

/// `PUT /v1/model-accounts/anthropic/claude-plan`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutClaudePlan {
    /// What `claude setup-token` printed: starts `sk-ant-oat`, 1 to 512
    /// bytes, no whitespace. The server checks only that shape.
    pub token: Secret,
}

/// `POST /v1/model-accounts/openai/chatgpt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartChatgptSignIn {
    /// `http://127.0.0.1:<port>/auth/callback`, where the client listens.
    pub redirect_uri: String,
}

/// The answer to `POST /v1/model-accounts/openai/chatgpt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatgptSignInUrl {
    /// OpenAI's sign-in page for this attempt. Carries its `state`.
    pub authorize_url: Secret,
    /// When the attempt stops working.
    #[serde(with = "crate::time::ts")]
    pub expires_at: DateTime<Utc>,
}

/// `POST /v1/model-accounts/openai/chatgpt/finish`: the query of the
/// request the browser sent to `redirect_uri`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinishChatgptSignIn {
    /// The attempt's `state`. Works once.
    pub state: Secret,
    /// OpenAI's authorization code.
    pub code: Secret,
    /// The client id OpenAI issued, when the query carries one: a first
    /// sign-in's always does; a later one, which reuses the id issued
    /// before, may not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
}
