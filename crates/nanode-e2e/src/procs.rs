//! Processes as the process table (`/proc`) shows them: all of the
//! computer, one machine's, and those of its screen.

use std::path::{Path, PathBuf};
use std::time::Duration;

use nanode_fakes::wait::{eventually, eventually_ok};

/// One process, as `/proc` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    /// Its id.
    pub pid: i32,
    /// Its parent's id.
    pub ppid: i32,
    /// Its process group.
    pub pgid: i32,
    /// Its state's letter: `R`, `S`, `T` (stopped), `Z` (ended), ….
    pub state: char,
    /// Its real, effective, saved and filesystem user ids.
    pub uids: Vec<u32>,
    /// What the kernel calls it (`comm`), which a program may change.
    pub comm: String,
    /// The base name of the program it runs (`argv[0]`, else `comm`).
    pub name: String,
    /// Its arguments, joined by spaces.
    pub cmdline: String,
}

impl Proc {
    /// The process `pid`, while there is one.
    pub fn read(pid: i32) -> Option<Self> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // `comm` is in parentheses and may hold anything; the fields after
        // the last `)` are fixed: state, ppid, pgrp, …
        let (head, tail) = stat.rsplit_once(')')?;
        let comm = head.split_once('(')?.1.to_owned();
        let mut fields = tail.split_whitespace();
        let state = fields.next()?.chars().next()?;
        let ppid = fields.next()?.parse().ok()?;
        let pgid = fields.next()?.parse().ok()?;
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let uids = status
            .lines()
            .find_map(|l| l.strip_prefix("Uid:"))?
            .split_whitespace()
            .filter_map(|uid| uid.parse().ok())
            .collect();
        let raw = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let args: Vec<String> = raw
            .split(|b| *b == 0)
            .filter(|a| !a.is_empty())
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect();
        let name = args
            .first()
            .and_then(|a| Path::new(a).file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| comm.clone());
        Some(Self {
            pid,
            ppid,
            pgid,
            state,
            uids,
            comm,
            name,
            cmdline: args.join(" "),
        })
    }

    /// Its real user id.
    pub fn uid(&self) -> u32 {
        self.uids.first().copied().unwrap_or(u32::MAX)
    }

    /// What part of a screen this process is, if it is one: the display
    /// server, the window manager, the VNC server, the web bridge, the
    /// browser, the recorder, or a program that only talks to a display.
    pub fn screen_part(&self) -> Option<&'static str> {
        let name = self.name.as_str();
        Some(match name {
            "Xvfb" | "Xorg" | "X" => "display",
            "openbox" => "window manager",
            "x11vnc" => "VNC server",
            "ffmpeg" => "recorder",
            "xdotool" | "xprop" | "xdpyinfo" | "xwd" | "import" | "scrot" => "display client",
            _ if name.starts_with("nanoded") && self.cmdline.contains("desktop-bridge") => "web bridge",
            _ if name.contains("chrome") || name.contains("chromium") => "browser",
            _ if self.cmdline.contains("--user-data-dir=") || self.cmdline.contains("--type=renderer") => {
                "browser"
            }
            _ => return None,
        })
    }
}

impl std::fmt::Display for Proc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut cmd: String = self.cmdline.chars().take(160).collect();
        if cmd.len() < self.cmdline.len() {
            cmd.push('…');
        }
        write!(
            f,
            "pid {} pgid {} uid {} {}: {cmd}",
            self.pid,
            self.pgid,
            self.uid(),
            self.name
        )
    }
}

/// Every process of the computer but this one, by id.
pub fn all() -> Vec<Proc> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let me = i32::try_from(std::process::id()).ok();
    let mut pids: Vec<i32> = entries
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .filter(|pid| Some(*pid) != me)
        .collect();
    pids.sort_unstable();
    pids.into_iter().filter_map(Proc::read).collect()
}

/// Every process whose command line holds `needle`.
pub fn running(needle: &str) -> Vec<Proc> {
    let mut found = all();
    found.retain(|p| p.cmdline.contains(needle));
    found
}

/// How long a process that was ended may take to be gone.
pub const GONE_LIMIT: Duration = Duration::from_secs(20);

