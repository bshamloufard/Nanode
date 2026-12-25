//! Every setting the control plane reads, in one place.
//!
//! [`Config::from_env`] is called once by the binary. Tests never touch the
//! process environment: they start from [`Config::for_tests`] and set fields.
//! Names and meanings are listed in `.env.example`; [`vars::VARS`] is the
//! same list in code, which `--check-config` and the tests use.

pub mod vars;

use std::path::PathBuf;
use std::time::Duration;

use nanode_proto::{Harness, ModelProvider, Secret};
use url::Url;

/// What went wrong reading the settings. Names the variable, never a value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// A required variable is not set.
    #[error("{0} is not set")]
    Missing(&'static str),
    /// A variable is set to something that cannot be used.
    #[error("{name} is invalid: {why}")]
    Invalid {
        /// The variable.
        name: &'static str,
        /// What is wrong with it.
        why: String,
    },
}

/// Which sandbox provider to use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxProviderConfig {
    /// Daytona, configured from the `DAYTONA_*` variables by
    /// [`daytona_config`].
    Daytona,
    /// Sandboxes as plain processes on this computer. No isolation: allowed
    /// only with `NANODE_ALLOW_INSECURE_LOCAL_PROVIDER=1`.
    Local(LocalSandboxConfig),
}

/// Settings of the local provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSandboxConfig {
    /// Where machine directories go (`NANODE_LOCAL_SANDBOX_ROOT`).
    pub root: PathBuf,
    /// The `nanoded` binary (`NANODE_LOCAL_DAEMON_BIN`).
    pub daemon_bin: PathBuf,
    /// The `pi` executable (`NANODE_LOCAL_PI_BIN`), handed to the daemon as
    /// `NANODE_PI_BIN`.
    pub pi_bin: Option<PathBuf>,
    /// The `claude` executable (`NANODE_LOCAL_CLAUDE_BIN`), handed to the
    /// daemon as `NANODE_CLAUDE_BIN`.
    pub claude_bin: Option<PathBuf>,
    /// Nanode's Pi extension directory (`NANODE_LOCAL_EXTENSION_DIR`),
    /// handed to the daemon as `NANODE_EXTENSION_DIR`.
    pub extension_dir: Option<PathBuf>,
    /// The user the daemon runs the agent as (`NANODE_LOCAL_AGENT_USER`),
    /// for a control plane running as root. Without one the agent runs as
    /// the daemon's own user.
    pub agent_user: Option<String>,
    /// The browser the screen tools start (`NANODE_LOCAL_CHROMIUM_BIN`),
    /// handed to the daemon as `NANODE_CHROMIUM_BIN`. Without it the daemon
    /// looks for one on `PATH`.
    pub chromium_bin: Option<PathBuf>,
}

/// GitHub App settings. Present only when an App is configured.
#[derive(Debug, Clone)]
pub struct GitHubAppConfig {
    /// Numeric App id (`GITHUB_APP_ID`).
    pub app_id: String,
    /// Client id, used as the JWT issuer when set (`GITHUB_APP_CLIENT_ID`).
    pub client_id: Option<String>,
    /// The App's URL name, for the install link (`GITHUB_APP_SLUG`).
    pub slug: Option<String>,
    /// RS256 private key, PEM (`GITHUB_APP_PRIVATE_KEY`).
    pub private_key: Secret,
    /// HMAC key of webhook deliveries (`GITHUB_WEBHOOK_SECRET`).
    pub webhook_secret: Option<Secret>,
}

/// Supabase Auth settings.
#[derive(Debug, Clone)]
pub struct AuthConfig {
    /// Expected `iss` (`SUPABASE_JWT_ISSUER`, default `{SUPABASE_URL}/auth/v1`).
    pub issuer: String,
    /// Where the signing keys are published (`SUPABASE_JWKS_URL`).
    pub jwks_url: Url,
    /// Expected `aud` (`SUPABASE_JWT_AUDIENCE`, default `authenticated`).
    pub audience: String,
    /// Legacy shared secret for HS256 projects (`SUPABASE_JWT_SECRET`).
    pub legacy_hs256_secret: Option<Secret>,
    /// Who may use the service (`NANODE_ALLOWED_USERS`, required). A token
    /// that verifies but names no one here is refused.
    pub allowed_users: crate::auth::AllowedUsers,
}

/// Supabase Auth's admin API, used only to delete the sign-in user of an
/// account being deleted (client-protocol.md, Deleting the account).
#[derive(Debug, Clone)]
pub struct SignInAdminConfig {
    /// Supabase Auth's base, `{SUPABASE_URL}/auth/v1`.
    pub auth_url: Url,
    /// The project's secret key (`SUPABASE_SECRET_KEY`). Sent to `auth_url`
    /// and nowhere else; never logged.
    pub secret_key: Secret,
}

