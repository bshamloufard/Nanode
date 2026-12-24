//! The firewall rules the daemon adds before anything of the agent's runs
//! (`docs/contracts/sandbox-provider.md`, Network policy). Two settings ask
//! for them; the provider's adapter sets both when it starts the daemon,
//! and the local provider neither:
//!
//! - `NANODE_FIREWALL=metadata`, where the provider cannot block the cloud
//!   metadata addresses (`blocks_metadata` is false): every outgoing packet
//!   to them is refused, for every user, root included.
//! - `NANODE_FIREWALL_CLOSED_PORTS`, the TCP ports where the provider's own
//!   services listen inside the machine (Daytona's toolbox and its
//!   neighbours, which take commands from anyone who reaches them): every
//!   connection the agent's user makes to them is refused, on every
//!   address (loopback, the machine's own addresses, IPv4 and IPv6) and
//!   from every process of that user (the harness, terminals, the browser,
//!   the desktop). Root and the provider's own user still reach them: the
//!   adapter drives the machine through them.
//!
//! If the daemon cannot add the rules asked for and read them back, the
//! agent does not run. While it runs, the daemon reads them again every
//! [`RECHECK_EVERY`] (a root process that reloads the machine's firewall
//! removes them); when they are gone it adds them once more, and when
//! they are still not there it stops the harness and the terminals as if
//! they had never been added, with the same notice. The ports rule cannot
//! hold against an agent that runs as root (`NANODE_ALLOW_ROOT_AGENT=1`):
//! root can remove any rule. The daemon then says so in a notice instead
//! of pretending, and does not read the rules again.
//!
//! The rules live in a table of Nanode's own, `inet nanode`, replaced as a
//! whole in one `nft` transaction: a restarted daemon or a resumed machine
//! leaves one set, and nothing else in the machine's firewall is touched.
//! The chain sits at the `raw` priority, before any address translation of
//! outgoing packets, so it sees the address the caller asked for. Callers
//! are refused at once (TCP reset, else an ICMP error), not left to time
//! out. The agent cannot change them: its processes have no capabilities
//! and cannot gain any (`users.rs`).

mod rules;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use crate::process::{self, Capture, Failure, Stdout};
use crate::users::Resolution;

pub use rules::{ClosedPorts, Plan, ruleset, verify};
use rules::{TABLE, join_ports};

/// The setting's name, for messages.
pub const SETTING: &str = "NANODE_FIREWALL";

/// The setting that names the TCP ports closed to the agent's user: port
/// numbers separated by commas, such as `2280,22222`. Unset or empty: none.
pub const CLOSED_PORTS_SETTING: &str = "NANODE_FIREWALL_CLOSED_PORTS";

/// The most ports [`CLOSED_PORTS_SETTING`] may name.
const MAX_CLOSED_PORTS: usize = 64;

/// The cloud metadata addresses, IPv4. Single addresses, not the whole
/// link-local range: on several clouds the resolver and the gateway live in
/// it. AWS, GCP, Azure (its instance metadata), DigitalOcean, Oracle and
/// OpenStack: 169.254.169.254. AWS ECS task metadata and credentials:
/// 169.254.170.2. AWS EKS Pod Identity credentials: 169.254.170.23.
/// Alibaba Cloud: 100.100.100.200.
///
/// Azure's 168.63.129.16 is left alone: it is the default DNS resolver and
/// DHCP server of Azure machines and Microsoft asks that it stay reachable.
pub const METADATA_V4: [&str; 4] = [
    "169.254.169.254",
    "169.254.170.2",
    "169.254.170.23",
    "100.100.100.200",
];

/// The cloud metadata addresses, IPv6. AWS instance metadata:
/// fd00:ec2::254. AWS EKS Pod Identity: fd00:ec2::23. GCP (IPv6-only
/// machines): fd20:ce::254. Oracle (IPv6-only interfaces):
/// fd00:c1::a9fe:a9fe.
pub const METADATA_V6: [&str; 4] = [
    "fd00:ec2::254",
    "fd00:ec2::23",
    "fd20:ce::254",
    "fd00:c1::a9fe:a9fe",
];

/// Where `nft` is looked for: root-owned system directories only, as for
/// the desktop's programs.
const SYSTEM_PATH: [&str; 6] = [
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
];

/// How long one run of `nft` may take.
const NFT_TIMEOUT: Duration = Duration::from_secs(20);

