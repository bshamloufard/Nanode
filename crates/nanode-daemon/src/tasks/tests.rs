//! Unit tests of the background tasks, with real processes. The tasks run
//! as `nobody` when the tests run as root (no task runs as root), as the
//! test's user otherwise. The tools, the notices and the waits at the end
//! of a run against the real daemon and Pi are in `tests/tasks.rs`.

use super::notices::{NOTICE_HEADER, join_notices};
use super::output::{cut_tail, lossy_tail};
use super::run::{CAP_MARKER, new_id};
use super::wording::human;
use super::*;
use crate::redact::Redactor;
use nanode_proto::daemon::TaskRead;

use std::os::unix::fs::PermissionsExt;

/// How long any one thing a test waits for may take.
const PATIENCE: Duration = Duration::from_secs(30);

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

/// A daemon's home and workspace, in a directory of their own.
struct Place {
    _dir: tempfile::TempDir,
    home: PathBuf,
    workspace: PathBuf,
    user: Option<crate::users::AgentUser>,
}

impl Place {
    fn new(test: &str) -> Option<Self> {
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
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o711)).expect("mode");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir(&workspace).expect("workspace");
        std::fs::set_permissions(&workspace, std::fs::Permissions::from_mode(0o777)).expect("mode");
        Some(Self {
            _dir: dir,
            home,
            workspace,
            user,
        })
    }

    /// The tasks of a daemon that starts here, with its reports.
    fn tasks(&self, limits: Limits) -> (Tasks, Arc<Mutex<Vec<Report>>>) {
        let secrets: EnvFn =
            Arc::new(|| vec![("NANODE_DUMMY_SECRET".to_owned(), "nanode-dummy-value".to_owned())]);
        let tasks = Tasks::new(
            Runner::new(self.user.clone()),
            &self.home,
            secrets,
            self.workspace.clone(),
            limits,
        );
        tasks.set_base(
            self.workspace.clone(),
            vec![
                ("PATH".to_owned(), "/usr/local/bin:/usr/bin:/bin".to_owned()),
                ("LC_ALL".to_owned(), "C".to_owned()),
            ],
        );
        let reports = Arc::new(Mutex::new(Vec::new()));
        let seen = reports.clone();
        tasks.report_to(move |r| lock(&seen).push(r));
        (tasks, reports)
    }
}

fn params(command: &str) -> StartParams {
    StartParams {
        command: command.to_owned(),
        ..StartParams::default()
    }
}

