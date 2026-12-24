//! Phase 1's exit test and its companions (docs/specs/p1-overview.md, "The
//! exit test"; docs/specs/p1-cli-e2e.md). Fake-only: every vendor is a
//! fake; Postgres, the control plane, `nanoded`, Pi and git are real, and
//! the client is the real `nanode` binary.

use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use nanode_e2e::{
    DEFAULT_BRANCH, Options, REPO_NAME, REPO_OWNER, Records, SEED_FILE, SEED_TEXT, System, files_containing,
    system_or_skip,
};
use nanode_fakes::anthropic::script;
use serde_json::Value;
use uuid::Uuid;

/// The longest a whole scripted turn may take, start-up included. Each
/// takes a few seconds; this only stops a broken run from hanging.
const TURN_LIMIT: Duration = Duration::from_secs(120);
/// The longest one step inside a turn may take to show.
const STEP_LIMIT: Duration = Duration::from_secs(60);

const REPO: &str = "acme/web";

/// A bash command that waits (at most a minute) until the harness creates
/// `$HOME/<name>`: a gate the test opens when it is ready.
fn gate(name: &str) -> String {
    format!(
        "bash: for i in $(seq 600); do [ -e \"$HOME/{name}\" ] && break; sleep 0.1; done; echo gate {name} open"
    )
}

/// Opens a gate made by [`gate`] in the system's one sandbox.
fn open_gate(sys: &System, name: &str) {
    let machines = sys.sandbox_dirs();
    assert_eq!(machines.len(), 1, "one sandbox: {machines:?}");
    std::fs::write(machines[0].join("home").join(name), b"").expect("opening the gate");
}

fn thread_of(record: &Value) -> Uuid {
    record["event"]["thread_id"]
        .as_str()
        .and_then(|t| Uuid::parse_str(t).ok())
        .expect("an event names its thread")
}

fn is_event(record: &Value, ty: &str) -> bool {
    record["op"] == "event" && record["event"]["type"] == ty
}

fn item_of(event: &Value) -> &Value {
    &event["data"]["item"]
}

/// The applied events have `seq` 1, 2, 3, … and arrived in that order.
fn assert_gap_free(records: &Records, thread: &str) -> Vec<Value> {
    let events = records.events(thread);
    for (i, e) in events.iter().enumerate() {
        assert_eq!(
            e["seq"].as_i64(),
            Some(i as i64 + 1),
            "events in seq order with no gap; got {:?}",
            events.iter().map(|e| e["seq"].clone()).collect::<Vec<_>>()
        );
    }
    events
}

fn position(events: &[Value], what: &str, pick: impl Fn(&Value) -> bool) -> usize {
    events
        .iter()
        .position(pick)
        .unwrap_or_else(|| panic!("no {what} in {:#?}", types(events)))
}

fn types(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .map(|e| format!("{} {}", e["seq"], e["type"].as_str().unwrap_or("")))
        .collect()
}

