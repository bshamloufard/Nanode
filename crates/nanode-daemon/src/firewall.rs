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

use std::net::IpAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::time::Duration;

use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::users::Resolution;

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

/// Nanode's table (family `inet`) and its one chain.
const TABLE: &str = "nanode";
const CHAIN: &str = "output";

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

/// The ports closed to one user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosedPorts {
    pub uid: u32,
    pub ports: Vec<u16>,
}

/// The rules to add.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Refuse the cloud metadata addresses to everyone.
    pub metadata: bool,
    /// Refuse connections to these ports to this user.
    pub closed: Option<ClosedPorts>,
}

impl Plan {
    fn is_empty(&self) -> bool {
        !self.metadata && self.closed.is_none()
    }

    /// What the rules keep the agent from, for messages.
    fn describe(&self) -> String {
        let mut parts = Vec::new();
        if self.metadata {
            parts.push("the cloud metadata addresses".to_owned());
        }
        if let Some(closed) = &self.closed {
            parts.push(format!(
                "the provider's own ports ({})",
                join_ports(&closed.ports, ",")
            ));
        }
        parts.join(" and ")
    }
}

fn join_ports(ports: &[u16], sep: &str) -> String {
    ports.iter().map(u16::to_string).collect::<Vec<_>>().join(sep)
}

/// The `nft` script that replaces Nanode's table with the rules of `plan`.
/// Creating the table first makes the `delete` succeed on a first run; the
/// whole script is one transaction, so there is no moment without the
/// rules.
pub fn ruleset(plan: &Plan) -> String {
    let mut rules = String::new();
    if plan.metadata {
        let v4 = METADATA_V4.join(", ");
        let v6 = METADATA_V6.join(", ");
        rules.push_str(&format!(
            "\t\tip daddr {{ {v4} }} meta l4proto tcp reject with tcp reset\n\
             \t\tip daddr {{ {v4} }} reject with icmpx admin-prohibited\n\
             \t\tip6 daddr {{ {v6} }} meta l4proto tcp reject with tcp reset\n\
             \t\tip6 daddr {{ {v6} }} reject with icmpx admin-prohibited\n"
        ));
    }
    if let Some(closed) = &plan.closed {
        // Any address: loopback, the machine's own, IPv4-mapped IPv6 alike.
        rules.push_str(&format!(
            "\t\tmeta skuid {} tcp dport {{ {} }} reject with tcp reset\n",
            closed.uid,
            join_ports(&closed.ports, ", ")
        ));
    }
    format!(
        "table inet {TABLE}\n\
         delete table inet {TABLE}\n\
         table inet {TABLE} {{\n\
         \tchain {CHAIN} {{\n\
         \t\ttype filter hook output priority raw; policy accept;\n\
         {rules}\
         \t}}\n\
         }}\n"
    )
}

