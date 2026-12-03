//! Configuration of the Daytona adapter, from the environment or built by
//! hand (tests point it at the fake).

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;
use url::Url;

use crate::{DAEMON_PATH, ProviderError, Rates, ResourcePool, ResourceRates, SizeClass};

/// Daytona v0's public API. Only a default: `DAYTONA_API_URL` overrides it.
pub const DEFAULT_API_URL: &str = "https://app.daytona.io/api";

/// Deadlines of the adapter's operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deadlines {
    /// One HTTP request, and the whole of a call that makes one request.
    pub request: Duration,
    /// `create`, until the sandbox is `started`.
    pub create: Duration,
    /// `pause`, `resume`, `destroy` and the stop hook, each until done.
    pub lifecycle: Duration,
    /// Added to an `exec`'s own timeout for the HTTP round trip.
    pub exec_margin: Duration,
}

impl Default for Deadlines {
    fn default() -> Self {
        Self {
            request: Duration::from_secs(30),
            create: Duration::from_secs(300),
            lifecycle: Duration::from_secs(180),
            exec_margin: Duration::from_secs(30),
        }
    }
}

/// Everything the Daytona adapter needs. It holds no per-machine state.
#[derive(Clone)]
pub struct DaytonaConfig {
    /// Base of the main API, ending in `/api` (`DAYTONA_API_URL`).
    pub api_url: Url,
    /// Bearer key (`DAYTONA_API_KEY`). Never logged.
    pub api_key: String,
    /// Sent as `X-Daytona-Organization-ID` when set (`DAYTONA_ORGANIZATION_ID`).
    pub organization_id: Option<String>,
    /// Region used when a spec names none (`DAYTONA_TARGET`).
    pub target: Option<String>,
    /// Image handle → size name → snapshot name (`DAYTONA_SNAPSHOTS`, JSON).
    /// Sizing comes from the snapshot on Daytona.
    pub snapshots: BTreeMap<String, BTreeMap<String, String>>,
    /// The size classes on offer (`DAYTONA_SIZES`, JSON object of
    /// `{name: {vcpus, memory_mib, disk_gib}}`).
    pub sizes: Vec<SizeClass>,
    /// The sandbox's OS user (`DAYTONA_AGENT_USER`): sent as `user` at
    /// create, owner of the boot file, and the user the daemon runs as.
    pub agent_user: String,
    /// Where the daemon binary is inside the image (`DAYTONA_DAEMON_PATH`).
    pub daemon_path: String,
    /// Per-call deadlines.
    pub deadlines: Deadlines,
    /// Base interval between state polls; each wait is jittered by ±20%
    /// (`DAYTONA_POLL_INTERVAL_MS`).
    pub poll_interval: Duration,
    /// Prices for metering.
    pub rates: Rates,
    /// The organisation's resource pool (`DAYTONA_POOL`, JSON
    /// `{vcpus, memory_mib, disk_gib}`); tier 1 by default.
    pub pool: Option<ResourcePool>,
}

impl std::fmt::Debug for DaytonaConfig {
    // The key is a credential and must not reach a log through `{:?}`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaytonaConfig")
            .field("api_url", &self.api_url.as_str())
            .field("api_key", &"[redacted]")
            .field("organization_id", &self.organization_id)
            .field("target", &self.target)
            .field("snapshots", &self.snapshots)
            .field("sizes", &self.sizes)
            .field("agent_user", &self.agent_user)
            .field("daemon_path", &self.daemon_path)
            .field("deadlines", &self.deadlines)
            .field("poll_interval", &self.poll_interval)
            .finish_non_exhaustive()
    }
}

/// Daytona's published prices (docs/research/daytona.md §8), in
/// micro-dollars per hour. A paused or stopped VM pays for disk only.
pub fn default_rates() -> Rates {
    let disk_only = ResourceRates {
        vcpu_hour_usd_micros: 0,
        memory_gib_hour_usd_micros: 0,
        disk_gib_hour_usd_micros: 108,
    };
    Rates {
        running: ResourceRates {
            vcpu_hour_usd_micros: 50_400,
            memory_gib_hour_usd_micros: 16_200,
            disk_gib_hour_usd_micros: 108,
        },
        paused: disk_only,
        stopped: disk_only,
    }
}