/// The most `nft` may print: the daemon's one table as JSON is a few KiB.
const MAX_LISTING: usize = 16 * 1024 * 1024;

/// What `NANODE_FIREWALL` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Unset, empty or `off`: no rules.
    Off,
    /// `metadata`: block the metadata addresses.
    Metadata,
}

impl Mode {
    /// Reads the setting. Any value but the known ones is an error.
    pub fn parse(value: Option<&str>) -> Result<Self, String> {
        match value {
            None | Some("" | "off") => Ok(Self::Off),
            Some("metadata") => Ok(Self::Metadata),
            Some(other) => Err(format!(
                "{SETTING} is {other:?}; it must be \"metadata\" or \"off\""
            )),
        }
    }
}

/// Reads [`CLOSED_PORTS_SETTING`]: the ports, sorted, each once. Anything
/// but port numbers from 1 to 65535 separated by commas is an error, so a
/// mistyped list never closes fewer ports than meant.
pub fn parse_closed_ports(value: Option<&str>) -> Result<Vec<u16>, String> {
    let Some(value) = value.filter(|v| !v.is_empty()) else {
        return Ok(Vec::new());
    };
    let bad = || {
        format!(
            "{CLOSED_PORTS_SETTING} is {value:?}; it must be TCP port numbers from 1 to 65535 \
             separated by commas"
        )
    };
    let mut ports = Vec::new();
    for word in value.split(',') {
        if word.is_empty() || word.len() > 5 || !word.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        match word.parse::<u16>() {
            Ok(port) if port != 0 => ports.push(port),
            _ => return Err(bad()),
        }
    }
    ports.sort_unstable();
    ports.dedup();
    if ports.len() > MAX_CLOSED_PORTS {
        return Err(format!(
            "{CLOSED_PORTS_SETTING} names {} ports; at most {MAX_CLOSED_PORTS}",
            ports.len()
        ));
    }
    Ok(ports)
}

/// Who the agent's processes run as, for the ports rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    /// A user other than root, by uid.
    User(u32),
    /// Root (`NANODE_ALLOW_ROOT_AGENT=1`): no rule holds against it.
    Root,
    /// Nobody: the agent cannot run on this machine at all.
    Absent,
}

impl Agent {
    /// The agent as [`crate::users::resolve`] decided it.
    pub fn of(users: &Resolution) -> Self {
        match users {
            Resolution::Switch(user) => Self::User(user.uid),
            // Not root (or the resolution would have been one of the others):
            // children run as the daemon's own user.
            Resolution::Same => match nix::unistd::Uid::effective().as_raw() {
                0 => Self::Root,
                uid => Self::User(uid),
            },
            Resolution::SameWithWarning(_) => Self::Root,
            Resolution::Fatal(_) => Self::Absent,
        }
    }
}

/// Adds the rules of `plan` with `nft` at `nft` and reads them back.
pub async fn apply(nft: &Path, plan: &Plan) -> Result<(), String> {
    run(nft, &["-f", "-"], Some(&ruleset(plan))).await?;
    let listed = run(nft, &["-j", "list", "table", "inet", TABLE], None).await?;
    verify(&listed, plan)
}

/// Runs `nft` with a cleared environment; its standard output, or why it
/// failed.
async fn run(nft: &Path, args: &[&str], input: Option<&str>) -> Result<String, String> {
    let shown = format!("{} {}", nft.display(), args.join(" "));
    let mut command = tokio::process::Command::new(nft);
    command.args(args).env_clear().current_dir("/");
    let how = Capture {
        limit: NFT_TIMEOUT,
        // Rules `nft` did not read to their end are missing when they are
        // read back.
        input: input.map(str::as_bytes),
        stdout: Stdout::Keep(MAX_LISTING),
    };
    let output = process::capture(&mut command, how).await.map_err(|e| match e {
        Failure::Start(e) => format!("{shown} could not be started: {e}"),
        Failure::TimedOut(limit) => format!("{shown} did not finish in {} s", limit.as_secs()),
        Failure::Io(e) => format!("{shown}: {e}"),
    })?;
    if !output.ok() {
        let stderr: String = output.stderr.split_whitespace().collect::<Vec<_>>().join(" ");
        let stderr: String = stderr.chars().take(400).collect();
        return Err(format!("{shown} failed ({}): {stderr}", output.status));
    }
    Ok(output.text())
}