/// Checks the table as `nft -j list table inet nanode` prints it against
/// `plan`: one chain on the output hook that accepts by default, every rule
/// ending in a reject; with `metadata`, each metadata address refused for
/// every protocol by a rule that tests nothing but the destination; with
/// closed ports, each port refused to the user by a rule that tests nothing
/// but that user and the TCP destination port.
pub fn verify(listed: &str, plan: &Plan) -> Result<(), String> {
    let json: Value =
        serde_json::from_str(listed).map_err(|e| format!("the rules read back are not JSON: {e}"))?;
    let items = json["nftables"]
        .as_array()
        .ok_or("the rules read back hold no \"nftables\" list")?;
    let ours = |o: &Value, key: &str| o["family"] == "inet" && o[key] == TABLE;
    if !items.iter().any(|i| ours(&i["table"], "name")) {
        return Err(format!("the table inet {TABLE} is not there"));
    }
    let chains: Vec<&Value> = items
        .iter()
        .map(|i| &i["chain"])
        .filter(|c| ours(c, "table"))
        .collect();
    match chains.as_slice() {
        [c] if c["name"] == CHAIN
            && c["type"] == "filter"
            && c["hook"] == "output"
            && c["policy"] == "accept" => {}
        _ => {
            return Err(format!(
                "the table inet {TABLE} does not hold just its output chain"
            ));
        }
    }
    let mut refused: Vec<IpAddr> = Vec::new();
    let mut closed: Vec<u16> = Vec::new();
    for rule in items.iter().map(|i| &i["rule"]).filter(|r| ours(r, "table")) {
        let exprs = rule["expr"].as_array().map(Vec::as_slice).unwrap_or_default();
        let Some((last, tests)) = exprs.split_last() else {
            return Err("a rule with no statements".to_owned());
        };
        if last.get("reject").is_none() || tests.iter().any(|t| t.get("match").is_none()) {
            return Err(format!("a rule that does not end in a reject: {rule}"));
        }
        match tests {
            [only] => refused.extend(destinations(&only["match"])),
            [first, second] => {
                if let Some(want) = &plan.closed
                    && owner(&first["match"]) == Some(want.uid)
                {
                    closed.extend(tcp_ports(&second["match"]));
                }
            }
            _ => {}
        }
    }
    let mut missing: Vec<String> = Vec::new();
    if plan.metadata {
        missing.extend(
            METADATA_V4
                .iter()
                .chain(METADATA_V6.iter())
                .filter(|a| !a.parse::<IpAddr>().is_ok_and(|a| refused.contains(&a)))
                .map(|a| (*a).to_owned()),
        );
    }
    if let Some(want) = &plan.closed {
        missing.extend(
            want.ports
                .iter()
                .filter(|p| !closed.contains(p))
                .map(|p| format!("TCP port {p} to uid {}", want.uid)),
        );
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!("no rule refuses {}", missing.join(", ")))
    }
}

/// The addresses a `match` on the destination address names, in the
/// family it tests (an IPv4 address in an `ip6` test does not count).
fn destinations(m: &Value) -> Vec<IpAddr> {
    let payload = &m["left"]["payload"];
    let v4 = match (payload["protocol"].as_str(), payload["field"].as_str()) {
        (Some("ip"), Some("daddr")) => true,
        (Some("ip6"), Some("daddr")) => false,
        _ => return Vec::new(),
    };
    if m["op"] != "==" {
        return Vec::new();
    }
    values(&m["right"])
        .into_iter()
        .filter_map(|v| v.as_str()?.parse::<IpAddr>().ok())
        .filter(|a| a.is_ipv4() == v4)
        .collect()
}

/// The uid a `match` on the socket's owner names.
fn owner(m: &Value) -> Option<u32> {
    if m["op"] != "==" || m["left"]["meta"]["key"] != "skuid" {
        return None;
    }
    m["right"].as_u64().and_then(|uid| u32::try_from(uid).ok())
}

/// The ports a `match` on the TCP destination port names.
fn tcp_ports(m: &Value) -> Vec<u16> {
    let payload = &m["left"]["payload"];
    if m["op"] != "==" || payload["protocol"] != "tcp" || payload["field"] != "dport" {
        return Vec::new();
    }
    values(&m["right"])
        .into_iter()
        .filter_map(|v| u16::try_from(v.as_u64()?).ok())
        .collect()
}