/// Waits until task `id` has ended; its info then.
async fn ended(tasks: &Tasks, id: &str) -> TaskInfo {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(t) = tasks.list().into_iter().find(|t| t.task_id == id)
            && t.state != TaskState::Running
        {
            return t;
        }
        assert!(Instant::now() < deadline, "task {id} did not end");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits until `path` holds a pid; returns it.
async fn pid_in(path: &Path) -> i32 {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse()
        {
            return pid;
        }
        assert!(Instant::now() < deadline, "no pid in {}", path.display());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Whether process `pid` runs (a zombie does not).
fn alive(pid: i32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .is_some_and(|state| state != "Z" && state != "X"),
        Err(_) => false,
    }
}

async fn gone(pid: i32) {
    let deadline = Instant::now() + PATIENCE;
    while alive(pid) {
        assert!(Instant::now() < deadline, "process {pid} still runs");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_runs_as_the_agent_and_its_end_is_told_once() {
    let Some(place) = Place::new("a_task_runs_as_the_agent_and_its_end_is_told_once") else {
        return;
    };
    let (tasks, reports) = place.tasks(Limits::default());
    let started = tasks
        .start(StartParams {
            command: "echo out; echo err >&2; echo \"secret=$NANODE_DUMMY_SECRET\"; pwd; id -u; exit 3"
                .to_owned(),
            title: Some("A test".to_owned()),
            item_id: Some("call-1".to_owned()),
            ..StartParams::default()
        })
        .await
        .expect("starts");
    assert!(
        started.task_id.starts_with("t-") && started.task_id.len() == 8,
        "{}",
        started.task_id
    );
    assert_eq!(
        started.log_path,
        place.home.join("tasks").join(format!("{}.log", started.task_id))
    );
    let info = ended(&tasks, &started.task_id).await;
    assert_eq!(info.state, TaskState::Exited);
    assert_eq!(info.exit_code, Some(3));
    assert_eq!(info.title, "A test");
    assert!(info.notify);
    let log = std::fs::read_to_string(&started.log_path).expect("log");
    assert!(log.contains("out\n") && log.contains("err\n"), "{log}");
    assert!(
        log.contains("secret=nanode-dummy-value"),
        "the shell's environment: {log}"
    );
    assert!(log.contains(&place.workspace.display().to_string()), "{log}");
    let uid = place
        .user
        .as_ref()
        .map_or(nix::unistd::Uid::effective().as_raw(), |u| u.uid);
    assert!(
        log.contains(&format!("\n{uid}\n")),
        "runs as the agent user: {log}"
    );
    assert_eq!(info.output_bytes, log.len() as u64);
    // Its reports, in order.
    let reports = lock(&reports).clone();
    assert!(
        matches!(&reports[..], [Report::Started(s), Report::Ended(e)]
            if s.task_id == started.task_id && s.item_id.as_deref() == Some("call-1") && s.notify
            && e.status == TaskEndStatus::Exited && e.exit_code == Some(3) && e.stopped_by.is_none()),
        "{reports:?}"
    );
    // One notice, given once.
    let notice = tasks.take_notes(false);
    assert!(notice.starts_with(NOTICE_HEADER), "{notice}");
    assert!(
        notice.contains(&format!("Background task {}", started.task_id)),
        "{notice}"
    );
    assert!(notice.contains("exited with code 3"), "{notice}");
    assert!(notice.contains("err"), "{notice}");
    assert!(
        notice.contains(&format!("Full log: {}", started.log_path.display())),
        "{notice}"
    );
    assert_eq!(tasks.take_notes(false), "");
    assert_eq!(tasks.settle(true).await, "", "nothing to wait for");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_the_whole_tree_and_the_agent_is_not_told_of_its_own() {
    let Some(place) = Place::new("a_stop_ends_the_whole_tree_and_the_agent_is_not_told_of_its_own") else {
        return;
    };
    let (tasks, _) = place.tasks(Limits::default());
    // A grandchild in a session of its own, and one that ignores SIGTERM.
    let command = "setsid bash -c 'echo $$ > gc.pid; exec sleep 300' & \
                   bash -c 'trap \"\" TERM; echo $$ > stubborn.pid; while :; do sleep 1; done' & \
                   echo $$ > leader.pid; wait";
    let started = tasks.start(params(command)).await.expect("starts");
    let grandchild = pid_in(&place.workspace.join("gc.pid")).await;
    let stubborn = pid_in(&place.workspace.join("stubborn.pid")).await;
    let leader = pid_in(&place.workspace.join("leader.pid")).await;
    assert!(alive(grandchild) && alive(stubborn) && alive(leader));
    let reply = tasks
        .call("task.stop", &json!({"task_id": started.task_id}))
        .await
        .expect("stops");
    assert_eq!(reply["task"]["state"], "stopped");
    assert!(
        reply["text"]
            .as_str()
            .unwrap_or_default()
            .contains("was stopped by you"),
        "{reply}"
    );
    gone(grandchild).await;
    gone(stubborn).await;
    gone(leader).await;
    let info = ended(&tasks, &started.task_id).await;
    assert_eq!(info.state, TaskState::Stopped);
    assert_eq!(tasks.take_notes(false), "", "the agent stopped it: no notice");
    // A stop of a task that ended answers it as it is.
    let again = tasks
        .stop(&started.task_id, Some(TaskStoppedBy::User))
        .await
        .expect("as is");
    assert_eq!(again.state, TaskState::Stopped);
    assert_eq!(
        tasks
            .stop("t-zzzzzz", None)
            .await
            .map(|_| ())
            .map_err(|e| e.code.to_string()),
        Err(codes::NOT_FOUND.to_owned())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_the_user_stops_is_told_and_a_timeout_ends_one() {
    let Some(place) = Place::new("a_task_the_user_stops_is_told_and_a_timeout_ends_one") else {
        return;
    };
    let (tasks, reports) = place.tasks(Limits::default());
    let user = tasks
        .start(params("echo started; sleep 300"))
        .await
        .expect("starts");
    let info = tasks
        .stop(&user.task_id, Some(TaskStoppedBy::User))
        .await
        .expect("stops");
    assert_eq!(info.state, TaskState::Stopped);
    let timed = tasks
        .start(StartParams {
            command: "sleep 300".to_owned(),
            timeout_secs: Some(0.5),
            ..StartParams::default()
        })
        .await
        .expect("starts");
    let info = ended(&tasks, &timed.task_id).await;
    assert_eq!(info.state, TaskState::TimedOut);
    assert_eq!(info.exit_code, None);
    let notice = tasks.take_notes(false);
    assert_eq!(notice.matches(NOTICE_HEADER).count(), 1, "one header: {notice}");
    assert!(notice.contains("was stopped by the user"), "{notice}");
    assert!(notice.contains("when it passed its timeout"), "{notice}");
    let reports = lock(&reports).clone();
    assert!(
        reports.iter().any(|r| matches!(r, Report::Ended(e)
            if e.task_id == user.task_id && e.stopped_by == Some(TaskStoppedBy::User))),
        "{reports:?}"
    );
    assert!(
        reports.iter().any(|r| matches!(r, Report::Ended(e)
            if e.task_id == timed.task_id && e.status == TaskEndStatus::TimedOut)),
        "{reports:?}"
    );
    assert!(
        tasks
            .start(StartParams {
                command: "true".to_owned(),
                timeout_secs: Some(-1.0),
                ..StartParams::default()
            })
            .await
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn no_more_than_the_running_limit_start() {
    let Some(place) = Place::new("no_more_than_the_running_limit_start") else {
        return;
    };
    let (tasks, _) = place.tasks(Limits {
        max_running: 2,
        ..Limits::default()
    });
    let a = tasks.start(params("sleep 300")).await.expect("first");
    let b = tasks.start(params("sleep 300")).await.expect("second");
    assert_ne!(a.task_id, b.task_id);
    let refused = tasks.start(params("sleep 300")).await.expect_err("third");
    assert_eq!(refused.code.to_string(), codes::QUOTA_EXCEEDED);
    assert!(refused.message.contains("task_stop"), "{}", refused.message);
    tasks
        .stop(&a.task_id, Some(TaskStoppedBy::Agent))
        .await
        .expect("stops");
    // Room again.
    tasks.start(params("true")).await.expect("after a stop");
    tasks.shutdown().await;
    assert!(tasks.list().iter().all(|t| t.state != TaskState::Running));
    assert_eq!(
        tasks
            .start(params("true"))
            .await
            .map(|_| ())
            .map_err(|e| e.code.to_string()),
        Err(codes::INTERNAL.to_owned()),
        "none after the shutdown"
    );
    // The daemon ended them: the agent is told.
    let notice = tasks.take_notes(false);
    assert!(notice.contains("stopped by Nanode"), "{notice}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_log_stops_at_its_cap_with_a_marker_and_reads_by_offset() {
    let Some(place) = Place::new("the_log_stops_at_its_cap_with_a_marker_and_reads_by_offset") else {
        return;
    };
    let (tasks, _) = place.tasks(Limits {
        log_cap: 1000,
        tail: 300,
        ..Limits::default()
    });
    let capped = tasks
        .start(params("head -c 5000 /dev/zero | tr '\\0' a; echo; echo the-end"))
        .await
        .expect("starts");
    let info = ended(&tasks, &capped.task_id).await;
    let log = std::fs::read(&capped.log_path).expect("log");
    assert_eq!(log.len(), 1000 + CAP_MARKER.len());
    assert!(log.ends_with(CAP_MARKER.as_bytes()));
    assert_eq!(info.output_bytes, log.len() as u64);
    // The tail holds the end, past the cap.
    let notice = tasks.take_notes(false);
    assert!(notice.contains("the-end"), "{notice}");

    let (tasks, _) = place.tasks(Limits::default());
    let redactor = Redactor::default();
    redactor.add_secrets([("NANODE_DUMMY_SECRET", "nanode-dummy-value")]);
    let counted = tasks
        .start(params("seq 1 1000; echo \"$NANODE_DUMMY_SECRET\""))
        .await
        .expect("starts");
    ended(&tasks, &counted.task_id).await;
    let whole = std::fs::read(&counted.log_path).expect("log");
    let last = tasks
        .read(
            &TaskRead {
                task_id: counted.task_id.clone(),
                offset: None,
                limit: Some(30),
            },
            &redactor,
        )
        .await
        .expect("reads");
    assert_eq!(last.total_bytes, whole.len() as u64);
    assert_eq!(last.offset, whole.len() as u64 - 30);
    assert_eq!(last.next_offset, whole.len() as u64);
    assert!(
        last.text
            .starts_with(&String::from_utf8_lossy(&whole[whole.len() - 30..whole.len() - 19]).to_string())
    );
    assert!(
        !last.text.contains("nanode-dummy-value"),
        "scrubbed: {}",
        last.text
    );
    assert_eq!(last.state, TaskState::Exited);
    assert_eq!(last.exit_code, Some(0));
    let first = tasks
        .read(
            &TaskRead {
                task_id: counted.task_id.clone(),
                offset: Some(0),
                limit: Some(4),
            },
            &redactor,
        )
        .await
        .expect("reads");
    assert_eq!(
        (first.text.as_str(), first.offset, first.next_offset),
        ("1\n2\n", 0, 4)
    );
    let past = tasks
        .read(
            &TaskRead {
                task_id: counted.task_id.clone(),
                offset: Some(1_000_000),
                limit: None,
            },
            &redactor,
        )
        .await
        .expect("reads");
    assert_eq!((past.text.as_str(), past.next_offset), ("", whole.len() as u64));
    assert_eq!(
        tasks
            .read(
                &TaskRead {
                    task_id: "t-nothere".to_owned(),
                    offset: None,
                    limit: None,
                },
                &redactor,
            )
            .await
            .map(|_| ())
            .map_err(|e| e.code.to_string()),
        Err(codes::NOT_FOUND.to_owned())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn task_output_gives_what_is_new_and_cuts_it_to_the_cap() {
    let Some(place) = Place::new("task_output_gives_what_is_new_and_cuts_it_to_the_cap") else {
        return;
    };
    let (tasks, _) = place.tasks(Limits {
        result_cap: 2048,
        ..Limits::default()
    });
    let t = tasks
        .start(params("echo first; read -t 300 x < /dev/zero; sleep 300"))
        .await
        .expect("starts");
    let deadline = Instant::now() + PATIENCE;
    let text = loop {
        let reply = tasks
            .call("task.output", &json!({"task_id": t.task_id}))
            .await
            .expect("output");
        let text = reply["text"].as_str().unwrap_or_default().to_owned();
        // The answer names the command too: only the line after the heading
        // is what it wrote.
        if text.contains("New output since your last read:\nfirst\n") {
            break text;
        }
        assert!(Instant::now() < deadline, "{text}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(text.contains("is running"), "{text}");
    assert!(text.contains(&format!("Log: {}", t.log_path.display())), "{text}");
    let reply = tasks
        .call("task.output", &json!({"task_id": t.task_id}))
        .await
        .expect("output");
    assert!(
        reply["text"]
            .as_str()
            .unwrap_or_default()
            .contains("No new output"),
        "{reply}"
    );
    let list = tasks.call("task.output", &json!({})).await.expect("list");
    assert!(
        list["text"].as_str().unwrap_or_default().contains(&t.task_id),
        "{list}"
    );
    tasks
        .stop(&t.task_id, Some(TaskStoppedBy::Agent))
        .await
        .expect("stops");

    let big = tasks.start(params("seq 1 5000")).await.expect("starts");
    ended(&tasks, &big.task_id).await;
    let reply = tasks
        .call("task.output", &json!({"task_id": big.task_id}))
        .await
        .expect("output");
    let text = reply["text"].as_str().unwrap_or_default();
    assert!(text.len() <= 2048, "{}", text.len());
    assert!(
        text.contains("earlier bytes of new output are not shown"),
        "{text}"
    );
    assert!(text.contains("\n5000\n"), "{text}");
    // Its end was in that answer: no notice says it again.
    assert_eq!(tasks.take_notes(false), "");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_daemon_ends_what_an_earlier_one_ran_and_reports_it_lost() {
    let Some(place) = Place::new("a_new_daemon_ends_what_an_earlier_one_ran_and_reports_it_lost") else {
        return;
    };
    // The earlier daemon: its runtime goes away without ending its task.
    let (id, ended_one) = {
        let home = place.home.clone();
        let workspace = place.workspace.clone();
        let user = place.user.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .expect("runtime");
            rt.block_on(async move {
                let tasks = Tasks::new(
                    Runner::new(user),
                    &home,
                    Arc::new(Vec::new),
                    workspace.clone(),
                    Limits::default(),
                );
                tasks.set_base(
                    workspace.clone(),
                    vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())],
                );
                let done = tasks.start(params("echo done")).await.expect("starts");
                ended(&tasks, &done.task_id).await;
                let running = tasks
                    .start(params(
                        "echo before the restart; sleep 300 & echo $! > orphan.pid; wait",
                    ))
                    .await
                    .expect("starts");
                pid_in(&workspace.join("orphan.pid")).await;
                (running.task_id, done.task_id)
            })
        })
        .join()
        .expect("thread")
    };
    let orphan = pid_in(&place.workspace.join("orphan.pid")).await;
    // Its shell died with its thread; what it started lives on.
    assert!(alive(orphan), "the orphan runs until a daemon ends it");
    let stray = place.home.join("tasks").join("t-stray0.log");
    std::fs::write(&stray, "x").expect("stray");

    let (tasks, reports) = place.tasks(Limits::default());
    gone(orphan).await;
    assert!(!stray.exists(), "a log no task names goes");
    let list = tasks.list();
    let lost = list.iter().find(|t| t.task_id == id).expect("remembered");
    assert_eq!(lost.state, TaskState::Lost);
    assert!(lost.ended_at.is_some());
    let done = list.iter().find(|t| t.task_id == ended_one).expect("remembered");
    assert_eq!(done.state, TaskState::Exited);
    let reports = lock(&reports).clone();
    assert!(
        matches!(&reports[..], [Report::Ended(e)] if e.task_id == id && e.status == TaskEndStatus::Lost),
        "{reports:?}"
    );
    let notice = tasks.take_notes(false);
    // The earlier one's notice for the task that exited, and the lost one.
    assert!(
        notice.contains(&format!("Background task {ended_one}")),
        "{notice}"
    );
    assert!(notice.contains(&format!("Background task {id}")), "{notice}");
    assert!(notice.contains("is gone"), "{notice}");
    assert!(notice.contains("before the restart"), "its last output: {notice}");
    // And a daemon after that one remembers the same, with nothing to tell.
    drop(tasks);
    let (again, reports) = place.tasks(Limits::default());
    assert_eq!(again.list().len(), 2);
    assert!(lock(&reports).is_empty());
    assert_eq!(again.take_notes(false), "");
    // What an ended task printed is read from its log, and what the agent
    // read of it is remembered across daemons.
    let done = again
        .list()
        .into_iter()
        .find(|t| t.task_id == ended_one)
        .expect("remembered");
    assert_eq!(done.output_bytes, "done\n".len() as u64);
    let reply = again
        .call("task.output", &json!({"task_id": ended_one}))
        .await
        .expect("output");
    assert!(
        reply["text"].as_str().unwrap_or_default().contains("done\n"),
        "{reply}"
    );
    drop(again);
    let (third, _) = place.tasks(Limits::default());
    let reply = third
        .call("task.output", &json!({"task_id": ended_one}))
        .await
        .expect("output");
    assert!(
        reply["text"]
            .as_str()
            .unwrap_or_default()
            .contains("No new output"),
        "{reply}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn ended_tasks_beyond_the_limit_are_forgotten_with_their_logs() {
    let Some(place) = Place::new("ended_tasks_beyond_the_limit_are_forgotten_with_their_logs") else {
        return;
    };
    let (tasks, _) = place.tasks(Limits {
        max_ended: 2,
        ..Limits::default()
    });
    let mut logs = Vec::new();
    for _ in 0..3 {
        let t = tasks.start(params("echo hi")).await.expect("starts");
        ended(&tasks, &t.task_id).await;
        // The agent was told of it.
        assert!(tasks.take_notes(false).contains(&t.task_id));
        logs.push((t.task_id, t.log_path));
    }
    let deadline = Instant::now() + PATIENCE;
    while logs[0].1.exists() {
        assert!(Instant::now() < deadline, "the oldest log stays");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let ids: Vec<String> = tasks.list().into_iter().map(|t| t.task_id).collect();
    assert_eq!(ids, vec![logs[1].0.clone(), logs[2].0.clone()]);
    assert!(logs[1].1.exists() && logs[2].1.exists());

    // Ones the agent was not told of are kept, up to as many more; then
    // the oldest go, and the next notice says how many.
    let mut untold = Vec::new();
    for _ in 0..5 {
        let t = tasks.start(params("echo hi")).await.expect("starts");
        ended(&tasks, &t.task_id).await;
        untold.push(t.task_id);
    }
    let ids: Vec<String> = tasks.list().into_iter().map(|t| t.task_id).collect();
    assert_eq!(
        ids,
        untold[1..].to_vec(),
        "the told ones go first, then the oldest untold"
    );
    let notice = tasks.take_notes(false);
    assert!(
        notice.contains("1 earlier background tasks ended and are no longer remembered"),
        "{notice}"
    );
    for id in &untold[1..] {
        assert!(notice.contains(id.as_str()), "{notice}");
    }
    assert!(!notice.contains(untold[0].as_str()), "{notice}");
    // Told now: back to the limit at the next end.
    let t = tasks.start(params("echo hi")).await.expect("starts");
    ended(&tasks, &t.task_id).await;
    assert_eq!(tasks.list().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wait_ends_with_a_notice_a_refusal_or_its_limit() {
    let Some(place) = Place::new("a_wait_ends_with_a_notice_a_refusal_or_its_limit") else {
        return;
    };
    let (tasks, _) = place.tasks(Limits {
        hold: Duration::from_millis(700),
        ..Limits::default()
    });
    // Nothing runs: nothing to wait for, even when allowed.
    tasks.set_gate(true, true);
    assert_eq!(tasks.settle(true).await, "");
    // A server does not hold.
    let server = tasks
        .start(StartParams {
            command: "sleep 300".to_owned(),
            notify: Some(false),
            ..StartParams::default()
        })
        .await
        .expect("starts");
    assert_eq!(tasks.settle(true).await, "");

    // A task with notify holds until it ends.
    tasks.set_gate(true, true);
    let short = tasks
        .start(params("sleep 0.3; echo finished"))
        .await
        .expect("starts");
    let wait = tokio::spawn({
        let tasks = tasks.clone();
        async move { tasks.settle(true).await }
    });
    let deadline = Instant::now() + PATIENCE;
    while !tasks.holding() {
        assert!(Instant::now() < deadline, "no wait");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let notice = tokio::time::timeout(PATIENCE, wait)
        .await
        .expect("ends")
        .expect("task");
    assert!(
        notice.contains(&short.task_id) && notice.contains("exited with code 0"),
        "{notice}"
    );
    assert!(notice.contains("finished"), "{notice}");
    assert!(!tasks.holding());

    // Not holding (`hold: false`) gives what is there, without waiting.
    let older = tasks.start(params("sleep 300")).await.expect("starts");
    assert_eq!(tasks.settle(false).await, "");

    // The core ends a wait (an input, an abort): empty.
    let wait = tokio::spawn({
        let tasks = tasks.clone();
        async move { tasks.settle(true).await }
    });
    let deadline = Instant::now() + PATIENCE;
    while !tasks.holding() {
        assert!(Instant::now() < deadline, "no wait");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tasks.set_gate(true, false);
    assert_eq!(
        tokio::time::timeout(PATIENCE, wait)
            .await
            .expect("ends")
            .expect("task"),
        ""
    );
    assert_eq!(tasks.settle(true).await, "", "not allowed: no wait");

    // Released (an abort, the harness gone, the daemon stopping) while a
    // notice waits: nothing, and the notice stays for the next run.
    tasks.set_gate(true, true);
    let quick = tasks.start(params("echo quick")).await.expect("starts");
    let wait = tokio::spawn({
        let tasks = tasks.clone();
        async move { tasks.settle(true).await }
    });
    // That wait gets `quick`'s notice; the next one waits for `long`.
    let notice = tokio::time::timeout(PATIENCE, wait)
        .await
        .expect("ends")
        .expect("task");
    assert!(notice.contains(&quick.task_id), "{notice}");
    let wait = tokio::spawn({
        let tasks = tasks.clone();
        async move { tasks.settle(true).await }
    });
    let deadline = Instant::now() + PATIENCE;
    while !tasks.holding() {
        assert!(Instant::now() < deadline, "no wait");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tasks.set_gate(false, false);
    assert_eq!(
        tokio::time::timeout(PATIENCE, wait)
            .await
            .expect("ends")
            .expect("task"),
        "",
        "an abort ends a wait"
    );
    let pending = tasks.start(params("echo pending")).await.expect("starts");
    ended(&tasks, &pending.task_id).await;
    assert_eq!(tasks.settle(true).await, "", "a notice waits, and is not given");
    tasks.set_gate(true, true);
    let notice = tasks.take_notes(true);
    assert!(
        notice.contains(&pending.task_id),
        "kept for the next run: {notice}"
    );

    // An abort ends what the running tasks hold.
    tasks.stop_holding();
    assert_eq!(
        tokio::time::timeout(Duration::from_millis(300), tasks.settle(true)).await,
        Ok(String::new()),
        "after an abort, a task holds no run"
    );
    let long = tasks.start(params("sleep 300")).await.expect("starts");

    // At its limit, a wait ends with a notice naming what still runs, and
    // those tasks hold no run from then on.
    tasks.set_gate(true, true);
    let notice = tokio::time::timeout(PATIENCE, tasks.settle(true))
        .await
        .expect("ends");
    assert!(
        notice.contains("still running") && notice.contains(&long.task_id),
        "{notice}"
    );
    assert!(!notice.contains(&server.task_id), "{notice}");
    assert!(
        !notice.contains(&older.task_id),
        "the abort ended what it held: {notice}"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_millis(300), tasks.settle(true)).await,
        Ok(String::new())
    );
    // Its end is still told.
    tasks
        .stop(&long.task_id, Some(TaskStoppedBy::User))
        .await
        .expect("stops");
    assert!(tasks.take_notes(false).contains(&long.task_id));

    // The start of a run lists what runs.
    let start = tasks.take_notes(true);
    assert!(
        start.contains("still running") && start.contains(&server.task_id),
        "{start}"
    );
    tasks.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_reads_a_log_and_cannot_write_it() {
    let Some(place) = Place::new("the_agent_reads_a_log_and_cannot_write_it") else {
        return;
    };
    if place.user.is_none() {
        eprintln!("SKIPPED the_agent_reads_a_log_and_cannot_write_it: needs root, to run as nobody");
        return;
    }
    let (tasks, _) = place.tasks(Limits::default());
    let t = tasks.start(params("echo readable")).await.expect("starts");
    ended(&tasks, &t.task_id).await;
    let log = t.log_path.display().to_string();
    let dir = place.home.join("tasks").display().to_string();
    let script = format!(
        "grep -q readable '{log}' || exit 10; \
         (echo x >> '{log}') 2>/dev/null && exit 11; \
         touch '{dir}/new' 2>/dev/null && exit 12; \
         rm -f '{log}' 2>/dev/null; test -f '{log}' || exit 13; exit 0"
    );
    let status = Runner::new(place.user.clone())
        .command("/bin/bash", &place.workspace)
        .arg("-c")
        .arg(script)
        .env("PATH", "/usr/bin:/bin")
        .status()
        .await
        .expect("runs");
    assert_eq!(
        status.code(),
        Some(0),
        "the agent reads the log and cannot change it"
    );
}

#[test]
fn ids_are_short_random_and_base32() {
    let ids: Vec<String> = (0..50).map(|_| new_id()).collect();
    for id in &ids {
        assert_eq!(id.len(), 8);
        assert!(id.starts_with("t-"));
        assert!(
            id[2..]
                .bytes()
                .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b)),
            "{id}"
        );
    }
    let mut unique = ids.clone();
    unique.sort();
    unique.dedup();
    assert!(unique.len() > 45, "random: {ids:?}");
}

#[test]
fn notices_fit_their_cap() {
    let many: Vec<String> = (0..20)
        .map(|i| format!("Background task {i}: {}", "x".repeat(1000)))
        .collect();
    let text = join_notices(&many, 5000);
    assert!(text.len() <= 5000 + 200, "{}", text.len());
    assert!(text.starts_with(NOTICE_HEADER));
    assert!(
        text.contains("more background task notices did not fit"),
        "{text}"
    );
    assert_eq!(join_notices(&[], 5000), "");
    assert_eq!(human(250), "250 ms");
    assert_eq!(human(133_000), "2m 13s");
    assert_eq!(human(3_840_000), "1h 4m");
    assert_eq!(cut_tail("héllo", 4), "llo");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_is_reported_before_its_end_with_the_items_id() {
    let Some(place) = Place::new("a_start_is_reported_before_its_end_with_the_items_id") else {
        return;
    };
    // Tasks that end at once, started back to back: the more there are, the
    // likelier one ends while its start is reported. None waits for another
    // to end, so all of them may run at the same time.
    const STARTS: usize = 20;
    let (tasks, reports) = place.tasks(Limits {
        max_running: STARTS,
        ..Limits::default()
    });
    let raw = "call with a non-ASCII id é";
    let mut ids = Vec::new();
    for _ in 0..STARTS {
        let t = tasks
            .start(StartParams {
                command: "true".to_owned(),
                item_id: Some(raw.to_owned()),
                ..StartParams::default()
            })
            .await
            .expect("starts");
        ids.push(t.task_id);
    }
    for id in &ids {
        ended(&tasks, id).await;
    }
    let reports = lock(&reports).clone();
    for id in &ids {
        let started = reports
            .iter()
            .position(|r| matches!(r, Report::Started(s) if &s.task_id == id))
            .expect("started");
        let ended = reports
            .iter()
            .position(|r| matches!(r, Report::Ended(e) if &e.task_id == id))
            .expect("ended");
        assert!(started < ended, "{reports:?}");
    }
    let item = crate::items::item_id(raw);
    assert!(nanode_proto::is_valid_opaque_id(&item));
    assert!(
        reports
            .iter()
            .all(|r| !matches!(r, Report::Started(s) if s.item_id.as_deref() != Some(item.as_str()))),
        "{reports:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn task_output_counts_bytes_whatever_the_encoding() {
    let Some(place) = Place::new("task_output_counts_bytes_whatever_the_encoding") else {
        return;
    };
    let (tasks, _) = place.tasks(Limits {
        result_cap: 2048,
        ..Limits::default()
    });
    // Invalid bytes, and a character cut at the end: each shown as U+FFFD,
    // longer than the bytes it stands for.
    let odd = tasks
        .start(params("printf 'ok\\377\\376\\375a\\342\\202'"))
        .await
        .expect("starts");
    ended(&tasks, &odd.task_id).await;
    let reply = tasks
        .call("task.output", &json!({"task_id": odd.task_id}))
        .await
        .expect("output");
    let text = reply["text"].as_str().unwrap_or_default();
    assert!(text.contains("ok\u{FFFD}\u{FFFD}\u{FFFD}a\u{FFFD}"), "{text}");
    assert!(!text.contains("earlier bytes"), "{text}");
    // More of them than fit: what is left out is counted in bytes.
    let many = tasks
        .start(params("head -c 3000 /dev/zero | tr '\\0' '\\377'"))
        .await
        .expect("starts");
    ended(&tasks, &many.task_id).await;
    let reply = tasks
        .call("task.output", &json!({"task_id": many.task_id}))
        .await
        .expect("output");
    let text = reply["text"].as_str().unwrap_or_default();
    assert!(text.len() <= 2048, "{}", text.len());
    let shown = text.matches('\u{FFFD}').count();
    assert_eq!(shown, 1024 / 3);
    assert!(
        text.contains(&format!("[{} earlier bytes of new output", 3000 - shown)),
        "{text}"
    );
}

#[test]
fn a_lossy_tail_counts_the_bytes_it_shows() {
    assert_eq!(lossy_tail(b"ab\xe2\x82\xac", 3), ("\u{20ac}".to_owned(), 3));
    assert_eq!(lossy_tail(b"ab\xe2\x82\xac", 4), ("b\u{20ac}".to_owned(), 4));
    assert_eq!(lossy_tail(b"\xff\xff", 4), ("\u{FFFD}".to_owned(), 1));
    assert_eq!(lossy_tail(b"a\xe2\x82", 10), ("a\u{FFFD}".to_owned(), 3));
    assert_eq!(lossy_tail(b"\xe2\x82\xacz", 2), ("z".to_owned(), 1));
    assert_eq!(lossy_tail(b"", 10), (String::new(), 0));
    for (bytes, cap) in [(&b"x\xffy\xc3\xa9\xf0\x9f"[..], 5), (&b"\xc3\xa9\xc3\xa9"[..], 3)] {
        let (text, used) = lossy_tail(bytes, cap);
        assert!(text.len() <= cap);
        assert_eq!(text, String::from_utf8_lossy(&bytes[bytes.len() - used..]));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_scrubs_a_secret_its_range_only_partly_holds() {
    let Some(place) = Place::new("a_read_scrubs_a_secret_its_range_only_partly_holds") else {
        return;
    };
    let (tasks, _) = place.tasks(Limits::default());
    let redactor = Redactor::default();
    redactor.add_secrets([("NANODE_DUMMY_SECRET", "nanode-dummy-value")]);
    let t = tasks
        .start(params("printf 'xx %s yy' \"$NANODE_DUMMY_SECRET\""))
        .await
        .expect("starts");
    ended(&tasks, &t.task_id).await;
    let read = |offset: u64, limit: u64| {
        let tasks = tasks.clone();
        let redactor = redactor.clone();
        let task_id = t.task_id.clone();
        async move {
            tasks
                .read(
                    &TaskRead {
                        task_id,
                        offset: Some(offset),
                        limit: Some(limit),
                    },
                    &redactor,
                )
                .await
                .expect("reads")
        }
    };
    let redacted = "[redacted:NANODE_DUMMY_SECRET]";
    // Across the start of the secret, and across its end.
    let head = read(0, 8).await;
    assert_eq!(
        (head.text.as_str(), head.next_offset),
        ("xx [redacted:NANODE_DUMMY_SECRET]", 8)
    );
    let rest = read(8, 100).await;
    assert_eq!(rest.text, format!("{redacted} yy"));
    assert_eq!(rest.next_offset, "xx nanode-dummy-value yy".len() as u64);
    // A byte at a time: no piece of it.
    let whole = "xx nanode-dummy-value yy";
    for offset in 0..whole.len() as u64 {
        let one = read(offset, 1).await;
        assert_eq!(one.next_offset, offset + 1);
        let i = usize::try_from(offset).expect("small");
        if (3..21).contains(&i) {
            assert_eq!(one.text, redacted, "at {offset}");
        } else {
            assert_eq!(one.text, &whole[i..=i], "at {offset}");
        }
    }
}

/// A connection whose writes fail.
struct Broken;

impl tokio::io::AsyncWrite for Broken {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        _: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::task::Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()))
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notice_whose_answer_cannot_be_written_waits_again() {
    let Some(place) = Place::new("a_notice_whose_answer_cannot_be_written_waits_again") else {
        return;
    };
    let (tasks, _) = place.tasks(Limits::default());
    tasks.set_gate(true, true);
    let t = tasks.start(params("echo hi")).await.expect("starts");
    ended(&tasks, &t.task_id).await;
    let (read, _peer) = tokio::io::duplex(64);
    let sent = tokio::time::timeout(PATIENCE, serve_settle(&tasks, json!({}), read, Broken))
        .await
        .expect("answers");
    assert!(sent.is_err());
    let notice = tasks.take_notes(false);
    assert!(notice.contains(&t.task_id), "{notice}");
    assert_eq!(tasks.take_notes(false), "", "once");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shutdown_returns_with_every_end_reported() {
    let Some(place) = Place::new("a_shutdown_returns_with_every_end_reported") else {
        return;
    };
    let (tasks, reports) = place.tasks(Limits::default());
    let mut ids = Vec::new();
    for _ in 0..4 {
        ids.push(tasks.start(params("sleep 300")).await.expect("starts").task_id);
    }
    tasks.shutdown().await;
    let reports = lock(&reports).clone();
    for id in &ids {
        assert!(
            reports.iter().any(
                |r| matches!(r, Report::Ended(e) if &e.task_id == id && e.status == TaskEndStatus::Stopped)
            ),
            "{id}: {reports:?}"
        );
    }
}

fn recorded(task_id: &str, command: &str) -> nanode_proto::capsule::RunningTask {
    nanode_proto::capsule::RunningTask {
        task_id: task_id.to_owned(),
        title: "Dev server".to_owned(),
        command: command.to_owned(),
        notify: false,
        started_at: Utc::now() - chrono::Duration::minutes(5),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_that_ran_on_a_machine_that_is_gone_is_lost_once() {
    let Some(place) = Place::new("a_task_that_ran_on_a_machine_that_is_gone_is_lost_once") else {
        return;
    };
    let (tasks, reports) = place.tasks(Limits::default());
    let known = tasks.start(params("echo hi")).await.expect("starts");
    ended(&tasks, &known.task_id).await;
    assert!(tasks.take_notes(false).contains(&known.task_id));
    lock(&reports).clear();
    let gone = "t-gone22";
    // The registry wins for a task it knows; an id that is not one is
    // left out.
    tasks.adopt_gone(&[
        recorded(&known.task_id, "echo hi"),
        recorded(gone, "npm run dev"),
        recorded("../escape", "x"),
    ]);
    let reports_now = lock(&reports).clone();
    assert!(
        matches!(&reports_now[..], [Report::Ended(e)]
            if e.task_id == gone && e.status == TaskEndStatus::Lost && e.exit_code.is_none()
            && e.stopped_by.is_none() && e.duration_ms >= 5 * 60 * 1000),
        "{reports_now:?}"
    );
    let info = tasks
        .list()
        .into_iter()
        .find(|t| t.task_id == gone)
        .expect("listed");
    assert_eq!(
        (info.state, info.notify, info.output_bytes),
        (TaskState::Lost, false, 0)
    );
    assert_eq!(tasks.list().len(), 2);
    // Twice: nothing more.
    tasks.adopt_gone(&[recorded(gone, "npm run dev")]);
    assert_eq!(lock(&reports).len(), 1);

    let notice = tasks.take_notes(true);
    assert!(notice.starts_with(NOTICE_HEADER), "{notice}");
    assert!(
        notice.contains(&format!(
            "Background task {gone} (`npm run dev`) is no longer running: the machine it ran on was replaced \
             while this thread slept. Its output is gone. Start it again if it is still needed."
        )),
        "{notice}"
    );
    assert!(!notice.contains("Full log"), "{notice}");
    let reply = tasks
        .call("task.output", &json!({"task_id": gone}))
        .await
        .expect("output");
    let text = reply["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("was replaced while this thread slept") && text.contains("Its output is gone"),
        "{text}"
    );
    assert!(!text.contains("Log:"), "{text}");
    let read = tasks
        .read(
            &TaskRead {
                task_id: gone.to_owned(),
                offset: None,
                limit: None,
            },
            &Redactor::default(),
        )
        .await
        .expect("an empty read, not an error");
    assert_eq!(
        (read.text.as_str(), read.total_bytes, read.state),
        ("", 0, TaskState::Lost)
    );

    // A later daemon remembers it, as it is, and reports nothing.
    drop(tasks);
    let (again, reports) = place.tasks(Limits::default());
    again.adopt_gone(&[recorded(gone, "npm run dev")]);
    assert!(lock(&reports).is_empty());
    assert_eq!(again.take_notes(false), "");
    let reply = again
        .call("task.output", &json!({"task_id": gone}))
        .await
        .expect("output");
    assert!(
        reply["text"]
            .as_str()
            .unwrap_or_default()
            .contains("Its output is gone"),
        "{reply}"
    );
}
