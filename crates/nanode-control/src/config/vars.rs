//! The one list of every environment variable the control plane reads.
//!
//! `nanode-control --check-config` ([`crate::check`]) groups what it finds
//! by the [`Feature`] each variable belongs to, and the tests below fail
//! when this list and the code, or this list and `.env.example`, disagree
//! in either direction. To add a variable: read it in [`Config::from_lookup`]
//! (or in the Daytona adapter), add a [`Var`] here, and add a line with a
//! comment to `.env.example`.
//!
//! [`Config::from_lookup`]: super::Config::from_lookup

/// A part of the service, as `--check-config` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Feature {
    /// The service's address, port and token keys.
    Service,
    /// Postgres.
    Database,
    /// Supabase Auth.
    SignIn,
    /// The model provider.
    Model,
    /// The sandbox provider and its metering.
    Sandbox,
    /// Object storage.
    Storage,
    /// The GitHub App.
    GitHub,
    /// Apple's push service.
    Push,
    /// Sealing users' secrets.
    Secrets,
    /// The cron endpoints.
    Cron,
    /// Deleting an account's sign-in user with the account.
    AccountDeletion,
}

impl Feature {
    /// Every feature, in the order they are reported.
    pub const ALL: [Feature; 11] = [
        Feature::Service,
        Feature::Database,
        Feature::SignIn,
        Feature::Model,
        Feature::Sandbox,
        Feature::Storage,
        Feature::GitHub,
        Feature::Push,
        Feature::Secrets,
        Feature::Cron,
        Feature::AccountDeletion,
    ];

    /// The name printed at the start of its line.
    pub fn name(self) -> &'static str {
        match self {
            Feature::Service => "service",
            Feature::Database => "database",
            Feature::SignIn => "sign-in",
            Feature::Model => "model",
            Feature::Sandbox => "sandbox",
            Feature::Storage => "storage",
            Feature::GitHub => "github",
            Feature::Push => "push",
            Feature::Secrets => "secrets",
            Feature::Cron => "cron",
            Feature::AccountDeletion => "account deletion",
        }
    }

    /// Whether the service refuses to start without it. An optional
    /// feature that is not set is off (its part of the product answers
    /// `unavailable`); one that is partly set stops the start like a
    /// required one.
    pub fn required(self) -> bool {
        matches!(
            self,
            Feature::Service | Feature::Database | Feature::SignIn | Feature::Model | Feature::Sandbox
        )
    }

    /// What the feature is and what is off without it.
    pub fn about(self) -> &'static str {
        match self {
            Feature::Service => {
                "The address sandboxes and clients reach the service at, the keys it signs its own tokens with, and who may use it."
            }
            Feature::Database => {
                "Postgres, which holds every thread, event and setting; nothing works without it."
            }
            Feature::SignIn => {
                "Supabase Auth, which signs users in; no request can be authenticated without it."
            }
            Feature::Model => {
                "The model providers: Anthropic's and OpenAI's addresses and the models offered, and the server's own Anthropic key, used by the model proxy and never given to a sandbox. Without that key a user runs models only on a model account of their own (Settings), sealed with the secrets key."
            }
            Feature::Sandbox => {
                "The provider threads' machines run on (Daytona; NANODE_SANDBOX_PROVIDER=local is for development only); no thread can start without it."
            }
            Feature::Storage => {
                "Object storage for capsules, videos and files. Off without it: nothing is stored, so a thread's work lives only as long as its machine."
            }
            Feature::GitHub => {
                "The GitHub App: cloning and pushing through the git proxy, pull requests, account linking and CI webhooks. Off without it."
            }
            Feature::Push => "Apple push notifications to the phone. Off without it: no push is sent.",
            Feature::Secrets => {
                "The key users' secrets are sealed with. Off without it: the secrets routes answer unavailable and daemons get no secrets."
            }
            Feature::Cron => {
                "The bearer (32 bytes or more) Supabase Cron calls /internal/cron/tick and /internal/cron/sweep with. Off without it: the cron routes are refused, so the reaper and the hourly sweep run only on the service's own timers, and not while the service sleeps."
            }
            Feature::AccountDeletion => {
                "Supabase's admin API, used only to delete an account's sign-in user when the account is deleted. Off without it: deleting an account deletes its data, but the sign-in user stays and can sign in again to an empty account."
            }
        }
    }

    /// Where its values come from.
    pub fn source(self) -> &'static str {
        match self {
            Feature::Service => {
                "PUBLIC_BASE_URL is the service's public address (NEEDS_FROM_OWNER.md item 8); make each signing key with openssl rand -base64 48; NANODE_ALLOWED_USERS lists the emails or user ids that may use the service (* for anyone who can sign in; NEEDS_FROM_OWNER.md item 16)."
            }
            Feature::Database | Feature::SignIn | Feature::Storage => "See NEEDS_FROM_OWNER.md item 7.",
            Feature::Model => "See NEEDS_FROM_OWNER.md item 4.",
            Feature::Sandbox => {
                "See NEEDS_FROM_OWNER.md items 1 and 3; DAYTONA_SNAPSHOTS names your snapshot of Nanode's sandbox image (docs/deploy.md, \"The sandbox image\")."
            }
            Feature::GitHub => "See NEEDS_FROM_OWNER.md item 12.",
            Feature::Push => "See NEEDS_FROM_OWNER.md item 9.",
            Feature::Secrets => "See NEEDS_FROM_OWNER.md item 13.",
            Feature::Cron => "Make one with openssl rand -base64 48, then run scripts/install-cron.sh once.",
            Feature::AccountDeletion => "See NEEDS_FROM_OWNER.md item 17.",
        }
    }
}

