//! The machine's processes as `/proc` lists them, and the process groups
//! the daemon records in root's `run/`, so that a daemon starting after a
//! `SIGKILL` of the last one can end what that one left running.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use nix::sys::signal::{Signal, kill, killpg};
use nix::unistd::Pid;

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
pub fn all() -> Vec<Proc> {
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

/// Records a process group and its leader's start time in `path`, a file
/// in root's `run/`, for [`end_recorded_group`].
pub fn record_group(path: &Path, pgid: i32) -> std::io::Result<()> {
    let Some(Proc { start, .. }) = running(pgid) else {
        return Ok(());
    };
    crate::files::write_atomic(path, format!("{pgid} {start}\n").as_bytes(), 0o600)
}

/// Ends the process group recorded in `path` by [`record_group`], if it is
/// still that group, and deletes the record. It is when its leader runs
/// with the recorded start time, or when the leader is gone and members are
/// left (a group id is not reused while it has members). A leader with
/// another start time is someone else's process. What is below the leader
/// goes too: Pi starts its tools in sessions of their own. `true` when
/// something was ended.
pub fn end_recorded_group(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let _ = std::fs::remove_file(path);
    let mut parts = text.split_whitespace().map(str::parse::<u64>);
    let (Some(Ok(pgid)), Some(Ok(start))) = (parts.next(), parts.next()) else {
        return false;
    };
    let Ok(pgid) = i32::try_from(pgid) else {
        return false;
    };
    if pgid <= 1 {
        return false;
    }
    let leader = running(pgid);
    if leader.as_ref().is_some_and(|leader| leader.start != start) {
        return false;
    }
    // Found before anything is killed, while they are still the leader's.
    let below = match leader {
        Some(_) => tree(&all(), |p| p.pid == pgid),
        None => Vec::new(),
    };
    let group = |pgid| killpg(Pid::from_raw(pgid), Signal::SIGKILL).is_ok();
    let mut ended = group(pgid);
    for p in below.iter().filter(|p| p.pid != pgid) {
        ended |= group(p.pid);
        ended |= kill(Pid::from_raw(p.pid), Signal::SIGKILL).is_ok();
    }
    ended
}

/// The process `pid`, unless it is gone or a zombie.
fn running(pid: i32) -> Option<Proc> {
    stat(pid).filter(|p| p.state != 'Z')
}

/// Deletes the record of a process group made with
/// [`record_group`], if it still names `pgid`.
pub fn forget_group(path: &Path, pgid: i32) {
    let names_it = std::fs::read_to_string(path)
        .is_ok_and(|text| text.split_whitespace().next() == Some(pgid.to_string().as_str()));
    if names_it {
        let _ = std::fs::remove_file(path);
    }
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
}
