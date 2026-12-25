//! The daemon's processes, from `/proc`.

use std::time::Duration;

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::time::Instant;

use super::wait::DEADLINE;

/// A process, as `/proc/<pid>/stat` has it.
#[derive(Debug)]
pub struct Process {
    pub pid: i32,
    pub name: String,
    /// `Z` is a zombie: it has ended and its parent has not asked how.
    pub state: char,
    pub ppid: i32,
    pub pgid: i32,
    pub sid: i32,
}

/// The process `pid`, a zombie included.
pub fn process(pid: i32) -> Option<Process> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name stands in brackets and may hold spaces and brackets itself.
    let (open, close) = (stat.find('(')?, stat.rfind(')')?);
    let mut after = stat[close + 1..].split_whitespace();
    Some(Process {
        pid,
        name: stat[open + 1..close].to_owned(),
        state: after.next()?.chars().next()?,
        ppid: after.next()?.parse().ok()?,
        pgid: after.next()?.parse().ok()?,
        sid: after.next()?.parse().ok()?,
    })
}

/// Every process, zombies included.
pub fn processes_and_zombies() -> Vec<Process> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| process(e.file_name().to_str()?.parse().ok()?))
        .collect()
}

/// Every live process.
pub fn processes() -> Vec<Process> {
    let mut all = processes_and_zombies();
    all.retain(|p| p.state != 'Z');
    all
}

/// The command line of `pid`, its arguments with a space between them.
pub fn command_line(pid: i32) -> String {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|c| String::from_utf8_lossy(&c).replace('\0', " ").trim().to_owned())
        .unwrap_or_default()
}

/// The live processes whose command line has `needle`.
pub fn running(needle: &str) -> Vec<i32> {
    processes()
        .into_iter()
        .map(|p| p.pid)
        .filter(|pid| command_line(*pid).contains(needle))
        .collect()
}

/// The user `pid` runs as.
pub fn uid_of(pid: i32) -> Option<u32> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let uids = status.lines().find_map(|l| l.strip_prefix("Uid:"))?;
    uids.split_whitespace().next()?.parse().ok()
}

/// The sessions of the daemon's terminals: its children that lead one.
pub fn terminal_sessions(daemon: i32) -> Vec<i32> {
    processes()
        .into_iter()
        .filter(|p| p.ppid == daemon && p.sid == p.pid)
        .map(|p| p.pid)
        .collect()
}

/// The live processes of these sessions.
pub fn session_members(sessions: &[i32]) -> Vec<i32> {
    processes()
        .into_iter()
        .filter(|p| sessions.contains(&p.sid))
        .map(|p| p.pid)
        .collect()
}

/// Kills every process of these sessions.
pub fn kill_sessions(sessions: &[i32]) {
    for p in processes() {
        if sessions.contains(&p.sid) {
            let _ = killpg(Pid::from_raw(p.pgid), Signal::SIGKILL);
            let _ = nix::sys::signal::kill(Pid::from_raw(p.pid), Signal::SIGKILL);
        }
    }
}

/// The pid of Pi under the daemon (at most one, unless it is restarting).
/// Pi renames itself (`pi`), so it is found as the daemon's child that leads
/// a process group of its own. A terminal's shell leads a session too, and a
/// background task's and a subagent's carry the terminals' mark.
pub fn pi_pids(daemon: i32) -> Vec<i32> {
    processes_and_zombies()
        .into_iter()
        .filter(|p| p.ppid == daemon && p.pgid == p.pid && p.sid != p.pid)
        .map(|p| p.pid)
        .filter(|pid| !is_task(*pid) && !is_agent(*pid))
        .collect()
}

/// Whether `pid` is one of a background task's processes (it carries the
/// mark of one).
pub fn is_task(pid: i32) -> bool {
    environ(pid)
        .iter()
        .any(|v| v.starts_with("NANODE_TERMINAL=") && v.contains("-task-"))
}

/// Whether `pid` is one of a subagent's processes (it carries the mark of
/// one).
pub fn is_agent(pid: i32) -> bool {
    environ(pid)
        .iter()
        .any(|v| v.starts_with("NANODE_TERMINAL=") && v.contains("-agent-"))
}

/// The process groups of the daemon's subagents.
pub fn agent_groups(daemon: i32) -> Vec<i32> {
    processes()
        .into_iter()
        .filter(|p| p.ppid == daemon && p.pgid == p.pid && is_agent(p.pid))
        .map(|p| p.pid)
        .collect()
}

/// The process groups of the daemon's background tasks.
pub fn task_groups(daemon: i32) -> Vec<i32> {
    processes()
        .into_iter()
        .filter(|p| p.ppid == daemon && p.pgid == p.pid && is_task(p.pid))
        .map(|p| p.pid)
        .collect()
}

/// Waits for Pi under `daemon` and returns its pid.
pub async fn wait_pi(daemon: i32, not: &[i32]) -> i32 {
    let until = Instant::now() + DEADLINE;
    loop {
        if let Some(pid) = pi_pids(daemon).into_iter().find(|p| !not.contains(p)) {
            return pid;
        }
        if Instant::now() > until {
            let ps = std::process::Command::new("ps")
                .args(["-eo", "pid,ppid,pgid,user,args"])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default();
            panic!("Pi did not start under {daemon}:\n{ps}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// `/proc/<pid>/environ` as `NAME=value` strings.
pub fn environ(pid: i32) -> Vec<String> {
    std::fs::read(format!("/proc/{pid}/environ"))
        .unwrap_or_default()
        .split(|b| *b == 0)
        .filter(|v| !v.is_empty())
        .map(|v| String::from_utf8_lossy(v).into_owned())
        .collect()
}