/// How much a feature depends on a variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// The feature cannot be on without it. For an optional feature that is
    /// off, these are the variables `--check-config` names as missing.
    Required,
    /// One part of the feature needs it (the text names the part); the
    /// rest works without it. Named as missing with the required ones.
    Part(&'static str),
    /// Has a default, or is needed only in a case the code reports itself
    /// (such as the local provider's paths).
    Optional,
}

/// Which code reads a variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadBy {
    /// [`super::Config::from_lookup`].
    Config,
    /// [`super::daytona_config`] (`DaytonaConfig::from_lookup` and the
    /// snapshot requirement), when the provider is Daytona.
    Daytona,
    /// The log filter, set up in `main`.
    Logging,
}

/// One environment variable.
#[derive(Debug, Clone, Copy)]
pub struct Var {
    /// Its name.
    pub name: &'static str,
    /// The feature it belongs to.
    pub feature: Feature,
    /// How much the feature depends on it.
    pub need: Need,
    /// Whether its value is a credential, never to be printed.
    pub secret: bool,
    /// The code that reads it.
    pub read_by: ReadBy,
    /// A value the code accepts, which `--check-config` puts in its place
    /// when it is missing or wrong, so that one problem does not hide the
    /// next. `None`: the check goes on with the variable unset (it has a
    /// default, or unset turns its feature off).
    pub stand_in: Option<&'static str>,
    /// Its value is one word of a fixed list that `--check-config` prints
    /// as it is (every other value it hides).
    pub plain: bool,
}

const fn var(name: &'static str, feature: Feature, need: Need) -> Var {
    Var {
        name,
        feature,
        need,
        secret: false,
        read_by: ReadBy::Config,
        stand_in: None,
        plain: false,
    }
}

impl Var {
    const fn plain(mut self) -> Self {
        self.plain = true;
        self
    }

    const fn secret(mut self) -> Self {
        self.secret = true;
        self
    }

    const fn stand_in(mut self, value: &'static str) -> Self {
        self.stand_in = Some(value);
        self
    }

    const fn read_by(mut self, read_by: ReadBy) -> Self {
        self.read_by = read_by;
        self
    }
}

use Feature as F;
use Need::{Optional, Part, Required};

/// A loopback address nothing listens on.
const NOWHERE: &str = "http://127.0.0.1:1";
/// A stand-in for a key or secret: long enough for a signing key, and
/// plainly not a real one.
const DUMMY_KEY: &str = "nanode-dummy-stand-in-key-for-the-configuration-check";

