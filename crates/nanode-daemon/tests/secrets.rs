//! The user's secrets: in the harness's environment, scrubbed from what
//! leaves the daemon, and written nowhere. The real daemon and the real Pi
//! against the in-test control plane; skipped, with a message, when
//! `harness/node_modules` is absent. The values are made-up test values.

mod common;

use std::path::Path;

use common::{Cp, ROOT_AGENT, Sandbox, Setup, environ, rebuild, unique, wait_pi};
use nanode_proto::MessageMode;
use nanode_proto::daemon::{DaemonEvent, HarnessStatus};
use serde_json::{Value, json};

macro_rules! pi_or_skip {
    ($name:expr) => {
        match common::pi($name) {
            Some(pi) => pi,
            None => return,
        }
    };
}

const APP_VALUE: &str = "nanode-dummy-app-value-1";
const NEW_APP_VALUE: &str = "nanode-dummy-app-value-2";
const OTHER_VALUE: &str = "nanode-dummy-other-value";
const SHORT_VALUE: &str = "tok-1";

/// A daemon whose control plane answers `secrets.list` with `secrets`
/// (or fails it), up to the harness running.
async fn start(pi: std::path::PathBuf, secrets: Option<&[(&str, &str)]>) -> Setup {
    let mut sb = Sandbox::new(pi);
    let cp = Cp::start(&sb.git_root).await;
    cp.set_secrets(secrets);
    sb.write_boot(&cp, "tok-boot-1");
    let daemon = sb.spawn(&[ROOT_AGENT]);
    cp.wait_status(|s| s.harness == HarnessStatus::Running).await;
    Setup { cp, sb, daemon }
}

fn env_value(pid: i32, name: &str) -> Option<String> {
    environ(pid)
        .into_iter()
        .find_map(|v| v.strip_prefix(&format!("{name}=")).map(str::to_owned))
}

/// Runs `command` in a turn of its own; returns the bash item's output
/// and every delta of that item, rebuilt.
async fn run(cp: &Cp, seq: i64, command: &str) -> (String, String) {
    cp.input(seq, MessageMode::Queue, &format!("BASH:{command}"));
    let started = cp
        .wait_event("turn.started", |e| e.data["input_seqs"] == json!([seq]))
        .await;
    let turn = started.turn_id.expect("turn");
    cp.wait_event("turn.completed", |e| e.turn_id == Some(turn)).await;
    let tool: DaemonEvent = cp
        .wait("the bash item", |cp| {
            unique(cp.events()).into_iter().find(|e| {
                e.turn_id == Some(turn)
                    && e.event_type == "item.completed"
                    && e.data["item"]["tool"] == "bash"
            })
        })
        .await;
    let item = &tool.data["item"];
    let output = item["output"]["text"].as_str().unwrap_or("").to_owned();
    let id = item["id"].as_str().expect("item id");
    (output, rebuild(&cp.deltas(), id))
}

/// Everything the control plane got, as text.
fn everything_sent(cp: &Cp) -> String {
    [
        serde_json::to_string(&cp.events()).expect("json"),
        serde_json::to_string(&cp.deltas()).expect("json"),
        serde_json::to_string(&cp.requests()).expect("json"),
        serde_json::to_string(&cp.responses()).expect("json"),
        serde_json::to_string(&cp.manifests()).expect("json"),
    ]
    .concat()
}