/// Waits until no process's command line holds `needle`.
pub async fn wait_gone(needle: &str, what: &str) {
    eventually_ok(&format!("{what} is gone"), GONE_LIMIT, async || {
        let left = running(needle);
        if left.is_empty() { Ok(()) } else { Err(left) }
    })
    .await;
}

/// Waits until a process runs `command` (its command line ends with it:
/// the command itself, or a shell running it), not merely names it.
pub async fn wait_running(command: &str, what: &str) {
    eventually(&format!("{what} runs"), Duration::from_secs(30), async || {
        running(command).iter().any(|p| p.cmdline.ends_with(command))
    })
    .await;
}

/// The process group the local provider recorded for a machine
/// (`meta.json`), while it has one.
pub fn machine_group(machine_dir: &Path) -> Option<i32> {
    let meta = std::fs::read_to_string(machine_dir.join("meta.json")).ok()?;
    let meta: serde_json::Value = serde_json::from_str(&meta).ok()?;
    meta["pgid"].as_i64().and_then(|g| i32::try_from(g).ok())
}

/// Every process of the computer that belongs to `dir`: in process group
/// `group`, or working in, homed in (`HOME`, `NANODE_HOME`) or naming a
/// path under `dir`. A machine's own processes all do: the local provider
/// gives each machine a directory that holds its home, its daemon's state
/// and its workspace, and a program that leaves the machine's process
/// group (the desktop leads a group of its own) still lives there. Reading
/// another user's environment needs root, which these tests run as; for
/// processes it cannot read, only the group and the arguments count.
pub fn processes_of(dir: &Path, group: Option<i32>) -> Vec<Proc> {
    let mut roots = vec![dir.to_string_lossy().into_owned()];
    if let Ok(real) = dir.canonicalize() {
        let real = real.to_string_lossy().into_owned();
        if !roots.contains(&real) {
            roots.push(real);
        }
    }
    let under = |path: &str| {
        roots
            .iter()
            .any(|r| path == r || path.starts_with(&format!("{r}/")))
    };
    let mut found = Vec::new();
    for proc in all() {
        let pid = proc.pid;
        let cwd = std::fs::read_link(format!("/proc/{pid}/cwd"))
            .map(|p| p.to_string_lossy().trim_end_matches(" (deleted)").to_owned())
            .unwrap_or_default();
        let env = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
        let homed = env.split(|b| *b == 0).any(|var| {
            let var = String::from_utf8_lossy(var);
            ["HOME=", "NANODE_HOME=", "PWD="]
                .iter()
                .any(|k| var.strip_prefix(k).is_some_and(&under))
        });
        let belongs = group.is_some_and(|g| g == proc.pgid)
            || under(&cwd)
            || homed
            || roots.iter().any(|r| proc.cmdline.contains(r.as_str()));
        if belongs {
            found.push(proc);
        }
    }
    found
}

/// The directories outside its profile that each running browser of
/// `procs` holds: Chromium keeps its single-instance socket in a directory
/// of its own under the temporary directory (`SingletonSocket` in the
/// profile links there), and only a clean exit removes it. When that
/// temporary directory is a link (the daemon gives a short one in `/tmp`
/// when the home is too deep for a socket's path), the link is listed too.
pub fn browser_temp_dirs(procs: &[Proc]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for proc in procs {
        let Some(profile) = proc
            .cmdline
            .split(' ')
            .find_map(|a| a.strip_prefix("--user-data-dir="))
        else {
            continue;
        };
        if let Ok(socket) = std::fs::read_link(Path::new(profile).join("SingletonSocket"))
            && let Some(dir) = socket.parent()
            && !found.iter().any(|d: &PathBuf| d == dir)
        {
            found.push(dir.to_path_buf());
            if let Some(tmp) = dir.parent()
                && std::fs::symlink_metadata(tmp).is_ok_and(|m| m.file_type().is_symlink())
            {
                found.push(tmp.to_path_buf());
            }
        }
    }
    found
}

/// The processes of `dir` (see [`processes_of`]) that are part of a screen.
pub fn screen_processes(dir: &Path, group: Option<i32>) -> Vec<Proc> {
    processes_of(dir, group)
        .into_iter()
        .filter(|p| p.screen_part().is_some())
        .collect()
}
