//! Unit tests of the terminals' bookkeeping. Shells, attaches, marks and
//! `bash.run` against the real daemon are in `tests/terminals.rs`.

use nanode_proto::daemon::{ControlCall, ControlRequest, DaemonToControl, TermDetach, TermOpen};

use super::terminal::MAX_QUEUED_INPUT;
use super::*;
use crate::sync::Budget;

#[tokio::test]
async fn the_budget_waits_for_room_and_an_ended_connection_never_blocks() {
    let budget = Arc::new(Budget::new(MAX_UNSENT));
    budget.reserve(MAX_UNSENT - 10).await;
    // Room for 10 more: this one fits.
    budget.reserve(10).await;
    let waiting = {
        let budget = budget.clone();
        tokio::spawn(async move { budget.reserve(100).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!waiting.is_finished(), "past the bound, reading waits");
    budget.release(200);
    tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("room again")
        .expect("task");
    // A connection that ended lets everything through.
    budget.close();
    tokio::time::timeout(Duration::from_secs(5), budget.reserve(MAX_UNSENT * 4))
        .await
        .expect("an ended connection does not hold readers");
}

#[test]
fn only_term_requests_are_the_terminals() {
    let open = ControlCall::TermOpen(TermOpen {
        terminal_id: None,
        cols: 80,
        rows: 24,
    });
    assert!(handles(&open));
    assert!(handles(&ControlCall::TermDetach(TermDetach { number: 1 })));
    assert!(!handles(&ControlCall::Shutdown(nanode_proto::daemon::Shutdown {
        reason: "x".to_owned()
    })));
}

/// The environment of process `pid` once it runs bash (the shell starts
/// through `setpriv` and `env`).
async fn shell_env(pid: i32) -> Vec<String> {
    let bash = std::fs::canonicalize(shell::BASH).expect("bash");
    for _ in 0..200 {
        let exe = std::fs::read_link(format!("/proc/{pid}/exe")).unwrap_or_default();
        if exe == bash {
            let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
            return environ
                .split(|b| *b == 0)
                .map(|e| String::from_utf8_lossy(e).into_owned())
                .collect();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{pid} never ran bash");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_terminal_gets_what_the_environment_function_gives_then() {
    use std::os::unix::fs::PermissionsExt;
    // As root, the shell runs as nobody, never as root.
    let user = if nix::unistd::Uid::effective().is_root() {
        match nix::unistd::User::from_name("nobody") {
            Ok(Some(u)) => Some(crate::users::AgentUser {
                name: u.name,
                uid: u.uid.as_raw(),
                gid: u.gid.as_raw(),
                home: None,
            }),
            _ => {
                eprintln!(
                    "SKIPPED a_new_terminal_gets_what_the_environment_function_gives_then: no user nobody"
                );
                return;
            }
        }
    } else {
        None
    };
    let dir = tempfile::tempdir().expect("tmp");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).expect("mode");
    let home = dir.path().join("home");
    std::fs::create_dir_all(home.join("run")).expect("run");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir(&workspace).expect("workspace");
    std::fs::set_permissions(&workspace, std::fs::Permissions::from_mode(0o777)).expect("mode");
    let value = Arc::new(Mutex::new("nanode-dummy-first".to_owned()));
    let secrets: EnvFn = {
        let value = value.clone();
        Arc::new(move || vec![("NANODE_DUMMY_SECRET".to_owned(), lock(&value).clone())])
    };
    let terms = Terminals::new(Runner::new(user), &home, workspace.clone(), secrets, BUSY_WAIT);
    terms.set_base(
        workspace,
        vec![
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("FROM_THE_HARNESS".to_owned(), "1".to_owned()),
        ],
    );
    let (first, _) = terms.create_user(80, 24).expect("u1");
    let env = shell_env(first.pid).await;
    assert!(
        env.contains(&"NANODE_DUMMY_SECRET=nanode-dummy-first".to_owned()),
        "{env:?}"
    );
    assert!(env.contains(&"FROM_THE_HARNESS=1".to_owned()), "{env:?}");
    assert!(env.contains(&"TERM=xterm-256color".to_owned()), "{env:?}");
    // The function is asked again for each new terminal.
    *lock(&value) = "nanode-dummy-second".to_owned();
    let (second, _) = terms.create_user(80, 24).expect("u2");
    let env = shell_env(second.pid).await;
    assert!(
        env.contains(&"NANODE_DUMMY_SECRET=nanode-dummy-second".to_owned()),
        "{env:?}"
    );
    terms.shutdown().await;
    assert!(terms.list().is_empty());
}

// ---- The shared shell, through `run` ----------------------------------------

/// The agent user for a test's shells: `nobody` when the tests run as root
/// (no shell here runs as root), nobody else otherwise; `Err` with a skip
/// message when there is no `nobody`.
fn test_user(test: &str) -> Result<Option<crate::users::AgentUser>, String> {
    if !nix::unistd::Uid::effective().is_root() {
        return Ok(None);
    }
    match nix::unistd::User::from_name("nobody") {
        Ok(Some(u)) => Ok(Some(crate::users::AgentUser {
            name: u.name,
            uid: u.uid.as_raw(),
            gid: u.gid.as_raw(),
            home: None,
        })),
        _ => Err(format!("SKIPPED {test}: no user nobody")),
    }
}

/// Terminals in a directory of their own, for the agent's commands.
pub fn agent_terminals(test: &str) -> Option<(tempfile::TempDir, Terminals)> {
    use std::os::unix::fs::PermissionsExt;
    let user = match test_user(test) {
        Ok(user) => user,
        Err(skip) => {
            eprintln!("{skip}");
            return None;
        }
    };
    let dir = tempfile::tempdir().expect("tmp");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).expect("mode");
    let home = dir.path().join("home");
    std::fs::create_dir_all(home.join("run")).expect("run");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir(&workspace).expect("workspace");
    std::fs::set_permissions(&workspace, std::fs::Permissions::from_mode(0o777)).expect("mode");
    let terms = Terminals::new(
        Runner::new(user),
        &home,
        workspace.clone(),
        Arc::new(Vec::new),
        BUSY_WAIT,
    );
    terms.set_base(
        workspace,
        vec![
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("LC_ALL".to_owned(), "C".to_owned()),
        ],
    );
    Some((dir, terms))
}

/// Runs `command` as `bash.run` would; fails the test when it takes more
/// than a minute.
pub async fn run(terms: &Terminals, command: &str, timeout_secs: Option<f64>) -> agent::RunResult {
    // Nobody reads the deltas, so nobody holds the command up.
    let (deltas, _) = agent::output::deltas();
    let (_cancel, cancel) = tokio::sync::watch::channel(false);
    let params = agent::RunParams {
        command: command.to_owned(),
        timeout_secs,
    };
    tokio::time::timeout(Duration::from_secs(60), terms.run(params, deltas, cancel))
        .await
        .unwrap_or_else(|_| panic!("{command:?} did not end"))
        .unwrap_or_else(|e| panic!("{command:?}: {e:?}"))
}

/// The live processes whose command line holds `needle`.
fn running(needle: &str) -> Vec<i32> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|p| p.parse::<i32>().ok()) else {
            continue;
        };
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let cmdline = String::from_utf8_lossy(&cmdline).replace('\0', " ");
        if cmdline.contains(needle) && crate::process::table::stat(pid).is_some_and(|p| p.state != 'Z') {
            found.push(pid);
        }
    }
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn a_timeout_stops_a_pipeline_whose_first_process_has_exited() {
    let Some((_dir, terms)) = agent_terminals("a_timeout_stops_a_pipeline_whose_first_process_has_exited")
    else {
        return;
    };
    assert_eq!(run(&terms, "KEPT=yes", None).await.exit_code, 0);
    // With job control on (as for the user's own commands), the pipeline
    // is a group of its own whose leader, `echo`, is gone at once.
    let r = run(&terms, "set -m; echo x | sleep 4170041", Some(1.0)).await;
    assert!(r.timed_out, "{r:?}");
    assert!(!r.state_lost, "the interrupt reached the pipeline: {r:?}");
    assert!(running("sleep 4170041").is_empty());
    let r = run(&terms, "echo $KEPT", None).await;
    assert_eq!(r.output, "yes\n");
    assert!(!r.state_lost);
    terms.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_of_a_terminal_that_ended_meanwhile_answers_terminal_not_found() {
    let Some((_dir, terms)) =
        agent_terminals("an_open_of_a_terminal_that_ended_meanwhile_answers_terminal_not_found")
    else {
        return;
    };
    let mut link = terms.connect();
    let (term, _) = terms.create_user(80, 24).expect("u1");
    // Its prompt is in the scrollback, so an open waits for room for it.
    tokio::time::timeout(Duration::from_secs(15), async {
        while lock(&term.data).scrollback.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a prompt");
    link.budget.reserve(MAX_UNSENT).await;
    link.request(ControlRequest {
        id: 7,
        call: ControlCall::TermOpen(TermOpen {
            terminal_id: Some(term.id.clone()),
            cols: 80,
            rows: 24,
        }),
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    // The terminal ends while the open waits; then there is room.
    terms.end_terminal(&term).await;
    link.sent(MAX_UNSENT);
    let answer = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(LinkOut::Text(msg)) = link.recv().await
                && let DaemonToControl::Res(res) = *msg
            {
                return res;
            }
        }
    })
    .await
    .expect("an answer");
    assert_eq!(answer.id, 7);
    assert!(!answer.ok, "{answer:?}");
    assert_eq!(
        answer.error.map(|e| e.code.to_string()).as_deref(),
        Some(codes::TERMINAL_NOT_FOUND)
    );
    terms.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn input_for_a_program_that_does_not_read_is_bounded() {
    let Some((_dir, terms)) = agent_terminals("input_for_a_program_that_does_not_read_is_bounded") else {
        return;
    };
    let (term, _) = terms.create_user(80, 24).expect("u1");
    assert!(term.write(b"exec sleep 4170061\r".to_vec()));
    tokio::time::timeout(Duration::from_secs(15), async {
        while running("sleep 4170061").is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("sleep runs");
    // 16 MiB pasted into a program that reads nothing: what the terminal
    // does not take waits in the daemon, up to its bound.
    let chunk = vec![b'x'; 64 * 1024];
    let mut taken = 0;
    for _ in 0..256 {
        if term.write(chunk.clone()) {
            taken += chunk.len();
        }
    }
    // The terminal itself takes a little while the rest is queued (more of
    // it when the machine is busy and the writer gets there first): the
    // bound is on what waits in the daemon.
    let waiting = term.queued.load(std::sync::atomic::Ordering::SeqCst);
    assert!(waiting <= MAX_QUEUED_INPUT, "{waiting} bytes queued");
    assert!(
        taken <= MAX_QUEUED_INPUT + 1024 * 1024,
        "{taken} bytes taken, {waiting} queued"
    );
    assert!(taken >= MAX_QUEUED_INPUT / 2, "{taken} bytes taken");
    terms.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_terminals_value_is_in_no_environment_and_a_forged_end_is_output() {
    let Some((_dir, terms)) =
        agent_terminals("the_terminals_value_is_in_no_environment_and_a_forged_end_is_output")
    else {
        return;
    };
    assert_eq!(run(&terms, "echo up", None).await.output, "up\n");
    let (term, _) = terms.get_or_create_agent().expect("agent");
    let token = term.agent.as_ref().expect("marks").token.clone();
    let environ = std::fs::read(format!("/proc/{}/environ", term.pid)).expect("environ");
    assert!(
        !String::from_utf8_lossy(&environ).contains(&token),
        "the shell's environment holds the terminal's value"
    );
    // The descriptor it came on is closed. Bash opens others for a moment
    // (the lowest free number is that one): found free once, it was closed.
    let fd = format!("/proc/{}/fd/{}", term.pid, shell::TOKEN_FD);
    let mut free = false;
    for _ in 0..50 {
        if !Path::new(&fd).exists() {
            free = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        free,
        "the descriptor it came on is open: {:?}",
        std::fs::read_link(&fd)
    );
    let r = run(
        &terms,
        "tr '\\0' '\\n' < /proc/self/environ; ls /proc/self/fd",
        None,
    )
    .await;
    assert!(!r.output.contains(&token), "{}", r.output);
    // A mark with the terminal's value and this command's id but not its
    // nonce does not end it.
    let id = term.agent.as_ref().expect("marks").next_id();
    let forged = format!("printf '\\033]6973;{token};p;{id};0123;0\\007'; echo after; (exit 3)");
    let r = run(&terms, &forged, None).await;
    assert_eq!((r.exit_code, r.output.as_str()), (3, "after\n"));
    terms.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_incomplete_command_fails_at_once_with_bash_s_complaint() {
    let Some((_dir, terms)) = agent_terminals("an_incomplete_command_fails_at_once_with_bash_s_complaint")
    else {
        return;
    };
    for (command, complaint) in [
        ("echo 'open", "unexpected EOF"),
        ("if true; then echo x", "unexpected end of file"),
        ("for i in 1; do echo $i", "unexpected end of file"),
        ("cat <<END\nx", "here-document"),
        ("echo a \\", "backslash"),
    ] {
        assert_eq!(run(&terms, "false", None).await.exit_code, 1);
        // Without a timeout: a command that waits for the rest of itself
        // would never end.
        let r = run(&terms, command, None).await;
        assert_eq!(r.exit_code, 2, "{command:?}: {r:?}");
        assert!(!r.timed_out, "{command:?}: {r:?}");
        assert!(
            r.output.starts_with("bash: ") && r.output.contains(complaint),
            "{command:?}: {r:?}"
        );
        // The shell is at its prompt, not waiting for more of the command.
        assert_eq!(
            run(&terms, "echo next", None).await.output,
            "next\n",
            "after {command:?}"
        );
    }
    // A command that does not parse at all, too.
    let r = run(&terms, "if then", None).await;
    assert_eq!(r.exit_code, 2, "{r:?}");
    assert!(r.output.contains("syntax error"), "{r:?}");
    assert_eq!(run(&terms, "echo next", None).await.output, "next\n");
    terms.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_command_or_a_comment_exits_0() {
    let Some((_dir, terms)) = agent_terminals("an_empty_command_or_a_comment_exits_0") else {
        return;
    };
    for command in ["", "   ", "# a note", "\n", "  # a note\n# another"] {
        assert_eq!(run(&terms, "false", None).await.exit_code, 1);
        let r = run(&terms, command, None).await;
        assert_eq!((r.exit_code, r.output.as_str()), (0, ""), "{command:?}: {r:?}");
    }
    terms.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_that_replaces_the_prompt_settings_still_ends_and_the_next_has_its_status() {
    let Some((_dir, terms)) =
        agent_terminals("a_command_that_replaces_the_prompt_settings_still_ends_and_the_next_has_its_status")
    else {
        return;
    };
    for replace in [
        // The prompt hook replaced, as many tools and dotfiles do.
        "PROMPT_COMMAND='history -a'",
        "PROMPT_COMMAND=(true)",
        // The hook and PS0: the next command is sent twice.
        "PROMPT_COMMAND=; PS0=",
        // The hook, PS0 and PS1 all gone.
        "unset PROMPT_COMMAND; PS0=; PS1='$ '",
    ] {
        // Without a timeout: before, the command never ended.
        let r = run(&terms, &format!("{replace}; echo replaced; false"), None).await;
        assert_eq!(r.exit_code, 0, "{replace:?}: {r:?}");
        assert!(!r.timed_out && !r.state_lost, "{replace:?}: {r:?}");
        assert!(
            r.output.starts_with("replaced\n") && r.output.contains("exit status is unknown"),
            "{replace:?}: {r:?}"
        );
        // The next command finds its marks back.
        let r = run(&terms, "echo next; (exit 4)", None).await;
        assert_eq!(
            (r.exit_code, r.output.as_str()),
            (4, "next\n"),
            "after {replace:?}"
        );
    }
    // A command that reads a line with the line editor is still running:
    // it is not taken for the prompt.
    let started = std::time::Instant::now();
    let r = run(&terms, "read -e -t 2 x; echo waited", None).await;
    assert!(started.elapsed() >= Duration::from_secs(2), "{r:?}");
    assert_eq!((r.exit_code, r.output.trim_start()), (0, "waited\n"), "{r:?}");
    terms.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn job_control_notices_are_not_in_a_commands_output() {
    let Some((_dir, terms)) = agent_terminals("job_control_notices_are_not_in_a_commands_output") else {
        return;
    };
    // `[1] <pid>` when a job starts, `[1]+ Done …` when it ends: bash
    // prints them in an interactive shell, `bash -c` does not.
    let r = run(&terms, "true &", None).await;
    assert_eq!((r.exit_code, r.output.as_str()), (0, ""), "{r:?}");
    let r = run(&terms, "echo next", None).await;
    assert_eq!((r.exit_code, r.output.as_str()), (0, "next\n"), "{r:?}");
    let r = run(&terms, "sleep 0.2 & sleep 0.6; echo after", None).await;
    assert_eq!((r.exit_code, r.output.as_str()), (0, "after\n"), "{r:?}");
    let r = run(&terms, "echo next", None).await;
    assert_eq!((r.exit_code, r.output.as_str()), (0, "next\n"), "{r:?}");
    // Output that only looks like one is kept.
    let r = run(
        &terms,
        "echo '[1] 12'; echo '[1]+  Done                    true'",
        None,
    )
    .await;
    assert_eq!(r.output, "[1] 12\n[1]+  Done                    true\n", "{r:?}");
    // A job left running is the shell's: a later command sees it, and an
    // interrupt still stops the command in the foreground.
    let r = run(&terms, "sleep 4170081 &", None).await;
    assert_eq!((r.exit_code, r.output.as_str()), (0, ""), "{r:?}");
    let r = run(&terms, "jobs -p | wc -l", None).await;
    assert_eq!(r.output, "1\n", "{r:?}");
    assert_eq!(running("4170081").len(), 1);
    let r = run(&terms, "sleep 4170082", Some(1.0)).await;
    assert!(r.timed_out && !r.state_lost, "{r:?}");
    assert!(running("4170082").is_empty());
    assert_eq!(running("4170081").len(), 1, "the job is kept");
    // A command that ignores SIGINT is killed; the shell is kept, and so
    // are the jobs, one of them started by the same command.
    let r = run(
        &terms,
        "sleep 4170083 & bash -c \"trap '' INT; sleep 4170084\"",
        Some(1.0),
    )
    .await;
    assert!(r.timed_out && !r.state_lost, "{r:?}");
    assert!(running("4170084").is_empty());
    assert_eq!(running("4170083").len(), 1, "the command's own job is kept");
    assert_eq!(running("4170081").len(), 1, "the job is kept");
    assert_eq!(run(&terms, "jobs -p | wc -l", None).await.output, "2\n");
    terms.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn binary_output_and_an_escape_cut_short_leave_the_end_mark_whole() {
    let Some((_dir, terms)) =
        agent_terminals("binary_output_and_an_escape_cut_short_leave_the_end_mark_whole")
    else {
        return;
    };
    // Bytes that are not UTF-8, a NUL, and output that ends inside an
    // escape sequence, just before the shell's own marks.
    let r = run(
        &terms,
        "printf 'a\\377\\376b\\000c\\n'; printf 'x\\033('; (exit 5)",
        None,
    )
    .await;
    assert_eq!(r.exit_code, 5, "{r:?}");
    assert!(r.output.starts_with("a\u{fffd}\u{fffd}b"), "{r:?}");
    assert!(r.output.contains("c\nx"), "{r:?}");
    let r = run(&terms, "head -c 3000 /dev/urandom; echo; echo done", Some(20.0)).await;
    assert!(!r.timed_out && r.exit_code == 0, "{r:?}");
    assert!(r.output.ends_with("done\n"), "{r:?}");
    assert_eq!(run(&terms, "echo next", None).await.output, "next\n");
    terms.shutdown().await;
}

#[tokio::test]
async fn a_command_waits_while_nobody_reads_its_output() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    const BYTES: usize = 32 * 1024 * 1024;
    let Some((dir, terms)) = agent_terminals("a_command_waits_while_nobody_reads_its_output") else {
        return;
    };
    let done = dir.path().join("workspace/done");
    let command = format!("head -c {BYTES} /dev/zero | tr '\\0' x; : > done");
    let (client, server) = tokio::io::duplex(4096);
    let (read, write) = tokio::io::split(server);
    let params = serde_json::json!({ "command": command });
    let serving = tokio::spawn(async move { agent::serve(&terms, params, read, write).await });

    // Nothing is read: the command must stop at a full pipe, not run on
    // into the daemon's memory.
    let ran_on = async {
        while !done.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let ran_on = tokio::time::timeout(Duration::from_secs(8), ran_on).await;
    assert!(ran_on.is_err(), "the command ran to its end with nothing read");

    // Read, it goes on, and nothing is lost.
    let (client_read, mut client_write) = tokio::io::split(client);
    let mut lines = tokio::io::BufReader::new(client_read).lines();
    let mut got = 0;
    let result = loop {
        let line = lines.next_line().await.expect("a line").expect("the result");
        let message: serde_json::Value = serde_json::from_str(&line).expect("json");
        match message["delta"].as_str() {
            Some(text) => got += text.matches('x').count(),
            None => break message,
        }
    };
    assert_eq!(result["result"]["exit_code"], 0, "{result}");
    assert_eq!(got, BYTES);
    let _ = client_write.shutdown().await;
    serving.await.expect("the server").expect("served");
}