/// The first executable `nft` in [`SYSTEM_PATH`].
pub fn find_nft() -> Option<PathBuf> {
    SYSTEM_PATH
        .iter()
        .map(|dir| Path::new(dir).join("nft"))
        .find(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

/// How often the rules are read again while the daemon runs.
pub const RECHECK_EVERY: Duration = Duration::from_secs(30);

/// What happened at start.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// The rules asked for are not in place: the agent must not run. The
    /// reason, for the owner's notice.
    pub problem: Option<String>,
    /// The agent runs, but a rule asked for cannot hold against it: for a
    /// warning notice.
    pub warning: Option<String>,
    /// The rules are in place and hold against the agent: read them again
    /// on this timer while the daemon runs ([`watch`]).
    pub watch: Option<Watch>,
}

/// Rules that are in place, to be read again on a timer: a root process
/// that reloads the machine's firewall later (a stock `nftables.service`
/// starts with `flush ruleset`) removes Nanode's table with them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Watch {
    pub nft: PathBuf,
    pub plan: Plan,
    pub every: Duration,
}

/// Reads the rules back; when they are not all there, adds them once more
/// and reads them again. `Ok(true)`: they were gone and are back.
pub async fn recheck(nft: &Path, plan: &Plan) -> Result<bool, String> {
    let read = match run(nft, &["-j", "list", "table", "inet", TABLE], None).await {
        Ok(listed) => verify(&listed, plan),
        Err(e) => Err(e),
    };
    let Err(gone) = read else {
        return Ok(false);
    };
    tracing::warn!(error = %gone, "firewall: the rules are not all in place; adding them again");
    match apply(nft, plan).await {
        Ok(()) => Ok(true),
        Err(again) => Err(format!("{gone}; adding them again: {again}")),
    }
}

/// Reads the rules again every `watch.every`. When they are gone and
/// cannot be put back, calls `lost` once with the message the daemon gives
/// at start when they cannot be added, and stops.
pub async fn watch(watch: Watch, lost: impl FnOnce(String)) {
    let start = tokio::time::Instant::now() + watch.every;
    let mut ticks = tokio::time::interval_at(start, watch.every);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        match recheck(&watch.nft, &watch.plan).await {
            Ok(false) => {}
            Ok(true) => tracing::warn!("firewall: the rules were gone and are back in place"),
            Err(e) => {
                let message = not_in_place(&format!(
                    "{}: the rules were gone and could not be added again: {e}",
                    asked(&watch.plan)
                ));
                tracing::error!(%message);
                lost(message);
                return;
            }
        }
    }
}

/// What the daemon does at start with the two settings' values, for an
/// agent that runs as `agent`.
pub async fn at_start(setting: Option<&str>, closed_ports: Option<&str>, agent: Agent) -> Report {
    at_start_with(setting, closed_ports, agent, find_nft()).await
}

/// [`at_start`] with `nft` given (tests give a stand-in).
pub async fn at_start_with(
    setting: Option<&str>,
    closed_ports: Option<&str>,
    agent: Agent,
    nft: Option<PathBuf>,
) -> Report {
    let mode = Mode::parse(setting);
    let ports = parse_closed_ports(closed_ports);
    let (mode, ports) = match (mode, ports) {
        (Ok(mode), Ok(ports)) => (mode, ports),
        (mode, ports) => {
            let errors: Vec<String> = [mode.err(), ports.err()].into_iter().flatten().collect();
            return refused(&errors.join("; "));
        }
    };
    let mut report = Report::default();
    let closed = match agent {
        _ if ports.is_empty() => None,
        Agent::User(uid) => Some(ClosedPorts { uid, ports }),
        Agent::Root => {
            let message = format!(
                "the agent's processes run as root (NANODE_ALLOW_ROOT_AGENT=1), so the provider's own \
                 ports ({}) that {CLOSED_PORTS_SETTING} closes to the agent are not closed to it: root \
                 can reach them and remove any firewall rule",
                join_ports(&ports, ",")
            );
            tracing::error!(%message, "firewall");
            report.warning = Some(message);
            None
        }
        Agent::Absent => {
            tracing::info!("no agent can run on this machine; the ports rule has no user to apply to");
            None
        }
    };
    let plan = Plan {
        metadata: mode == Mode::Metadata,
        closed,
    };
    if plan.is_empty() {
        if report.warning.is_none() {
            tracing::info!(
                "{SETTING} and {CLOSED_PORTS_SETTING} ask for nothing: no firewall rules are added"
            );
        }
        return report;
    }
    let result = match nft {
        Some(nft) => apply(&nft, &plan).await.map(|()| nft),
        None => Err(format!("there is no nft in {}", SYSTEM_PATH.join(", "))),
    };
    match result {
        Ok(nft) => {
            tracing::info!(
                v4 = %if plan.metadata { METADATA_V4.join(",") } else { String::new() },
                v6 = %if plan.metadata { METADATA_V6.join(",") } else { String::new() },
                closed_ports = %plan.closed.as_ref().map(|c| join_ports(&c.ports, ",")).unwrap_or_default(),
                "firewall: {} refused",
                plan.describe()
            );
            // Against a root agent the rules are a warning only, as at start.
            if matches!(agent, Agent::User(_)) {
                report.watch = Some(Watch {
                    nft,
                    plan,
                    every: RECHECK_EVERY,
                });
            }
            report
        }
        Err(e) => refused(&format!(
            "{}: the rules could not be added and checked: {e}",
            asked(&plan)
        )),
    }
}

