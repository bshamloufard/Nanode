//! `nanode-control --check-config`: whether the service would start with
//! the environment it is given, feature by feature, without contacting
//! anything.
//!
//! The check runs the code the service runs at start: [`Config::from_lookup`],
//! the Daytona adapter's own reading and construction, the rate and price
//! tables, the GitHub, push and storage clients' construction, and the
//! database URL's parsing. `main` runs it before every start too, so the
//! two cannot disagree.
//!
//! [`Config::from_lookup`] stops at the first problem. To report every
//! problem, the check puts a stand-in value ([`vars::Var::stand_in`]) in
//! place of the variable named and reads again, until the configuration
//! reads; then the checks that need a whole configuration run on it, and
//! their results count only for features none of whose variables needed a
//! stand-in.
//!
//! No variable's value is ever printed. The `ok` lines say only what is
//! derived (which provider, which parts are off), and every text that
//! comes from the code's messages is scrubbed of every value set: secrets
//! of four characters or more, any other value of eight or more (shorter
//! ones are fixed choices such as `local`, which the messages name
//! themselves).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::str::FromStr as _;

use crate::config::vars::{self, Feature, Need, ReadBy};
use crate::config::{Config, ConfigError, SandboxProviderConfig};
use nanode_sandbox::daytona::SandboxClass;

/// How one feature stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Set and usable. The text says what it will use, never a secret.
    Ok(String),
    /// An optional feature with none of its variables set.
    Off,
    /// Variables missing or wrong.
    Problems {
        /// Variables that must be set and are not, in the order the code
        /// asks for them.
        missing: Vec<&'static str>,
        /// Variables that are set and cannot be used, with what is wrong.
        invalid: Vec<(&'static str, String)>,
    },
    /// Not checked, because an earlier problem stopped the check.
    NotChecked,
}

/// The result of the check.
#[derive(Debug, Clone)]
pub struct Report {
    /// One entry per feature, in [`Feature::ALL`] order.
    pub features: Vec<(Feature, Status)>,
}

impl Report {
    /// Whether the service would start: no feature has a problem.
    pub fn would_start(&self) -> bool {
        self.features
            .iter()
            .all(|(_, s)| matches!(s, Status::Ok(_) | Status::Off))
    }

    /// The report as printed: one line per feature, then one saying
    /// whether the service would start.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for (feature, status) in &self.features {
            let kind = if feature.required() {
                "required"
            } else {
                "optional"
            };
            let _ = write!(out, "{} ({kind}): ", feature.name());
            match status {
                Status::Ok(detail) if detail.is_empty() => out.push_str("ok"),
                Status::Ok(detail) => {
                    let _ = write!(out, "ok ({detail})");
                }
                Status::Off => {
                    let _ = write!(
                        out,
                        "missing {}. {} {}",
                        vars::to_turn_on(*feature).join(", "),
                        feature.about(),
                        feature.source()
                    );
                }
                Status::Problems { missing, invalid } => {
                    let mut parts = Vec::new();
                    if !missing.is_empty() {
                        parts.push(format!("missing {}", missing.join(", ")));
                    }
                    parts.extend(invalid.iter().map(|(name, why)| format!("invalid {name}: {why}")));
                    out.push_str(&parts.join("; "));
                    out.push('.');
                    if !missing.is_empty() {
                        let _ = write!(out, " {} {}", feature.about(), feature.source());
                        if !feature.required() {
                            out.push_str(" Set all of its variables or none.");
                        }
                    }
                }
                Status::NotChecked => out.push_str("not checked: an earlier problem stopped the check."),
            }
            out.push('\n');
        }
        let named = |pick: &dyn Fn(&Status) -> bool| {
            self.features
                .iter()
                .filter(|(_, s)| pick(s))
                .map(|(f, _)| f.name())
                .collect::<Vec<_>>()
                .join(", ")
        };
        if self.would_start() {
            let off = named(&|s| matches!(s, Status::Off));
            if off.is_empty() {
                out.push_str("nanode-control would start.\n");
            } else {
                let _ = writeln!(out, "nanode-control would start, with these off: {off}.");
            }
        } else {
            let broken = named(&|s| matches!(s, Status::Problems { .. }));
            let _ = writeln!(out, "nanode-control would not start: fix {broken}.");
        }
        out
    }
}

/// Check the process environment.
pub fn check_env() -> Report {
    check(&|name| std::env::var(name).ok())
}

