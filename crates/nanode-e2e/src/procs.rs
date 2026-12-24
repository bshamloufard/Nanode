//! The processes of one machine, and of its screen, as the process table
//! shows them.

use std::path::{Path, PathBuf};

/// One process, as `/proc` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    /// Its id.
    pub pid: i32,
    /// Its process group.
    pub pgid: i32,
    /// Its real user id.
    pub uid: u32,
    /// The base name of the program it runs (`argv[0]`, else `comm`).
    pub name: String,
    /// Its arguments, joined by spaces.
    pub cmdline: String,
}

impl Proc {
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
            self.pid, self.pgid, self.uid, self.name
        )
    }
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
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let me = std::process::id();
    let mut found = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        if u32::try_from(pid).ok() == Some(me) {
            continue;
        }
        let Some(proc) = read_proc(pid) else { continue };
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
    found.sort_by_key(|p| p.pid);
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

fn read_proc(pid: i32) -> Option<Proc> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `comm` is in parentheses and may hold anything; the fields after
    // the last `)` are fixed: state, ppid, pgrp, …
    let close = stat.rfind(')')?;
    let comm = stat.get(stat.find('(')? + 1..close)?.to_owned();
    let mut fields = stat.get(close + 2..)?.split_whitespace();
    let pgid = fields.nth(2)?.parse().ok()?;
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let uid = status
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))
        .and_then(|l| l.split_whitespace().next())
        .and_then(|u| u.parse().ok())?;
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
        .unwrap_or(comm);
    Some(Proc {
        pid,
        pgid,
        uid,
        name,
        cmdline: args.join(" "),
    })
}
