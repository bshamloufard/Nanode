//! Finding and ending a terminal's processes. A terminal's shell leads a
//! session of its own; interactive bash puts each job in a process group
//! of its own within it, and a program may start a session of its own
//! below it. A program that forks into a session of its own and lets its
//! parent exit (`setsid sleep &`, a daemon) is no longer below the shell,
//! so every terminal's processes also carry [`MARK_VAR`] in their
//! environment. A terminal's processes are its session's members and the
//! processes marked as its, everything below them, and the members of the
//! sessions they lead, found in `/proc`. A program that drops the variable
//! from its environment and leaves the tree is not found.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::time::Duration;

use nix::sys::signal::{Signal, kill, killpg};
use nix::unistd::Pid;

/// The environment variable that marks a terminal's processes:
/// `<machine key>-<terminal id>`.
pub const MARK_VAR: &str = "NANODE_TERMINAL";

/// Whose processes to end.
#[derive(Clone, Debug)]
pub struct Target {
    /// The session the terminal's shell leads.
    pub sid: Option<i32>,
    /// A process group whose leader the caller has not reaped yet (so its
    /// id is not someone else's): a background task's.
    pub group: Option<i32>,
    /// [`MARK_VAR`]'s value, or the start of it when `prefix`.
    pub mark: String,
    pub prefix: bool,
}

impl Target {
    /// One terminal: its shell's session and its mark.
    pub fn terminal(sid: i32, mark: String) -> Self {
        Self {
            sid: Some(sid),
            group: None,
            mark,
            prefix: false,
        }
    }

    /// One background task: its process group, while its leader is not
    /// reaped (a process that has not run its program yet does not carry
    /// the mark), and its mark.
    pub fn task(group: Option<i32>, mark: String) -> Self {
        Self {
            sid: None,
            group,
            mark,
            prefix: false,
        }
    }

    fn marks(&self, pid: i32) -> bool {
        if self.mark.is_empty() {
            return false;
        }
        let Ok(environ) = std::fs::read(format!("/proc/{pid}/environ")) else {
            return false;
        };
        let want = format!("{MARK_VAR}={}", self.mark);
        environ.split(|b| *b == 0).any(|entry| {
            if self.prefix {
                entry.starts_with(want.as_bytes())
            } else {
                entry == want.as_bytes()
            }
        })
    }
}

/// This machine's key for [`MARK_VAR`], kept in `run/` across restarts so
/// that a later daemon finds what an earlier one's terminals left. Made
/// once, at random, so that daemons sharing a host never match each
/// other's.
pub fn machine_key(run: &Path) -> String {
    let path = run.join("terminal-key");
    if let Ok(key) = std::fs::read_to_string(&path) {
        let key = key.trim();
        if key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
            return key.to_owned();
        }
    }
    let key = hex::encode(rand::random::<[u8; 16]>());
    if let Err(e) = crate::files::write_atomic(&path, format!("{key}\n").as_bytes(), 0o600) {
        tracing::warn!(error = %e, "cannot keep the terminals' key");
    }
    key
}

/// One process, from `/proc/<pid>/stat`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proc {
    pub pid: i32,
    pub state: char,
    pub ppid: i32,
    pub pgrp: i32,
    pub sid: i32,
    /// The foreground process group of its controlling terminal.
    pub tpgid: i32,
    /// Clock ticks since boot.
    pub start: u64,
}

/// Parses a `/proc/<pid>/stat` line. The command name may hold spaces and
/// parentheses; the fields resume after the last `)`.
pub fn parse_stat(pid: i32, stat: &str) -> Option<Proc> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    Some(Proc {
        pid,
        state: f.first()?.chars().next()?,
        ppid: f.get(1)?.parse().ok()?,
        pgrp: f.get(2)?.parse().ok()?,
        sid: f.get(3)?.parse().ok()?,
        tpgid: f.get(5)?.parse().ok()?,
        start: f.get(19)?.parse().ok()?,
    })
}