/// Every variable the control plane reads, by feature, in the order of
/// `.env.example`. Variables read by the daemon and set for it by the
/// control plane or the provider are not here (`docs/research/platform.md`).
pub const VARS: &[Var] = &[
    // Service
    var("PORT", F::Service, Optional),
    var("NANODE_BIND_ADDR", F::Service, Optional),
    var("PUBLIC_BASE_URL", F::Service, Required).stand_in(NOWHERE),
    var("NANODE_ENV", F::Service, Optional),
    var("RUST_LOG", F::Service, Optional).read_by(ReadBy::Logging),
    var("DAEMON_TOKEN_SIGNING_KEY", F::Service, Required)
        .secret()
        .stand_in(DUMMY_KEY),
    var("PROXY_TOKEN_SIGNING_KEY", F::Service, Required)
        .secret()
        .stand_in(DUMMY_KEY),
    // `*` turns the check off, so a stand-in hides no other problem.
    var("NANODE_ALLOWED_USERS", F::Service, Required).stand_in("*"),
    var("NANODE_MAX_ACTIVE_THREADS_LIMIT", F::Service, Optional),
    var("NANODE_TICK_INTERVAL_SECS", F::Service, Optional),
    var("NANODE_TRUSTED_PROXY_HOPS", F::Service, Optional),
    // Database
    var("DATABASE_URL", F::Database, Required)
        .secret()
        .stand_in("postgres://127.0.0.1:1/nanode"),
    var("DATABASE_MAX_CONNECTIONS", F::Database, Optional),
    var("DATABASE_IDLE_TIMEOUT_SECS", F::Database, Optional),
    // Sign-in
    var("SUPABASE_URL", F::SignIn, Required).stand_in(NOWHERE),
    var("SUPABASE_JWT_ISSUER", F::SignIn, Optional),
    var("SUPABASE_JWKS_URL", F::SignIn, Optional),
    var("SUPABASE_JWT_AUDIENCE", F::SignIn, Optional),
    var("SUPABASE_JWT_SECRET", F::SignIn, Optional).secret(),
    // Account deletion
    var("SUPABASE_SECRET_KEY", F::AccountDeletion, Required).secret(),
    // Model
    var("ANTHROPIC_BASE_URL", F::Model, Optional),
    // Optional: without it, users run Anthropic's models on their own
    // accounts only (decision 0031).
    var("ANTHROPIC_API_KEY", F::Model, Optional).secret(),
    var("ANTHROPIC_VERSION_DEFAULT", F::Model, Optional),
    var("ANTHROPIC_ALLOWED_MODELS", F::Model, Optional),
    var("ANTHROPIC_ALLOWED_BETAS", F::Model, Optional),
    var("OPENAI_BASE_URL", F::Model, Optional),
    var("OPENAI_AUTH_URL", F::Model, Optional),
    var("OPENAI_ALLOWED_MODELS", F::Model, Optional),
    var("NANODE_CHATGPT_SIGN_IN", F::Model, Optional).plain(),
    var("NANODE_CLAUDE_CODE", F::Model, Optional).plain(),
    var("NANODE_DEFAULT_MODEL", F::Model, Optional),
    var("PRICING_TABLE_PATH", F::Model, Optional),
    // Sandbox
    var("NANODE_SANDBOX_PROVIDER", F::Sandbox, Optional),
    var("NANODE_SANDBOX_IMAGE", F::Sandbox, Optional),
    var("NANODE_SANDBOX_SIZE", F::Sandbox, Optional),
    var("NANODE_MAX_SANDBOXES", F::Sandbox, Optional),
    var("NANODE_RATES_FILE", F::Sandbox, Optional),
    var("DAYTONA_API_URL", F::Sandbox, Optional).read_by(ReadBy::Daytona),
    var("DAYTONA_API_KEY", F::Sandbox, Required)
        .secret()
        .read_by(ReadBy::Daytona)
        .stand_in(DUMMY_KEY),
    var("DAYTONA_ORGANIZATION_ID", F::Sandbox, Optional).read_by(ReadBy::Daytona),
    var("DAYTONA_TARGET", F::Sandbox, Optional).read_by(ReadBy::Daytona),
    // linux-vm (the default) or container: decision 0021.
    var("DAYTONA_SANDBOX_CLASS", F::Sandbox, Optional)
        .read_by(ReadBy::Daytona)
        .plain(),
    // Required: the adapter's default, Daytona's stock snapshots, has no
    // Nanode daemon (super::daytona_config).
    var("DAYTONA_SNAPSHOTS", F::Sandbox, Required)
        .read_by(ReadBy::Daytona)
        .stand_in(r#"{"default": {"medium": "nanode-dummy-snapshot"}}"#),
    var("DAYTONA_SIZES", F::Sandbox, Optional).read_by(ReadBy::Daytona),
    var("DAYTONA_POOL", F::Sandbox, Optional).read_by(ReadBy::Daytona),
    var("DAYTONA_AGENT_USER", F::Sandbox, Optional).read_by(ReadBy::Daytona),
    var("DAYTONA_DAEMON_PATH", F::Sandbox, Optional).read_by(ReadBy::Daytona),
    var("DAYTONA_TOOLBOX_HOST_SUFFIX", F::Sandbox, Optional).read_by(ReadBy::Daytona),
    var("DAYTONA_REQUEST_TIMEOUT_SECS", F::Sandbox, Optional).read_by(ReadBy::Daytona),
    var("DAYTONA_CREATE_TIMEOUT_SECS", F::Sandbox, Optional).read_by(ReadBy::Daytona),
    var("DAYTONA_LIFECYCLE_TIMEOUT_SECS", F::Sandbox, Optional).read_by(ReadBy::Daytona),
    var("DAYTONA_POLL_INTERVAL_MS", F::Sandbox, Optional).read_by(ReadBy::Daytona),
    var("NANODE_ALLOW_INSECURE_LOCAL_PROVIDER", F::Sandbox, Optional),
    var("NANODE_LOCAL_SANDBOX_ROOT", F::Sandbox, Optional).stand_in("/nonexistent/nanode-sandboxes"),
    var("NANODE_LOCAL_DAEMON_BIN", F::Sandbox, Optional).stand_in("/nonexistent/nanoded"),
    var("NANODE_LOCAL_PI_BIN", F::Sandbox, Optional),
    var("NANODE_LOCAL_EXTENSION_DIR", F::Sandbox, Optional),
    var("NANODE_LOCAL_AGENT_USER", F::Sandbox, Optional),
    var("NANODE_LOCAL_CHROMIUM_BIN", F::Sandbox, Optional),
    // Storage
    var("S3_ENDPOINT", F::Storage, Required).stand_in(NOWHERE),
    var("S3_REGION", F::Storage, Required).stand_in("local"),
    var("S3_BUCKET", F::Storage, Required).stand_in("nanode"),
    var("S3_ACCESS_KEY_ID", F::Storage, Required).stand_in("nanode-dummy-stand-in"),
    var("S3_SECRET_ACCESS_KEY", F::Storage, Required)
        .secret()
        .stand_in(DUMMY_KEY),
    // GitHub
    var("GITHUB_APP_ID", F::GitHub, Required).stand_in("1"),
    var("GITHUB_APP_PRIVATE_KEY", F::GitHub, Required)
        .secret()
        .stand_in(DUMMY_KEY),
    var("GITHUB_APP_CLIENT_ID", F::GitHub, Part("linking")),
    var("GITHUB_APP_SLUG", F::GitHub, Part("linking")),
    var("GITHUB_APP_CLIENT_SECRET", F::GitHub, Part("linking")).secret(),
    var("GITHUB_WEBHOOK_SECRET", F::GitHub, Part("webhooks")).secret(),
    var("GITHUB_API_URL", F::GitHub, Optional),
    var("GITHUB_GIT_URL", F::GitHub, Optional),
    var("GITHUB_API_VERSION", F::GitHub, Optional),
    var("NANODE_APP_LINK_URL", F::GitHub, Optional),
    // Push
    var("APNS_TEAM_ID", F::Push, Required).stand_in("TEAM000001"),
    var("APNS_KEY_ID", F::Push, Required).stand_in("KEY0000001"),
    var("APNS_PRIVATE_KEY", F::Push, Required)
        .secret()
        .stand_in(DUMMY_KEY),
    var("APNS_TOPICS", F::Push, Required).stand_in("dev.nanode.app"),
    var("APNS_BASE_URL", F::Push, Optional),
    var("APNS_SANDBOX_BASE_URL", F::Push, Optional),
    // Secrets: a wrong key is checked again unset, which turns the feature off.
    var("SECRETS_ENCRYPTION_KEY", F::Secrets, Required).secret(),
    var("SECRETS_ENCRYPTION_KEYS", F::Secrets, Optional).secret(),
    // Cron: a short secret is checked again unset, which turns the feature off.
    var("CRON_SHARED_SECRET", F::Cron, Required).secret(),
];

/// The entry for `name`, if the control plane reads it.
pub fn find(name: &str) -> Option<&'static Var> {
    VARS.iter().find(|v| v.name == name)
}