/// Model provider settings.
#[derive(Debug, Clone)]
pub struct AnthropicConfig {
    /// Base URL without `/v1` (`ANTHROPIC_BASE_URL`).
    pub base_url: Url,
    /// `anthropic-version` when the caller sends none
    /// (`ANTHROPIC_VERSION_DEFAULT`).
    pub version_default: String,
    /// Anthropic models a thread may use (`ANTHROPIC_ALLOWED_MODELS`,
    /// comma-separated; when unset, the catalog's featured ones,
    /// `crate::models`).
    pub allowed_models: Vec<String>,
    /// `anthropic-beta` values the model proxy passes on
    /// (`ANTHROPIC_ALLOWED_BETAS`, comma-separated); others are dropped.
    /// Default: [`DEFAULT_BETAS`].
    pub allowed_betas: Vec<String>,
    /// The harness Anthropic's models run in: Claude Code (decision 0032).
    /// Not a setting; only the system tests set Pi.
    pub harness: Harness,
    /// Optional price-table override (`PRICING_TABLE_PATH`).
    pub pricing_table_path: Option<PathBuf>,
}

/// OpenAI, which runs only on users' own accounts (decision 0031).
#[derive(Debug, Clone)]
pub struct OpenAiConfig {
    /// The API's base URL, with `/v1` (`OPENAI_BASE_URL`): keys are checked
    /// at `{base}/models`, calls go to `{base}/responses`.
    pub base_url: Url,
    /// OpenAI's sign-in server (`OPENAI_AUTH_URL`).
    pub auth_url: Url,
    /// OpenAI models a thread may use (`OPENAI_ALLOWED_MODELS`,
    /// comma-separated; when unset, the catalog's featured ones; `none`
    /// offers no OpenAI model, and then the server does not run OpenAI).
    pub allowed_models: Vec<String>,
    /// Whether users may connect OpenAI by signing in with ChatGPT
    /// (`NANODE_CHATGPT_SIGN_IN`, `on` or `off`, default `off`). Only for a
    /// server run for its owner, unless OpenAI has approved the integration
    /// (docs/deploy.md).
    pub chatgpt_sign_in: bool,
}

/// The S3-compatible bucket capsules are kept in. With Supabase Storage the
/// endpoint is `https://<ref>.storage.supabase.co/storage/v1/s3`.
#[derive(Debug, Clone)]
pub struct S3Config {
    /// The endpoint, possibly with a path prefix, without a trailing slash
    /// (`S3_ENDPOINT`). Addressing is path-style: `{endpoint}/{bucket}/{key}`.
    pub endpoint: Url,
    /// The signing region (`S3_REGION`).
    pub region: String,
    /// The bucket (`S3_BUCKET`).
    pub bucket: String,
    /// The access key id (`S3_ACCESS_KEY_ID`).
    pub access_key_id: String,
    /// The secret key (`S3_SECRET_ACCESS_KEY`). Never leaves this process.
    pub secret_access_key: Secret,
}

/// Apple's push service, with token-based authentication.
#[derive(Debug, Clone)]
pub struct ApnsConfig {
    /// The Apple developer team (`APNS_TEAM_ID`).
    pub team_id: String,
    /// The id of the signing key (`APNS_KEY_ID`).
    pub key_id: String,
    /// The `.p8` key, PEM (`APNS_PRIVATE_KEY`). Never leaves this process.
    pub private_key: Secret,
    /// Where production devices are pushed to (`APNS_BASE_URL`).
    pub base_url: Url,
    /// Where development devices are pushed to (`APNS_SANDBOX_BASE_URL`).
    pub sandbox_base_url: Url,
    /// The bundle ids pushes may go to (`APNS_TOPICS`, comma-separated).
    /// Never empty. A device can register only with one of them.
    pub topics: Vec<String>,
}