/// One process, `None` when there is no such process.
pub fn stat(pid: i32) -> Option<Proc> {
    parse_stat(pid, &std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

/// Every process, zombies left out.
fn all() -> Vec<Proc> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
        .filter_map(stat)
        .filter(|p| !matches!(p.state, 'Z' | 'X' | 'x'))
        .collect()
}

/// The processes that `seed` picks, everything below one of them, and the
/// members of every session one of them leads.
pub fn tree(procs: &[Proc], seed: impl Fn(&Proc) -> bool) -> Vec<Proc> {
    let mut children: HashMap<i32, Vec<&Proc>> = HashMap::new();
    let mut members: HashMap<i32, Vec<&Proc>> = HashMap::new();
    for p in procs {
        children.entry(p.ppid).or_default().push(p);
        members.entry(p.sid).or_default().push(p);
    }
    let mut found: BTreeSet<i32> = BTreeSet::new();
    let mut todo: Vec<&Proc> = procs.iter().filter(|p| seed(p)).collect();
    let mut out = Vec::new();
    while let Some(p) = todo.pop() {
        if !found.insert(p.pid) {
            continue;
        }
        out.push(p.clone());
        todo.extend(children.get(&p.pid).into_iter().flatten().copied());
        if p.sid == p.pid {
            todo.extend(members.get(&p.pid).into_iter().flatten().copied());
        }
    }
    out
}

/// The target's processes, the daemon and init left out.
fn find(target: &Target) -> Vec<Proc> {
    let me = std::process::id();
    let mine = |p: &Proc| p.pid <= 1 || u32::try_from(p.pid).ok() == Some(me);
    tree(&all(), |p| {
        !mine(p)
            && (target.sid.is_some_and(|sid| sid > 1 && p.sid == sid)
                || target.group.is_some_and(|g| g > 1 && p.pgrp == g)
                || target.marks(p.pid))
    })
    .into_iter()
    .filter(|p| !mine(p))
    .collect()
}

/// Kills, once, every process of the target, and their process groups.
/// Returns how many there were.
fn kill_round(target: &Target) -> usize {
    let own_group = nix::unistd::getpgrp().as_raw();
    let found = find(target);
    let mut groups = BTreeSet::new();
    for p in &found {
        let _ = kill(Pid::from_raw(p.pid), Signal::SIGKILL);
        // A group lies within one session, so it holds only these.
        if p.pgrp > 1 && p.pgrp != own_group {
            groups.insert(p.pgrp);
        }
    }
    for g in groups {
        let _ = killpg(Pid::from_raw(g), Signal::SIGKILL);
    }
    found.len()
}

/// Ends every process of the target, looking again until none is left (a
/// process may start another while it is being killed). Returns whether
/// there was any.
pub fn end_now(target: &Target) -> bool {
    for round in 0..100 {
        if kill_round(target) == 0 {
            return round > 0;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    tracing::warn!(?target.sid, "a terminal's processes were still there after being killed");
    true
}

/// Sends `signal`, once, to every process of the target. Returns how many
/// there were.
pub fn signal_all(target: &Target, signal: Signal) -> usize {
    let found = find(target);
    for p in &found {
        let _ = kill(Pid::from_raw(p.pid), signal);
    }
    found.len()
}

/// How many processes the target has.
pub fn count(target: &Target) -> usize {
    find(target).len()
}

/// [`end_now`] off the runtime's threads.
pub async fn end(target: Target) {
    let _ = tokio::task::spawn_blocking(move || end_now(&target)).await;
}

/// Ends what a previous daemon's terminals left: the sessions it recorded
/// in `text` (`<sid> <start>` lines), each one whose leader still runs with
/// that start time or whose leader is gone (a session id is not reused
/// while the session has members; a leader with another start time is
/// someone else's), and every process marked with this machine's `key`.
/// Returns whether there was anything.
pub fn end_left(text: &str, key: &str) -> bool {
    let mut ended = false;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(Ok(sid)), Some(Ok(start))) = (
            parts.next().map(str::parse::<i32>),
            parts.next().map(str::parse::<u64>),
        ) else {
            continue;
        };
        if sid <= 1 {
            continue;
        }
        match stat(sid) {
            Some(leader) if leader.start != start => continue,
            _ => {}
        }
        ended |= end_now(&Target {
            sid: Some(sid),
            group: None,
            mark: String::new(),
            prefix: false,
        });
    }
    // Background tasks' marks (`<key>-task-<id>`) start the same way.
    ended |= end_now(&Target {
        sid: None,
        group: None,
        mark: format!("{key}-"),
        prefix: true,
    });
    ended
}

/// Yama's setting of who may trace a process.
const PTRACE_SCOPE: &str = "/proc/sys/kernel/yama/ptrace_scope";

/// What to write to [`PTRACE_SCOPE`], given whether the daemon is root and
/// what it holds now (`None`: no Yama): `1` in place of `0`, so that a
/// process may trace only its own descendants, nothing otherwise.
fn ptrace_scope_raise(root: bool, current: Option<&str>) -> Option<&'static str> {
    (root && current.map(str::trim) == Some("0")).then_some("1")
}

