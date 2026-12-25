//! Reading the settings: names, defaults and what is refused at start.

use std::time::Duration;

use nanode_proto::{Harness, ModelProvider, Secret};
use url::Url;

use super::{
    AnthropicConfig, ApnsConfig, AuthConfig, Config, ConfigError, DEFAULT_MAX_SANDBOXES, GitHubAppConfig,
    LocalSandboxConfig, OpenAiConfig, S3Config, SandboxProviderConfig, SignInAdminConfig, trimmed,
};

pub(super) const DEFAULT_MODEL: &str = "claude-opus-5-5";

/// `ANTHROPIC_ALLOWED_BETAS` when unset: the `anthropic-beta` values
/// Claude Code 2.1.346 sends on an API key with
/// `CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS=1` (Pi sends only the first).
/// Each only changes how Anthropic handles the request, and what it costs
/// is in the answer's `usage`, which the meter reads:
///
/// - `interleaved-thinking-2025-05-14`: thinking between tool calls.
/// - `context-1m-2025-08-07`: the long context window; its higher prices
///   are in the price table's long-context tiers.
/// - `effort-2025-11-24`: `output_config.effort`.
/// - `extended-cache-ttl-2025-04-11`: one-hour cache writes, metered from
///   `cache_creation.ephemeral_1h_input_tokens`.
/// - `context-management-2025-06-27`: clearing old tool results.
/// - `redact-thinking-2026-02-12`: thinking sent back redacted.
/// - `output-300k-2026-03-24`: a higher `max_tokens` cap.
/// - `structured-outputs-2025-12-15`: `output_config.format`.
/// - `token-counting-2024-11-01`: `count_tokens`.
///
/// Left out, among others: `oauth-2025-04-20` (a plan's sign-in; a plan's
/// calls never reach the proxy); the server-side classifier review
/// (`dangerous-tool-use-…`, `auto-mode-classifier-…`,
/// `evaluate-safeguards-…`), the advisor tool (`advisor-tool-…`),
/// `server-side-fallback-…` and `fallback-credit-…`, `web-search-…`,
/// `mcp-servers-…`, `files-api-…`, `tool-search-tool-…`, `fast-mode-…`
/// (priced apart) and `task-budgets-…`: each runs a model or a tool on
/// Anthropic's side, another model than the thread's, or a price the meter
/// does not know. Claude Code retries without a value the provider refuses
/// for want of its header.
pub(super) const DEFAULT_BETAS: &str = "interleaved-thinking-2025-05-14,context-1m-2025-08-07,effort-2025-11-24,\
                             extended-cache-ttl-2025-04-11,context-management-2025-06-27,\
                             redact-thinking-2026-02-12,output-300k-2026-03-24,\
                             structured-outputs-2025-12-15,token-counting-2024-11-01";

/// What is wrong with a value the URL parser refused, in words a person
/// reads. The parser calls a value with no scheme a "relative URL without a
/// base"; `start` says what a URL here starts with. Its other messages
/// ("invalid port number", "empty host") are plain already.
fn url_problem(e: url::ParseError, start: &str) -> String {
    match e {
        url::ParseError::RelativeUrlWithoutBase => format!("not a URL: it needs to start with {start}"),
        other => other.to_string(),
    }
}

/// `APNS_TOPICS`: bundle ids separated by commas; at least one, each a
/// bundle id ([`crate::push::is_bundle_id`]).
fn apns_topics(value: &str) -> Result<Vec<String>, ConfigError> {
    let mut topics: Vec<String> = Vec::new();
    for topic in value.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if !crate::push::is_bundle_id(topic) {
            return Err(ConfigError::Invalid {
                name: "APNS_TOPICS",
                why: "every entry must be a bundle id (letters, digits, dots and dashes)".to_owned(),
            });
        }
        if !topics.iter().any(|t| t == topic) {
            topics.push(topic.to_owned());
        }
    }
    if topics.is_empty() {
        return Err(ConfigError::Missing("APNS_TOPICS"));
    }
    Ok(topics)
}

/// `NANODE_APP_LINK_URL`: an absolute URL whose scheme a page may link to.
fn app_link_url(value: &str) -> Result<Url, ConfigError> {
    let invalid = |why: &str| ConfigError::Invalid {
        name: "NANODE_APP_LINK_URL",
        why: why.to_owned(),
    };
    let url = Url::parse(value.trim())
        .map_err(|e| invalid(&url_problem(e, "a scheme, such as https:// or nanode://")))?;
    // The scheme is lower-cased by the parser.
    if matches!(url.scheme(), "javascript" | "data" | "vbscript" | "file" | "blob") {
        return Err(invalid(
            "not an address that opens the app (javascript, data, vbscript, file and blob are refused)",
        ));
    }
    Ok(url)
}

