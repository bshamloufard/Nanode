//! Capsules end to end: the real `nanoded` and the real Pi (pinned in
//! `harness/`) write capsules to an in-test object store through the
//! in-test control plane, and restore them into a sandbox at another path.
//! Skipped, with a message, when `harness/node_modules` is absent.

mod common;

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{Cp, NextWelcome, ROOT_AGENT, Sandbox, Setup, local_call};
use nanode_proto::MessageMode;
use nanode_proto::capsule::OmittedReason;
use nanode_proto::daemon::{
    CapsuleWriteReason, CapsuleWriteResult, ControlCall, HarnessStatus, Shutdown, StartKind,
};
use serde_json::{Value, json};

macro_rules! pi_or_skip {
    ($name:expr) => {
        match common::pi($name) {
            Some(pi) => pi,
            None => return,
        }
    };
}

/// `git <args>` in `dir`, as the test process, ignoring its own config.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "safe.directory=*"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// What a repository looks like from outside: head, branch, index, the
/// working tree's changes, and the untracked files.
fn repo_state(dir: &Path) -> Vec<String> {
    vec![
        git(dir, &["rev-parse", "HEAD"]),
        git(dir, &["symbolic-ref", "-q", "HEAD"]),
        git(dir, &["diff", "--cached", "--binary"]),
        git(dir, &["diff", "--binary"]),
        git(dir, &["ls-files", "--others", "--exclude-standard"]),
    ]
}

/// The result of a `capsule.write`, which must have succeeded.
async fn written(cp: &Cp, id: u64) -> CapsuleWriteResult {
    let res = cp.wait_response(id).await;
    assert!(res.ok, "capsule.write failed: {:?}", res.error);
    res.result_as().expect("a capsule.write result")
}

async fn completed_turn(cp: &Cp, seq: i64) {
    let started = cp
        .wait_event("turn.started", |e| e.data["input_seqs"] == json!([seq]))
        .await;
    let turn = started.turn_id.expect("turn id");
    cp.wait_event("turn.completed", |e| e.turn_id == Some(turn)).await;
}

/// A second sandbox at another path whose daemon is welcomed with a
/// restore of capsule `n`.
fn restored_sandbox(cp: &Cp, pi: PathBuf, n: i64, env: &[(&str, &str)]) -> (Sandbox, common::Daemon) {
    let mut sb = Sandbox::new(pi);
    sb.write_boot(cp, "tok-boot-2");
    cp.set_next_welcome(NextWelcome {
        restore: Some(cp.restore_of(n)),
        ..NextWelcome::default()
    });
    let daemon = sb.spawn(env);
    (sb, daemon)
}

/// The session log in a sandbox's Pi session directory.
fn session_log(home: &Path) -> PathBuf {
    std::fs::read_dir(home.join("pi-sessions"))
        .expect("the session directory")
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .expect("a session log")
}