/// Where it can, makes the agent unable to trace the user's programs in
/// the terminals it does not run itself (every terminal runs as the agent
/// user): Yama's `ptrace_scope` goes from 0 to 1. A container usually
/// cannot write it; that is no error.
pub fn harden_ptrace() {
    let root = nix::unistd::Uid::effective().is_root();
    let current = std::fs::read_to_string(PTRACE_SCOPE).ok();
    let Some(value) = ptrace_scope_raise(root, current.as_deref()) else {
        return;
    };
    match std::fs::write(PTRACE_SCOPE, value) {
        Ok(()) => tracing::info!("ptrace_scope raised to {value}: a process may trace only its descendants"),
        Err(e) => tracing::info!(error = %e, "ptrace_scope is 0 and cannot be raised"),
    }
}

/// Sends `signal` to the foreground process group of `shell`'s terminal.
/// Returns that group.
pub fn signal_foreground(shell: i32, signal: Signal) -> Option<i32> {
    let group = stat(shell)?.tpgid;
    if group <= 1 {
        return None;
    }
    // Only a group of the shell's own session: the terminal is its. The
    // group's members are looked for, not its leader, which may have
    // exited while the rest runs (the first process of a pipeline).
    if !all().iter().any(|p| p.pgrp == group && p.sid == shell) {
        return None;
    }
    let _ = killpg(Pid::from_raw(group), signal);
    Some(group)
}

/// The last process id given out in the daemon's pid namespace.
pub fn last_pid() -> Option<i32> {
    std::fs::read_to_string("/proc/sys/kernel/ns_last_pid")
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Whether `pid` was given out after `from`, up to `to` (ids wrap).
pub fn given_between(pid: i32, from: i32, to: i32) -> bool {
    if from <= to {
        pid > from && pid <= to
    } else {
        pid > from || pid <= to
    }
}

/// The members of process group `group` in session `sid`, with their
/// start times.
pub fn group_members(group: i32, sid: i32) -> BTreeSet<(i32, u64)> {
    all()
        .into_iter()
        .filter(|p| p.pgrp == group && p.sid == sid)
        .map(|p| (p.pid, p.start))
        .collect()
}

/// Whether `pid` ignores both SIGINT and SIGQUIT, as bash makes a
/// background job do when job control is off.
fn ignores_int_and_quit(pid: i32) -> bool {
    let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
        return false;
    };
    status
        .lines()
        .find_map(|l| l.strip_prefix("SigIgn:"))
        .and_then(|m| u64::from_str_radix(m.trim(), 16).ok())
        .is_some_and(|m| m & 0b110 == 0b110)
}

/// Kills what is left of the command in `shell`'s foreground: its process
/// group, when job control put it in one of its own; otherwise (job
/// control off, the command in the shell's own group) the group's members
/// that were not there before the command (`before`), but neither the
/// shell nor a background job. Returns how many groups or processes.
pub fn kill_foreground(shell: i32, before: &BTreeSet<(i32, u64)>) -> usize {
    let Some(group) = stat(shell).map(|p| p.tpgid) else {
        return 0;
    };
    if group > 1 && group != shell {
        return usize::from(signal_foreground(shell, Signal::SIGKILL).is_some());
    }
    let mut n = 0;
    for p in all() {
        if p.pgrp == shell
            && p.sid == shell
            && p.pid != shell
            && !before.contains(&(p.pid, p.start))
            && !ignores_int_and_quit(p.pid)
        {
            let _ = kill(Pid::from_raw(p.pid), Signal::SIGKILL);
            n += 1;
        }
    }
    n
}