/// Every setting of the control plane.
#[derive(Debug, Clone)]
pub struct Config {
    /// Listen port (`PORT`).
    pub port: u16,
    /// The address to listen on (`NANODE_BIND_ADDR`, default `0.0.0.0`,
    /// every IPv4 address, as a container needs). `127.0.0.1` keeps a
    /// development stack off the network; `::` also takes IPv6.
    pub bind_addr: std::net::IpAddr,
    /// The URL sandboxes and clients reach this service at, without a
    /// trailing slash (`PUBLIC_BASE_URL`). The daemon dials it; the git
    /// proxy URL given to sandboxes is built from it.
    pub public_base_url: Url,
    /// Value of the `nanode-env` sandbox label (`NANODE_ENV`).
    pub env: String,
    /// Postgres (`DATABASE_URL`).
    pub database_url: Secret,
    /// Pool size (`DATABASE_MAX_CONNECTIONS`).
    pub database_max_connections: u32,
    /// How long an idle connection is kept (`DATABASE_IDLE_TIMEOUT_SECS`).
    /// Must stay well under ten minutes or the host never sleeps.
    pub database_idle_timeout: Duration,
    /// Supabase Auth.
    pub auth: AuthConfig,
    /// Anthropic.
    pub anthropic: AnthropicConfig,
    /// OpenAI.
    pub openai: OpenAiConfig,
    /// The model of a thread that names none (`NANODE_DEFAULT_MODEL`), one
    /// of the allowed models of either provider.
    pub default_model: String,
    /// Signs boot and session tokens (`DAEMON_TOKEN_SIGNING_KEY`).
    pub daemon_token_key: Secret,
    /// Signs proxy and git tokens (`PROXY_TOKEN_SIGNING_KEY`).
    pub proxy_token_key: Secret,
    /// Bearer the cron endpoints require (`CRON_SHARED_SECRET`), at least
    /// [`crate::tokens::MIN_KEY_BYTES`] long. `None`: they refuse every call.
    pub cron_shared_secret: Option<Secret>,
    /// GitHub REST base (`GITHUB_API_URL`).
    pub github_api_url: Url,
    /// GitHub git-over-HTTP base (`GITHUB_GIT_URL`).
    pub github_git_url: Url,
    /// `X-GitHub-Api-Version` (`GITHUB_API_VERSION`).
    pub github_api_version: String,
    /// The GitHub App, when configured.
    pub github_app: Option<GitHubAppConfig>,
    /// The GitHub App's client secret, for linking a user's account
    /// (`GITHUB_APP_CLIENT_SECRET`). Linking also needs the App's client id
    /// and slug; without all three `GET /v1/github/install-url` answers
    /// 503.
    pub github_client_secret: Option<Secret>,
    /// The address that opens the Nanode app (`NANODE_APP_LINK_URL`), such
    /// as an iOS universal link or the app's own scheme. When set, the
    /// linking page links to it with `code=<link code>` added to its query;
    /// the page shows the code either way. A `javascript`, `data`,
    /// `vbscript`, `file` or `blob` address is refused at start.
    pub app_link_url: Option<Url>,
    /// Object storage for capsules. `None` when `S3_ENDPOINT` is unset:
    /// the service runs, but no capsule can be written.
    pub s3: Option<S3Config>,
    /// The sandbox provider.
    pub sandbox: SandboxProviderConfig,
    /// `SandboxSpec.image` (`NANODE_SANDBOX_IMAGE`).
    pub sandbox_image: String,
    /// `SandboxSpec.size` (`NANODE_SANDBOX_SIZE`).
    pub sandbox_size: String,
    /// The largest `max_active_threads` a user may set
    /// (`NANODE_MAX_ACTIVE_THREADS_LIMIT`).
    pub max_active_threads_limit: u32,
    /// How often the in-process lifecycle tick runs
    /// (`NANODE_TICK_INTERVAL_SECS`).
    pub tick_interval: Duration,
    /// The most sandboxes that may run at once across all users
    /// (`NANODE_MAX_SANDBOXES`, default [`DEFAULT_MAX_SANDBOXES`]); 0 is no
    /// limit. At the limit a thread waits for a slot (data-model.md, Thread
    /// lifecycle).
    pub max_sandboxes: u32,
    /// A JSON file that overrides the built-in sandbox and storage rates
    /// (`NANODE_RATES_FILE`).
    pub rates_path: Option<std::path::PathBuf>,
    /// Apple's push service. `None` when `APNS_TEAM_ID` is unset: no push
    /// is sent.
    pub apns: Option<ApnsConfig>,
    /// The keys users' secrets, model plans and API keys are sealed with
    /// (`SECRETS_ENCRYPTION_KEY`, or `SECRETS_ENCRYPTION_KEYS` =
    /// `version:key,…`; required).
    pub secrets_keys: crate::secrets::KeyRing,
    /// Supabase Auth's admin API (`SUPABASE_SECRET_KEY`). `None` when unset:
    /// deleting an account leaves the sign-in user, and `limits` says so.
    pub sign_in_admin: Option<SignInAdminConfig>,
    /// How many proxies in front of the service append to
    /// `X-Forwarded-For` and are trusted (`NANODE_TRUSTED_PROXY_HOPS`). 0:
    /// the header is ignored and a request's address is its peer's; n: the
    /// nth address from the right (crate::rate).
    pub trusted_proxy_hops: u32,
}

const DEFAULT_MODEL: &str = "claude-opus-5-5";

