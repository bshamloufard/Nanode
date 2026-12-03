//! The firewall rules that keep the machine from the cloud metadata
//! addresses (`docs/contracts/sandbox-provider.md`, Network policy). Where
//! the provider cannot block them (`blocks_metadata` is false), its adapter
//! starts the daemon with `NANODE_FIREWALL=metadata`, and the daemon adds
//! the rules before anything of the agent's runs. If it cannot add them and
//! read them back, the agent does not run.
//!
//! The rules live in a table of Nanode's own, `inet nanode`, replaced as a
//! whole in one `nft` transaction: a restarted daemon or a resumed machine
//! leaves one set, and nothing else in the machine's firewall is touched.
//! They apply to every user, root included, and every protocol. The chain
//! sits at the `raw` priority, before any address translation of outgoing
//! packets, so it sees the address the caller asked for. Callers are
//! refused at once (TCP reset, else an ICMP error), not left to time out.

use std::net::IpAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::time::Duration;

use serde_json::Value;
use tokio::io::AsyncWriteExt;

/// The setting's name, for messages.
pub const SETTING: &str = "NANODE_FIREWALL";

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

/// The `nft` script that replaces Nanode's table with the rules. Creating
/// the table first makes the `delete` succeed on a first run; the whole
/// script is one transaction, so there is no moment without the rules.
pub fn ruleset() -> String {
    let v4 = METADATA_V4.join(", ");
    let v6 = METADATA_V6.join(", ");
    format!(
        "table inet {TABLE}\n\
         delete table inet {TABLE}\n\
         table inet {TABLE} {{\n\
         \tchain {CHAIN} {{\n\
         \t\ttype filter hook output priority raw; policy accept;\n\
         \t\tip daddr {{ {v4} }} meta l4proto tcp reject with tcp reset\n\
         \t\tip daddr {{ {v4} }} reject with icmpx admin-prohibited\n\
         \t\tip6 daddr {{ {v6} }} meta l4proto tcp reject with tcp reset\n\
         \t\tip6 daddr {{ {v6} }} reject with icmpx admin-prohibited\n\
         \t}}\n\
         }}\n"
    )
}

/// Checks the table as `nft -j list table inet nanode` prints it: one
/// chain on the output hook that accepts by default, every rule ending in
/// a reject, and each metadata address refused for every protocol by a
/// rule that tests nothing but the destination.
pub fn verify(listed: &str) -> Result<(), String> {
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
    for rule in items.iter().map(|i| &i["rule"]).filter(|r| ours(r, "table")) {
        let exprs = rule["expr"].as_array().map(Vec::as_slice).unwrap_or_default();
        let Some((last, tests)) = exprs.split_last() else {
            return Err("a rule with no statements".to_owned());
        };
        if last.get("reject").is_none() || tests.iter().any(|t| t.get("match").is_none()) {
            return Err(format!("a rule that does not end in a reject: {rule}"));
        }
        if let [only] = tests {
            refused.extend(destinations(&only["match"]));
        }
    }
    let missing: Vec<&str> = METADATA_V4
        .iter()
        .chain(METADATA_V6.iter())
        .copied()
        .filter(|a| !a.parse::<IpAddr>().is_ok_and(|a| refused.contains(&a)))
        .collect();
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
    let right = &m["right"];
    let values: Vec<&Value> = match right["set"].as_array() {
        Some(set) => set.iter().collect(),
        None => vec![right],
    };
    values
        .into_iter()
        .filter_map(|v| v.as_str()?.parse::<IpAddr>().ok())
        .filter(|a| a.is_ipv4() == v4)
        .collect()
}

