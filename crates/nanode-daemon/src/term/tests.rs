//! Unit tests of the terminals' bookkeeping. Shells, attaches, marks and
//! `bash.run` against the real daemon are in `tests/terminals.rs`.

use super::*;

#[tokio::test]
async fn the_budget_waits_for_room_and_an_ended_connection_never_blocks() {
    let budget = Arc::new(Budget::new());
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