/// `NANODE_MAX_SANDBOXES` when unset: a cap, so that a service nobody
/// sized still cannot run an unbounded number of machines. The same as
/// the largest `max_active_threads` a user may set by default, so one user
/// at their own limit fits.
pub const DEFAULT_MAX_SANDBOXES: u32 = 20;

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
const DEFAULT_BETAS: &str = "interleaved-thinking-2025-05-14,context-1m-2025-08-07,effort-2025-11-24,\
                             extended-cache-ttl-2025-04-11,context-management-2025-06-27,\
                             redact-thinking-2026-02-12,output-300k-2026-03-24,\
                             structured-outputs-2025-12-15,token-counting-2024-11-01";

impl ConfigError {
    /// The variable the error is about.
    pub fn name(&self) -> &'static str {
        match self {
            ConfigError::Missing(name) | ConfigError::Invalid { name, .. } => name,
        }
    }
}

impl Config {
    /// Where the service listens: `NANODE_BIND_ADDR` and `PORT`.
    pub fn listen_addr(&self) -> std::net::SocketAddr {
        std::net::SocketAddr::new(self.bind_addr, self.port)
    }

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

    /// The models a thread may use and each one's provider: Anthropic's,
    /// then OpenAI's, each in its configured order.
    pub fn models(&self) -> impl Iterator<Item = (&str, ModelProvider)> {
        fn of(list: &[String], p: ModelProvider) -> impl Iterator<Item = (&str, ModelProvider)> {
            list.iter().map(move |m| (m.as_str(), p.clone()))
        }
        of(&self.anthropic.allowed_models, ModelProvider::Anthropic)
            .chain(of(&self.openai.allowed_models, ModelProvider::Openai))
    }

    /// The provider of `model`, when a thread may use it.
    pub fn model_provider(&self, model: &str) -> Option<ModelProvider> {
        self.models().find(|(m, _)| *m == model).map(|(_, p)| p)
    }

    /// The harness a thread on `model` runs in, fixed at its creation
    /// (decision 0032): Anthropic's models run in Claude Code, every other
    /// provider's in Pi.
    pub fn harness(&self, model: &str) -> Harness {
        match self.model_provider(model) {
            Some(ModelProvider::Anthropic) => self.anthropic.harness.clone(),
            _ => Harness::Pi,
        }
    }

    /// The providers the server runs: those with a model a thread may use,
    /// Anthropic first.
    pub fn providers(&self) -> Vec<ModelProvider> {
        let mut out = Vec::new();
        if !self.anthropic.allowed_models.is_empty() {
            out.push(ModelProvider::Anthropic);
        }
        if !self.openai.allowed_models.is_empty() {
            out.push(ModelProvider::Openai);
        }
        out
    }

    /// The URL prefix sandboxes use in place of `https://github.com/`
    /// (`welcome.config.git_proxy_url`), with a trailing slash.
    pub fn git_proxy_url(&self) -> String {
        format!("{}/v1/git/github/", trimmed(&self.public_base_url))
    }

    /// The signer for Nanode's own tokens.
    pub fn token_signer(&self) -> Result<crate::tokens::TokenSigner, crate::tokens::KeyTooShort> {
        crate::tokens::TokenSigner::new(
            self.daemon_token_key.expose().as_bytes(),
            self.proxy_token_key.expose().as_bytes(),
        )
    }
}

/// The Daytona adapter's settings as the control plane takes them: read by
/// `DaytonaConfig::from_lookup`, with `DAYTONA_SNAPSHOTS` required. The
/// adapter's own default is Daytona's stock snapshots, which have no Nanode
/// daemon in them, so every thread would fail on one; the provider check
/// (`nanode-provider-check`) keeps that default for its own runs.
pub fn daytona_config(
    get: impl Fn(&str) -> Option<String>,
) -> Result<nanode_sandbox::daytona::DaytonaConfig, nanode_sandbox::ProviderError> {
    let config = nanode_sandbox::daytona::DaytonaConfig::from_lookup(&get)?;
    if get("DAYTONA_SNAPSHOTS").is_none_or(|v| v.trim().is_empty()) {
        return Err(nanode_sandbox::ProviderError::fatal(
            "DAYTONA_SNAPSHOTS is not set: it names the snapshot of Nanode's sandbox image \
             (docs/deploy.md, \"The sandbox image\"); Daytona's own snapshots have no Nanode daemon",
        ));
    }
    Ok(config)
}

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

