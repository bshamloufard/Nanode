//! The user: settings, usage, devices and secrets (client-protocol.md, Account).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::codes::ErrorCode;
use crate::common::Usage;
use crate::secret::Secret;

/// The largest secret value, in bytes.
pub const MAX_SECRET_VALUE_BYTES: usize = 64 * 1024;

/// `GET /v1/me`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Me {
    /// The user.
    pub user_id: Uuid,
    /// Their settings.
    pub settings: Settings,
    /// The server's caps.
    pub limits: Limits,
}

/// A user's settings, as `GET /v1/me` and `PATCH /v1/me/settings` return them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Idle time before an active thread pauses. 60 to 86400; default 300.
    pub idle_to_warm_secs: u64,
    /// Warm time before a thread is archived. 3600 to 2592000; default 259200.
    pub warm_to_cold_secs: u64,
    /// Threads awake at once. 1 to `limits.max_active_threads`; default 5.
    pub max_active_threads: u32,
    /// Longest turn. 300 to 86400; default 7200.
    pub max_turn_secs: u64,
    /// Per-thread budget; 0 means none.
    pub thread_budget_usd_micros: i64,
    /// Monthly budget; 0 means none.
    pub monthly_budget_usd_micros: i64,
    /// An `id` from `GET /v1/models`.
    pub default_model: String,
    /// Which pushes to send.
    pub notify: Notify,
}

/// Which pushes a user wants. All true by default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notify {
    /// When a turn ends.
    pub turn_done: bool,
    /// When an approval is requested.
    pub needs_input: bool,
    /// When a video or pull-request artifact is created.
    pub artifact: bool,
}

impl Default for Notify {
    fn default() -> Self {
        Self {
            turn_done: true,
            needs_input: true,
            artifact: true,
        }
    }
}

/// `PATCH /v1/me/settings`: any of the settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsPatch {
    /// See [`Settings::idle_to_warm_secs`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_to_warm_secs: Option<u64>,
    /// See [`Settings::warm_to_cold_secs`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warm_to_cold_secs: Option<u64>,
    /// See [`Settings::max_active_threads`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_active_threads: Option<u32>,
    /// See [`Settings::max_turn_secs`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turn_secs: Option<u64>,
    /// See [`Settings::thread_budget_usd_micros`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_budget_usd_micros: Option<i64>,
    /// See [`Settings::monthly_budget_usd_micros`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly_budget_usd_micros: Option<i64>,
    /// See [`Settings::default_model`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// Any of the three flags.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<NotifyPatch>,
}

/// Part of `notify` in a settings patch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyPatch {
    /// See [`Notify::turn_done`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_done: Option<bool>,
    /// See [`Notify::needs_input`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_input: Option<bool>,
    /// See [`Notify::artifact`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<bool>,
}

impl SettingsPatch {
    /// Check every range the contract gives, except `default_model`, which
    /// the caller checks against its model list (`unknown_model`).
    pub fn check_ranges(&self, limits: &Limits) -> Result<(), ErrorCode> {
        fn within<T: PartialOrd>(v: Option<T>, lo: T, hi: T) -> bool {
            v.is_none_or(|v| v >= lo && v <= hi)
        }
        let ok = within(self.idle_to_warm_secs, 60, 86_400)
            && within(self.warm_to_cold_secs, 3_600, 2_592_000)
            && within(self.max_active_threads, 1, limits.max_active_threads)
            && within(self.max_turn_secs, 300, 86_400)
            && self.thread_budget_usd_micros.is_none_or(|v| v >= 0)
            && self.monthly_budget_usd_micros.is_none_or(|v| v >= 0);
        if ok {
            Ok(())
        } else {
            Err(ErrorCode::SettingOutOfRange)
        }
    }

