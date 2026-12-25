//! Unit tests of the subagents: reading a child's records, the answer, the
//! arguments, the fork's copy check, and the limits and lifetime with a
//! fake child (a shell script that prints records). The children run as
//! `nobody` when the tests run as root, as the test's user otherwise. Real
//! Pi children are in `tests/agents.rs`.

use super::answer::{Reading, Seen};
use super::*;

use std::os::unix::fs::PermissionsExt;

/// How long any one thing a test waits for may take.
const PATIENCE: Duration = Duration::from_secs(30);

fn assistant(text: &str, stop: &str, error: Option<&str>) -> Value {
    let mut m = json!({
        "role": "assistant",
        "content": [{"type": "thinking", "thinking": "hmm"}, {"type": "text", "text": text}],
        "stopReason": stop,
        "usage": {"input": 10, "output": 5, "cacheRead": 100, "cacheWrite": 7},
    });
    if let Some(e) = error {
        m["errorMessage"] = json!(e);
    }
    json!({"type": "message_end", "message": m})
}

fn settled() -> Value {
    json!({"type": "agent_settled", "aborted": false})
}

fn read(records: &[Value]) -> Reading {
    let mut r = Reading::default();
    for record in records {
        r.record(record);
    }
    r
}

#[test]
fn the_final_message_is_the_answer_and_usage_is_summed() {
    let r = read(&[
        json!({"type": "session", "id": "x"}),
        json!({"type": "message_end", "message": {"role": "user", "content": "do it"}}),
        assistant("looking", "toolUse", None),
        assistant("Found it in src/a.rs.", "stop", None),
        settled(),
    ]);
    let (text, failed) = answer(&r, None, Some("exit status: 0"), &Limits::default());
    assert!(!failed);
    assert_eq!(text, "Found it in src/a.rs.");
    assert_eq!(
        r.usage,
        HarnessUsage {
            input_tokens: 20,
            output_tokens: 10,
            cache_read_tokens: 200,
            cache_write_tokens: 14,
            model_calls: 2,
        }
    );
}

#[test]
fn a_child_without_a_usable_final_message_fails_and_says_why() {
    let limits = Limits::default();
    // The model call failed: Pi exits 0 all the same.
    let r = read(&[
        assistant("", "error", Some("400 bad request: too long")),
        settled(),
    ]);
    let (text, failed) = answer(&r, None, Some("exit status: 0"), &limits);
    assert!(failed);
    assert!(
        text.starts_with("The subagent ended without a final message"),
        "{text}"
    );
    assert!(text.contains("400 bad request: too long"), "{text}");

    let r = read(&[assistant("partial", "aborted", None), settled()]);
    let (text, failed) = answer(&r, None, None, &limits);
    assert!(failed && text.contains("aborted"), "{text}");

    let r = read(&[settled()]);
    let (text, failed) = answer(&r, None, None, &limits);
    assert!(failed && text.contains("no answer"), "{text}");

    let r = read(&[assistant("  \n", "stop", None), settled()]);
    let (text, failed) = answer(&r, None, None, &limits);
    assert!(failed && text.contains("no text"), "{text}");

    // Killed, or crashed: no `agent_settled`, whatever it said before.
    let r = read(&[assistant("almost done", "stop", None)]);
    let (text, failed) = answer(&r, None, Some("exit status: 143"), &limits);
    assert!(failed && text.contains("exit status: 143"), "{text}");

    let r = read(&[assistant("working on it", "toolUse", None)]);
    let (text, failed) = answer(&r, Some(&Why::Timeout), None, &limits);
    assert!(failed);
    assert_eq!(
        text,
        "The subagent ended without a final message: timed out after 30 minutes."
    );
    let (text, _) = answer(&r, Some(&Why::Gone), None, &limits);
    assert!(text.contains("aborted"), "{text}");
}

#[test]
fn an_answer_given_before_the_time_limit_is_kept() {
    // It settled with its answer, and its time ran out while it exited.
    let r = read(&[
        assistant("All checked: 3 failures in src/b.rs.", "stop", None),
        settled(),
    ]);
    let limits = Limits::default();
    for why in [Why::Timeout, Why::Stopped("the machine is stopping".to_owned())] {
        let (text, failed) = answer(&r, Some(&why), Some("signal: 15"), &limits);
        assert!(!failed, "{why:?}: {text}");
        assert_eq!(text, "All checked: 3 failures in src/b.rs.");
    }
}

