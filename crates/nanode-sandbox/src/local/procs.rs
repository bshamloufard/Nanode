//! A machine's processes: finding them in `/proc`, telling them from a
//! stranger's, and stopping, continuing and killing them. The parent module
//! says what a machine's processes are and why each check is made; nothing
//! is signalled that has not passed them.

use std::time::Duration;

use nix::errno::Errno;
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::time::Instant;

use super::machine::{Meta, Session, StoredState};
use crate::types::{ProviderError, SandboxState};

/// How long an operation waits for processes to stop, die or appear.
pub(super) const SETTLE_DEADLINE: Duration = Duration::from_secs(20);

/// How long one stop signal is given before the group is let run and
/// stopped again.
const STOP_ATTEMPT: Duration = Duration::from_millis(500);

/// How long `create` waits for a concurrent `create` of the same key.
const POLL_INTERVAL: Duration = Duration::from_millis(20);

pub(super) async fn derive_state(meta: &Meta) -> SandboxState {
    let alive = live_group(meta).await.is_some();
    match (meta.state, alive) {
        (StoredState::Running, true) => SandboxState::Running,
        (StoredState::Paused, true) => SandboxState::Paused,
        // A group that died without the provider stopping it is a machine
        // that stopped by itself: the disk is kept, memory is lost.
        _ => SandboxState::Stopped,
    }
}

/// The machine's process group, if it is still the one the provider
/// started (see the module doc). Only such a group is ever signalled.
async fn our_group(meta: &Meta) -> Option<i32> {
    let pgid = meta.pgid?;
    let start = meta.pgid_start;
    tokio::task::spawn_blocking(move || is_our_group(pgid, start))
        .await
        .unwrap_or(false)
        .then_some(pgid)
}

/// [`our_group`], when a process of it is alive.
pub(super) async fn live_group(meta: &Meta) -> Option<i32> {
    let pgid = our_group(meta).await?;
    group_alive(pgid).await.then_some(pgid)
}

/// Whether `pgid` may be signalled at all: not init's, not a whole-system
/// id, and not the group of this very process.
pub(super) fn signallable(pgid: i32) -> bool {
    pgid > 1 && pgid != nix::unistd::getpgrp().as_raw()
}

#[cfg(target_os = "linux")]
fn is_our_group(pgid: i32, start: Option<u64>) -> bool {
    if !signallable(pgid) {
        return false;
    }
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pgid}/stat")) else {
        // The leader is gone (see the module doc's known limits).
        return false;
    };
    matches!(parse_stat(&stat), Some((_, pgrp)) if pgrp == pgid)
        && start.is_some()
        && parse_start_time(&stat) == start
}

/// Without `/proc` the leader's start time cannot be read.
#[cfg(not(target_os = "linux"))]
fn is_our_group(pgid: i32, _start: Option<u64>) -> bool {
    signallable(pgid)
}

/// The start time of process `pid`, from `/proc`.
pub(super) async fn leader_start_time(pid: i32) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let stat = tokio::fs::read_to_string(format!("/proc/{pid}/stat"))
            .await
            .ok()?;
        parse_start_time(&stat)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

/// The provider's own session, which is never signalled.
#[cfg(target_os = "linux")]
pub(super) fn own_session() -> Option<i32> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    parse_session(&stat)
}

/// Whether `session` is still the one a daemon was started in: an id above
/// 1, not the provider's own session, and a leader that leads it and
/// started when recorded.
#[cfg(target_os = "linux")]
pub(super) fn is_our_session(session: Session) -> bool {
    let sid = session.sid;
    if sid <= 1 || Some(sid) == own_session() {
        return false;
    }
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{sid}/stat")) else {
        return false;
    };
    parse_session(&stat) == Some(sid) && parse_start_time(&stat) == Some(session.start)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn is_our_session(_session: Session) -> bool {
    false
}

