//! The daemon's processes, from `/proc`.

use std::time::Duration;

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::time::Instant;

use super::wait::DEADLINE;

/// `(pid, ppid, pgid, sid)` of every process.
pub fn processes() -> Vec<(i32, i32, i32, i32)> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|e| e.file_name().to_string_lossy().parse::<i32>().ok())
        .filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let after = &stat[stat.rfind(')')? + 2..];
            let f: Vec<&str> = after.split(' ').collect();
            if f.first() == Some(&"Z") {
                return None;
            }
            Some((
                pid,
                f.get(1)?.parse().ok()?,
                f.get(2)?.parse().ok()?,
                f.get(3)?.parse().ok()?,
            ))
        })
        .collect()
}

/// The sessions of the daemon's terminals: its children that lead one.
pub fn terminal_sessions(daemon: i32) -> Vec<i32> {
    processes()
        .into_iter()
        .filter(|(pid, ppid, _, sid)| *ppid == daemon && sid == pid)
        .map(|(pid, ..)| pid)
        .collect()
}

/// The live processes of these sessions.
pub fn session_members(sessions: &[i32]) -> Vec<i32> {
    processes()
        .into_iter()
        .filter(|(_, _, _, sid)| sessions.contains(sid))
        .map(|(pid, ..)| pid)
        .collect()
}

/// Kills every process of these sessions.
pub fn kill_sessions(sessions: &[i32]) {
    for (pid, _, pgid, sid) in processes() {
        if sessions.contains(&sid) {
            let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
            let _ = nix::sys::signal::kill(Pid::from_raw(pid), Signal::SIGKILL);
        }
    }
}

/// The pid of Pi under the daemon (at most one, unless it is restarting).
pub fn pi_pids(daemon: i32) -> Vec<i32> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return out;
    };
    for entry in dir.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        // The fields after the command name: state, ppid, ...
        let Some(after) = stat.rfind(')').map(|i| &stat[i + 2..]) else {
            continue;
        };
        let fields: Vec<&str> = after.split(' ').collect();
        let ppid = fields.get(1).and_then(|p| p.parse::<i32>().ok());
        let pgid = fields.get(2).and_then(|p| p.parse::<i32>().ok());
        let sid = fields.get(3).and_then(|p| p.parse::<i32>().ok());
        // Pi renames itself (`pi`), so it is found as the daemon's child that
        // leads a process group of its own. A terminal's shell leads a
        // session too, and a background task's and a subagent's carry the
        // terminals' mark.
        if ppid == Some(daemon) && pgid == Some(pid) && sid != Some(pid) && !is_task(pid) && !is_agent(pid) {
            out.push(pid);
        }
    }
    out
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
        .filter(|(pid, ppid, pgid, _)| *ppid == daemon && pgid == pid && is_agent(*pid))
        .map(|(pid, ..)| pid)
        .collect()
}

/// The process groups of the daemon's background tasks.
pub fn task_groups(daemon: i32) -> Vec<i32> {
    processes()
        .into_iter()
        .filter(|(pid, ppid, pgid, _)| *ppid == daemon && pgid == pid && is_task(*pid))
        .map(|(pid, ..)| pid)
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