#[test]
fn a_final_message_cut_at_the_output_limit_says_so() {
    let limits = Limits::default();
    let r = read(&[
        assistant("The findings so far: a, b, and", "length", None),
        settled(),
    ]);
    let (text, failed) = answer(&r, None, None, &limits);
    assert!(!failed, "the text is kept");
    assert_eq!(
        text,
        "The findings so far: a, b, and\n\n[Nanode: the subagent's final message was cut off at the output limit \
         and may be incomplete]"
    );
    let r = read(&[assistant("odd", "pause_turn", None), settled()]);
    let (text, failed) = answer(&r, None, None, &limits);
    assert!(!failed);
    assert!(
        text.starts_with("odd\n\n[Nanode:") && text.contains("`pause_turn`"),
        "{text}"
    );
    // Long and cut: the note still fits under the cap.
    let long = "x".repeat(30 * 1024);
    let r = read(&[assistant(&long, "length", None), settled()]);
    let (text, _) = answer(&r, None, None, &limits);
    assert!(text.len() <= RESULT_CAP, "{}", text.len());
    assert!(
        text.ends_with("may be incomplete]"),
        "{}",
        &text[text.len() - 80..]
    );
    assert!(text.contains("at most 24 KiB is kept]"));
}

#[test]
fn a_long_final_message_keeps_its_start_and_says_it_was_cut() {
    let long = "é".repeat(20 * 1024);
    let r = read(&[assistant(&long, "stop", None), settled()]);
    let (text, failed) = answer(&r, None, None, &Limits::default());
    assert!(!failed);
    assert!(text.len() <= RESULT_CAP, "{}", text.len());
    assert!(text.starts_with("éé"));
    assert!(
        text.ends_with("at most 24 KiB is kept]"),
        "{}",
        &text[text.len() - 120..]
    );
    assert!(text.contains(&format!("it was {} bytes", long.len())));
}

#[test]
fn tool_records_go_to_the_core_and_nothing_else_does() {
    let mut r = Reading::default();
    for kind in [
        "tool_execution_start",
        "tool_execution_update",
        "tool_execution_end",
    ] {
        assert_eq!(r.record(&json!({"type": kind, "toolCallId": "c1"})), Seen::Tool);
    }
    for kind in ["message_update", "turn_start", "agent_start", "message_start"] {
        assert_eq!(r.record(&json!({"type": kind})), Seen::Other);
    }
}