/// Check the environment `get` gives (a variable's value, or `None`).
pub fn check(get: &dyn Fn(&str) -> Option<String>) -> Report {
    let mut problems: BTreeMap<Feature, Vec<ConfigError>> = BTreeMap::new();
    let note = |problems: &mut BTreeMap<Feature, Vec<ConfigError>>, found: Vec<ConfigError>| {
        for e in found {
            let feature = vars::find(e.name()).map_or(Feature::Service, |v| v.feature);
            problems.entry(feature).or_default().push(e);
        }
    };

    let (config, found) = read_with_stand_ins(get, |lookup| Config::from_lookup(lookup));
    note(&mut problems, found);
    let Some(config) = config else {
        return report(get, None, problems);
    };

    // Daytona's own settings, read the way `app::build` reads them, unless
    // the provider variable itself needed a stand-in.
    let mut daytona = None;
    if config.sandbox == SandboxProviderConfig::Daytona && !problems.contains_key(&Feature::Sandbox) {
        let (provider, found) = read_with_stand_ins(get, |lookup| {
            crate::config::daytona_config(lookup)
                .and_then(nanode_sandbox::daytona::DaytonaProvider::new)
                .map_err(provider_problem)
        });
        note(&mut problems, found);
        daytona = provider;
    }

    // A feature with a stand-in in it was checked with values that are not
    // the operator's, so only its variable problems are reported.
    let stood_in: Vec<Feature> = problems.keys().copied().collect();
    for (feature, result) in whole_config_checks(&config, daytona.as_ref()) {
        if let Err(e) = result
            && !stood_in.contains(&feature)
        {
            problems.entry(feature).or_default().push(e);
        }
    }
    report(get, Some(&config), problems)
}

/// Run `read` until it succeeds, putting a stand-in in place of each
/// variable it names. Returns what it read (with stand-ins in it), or
/// `None` when a stand-in did not get past a problem.
fn read_with_stand_ins<T>(
    get: &dyn Fn(&str) -> Option<String>,
    read: impl Fn(&dyn Fn(&str) -> Option<String>) -> Result<T, ConfigError>,
) -> (Option<T>, Vec<ConfigError>) {
    let mut stand_ins: BTreeMap<&'static str, Option<&'static str>> = BTreeMap::new();
    let mut problems = Vec::new();
    loop {
        let lookup = |name: &str| match stand_ins.get(name) {
            Some(stand_in) => stand_in.map(str::to_owned),
            None => get(name),
        };
        match read(&lookup) {
            Ok(value) => return (Some(value), problems),
            Err(e) => {
                let name = e.name();
                // A variable already replaced: the stand-in did not help.
                if stand_ins.contains_key(name) {
                    return (None, problems);
                }
                stand_ins.insert(name, vars::find(name).and_then(|v| v.stand_in));
                problems.push(e);
            }
        }
    }
}

/// A Daytona adapter error as a configuration problem about the variable
/// its message starts with. The adapter names the variable first in every
/// message about one, and adds the parser's own words after a colon; those
/// can quote part of the value, so they are left out. The one message that
/// names no variable is the check that each snapshot names a configured
/// size, and it quotes the value's keys, so it is replaced.
fn provider_problem(e: nanode_sandbox::ProviderError) -> ConfigError {
    let message = match e {
        nanode_sandbox::ProviderError::Fatal { message } => message,
        other => other.to_string(),
    };
    let named = vars::VARS
        .iter()
        .filter(|v| v.read_by == ReadBy::Daytona)
        .find(|v| message.starts_with(v.name) && message[v.name.len()..].starts_with([' ', ':']));
    let Some(v) = named else {
        return ConfigError::Invalid {
            name: "DAYTONA_SNAPSHOTS",
            why: "a snapshot is mapped to a size that DAYTONA_SIZES does not have".to_owned(),
        };
    };
    let rest = message[v.name.len()..].trim_start_matches([' ', ':']);
    if rest == "is not set" || rest.starts_with("is not set:") {
        return ConfigError::Missing(v.name);
    }
    // The JSON settings describe their shape in braces before the colon.
    let why = match rest.find("}: ") {
        Some(end) => &rest[..=end],
        None => rest.split_once(": ").map_or(rest, |(before, _)| before),
    };
    ConfigError::Invalid {
        name: v.name,
        why: why.to_owned(),
    }
}