/// Adds the rules with `nft` at `nft` and reads them back.
pub async fn apply(nft: &Path) -> Result<(), String> {
    run(nft, &["-f", "-"], Some(&ruleset())).await?;
    let listed = run(nft, &["-j", "list", "table", "inet", TABLE], None).await?;
    verify(&listed)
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
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin
            .write_all(text.as_bytes())
            .await
            .map_err(|e| format!("{shown}: writing the rules: {e}"))?;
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
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The first executable `nft` in [`SYSTEM_PATH`].
pub fn find_nft() -> Option<PathBuf> {
    SYSTEM_PATH
        .iter()
        .map(|dir| Path::new(dir).join("nft"))
        .find(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

/// What the daemon does at start with the setting's value. `None` when the
/// agent may run; otherwise the reason it must not, for the owner's notice.
pub async fn at_start(setting: Option<&str>) -> Option<String> {
    at_start_with(setting, find_nft()).await
}

/// [`at_start`] with `nft` given (tests give a stand-in).
pub async fn at_start_with(setting: Option<&str>, nft: Option<PathBuf>) -> Option<String> {
    let problem = match Mode::parse(setting) {
        Err(e) => e,
        Ok(Mode::Off) => {
            tracing::info!("{SETTING} is not \"metadata\": no firewall rules are added");
            return None;
        }
        Ok(Mode::Metadata) => {
            let result = match &nft {
                Some(nft) => apply(nft).await,
                None => Err(format!("there is no nft in {}", SYSTEM_PATH.join(", "))),
            };
            match result {
                Ok(()) => {
                    tracing::info!(
                        v4 = %METADATA_V4.join(","),
                        v6 = %METADATA_V6.join(","),
                        "firewall: the cloud metadata addresses are refused"
                    );
                    return None;
                }
                Err(e) => format!("{SETTING}=metadata: the rules could not be added and checked: {e}"),
            }
        }
    };
    let message = format!(
        "The firewall that keeps the agent from the cloud metadata addresses is not in place ({problem})"
    );
    tracing::error!(%message);
    Some(message)
}

/// `nanoded firewall`: adds the rules as the daemon does with
/// `NANODE_FIREWALL=metadata`, and checks them. For the image's checks.
pub fn command() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("nanoded firewall: {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(async {
        match find_nft() {
            Some(nft) => apply(&nft).await,
            None => Err(format!("there is no nft in {}", SYSTEM_PATH.join(", "))),
        }
    });
    match result {
        Ok(()) => {
            println!("the cloud metadata addresses are refused");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("nanoded firewall: the rules could not be added and checked: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `nft -j list table inet nanode` printed (nftables 1.0.9) after
    /// [`ruleset`] was applied in a network namespace of its own.
    const LISTED: &str = r#"{"nftables": [{"metainfo": {"version": "1.0.9", "release_name": "Old Doc Yak #3", "json_schema_version": 1}}, {"table": {"family": "inet", "name": "nanode", "handle": 2}}, {"chain": {"family": "inet", "table": "nanode", "name": "output", "handle": 1, "type": "filter", "hook": "output", "prio": -300, "policy": "accept"}}, {"rule": {"family": "inet", "table": "nanode", "chain": "output", "handle": 3, "expr": [{"match": {"op": "==", "left": {"payload": {"protocol": "ip", "field": "daddr"}}, "right": {"set": ["100.100.100.200", "169.254.169.254", "169.254.170.2", "169.254.170.23"]}}}, {"match": {"op": "==", "left": {"meta": {"key": "l4proto"}}, "right": "tcp"}}, {"reject": {"type": "tcp reset"}}]}}, {"rule": {"family": "inet", "table": "nanode", "chain": "output", "handle": 5, "expr": [{"match": {"op": "==", "left": {"payload": {"protocol": "ip", "field": "daddr"}}, "right": {"set": ["100.100.100.200", "169.254.169.254", "169.254.170.2", "169.254.170.23"]}}}, {"reject": {"type": "icmpx", "expr": "admin-prohibited"}}]}}, {"rule": {"family": "inet", "table": "nanode", "chain": "output", "handle": 7, "expr": [{"match": {"op": "==", "left": {"payload": {"protocol": "ip6", "field": "daddr"}}, "right": {"set": ["fd00:c1::a9fe:a9fe", "fd00:ec2::23", "fd00:ec2::254", "fd20:ce::254"]}}}, {"match": {"op": "==", "left": {"meta": {"key": "l4proto"}}, "right": "tcp"}}, {"reject": {"type": "tcp reset"}}]}}, {"rule": {"family": "inet", "table": "nanode", "chain": "output", "handle": 9, "expr": [{"match": {"op": "==", "left": {"payload": {"protocol": "ip6", "field": "daddr"}}, "right": {"set": ["fd00:c1::a9fe:a9fe", "fd00:ec2::23", "fd00:ec2::254", "fd20:ce::254"]}}}, {"reject": {"type": "icmpx", "expr": "admin-prohibited"}}]}}]}"#;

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
    fn the_ruleset_replaces_only_nanodes_table() {
        assert_eq!(
            ruleset(),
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
        assert!(!ruleset().contains("169.254.0.0"));
    }

    #[test]
    fn what_nft_prints_after_the_ruleset_passes() {
        assert_eq!(verify(LISTED), Ok(()));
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
            assert!(verify(&listed).is_err(), "{what} passed");
        }
    }

    /// A stand-in `nft` in a temporary directory.
    fn stand_in(dir: &tempfile::TempDir, script: &str) -> PathBuf {
        let path = dir.path().join("nft");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        path
    }

    #[tokio::test]
    async fn the_rules_are_written_and_read_back() {
        let dir = tempfile::tempdir().expect("tmp");
        let got = dir.path().join("got");
        let listed = dir.path().join("listed");
        std::fs::write(&listed, LISTED).expect("write");
        let script = format!(
            "if [ \"$1\" = -f ]; then cat > {got}; else cat {listed}; fi",
            got = got.display(),
            listed = listed.display()
        );
        let nft = stand_in(&dir, &script);
        assert_eq!(at_start_with(Some("metadata"), Some(nft)).await, None);
        assert_eq!(std::fs::read_to_string(&got).expect("rules"), ruleset());
    }

    #[tokio::test]
    async fn without_the_rules_the_agent_does_not_run() {
        let dir = tempfile::tempdir().expect("tmp");
        let refused = stand_in(
            &dir,
            "echo 'Error: Could not process rule: Operation not permitted' >&2; exit 1",
        );
        let why = at_start_with(Some("metadata"), Some(refused))
            .await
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
        let why = at_start_with(Some("metadata"), Some(empty))
            .await
            .expect("refused");
        assert!(why.contains("firewall") && why.contains("not there"), "{why}");

        let why = at_start_with(Some("metadata"), None).await.expect("refused");
        assert!(why.contains("no nft"), "{why}");

        let why = at_start_with(Some("bogus"), None).await.expect("refused");
        assert!(
            why.contains("firewall") && why.contains("NANODE_FIREWALL"),
            "{why}"
        );
    }

    #[tokio::test]
    async fn off_runs_nothing() {
        let dir = tempfile::tempdir().expect("tmp");
        let ran = dir.path().join("ran");
        let nft = stand_in(&dir, &format!("touch {}; exit 1", ran.display()));
        assert_eq!(at_start_with(None, Some(nft.clone())).await, None);
        assert_eq!(at_start_with(Some("off"), Some(nft)).await, None);
        assert!(!ran.exists());
    }
}