/// Every path under `dir` (itself included) not owned by `uid`.
fn not_owned_by(dir: &Path, uid: u32) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(path) = stack.pop() {
        let meta = std::fs::symlink_metadata(&path).expect("metadata");
        if meta.uid() != uid {
            out.push(path.clone());
        }
        if meta.is_dir() {
            for entry in std::fs::read_dir(&path).expect("read_dir").flatten() {
                stack.push(entry.path());
            }
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn a_capsule_restores_at_another_path_and_pi_resumes_the_conversation() {
    let pi = pi_or_skip!("a_capsule_restores_at_another_path_and_pi_resumes_the_conversation");
    let s = Setup::start(pi.clone(), true, &[ROOT_AGENT]).await;
    let repo = s.sb.workspace.join("r");
    let notes = s.sb.home.join("notes.md");
    assert_eq!(std::fs::read_to_string(&notes).expect("notes.md is created"), "");

    // A turn leaves staged, unstaged, untracked and secret changes, and notes.
    s.cp.input(
        1,
        MessageMode::Queue,
        &format!(
            "BASH:cd {} && printf 'staged\\n' >> README.md && git add README.md && printf 'unstaged\\n' >> README.md \
             && printf 'new\\n' > untracked.txt && printf 'KEY=nanode-dummy-1\\n' > .env \
             && printf 'the word is pineapple\\n' > {}",
            repo.display(),
            notes.display()
        ),
    );
    completed_turn(&s.cp, 1).await;
    // The end of the turn writes a capsule.
    s.cp.wait("a capsule after the turn", |cp| cp.manifests().first().cloned())
        .await;

    // Set-up steps, through the socket as the extension sends them.
    let socket = s.sb.socket();
    let first = local_call(
        &socket,
        "record_setup_step",
        json!({"command": "touch recipe-ran"}),
    )
    .await;
    assert_eq!(
        first,
        json!({"ok": true, "result": {"recorded": true, "new": true}})
    );
    let again = local_call(
        &socket,
        "record_setup_step",
        json!({"command": "touch recipe-ran"}),
    )
    .await;
    assert_eq!(again["result"]["new"], false);
    let failing = local_call(&socket, "record_setup_step", json!({"command": "exit 3"})).await;
    assert_eq!(failing["ok"], true);
    let empty = local_call(&socket, "record_setup_step", json!({"command": "  "})).await;
    assert_eq!(empty["ok"], false);

    let id = s.cp.capsule_write();
    let result = written(&s.cp, id).await;
    assert!(!result.skipped, "the steps are a change");
    let n = result.capsule_n;
    let manifest = s.cp.manifests().last().cloned().expect("a manifest");
    assert_eq!(manifest.n, Some(n));
    assert_eq!(manifest.thread_id, s.cp.thread_id());
    assert_eq!(manifest.last_input_seq, 1);
    assert_eq!(manifest.env.installed.steps, vec!["touch recipe-ran", "exit 3"]);
    assert_eq!(manifest.repos.len(), 1);
    assert_eq!(manifest.repos[0].path, "r");
    assert!(manifest.notes.is_some());
    assert!(
        manifest
            .omitted
            .iter()
            .any(|o| o.path == "r/.env" && o.reason == OmittedReason::SecretFile),
        "{:?}",
        manifest.omitted
    );
    let before = repo_state(&repo);
    // A capsule was just written.
    s.cp.wait_status(|st| st.turn_id.is_none() && !st.dirty).await;

    // Unchanged: skipped, nothing uploaded.
    let puts = s.cp.puts();
    let again = written(&s.cp, s.cp.capsule_write()).await;
    assert!(again.skipped);
    assert_eq!(again.capsule_n, n);
    assert_eq!(s.cp.puts(), puts);
    assert_eq!(
        repo_state(&repo),
        before,
        "writing changed nothing in the repository"
    );

    // Another sandbox, at another path, restores it.
    let mut daemon = s.daemon;
    daemon.kill().await;
    let model_calls = s.cp.model_requests().len();
    let (sb2, _daemon2) = restored_sandbox(&s.cp, pi, n, &[ROOT_AGENT]);
    let done =
        s.cp.wait("restore.done", |cp| cp.restore_dones().first().cloned())
            .await;
    assert!(done.ok, "{:?}", done.error);
    assert_eq!(done.capsule_n, n);
    assert_eq!(done.last_input_seq, 1);
    assert!(done.warnings.is_empty(), "{:?}", done.warnings);
    assert_eq!(s.cp.hellos().last().expect("hello").start, StartKind::Fresh);

    let repo2 = sb2.workspace.join("r");
    assert_ne!(repo, repo2);
    let mut expected = before.clone();
    assert_eq!(expected[4], ".env\nuntracked.txt\n");
    expected[4] = "untracked.txt\n".into();
    assert_eq!(repo_state(&repo2), expected, "the repository is rebuilt exactly");
    assert!(!repo2.join(".env").exists(), "a secret file is not carried");
    assert_eq!(
        std::fs::read_to_string(sb2.home.join("notes.md")).expect("notes"),
        "the word is pineapple\n"
    );
    let header: Value = serde_json::from_str(
        std::fs::read_to_string(session_log(&sb2.home))
            .expect("session")
            .lines()
            .next()
            .expect("a header"),
    )
    .expect("json");
    assert_eq!(
        header["cwd"],
        repo2
            .canonicalize()
            .expect("canonical")
            .to_string_lossy()
            .as_ref()
    );
    let notice =
        s.cp.wait_event("notice", |e| e.data["code"] == "files_not_restored")
            .await;
    assert!(
        notice.data["message"]
            .as_str()
            .is_some_and(|m| m.contains("r/.env")),
        "{:?}",
        notice.data
    );

    // The recipe runs in the background: one step works, one fails.
    s.cp.wait("the recipe's step", |_| {
        sb2.workspace.join("recipe-ran").exists().then_some(())
    })
    .await;
    let failed =
        s.cp.wait_event("notice", |e| {
            e.data["code"] == "setup_step_failed"
                && e.data["message"].as_str().is_some_and(|m| m.contains("exit 3"))
        })
        .await;
    assert_eq!(failed.data["level"], "warning");

    // Pi resumes the conversation: the next model call carries the first.
    let conn = s.cp.connections();
    s.cp.wait("the harness running", |cp| {
        cp.statuses_on(conn)
            .into_iter()
            .find(|st| st.harness == HarnessStatus::Running)
    })
    .await;
    s.cp.input(2, MessageMode::Queue, "What is the word?");
    completed_turn(&s.cp, 2).await;
    let calls = s.cp.model_requests();
    let resumed = calls.get(model_calls).expect("a model call after the restore");
    let messages = resumed.body["messages"].as_array().expect("messages");
    assert!(messages.len() >= 4, "{messages:?}");
    assert!(
        resumed.body["messages"]
            .to_string()
            .contains("the word is pineapple"),
        "the earlier conversation is in the next model call"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restore_offered_again_runs_once_and_its_result_is_sent_again() {
    let pi = pi_or_skip!("a_restore_offered_again_runs_once_and_its_result_is_sent_again");
    let s = Setup::start(pi.clone(), false, &[ROOT_AGENT]).await;
    std::fs::write(s.sb.workspace.join("a.txt"), "one\n").expect("write");
    let n = written(&s.cp, s.cp.capsule_write()).await.capsule_n;
    let blobs = s.cp.manifests()[0].blob_refs().len();
    let mut daemon = s.daemon;
    daemon.kill().await;

    // No download is answered yet, so the restore is still running when the
    // connection drops.
    s.cp.hold_gets(true);
    let (sb2, _daemon2) = restored_sandbox(&s.cp, pi, n, &[ROOT_AGENT]);
    s.cp.wait("the first download", |cp| (cp.gets_asked() > 0).then_some(()))
        .await;
    let conn = s.cp.connections();
    // The control plane offers the restore on every welcome until it is
    // acknowledged: the daemon, still restoring, ignores this one.
    s.cp.set_next_welcome(NextWelcome {
        restore: Some(s.cp.restore_of(n)),
        ..NextWelcome::default()
    });
    s.cp.close(1011);
    s.cp.wait("a reconnect", |cp| (cp.connections() > conn).then_some(()))
        .await;
    // Away while the restore ends: its result cannot be sent.
    s.cp.set_refuse(true);
    s.cp.close(1011);
    s.cp.wait("a refused connection", |cp| (cp.refused() > 0).then_some(()))
        .await;
    s.cp.hold_gets(false);
    let state = sb2.home.join("state.json");
    s.cp.wait("the restore to end", |_| {
        std::fs::read_to_string(&state)
            .is_ok_and(|t| t.contains("restored_n"))
            .then_some(())
    })
    .await;
    assert!(s.cp.restore_dones().is_empty(), "nothing could be sent");

    // The next welcome offers it again: the stored result is sent.
    s.cp.set_next_welcome(NextWelcome {
        restore: Some(s.cp.restore_of(n)),
        ..NextWelcome::default()
    });
    s.cp.set_refuse(false);
    let done =
        s.cp.wait("restore.done", |cp| cp.restore_dones().first().cloned())
            .await;
    assert!(done.ok, "{:?}", done.error);
    assert_eq!(done.capsule_n, n);
    let starts: Vec<StartKind> = s.cp.hellos()[1..].iter().map(|h| h.start.clone()).collect();
    assert_eq!(starts, [StartKind::Fresh, StartKind::Resumed, StartKind::Resumed]);
    assert_eq!(
        s.cp.gets(),
        blobs,
        "every blob was downloaded once: one restore ran"
    );
    assert_eq!(
        std::fs::read_to_string(sb2.workspace.join("a.txt")).expect("restored"),
        "one\n"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(s.cp.restore_dones().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_that_died_during_a_restore_restores_again_over_what_it_left() {
    let pi = pi_or_skip!("a_daemon_that_died_during_a_restore_restores_again_over_what_it_left");
    let s = Setup::start(pi.clone(), true, &[ROOT_AGENT]).await;
    let repo = s.sb.workspace.join("r");
    std::fs::write(repo.join("untracked.txt"), "new\n").expect("write");
    let n = written(&s.cp, s.cp.capsule_write()).await.capsule_n;
    let before = repo_state(&repo);
    let mut daemon = s.daemon;
    daemon.kill().await;

    // A restore that got as far as the repositories, then the daemon died:
    // its state says the restore started and did not finish.
    let (mut sb2, mut daemon2) = restored_sandbox(&s.cp, pi, n, &[ROOT_AGENT]);
    s.cp.wait("restore.done", |cp| cp.restore_dones().first().cloned())
        .await;
    daemon2.kill().await;
    let state_path = sb2.home.join("state.json");
    let mut state: Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).expect("state")).expect("json");
    let object = state.as_object_mut().expect("an object");
    assert_eq!(object.remove("restored_n"), Some(json!(n)));
    object.insert("restoring_n".into(), json!(n));
    std::fs::write(&state_path, state.to_string()).expect("write");
    std::fs::write(sb2.workspace.join("r/stray.txt"), "stray").expect("write");

    // The control plane offers the restore again.
    s.cp.set_next_welcome(NextWelcome {
        restore: Some(s.cp.restore_of(n)),
        ..NextWelcome::default()
    });
    let _daemon3 = sb2.spawn(&[ROOT_AGENT]);
    let done =
        s.cp.wait("a second restore.done", |cp| cp.restore_dones().get(1).cloned())
            .await;
    assert!(done.ok, "{:?}", done.error);
    assert_eq!(done.capsule_n, n);
    assert_eq!(s.cp.hellos().last().expect("hello").start, StartKind::Restarted);
    let repo2 = sb2.workspace.join("r");
    assert_eq!(repo_state(&repo2), before);
    assert!(!repo2.join("stray.txt").exists());
    let state = std::fs::read_to_string(&state_path).expect("state");
    assert!(
        state.contains("\"restored_n\"") && !state.contains("restoring_n"),
        "{state}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_in_progress_survives_a_new_turn() {
    let pi = pi_or_skip!("a_write_in_progress_survives_a_new_turn");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    std::fs::write(s.sb.workspace.join("a.txt"), "one\n").expect("write");
    s.cp.set_put_delay(Duration::from_millis(1500));
    let id = s.cp.capsule_write();
    s.cp.wait_request("capsule.begin", 0).await;

    // A turn starts and ends while the write is uploading.
    s.cp.input(1, MessageMode::Queue, "say hello");
    completed_turn(&s.cp, 1).await;
    let first = written(&s.cp, id).await;
    assert_eq!(first.capsule_n, 1);
    // The turn's own write follows, and has the turn.
    s.cp.wait("the turn's capsule", |cp| cp.manifests().get(1).cloned())
        .await;
    let manifests = s.cp.manifests();
    assert_eq!(manifests[0].last_input_seq, 0);
    assert_eq!(manifests[1].last_input_seq, 1);
    assert!(manifests[1].harness.session.bytes > manifests[0].harness.session.bytes);
    s.cp.wait_status(|st| st.turn_id.is_none() && !st.dirty).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn asks_during_a_write_become_one_more_write() {
    let pi = pi_or_skip!("asks_during_a_write_become_one_more_write");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    std::fs::write(s.sb.workspace.join("a.txt"), "one\n").expect("write");
    s.cp.set_put_delay(Duration::from_millis(1500));
    let a = s.cp.capsule_write();
    s.cp.wait_request("capsule.begin", 0).await;
    std::fs::write(s.sb.workspace.join("b.txt"), "two\n").expect("write");
    let b = s.cp.capsule_write();
    let c = s.cp.capsule_write();

    assert_eq!(written(&s.cp, a).await.capsule_n, 1);
    let rb = written(&s.cp, b).await;
    let rc = written(&s.cp, c).await;
    assert_eq!((rb.capsule_n, rb.skipped), (2, false));
    assert_eq!((rc.capsule_n, rc.skipped), (2, false));
    // And no third.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let begins =
        s.cp.requests()
            .into_iter()
            .filter(|r| r.call.tag() == "capsule.begin")
            .count();
    assert_eq!(begins, 2);
    assert_eq!(s.cp.manifests().len(), 2);
    assert_eq!(s.cp.manifests()[1].loose_files.as_ref().map(|f| f.files), Some(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_upload_is_reported_and_the_previous_capsule_stays() {
    let pi = pi_or_skip!("a_failed_upload_is_reported_and_the_previous_capsule_stays");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    std::fs::write(s.sb.workspace.join("a.txt"), "one\n").expect("write");
    assert_eq!(written(&s.cp, s.cp.capsule_write()).await.capsule_n, 1);

    std::fs::write(s.sb.workspace.join("a.txt"), "two\n").expect("write");
    s.cp.set_fail_puts(true);
    let res = s.cp.wait_response(s.cp.capsule_write()).await;
    assert!(!res.ok);
    let error = res.error.expect("an error");
    assert!(error.message.contains("not written"), "{}", error.message);
    assert!(
        !error.message.contains("/store/"),
        "no signed URL in the error: {}",
        error.message
    );
    assert_eq!(s.cp.manifests().len(), 1, "the previous capsule stays in force");

    // The next write uploads what failed.
    s.cp.set_fail_puts(false);
    let after = written(&s.cp, s.cp.capsule_write()).await;
    assert_eq!((after.capsule_n, after.skipped), (2, false));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repair_write_is_never_skipped() {
    let pi = pi_or_skip!("a_repair_write_is_never_skipped");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    std::fs::write(s.sb.workspace.join("a.txt"), "one\n").expect("write");
    assert_eq!(written(&s.cp, s.cp.capsule_write()).await.capsule_n, 1);
    let loose = s.cp.manifests()[0].loose_files.clone().expect("loose files");
    s.cp.remove_blob(loose.blob.digest().as_str());

    let plain = written(&s.cp, s.cp.capsule_write()).await;
    assert_eq!((plain.capsule_n, plain.skipped), (1, true));
    let puts = s.cp.puts();
    let repair = written(&s.cp, s.cp.capsule_write_for(CapsuleWriteReason::Repair)).await;
    assert_eq!((repair.capsule_n, repair.skipped), (2, false));
    assert_eq!(s.cp.puts(), puts + 1, "only the blob storage lacked goes up");
    assert!(s.cp.blob(loose.blob.digest().as_str()).is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_waits_for_the_write_in_progress() {
    let pi = pi_or_skip!("shutdown_waits_for_the_write_in_progress");
    let mut s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    std::fs::write(s.sb.workspace.join("a.txt"), "one\n").expect("write");
    s.cp.set_put_delay(Duration::from_millis(1500));
    let id = s.cp.capsule_write();
    s.cp.wait_request("capsule.begin", 0).await;
    s.cp.request(ControlCall::Shutdown(Shutdown {
        reason: "pause".into(),
    }));
    let exit = tokio::time::timeout(common::DEADLINE, s.daemon.child.wait())
        .await
        .expect("the daemon exits")
        .expect("wait");
    assert!(exit.success(), "{exit:?}");
    assert_eq!(s.cp.manifests().len(), 1, "the write finished first");
    let res = s.cp.response_to(id).expect("capsule.write was answered");
    assert!(res.ok);
    assert!(common::pi_pids(s.daemon.pid).is_empty(), "Pi is stopped");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_corrupt_blob_fails_the_restore_and_holds_the_harness() {
    let pi = pi_or_skip!("a_corrupt_blob_fails_the_restore_and_holds_the_harness");
    let s = Setup::start(pi.clone(), false, &[ROOT_AGENT]).await;
    std::fs::write(s.sb.workspace.join("a.txt"), "one\n").expect("write");
    let n = written(&s.cp, s.cp.capsule_write()).await.capsule_n;
    let manifest = s.cp.manifests()[0].clone();
    let blob = manifest.loose_files.expect("loose files").blob;
    let digest = blob.digest().as_str().to_owned();
    let mut bytes = s.cp.blob(&digest).expect("stored");
    bytes[0] ^= 0xff;
    s.cp.set_blob(&digest, bytes);

    let mut daemon = s.daemon;
    daemon.kill().await;
    let (sb2, daemon2) = restored_sandbox(&s.cp, pi, n, &[ROOT_AGENT]);
    let done =
        s.cp.wait("restore.done", |cp| cp.restore_dones().first().cloned())
            .await;
    assert!(!done.ok);
    assert_eq!(done.capsule_n, n);
    let error = done.error.expect("an error");
    assert!(
        !error.message.contains("/store/"),
        "no signed URL: {}",
        error.message
    );
    s.cp.wait_status(|st| st.harness == HarnessStatus::Unavailable)
        .await;
    let res = s.cp.wait_response(s.cp.capsule_write()).await;
    assert!(!res.ok, "no capsule is written over a failed restore");
    assert!(common::pi_pids(daemon2.pid).is_empty(), "Pi did not start");
    drop(sb2);
}

#[tokio::test(flavor = "multi_thread")]
async fn as_root_the_capsule_is_written_and_restored_as_the_agent_user() {
    let name = "as_root_the_capsule_is_written_and_restored_as_the_agent_user";
    let pi = pi_or_skip!(name);
    if !nix::unistd::Uid::effective().is_root() {
        eprintln!("SKIPPED {name}: the test process is not root");
        return;
    }
    let Ok(Some(nobody)) = nix::unistd::User::from_name("nobody") else {
        eprintln!("SKIPPED {name}: there is no user nobody");
        return;
    };
    let agent = [("NANODE_AGENT_USER", "nobody")];
    let s = Setup::start(pi.clone(), true, &agent).await;
    let repo = s.sb.workspace.join("r");
    s.cp.input(
        1,
        MessageMode::Queue,
        &format!(
            "BASH:cd {} && printf 'more\\n' >> README.md && git add README.md && mkdir -p sub \
             && printf 'u\\n' > sub/untracked.txt && printf 'w\\n' >> README.md",
            repo.display()
        ),
    );
    completed_turn(&s.cp, 1).await;
    let n = written(&s.cp, s.cp.capsule_write()).await.capsule_n;
    let uid = nobody.uid.as_raw();
    // Git ran as the agent: everything it wrote (objects, refs, the
    // temporary index) is the agent's.
    assert_eq!(not_owned_by(&repo, uid), Vec::<PathBuf>::new());
    let before = repo_state(&repo);

    let mut daemon = s.daemon;
    daemon.kill().await;
    let (sb2, _daemon2) = restored_sandbox(&s.cp, pi, n, &agent);
    let done =
        s.cp.wait("restore.done", |cp| cp.restore_dones().first().cloned())
            .await;
    assert!(done.ok, "{:?}", done.error);
    let repo2 = sb2.workspace.join("r");
    assert_eq!(repo_state(&repo2), before);
    assert_eq!(not_owned_by(&sb2.workspace, uid), Vec::<PathBuf>::new());
    assert_eq!(
        not_owned_by(&sb2.home.join("pi-sessions"), uid),
        Vec::<PathBuf>::new()
    );
    assert_eq!(
        std::fs::metadata(sb2.home.join("notes.md")).expect("notes").uid(),
        uid
    );
    let conn = s.cp.connections();
    s.cp.wait("the harness running", |cp| {
        cp.statuses_on(conn)
            .into_iter()
            .find(|st| st.harness == HarnessStatus::Running)
    })
    .await;
}

/// The paths of these files are over 20 MiB together: more than one line of
/// the daemon's exchange with its child holds.
#[tokio::test(flavor = "multi_thread")]
async fn a_repository_with_very_many_untracked_files_is_captured() {
    const FILES: usize = 6_000;
    let name = "a_repository_with_very_many_untracked_files_is_captured";
    let pi = pi_or_skip!(name);
    if !nix::unistd::Uid::effective().is_root() {
        eprintln!("SKIPPED {name}: the test process is not root");
        return;
    }
    if !matches!(nix::unistd::User::from_name("nobody"), Ok(Some(_))) {
        eprintln!("SKIPPED {name}: there is no user nobody");
        return;
    }
    let s = Setup::start(pi, true, &[("NANODE_AGENT_USER", "nobody")]).await;
    s.cp.wait_status(|s| s.harness == HarnessStatus::Running).await;
    // Fourteen directories of 250 characters: a path of about 3,500.
    let deep = (0..14).fold(s.sb.workspace.join("r/many"), |dir, _| dir.join("d".repeat(250)));
    std::fs::create_dir_all(&deep).expect("directories");
    for i in 0..FILES {
        std::fs::write(deep.join(format!("{i:05}")), "").expect("a file");
    }

    written(&s.cp, s.cp.capsule_write()).await;

    let manifest = s.cp.manifests().last().cloned().expect("a manifest");
    let repo = manifest.repos.iter().find(|r| r.path == "r").expect("r");
    let untracked = repo.untracked.as_ref().map(|u| u.files);
    assert_eq!(untracked, Some(FILES as _), "{:?}", manifest.omitted);
}