/// The ids of the machine's daemon sessions that may be signalled.
pub(super) async fn our_sessions(meta: &Meta) -> Vec<i32> {
    let sessions = meta.sessions.clone();
    tokio::task::spawn_blocking(move || {
        sessions
            .into_iter()
            .filter(|s| is_our_session(*s))
            .map(|s| s.sid)
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// Every process of the machine that may be signalled: its group, if it
/// is still the provider's, and its daemons' sessions.
pub(super) async fn machine_procs(meta: &Meta) -> Procs {
    Procs {
        group: our_group(meta).await,
        sessions: our_sessions(meta).await,
    }
}

/// Sends `signal` to the group. A group that is already gone is not an error.
pub(super) fn signal_group(pgid: i32, signal: Signal) -> Result<(), ProviderError> {
    if !signallable(pgid) {
        return Err(ProviderError::fatal(format!(
            "refusing to signal process group {pgid}"
        )));
    }
    match killpg(Pid::from_raw(pgid), signal) {
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(errno) => Err(ProviderError::fatal(format!("signalling the machine: {errno}"))),
    }
}

/// A live process of a machine: its id, state letter (from `/proc`) and
/// process group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Member {
    pub(super) pid: i32,
    pub(super) state: char,
    pub(super) pgrp: i32,
}

/// The processes of a machine that may be signalled: those of its process
/// group and of its daemons' sessions (each already checked to be the
/// provider's own).
#[derive(Debug, Clone, Default)]
pub(super) struct Procs {
    pub(super) group: Option<i32>,
    pub(super) sessions: Vec<i32>,
}

impl Procs {
    /// Their live members.
    pub(super) async fn members(&self) -> Vec<Member> {
        if self.group.is_none() && self.sessions.is_empty() {
            return Vec::new();
        }
        let (group, sessions) = (self.group, self.sessions.clone());
        tokio::task::spawn_blocking(move || machine_members(group, &sessions))
            .await
            .unwrap_or_default()
    }

    /// Sends `signal` to the machine's group and to the groups of
    /// `members`. A group lies within one session, so these hold nothing
    /// but the machine's processes.
    fn signal(&self, members: &[Member], signal: Signal) -> Result<(), ProviderError> {
        let mut groups: Vec<i32> = self.group.into_iter().collect();
        groups.extend(members.iter().map(|m| m.pgrp));
        groups.sort_unstable();
        groups.dedup();
        for group in groups {
            signal_group(group, signal)?;
        }
        Ok(())
    }
}

pub(super) fn is_stopped(state: char) -> bool {
    matches!(state, 'T' | 't')
}

/// Stops every process of the machine and waits until all are stopped.
///
/// One signal is not always enough. A process that has just made a child
/// with `vfork` waits for the child to start its program, and cannot be
/// stopped while it waits; if the signal stops the child first, the parent
/// waits for ever and never shows as stopped. So when the machine has not
/// settled after a moment it is let run for an instant and stopped again.
/// A process started in a new group while the signal went out is found
/// and stopped on the next look.
pub(super) async fn stop_procs(procs: &Procs) -> Result<bool, ProviderError> {
    let until = Instant::now() + SETTLE_DEADLINE;
    loop {
        procs.signal(&procs.members().await, Signal::SIGSTOP)?;
        let settled = wait_until(STOP_ATTEMPT, || async {
            let running: Vec<Member> = procs
                .members()
                .await
                .into_iter()
                .filter(|m| !is_stopped(m.state))
                .collect();
            if running.is_empty() {
                return true;
            }
            let fresh = Procs::default();
            let _ = fresh.signal(&running, Signal::SIGSTOP);
            false
        })
        .await;
        if settled {
            return Ok(true);
        }
        if Instant::now() >= until {
            return Ok(false);
        }
        procs.signal(&procs.members().await, Signal::SIGCONT)?;
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Continues every process of the machine.
pub(super) async fn cont_procs(procs: &Procs) -> Result<(), ProviderError> {
    procs.signal(&procs.members().await, Signal::SIGCONT)
}

/// Kills every process of the machine and waits until none is left alive,
/// killing any that was started meanwhile.
pub(super) async fn kill_procs(procs: &Procs) -> Result<(), ProviderError> {
    procs.signal(&procs.members().await, Signal::SIGKILL)?;
    let gone = wait_until(SETTLE_DEADLINE, || async {
        let members = procs.members().await;
        if members.is_empty() {
            return true;
        }
        let _ = procs.signal(&members, Signal::SIGKILL);
        false
    })
    .await;
    if gone {
        Ok(())
    } else {
        tracing::warn!(?procs, "processes did not die in time");
        Err(ProviderError::transient())
    }
}

/// Polls `condition` until it holds or `deadline` has passed.
pub(super) async fn wait_until<F, Fut>(deadline: Duration, mut condition: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let until = Instant::now() + deadline;
    loop {
        if condition().await {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Whether any process of the group is alive (a zombie is not).
pub(super) async fn group_alive(pgid: i32) -> bool {
    !group_members(pgid).await.is_empty()
}

/// Whether every live process of the group is stopped.
#[cfg(test)]
pub(super) async fn group_stopped(pgid: i32) -> bool {
    group_members(pgid)
        .await
        .iter()
        .all(|(_, state)| matches!(state, 'T' | 't'))
}

/// The live processes of a group with their state letter from `/proc`.
#[cfg(target_os = "linux")]
async fn group_members(pgid: i32) -> Vec<(i32, char)> {
    tokio::task::spawn_blocking(move || proc_group_members(pgid))
        .await
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
pub(super) fn proc_group_members(pgid: i32) -> Vec<(i32, char)> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut members = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else {
            continue;
        };
        // Gone between listing and reading: skip.
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        if let Some((state, pgrp)) = parse_stat(&stat)
            && pgrp == pgid
            && !matches!(state, 'Z' | 'X' | 'x')
        {
            members.push((pid, state));
        }
    }
    members
}

/// The live processes in group `group` or in one of `sessions`, every
/// process below one of them, and the members of every session one of
/// them leads (a session made later, such as a terminal's).
#[cfg(target_os = "linux")]
pub(super) fn machine_members(group: Option<i32>, sessions: &[i32]) -> Vec<Member> {
    use std::collections::{HashMap, HashSet};
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    // Every live process: (member, parent, session).
    let mut all: Vec<(Member, i32, i32)> = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else {
            continue;
        };
        // Gone between listing and reading: skip.
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let (Some((state, pgrp)), Some(ppid), Some(sid)) =
            (parse_stat(&stat), parse_parent(&stat), parse_session(&stat))
        else {
            continue;
        };
        if !matches!(state, 'Z' | 'X' | 'x') {
            all.push((Member { pid, state, pgrp }, ppid, sid));
        }
    }
    let mut children: HashMap<i32, Vec<usize>> = HashMap::new();
    let mut in_session: HashMap<i32, Vec<usize>> = HashMap::new();
    for (i, (_, ppid, sid)) in all.iter().enumerate() {
        children.entry(*ppid).or_default().push(i);
        in_session.entry(*sid).or_default().push(i);
    }
    let mut todo: Vec<usize> = (0..all.len())
        .filter(|&i| Some(all[i].0.pgrp) == group || sessions.contains(&all[i].2))
        .collect();
    let mut found: HashSet<usize> = HashSet::new();
    while let Some(i) = todo.pop() {
        if !found.insert(i) {
            continue;
        }
        let (member, _, sid) = all[i];
        todo.extend(children.get(&member.pid).into_iter().flatten().copied());
        if sid == member.pid {
            todo.extend(in_session.get(&sid).into_iter().flatten().copied());
        }
    }
    let me = i32::try_from(std::process::id()).unwrap_or(-1);
    let mut members: Vec<Member> = found
        .into_iter()
        .map(|i| all[i].0)
        // Never the provider itself or a group it may not signal.
        .filter(|m| m.pid > 1 && m.pid != me && signallable(m.pgrp))
        .collect();
    members.sort_unstable_by_key(|m| m.pid);
    members
}

/// Field 4 (`ppid`) of a `/proc/<pid>/stat` line.
#[cfg(target_os = "linux")]
fn parse_parent(stat: &str) -> Option<i32> {
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// Field 6 (`session`) of a `/proc/<pid>/stat` line.
#[cfg(target_os = "linux")]
pub(super) fn parse_session(stat: &str) -> Option<i32> {
    let rest = &stat[stat.rfind(')')? + 1..];
    // State, parent, group, session.
    rest.split_whitespace().nth(3)?.parse().ok()
}

/// The state letter and process group from a `/proc/<pid>/stat` line. The
/// command name is in parentheses and may contain anything, so fields are
/// counted from the last `)`.
#[cfg(target_os = "linux")]
pub(super) fn parse_stat(stat: &str) -> Option<(char, i32)> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let mut fields = rest.split_whitespace();
    let state = fields.next()?.chars().next()?;
    let _ppid = fields.next()?;
    let pgrp = fields.next()?.parse().ok()?;
    Some((state, pgrp))
}

/// Field 22 (`starttime`) of a `/proc/<pid>/stat` line.
#[cfg(target_os = "linux")]
pub(super) fn parse_start_time(stat: &str) -> Option<u64> {
    let rest = &stat[stat.rfind(')')? + 1..];
    // Fields 3.. follow the name; field 22 is the 20th of them.
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// Without `/proc`, a group is alive while it can be signalled, and its
/// stopped state cannot be observed.
#[cfg(not(target_os = "linux"))]
async fn group_members(pgid: i32) -> Vec<(i32, char)> {
    match killpg(Pid::from_raw(pgid), None) {
        Ok(()) => vec![(pgid, 'T')],
        Err(_) => Vec::new(),
    }
}

/// Without `/proc`, sessions are not used (the daemon joins the machine's
/// group); the group is seen as one stopped member while it exists.
#[cfg(not(target_os = "linux"))]
pub(super) fn machine_members(group: Option<i32>, _sessions: &[i32]) -> Vec<Member> {
    group
        .filter(|g| killpg(Pid::from_raw(*g), None).is_ok())
        .map(|g| Member {
            pid: g,
            state: 'T',
            pgrp: g,
        })
        .into_iter()
        .collect()
}