impl Config {
    /// Read the settings from the process environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Read the settings through `get`, which returns a variable's value.
    /// Empty values count as unset.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let opt = |name: &'static str| get(name).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
        let req = |name: &'static str| opt(name).ok_or(ConfigError::Missing(name));
        let url = |name: &'static str, value: String| {
            Url::parse(value.trim_end_matches('/')).map_err(|e| ConfigError::Invalid {
                name,
                why: url_problem(e, "https:// or http://"),
            })
        };
        let number = |name: &'static str, default: u64| match opt(name) {
            None => Ok(default),
            Some(v) => v.parse::<u64>().map_err(|_| ConfigError::Invalid {
                name,
                why: "not a whole number".to_owned(),
            }),
        };
        let count = |name: &'static str, default: u32| {
            u32::try_from(number(name, default.into())?).map_err(|_| ConfigError::Invalid {
                name,
                why: "too large".to_owned(),
            })
        };
        let key = |name: &'static str| {
            let value = req(name)?;
            if value.len() < crate::tokens::MIN_KEY_BYTES {
                return Err(ConfigError::Invalid {
                    name,
                    why: format!("must be at least {} bytes", crate::tokens::MIN_KEY_BYTES),
                });
            }
            Ok(Secret::new(value))
        };

        let supabase_url = url("SUPABASE_URL", req("SUPABASE_URL")?)?;
        let issuer =
            opt("SUPABASE_JWT_ISSUER").unwrap_or_else(|| format!("{}/auth/v1", trimmed(&supabase_url)));
        let jwks_url = url(
            "SUPABASE_JWKS_URL",
            opt("SUPABASE_JWKS_URL").unwrap_or_else(|| format!("{issuer}/.well-known/jwks.json")),
        )?;

        let default_model = opt("NANODE_DEFAULT_MODEL").unwrap_or_else(|| DEFAULT_MODEL.to_owned());
        let models = |name: &'static str, provider: ModelProvider| -> Vec<String> {
            match opt(name) {
                Some(v) if v == "none" => Vec::new(),
                Some(v) => v
                    .split(',')
                    .map(|m| m.trim().to_owned())
                    .filter(|m| !m.is_empty())
                    .collect(),
                // Unset: the models the catalog features (crate::models).
                None => crate::models::default_allowed(&provider),
            }
        };
        let mut allowed_models = models("ANTHROPIC_ALLOWED_MODELS", ModelProvider::Anthropic);
        let mut openai_models = models("OPENAI_ALLOWED_MODELS", ModelProvider::Openai);
        if let Some(both) = allowed_models.iter().find(|m| openai_models.contains(m)) {
            return Err(ConfigError::Invalid {
                name: "OPENAI_ALLOWED_MODELS",
                why: format!("{both} is also in ANTHROPIC_ALLOWED_MODELS; a model has one provider"),
            });
        }
        // The default model is offered whatever the lists say, by the
        // provider the catalog gives it (Anthropic for a model it does not
        // know).
        if !allowed_models.contains(&default_model) && !openai_models.contains(&default_model) {
            match crate::models::catalog_provider(&default_model) {
                Some(ModelProvider::Openai) => openai_models.push(default_model.clone()),
                _ => allowed_models.push(default_model.clone()),
            }
        }
        let chatgpt_sign_in = match opt("NANODE_CHATGPT_SIGN_IN").as_deref() {
            None | Some("off") => false,
            Some("on") => true,
            Some(_) => {
                return Err(ConfigError::Invalid {
                    name: "NANODE_CHATGPT_SIGN_IN",
                    why: "use on or off".to_owned(),
                });
            }
        };
        let allowed_betas: Vec<String> = opt("ANTHROPIC_ALLOWED_BETAS")
            .unwrap_or_else(|| DEFAULT_BETAS.to_owned())
            .split(',')
            .map(|b| b.trim().to_owned())
            .filter(|b| !b.is_empty())
            .collect();

        let github_app = match opt("GITHUB_APP_ID") {
            None => None,
            Some(app_id) => Some(GitHubAppConfig {
                app_id,
                client_id: opt("GITHUB_APP_CLIENT_ID"),
                slug: opt("GITHUB_APP_SLUG"),
                // Hosts often store a PEM with literal "\n" in place of newlines.
                private_key: Secret::new(req("GITHUB_APP_PRIVATE_KEY")?.replace("\\n", "\n")),
                webhook_secret: opt("GITHUB_WEBHOOK_SECRET").map(Secret::new),
            }),
        };

        let apns = match opt("APNS_TEAM_ID") {
            None => None,
            Some(team_id) => Some(ApnsConfig {
                team_id,
                key_id: req("APNS_KEY_ID")?,
                private_key: Secret::new(req("APNS_PRIVATE_KEY")?.replace("\\n", "\n")),
                base_url: url(
                    "APNS_BASE_URL",
                    opt("APNS_BASE_URL").unwrap_or_else(|| "https://api.push.apple.com".to_owned()),
                )?,
                sandbox_base_url: url(
                    "APNS_SANDBOX_BASE_URL",
                    opt("APNS_SANDBOX_BASE_URL")
                        .unwrap_or_else(|| "https://api.sandbox.push.apple.com".to_owned()),
                )?,
                topics: apns_topics(&req("APNS_TOPICS")?)?,
            }),
        };

        let s3 = match opt("S3_ENDPOINT") {
            None => None,
            Some(endpoint) => Some(S3Config {
                endpoint: url("S3_ENDPOINT", endpoint)?,
                region: req("S3_REGION")?,
                bucket: req("S3_BUCKET")?,
                access_key_id: req("S3_ACCESS_KEY_ID")?,
                secret_access_key: Secret::new(req("S3_SECRET_ACCESS_KEY")?),
            }),
        };

        let sandbox = match opt("NANODE_SANDBOX_PROVIDER").as_deref() {
            None | Some("daytona") => SandboxProviderConfig::Daytona,
            Some("local") => {
                if opt("NANODE_ALLOW_INSECURE_LOCAL_PROVIDER").as_deref() != Some("1") {
                    return Err(ConfigError::Invalid {
                        name: "NANODE_SANDBOX_PROVIDER",
                        why: "the local provider has no isolation; set NANODE_ALLOW_INSECURE_LOCAL_PROVIDER=1 to use it"
                            .to_owned(),
                    });
                }
                SandboxProviderConfig::Local(LocalSandboxConfig {
                    root: req("NANODE_LOCAL_SANDBOX_ROOT")?.into(),
                    daemon_bin: req("NANODE_LOCAL_DAEMON_BIN")?.into(),
                    pi_bin: opt("NANODE_LOCAL_PI_BIN").map(Into::into),
                    claude_bin: opt("NANODE_LOCAL_CLAUDE_BIN").map(Into::into),
                    extension_dir: opt("NANODE_LOCAL_EXTENSION_DIR").map(Into::into),
                    agent_user: opt("NANODE_LOCAL_AGENT_USER"),
                    chromium_bin: opt("NANODE_LOCAL_CHROMIUM_BIN").map(Into::into),
                })
            }
            Some(other) => {
                return Err(ConfigError::Invalid {
                    name: "NANODE_SANDBOX_PROVIDER",
                    why: format!("unknown provider {other:?}; use daytona or local"),
                });
            }
        };

        let sign_in_admin = match opt("SUPABASE_SECRET_KEY") {
            None => None,
            Some(key) => Some(SignInAdminConfig {
                auth_url: url("SUPABASE_URL", format!("{}/auth/v1", trimmed(&supabase_url)))?,
                secret_key: Secret::new(key),
            }),
        };

        let port = number("PORT", 8080)?;
        Ok(Self {
            port: u16::try_from(port).map_err(|_| ConfigError::Invalid {
                name: "PORT",
                why: "not a port number".to_owned(),
            })?,
            bind_addr: match opt("NANODE_BIND_ADDR") {
                None => std::net::IpAddr::from([0, 0, 0, 0]),
                Some(addr) => addr.parse().map_err(|_| ConfigError::Invalid {
                    name: "NANODE_BIND_ADDR",
                    why: "not an IP address (for example 0.0.0.0, 127.0.0.1 or ::)".to_owned(),
                })?,
            },
            public_base_url: url("PUBLIC_BASE_URL", req("PUBLIC_BASE_URL")?)?,
            env: opt("NANODE_ENV").unwrap_or_else(|| "dev".to_owned()),
            database_url: Secret::new(req("DATABASE_URL")?),
            database_max_connections: count("DATABASE_MAX_CONNECTIONS", 10)?,
            database_idle_timeout: Duration::from_secs(number("DATABASE_IDLE_TIMEOUT_SECS", 30)?),
            auth: AuthConfig {
                issuer,
                jwks_url,
                audience: opt("SUPABASE_JWT_AUDIENCE").unwrap_or_else(|| "authenticated".to_owned()),
                legacy_hs256_secret: opt("SUPABASE_JWT_SECRET").map(Secret::new),
                allowed_users: crate::auth::AllowedUsers::parse(&req("NANODE_ALLOWED_USERS")?).map_err(
                    |why| match why {
                        None => ConfigError::Missing("NANODE_ALLOWED_USERS"),
                        Some(why) => ConfigError::Invalid {
                            name: "NANODE_ALLOWED_USERS",
                            why,
                        },
                    },
                )?,
            },
            anthropic: AnthropicConfig {
                base_url: url(
                    "ANTHROPIC_BASE_URL",
                    opt("ANTHROPIC_BASE_URL").unwrap_or_else(|| "https://api.anthropic.com".to_owned()),
                )?,
                version_default: opt("ANTHROPIC_VERSION_DEFAULT").unwrap_or_else(|| "2023-06-01".to_owned()),
                allowed_models,
                allowed_betas,
                harness: Harness::ClaudeCode,
                pricing_table_path: opt("PRICING_TABLE_PATH").map(Into::into),
            },
            openai: OpenAiConfig {
                base_url: url(
                    "OPENAI_BASE_URL",
                    opt("OPENAI_BASE_URL").unwrap_or_else(|| "https://api.openai.com/v1".to_owned()),
                )?,
                auth_url: url(
                    "OPENAI_AUTH_URL",
                    opt("OPENAI_AUTH_URL").unwrap_or_else(|| "https://auth.openai.com".to_owned()),
                )?,
                allowed_models: openai_models,
                chatgpt_sign_in,
            },
            default_model,
            daemon_token_key: key("DAEMON_TOKEN_SIGNING_KEY")?,
            proxy_token_key: key("PROXY_TOKEN_SIGNING_KEY")?,
            // When set, as long as a signing key: it is a bearer anyone may
            // try against the public cron routes.
            cron_shared_secret: opt("CRON_SHARED_SECRET")
                .map(|_| key("CRON_SHARED_SECRET"))
                .transpose()?,
            github_api_url: url(
                "GITHUB_API_URL",
                opt("GITHUB_API_URL").unwrap_or_else(|| "https://api.github.com".to_owned()),
            )?,
            github_git_url: url(
                "GITHUB_GIT_URL",
                opt("GITHUB_GIT_URL").unwrap_or_else(|| "https://github.com".to_owned()),
            )?,
            github_api_version: opt("GITHUB_API_VERSION").unwrap_or_else(|| "2026-03-10".to_owned()),
            github_app,
            github_client_secret: opt("GITHUB_APP_CLIENT_SECRET").map(Secret::new),
            app_link_url: opt("NANODE_APP_LINK_URL").map(|v| app_link_url(&v)).transpose()?,
            s3,
            sandbox,
            sandbox_image: opt("NANODE_SANDBOX_IMAGE").unwrap_or_else(|| "default".to_owned()),
            sandbox_size: opt("NANODE_SANDBOX_SIZE").unwrap_or_else(|| "medium".to_owned()),
            max_active_threads_limit: count("NANODE_MAX_ACTIVE_THREADS_LIMIT", 20)?,
            tick_interval: Duration::from_secs(number("NANODE_TICK_INTERVAL_SECS", 10)?.max(1)),
            max_sandboxes: u32::try_from(number("NANODE_MAX_SANDBOXES", DEFAULT_MAX_SANDBOXES.into())?)
                .unwrap_or(u32::MAX),
            rates_path: opt("NANODE_RATES_FILE").map(Into::into),
            apns,
            secrets_keys: crate::secrets::KeyRing::from_settings(
                opt("SECRETS_ENCRYPTION_KEY"),
                opt("SECRETS_ENCRYPTION_KEYS"),
            )?,
            sign_in_admin,
            trusted_proxy_hops: count("NANODE_TRUSTED_PROXY_HOPS", 0)?,
        })
    }

    /// A complete configuration for tests, pointing nowhere real: every URL
    /// is a loopback address that nothing listens on, every key is a dummy.
    /// A test overwrites the fields it cares about.
    pub fn for_tests() -> Self {
        let lookup = |name: &str| {
            Some(
                match name {
                    "PUBLIC_BASE_URL" => "http://127.0.0.1:1",
                    "DATABASE_URL" => "postgres://postgres@127.0.0.1:1/nanode",
                    "SUPABASE_URL" => "http://127.0.0.1:1",
                    "ANTHROPIC_BASE_URL" => "http://127.0.0.1:1",
                    "DAEMON_TOKEN_SIGNING_KEY" => "nanode-dummy-daemon-signing-key-0123456789",
                    "PROXY_TOKEN_SIGNING_KEY" => "nanode-dummy-proxy-signing-key-0123456789",
                    "GITHUB_API_URL" => "http://127.0.0.1:1",
                    "GITHUB_GIT_URL" => "http://127.0.0.1:1",
                    "NANODE_ENV" => "test",
                    "NANODE_ALLOWED_USERS" => "*",
                    // "nanode-dummy-secrets-key-32bytes"
                    "SECRETS_ENCRYPTION_KEY" => "bmFub2RlLWR1bW15LXNlY3JldHMta2V5LTMyYnl0ZXM=",
                    _ => return None,
                }
                .to_owned(),
            )
        };
        // The lookup above supplies every required variable.
        Self::from_lookup(lookup).unwrap_or_else(|e| unreachable!("test configuration: {e}"))
    }
}