/// A URL as text without its trailing slash.
pub(crate) fn trimmed(url: &Url) -> &str {
    url.as_str().trim_end_matches('/')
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

#[cfg(test)]
mod tests {
    use super::*;

    /// "nanode-dummy-secrets-key-32bytes" in base64.
    const SEALING_KEY: &str = "bmFub2RlLWR1bW15LXNlY3JldHMta2V5LTMyYnl0ZXM=";

    #[test]
    fn the_app_link_url_is_checked() {
        let with = |value: &'static str| {
            move |name: &str| match name {
                "NANODE_APP_LINK_URL" => Some(value.to_owned()),
                "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
                "DATABASE_URL" => Some("x".to_owned()),
                "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
                "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
                "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
                _ => None,
            }
        };
        for good in ["https://app.example.test/link", "nanode://link?from=web"] {
            let c = Config::from_lookup(with(good)).unwrap();
            assert_eq!(c.app_link_url.unwrap().as_str(), good);
        }
        for bad in [
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "data:text/html,x",
            "vbscript:x",
            "file:///etc/passwd",
            "blob:https://example.test/x",
            "not a url",
        ] {
            assert!(
                matches!(
                    Config::from_lookup(with(bad)),
                    Err(ConfigError::Invalid {
                        name: "NANODE_APP_LINK_URL",
                        ..
                    })
                ),
                "{bad}"
            );
        }
        assert!(Config::for_tests().app_link_url.is_none());
    }

    #[test]
    fn test_configuration_is_complete_and_names_no_real_host() {
        let c = Config::for_tests();
        assert_eq!(c.default_model, DEFAULT_MODEL);
        assert_eq!(
            c.anthropic.allowed_models,
            crate::models::default_allowed(&ModelProvider::Anthropic)
        );
        assert!(c.anthropic.allowed_models.contains(&c.default_model));
        assert_eq!(
            c.openai.allowed_models,
            crate::models::default_allowed(&ModelProvider::Openai)
        );
        assert_eq!(c.openai.base_url.as_str(), "https://api.openai.com/v1");
        assert!(!c.openai.chatgpt_sign_in);
        assert_eq!(c.providers(), [ModelProvider::Anthropic, ModelProvider::Openai]);
        assert_eq!(c.anthropic.allowed_betas.len(), 9);
        assert_eq!(c.anthropic.allowed_betas.join(","), DEFAULT_BETAS);
        assert_eq!(c.harness("claude-opus-5-5"), Harness::ClaudeCode);
        assert_eq!(c.harness("gpt-6.2-sol"), Harness::Pi);
        assert_eq!(c.auth.issuer, "http://127.0.0.1:1/auth/v1");
        assert_eq!(
            c.auth.jwks_url.as_str(),
            "http://127.0.0.1:1/auth/v1/.well-known/jwks.json"
        );
        assert_eq!(c.git_proxy_url(), "http://127.0.0.1:1/v1/git/github/");
        assert_eq!(c.sandbox, SandboxProviderConfig::Daytona);
        assert!(c.github_app.is_none());
        assert!(c.token_signer().is_ok());
    }

    #[test]
    fn model_accounts_settings() {
        let with = |extra: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                if let Some((_, v)) = extra.iter().find(|(n, _)| *n == name) {
                    return Some((*v).to_owned());
                }
                match name {
                    "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
                    "DATABASE_URL" => Some("x".to_owned()),
                    "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
                    "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
                    "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
                    _ => None,
                }
            }
        };
        // The server runs Anthropic's models, on users' own accounts.
        let c = Config::from_lookup(with(&[])).unwrap();
        assert_eq!(
            c.model_provider("claude-opus-5-5"),
            Some(ModelProvider::Anthropic)
        );
        assert_eq!(c.model_provider("gpt-6.2-sol"), Some(ModelProvider::Openai));
        assert_eq!(c.model_provider("gpt-1"), None);

        let c = Config::from_lookup(with(&[
            ("OPENAI_ALLOWED_MODELS", "gpt-6.2-sol, gpt-x"),
            ("OPENAI_BASE_URL", "http://127.0.0.1:9/v1/"),
            ("NANODE_CHATGPT_SIGN_IN", "on"),
            ("NANODE_DEFAULT_MODEL", "gpt-6-luna"),
        ]))
        .unwrap();
        assert_eq!(c.openai.allowed_models, ["gpt-6.2-sol", "gpt-x", "gpt-6-luna"]);
        assert_eq!(c.openai.base_url.as_str(), "http://127.0.0.1:9/v1");
        assert!(c.openai.chatgpt_sign_in);
        assert!(!c.anthropic.allowed_models.contains(&"gpt-6-luna".to_owned()));

        let c = Config::from_lookup(with(&[("OPENAI_ALLOWED_MODELS", "none")])).unwrap();
        assert_eq!(c.providers(), [ModelProvider::Anthropic]);

        for bad in [
            &[("NANODE_CHATGPT_SIGN_IN", "yes")][..],
            &[("OPENAI_ALLOWED_MODELS", "m"), ("ANTHROPIC_ALLOWED_MODELS", "m")][..],
        ] {
            assert!(matches!(
                Config::from_lookup(with(bad)),
                Err(ConfigError::Invalid { .. })
            ));
        }
    }

    /// H1: unset, the service caps its machines; 0 still says "no cap".
    #[test]
    fn the_machines_are_capped_unless_told_otherwise() {
        let with = |cap: Option<&'static str>| {
            move |name: &str| match name {
                "NANODE_MAX_SANDBOXES" => cap.map(str::to_owned),
                "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
                "DATABASE_URL" => Some("x".to_owned()),
                "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
                "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
                "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
                _ => None,
            }
        };
        assert_eq!(Config::from_lookup(with(None)).unwrap().max_sandboxes, 20);
        assert_eq!(Config::from_lookup(with(Some("0"))).unwrap().max_sandboxes, 0);
        assert_eq!(Config::from_lookup(with(Some("3"))).unwrap().max_sandboxes, 3);
    }

    #[test]
    fn a_count_too_large_to_hold_is_refused_not_replaced() {
        for name in [
            "NANODE_MAX_ACTIVE_THREADS_LIMIT",
            "DATABASE_MAX_CONNECTIONS",
            "NANODE_TRUSTED_PROXY_HOPS",
        ] {
            let error = Config::from_lookup(|asked| match asked {
                _ if asked == name => Some("5000000000".to_owned()),
                "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
                "DATABASE_URL" => Some("x".to_owned()),
                "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
                "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
                "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
                _ => None,
            })
            .expect_err(name);
            assert_eq!(
                error,
                ConfigError::Invalid {
                    name,
                    why: "too large".to_owned()
                }
            );
        }
    }

    /// H1: the service does not start without the list.
    #[test]
    fn the_allowed_users_are_required() {
        let with = |list: Option<&'static str>| {
            move |name: &str| match name {
                "NANODE_ALLOWED_USERS" => list.map(str::to_owned),
                "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
                "DATABASE_URL" => Some("x".to_owned()),
                "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
                "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
                _ => None,
            }
        };
        for missing in [None, Some(""), Some(" , ")] {
            assert_eq!(
                Config::from_lookup(with(missing)).unwrap_err(),
                ConfigError::Missing("NANODE_ALLOWED_USERS")
            );
        }
        assert!(matches!(
            Config::from_lookup(with(Some("*, a@example.test"))),
            Err(ConfigError::Invalid {
                name: "NANODE_ALLOWED_USERS",
                ..
            })
        ));
        assert_eq!(
            Config::from_lookup(with(Some("*"))).unwrap().auth.allowed_users,
            crate::auth::AllowedUsers::Anyone
        );
    }

    /// Newcomer (1): the control plane takes no stock Daytona snapshot.
    #[test]
    fn daytona_needs_a_snapshot_named() {
        let with = |snapshots: Option<&'static str>| {
            move |name: &str| match name {
                "DAYTONA_API_KEY" => Some("nanode-dummy-daytona".to_owned()),
                "DAYTONA_SNAPSHOTS" => snapshots.map(str::to_owned),
                _ => None,
            }
        };
        for unset in [None, Some(""), Some("  ")] {
            let err = daytona_config(with(unset)).unwrap_err().to_string();
            assert!(err.contains("DAYTONA_SNAPSHOTS is not set"), "{err}");
        }
        let config = daytona_config(with(Some(r#"{"default": {"medium": "nanode-vm-1"}}"#))).expect("config");
        assert_eq!(config.snapshot_for("default", "medium"), Some("nanode-vm-1"));
        assert_eq!(config.snapshot_for("default", "small"), None);
    }

    /// Newcomer (8): a trailing slash on PUBLIC_BASE_URL is dropped where
    /// it is read, so every address built from it is the same either way.
    #[test]
    fn a_trailing_slash_on_the_public_address_is_dropped() {
        let with = |public: &'static str| {
            move |name: &str| match name {
                "PUBLIC_BASE_URL" => Some(public.to_owned()),
                "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
                "DATABASE_URL" => Some("x".to_owned()),
                "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
                "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
                "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
                _ => None,
            }
        };
        for (a, b) in [
            ("https://nanode.example.test", "https://nanode.example.test/"),
            ("https://example.test/nanode", "https://example.test/nanode/"),
        ] {
            let a = Config::from_lookup(with(a)).expect("config");
            let b = Config::from_lookup(with(b)).expect("config");
            assert_eq!(a.public_base_url, b.public_base_url);
            assert_eq!(a.git_proxy_url(), b.git_proxy_url());
            assert!(!a.git_proxy_url().contains("//v1"), "{}", a.git_proxy_url());
        }
    }

    /// Newcomer (11): the URL parser's words are not passed through.
    #[test]
    fn a_value_that_is_not_a_url_is_said_plainly() {
        let with = |link: &'static str| {
            move |name: &str| match name {
                "NANODE_APP_LINK_URL" => Some(link.to_owned()),
                "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
                "DATABASE_URL" => Some("x".to_owned()),
                "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
                "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
                "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
                _ => None,
            }
        };
        let err = Config::from_lookup(with("app.example.test/link")).unwrap_err();
        assert_eq!(
            err,
            ConfigError::Invalid {
                name: "NANODE_APP_LINK_URL",
                why: "not a URL: it needs to start with a scheme, such as https:// or nanode://".to_owned(),
            }
        );
    }

    #[test]
    fn debug_shows_no_secret() {
        let shown = format!("{:?}", Config::for_tests());
        assert!(!shown.contains("sk-ant-fake"), "{shown}");
        assert!(!shown.contains("signing-key"), "{shown}");
        assert!(!shown.contains("postgres://"), "{shown}");
    }

    #[test]
    fn missing_and_invalid_are_named() {
        assert_eq!(
            Config::from_lookup(|_| None).unwrap_err(),
            ConfigError::Missing("SUPABASE_URL")
        );
        let short_key = |name: &str| match name {
            "DAEMON_TOKEN_SIGNING_KEY" => Some("short".to_owned()),
            "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
            "DATABASE_URL" => Some("x".to_owned()),
            "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
            _ => None,
        };
        assert!(matches!(
            Config::from_lookup(short_key),
            Err(ConfigError::Invalid {
                name: "DAEMON_TOKEN_SIGNING_KEY",
                ..
            })
        ));
    }

    #[test]
    fn the_bind_address_is_what_was_asked_for() {
        let with = |addr: Option<&'static str>| {
            move |name: &str| match name {
                "NANODE_BIND_ADDR" => addr.map(str::to_owned),
                "PORT" => Some("0".to_owned()),
                "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
                "DATABASE_URL" => Some("x".to_owned()),
                "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
                "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
                "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
                _ => None,
            }
        };
        let reach = |port: u16, host: [u8; 4]| {
            std::net::TcpStream::connect_timeout(
                &std::net::SocketAddr::from((host, port)),
                Duration::from_secs(2),
            )
            .is_ok()
        };

        // The default is every IPv4 address, as a container needs.
        let every = Config::from_lookup(with(None)).unwrap();
        assert_eq!(every.listen_addr().to_string(), "0.0.0.0:0");
        let listener = std::net::TcpListener::bind(every.listen_addr()).unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(reach(port, [127, 0, 0, 1]));
        // Linux routes all of 127.0.0.0/8 to the loopback interface, so a
        // second local address is at hand without any set-up.
        let second_reachable = reach(port, [127, 0, 0, 2]);
        drop(listener);

        // 127.0.0.1: the listener is there and nowhere else.
        let local = Config::from_lookup(with(Some("127.0.0.1"))).unwrap();
        let listener = std::net::TcpListener::bind(local.listen_addr()).unwrap();
        let addr = listener.local_addr().unwrap();
        assert_eq!(addr.ip().to_string(), "127.0.0.1");
        assert!(reach(addr.port(), [127, 0, 0, 1]));
        if second_reachable {
            assert!(!reach(addr.port(), [127, 0, 0, 2]));
        }

        let v6 = Config::from_lookup(with(Some("::"))).unwrap();
        assert_eq!(v6.bind_addr.to_string(), "::");

        for bad in ["localhost", "0.0.0.0:8080", "256.0.0.1", "every"] {
            assert!(
                matches!(
                    Config::from_lookup(with(Some(bad))),
                    Err(ConfigError::Invalid {
                        name: "NANODE_BIND_ADDR",
                        ..
                    })
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_cron_secret_is_as_long_as_a_signing_key() {
        let with = |secret: Option<String>| {
            move |name: &str| match name {
                "CRON_SHARED_SECRET" => secret.clone(),
                "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
                "DATABASE_URL" => Some("x".to_owned()),
                "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
                "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
                "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
                _ => None,
            }
        };
        assert!(
            Config::from_lookup(with(None))
                .unwrap()
                .cron_shared_secret
                .is_none()
        );
        assert!(
            Config::from_lookup(with(Some(" ".to_owned())))
                .unwrap()
                .cron_shared_secret
                .is_none()
        );
        assert!(matches!(
            Config::from_lookup(with(Some("c".repeat(31)))),
            Err(ConfigError::Invalid {
                name: "CRON_SHARED_SECRET",
                ..
            })
        ));
        let config = Config::from_lookup(with(Some("c".repeat(32)))).unwrap();
        assert_eq!(config.cron_shared_secret.unwrap().expose(), "c".repeat(32));
    }

    #[test]
    fn the_local_provider_needs_the_explicit_switch() {
        let base = |name: &str| match name {
            "NANODE_SANDBOX_PROVIDER" => Some("local".to_owned()),
            "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
            "DATABASE_URL" => Some("x".to_owned()),
            "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
            "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
            "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
            _ => None,
        };
        assert!(matches!(
            Config::from_lookup(base),
            Err(ConfigError::Invalid {
                name: "NANODE_SANDBOX_PROVIDER",
                ..
            })
        ));
    }

    #[test]
    fn push_needs_its_topics() {
        let with = |topics: Option<&'static str>| {
            move |name: &str| match name {
                "APNS_TEAM_ID" => Some("TEAM000001".to_owned()),
                "APNS_KEY_ID" => Some("KEY0000001".to_owned()),
                "APNS_PRIVATE_KEY" => Some("pem".to_owned()),
                "APNS_TOPICS" => topics.map(str::to_owned),
                "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
                "DATABASE_URL" => Some("x".to_owned()),
                "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
                "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
                "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
                _ => None,
            }
        };
        assert_eq!(
            Config::from_lookup(with(None)).unwrap_err(),
            ConfigError::Missing("APNS_TOPICS")
        );
        assert_eq!(
            Config::from_lookup(with(Some(" , "))).unwrap_err(),
            ConfigError::Missing("APNS_TOPICS")
        );
        assert!(matches!(
            Config::from_lookup(with(Some("dev.nanode.app, not a bundle"))),
            Err(ConfigError::Invalid {
                name: "APNS_TOPICS",
                ..
            })
        ));
        let config = Config::from_lookup(with(Some(" dev.nanode.app,dev.nanode.app-beta ,dev.nanode.app")))
            .expect("config");
        assert_eq!(
            config.apns.expect("push on").topics,
            ["dev.nanode.app", "dev.nanode.app-beta"]
        );
        // Without a team, push is off and no topic is needed.
        assert!(Config::for_tests().apns.is_none());
    }

    #[test]
    fn the_sign_in_admin_key_and_proxy_hops_are_read() {
        let with = |key: Option<&'static str>, hops: Option<&'static str>| {
            move |name: &str| match name {
                "SUPABASE_SECRET_KEY" => key.map(str::to_owned),
                "NANODE_TRUSTED_PROXY_HOPS" => hops.map(str::to_owned),
                "PUBLIC_BASE_URL" => Some("http://127.0.0.1:1".to_owned()),
                "SUPABASE_URL" => Some("http://127.0.0.1:2/".to_owned()),
                "DATABASE_URL" => Some("x".to_owned()),
                "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
                "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
                "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
                _ => None,
            }
        };
        let none = Config::from_lookup(with(None, None)).expect("config");
        assert!(none.sign_in_admin.is_none());
        assert_eq!(none.trusted_proxy_hops, 0);
        let set = Config::from_lookup(with(Some("sb_secret_dummy"), Some("2"))).expect("config");
        let admin = set.sign_in_admin.expect("the admin API");
        assert_eq!(admin.auth_url.as_str(), "http://127.0.0.1:2/auth/v1");
        assert_eq!(admin.secret_key.expose(), "sb_secret_dummy");
        assert_eq!(set.trusted_proxy_hops, 2);
        assert!(!format!("{:?}", Config::from_lookup(with(Some("sb_secret_dummy"), None))).contains("dummy"));
        assert!(matches!(
            Config::from_lookup(with(None, Some("one"))),
            Err(ConfigError::Invalid {
                name: "NANODE_TRUSTED_PROXY_HOPS",
                ..
            })
        ));
    }

    #[test]
    fn the_local_agent_user_is_optional() {
        let with = |agent_user: Option<&'static str>| {
            move |name: &str| match name {
                "NANODE_SANDBOX_PROVIDER" => Some("local".to_owned()),
                "NANODE_ALLOW_INSECURE_LOCAL_PROVIDER" => Some("1".to_owned()),
                "NANODE_LOCAL_SANDBOX_ROOT" => Some("/tmp/sandboxes".to_owned()),
                "NANODE_LOCAL_DAEMON_BIN" => Some("/usr/local/bin/nanoded".to_owned()),
                "NANODE_LOCAL_AGENT_USER" => agent_user.map(str::to_owned),
                "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
                "DATABASE_URL" => Some("x".to_owned()),
                "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
                "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
                "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
                _ => None,
            }
        };
        let agent_user = |config: Config| match config.sandbox {
            SandboxProviderConfig::Local(local) => local.agent_user,
            other => panic!("not the local provider: {other:?}"),
        };
        assert_eq!(agent_user(Config::from_lookup(with(None)).expect("config")), None);
        assert_eq!(
            agent_user(Config::from_lookup(with(Some(" "))).expect("config")),
            None
        );
        assert_eq!(
            agent_user(Config::from_lookup(with(Some("agent"))).expect("config")).as_deref(),
            Some("agent")
        );
    }
}