/// The variables `--check-config` names as missing for an optional
/// feature that is off: the required ones and those of its parts.
pub fn to_turn_on(feature: Feature) -> Vec<&'static str> {
    VARS.iter()
        .filter(|v| v.feature == feature && !matches!(v.need, Optional))
        .map(|v| v.name)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;
    use crate::config::Config;

    /// Values that turn every branch of the reading code on: each
    /// variable's stand-in, the given extras, and a value for every other
    /// variable that has none.
    fn full(extra: &[(&'static str, &'static str)]) -> BTreeMap<&'static str, String> {
        let mut values: BTreeMap<&'static str, String> = VARS
            .iter()
            .filter_map(|v| v.stand_in.map(|s| (v.name, s.to_owned())))
            .collect();
        for (name, value) in extra {
            values.insert(name, (*value).to_owned());
        }
        values
    }

    /// Every name `read` asks for, given `values`.
    fn asked<T, E: std::fmt::Debug>(
        values: &BTreeMap<&'static str, String>,
        read: impl Fn(&dyn Fn(&str) -> Option<String>) -> Result<T, E>,
    ) -> BTreeSet<String> {
        let asked = RefCell::new(BTreeSet::new());
        let lookup = |name: &str| {
            asked.borrow_mut().insert(name.to_owned());
            values.get(name).cloned()
        };
        read(&lookup).expect("every branch reads cleanly");
        asked.into_inner()
    }

    #[test]
    fn the_list_is_what_the_code_reads() {
        let config = |get: &dyn Fn(&str) -> Option<String>| Config::from_lookup(get);
        // Every optional feature on, with the Daytona provider; then the
        // local provider.
        let mut read = asked(&full(&[]), config);
        read.extend(asked(
            &full(&[
                ("NANODE_SANDBOX_PROVIDER", "local"),
                ("NANODE_ALLOW_INSECURE_LOCAL_PROVIDER", "1"),
            ]),
            config,
        ));
        let listed: BTreeSet<String> = VARS
            .iter()
            .filter(|v| v.read_by == ReadBy::Config)
            .map(|v| v.name.to_owned())
            .collect();
        assert_eq!(read, listed, "Config::from_lookup and VARS differ");

        let daytona = asked(&full(&[]), |get| crate::config::daytona_config(get));
        let listed: BTreeSet<String> = VARS
            .iter()
            .filter(|v| v.read_by == ReadBy::Daytona)
            .map(|v| v.name.to_owned())
            .collect();
        assert_eq!(daytona, listed, "daytona_config and VARS differ");
    }

    #[test]
    fn names_are_unique_and_secrets_have_safe_stand_ins() {
        let mut seen = BTreeSet::new();
        for v in VARS {
            assert!(seen.insert(v.name), "{} is listed twice", v.name);
            if v.secret
                && let Some(s) = v.stand_in
            {
                assert!(
                    s.starts_with("nanode-dummy-")
                        || s.starts_with("sk-ant-fake-")
                        || s.starts_with("postgres://"),
                    "{}'s stand-in must say it is fake",
                    v.name
                );
            }
        }
    }

    /// Each optional feature is off with none of its variables, and on with
    /// exactly the ones `--check-config` names for it.
    #[test]
    fn the_variables_named_for_an_optional_feature_turn_it_on() {
        let on = |config: &Config, feature: Feature| match feature {
            Feature::Storage => config.s3.is_some(),
            Feature::GitHub => config.github_app.is_some(),
            Feature::Push => config.apns.is_some(),
            Feature::Secrets => config.secrets_keys.is_some(),
            Feature::Cron => config.cron_shared_secret.is_some(),
            Feature::AccountDeletion => config.sign_in_admin.is_some(),
            other => unreachable!("{other:?} is required"),
        };
        let base: BTreeMap<&'static str, String> = VARS
            .iter()
            .filter(|v| v.feature.required() && v.read_by == ReadBy::Config)
            .filter_map(|v| v.stand_in.map(|s| (v.name, s.to_owned())))
            .collect();
        // A key for the one feature whose stand-in is "unset", made here.
        let sealing_key = {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode([7u8; 32])
        };
        for feature in Feature::ALL.into_iter().filter(|f| !f.required()) {
            let off = Config::from_lookup(|n| base.get(n).cloned()).expect("base config");
            assert!(!on(&off, feature), "{feature:?} is on with nothing set");
            let mut values = base.clone();
            for name in to_turn_on(feature) {
                let v = find(name).expect("listed");
                let value = match v.stand_in {
                    Some(s) => s.to_owned(),
                    None if name == "SECRETS_ENCRYPTION_KEY" => sealing_key.clone(),
                    None => "nanode-dummy-value-as-long-as-a-signing-key".to_owned(),
                };
                values.insert(name, value);
            }
            let config = Config::from_lookup(|n| values.get(n).cloned()).expect("feature config");
            assert!(on(&config, feature), "{feature:?} is still off");
        }
    }

    /// The names `.env.example` assigns, set (`NAME=`) or commented out
    /// (`# NAME=`).
    fn example_names(text: &str) -> BTreeSet<String> {
        text.lines()
            .filter_map(|line| {
                let line = line.trim_start();
                let line = line.strip_prefix('#').map_or(line, str::trim_start);
                let (name, _) = line.split_once('=')?;
                (!name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
                .then(|| name.to_owned())
            })
            .collect()
    }

    #[test]
    fn env_example_lists_exactly_these_variables() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.env.example");
        let text = std::fs::read_to_string(path).expect(".env.example");
        let in_file = example_names(&text);
        let listed: BTreeSet<String> = VARS.iter().map(|v| v.name.to_owned()).collect();
        let not_read: Vec<_> = in_file.difference(&listed).collect();
        let not_in_file: Vec<_> = listed.difference(&in_file).collect();
        assert!(
            not_read.is_empty() && not_in_file.is_empty(),
            ".env.example names variables nothing reads: {not_read:?}; \
             variables the control plane reads are missing from it: {not_in_file:?}"
        );
    }

    #[test]
    fn env_example_holds_no_value_that_looks_real() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.env.example");
        let text = std::fs::read_to_string(path).expect(".env.example");
        for line in text.lines().filter(|l| !l.trim_start().starts_with('#')) {
            let Some((name, value)) = line.split_once('=') else {
                continue;
            };
            if find(name).is_some_and(|v| v.secret) {
                assert!(value.is_empty(), "{name} has a value in .env.example");
            }
        }
    }

    /// What the service cannot start without is set, not commented out,
    /// in `.env.example`.
    #[test]
    fn env_example_leaves_no_required_variable_commented_out() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.env.example");
        let text = std::fs::read_to_string(path).expect(".env.example");
        for v in VARS.iter().filter(|v| v.feature.required() && v.need == Required) {
            assert!(
                text.lines().any(|l| l.starts_with(&format!("{}=", v.name))),
                "{} is required and commented out in .env.example",
                v.name
            );
        }
    }

    /// Newcomer (8): the cron secret is made the same way wherever it is
    /// described, as long as a signing key.
    #[test]
    fn the_cron_secret_is_made_one_way() {
        let make = "openssl rand -base64 48";
        assert!(
            Feature::Cron.source().contains(make),
            "{}",
            Feature::Cron.source()
        );
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.env.example");
        let text = std::fs::read_to_string(path).expect(".env.example");
        let section = text
            .split("\n\n")
            .find(|block| block.contains("\nCRON_SHARED_SECRET="))
            .expect("a cron section");
        assert!(section.contains(make), "{section}");
        assert!(!section.contains("-base64 32"), "{section}");
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/install-cron.sh");
        let script = std::fs::read_to_string(script).expect("install-cron.sh");
        assert!(script.contains(make) && !script.contains("-base64 32"));
    }

    #[test]
    fn example_names_reads_set_and_commented_lines() {
        let names = example_names("A_B=1\n# C=\n#D_2=x\n# not a var\n# lower=x\nE\n");
        assert_eq!(names, BTreeSet::from(["A_B".into(), "C".into(), "D_2".into()]));
    }
}