/// The settings that asked for `plan`, for messages.
fn asked(plan: &Plan) -> String {
    let mut parts = Vec::new();
    if plan.metadata {
        parts.push(format!("{SETTING}=metadata"));
    }
    if let Some(closed) = &plan.closed {
        parts.push(format!(
            "{CLOSED_PORTS_SETTING}={}",
            join_ports(&closed.ports, ",")
        ));
    }
    parts.join(" ")
}

/// The owner's notice for rules that are not in place.
fn not_in_place(problem: &str) -> String {
    format!(
        "The firewall that keeps the agent from the cloud metadata addresses and the provider's own \
         ports is not in place ({problem})"
    )
}

/// The report for rules that are not in place.
fn refused(problem: &str) -> Report {
    let message = not_in_place(problem);
    tracing::error!(%message);
    Report {
        problem: Some(message),
        warning: None,
        watch: None,
    }
}

/// `nanoded firewall`: adds the rules as the daemon does with
/// `NANODE_FIREWALL=metadata` and, when `NANODE_FIREWALL_CLOSED_PORTS` is
/// set, closes those ports to the agent user found as the daemon finds it.
/// Checks them. For the image's checks.
pub fn command() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("nanoded firewall: {e}");
            return ExitCode::FAILURE;
        }
    };
    let plan = match command_plan() {
        Ok(plan) => plan,
        Err(e) => {
            eprintln!("nanoded firewall: {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(async {
        match find_nft() {
            Some(nft) => apply(&nft, &plan).await,
            None => Err(format!("there is no nft in {}", SYSTEM_PATH.join(", "))),
        }
    });
    match result {
        Ok(()) => {
            match &plan.closed {
                Some(c) => println!(
                    "the cloud metadata addresses are refused, and TCP ports {} to uid {}",
                    join_ports(&c.ports, ","),
                    c.uid
                ),
                None => println!("the cloud metadata addresses are refused"),
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("nanoded firewall: the rules could not be added and checked: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The plan of `nanoded firewall`: the metadata rules, and the ports rule
/// for the agent user when ports are named. Ports with no agent user to
/// close them to are an error.
fn command_plan() -> Result<Plan, String> {
    let ports = parse_closed_ports(std::env::var(CLOSED_PORTS_SETTING).ok().as_deref())?;
    let closed = if ports.is_empty() {
        None
    } else {
        let users = crate::users::resolve(
            crate::users::is_root(),
            std::env::var("NANODE_AGENT_USER").ok().as_deref(),
            Path::new(crate::users::AGENT_USER_FILE),
            std::env::var("NANODE_ALLOW_ROOT_AGENT").is_ok_and(|v| v == "1"),
        );
        match Agent::of(&users) {
            Agent::User(uid) => Some(ClosedPorts { uid, ports }),
            Agent::Root => {
                return Err("the agent would run as root; no rule can close ports to it".to_owned());
            }
            Agent::Absent => {
                return Err(format!(
                    "there is no agent user to close the ports to ({users:?})"
                ));
            }
        }
    };
    Ok(Plan {
        metadata: true,
        closed,
    })
}

#[cfg(test)]
mod tests;