/// The start-up checks that need a whole configuration, each with the
/// feature it belongs to. Each is the call `app::build` makes.
fn whole_config_checks(
    config: &Config,
    daytona: Option<&nanode_sandbox::daytona::DaytonaProvider>,
) -> Vec<(Feature, Result<(), ConfigError>)> {
    let invalid = |name: &'static str, why: String| ConfigError::Invalid { name, why };
    let mut checks = vec![
        (
            Feature::Service,
            config
                .token_signer()
                .map(drop)
                .map_err(|e| invalid("DAEMON_TOKEN_SIGNING_KEY", e.to_string())),
        ),
        (
            Feature::Database,
            sqlx::postgres::PgConnectOptions::from_str(config.database_url.expose())
                .map(drop)
                // sqlx's message may quote the URL, password and all.
                .map_err(|_| invalid("DATABASE_URL", "not a Postgres connection URL".to_owned())),
        ),
        (
            Feature::Model,
            crate::pricing::PriceTable::load(config.anthropic.pricing_table_path.as_deref())
                .map(drop)
                .map_err(|e| invalid("PRICING_TABLE_PATH", e.to_string())),
        ),
        (Feature::Model, config.model_access()),
    ];

    // The sandbox: rates for the configured machine, and a size the
    // provider has.
    let provider = crate::app::configured_provider_name(config);
    checks.push((
        Feature::Sandbox,
        crate::metering::RateTable::load(config.rates_path.as_deref())
            .and_then(|rates| rates.check_priced(provider, &config.sandbox_size))
            .map_err(|e| invalid("NANODE_RATES_FILE", e.to_string())),
    ));
    let sizes: Option<Vec<String>> = match &config.sandbox {
        SandboxProviderConfig::Daytona => daytona.map(|p| sizes_of(p)),
        SandboxProviderConfig::Local(_) => crate::app::configured_provider(config)
            .ok()
            .map(|handle| sizes_of(handle.provider.as_ref())),
    };
    if let Some(sizes) = sizes
        && !sizes.contains(&config.sandbox_size)
    {
        // The sizes are not listed: with DAYTONA_SIZES set they are part
        // of a value.
        checks.push((
            Feature::Sandbox,
            Err(invalid(
                "NANODE_SANDBOX_SIZE",
                format!("not a size the {provider} provider has (Daytona's are named in DAYTONA_SIZES)"),
            )),
        ));
    }

    // Building an HTTP client contacts nothing; it fails only when TLS
    // cannot be set up at all, which `app::build` reports itself.
    if let Ok(http) = crate::app::http_client() {
        checks.push((
            Feature::GitHub,
            crate::github::GitHubClient::new(config, http.clone())
                .map(drop)
                .map_err(|_| {
                    invalid(
                        "GITHUB_APP_PRIVATE_KEY",
                        "not an RSA private key in PEM".to_owned(),
                    )
                }),
        ));
        checks.push((
            Feature::Push,
            crate::push::from_config(config, &http)
                .map(drop)
                .map_err(|e| invalid("APNS_PRIVATE_KEY", e)),
        ));
        checks.push((
            Feature::Storage,
            crate::objects::from_config(config, &http)
                .map(drop)
                .map_err(|e| invalid("S3_ENDPOINT", e.to_string())),
        ));
    }
    checks
}

fn sizes_of(provider: &dyn nanode_sandbox::SandboxProvider) -> Vec<String> {
    provider
        .capabilities()
        .sizes
        .iter()
        .map(|s| s.name.clone())
        .collect()
}

/// The report from the problems found and the configuration read.
fn report(
    get: &dyn Fn(&str) -> Option<String>,
    config: Option<&Config>,
    mut problems: BTreeMap<Feature, Vec<ConfigError>>,
) -> Report {
    let scrub = scrubber(get);
    let features = Feature::ALL
        .into_iter()
        .map(|feature| {
            let status = if let Some(found) = problems.remove(&feature) {
                let mut missing = Vec::new();
                let mut invalid = Vec::new();
                for e in found {
                    match e {
                        ConfigError::Missing(name) => missing.push(name),
                        ConfigError::Invalid { name, why } => invalid.push((name, scrub(&why))),
                    }
                }
                Status::Problems { missing, invalid }
            } else {
                match config {
                    None => Status::NotChecked,
                    Some(config) => match detail(feature, config, get) {
                        None => Status::Off,
                        Some(text) => Status::Ok(scrub(&text)),
                    },
                }
            };
            (feature, status)
        })
        .collect();
    Report { features }
}