/// The number of `pselect6`, in which bash's line editor waits for keys.
#[cfg(target_arch = "x86_64")]
const PSELECT6: Option<&str> = Some("270");
#[cfg(target_arch = "aarch64")]
const PSELECT6: Option<&str> = Some("72");
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
const PSELECT6: Option<&str> = None;

/// Whether `shell` waits in its line editor: no job of its own in the
/// foreground and blocked where the line editor waits (`read` and
/// `select` wait elsewhere; a child, in `wait4`).
pub fn in_line_editor(shell: i32) -> bool {
    let Some(pselect) = PSELECT6 else {
        return false;
    };
    if stat(shell).is_none_or(|p| p.tpgid != shell) {
        return false;
    }
    std::fs::read_to_string(format!("/proc/{shell}/syscall"))
        .is_ok_and(|s| s.split_whitespace().next() == Some(pselect))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: i32, ppid: i32, sid: i32) -> Proc {
        Proc {
            pid,
            state: 'S',
            ppid,
            pgrp: pid,
            sid,
            tpgid: -1,
            start: 1,
        }
    }

    #[test]
    fn stat_lines_parse_with_odd_names() {
        let line = "42 (a b) c)) S 7 42 40 34816 42 4194560 0 0 0 0 0 0 0 0 20 0 1 0 12345 0 0";
        let got = parse_stat(42, line).expect("parses");
        assert_eq!(
            got,
            Proc {
                pid: 42,
                state: 'S',
                ppid: 7,
                pgrp: 42,
                sid: 40,
                tpgid: 42,
                start: 12345
            }
        );
        assert_eq!(parse_stat(1, "1 (x) S 0"), None);
    }

    #[test]
    fn a_session_tree_holds_members_and_what_is_below_them() {
        let procs = vec![
            p(10, 1, 10),  // the shell
            p(11, 10, 10), // a job
            p(12, 11, 12), // a session of its own below the job
            p(13, 12, 12),
            p(14, 1, 10), // a member whose parent is gone
            p(20, 1, 20), // someone else's
            p(21, 20, 20),
        ];
        let mut pids: Vec<i32> = tree(&procs, |p| p.sid == 10).iter().map(|p| p.pid).collect();
        pids.sort_unstable();
        assert_eq!(pids, vec![10, 11, 12, 13, 14]);
        assert!(tree(&procs, |p| p.sid == 99).is_empty());
    }

    #[test]
    fn a_tree_holds_the_sessions_its_processes_lead() {
        let procs = vec![
            p(30, 1, 30), // a marked process that left the tree
            p(31, 1, 30), // a member of its session whose parent is gone
            p(32, 31, 32),
            p(40, 1, 40),
        ];
        let mut pids: Vec<i32> = tree(&procs, |p| p.pid == 30).iter().map(|p| p.pid).collect();
        pids.sort_unstable();
        assert_eq!(pids, vec![30, 31, 32]);
    }

    #[test]
    fn a_marked_process_is_found() {
        // This test's own process does not carry the mark; a child does.
        let mark = format!("test-{}", std::process::id());
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .env(MARK_VAR, &mark)
            .spawn()
            .expect("sleep");
        let pid = i32::try_from(child.id()).expect("pid");
        let target = Target {
            sid: None,
            group: None,
            mark: mark.clone(),
            prefix: false,
        };
        // Until it has run `sleep`, the child has this process's environment.
        for _ in 0..200 {
            if target.marks(pid) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(target.marks(pid));
        assert!(
            !Target {
                mark: format!("{mark}x"),
                ..target.clone()
            }
            .marks(pid)
        );
        assert!(
            Target {
                mark: "test-".to_owned(),
                prefix: true,
                ..target.clone()
            }
            .marks(pid)
        );
        assert!(end_now(&target));
        let _ = child.wait();
        assert!(!end_now(&target));
    }

    #[test]
    fn ptrace_scope_is_raised_from_0_by_root_only() {
        assert_eq!(ptrace_scope_raise(true, Some("0\n")), Some("1"));
        for kept in ["1\n", "2", "3", "x"] {
            assert_eq!(ptrace_scope_raise(true, Some(kept)), None, "{kept}");
        }
        assert_eq!(ptrace_scope_raise(true, None), None, "no Yama");
        assert_eq!(ptrace_scope_raise(false, Some("0")), None, "not root");
    }
}