/// The text rebuilt from `delta` records of one item, applying the offset
/// rule (events.md, guarantee 10).
fn rebuild(deltas: &[Value], item: &str) -> String {
    let mut text: Vec<char> = Vec::new();
    for d in deltas.iter().filter(|d| d["item_id"] == item) {
        let offset = d["offset"].as_u64().unwrap_or(0) as usize;
        if offset > text.len() {
            continue;
        }
        text.truncate(offset);
        text.extend(d["text"].as_str().unwrap_or("").chars());
    }
    text.into_iter().collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn walking_skeleton() {
    let sys = system_or_skip!("walking_skeleton");
    walk(&sys).await;
    sys.stop().await;
}

/// The walking skeleton: one prompt that changes a file, pushes a branch,
/// opens a pull request and is refused a push to main; returns its thread.
async fn walk(sys: &System) -> Uuid {
    let main_before = sys
        .github
        .branch_head(REPO_OWNER, REPO_NAME, DEFAULT_BRANCH)
        .expect("main");

    // Sign in on a device of its own, with the real binary.
    let device = sys.new_device("walking-skeleton");
    let login = sys.login(&device, &sys.user).await;
    assert!(login.status.success(), "login: {}", login.stderr);
    assert!(login.stdout().contains(&sys.user.email), "{}", login.stdout());

    let branch = "nanode/greeting";
    let prompt = format!(
        "Change the greeting in README.md and open a pull request.\n\n{}",
        script(&[
            &format!(
                "say: I'll change the greeting on a branch of its own.\n\
                 bash: sed -i 's/Hello, world/Hello, Nanode/' README.md && git checkout -b {branch} \
                 && git commit -am 'Change the greeting' && git push origin {branch}"
            ),
            r#"tool: open_pull_request {"title": "Change the greeting", "body": "Says hello to Nanode."}"#,
            // Straight to the default branch, past the daemon's own hook:
            // the git proxy must refuse it.
            "bash: git push --no-verify origin HEAD:main",
            "say: Opened the pull request; pushing to main needs your approval.",
        ])
    );
    let out = sys
        .run_nanode(&device, &["run", "--repo", REPO, "--json", &prompt], TURN_LIMIT)
        .await;
    assert_eq!(
        out.code(),
        0,
        "nanode run: {}\nstdout:\n{}",
        out.stderr,
        out.stdout()
    );
    let records = out.records();
    let first = records.ops("event").first().cloned().expect("an event");
    let thread = thread_of(&first);
    let tid = thread.to_string();

    // The client's log: seq order, no gap, the path of one prompt.
    let events = assert_gap_free(&records, &tid);
    assert_eq!(events[0]["type"], "thread.created");
    assert_eq!(events[0]["data"]["repo"]["base_branch"], DEFAULT_BRANCH);
    assert_eq!(events[1]["type"], "message.user");
    let waking = position(&events, "thread.state waking", |e| {
        e["type"] == "thread.state" && e["data"]["state"] == "waking"
    });
    let active = position(&events, "thread.state active", |e| {
        e["type"] == "thread.state" && e["data"]["state"] == "active"
    });
    let started = position(&events, "turn.started", |e| e["type"] == "turn.started");
    assert!(
        1 < waking && waking < active && active < started,
        "{:#?}",
        types(&events)
    );
    assert_eq!(events[started]["data"]["input_seqs"], serde_json::json!([2]));
    let turn = events[started]["turn_id"].clone();
    let completed = position(&events, "turn.completed", |e| e["type"] == "turn.completed");
    assert_eq!(events[completed]["turn_id"], turn);
    assert_eq!(completed, events.len() - 1, "turn.completed is last");

    let items: Vec<&Value> = events[started..completed]
        .iter()
        .filter(|e| e["type"] == "item.completed")
        .map(item_of)
        .collect();
    let texts: Vec<&str> = items
        .iter()
        .filter(|i| i["kind"] == "agent_message")
        .filter_map(|i| i["text"].as_str())
        .collect();
    assert_eq!(
        texts,
        [
            "I'll change the greeting on a branch of its own.",
            "Opened the pull request; pushing to main needs your approval."
        ]
    );
    let tools: Vec<(&str, &str)> = items
        .iter()
        .filter(|i| i["kind"] == "tool_call")
        .map(|i| {
            (
                i["tool"].as_str().unwrap_or(""),
                i["status"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(
        tools,
        [("bash", "ok"), ("open_pull_request", "ok"), ("bash", "error")]
    );
    // Every item started before it completed, inside the turn.
    for item in &items {
        let id = &item["id"];
        let s = position(&events, "item.started", |e| {
            e["type"] == "item.started" && item_of(e)["id"] == *id
        });
        assert!(started < s && s < completed, "item {id} inside the turn");
    }

    // The pull request: an artifact in the log, and open at the fake GitHub.
    let artifact = position(&events, "artifact.created", |e| e["type"] == "artifact.created");
    assert!(started < artifact && artifact < completed);
    assert_eq!(events[artifact]["data"]["kind"], "pull_request");
    let pulls = sys.github.pull_requests(REPO_OWNER, REPO_NAME);
    assert_eq!(pulls.len(), 1, "{pulls:?}");
    assert_eq!(pulls[0].state, "open");
    assert_eq!(pulls[0].head_ref, branch);
    assert_eq!(pulls[0].base_ref, DEFAULT_BRANCH);
    assert_eq!(events[artifact]["data"]["url"], pulls[0].html_url.as_str());

    // The branch: one commit on main's head, changing the file as scripted.
    let head = sys
        .github
        .branch_head(REPO_OWNER, REPO_NAME, branch)
        .expect("the branch was pushed");
    let commit = sys
        .github
        .commit_info(REPO_OWNER, REPO_NAME, &head)
        .expect("its head commit");
    assert_eq!(commit.parents, std::slice::from_ref(&main_before));
    assert_eq!(commit.changed_paths, [SEED_FILE]);
    assert_eq!(
        sys.github
            .file_at(REPO_OWNER, REPO_NAME, branch, SEED_FILE)
            .as_deref(),
        Some(SEED_TEXT.replace("Hello, world", "Hello, Nanode").as_str())
    );
    assert_eq!(pulls[0].head_sha, head);

    // The control plane's own record of the push GitHub accepted, which
    // the agent can neither write nor stop (L1); the refused push to main
    // has none.
    let pushed = sys
        .wait_stored_event(thread, TURN_LIMIT, "git.pushed", |e| e.event_type == "git.pushed")
        .await;
    assert_eq!(
        pushed.data,
        serde_json::json!({
            "repo": format!("{REPO_OWNER}/{REPO_NAME}"),
            "ref": format!("refs/heads/{branch}"),
            "old_sha": "0".repeat(40),
            "new_sha": head,
        })
    );
    let pushes = sys
        .stored_events(thread)
        .await
        .iter()
        .filter(|e| e.event_type == "git.pushed")
        .count();
    assert_eq!(pushes, 1);

    // The push straight to main: refused by the git proxy, main unchanged.
    let refused = items
        .iter()
        .find(|i| i["tool"] == "bash" && i["status"] == "error")
        .expect("the push to main");
    let output = refused["output"]["text"].as_str().unwrap_or("");
    assert!(output.contains("approval_required"), "{output}");
    assert_eq!(
        sys.github.branch_head(REPO_OWNER, REPO_NAME, DEFAULT_BRANCH),
        Some(main_before)
    );

    // Usage: non-zero and equal to what the fake model reported.
    let calls = sys.anthropic.message_calls();
    assert_eq!(calls.len(), 4, "four scripted steps, four model calls");
    let sum = |f: fn(&nanode_fakes::anthropic::Usage) -> u64| -> u64 {
        calls.iter().map(|c| c.usage.as_ref().map_or(0, f)).sum()
    };
    let usage = &events[completed]["data"]["usage"];
    assert_eq!(events[completed]["data"]["status"], "completed");
    assert_eq!(usage["model_calls"], 4);
    assert_eq!(usage["input_tokens"], sum(|u| u.input_tokens));
    assert_eq!(usage["output_tokens"], sum(|u| u.output_tokens));
    assert_eq!(usage["cache_read_tokens"], sum(|u| u.cache_read_input_tokens));
    assert_eq!(
        usage["cache_write_tokens"],
        sum(|u| u.cache_creation_input_tokens)
    );
    assert!(usage["input_tokens"].as_u64() > Some(0));
    assert!(usage["output_tokens"].as_u64() > Some(0));
    assert!(usage["model_cost_usd_micros"].as_i64() > Some(0));

    // Deltas streamed the first message's text.
    let first_text = items
        .iter()
        .find(|i| i["kind"] == "agent_message")
        .expect("a message");
    let deltas = records.deltas(&tid);
    let id = first_text["id"].as_str().expect("item id");
    assert!(
        deltas.iter().any(|d| d["item_id"] == id && d["kind"] == "text"),
        "no delta for the text item"
    );
    assert_eq!(rebuild(&deltas, id), first_text["text"].as_str().unwrap_or(""));

    // The user's own model key: the fake saw it on every call, and never a
    // Nanode token or the user's access token.
    let session = std::fs::read_to_string(device.dir.join("session.json")).expect("session");
    let access: Value = serde_json::from_str(&session).expect("session JSON");
    let access = access["access_token"].as_str().expect("access token").to_owned();
    for c in &calls {
        assert!(c.key_matched, "call {} did not carry the configured key", c.seq);
        assert!(!c.contains("nd1."), "call {} carried a Nanode token", c.seq);
        assert!(!c.contains(&access), "call {} carried the user's token", c.seq);
        assert_eq!(c.header("authorization"), None, "call {}", c.seq);
    }

    // Nothing in the sandbox holds the model key or a GitHub token.
    let mut secrets = vec![sys.anthropic.api_key().to_owned()];
    secrets.extend(sys.github.issued_tokens());
    assert!(secrets.len() > 1, "the control plane got installation tokens");
    let needles: Vec<&str> = secrets.iter().map(String::as_str).collect();
    let machines = sys.sandbox_dirs();
    assert_eq!(machines.len(), 1);
    let found = files_containing(&machines[0], &needles);
    assert!(
        found.is_empty(),
        "secrets found in the sandbox (needle 0 is the model key, others GitHub tokens): {found:?}"
    );
    thread
}

/// The walking skeleton with the daemon as root and the agent as another
/// user (`nobody`): the agent's files and processes are that user's.
#[tokio::test(flavor = "multi_thread")]
async fn walking_skeleton_with_an_agent_user() {
    let sys = system_or_skip!(
        "walking_skeleton_with_an_agent_user",
        Options {
            agent_user: Some("nobody".to_owned()),
            ..Options::default()
        }
    );
    let agent = sys.agent_user().expect("an agent user").clone();
    let thread = walk(&sys).await;
    let tid = thread.to_string();

    // A second turn reports who runs the agent's commands, and makes a file.
    let steps = script(&[
        "bash: id -un; id -u; id -g; touch made-by-the-agent",
        "say: Done.",
    ]);
    let out = sys
        .run_nanode(
            &sys.device,
            &["send", &tid, &format!("Who am I?\n\n{steps}"), "--json"],
            TURN_LIMIT,
        )
        .await;
    let seq = sent_seq(&out);
    let done = sys
        .wait_stored_event(thread, TURN_LIMIT, "the second turn.completed", |e| {
            e.seq > seq && e.event_type == "turn.completed"
        })
        .await;
    assert_eq!(done.data["status"], "completed", "{:?}", done.data);
    let events = sys.stored_events(thread).await;
    let output = events
        .iter()
        .filter(|e| e.seq > seq && e.event_type == "item.completed")
        .map(|e| &e.data["item"])
        .find(|i| i["tool"] == "bash")
        .and_then(|i| i["output"]["text"].as_str().map(str::to_owned))
        .expect("the bash call's output");
    assert_eq!(
        output.lines().take(3).collect::<Vec<_>>(),
        [agent.name.clone(), agent.uid.to_string(), agent.gid.to_string()],
        "{output}"
    );

    // Files: everything in the workspace is the agent's, and so is what the
    // daemon hands it in NANODE_HOME.
    let machines = sys.sandbox_dirs();
    assert_eq!(machines.len(), 1, "{machines:?}");
    let machine = &machines[0];
    let mut files = Vec::new();
    owners(&machine.join("workspace"), &mut files);
    assert!(
        files.iter().any(|(p, _)| p.ends_with("made-by-the-agent")),
        "the agent's file is in the workspace"
    );
    assert!(files.len() > 10, "the clone is in the workspace: {files:?}");
    let foreign: Vec<_> = files.iter().filter(|(_, uid)| *uid != agent.uid).collect();
    assert!(foreign.is_empty(), "not the agent's: {foreign:?}");
    for handed in ["var/lib/nanode/notes.md", "var/lib/nanode/gitconfig"] {
        let path = machine.join(handed);
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            assert_eq!(meta.uid(), agent.uid, "{}", path.display());
        }
    }

    // Processes: of the machine's group, of the session its daemon runs in,
    // and everything below them (Pi runs in a group of its own), only the
    // group's leader, the session's placeholder and the daemon are root's;
    // everything else, Pi included, is the agent's.
    let meta: Value =
        serde_json::from_slice(&std::fs::read(machine.join("meta.json")).expect("meta.json")).expect("meta");
    let pgid = i32::try_from(meta["pgid"].as_i64().expect("a process group")).expect("a pgid");
    let sids: Vec<i32> = meta["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["sid"].as_i64().and_then(|p| i32::try_from(p).ok()))
        .collect();
    assert_eq!(sids.len(), 1, "one daemon, in one session of its own: {meta}");
    let members = machine_processes(pgid, &sids);
    let (agents, others): (Vec<&Member>, Vec<&Member>) = members
        .iter()
        .partition(|m| m.uids.iter().all(|u| *u == agent.uid));
    let mut kinds: Vec<&str> = others
        .iter()
        .map(|m| {
            if m.uids.iter().any(|u| *u != 0) {
                "neither root nor the agent"
            } else if m.pid == pgid && m.comm == "sleep" {
                "leader"
            } else if sids.contains(&m.pid) && m.comm == "sleep" {
                "placeholder"
            } else if m.comm == "nanoded" && m.cmdline.contains("--boot-file") {
                "daemon"
            } else {
                "another root process"
            }
        })
        .collect();
    kinds.sort_unstable();
    assert_eq!(kinds, ["daemon", "leader", "placeholder"], "{members:#?}");
    assert!(
        // Pi names its process `pi`.
        agents.iter().any(|m| m.comm == "pi"),
        "Pi runs as the agent: {members:#?}"
    );

    sys.stop().await;
}

/// Every path under `dir` (not following links) with its owner.
///
/// The machine is still running while this walks it, and the daemon's
/// capsule write makes and removes temporary files (git's lock files, for
/// one). A path that is gone by the time it is looked at is skipped.
fn owners(dir: &Path, out: &mut Vec<(PathBuf, u32)>) {
    use std::io::ErrorKind::NotFound;
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == NotFound => return,
        Err(e) => panic!("reading {}: {e}", dir.display()),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == NotFound => continue,
            Err(e) => panic!("metadata of {}: {e}", path.display()),
        };
        out.push((path.clone(), meta.uid()));
        if meta.is_dir() {
            owners(&path, out);
        }
    }
}

/// A process of a machine. The fields are read through `Debug` when an
/// assertion fails.
#[derive(Debug)]
struct Member {
    pid: i32,
    ppid: i32,
    pgrp: i32,
    comm: String,
    cmdline: String,
    /// Real, effective, saved and filesystem user ids.
    uids: Vec<u32>,
}

/// The live processes of the group `pgid`, those of the groups the
/// sessions `sids` began with (a session's first group has its number),
/// and every live process below them.
fn machine_processes(pgid: i32, sids: &[i32]) -> Vec<Member> {
    let all = live_processes();
    let mut pids: Vec<i32> = all
        .iter()
        .filter(|p| p.pgrp == pgid || sids.contains(&p.pgrp))
        .map(|p| p.pid)
        .collect();
    loop {
        let below: Vec<i32> = all
            .iter()
            .filter(|p| pids.contains(&p.ppid) && !pids.contains(&p.pid))
            .map(|p| p.pid)
            .collect();
        if below.is_empty() {
            break;
        }
        pids.extend(below);
    }
    all.into_iter().filter(|p| pids.contains(&p.pid)).collect()
}

/// Every live process, from `/proc`.
fn live_processes() -> Vec<Member> {
    let mut members = Vec::new();
    for entry in std::fs::read_dir("/proc").expect("/proc").flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        // The command name is in parentheses and may hold anything; the
        // fields after its last ')' are state, ppid, pgrp, ….
        let Some((head, tail)) = stat.rsplit_once(')') else {
            continue;
        };
        let fields: Vec<&str> = tail.split_whitespace().collect();
        let field = |i: usize| fields.get(i).and_then(|f| f.parse::<i32>().ok());
        let (Some(ppid), Some(pgrp)) = (field(1), field(2)) else {
            continue;
        };
        if fields[0] == "Z" {
            continue;
        }
        let comm = head
            .split_once('(')
            .map(|(_, c)| c.to_owned())
            .unwrap_or_default();
        let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
            continue;
        };
        let uids = status
            .lines()
            .find(|l| l.starts_with("Uid:"))
            .map(|l| {
                l.split_whitespace()
                    .skip(1)
                    .filter_map(|u| u.parse().ok())
                    .collect()
            })
            .unwrap_or_default();
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline"))
            .map(|c| String::from_utf8_lossy(&c).replace('\0', " ").trim().to_owned())
            .unwrap_or_default();
        members.push(Member {
            pid,
            ppid,
            pgrp,
            comm,
            cmdline,
            uids,
        });
    }
    members
}

/// The `seq` a `nanode send --json` printed.
fn sent_seq(out: &nanode_e2e::Output) -> i64 {
    assert_eq!(out.code(), 0, "nanode send: {}", out.stderr);
    out.records()
        .0
        .first()
        .and_then(|r| r["seq"].as_i64())
        .expect("send prints its seq")
}

/// Waits until the gated bash call of a `run` has started; returns the
/// thread.
async fn wait_for_bash(run: &mut nanode_e2e::Running) -> Uuid {
    let started = run
        .wait_for(STEP_LIMIT, "the gated bash call", |r| {
            is_event(r, "item.started") && item_of(&r["event"])["tool"] == "bash"
        })
        .await;
    thread_of(&started)
}

#[tokio::test(flavor = "multi_thread")]
async fn steer_and_queue() {
    let sys = system_or_skip!("steer_and_queue");
    let prompt = format!(
        "Wait for the go-ahead.\n\n{}",
        script(&[
            &format!("say: Waiting.\n{}", gate("go")),
            "say: Taking your note in.",
        ])
    );
    let mut run = sys.spawn_nanode(&sys.device, &["run", "--repo", REPO, "--json", &prompt]);
    let thread = wait_for_bash(&mut run).await;
    let tid = thread.to_string();

    // While the turn waits at the gate: one message steered, one queued.
    let steer = sys
        .run_nanode(
            &sys.device,
            &["send", &tid, "Also mention the tests.", "--steer", "--json"],
            STEP_LIMIT,
        )
        .await;
    let steer_seq = sent_seq(&steer);
    let queued = sys
        .run_nanode(
            &sys.device,
            &["send", &tid, "Then tidy up.", "--json"],
            STEP_LIMIT,
        )
        .await;
    let queue_seq = sent_seq(&queued);
    open_gate(&sys, "go");
    let out = run.finish(TURN_LIMIT).await;
    assert_eq!(
        out.code(),
        0,
        "nanode run: {}\nstdout:\n{}",
        out.stderr,
        out.stdout()
    );

    let events = assert_gap_free(&out.records(), &tid);
    let modes: Vec<(i64, &str)> = events
        .iter()
        .filter(|e| e["type"] == "message.user")
        .map(|e| {
            (
                e["seq"].as_i64().unwrap_or(0),
                e["data"]["mode"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(modes, [(2, "queue"), (steer_seq, "steer"), (queue_seq, "queue")]);
    let turns: Vec<&Value> = events.iter().filter(|e| e["type"] == "turn.started").collect();
    assert_eq!(turns.len(), 1, "one turn: {:#?}", types(&events));
    let first_turn = turns[0]["turn_id"].clone();
    assert_eq!(turns[0]["data"]["input_seqs"], serde_json::json!([2]));
    let consumed = |seq: i64| {
        position(&events, &format!("input.consumed of {seq}"), |e| {
            e["type"] == "input.consumed" && e["data"]["input_seq"] == seq
        })
    };
    let (steered_at, queued_at) = (consumed(steer_seq), consumed(queue_seq));
    let completed = position(&events, "turn.completed", |e| e["type"] == "turn.completed");
    for at in [steered_at, queued_at] {
        assert_eq!(events[at]["turn_id"], first_turn, "taken into the running turn");
        assert!(at < completed, "{:#?}", types(&events));
    }
    assert!(
        steered_at < queued_at,
        "the steer is taken in before the queued message: {:#?}",
        types(&events)
    );
    assert_eq!(events[completed]["data"]["status"], "completed");
    let last = events.last().and_then(|e| e["seq"].as_i64()).expect("events");

    // A message after the turn ended starts a new turn; a second client
    // follows it from where the first left off (`watch --after`).
    let mut watch = sys.spawn_nanode(
        &sys.device,
        &["watch", &tid, "--after", &last.to_string(), "--json"],
    );
    watch
        .wait_for(STEP_LIMIT, "watch's caught_up", |r| r["op"] == "caught_up")
        .await;
    let third = sys
        .run_nanode(
            &sys.device,
            &["send", &tid, "One more thing.", "--json"],
            STEP_LIMIT,
        )
        .await;
    let third_seq = sent_seq(&third);
    let started = watch
        .wait_for(TURN_LIMIT, "the second turn.started", |r| {
            is_event(r, "turn.started")
        })
        .await;
    assert_eq!(
        started["event"]["data"]["input_seqs"],
        serde_json::json!([third_seq])
    );
    let second_turn = started["event"]["turn_id"].clone();
    assert_ne!(second_turn, first_turn, "a new turn");
    watch
        .wait_for(TURN_LIMIT, "the second turn.completed", |r| {
            is_event(r, "turn.completed") && r["event"]["turn_id"] == second_turn
        })
        .await;
    let later = watch.kill().await.records().events(&tid);
    assert_eq!(
        later.first().and_then(|e| e["seq"].as_i64()),
        Some(last + 1),
        "watch --after starts right after it"
    );
    for (i, e) in later.iter().enumerate() {
        assert_eq!(e["seq"].as_i64(), Some(last + 1 + i as i64), "no gap");
    }
    sys.stop().await;
}

/// Client-protocol.md, Changing the model: a thread made on one model is
/// switched while a turn runs; that turn ends on its own model, and the
/// next runs on the new one at the chosen effort, through the real proxy.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_changes_model_from_its_next_turn() {
    let sys = system_or_skip!("a_thread_changes_model_from_its_next_turn");
    let prompt = format!(
        "Wait for the go-ahead.\n\n{}",
        script(&[
            &format!("say: Waiting.\n{}", gate("switch")),
            "say: Done on the first model."
        ])
    );
    let mut run = sys.spawn_nanode(
        &sys.device,
        &[
            "run",
            "--repo",
            REPO,
            "--model",
            "claude-opus-5-5",
            "--json",
            &prompt,
        ],
    );
    let thread = wait_for_bash(&mut run).await;
    let tid = thread.to_string();

    // Changed while the turn waits at the gate.
    let changed = sys
        .run_nanode(
            &sys.device,
            &["model", &tid, "claude-sonnet-5-5", "--effort", "low", "--json"],
            STEP_LIMIT,
        )
        .await;
    assert_eq!(changed.code(), 0, "nanode model: {}", changed.stderr);
    let shown = changed.records().0.first().cloned().expect("the thread");
    assert_eq!(
        (shown["model"].as_str(), shown["effort"].as_str()),
        (Some("claude-sonnet-5-5"), Some("low"))
    );
    open_gate(&sys, "switch");
    let out = run.finish(TURN_LIMIT).await;
    assert_eq!(
        out.code(),
        0,
        "nanode run: {}\nstdout:\n{}",
        out.stderr,
        out.stdout()
    );
    let first_turn = sys.anthropic.message_calls();
    assert!(!first_turn.is_empty());
    for call in &first_turn {
        assert_eq!(
            call.body["model"], "claude-opus-5-5",
            "the running turn kept its model"
        );
        // Pi's own effort: the thread set none.
        assert_ne!(call.body["output_config"]["effort"], "low");
    }

    // The next message runs on the new model, in the same conversation.
    let second = format!("And now?\n\n{}", script(&["say: Done on the second model."]));
    let sent = sys
        .run_nanode(&sys.device, &["send", &tid, &second, "--json"], STEP_LIMIT)
        .await;
    let seq = sent_seq(&sent);
    let started = sys
        .wait_stored_event(thread, TURN_LIMIT, "the second turn", |e| {
            e.event_type == "turn.started" && e.data["input_seqs"] == serde_json::json!([seq])
        })
        .await;
    let done = sys
        .wait_stored_event(thread, TURN_LIMIT, "the second turn's end", |e| {
            e.event_type == "turn.completed" && e.turn_id == started.turn_id
        })
        .await;
    assert_eq!(done.data["status"], "completed", "{}", done.data);
    let calls = sys.anthropic.message_calls();
    let later = &calls[first_turn.len()..];
    assert!(!later.is_empty(), "the second turn called the model");
    for call in later {
        assert_eq!(call.body["model"], "claude-sonnet-5-5");
        assert_eq!(call.body["output_config"]["effort"], "low");
        assert!(
            call.body["messages"]
                .to_string()
                .contains("Done on the first model.")
        );
    }
    sys.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn abort_stops_turn() {
    let sys = system_or_skip!("abort_stops_turn");
    let long = "This answer streams slowly, a few characters at a time, so that there is \
                plenty of time to abort it long before it is finished.";
    let prompt = format!(
        "Answer slowly.\n\n{}",
        script(&[&format!("slow: 250\nsay: {long}")])
    );
    let mut run = sys.spawn_nanode(&sys.device, &["run", "--json", &prompt]);
    let delta = run
        .wait_for(STEP_LIMIT, "the first delta", |r| r["op"] == "delta")
        .await;
    let tid = delta["thread_id"].as_str().expect("thread").to_owned();
    let abort = sys.run_nanode(&sys.device, &["abort", &tid], STEP_LIMIT).await;
    assert_eq!(abort.code(), 0, "nanode abort: {}", abort.stderr);
    let out = run.finish(TURN_LIMIT).await;
    assert_eq!(
        out.code(),
        3,
        "run exits 3 for an aborted turn: {}\nstdout:\n{}",
        out.stderr,
        out.stdout()
    );

    let events = assert_gap_free(&out.records(), &tid);
    let done = events.last().expect("events");
    assert_eq!(done["type"], "turn.completed", "{:#?}", types(&events));
    assert_eq!(done["data"]["status"], "aborted");
    assert_eq!(done["data"]["aborted_by"], "user");
    let finished = events
        .iter()
        .filter(|e| e["type"] == "item.completed")
        .any(|e| item_of(e)["text"] == long);
    assert!(!finished, "the slow answer was cut short");
    sys.stop().await;
}

/// A thread that fails before its first turn starts ends `run` with 2 and
/// the reason, instead of leaving it waiting for a turn that never comes.
#[tokio::test(flavor = "multi_thread")]
async fn run_ends_when_the_thread_fails_before_its_turn() {
    let defaults = Options::default();
    let sys = system_or_skip!(
        "run_ends_when_the_thread_fails_before_its_turn",
        Options {
            tunables: nanode_control::Tunables {
                waking_deadline: Duration::from_secs(2),
                max_wake_attempts: 1,
                ..defaults.tunables
            },
            tick_interval: Some(Duration::from_millis(200)),
            daemon_bin: Some(PathBuf::from("/nonexistent/nanoded")),
            ..defaults
        }
    );

    let out = sys.run_nanode(&sys.device, &["run", "Hello."], TURN_LIMIT).await;
    assert_eq!(
        out.code(),
        2,
        "run exits 2 for a failed thread: {}\nstdout:\n{}",
        out.stderr,
        out.stdout()
    );
    assert!(
        out.stderr
            .contains("the thread failed: the daemon did not connect in time"),
        "run says why: {}",
        out.stderr
    );

    let out = sys
        .run_nanode(&sys.device, &["run", "--json", "Hello again."], TURN_LIMIT)
        .await;
    assert_eq!(
        out.code(),
        2,
        "run --json: {}\nstdout:\n{}",
        out.stderr,
        out.stdout()
    );
    let records = out.records();
    let first = records.ops("event").first().cloned().expect("an event");
    let events = assert_gap_free(&records, &thread_of(&first).to_string());
    let last = events.last().expect("events");
    assert_eq!(last["type"], "thread.state", "{:#?}", types(&events));
    assert_eq!(last["data"]["state"], "failed");
    assert_eq!(last["data"]["detail"], "the daemon did not connect in time");
    assert!(
        !events.iter().any(|e| e["type"] == "turn.started"),
        "{:#?}",
        types(&events)
    );
    sys.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnect_misses_nothing() {
    let sys = system_or_skip!("reconnect_misses_nothing");
    let prompt = format!(
        "Wait, then report.\n\n{}",
        script(&[
            &format!("say: Waiting for the go-ahead.\n{}", gate("go")),
            "say: All of this happened while the client was offline.",
        ])
    );
    let mut run = sys.spawn_nanode(&sys.device, &["run", "--json", &prompt]);
    let thread = wait_for_bash(&mut run).await;
    let tid = thread.to_string();
    let seen_before = Records::parse(run.lines()).events(&tid).len() as i64;

    // The client loses its network; the turn goes on and ends meanwhile.
    sys.take_clients_offline();
    open_gate(&sys, "go");
    sys.wait_stored_event(thread, TURN_LIMIT, "turn.completed", |e| {
        e.event_type == "turn.completed"
    })
    .await;
    sys.restore_client_network();

    let out = run.finish(TURN_LIMIT).await;
    assert_eq!(
        out.code(),
        0,
        "nanode run: {}\nstdout:\n{}",
        out.stderr,
        out.stdout()
    );
    let records = out.records();
    assert!(
        !records.client("reconnected").is_empty(),
        "the client reconnected:\n{}",
        out.stdout()
    );
    let resubscribed = records.client("resubscribed");
    let after = resubscribed
        .first()
        .and_then(|r| r["after_seq"].as_i64())
        .expect("the client resubscribed");
    assert!(
        after >= seen_before,
        "resubscribed after the last applied seq ({after} < {seen_before})"
    );

    // Complete, gap-free and exactly what the database holds up to the
    // turn's end, where `run` stops. After it the database may already
    // hold the capsule the daemon writes once a turn ends; nothing else.
    let events = assert_gap_free(&records, &tid);
    let mut stored = sys.stored_events(thread).await;
    let end = stored
        .iter()
        .position(|e| e.event_type == "turn.completed")
        .expect("the turn completed");
    let later: Vec<&str> = stored[end + 1..].iter().map(|e| e.event_type.as_str()).collect();
    assert!(
        later.iter().all(|t| *t == "capsule.written"),
        "after the turn: {later:?}"
    );
    stored.truncate(end + 1);
    assert_eq!(events.len(), stored.len(), "{:#?}", types(&events));
    for (got, want) in events.iter().zip(&stored) {
        assert_eq!(got["seq"].as_i64(), Some(want.seq));
        assert_eq!(got["type"].as_str(), Some(want.event_type.as_str()));
        assert_eq!(
            got["turn_id"].as_str().map(str::to_owned),
            want.turn_id.map(|t| t.to_string()),
            "seq {}",
            want.seq
        );
        assert_eq!(got["data"], want.data, "seq {}", want.seq);
    }
    assert!(
        events.iter().any(|e| e["seq"].as_i64() > Some(after)),
        "events arrived after the reconnect"
    );
    sys.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_clients_see_the_same() {
    let sys = system_or_skip!("two_clients_see_the_same");
    let tablet = sys.new_device("tablet");
    let login = sys.login(&tablet, &sys.user).await;
    assert!(login.status.success(), "{}", login.stderr);
    assert_ne!(tablet.device_id(), sys.device.device_id(), "two devices");

    let prompt = format!(
        "Look around.\n\n{}",
        script(&[
            &format!("say: Looking.\n{}", gate("go")),
            "bash: ls && git log --oneline",
            "say: That is the repository.",
        ])
    );
    let mut run = sys.spawn_nanode(&sys.device, &["run", "--repo", REPO, "--json", &prompt]);
    let thread = wait_for_bash(&mut run).await;
    let tid = thread.to_string();
    // The second device joins mid-turn, from the start of the history.
    let mut watch = sys.spawn_nanode(&tablet, &["watch", &tid, "--from-start", "--json"]);
    watch
        .wait_for(STEP_LIMIT, "the tablet's caught_up", |r| r["op"] == "caught_up")
        .await;
    open_gate(&sys, "go");
    let out = run.finish(TURN_LIMIT).await;
    assert_eq!(
        out.code(),
        0,
        "nanode run: {}\nstdout:\n{}",
        out.stderr,
        out.stdout()
    );
    watch
        .wait_for(TURN_LIMIT, "the tablet's turn.completed", |r| {
            is_event(r, "turn.completed")
        })
        .await;
    let watched = watch.kill().await;

    let phone_log = assert_gap_free(&out.records(), &tid);
    let mut tablet_log = assert_gap_free(&watched.records(), &tid);
    // `run` stops at the turn's end; the tablet, killed after it, may also
    // have the capsule the daemon writes once a turn ends, and nothing else.
    let end = position(&tablet_log, "turn.completed", |e| e["type"] == "turn.completed");
    let later: Vec<&Value> = tablet_log[end + 1..].iter().map(|e| &e["type"]).collect();
    assert!(
        later.iter().all(|t| *t == "capsule.written"),
        "after the turn: {later:?}"
    );
    tablet_log.truncate(end + 1);
    assert_eq!(phone_log, tablet_log, "both devices hold the same log");
    assert_eq!(
        phone_log.last().map(|e| e["type"].clone()),
        Some(Value::from("turn.completed"))
    );

    // Another user cannot see the thread: it answers as if it did not exist.
    let stranger = sys.create_user();
    let laptop = sys.new_device("stranger");
    let login = sys.login(&laptop, &stranger).await;
    assert!(login.status.success(), "{}", login.stderr);
    let events = sys
        .run_nanode(&laptop, &["events", &tid, "--json"], STEP_LIMIT)
        .await;
    assert_eq!(events.code(), 1, "{}", events.stdout());
    assert!(events.lines.is_empty(), "{}", events.stdout());
    assert!(
        events.stderr.contains("thread_not_found") && events.stderr.contains("404"),
        "{}",
        events.stderr
    );
    let watch = sys
        .run_nanode(&laptop, &["watch", &tid, "--json"], STEP_LIMIT)
        .await;
    assert_eq!(watch.code(), 1, "{}", watch.stdout());
    assert!(watch.stderr.contains("thread_not_found"), "{}", watch.stderr);
    assert!(
        Records::parse(&watch.lines).events(&tid).is_empty(),
        "the stranger saw no event"
    );
    sys.stop().await;
}