    /// Apply the patch to settings already checked.
    pub fn apply(&self, settings: &mut Settings) {
        if let Some(v) = self.idle_to_warm_secs {
            settings.idle_to_warm_secs = v;
        }
        if let Some(v) = self.warm_to_cold_secs {
            settings.warm_to_cold_secs = v;
        }
        if let Some(v) = self.max_active_threads {
            settings.max_active_threads = v;
        }
        if let Some(v) = self.max_turn_secs {
            settings.max_turn_secs = v;
        }
        if let Some(v) = self.thread_budget_usd_micros {
            settings.thread_budget_usd_micros = v;
        }
        if let Some(v) = self.monthly_budget_usd_micros {
            settings.monthly_budget_usd_micros = v;
        }
        if let Some(v) = &self.default_model {
            settings.default_model.clone_from(v);
        }
        if let Some(n) = &self.notify {
            if let Some(v) = n.turn_done {
                settings.notify.turn_done = v;
            }
            if let Some(v) = n.needs_input {
                settings.notify.needs_input = v;
            }
            if let Some(v) = n.artifact {
                settings.notify.artifact = v;
            }
        }
    }
}

/// The server's caps (`limits` in `GET /v1/me`). Caps added later are
/// ignored by this build.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// The largest `max_active_threads` a user may set.
    pub max_active_threads: u32,
    /// Whether `DELETE /v1/me` also deletes the sign-in user (the service
    /// holds the sign-in provider's admin key). Absent from an older
    /// server: `false`, the sign-in user stays.
    #[serde(default)]
    pub deletes_sign_in: bool,
}

/// Query of `GET /v1/usage`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageQuery {
    /// Start of the period (RFC 3339).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::ts_opt"
    )]
    pub from: Option<DateTime<Utc>>,
    /// End of the period (RFC 3339).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::ts_opt"
    )]
    pub to: Option<DateTime<Utc>>,
}

/// `GET /v1/usage`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageReport {
    /// The user's total.
    pub total: Usage,
    /// Per thread.
    pub threads: Vec<ThreadUsage>,
}

/// One thread's line in a usage report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadUsage {
    /// The thread.
    pub thread_id: Uuid,
    /// Its title.
    pub title: String,
    /// Its usage.
    pub usage: Usage,
}

string_enum! {
    /// Which APNs environment a device token belongs to.
    pub enum ApnsEnvironment {
        /// Development builds.
        Sandbox => "sandbox",
        /// App Store and TestFlight builds.
        Production => "production",
    }
}

/// `PUT /v1/devices/{device_id}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterDevice {
    /// The APNs device token. Treated as a credential.
    pub apns_token: Secret,
    /// Its APNs environment.
    pub environment: ApnsEnvironment,
    /// The app's bundle id.
    pub bundle_id: String,
}

/// `GET /v1/secrets`. Values are never returned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretList {
    /// The user's secrets.
    pub secrets: Vec<SecretInfo>,
}

/// A secret's name and age.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretInfo {
    /// Matches `[A-Z_][A-Z0-9_]{0,63}`.
    pub name: String,
    /// When it was last set.
    #[serde(with = "crate::time::ts")]
    pub updated_at: DateTime<Utc>,
}

/// `PUT /v1/secrets/{name}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutSecret {
    /// At most 64 KiB.
    pub value: Secret,
}