fn main_args() -> Vec<String> {
    [
        "--mode",
        "rpc",
        "--session-dir",
        "/h/pi-sessions",
        "--session-id",
        "0193-thread",
        "--provider",
        "nanode",
        "--model",
        "claude-x",
        "--no-approve",
        "--no-extensions",
        "-e",
        "/opt/ext/index.ts",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect()
}

#[test]
fn a_child_is_launched_with_the_main_pis_flags() {
    let id = Uuid::nil();
    let fresh = child_args(
        &main_args(),
        Path::new("/h/pi-agents"),
        &Session::Fresh(id),
        "[Nanode: you are a subagent]\n…",
    );
    assert_eq!(
        fresh.join(" "),
        format!(
            "--mode json -p --session-dir /h/pi-agents --session-id {id} --provider nanode --model claude-x \
             --no-approve --no-extensions -e /opt/ext/index.ts --tools read,bash,edit,write,grep,find,ls \
             [Nanode: you are a subagent]\n…"
        )
    );
    let fork = child_args(
        &main_args(),
        Path::new("/h/pi-agents"),
        &Session::Fork(PathBuf::from("/h/pi-agents/fork_1.jsonl")),
        "[Nanode: you are a fork]",
    );
    assert_eq!(
        fork.join(" "),
        "--mode json -p --session-dir /h/pi-agents --session /h/pi-agents/fork_1.jsonl --provider nanode \
         --model claude-x --no-approve --no-extensions -e /opt/ext/index.ts [Nanode: you are a fork]"
    );
    assert!(FRESH_PREAMBLE.starts_with('[') && FORK_PREAMBLE.starts_with('['));
}

#[test]
fn a_forks_copy_must_be_a_plain_file_in_the_childrens_directory() {
    let tmp = tempfile::tempdir().expect("tmp");
    let dir = tmp.path().join("pi-agents");
    std::fs::create_dir(&dir).expect("dir");
    let good = dir.join("fork_1.jsonl");
    std::fs::write(&good, "{}\n").expect("write");
    let given = good.to_string_lossy().into_owned();
    assert_eq!(check_fork_file(&dir, &given).expect("good"), good);

    let outside = tmp.path().join("secret.jsonl");
    std::fs::write(&outside, "x").expect("write");
    std::os::unix::fs::symlink(&outside, dir.join("link.jsonl")).expect("symlink");
    std::fs::create_dir(dir.join("sub.jsonl")).expect("dir");
    std::fs::create_dir(dir.join("deeper")).expect("dir");
    std::fs::write(dir.join("deeper/f.jsonl"), "x").expect("write");
    std::fs::write(dir.join("notes.txt"), "x").expect("write");
    let d = dir.to_string_lossy().into_owned();
    for bad in [
        format!("{d}/link.jsonl"),
        format!("{d}/sub.jsonl"),
        format!("{d}/deeper/f.jsonl"),
        format!("{d}/../secret.jsonl"),
        format!("{d}/./fork_1.jsonl"),
        format!("{d}/missing.jsonl"),
        format!("{d}/notes.txt"),
        outside.to_string_lossy().into_owned(),
        "fork_1.jsonl".to_owned(),
        String::new(),
    ] {
        let e = check_fork_file(&dir, &bad).expect_err(&bad);
        assert_eq!(e.code, codes::INVALID_REQUEST.into(), "{bad}");
    }
}

// ---- With a fake child -----------------------------------------------------

/// A fake Pi: says it started (touches `started-<agent id>`), waits for
/// `release-<agent id>` (or not at all when `FAKE_NO_WAIT` is set), then
/// answers with its id, or with a failed model call when `FAKE_FAIL` is set.
const FAKE: &str = r#"#!/bin/sh
echo '{"type":"session","version":3}'
echo $$ > "$FAKE_DIR/pid-$NANODE_AGENT_ID"
touch "$FAKE_DIR/started-$NANODE_AGENT_ID"
echo '{"type":"tool_execution_start","toolCallId":"c1","toolName":"bash","args":{"command":"ls"}}'
if [ -z "$FAKE_NO_WAIT" ]; then
  while [ ! -e "$FAKE_DIR/release-$NANODE_AGENT_ID" ]; do sleep 0.05; done
fi
echo '{"type":"tool_execution_end","toolCallId":"c1","toolName":"bash","result":{"content":[]},"isError":false}'
if [ -n "$FAKE_FAIL" ]; then
  echo '{"type":"message_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"overloaded","usage":{"input":1,"output":0}}}'
else
  echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"done '"$NANODE_AGENT_ID"'"}],"stopReason":"stop","usage":{"input":3,"output":4}}}'
fi
echo '{"type":"agent_settled","aborted":false}'
"#;

struct Place {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    fake: PathBuf,
    /// Where the fake child leaves its marks; open to everyone.
    marks: PathBuf,
    user: Option<crate::users::AgentUser>,
}