/// Tier 1's organisation pool: 10 vCPU, 10 GiB, 30 GiB disk. Daytona's
/// limits page also says 20 GiB of memory; the lower figure is used.
pub fn default_pool() -> ResourcePool {
    ResourcePool {
        vcpus: 10,
        memory_mib: 10 * 1024,
        disk_gib: 30,
    }
}

/// The sizes of Daytona's stock `daytona-vm-*` snapshots.
pub fn default_sizes() -> Vec<SizeClass> {
    vec![
        SizeClass {
            name: "small".into(),
            vcpus: 1,
            memory_mib: 1024,
            disk_gib: 3,
        },
        SizeClass {
            name: "medium".into(),
            vcpus: 2,
            memory_mib: 4096,
            disk_gib: 8,
        },
        SizeClass {
            name: "large".into(),
            vcpus: 4,
            memory_mib: 8192,
            disk_gib: 10,
        },
    ]
}

/// Image `default` mapped to Daytona's stock VM snapshots, one per size.
pub fn default_snapshots() -> BTreeMap<String, BTreeMap<String, String>> {
    let sizes = ["small", "medium", "large"]
        .into_iter()
        .map(|s| (s.to_owned(), format!("daytona-vm-{s}")))
        .collect();
    BTreeMap::from([("default".to_owned(), sizes)])
}

#[derive(Deserialize)]
struct SizeJson {
    vcpus: u32,
    memory_mib: u32,
    disk_gib: u32,
}

#[derive(Deserialize)]
struct PoolJson {
    vcpus: u32,
    memory_mib: u64,
    disk_gib: u32,
}

impl DaytonaConfig {
    /// A configuration with every default, for the given API and key.
    pub fn new(api_url: Url, api_key: impl Into<String>) -> Self {
        Self {
            api_url,
            api_key: api_key.into(),
            organization_id: None,
            target: None,
            snapshots: default_snapshots(),
            sizes: default_sizes(),
            agent_user: "daytona".into(),
            daemon_path: DAEMON_PATH.into(),
            deadlines: Deadlines::default(),
            poll_interval: Duration::from_millis(1000),
            rates: default_rates(),
            pool: Some(default_pool()),
        }
    }

    /// Reads the configuration from the process environment.
    pub fn from_env() -> Result<Self, ProviderError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Reads the configuration through `lookup`, so tests need not touch
    /// the process environment.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ProviderError> {
        let get = |name: &str| {
            lookup(name)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let api_url = get("DAYTONA_API_URL").unwrap_or_else(|| DEFAULT_API_URL.to_owned());
        let api_url = Url::parse(&api_url)
            .map_err(|e| ProviderError::fatal(format!("DAYTONA_API_URL is not a URL: {e}")))?;
        let api_key =
            get("DAYTONA_API_KEY").ok_or_else(|| ProviderError::fatal("DAYTONA_API_KEY is not set"))?;
        let mut config = Self::new(api_url, api_key);
        config.organization_id = get("DAYTONA_ORGANIZATION_ID");
        config.target = get("DAYTONA_TARGET");
        if let Some(json) = get("DAYTONA_SNAPSHOTS") {
            config.snapshots = serde_json::from_str(&json).map_err(|e| {
                ProviderError::fatal(format!(
                    "DAYTONA_SNAPSHOTS must be a JSON object {{image: {{size: snapshot}}}}: {e}"
                ))
            })?;
        }
        if let Some(json) = get("DAYTONA_SIZES") {
            let sizes: BTreeMap<String, SizeJson> = serde_json::from_str(&json).map_err(|e| {
                ProviderError::fatal(format!(
                    "DAYTONA_SIZES must be a JSON object {{name: {{vcpus, memory_mib, disk_gib}}}}: {e}"
                ))
            })?;
            config.sizes = sizes
                .into_iter()
                .map(|(name, s)| SizeClass {
                    name,
                    vcpus: s.vcpus,
                    memory_mib: s.memory_mib,
                    disk_gib: s.disk_gib,
                })
                .collect();
        }
        if let Some(json) = get("DAYTONA_POOL") {
            let p: PoolJson = serde_json::from_str(&json).map_err(|e| {
                ProviderError::fatal(format!(
                    "DAYTONA_POOL must be {{vcpus, memory_mib, disk_gib}}: {e}"
                ))
            })?;
            config.pool = Some(ResourcePool {
                vcpus: p.vcpus,
                memory_mib: p.memory_mib,
                disk_gib: p.disk_gib,
            });
        }
        if let Some(user) = get("DAYTONA_AGENT_USER") {
            config.agent_user = user;
        }
        if let Some(path) = get("DAYTONA_DAEMON_PATH") {
            config.daemon_path = path;
        }
        let secs = |name: &str, default: Duration| -> Result<Duration, ProviderError> {
            match get(name) {
                None => Ok(default),
                Some(v) => v
                    .parse::<u64>()
                    .map(Duration::from_secs)
                    .map_err(|_| ProviderError::fatal(format!("{name} must be a whole number of seconds"))),
            }
        };
        let d = Deadlines::default();
        config.deadlines = Deadlines {
            request: secs("DAYTONA_REQUEST_TIMEOUT_SECS", d.request)?,
            create: secs("DAYTONA_CREATE_TIMEOUT_SECS", d.create)?,
            lifecycle: secs("DAYTONA_LIFECYCLE_TIMEOUT_SECS", d.lifecycle)?,
            exec_margin: d.exec_margin,
        };
        if let Some(ms) = get("DAYTONA_POLL_INTERVAL_MS") {
            let ms: u64 = ms
                .parse()
                .map_err(|_| ProviderError::fatal("DAYTONA_POLL_INTERVAL_MS must be a whole number"))?;
            config.poll_interval = Duration::from_millis(ms.max(1));
        }
        config.validate()?;
        Ok(config)
    }