/// The values on the right of a `match`: a set's members, or the one value.
fn values(right: &Value) -> Vec<&Value> {
    match right["set"].as_array() {
        Some(set) => set.iter().collect(),
        None => vec![right],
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
    let mut child = tokio::process::Command::new(nft)
        .args(args)
        .env_clear()
        .current_dir("/")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("{shown} could not be started: {e}"))?;
    // A program that exits without reading all of its input breaks the
    // pipe: its own exit status and message say more than that, so they
    // are waited for first.
    let mut written = Ok(());
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        written = stdin.write_all(text.as_bytes()).await;
    }
    let output = tokio::time::timeout(NFT_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| format!("{shown} did not finish in {} s", NFT_TIMEOUT.as_secs()))?
        .map_err(|e| format!("{shown}: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr: String = stderr.split_whitespace().collect::<Vec<_>>().join(" ");
        let stderr: String = stderr.chars().take(400).collect();
        return Err(format!("{shown} failed ({}): {stderr}", output.status));
    }
    written.map_err(|e| format!("{shown}: writing the rules: {e}"))?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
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
mod tests {
    use super::*;

    /// What `nft -j list table inet nanode` printed (nftables 1.0.9) after
    /// [`ruleset`] with the metadata rules only was applied in a network
    /// namespace of its own.
    const LISTED: &str = r#"{"nftables": [{"metainfo": {"version": "1.0.9", "release_name": "Old Doc Yak #3", "json_schema_version": 1}}, {"table": {"family": "inet", "name": "nanode", "handle": 2}}, {"chain": {"family": "inet", "table": "nanode", "name": "output", "handle": 1, "type": "filter", "hook": "output", "prio": -300, "policy": "accept"}}, {"rule": {"family": "inet", "table": "nanode", "chain": "output", "handle": 3, "expr": [{"match": {"op": "==", "left": {"payload": {"protocol": "ip", "field": "daddr"}}, "right": {"set": ["100.100.100.200", "169.254.169.254", "169.254.170.2", "169.254.170.23"]}}}, {"match": {"op": "==", "left": {"meta": {"key": "l4proto"}}, "right": "tcp"}}, {"reject": {"type": "tcp reset"}}]}}, {"rule": {"family": "inet", "table": "nanode", "chain": "output", "handle": 5, "expr": [{"match": {"op": "==", "left": {"payload": {"protocol": "ip", "field": "daddr"}}, "right": {"set": ["100.100.100.200", "169.254.169.254", "169.254.170.2", "169.254.170.23"]}}}, {"reject": {"type": "icmpx", "expr": "admin-prohibited"}}]}}, {"rule": {"family": "inet", "table": "nanode", "chain": "output", "handle": 7, "expr": [{"match": {"op": "==", "left": {"payload": {"protocol": "ip6", "field": "daddr"}}, "right": {"set": ["fd00:c1::a9fe:a9fe", "fd00:ec2::23", "fd00:ec2::254", "fd20:ce::254"]}}}, {"match": {"op": "==", "left": {"meta": {"key": "l4proto"}}, "right": "tcp"}}, {"reject": {"type": "tcp reset"}}]}}, {"rule": {"family": "inet", "table": "nanode", "chain": "output", "handle": 9, "expr": [{"match": {"op": "==", "left": {"payload": {"protocol": "ip6", "field": "daddr"}}, "right": {"set": ["fd00:c1::a9fe:a9fe", "fd00:ec2::23", "fd00:ec2::254", "fd20:ce::254"]}}}, {"reject": {"type": "icmpx", "expr": "admin-prohibited"}}]}}]}"#;

    /// The ports rule as the same `nft` printed it, for uid 1001 and the
    /// Daytona adapter's ports.
    const PORTS_RULE: &str = r#"{"rule": {"family": "inet", "table": "nanode", "chain": "output", "handle": 11, "expr": [{"match": {"op": "==", "left": {"meta": {"key": "skuid"}}, "right": 1001}}, {"match": {"op": "==", "left": {"payload": {"protocol": "tcp", "field": "dport"}}, "right": {"set": [2280, 22220, 22222, 33333]}}}, {"reject": {"type": "tcp reset"}}]}}"#;

    /// [`LISTED`] with [`PORTS_RULE`] after its last rule.
    fn listed_with_ports() -> String {
        let end = LISTED.rfind("]}").expect("end of the list");
        format!("{}, {PORTS_RULE}]}}", &LISTED[..end])
    }

    fn metadata() -> Plan {
        Plan {
            metadata: true,
            closed: None,
        }
    }

    fn both() -> Plan {
        Plan {
            metadata: true,
            closed: Some(ClosedPorts {
                uid: 1001,
                ports: vec![2280, 22220, 22222, 33333],
            }),
        }
    }

    #[test]
    fn the_settings_are_read() {
        assert_eq!(Mode::parse(None), Ok(Mode::Off));
        assert_eq!(Mode::parse(Some("")), Ok(Mode::Off));
        assert_eq!(Mode::parse(Some("off")), Ok(Mode::Off));
        assert_eq!(Mode::parse(Some("metadata")), Ok(Mode::Metadata));
        for bad in ["on", "Metadata", "metadata ", "1"] {
            let err = Mode::parse(Some(bad)).unwrap_err();
            assert!(err.contains(SETTING) && err.contains(bad), "{err}");
        }
    }

    #[test]
    fn the_closed_ports_are_read() {
        assert_eq!(parse_closed_ports(None), Ok(vec![]));
        assert_eq!(parse_closed_ports(Some("")), Ok(vec![]));
        assert_eq!(parse_closed_ports(Some("2280")), Ok(vec![2280]));
        assert_eq!(
            parse_closed_ports(Some("33333,2280,22222,2280,22220")),
            Ok(vec![2280, 22220, 22222, 33333])
        );
        assert_eq!(parse_closed_ports(Some("1,65535")), Ok(vec![1, 65535]));
        for bad in [
            "0",
            "65536",
            "99999",
            "-1",
            "+2280",
            "2280,",
            ",2280",
            "2280,,22222",
            "2280 ,22222",
            " 2280",
            "2280;22222",
            "0x8e8",
            "port",
            "2280-2290",
            "000002280",
        ] {
            let err = parse_closed_ports(Some(bad)).unwrap_err();
            assert!(
                err.contains(CLOSED_PORTS_SETTING) && err.contains(bad),
                "{bad}: {err}"
            );
        }
        let many: Vec<String> = (1..=65).map(|p| p.to_string()).collect();
        assert!(parse_closed_ports(Some(&many.join(","))).is_err());
        let enough: Vec<String> = (1..=64).map(|p| p.to_string()).collect();
        assert_eq!(
            parse_closed_ports(Some(&enough.join(","))).map(|p| p.len()),
            Ok(64)
        );
    }

    #[test]
    fn the_agent_is_who_the_users_resolution_says() {
        let user = crate::users::AgentUser {
            name: "agent".into(),
            uid: 1001,
            gid: 1001,
            home: None,
        };
        assert_eq!(Agent::of(&Resolution::Switch(user)), Agent::User(1001));
        assert_eq!(
            Agent::of(&Resolution::SameWithWarning("root".into())),
            Agent::Root
        );
        assert_eq!(Agent::of(&Resolution::Fatal("no".into())), Agent::Absent);
        let me = nix::unistd::Uid::effective().as_raw();
        let same = Agent::of(&Resolution::Same);
        assert_eq!(same, if me == 0 { Agent::Root } else { Agent::User(me) });
    }

    #[test]
    fn the_ruleset_replaces_only_nanodes_table() {
        assert_eq!(
            ruleset(&metadata()),
            "table inet nanode\n\
             delete table inet nanode\n\
             table inet nanode {\n\
             \tchain output {\n\
             \t\ttype filter hook output priority raw; policy accept;\n\
             \t\tip daddr { 169.254.169.254, 169.254.170.2, 169.254.170.23, 100.100.100.200 } meta l4proto tcp reject with tcp reset\n\
             \t\tip daddr { 169.254.169.254, 169.254.170.2, 169.254.170.23, 100.100.100.200 } reject with icmpx admin-prohibited\n\
             \t\tip6 daddr { fd00:ec2::254, fd00:ec2::23, fd20:ce::254, fd00:c1::a9fe:a9fe } meta l4proto tcp reject with tcp reset\n\
             \t\tip6 daddr { fd00:ec2::254, fd00:ec2::23, fd20:ce::254, fd00:c1::a9fe:a9fe } reject with icmpx admin-prohibited\n\
             \t}\n\
             }\n"
        );
        // Not the whole link-local range: the resolver and gateway may be there.
        assert!(!ruleset(&metadata()).contains("169.254.0.0"));
    }

    #[test]
    fn the_ports_rule_names_the_agents_user_and_no_address() {
        // The metadata rules, then the ports rule.
        let end = "\t}\n}\n";
        let metadata_rules = ruleset(&metadata());
        let head = metadata_rules.strip_suffix(end).expect("the chain's end");
        assert_eq!(
            ruleset(&both()),
            format!(
                "{head}\t\tmeta skuid 1001 tcp dport {{ 2280, 22220, 22222, 33333 }} reject with tcp reset\n{end}"
            )
        );
        let only_ports = Plan {
            metadata: false,
            closed: Some(ClosedPorts {
                uid: 4242,
                ports: vec![2280],
            }),
        };
        assert_eq!(
            ruleset(&only_ports),
            "table inet nanode\n\
             delete table inet nanode\n\
             table inet nanode {\n\
             \tchain output {\n\
             \t\ttype filter hook output priority raw; policy accept;\n\
             \t\tmeta skuid 4242 tcp dport { 2280 } reject with tcp reset\n\
             \t}\n\
             }\n"
        );
    }

    #[test]
    fn what_nft_prints_after_the_ruleset_passes() {
        assert_eq!(verify(LISTED, &metadata()), Ok(()));
        assert_eq!(verify(&listed_with_ports(), &both()), Ok(()));
        assert_eq!(verify(&listed_with_ports(), &metadata()), Ok(()));
    }

    #[test]
    fn a_read_back_that_falls_short_is_refused() {
        let cases = [
            ("not JSON", "Error: nothing".to_owned()),
            ("no table", r#"{"nftables": []}"#.to_owned()),
            ("an address missing", LISTED.replace(r#", "169.254.170.2", "#, ", ")),
            // Without its catch-all rule, IPv6 is refused for TCP only.
            (
                "a family refused for TCP only",
                LISTED.replace(r#"{"reject": {"type": "icmpx", "expr": "admin-prohibited"}}]}}]}"#, r#"{"match": {"op": "==", "left": {"meta": {"key": "l4proto"}}, "right": "udp"}}, {"reject": {"type": "icmpx", "expr": "admin-prohibited"}}]}}]}"#),
            ),
            ("an accepting rule", LISTED.replace(r#"{"reject": {"type": "tcp reset"}}"#, r#"{"accept": null}"#)),
            ("a dropping policy", LISTED.replace(r#""policy": "accept""#, r#""policy": "drop""#)),
            ("another hook", LISTED.replace(r#""hook": "output""#, r#""hook": "input""#)),
            ("an IPv4 address in an IPv6 test", LISTED.replace(r#""protocol": "ip", "#, r#""protocol": "ip6", "#)),
        ];
        for (what, listed) in cases {
            assert_ne!(listed, LISTED, "{what}: the case changes nothing");
            assert!(verify(&listed, &metadata()).is_err(), "{what} passed");
        }
    }

    #[test]
    fn a_read_back_without_the_ports_rule_is_refused() {
        let full = listed_with_ports();
        let cases = [
            ("no ports rule", LISTED.to_owned()),
            ("a port missing", full.replace("[2280, 22220, 22222, 33333]", "[2280, 22220, 22222]")),
            ("another user", full.replace(r#""right": 1001"#, r#""right": 1002"#)),
            ("UDP, not TCP", full.replace(r#""protocol": "tcp", "field": "dport""#, r#""protocol": "udp", "field": "dport""#)),
            ("the source port", full.replace(r#""protocol": "tcp", "field": "dport""#, r#""protocol": "tcp", "field": "sport""#)),
            ("not equal", full.replace(r#""op": "==", "left": {"meta": {"key": "skuid"}}"#, r#""op": "!=", "left": {"meta": {"key": "skuid"}}"#)),
            ("an accepting rule", full.replace(r#"{"reject": {"type": "tcp reset"}}]}}]}"#, r#"{"accept": null}]}}]}"#)),
            (
                "a third test narrowing it to one address",
                full.replace(
                    r#"{"reject": {"type": "tcp reset"}}]}}]}"#,
                    r#"{"match": {"op": "==", "left": {"payload": {"protocol": "ip", "field": "daddr"}}, "right": "127.0.0.1"}}, {"reject": {"type": "tcp reset"}}]}}]}"#,
                ),
            ),
        ];
        for (what, listed) in cases {
            assert_ne!(listed, full, "{what}: the case changes nothing");
            let err = verify(&listed, &both()).expect_err(what);
            assert!(
                err.contains("TCP port") || err.contains("reject"),
                "{what}: {err}"
            );
        }
    }

    /// A stand-in `nft` in a temporary directory.
    /// The program is copied into place by another process: a file this
    /// process opened for writing could be held open by a child another
    /// test forks meanwhile, and running it would then fail with "Text
    /// file busy".
    fn stand_in(dir: &tempfile::TempDir, script: &str) -> PathBuf {
        let path = dir.path().join("nft");
        let source = dir.path().join("nft.sh");
        std::fs::write(&source, format!("#!/bin/sh\n{script}\n")).expect("write");
        let installed = std::process::Command::new("install")
            .arg("-m")
            .arg("755")
            .arg(&source)
            .arg(&path)
            .status()
            .expect("install");
        assert!(installed.success(), "install {}", path.display());
        path
    }

    /// A stand-in that keeps the rules it is given and prints `listed`.
    fn recording(dir: &tempfile::TempDir, listed: &str) -> (PathBuf, PathBuf) {
        let got = dir.path().join("got");
        let file = dir.path().join("listed");
        std::fs::write(&file, listed).expect("write");
        let script = format!(
            "if [ \"$1\" = -f ]; then cat > {got}; else cat {file}; fi",
            got = got.display(),
            file = file.display()
        );
        (stand_in(dir, &script), got)
    }

    #[tokio::test]
    async fn the_rules_are_written_and_read_back() {
        let dir = tempfile::tempdir().expect("tmp");
        let (nft, got) = recording(&dir, LISTED);
        assert_eq!(
            at_start_with(Some("metadata"), None, Agent::User(1001), Some(nft.clone())).await,
            Report {
                watch: Some(Watch {
                    nft,
                    plan: metadata(),
                    every: RECHECK_EVERY
                }),
                ..Report::default()
            }
        );
        assert_eq!(
            std::fs::read_to_string(&got).expect("rules"),
            ruleset(&metadata())
        );
    }

    #[tokio::test]
    async fn the_ports_are_closed_to_the_agents_user() {
        let dir = tempfile::tempdir().expect("tmp");
        let (nft, got) = recording(&dir, &listed_with_ports());
        assert_eq!(
            at_start_with(
                Some("metadata"),
                Some("33333,2280,22222,22220"),
                Agent::User(1001),
                Some(nft.clone())
            )
            .await,
            Report {
                watch: Some(Watch {
                    nft,
                    plan: both(),
                    every: RECHECK_EVERY
                }),
                ..Report::default()
            }
        );
        assert_eq!(std::fs::read_to_string(&got).expect("rules"), ruleset(&both()));
    }

    #[tokio::test]
    async fn without_the_rules_the_agent_does_not_run() {
        let dir = tempfile::tempdir().expect("tmp");
        let refused = stand_in(
            &dir,
            "echo 'Error: Could not process rule: Operation not permitted' >&2; exit 1",
        );
        let why = at_start_with(Some("metadata"), None, Agent::User(1001), Some(refused))
            .await
            .problem
            .expect("refused");
        assert!(
            why.contains("firewall") && why.contains("Operation not permitted"),
            "{why}"
        );

        // Added, but not there when read back.
        let dir = tempfile::tempdir().expect("tmp");
        let empty = stand_in(
            &dir,
            "if [ \"$1\" = -f ]; then cat >/dev/null; else echo '{\"nftables\": []}'; fi",
        );
        let why = at_start_with(Some("metadata"), None, Agent::User(1001), Some(empty))
            .await
            .problem
            .expect("refused");
        assert!(why.contains("firewall") && why.contains("not there"), "{why}");

        let why = at_start_with(Some("metadata"), None, Agent::User(1001), None)
            .await
            .problem
            .expect("refused");
        assert!(why.contains("no nft"), "{why}");

        let why = at_start_with(Some("bogus"), None, Agent::User(1001), None)
            .await
            .problem
            .expect("refused");
        assert!(
            why.contains("firewall") && why.contains("NANODE_FIREWALL"),
            "{why}"
        );
    }

    #[tokio::test]
    async fn without_the_ports_rule_the_agent_does_not_run() {
        // The ports alone, and nft refuses.
        let dir = tempfile::tempdir().expect("tmp");
        let refused = stand_in(
            &dir,
            "echo 'Error: Could not process rule: Operation not permitted' >&2; exit 1",
        );
        let report = at_start_with(None, Some("2280"), Agent::User(1001), Some(refused)).await;
        let why = report.problem.expect("refused");
        assert!(
            why.contains("firewall")
                && why.contains("NANODE_FIREWALL_CLOSED_PORTS=2280")
                && why.contains("Operation not permitted"),
            "{why}"
        );

        // Added, but read back with the metadata rules only.
        let dir = tempfile::tempdir().expect("tmp");
        let (nft, _) = recording(&dir, LISTED);
        let why = at_start_with(
            Some("metadata"),
            Some("2280,22220,22222,33333"),
            Agent::User(1001),
            Some(nft),
        )
        .await
        .problem
        .expect("refused");
        assert!(why.contains("TCP port 2280 to uid 1001"), "{why}");

        // No nft at all.
        let why = at_start_with(None, Some("2280"), Agent::User(1001), None)
            .await
            .problem
            .expect("refused");
        assert!(why.contains("no nft"), "{why}");

        // A list the daemon cannot read, even beside a good mode.
        for bad in ["2280,", "22o0", "70000"] {
            let why = at_start_with(Some("metadata"), Some(bad), Agent::User(1001), None)
                .await
                .problem
                .expect("refused");
            assert!(
                why.contains("firewall") && why.contains("NANODE_FIREWALL_CLOSED_PORTS"),
                "{why}"
            );
        }
    }

    #[tokio::test]
    async fn a_root_agent_is_told_the_ports_are_not_closed() {
        let dir = tempfile::tempdir().expect("tmp");
        let (nft, got) = recording(&dir, LISTED);
        let report = at_start_with(Some("metadata"), Some("2280,22222"), Agent::Root, Some(nft)).await;
        assert_eq!(report.problem, None);
        let warning = report.warning.expect("a warning");
        assert!(
            warning.contains("root")
                && warning.contains("2280,22222")
                && warning.contains(CLOSED_PORTS_SETTING),
            "{warning}"
        );
        // The metadata rules are still added; no ports rule for uid 0.
        assert_eq!(
            std::fs::read_to_string(&got).expect("rules"),
            ruleset(&metadata())
        );

        // Ports only: nothing to add, the warning all the same.
        let dir = tempfile::tempdir().expect("tmp");
        let ran = dir.path().join("ran");
        let nft = stand_in(&dir, &format!("touch {}; exit 1", ran.display()));
        let report = at_start_with(None, Some("2280"), Agent::Root, Some(nft)).await;
        assert_eq!(report.problem, None);
        assert!(report.warning.is_some());
        assert!(!ran.exists());
    }

    /// A stand-in `nft` whose table can be flushed and whose writes can be
    /// made to fail, by files in `dir`: `flushed` (the table is gone; a
    /// write brings it back) and `broken` (writes fail). Each write is
    /// counted in `writes`. Lists [`listed_with_ports`] otherwise.
    fn flushable(dir: &tempfile::TempDir) -> PathBuf {
        let d = dir.path().display();
        let file = dir.path().join("listed");
        std::fs::write(&file, listed_with_ports()).expect("write");
        stand_in(
            dir,
            &format!(
                "if [ \"$1\" = -f ]; then cat >/dev/null; echo w >> {d}/writes; \
                   [ -f {d}/broken ] && {{ echo 'Error: Operation not permitted' >&2; exit 1; }}; \
                   rm -f {d}/flushed; exit 0; fi\n\
                 if [ -f {d}/flushed ]; then echo 'Error: No such file or directory' >&2; exit 1; fi\n\
                 cat {d}/listed"
            ),
        )
    }

    fn writes(dir: &tempfile::TempDir) -> usize {
        std::fs::read_to_string(dir.path().join("writes"))
            .map(|w| w.lines().count())
            .unwrap_or(0)
    }

    fn mark(dir: &tempfile::TempDir, name: &str) {
        std::fs::write(dir.path().join(name), "").expect("mark");
    }

    #[tokio::test]
    async fn rules_in_place_are_read_and_left_alone() {
        let dir = tempfile::tempdir().expect("tmp");
        let nft = flushable(&dir);
        assert_eq!(recheck(&nft, &both()).await, Ok(false));
        assert_eq!(writes(&dir), 0);
    }

    #[tokio::test]
    async fn rules_that_are_gone_are_put_back_once() {
        let dir = tempfile::tempdir().expect("tmp");
        let nft = flushable(&dir);
        mark(&dir, "flushed");
        assert_eq!(recheck(&nft, &both()).await, Ok(true));
        assert_eq!(writes(&dir), 1);
        // A rule missing from a table that is there counts as gone too.
        let dir = tempfile::tempdir().expect("tmp");
        let (nft, got) = recording(&dir, LISTED);
        let result = recheck(&nft, &both()).await;
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.contains("TCP port 2280 to uid 1001")),
            "{result:?}"
        );
        assert_eq!(std::fs::read_to_string(&got).expect("rules"), ruleset(&both()));
    }

    #[tokio::test]
    async fn rules_that_cannot_be_put_back_are_reported() {
        let dir = tempfile::tempdir().expect("tmp");
        let nft = flushable(&dir);
        mark(&dir, "flushed");
        mark(&dir, "broken");
        let why = recheck(&nft, &both()).await.expect_err("still gone");
        assert!(
            why.contains("No such file or directory") && why.contains("Operation not permitted"),
            "{why}"
        );
        assert_eq!(writes(&dir), 1, "put back once, not more");
    }

    #[tokio::test]
    async fn the_rules_are_watched_when_they_hold_against_the_agent() {
        let dir = tempfile::tempdir().expect("tmp");
        let nft = flushable(&dir);
        let report = at_start_with(
            Some("metadata"),
            Some("2280,22220,22222,33333"),
            Agent::User(1001),
            Some(nft.clone()),
        )
        .await;
        assert_eq!(report.problem, None);
        assert_eq!(
            report.watch,
            Some(Watch {
                nft: nft.clone(),
                plan: both(),
                every: RECHECK_EVERY,
            })
        );
        assert!(RECHECK_EVERY <= Duration::from_secs(60));
        // Root: the rules are only a warning there, as before.
        let report = at_start_with(Some("metadata"), Some("2280"), Agent::Root, Some(nft.clone())).await;
        assert_eq!(report.watch, None);
        // Nothing asked for, or nothing in place: nothing to watch.
        assert_eq!(
            at_start_with(None, None, Agent::User(1001), Some(nft.clone()))
                .await
                .watch,
            None
        );
        mark(&dir, "broken");
        assert_eq!(
            at_start_with(Some("metadata"), None, Agent::User(1001), Some(nft))
                .await
                .watch,
            None
        );
    }

    #[tokio::test]
    async fn the_watch_puts_back_what_it_can_and_reports_what_it_cannot() {
        let dir = tempfile::tempdir().expect("tmp");
        let nft = flushable(&dir);
        let (lost_tx, mut lost_rx) = tokio::sync::mpsc::unbounded_channel();
        let watching = tokio::spawn(watch(
            Watch {
                nft,
                plan: both(),
                every: Duration::from_millis(20),
            },
            move |why| {
                let _ = lost_tx.send(why);
            },
        ));
        // Flushed: put back on the next reading, and nothing reported.
        mark(&dir, "flushed");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while writes(&dir) == 0 {
            assert!(tokio::time::Instant::now() < deadline, "never put back");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(lost_rx.try_recv().is_err());
        assert!(!watching.is_finished());

        // Flushed and cannot be put back: reported once, as at start.
        mark(&dir, "broken");
        mark(&dir, "flushed");
        let why = tokio::time::timeout(Duration::from_secs(10), lost_rx.recv())
            .await
            .expect("reported in time")
            .expect("reported");
        assert!(
            why.starts_with("The firewall that keeps the agent from")
                && why.contains("is not in place")
                && why
                    .contains("NANODE_FIREWALL=metadata NANODE_FIREWALL_CLOSED_PORTS=2280,22220,22222,33333")
                && why.contains("Operation not permitted"),
            "{why}"
        );
        tokio::time::timeout(Duration::from_secs(5), watching)
            .await
            .expect("the watch ends")
            .expect("joined");
        assert!(lost_rx.recv().await.is_none(), "reported more than once");
    }

    #[tokio::test]
    async fn off_runs_nothing() {
        let dir = tempfile::tempdir().expect("tmp");
        let ran = dir.path().join("ran");
        let nft = stand_in(&dir, &format!("touch {}; exit 1", ran.display()));
        for agent in [Agent::User(1001), Agent::Root, Agent::Absent] {
            assert_eq!(
                at_start_with(None, None, agent, Some(nft.clone())).await,
                Report::default()
            );
            assert_eq!(
                at_start_with(Some("off"), Some(""), agent, Some(nft.clone())).await,
                Report::default()
            );
        }
        // Ports, and no agent to close them to: the agent does not run anyway.
        assert_eq!(
            at_start_with(None, Some("2280"), Agent::Absent, Some(nft)).await,
            Report::default()
        );
        assert!(!ran.exists());
    }
}