/// Whether `name` is a valid secret name: `[A-Z_][A-Z0-9_]{0,63}`.
pub fn is_valid_secret_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    (first.is_ascii_uppercase() || first == b'_')
        && rest.len() <= 63
        && rest
            .iter()
            .all(|&b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// Whether `name` is one a secret may not have, because the machine sets
/// it itself or because it would change how the agent's own programs run
/// or where their traffic goes (client-protocol.md, Secrets). The control
/// plane refuses to store one and the daemon leaves one out.
pub fn is_reserved_secret_name(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "PATH",
        "HOME",
        "USER",
        "SHELL",
        "TERM",
        "ENV",
        "BASH_ENV",
        "PROMPT_COMMAND",
        "PS0",
        "PS1",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "NODE_OPTIONS",
        "NODE_EXTRA_CA_CERTS",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "CURL_CA_BUNDLE",
        "REQUESTS_CA_BUNDLE",
        "GIT_SSH_COMMAND",
        "GIT_PROXY_COMMAND",
        "GIT_ASKPASS",
        "GIT_TERMINAL_PROMPT",
    ];
    const PREFIXES: &[&str] = &["NANODE_", "PI_", "LD_", "GIT_CONFIG_"];
    NAMES.contains(&name) || PREFIXES.iter().any(|p| name.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_names() {
        assert!(is_valid_secret_name("NPM_TOKEN"));
        assert!(is_valid_secret_name("_X"));
        assert!(is_valid_secret_name(&format!("A{}", "B".repeat(63))));
        assert!(!is_valid_secret_name(&format!("A{}", "B".repeat(64))));
        assert!(!is_valid_secret_name(""));
        assert!(!is_valid_secret_name("1ABC"));
        assert!(!is_valid_secret_name("npm_token"));
        assert!(!is_valid_secret_name("A-B"));
        for name in [
            "PATH",
            "HTTPS_PROXY",
            "NODE_OPTIONS",
            "NANODE_HOME",
            "PI_X",
            "LD_PRELOAD",
            "BASH_ENV",
            "PROMPT_COMMAND",
            "SSL_CERT_FILE",
            "GIT_SSH_COMMAND",
            "GIT_CONFIG_COUNT",
        ] {
            assert!(is_reserved_secret_name(name), "{name}");
        }
        for name in [
            "NPM_TOKEN",
            "PATHS",
            "MY_HTTPS_PROXY",
            "API_KEY",
            "GIT_TOKEN",
            "ENVIRONMENT",
        ] {
            assert!(!is_reserved_secret_name(name), "{name}");
        }
    }

    #[test]
    fn limits_from_an_older_server_do_not_delete_the_sign_in_user() {
        let limits: Limits = serde_json::from_str(r#"{"max_active_threads": 10}"#).expect("parses");
        assert!(!limits.deletes_sign_in);
    }

    #[test]
    fn settings_ranges() {
        let limits = Limits {
            max_active_threads: 10,
            deletes_sign_in: false,
        };
        let ok = SettingsPatch {
            idle_to_warm_secs: Some(60),
            max_active_threads: Some(10),
            ..Default::default()
        };
        assert_eq!(ok.check_ranges(&limits), Ok(()));
        for bad in [
            SettingsPatch {
                idle_to_warm_secs: Some(59),
                ..Default::default()
            },
            SettingsPatch {
                warm_to_cold_secs: Some(2_592_001),
                ..Default::default()
            },
            SettingsPatch {
                max_active_threads: Some(0),
                ..Default::default()
            },
            SettingsPatch {
                max_active_threads: Some(11),
                ..Default::default()
            },
            SettingsPatch {
                max_turn_secs: Some(299),
                ..Default::default()
            },
            SettingsPatch {
                monthly_budget_usd_micros: Some(-1),
                ..Default::default()
            },
        ] {
            assert_eq!(
                bad.check_ranges(&limits),
                Err(ErrorCode::SettingOutOfRange),
                "{bad:?}"
            );
        }

        let mut settings = Settings {
            idle_to_warm_secs: 300,
            warm_to_cold_secs: 259_200,
            max_active_threads: 5,
            max_turn_secs: 7200,
            thread_budget_usd_micros: 0,
            monthly_budget_usd_micros: 0,
            default_model: "claude-opus-5-5".into(),
            notify: Notify::default(),
        };
        let patch = SettingsPatch {
            max_turn_secs: Some(900),
            notify: Some(NotifyPatch {
                artifact: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        patch.apply(&mut settings);
        assert_eq!(settings.max_turn_secs, 900);
        assert_eq!(
            settings.notify,
            Notify {
                turn_done: true,
                needs_input: true,
                artifact: false
            }
        );
    }
}
