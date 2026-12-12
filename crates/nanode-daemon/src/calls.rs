//! The main agent: its Pi's pid, and its tool calls that are running now,
//! as the core reads them from Pi (`tool_execution_start` to
//! `tool_execution_end`).
//!
//! Any process of the agent user can connect to the local socket, a
//! subagent included. The socket takes most methods only from the main Pi's
//! own process, by the connection's peer credentials ([`Calls::is_main`],
//! `socket.rs`). On top of that a request that only the main agent may make
//! (`agent.run`, `thread.start`, `task.start`) must name, as its id, a tool
//! call of the main Pi of the right tool that is running now and has not
//! been named by such a request before ([`Calls::claim`]), so that one tool
//! call makes one such request. A subagent's own tool calls are never here:
//! the core records the main Pi's alone.
//!
//! Under Claude Code (harness-claude-code.md, Nanode's tools) the tools are
//! not in the harness's process but in `nanoded mcp`, which the main
//! `claude` starts as its own child: a connection is the main agent's when
//! it comes from that pid, or from a process whose parent it is and whose
//! program is this daemon's binary ([`Calls::set_bridge`]). Claude Code's
//! subagents run in the main process and use the same bridge; the core
//! refuses them the main agent's tools when Claude Code asks permission,
//! and their tool calls are never recorded here, so they cannot claim one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nanode_proto::{ErrorInfo, codes};
use tokio::sync::Notify;
use tokio::time::Instant;

/// How long a request waits for its tool call to be seen running. Pi writes
/// `tool_execution_start` before the tool runs, but the core reads Pi's
/// output on its own path, so the request can arrive first; the wait is
/// the core's lag (longer only while its outbox is full).
pub const SEEN_WAIT: Duration = Duration::from_secs(5);

/// The main agent's running tool calls. Cheap to clone.
#[derive(Clone, Default)]
pub struct Calls {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    running: Mutex<HashMap<String, Running>>,
    changed: Notify,
    /// The running main Pi's pid; `None` while none runs.
    main_pid: Mutex<Option<i32>>,
    /// The program of the bridge a main `claude` starts (`nanoded mcp`);
    /// `None` under Pi.
    bridge: Mutex<Option<PathBuf>>,
}

struct Running {
    tool: String,
    claimed: bool,
}

/// Why a claim was refused at once.
#[derive(Debug, PartialEq, Eq)]
enum Refused {
    /// Not running (yet, or any more).
    Unknown,
    WrongTool(String),
    Used,
}

