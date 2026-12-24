//! The rules as `nft` takes them, and whether what it lists back holds them.

use std::net::IpAddr;

use serde_json::Value;

use super::{METADATA_V4, METADATA_V6};

/// Nanode's table (family `inet`) and its one chain.
pub(super) const TABLE: &str = "nanode";

const CHAIN: &str = "output";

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
    pub(super) fn is_empty(&self) -> bool {
        !self.metadata && self.closed.is_none()
    }

    /// What the rules keep the agent from, for messages.
    pub(super) fn describe(&self) -> String {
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

pub(super) fn join_ports(ports: &[u16], sep: &str) -> String {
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