    /// Checks that every snapshot mapping names a configured size.
    pub fn validate(&self) -> Result<(), ProviderError> {
        if self.agent_user.is_empty() {
            return Err(ProviderError::fatal("the agent user must not be empty"));
        }
        for (image, sizes) in &self.snapshots {
            for size in sizes.keys() {
                if !self.sizes.iter().any(|s| &s.name == size) {
                    return Err(ProviderError::fatal(format!(
                        "snapshot mapping for image {image:?} names size {size:?}, which is not a configured size"
                    )));
                }
            }
        }
        Ok(())
    }

    /// The snapshot for an image and size, if configured.
    pub fn snapshot_for(&self, image: &str, size: &str) -> Option<&str> {
        self.snapshots.get(image)?.get(size).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> =
            vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn defaults_need_only_a_key() {
        let c = DaytonaConfig::from_lookup(lookup(&[("DAYTONA_API_KEY", "nanode-dummy-key")])).unwrap();
        assert_eq!(c.api_url.as_str(), DEFAULT_API_URL);
        assert_eq!(c.snapshot_for("default", "medium"), Some("daytona-vm-medium"));
        assert_eq!(c.daemon_path, DAEMON_PATH);
        assert!(!format!("{c:?}").contains("nanode-dummy-key"));
    }

    #[test]
    fn missing_key_is_refused() {
        assert!(DaytonaConfig::from_lookup(lookup(&[])).is_err());
    }

    #[test]
    fn snapshots_and_sizes_parse() {
        let c = DaytonaConfig::from_lookup(lookup(&[
            ("DAYTONA_API_KEY", "nanode-dummy-key"),
            ("DAYTONA_API_URL", "http://127.0.0.1:9/api"),
            ("DAYTONA_SNAPSHOTS", r#"{"nanode":{"m":"nanode-vm-v3"}}"#),
            (
                "DAYTONA_SIZES",
                r#"{"m":{"vcpus":2,"memory_mib":4096,"disk_gib":8}}"#,
            ),
            ("DAYTONA_POLL_INTERVAL_MS", "50"),
            ("DAYTONA_TARGET", "eu"),
        ]))
        .unwrap();
        assert_eq!(c.snapshot_for("nanode", "m"), Some("nanode-vm-v3"));
        assert_eq!(c.sizes.len(), 1);
        assert_eq!(c.poll_interval, Duration::from_millis(50));
        assert_eq!(c.target.as_deref(), Some("eu"));
    }

    #[test]
    fn a_mapping_to_an_unknown_size_is_refused() {
        let r = DaytonaConfig::from_lookup(lookup(&[
            ("DAYTONA_API_KEY", "nanode-dummy-key"),
            ("DAYTONA_SNAPSHOTS", r#"{"nanode":{"huge":"x"}}"#),
        ]));
        assert!(r.is_err());
    }
}