/// Whether process `pid` (as `proc` shows it) is a child of `parent`
/// running `exe`. Read as root: the agent user cannot make its processes'
/// entries say otherwise. A process that exits and whose pid is reused in
/// between is a child of whoever started it, so the check holds for it too.
fn is_bridge(proc: &Path, pid: i32, parent: i32, exe: &Path) -> bool {
    let dir = proc.join(pid.to_string());
    let Ok(stat) = std::fs::read_to_string(dir.join("stat")) else {
        return false;
    };
    // `pid (comm) state ppid ...`: comm may hold spaces and parentheses.
    let Some(ppid) = stat
        .rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().nth(1))
        .and_then(|p| p.parse::<i32>().ok())
    else {
        return false;
    };
    if ppid != parent {
        return false;
    }
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    std::fs::read_link(dir.join("exe")).is_ok_and(|running| canonical(&running) == canonical(exe))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Calls {
    /// The main Pi started (with this pid), or exited (`None`).
    pub fn set_main_pid(&self, pid: Option<i32>) {
        *lock(&self.inner.main_pid) = pid;
    }

    /// Whether `pid` is the running main Pi's: its extension's
    /// connections come from it (Pi is started through `setpriv` and
    /// `env`, which exec, so it keeps the pid the daemon started).
    pub fn is_main(&self, pid: Option<i32>) -> bool {
        let Some(pid) = pid else {
            return false;
        };
        let Some(main) = *lock(&self.inner.main_pid) else {
            return false;
        };
        if pid == main {
            return true;
        }
        let bridge = lock(&self.inner.bridge).clone();
        bridge.is_some_and(|exe| is_bridge(Path::new("/proc"), pid, main, &exe))
    }

    /// Claude Code is the harness: its bridge, a child of the main process
    /// running `exe`, speaks for it (`None` under Pi).
    pub fn set_bridge(&self, exe: Option<PathBuf>) {
        *lock(&self.inner.bridge) = exe;
    }

    /// The main Pi started tool call `id` of `tool`.
    pub fn started(&self, id: &str, tool: &str) {
        lock(&self.inner.running).insert(
            id.to_owned(),
            Running {
                tool: tool.to_owned(),
                claimed: false,
            },
        );
        self.inner.changed.notify_waiters();
    }

    /// Tool call `id` ended.
    pub fn ended(&self, id: &str) {
        lock(&self.inner.running).remove(id);
        self.inner.changed.notify_waiters();
    }

    /// No tool call runs: the run ended, or Pi exited.
    pub fn clear(&self) {
        lock(&self.inner.running).clear();
        self.inner.changed.notify_waiters();
    }

    fn try_claim(&self, id: &str, tool: &str) -> Result<(), Refused> {
        let mut running = lock(&self.inner.running);
        let Some(call) = running.get_mut(id) else {
            return Err(Refused::Unknown);
        };
        if call.tool != tool {
            return Err(Refused::WrongTool(call.tool.clone()));
        }
        if call.claimed {
            return Err(Refused::Used);
        }
        call.claimed = true;
        Ok(())
    }

    /// Claims running tool call `id` of `tool` for one request: it must be
    /// the main agent's, of that tool, running, and not claimed before. A
    /// call not seen yet is waited for up to `wait`. Refusals are
    /// `invalid_request`.
    pub async fn claim(&self, id: &str, tool: &str, wait: Duration) -> Result<(), ErrorInfo> {
        let refuse = |why: String| {
            ErrorInfo::new(
                codes::INVALID_REQUEST,
                format!("{why}: only the main agent's running `{tool}` tool call may ask this"),
            )
        };
        if id.is_empty() {
            return Err(refuse("no item_id".to_owned()));
        }
        let deadline = Instant::now() + wait;
        loop {
            let changed = self.inner.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            match self.try_claim(id, tool) {
                Ok(()) => return Ok(()),
                Err(Refused::WrongTool(other)) => {
                    return Err(refuse(format!("tool call {id} is a `{other}` call")));
                }
                Err(Refused::Used) => {
                    return Err(refuse(format!("tool call {id} already made this request")));
                }
                Err(Refused::Unknown) => {}
            }
            if tokio::time::timeout_at(deadline, changed.as_mut()).await.is_err() {
                return Err(refuse(format!("no tool call {id} is running")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bridge_is_a_child_of_the_main_process_running_the_daemon() {
        let dir = tempfile::tempdir().expect("tmp");
        let exe = dir.path().join("nanoded");
        std::fs::write(&exe, "").expect("exe");
        let other = dir.path().join("bash");
        std::fs::write(&other, "").expect("other");
        let proc_entry = |pid: i32, ppid: i32, program: &Path| {
            let d = dir.path().join("proc").join(pid.to_string());
            std::fs::create_dir_all(&d).expect("dir");
            std::fs::write(d.join("stat"), format!("{pid} (odd ) name) S {ppid} {pid} 0")).expect("stat");
            std::os::unix::fs::symlink(program, d.join("exe")).expect("link");
        };
        proc_entry(20, 10, &exe);
        proc_entry(21, 10, &other);
        proc_entry(22, 11, &exe);
        let proc = dir.path().join("proc");
        assert!(is_bridge(&proc, 20, 10, &exe));
        assert!(!is_bridge(&proc, 21, 10, &exe), "another program");
        assert!(!is_bridge(&proc, 22, 10, &exe), "another parent");
        assert!(!is_bridge(&proc, 23, 10, &exe), "gone");
    }

    #[test]
    fn without_a_bridge_only_the_main_pid_is_main() {
        let calls = Calls::default();
        assert!(!calls.is_main(Some(1)));
        calls.set_main_pid(Some(std::process::id() as i32));
        assert!(calls.is_main(Some(std::process::id() as i32)));
        assert!(!calls.is_main(None));
        // This test's own process is no child of itself.
        calls.set_bridge(Some(PathBuf::from("/proc/self/exe")));
        assert!(!calls.is_main(Some(1)));
    }

    #[tokio::test]
    async fn a_running_call_of_the_right_tool_is_claimed_once() {
        let calls = Calls::default();
        calls.started("toolu_1", "run_subagent");
        assert!(
            calls
                .claim("toolu_1", "run_subagent", Duration::ZERO)
                .await
                .is_ok()
        );
        let again = calls
            .claim("toolu_1", "run_subagent", Duration::ZERO)
            .await
            .expect_err("used");
        assert_eq!(again.code, codes::INVALID_REQUEST.into());
        assert!(again.message.contains("already"), "{again:?}");

        calls.started("toolu_2", "bash");
        let wrong = calls
            .claim("toolu_2", "thread_start", Duration::ZERO)
            .await
            .expect_err("wrong tool");
        assert!(wrong.message.contains("`bash` call"), "{wrong:?}");
        // A wrong guess does not use the call up for its own tool.
        calls.started("toolu_3", "task_start");
        assert!(
            calls
                .claim("toolu_3", "start_thread", Duration::ZERO)
                .await
                .is_err()
        );
        assert!(calls.claim("toolu_3", "task_start", Duration::ZERO).await.is_ok());

        // Ended, or never there: refused after the wait.
        calls.started("toolu_4", "start_thread");
        calls.ended("toolu_4");
        assert!(
            calls
                .claim("toolu_4", "start_thread", Duration::from_millis(50))
                .await
                .is_err()
        );
        assert!(calls.claim("", "start_thread", Duration::ZERO).await.is_err());
        calls.started("toolu_5", "run_subagent");
        calls.clear();
        assert!(
            calls
                .claim("toolu_5", "run_subagent", Duration::ZERO)
                .await
                .is_err()
        );
    }

    #[test]
    fn only_the_running_main_pi_is_the_main_agent() {
        let calls = Calls::default();
        assert!(!calls.is_main(Some(10)), "no Pi runs");
        calls.set_main_pid(Some(10));
        assert!(calls.is_main(Some(10)));
        assert!(!calls.is_main(Some(11)));
        assert!(!calls.is_main(None));
        // Restarted: the new pid, not the old one.
        calls.set_main_pid(None);
        assert!(!calls.is_main(Some(10)));
        calls.set_main_pid(Some(12));
        assert!(calls.is_main(Some(12)) && !calls.is_main(Some(10)));
    }

    #[tokio::test]
    async fn a_call_the_core_has_not_read_yet_is_waited_for() {
        let calls = Calls::default();
        let late = calls.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            late.started("toolu_9", "run_subagent");
        });
        let started = Instant::now();
        calls
            .claim("toolu_9", "run_subagent", Duration::from_secs(10))
            .await
            .expect("claimed once seen");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
