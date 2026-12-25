//! Every setting the control plane reads, in one place.
//!
//! [`Config::from_env`] is called once by the binary. Tests never touch the
//! process environment: they start from [`Config::for_tests`] and set fields.
//! Names and meanings are listed in `.env.example`; [`vars::VARS`] is the
//! same list in code, which `--check-config` and the tests use.

mod read;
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
    /// Default: [`read::DEFAULT_BETAS`].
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

/// `NANODE_MAX_SANDBOXES` when unset: a cap, so that a service nobody
/// sized still cannot run an unbounded number of machines. The same as
/// the largest `max_active_threads` a user may set by default, so one user
/// at their own limit fits.
pub const DEFAULT_MAX_SANDBOXES: u32 = 20;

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

/// A URL as text without its trailing slash.
pub(crate) fn trimmed(url: &Url) -> &str {
    url.as_str().trim_end_matches('/')
}

#[cfg(test)]
mod tests;