/// Removes every value set from a text: a secret's when it is four
/// characters or more, any other's when it is eight or more, except a
/// plain one (a word of a fixed list, such as the sandbox class).
fn scrubber(get: &dyn Fn(&str) -> Option<String>) -> impl Fn(&str) -> String {
    let mut values: Vec<String> = vars::VARS
        .iter()
        .filter(|v| !v.plain)
        .filter_map(|v| {
            let value = get(v.name)?.trim().to_owned();
            let shortest = if v.secret { 4 } else { 8 };
            (value.len() >= shortest).then_some(value)
        })
        .collect();
    // Longest first, so a value inside another goes with it.
    values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    move |text: &str| {
        values
            .iter()
            .fold(text.to_owned(), |t, v| t.replace(v.as_str(), "[hidden]"))
    }
}

/// What an `ok` feature will use, or `None` when an optional feature is
/// off. Only what is derived, never a value.
fn detail(feature: Feature, config: &Config, get: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let text = match feature {
        Feature::Service | Feature::Database => String::new(),
        Feature::Model => {
            let mut said = Vec::new();
            if config.anthropic.api_key.is_none() {
                said.push("no server Anthropic key: users run models on their own accounts only");
            }
            if config.secrets_keys.is_none() {
                said.push("no secrets key: users cannot connect model accounts");
            }
            if config.openai.chatgpt_sign_in {
                said.push("ChatGPT sign-in on");
            }
            if config.anthropic.claude_code {
                said.push(if config.secrets_keys.is_some() {
                    "Claude Code on: users may connect a Claude plan"
                } else {
                    "Claude Code on, but without a secrets key no Claude plan can be connected"
                });
            }
            said.join("; ")
        }
        Feature::SignIn => {
            if config.auth.legacy_hs256_secret.is_some() {
                "legacy HS256 secret set".to_owned()
            } else {
                String::new()
            }
        }
        Feature::Sandbox => match &config.sandbox {
            SandboxProviderConfig::Local(_) => {
                "the local provider: no isolation, for development only".to_owned()
            }
            SandboxProviderConfig::Daytona => {
                // Read as the adapter reads it; a bad value is a problem
                // reported before this.
                let class = crate::config::daytona_config(get)
                    .map(|c| c.sandbox_class)
                    .unwrap_or_default();
                match class {
                    SandboxClass::LinuxVm => {
                        "Daytona, sandbox class linux-vm: each machine is a VM with its own kernel".to_owned()
                    }
                    SandboxClass::Container => {
                        "Daytona, sandbox class container: machines share the host's kernel, they are not VMs \
                         (decision 0021)"
                            .to_owned()
                    }
                }
            }
        },
        Feature::Storage => {
            config.s3.as_ref()?;
            String::new()
        }
        Feature::GitHub => {
            config.github_app.as_ref()?;
            let mut off = Vec::new();
            for part in ["linking", "webhooks"] {
                let unset: Vec<&str> = vars::VARS
                    .iter()
                    .filter(|v| v.need == Need::Part(part))
                    .filter(|v| get(v.name).is_none_or(|value| value.trim().is_empty()))
                    .map(|v| v.name)
                    .collect();
                if !unset.is_empty() {
                    off.push(format!("{part} off without {}", unset.join(", ")));
                }
            }
            off.join("; ")
        }
        Feature::Push => {
            config.apns.as_ref()?;
            String::new()
        }
        Feature::Secrets => {
            let versions: Vec<String> = config
                .secrets_keys
                .as_ref()?
                .versions()
                .iter()
                .map(i32::to_string)
                .collect();
            format!("key versions {}", versions.join(", "))
        }
        Feature::Cron => {
            config.cron_shared_secret.as_ref()?;
            // Supabase Cron calls the service from Supabase's side with the
            // bearer, and scripts/install-cron.sh refuses to send it in clear
            // anywhere but to this computer.
            if config.public_base_url.scheme() == "https" {
                String::new()
            } else {
                "PUBLIC_BASE_URL is not https; the Supabase Cron jobs need an https address, \
                 and scripts/install-cron.sh takes http only for this computer"
                    .to_owned()
            }
        }
        Feature::AccountDeletion => {
            config.sign_in_admin.as_ref()?;
            "deleting an account also deletes the sign-in".to_owned()
        }
    };
    Some(text)
}

#[cfg(test)]
mod tests;