impl Place {
    fn new(test: &str) -> Option<Self> {
        let user = if nix::unistd::Uid::effective().is_root() {
            match nix::unistd::User::from_name("nobody") {
                Ok(Some(u)) => Some(crate::users::AgentUser {
                    name: u.name,
                    uid: u.uid.as_raw(),
                    gid: u.gid.as_raw(),
                    home: None,
                }),
                _ => {
                    eprintln!("SKIPPED {test}: no user nobody");
                    return None;
                }
            }
        } else {
            None
        };
        let tmp = tempfile::tempdir().expect("tmp");
        std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o755)).expect("mode");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(home.join("run")).expect("run");
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o711)).expect("mode");
        let fake = tmp.path().join("fake-pi");
        std::fs::write(&fake, FAKE).expect("write");
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("mode");
        let marks = tmp.path().join("marks");
        std::fs::create_dir(&marks).expect("dir");
        std::fs::set_permissions(&marks, std::fs::Permissions::from_mode(0o777)).expect("mode");
        Some(Self {
            _tmp: tmp,
            home,
            fake,
            marks,
            user,
        })
    }

    fn agents(&self, limits: Limits, extra_env: &[(&str, &str)]) -> (Agents, Arc<Mutex<Vec<Report>>>) {
        let agents = Agents::new(Runner::new(self.user.clone()), &self.home, limits);
        let reports = Arc::new(Mutex::new(Vec::new()));
        let seen = reports.clone();
        agents.report_to(move |r| lock(&seen).push(r));
        let mut env = vec![
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("FAKE_DIR".to_owned(), self.marks.to_string_lossy().into_owned()),
        ];
        env.extend(extra_env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
        agents.turn_started(
            Uuid::now_v7(),
            Launch {
                program: self.fake.clone(),
                args: main_args(),
                cwd: PathBuf::from("/"),
                env,
                fds: Vec::new(),
            },
        );
        (agents, reports)
    }

    fn started(&self, id: &str) -> bool {
        self.marks.join(format!("started-{id}")).exists()
    }

    fn release(&self, id: &str) {
        std::fs::write(self.marks.join(format!("release-{id}")), "").expect("release");
    }

    fn pid(&self, id: &str) -> i32 {
        std::fs::read_to_string(self.marks.join(format!("pid-{id}")))
            .expect("pid")
            .trim()
            .parse()
            .expect("number")
    }
}

fn params(id: &str) -> RunParams {
    RunParams {
        item_id: id.to_owned(),
        prompt: format!("do job {id}"),
        context: None,
        session_file: None,
    }
}

type Run = tokio::task::JoinHandle<Result<Answer, ErrorInfo>>;

fn start(agents: &Agents, id: &str) -> (Run, watch::Sender<bool>) {
    let (gone_tx, gone) = watch::channel(false);
    let agents = agents.clone();
    let p = params(id);
    (tokio::spawn(async move { agents.run(p, gone).await }), gone_tx)
}

