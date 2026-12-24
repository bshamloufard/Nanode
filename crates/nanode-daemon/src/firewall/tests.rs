//! The settings, the rules, and what happens when `nft` does not take them.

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
        warning.contains("root") && warning.contains("2280,22222") && warning.contains(CLOSED_PORTS_SETTING),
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
            && why.contains("NANODE_FIREWALL=metadata NANODE_FIREWALL_CLOSED_PORTS=2280,22220,22222,33333")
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