/// The files under `dir` that hold `needle`, but Pi's own session logs.
fn files_holding(dir: &Path, needle: &str) -> Vec<String> {
    let out = std::process::Command::new("grep")
        .args(["-r", "-l", "-F", "--exclude-dir=pi-sessions", needle])
        .arg(dir)
        .output()
        .expect("grep");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_owned)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn secrets_reach_the_harness_and_are_scrubbed_from_everything_that_leaves() {
    let pi = pi_or_skip!("secrets_reach_the_harness_and_are_scrubbed_from_everything_that_leaves");
    let s = start(
        pi,
        Some(&[
            ("APP_TOKEN", APP_VALUE),
            ("SHORT_ONE", SHORT_VALUE),
            ("PATH", "/nowhere"),
            ("PI_OFFLINE", "0"),
            ("NANODE_FAKE", "nanode-dummy-reserved"),
        ]),
    )
    .await;
    let pi_pid = wait_pi(s.daemon.pid, &[]).await;
    // In the harness's environment, reserved names left out.
    assert_eq!(env_value(pi_pid, "APP_TOKEN").as_deref(), Some(APP_VALUE));
    assert_eq!(env_value(pi_pid, "SHORT_ONE").as_deref(), Some(SHORT_VALUE));
    assert_ne!(env_value(pi_pid, "PATH").as_deref(), Some("/nowhere"));
    assert_eq!(env_value(pi_pid, "PI_OFFLINE").as_deref(), Some("1"));
    assert_eq!(env_value(pi_pid, "NANODE_FAKE"), None);
    // The first request after `welcome` was `secrets.list`, and it was
    // answered before the harness started: no notice says otherwise.
    assert_eq!(s.cp.requests()[0].call.tag(), "secrets.list");
    assert_eq!(secrets_notices(&s.cp), Vec::<Value>::new());

    // Printed by a tool: scrubbed in the event and in the deltas; a value
    // under 8 characters is not.
    let (output, streamed) = run(
        &s.cp,
        1,
        "echo \"$APP_TOKEN\"; echo \"$SHORT_ONE\"; echo \"$NANODE_FAKE\"",
    )
    .await;
    assert!(output.contains("[redacted:APP_TOKEN]"), "{output}");
    assert!(streamed.contains("[redacted:APP_TOKEN]"), "{streamed}");
    assert!(output.contains(SHORT_VALUE), "{output}");
    assert!(!output.contains(APP_VALUE), "{output}");

    // `secrets.changed`: the scrub list grows at once; the running harness
    // keeps its environment; the old value stays on the list.
    s.cp.set_secrets(Some(&[("APP_TOKEN", NEW_APP_VALUE), ("OTHER_KEY", OTHER_VALUE)]));
    s.cp.secrets_changed();
    s.cp.wait_request("secrets.list", 1).await;
    let (output, streamed) = run(
        &s.cp,
        2,
        &format!("echo {APP_VALUE} {NEW_APP_VALUE} {OTHER_VALUE}"),
    )
    .await;
    assert!(
        output.contains("[redacted:APP_TOKEN] [redacted:APP_TOKEN] [redacted:OTHER_KEY]"),
        "{output}"
    );
    assert!(!streamed.contains("nanode-dummy-"), "{streamed}");
    assert_eq!(
        env_value(pi_pid, "APP_TOKEN").as_deref(),
        Some(APP_VALUE),
        "nothing restarted"
    );
    assert_eq!(env_value(pi_pid, "OTHER_KEY"), None);

    // The capsule's copy of the session log holds no value: Pi's own log
    // holds the raw output, the copy is scrubbed.
    let id = s.cp.capsule_write();
    let res = s.cp.wait_response(id).await;
    assert!(res.ok, "{:?}", res.error);
    let manifest = s.cp.manifests().last().cloned().expect("a manifest");
    let session = manifest.harness.session.blob.digest().as_str().to_owned();
    let copy = s.cp.blob(&session).expect("the session blob");
    let copy = decompressed(&copy);
    assert!(copy.contains("[redacted:APP_TOKEN]"), "the copy holds the output");
    for blob in manifest.blob_refs() {
        let bytes = decompressed(&s.cp.blob(blob.digest().as_str()).expect("blob"));
        for value in [APP_VALUE, NEW_APP_VALUE, OTHER_VALUE] {
            assert!(!bytes.contains(value), "{value} in blob {blob}");
        }
    }

    // The next harness start gets the new values.
    let pid = nix::unistd::Pid::from_raw(pi_pid);
    let _ = nix::sys::signal::killpg(pid, nix::sys::signal::Signal::SIGKILL);
    let new_pid = wait_pi(s.daemon.pid, &[pi_pid]).await;
    s.cp.wait("the harness running again", |cp| {
        let statuses = cp.statuses();
        statuses
            .iter()
            .rposition(|st| st.harness != HarnessStatus::Running)
            .and_then(|i| {
                statuses[i..]
                    .iter()
                    .find(|st| st.harness == HarnessStatus::Running)
                    .cloned()
            })
    })
    .await;
    assert_eq!(env_value(new_pid, "APP_TOKEN").as_deref(), Some(NEW_APP_VALUE));
    assert_eq!(env_value(new_pid, "OTHER_KEY").as_deref(), Some(OTHER_VALUE));

    // Nothing that left the daemon, nor any file of its own (state.json,
    // the capsule's work files, the log), holds a value.
    let sent = everything_sent(&s.cp);
    for value in [APP_VALUE, NEW_APP_VALUE, OTHER_VALUE, "nanode-dummy-reserved"] {
        assert!(!sent.contains(value), "{value} was sent");
        assert_eq!(files_holding(&s.sb.home, value), Vec::<String>::new(), "{value}");
        assert!(!s.sb.log(1).contains(value), "{value} in the log");
    }
    assert!(s.sb.home.join("state.json").exists());
    assert!(sent.contains("[redacted:APP_TOKEN]"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_secrets_list_starts_the_harness_without_secrets_and_says_so_once() {
    let pi = pi_or_skip!("a_failed_secrets_list_starts_the_harness_without_secrets_and_says_so_once");
    let s = start(pi, None).await;
    let pi_pid = wait_pi(s.daemon.pid, &[]).await;
    assert_eq!(env_value(pi_pid, "APP_TOKEN"), None);
    let notice =
        s.cp.wait_event("notice", |e| e.data["code"] == "unavailable")
            .await;
    assert!(
        notice.data["message"]
            .as_str()
            .expect("message")
            .contains("secrets"),
        "{:?}",
        notice.data
    );

    // Asked again on a change; still failing, no second notice.
    s.cp.secrets_changed();
    s.cp.wait_request("secrets.list", 1).await;
    // Then it works: the scrub list has the value at once.
    s.cp.set_secrets(Some(&[("APP_TOKEN", APP_VALUE)]));
    s.cp.secrets_changed();
    s.cp.wait_request("secrets.list", 2).await;
    let (output, _) = run(&s.cp, 1, &format!("echo {APP_VALUE}")).await;
    assert!(output.contains("[redacted:APP_TOKEN]"), "{output}");
    let notices = secrets_notices(&s.cp);
    assert_eq!(notices.len(), 1, "{notices:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_while_a_request_is_out_asks_again_once_it_is_answered() {
    let pi = pi_or_skip!("a_change_while_a_request_is_out_asks_again_once_it_is_answered");
    let s = start(pi, Some(&[("APP_TOKEN", APP_VALUE)])).await;
    // A change; its request is left unanswered.
    s.cp.hold_secrets();
    s.cp.secrets_changed();
    s.cp.wait_request("secrets.list", 1).await;
    // Another change while that one is out: no request yet, one after its
    // answer, since the answer may hold the old values.
    s.cp.set_secrets(Some(&[("APP_TOKEN", NEW_APP_VALUE)]));
    s.cp.secrets_changed();
    s.cp.release_secrets();
    s.cp.wait_request("secrets.list", 2).await;
    assert_eq!(
        s.cp.requests()
            .iter()
            .filter(|r| r.call.tag() == "secrets.list")
            .count(),
        3
    );
    // The new value is in effect: scrubbed from what the agent prints.
    let (output, streamed) = run(&s.cp, 1, &format!("echo {NEW_APP_VALUE}")).await;
    assert!(output.contains("[redacted:APP_TOKEN]"), "{output}");
    assert!(!streamed.contains(NEW_APP_VALUE), "{streamed}");
    // And later changes are still asked for.
    s.cp.secrets_changed();
    s.cp.wait_request("secrets.list", 3).await;
}

/// The notices that secrets could not be fetched. (A daemon whose agent
/// runs as root says so in a notice of its own.)
fn secrets_notices(cp: &Cp) -> Vec<Value> {
    unique(cp.events())
        .into_iter()
        .filter(|e| e.event_type == "notice" && e.data["code"] == "unavailable")
        .map(|e| e.data)
        .collect()
}

/// A blob as text, decompressed when it is zstd (a tar holds its files'
/// bytes as they are).
fn decompressed(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        let out = zstd::decode_all(bytes).expect("zstd");
        return String::from_utf8_lossy(&out).into_owned();
    }
    String::from_utf8_lossy(bytes).into_owned()
}