async fn until(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn alive(pid: i32) -> bool {
    crate::process::table::stat(pid).is_some()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn four_run_at_once_and_the_rest_wait_in_order() {
    let Some(place) = Place::new("four_run_at_once_and_the_rest_wait_in_order") else {
        return;
    };
    let (agents, reports) = place.agents(Limits::default(), &[]);
    let mut runs = Vec::new();
    for i in 0..6 {
        runs.push(start(&agents, &format!("a{i}")));
        // Each one asks for its place before the next.
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    until("four children", || {
        (0..4).all(|i| place.started(&format!("a{i}")))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!place.started("a4") && !place.started("a5"));
    place.release("a2");
    until("the fifth child", || place.started("a4")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !place.started("a5"),
        "the sixth started before the fifth's place came"
    );
    for i in [0, 1, 3, 4, 5] {
        place.release(&format!("a{i}"));
    }
    for (i, (run, _gone)) in runs.into_iter().enumerate() {
        let answer = run.await.expect("join").expect("answer");
        assert!(!answer.failed, "{answer:?}");
        assert_eq!(answer.text, format!("done a{i}"));
        assert_eq!(answer.usage.model_calls, 1);
        assert_eq!(answer.usage.input_tokens, 3);
    }
    let reports = lock(&reports);
    let tools = reports
        .iter()
        .filter(|r| matches!(r, Report::Tool { agent_id, .. } if agent_id == "a0"))
        .count();
    assert_eq!(tools, 2, "a0's tool start and end");
    let ended = reports
        .iter()
        .filter(|r| matches!(r, Report::Ended { .. }))
        .count();
    assert_eq!(ended, 6);
    // Their session files are gone.
    assert_eq!(std::fs::read_dir(agents.dir()).expect("dir").count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_turn_starts_at_most_its_limit() {
    let Some(place) = Place::new("a_turn_starts_at_most_its_limit") else {
        return;
    };
    let limits = Limits {
        max_per_turn: 2,
        ..Limits::default()
    };
    let (agents, _) = place.agents(limits, &[("FAKE_NO_WAIT", "1")]);
    for id in ["b0", "b1"] {
        let (run, _gone) = start(&agents, id);
        assert!(!run.await.expect("join").expect("answer").failed);
    }
    let (run, _gone) = start(&agents, "b2");
    let e = run.await.expect("join").expect_err("refused");
    assert_eq!(e.code, codes::QUOTA_EXCEEDED.into());
    assert!(e.message.contains("already started 2 subagents"), "{e:?}");
    assert!(!place.started("b2"));
    // The next turn starts afresh; with no turn, nothing starts.
    agents.turn_ended();
    let (run, _gone) = start(&agents, "b3");
    let e = run.await.expect("join").expect_err("no turn");
    assert!(e.message.contains("no turn"), "{e:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_abort_ends_a_wait_and_a_running_child() {
    let Some(place) = Place::new("an_abort_ends_a_wait_and_a_running_child") else {
        return;
    };
    let limits = Limits {
        max_running: 1,
        grace: Duration::from_millis(500),
        ..Limits::default()
    };
    let (agents, reports) = place.agents(limits, &[]);
    let (first, first_gone) = start(&agents, "c0");
    until("the first child", || place.started("c0")).await;
    let (second, second_gone) = start(&agents, "c1");
    tokio::time::sleep(Duration::from_millis(200)).await;
    second_gone.send_replace(true);
    let e = tokio::time::timeout(PATIENCE, second)
        .await
        .expect("prompt")
        .expect("join")
        .expect_err("aborted while waiting");
    assert!(e.message.contains("aborted before"), "{e:?}");
    assert!(!place.started("c1"));

    let pid = place.pid("c0");
    assert!(alive(pid));
    let asked = Instant::now();
    first_gone.send_replace(true);
    let answer = tokio::time::timeout(PATIENCE, first)
        .await
        .expect("prompt")
        .expect("join")
        .expect("answer");
    assert!(asked.elapsed() < Duration::from_secs(5), "{:?}", asked.elapsed());
    assert!(answer.failed && answer.text.contains("aborted"), "{answer:?}");
    assert!(!alive(pid), "the child is gone");
    assert_eq!(agents.running(), 0);
    assert!(
        lock(&reports)
            .iter()
            .any(|r| matches!(r, Report::Ended { agent_id, .. } if agent_id == "c0"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_child_past_its_time_or_its_turn_is_ended() {
    let Some(place) = Place::new("a_child_past_its_time_or_its_turn_is_ended") else {
        return;
    };
    let limits = Limits {
        timeout: Duration::from_millis(700),
        grace: Duration::from_millis(300),
        ..Limits::default()
    };
    let (agents, _) = place.agents(limits, &[]);
    let (run, _gone) = start(&agents, "d0");
    let answer = run.await.expect("join").expect("answer");
    assert!(answer.failed);
    assert_eq!(
        answer.text,
        "The subagent ended without a final message: timed out after 700 ms."
    );
    assert!(!alive(place.pid("d0")));

    let limits = Limits {
        grace: Duration::from_millis(300),
        ..Limits::default()
    };
    let (agents, _) = place.agents(limits, &[]);
    let (run, _gone) = start(&agents, "d1");
    until("the child", || place.started("d1")).await;
    agents.turn_ended();
    let answer = run.await.expect("join").expect("answer");
    assert!(answer.failed && answer.text.contains("turn ended"), "{answer:?}");
    assert!(!alive(place.pid("d1")));

    let (agents, _) = place.agents(Limits::default(), &[("FAKE_NO_WAIT", "1"), ("FAKE_FAIL", "1")]);
    let (run, _gone) = start(&agents, "d2");
    let answer = run.await.expect("join").expect("answer");
    assert!(answer.failed && answer.text.contains("overloaded"), "{answer:?}");
    assert_eq!(answer.usage.model_calls, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_ends_every_child() {
    let Some(place) = Place::new("shutdown_ends_every_child") else {
        return;
    };
    let limits = Limits {
        grace: Duration::from_millis(300),
        ..Limits::default()
    };
    let (agents, _) = place.agents(limits, &[]);
    let (run, _gone) = start(&agents, "e0");
    until("the child", || place.started("e0")).await;
    let pid = place.pid("e0");
    tokio::time::timeout(PATIENCE, agents.shutdown())
        .await
        .expect("shutdown");
    assert!(!alive(pid));
    let answer = run.await.expect("join").expect("answer");
    assert!(answer.failed && answer.text.contains("stopping"), "{answer:?}");
    let (run, _gone) = start(&agents, "e1");
    assert!(run.await.expect("join").is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refusal_ends_the_waits_and_starts_nothing() {
    let Some(place) = Place::new("a_refusal_ends_the_waits_and_starts_nothing") else {
        return;
    };
    let limits = Limits {
        max_running: 1,
        grace: Duration::from_millis(300),
        ..Limits::default()
    };
    let (agents, _) = place.agents(limits, &[]);
    let (first, _first_gone) = start(&agents, "f0");
    until("the first child", || place.started("f0")).await;
    let (second, _second_gone) = start(&agents, "f1");
    tokio::time::sleep(Duration::from_millis(200)).await;
    // As the core does when the firewall goes away: refused, then ended.
    agents.refuse("unsafe to run".to_owned());
    agents.end_all("the machine's firewall went away");
    let e = tokio::time::timeout(PATIENCE, second)
        .await
        .expect("prompt")
        .expect("join")
        .expect_err("refused while it waited");
    assert!(e.message.contains("unsafe to run"), "{e:?}");
    let answer = first.await.expect("join").expect("answer");
    assert!(answer.failed && answer.text.contains("firewall"), "{answer:?}");
    // The place the first child freed started nothing.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!place.started("f1"));
    assert_eq!(agents.running(), 0);
    let (third, _gone) = start(&agents, "f2");
    assert!(third.await.expect("join").is_err());
    assert!(!place.started("f2"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_children_use_is_counted_for_their_turn_once() {
    let Some(place) = Place::new("what_children_use_is_counted_for_their_turn_once") else {
        return;
    };
    let (agents, reports) = place.agents(Limits::default(), &[("FAKE_NO_WAIT", "1")]);
    for id in ["g0", "g1"] {
        let (run, _gone) = start(&agents, id);
        assert!(!run.await.expect("join").expect("answer").failed);
    }
    let turn = lock(&reports)
        .iter()
        .find_map(|r| match r {
            Report::Ended { turn, .. } => Some(*turn),
            _ => None,
        })
        .expect("ended");
    assert_eq!(
        agents.take_usage(Uuid::now_v7()),
        HarnessUsage::default(),
        "another turn's"
    );
    let used = agents.take_usage(turn);
    assert_eq!(used.model_calls, 2);
    assert_eq!(used.input_tokens, 6);
    assert_eq!(used.output_tokens, 8);
    assert_eq!(agents.take_usage(turn), HarnessUsage::default(), "taken once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_given_up_before_it_runs_uses_nothing() {
    let Some(place) = Place::new("a_call_given_up_before_it_runs_uses_nothing") else {
        return;
    };
    let limits = Limits {
        max_per_turn: 1,
        ..Limits::default()
    };
    let (agents, _) = place.agents(limits, &[("FAKE_NO_WAIT", "1")]);
    let (gone_tx, gone) = watch::channel(true);
    let e = agents.run(params("h0"), gone).await.expect_err("given up");
    assert!(e.message.contains("aborted before"), "{e:?}");
    drop(gone_tx);
    // The turn's one start is still there.
    let (run, _gone) = start(&agents, "h1");
    assert!(!run.await.expect("join").expect("answer").failed);
    assert!(!place.started("h0"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_abort_while_the_call_is_awaited_ends_the_wait() {
    let Some(place) = Place::new("an_abort_while_the_call_is_awaited_ends_the_wait") else {
        return;
    };
    let limits = Limits {
        max_per_turn: 1,
        ..Limits::default()
    };
    let (agents, _) = place.agents(limits, &[("FAKE_NO_WAIT", "1")]);
    let calls = Calls::default();
    // The call is not seen running (yet): the request waits for it, until
    // its connection closes.
    let (client, server) = tokio::io::duplex(1024);
    let (read, write) = tokio::io::split(server);
    let (a, c) = (agents.clone(), calls.clone());
    let served = tokio::spawn(async move {
        serve_run(&a, &c, json!({"item_id": "toolu_x", "prompt": "p"}), read, write).await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let asked = Instant::now();
    drop(client);
    tokio::time::timeout(Duration::from_secs(2), served)
        .await
        .expect("ended with the connection, not after the wait")
        .expect("join")
        .expect("served");
    assert!(asked.elapsed() < SEEN_WAIT);
    // It started nothing and used none of the turn's starts.
    let (run, _gone) = start(&agents, "i0");
    assert!(!run.await.expect("join").expect("answer").failed);
}
