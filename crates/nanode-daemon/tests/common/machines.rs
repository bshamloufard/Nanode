//! What a test of a whole provider needs: the end of its machines, and a
//! stand-in for the desktop.

use std::path::PathBuf;

use nanode_provider_check::Desktop;
use nix::sys::signal::{Signal, kill, killpg};
use nix::unistd::Pid;
use serde_json::Value;

use super::processes::{environ, kill_sessions, processes};

/// Kills, when dropped, every process that names `root` in its environment
/// and the machines' groups and sessions, so a failing test leaves nothing
/// running.
pub struct KillMachines(pub PathBuf);

impl Drop for KillMachines {
    fn drop(&mut self) {
        let needle = self.0.to_string_lossy().into_owned();
        for p in processes() {
            if environ(p.pid).iter().any(|v| v.contains(&needle)) {
                let _ = kill(Pid::from_raw(p.pid), Signal::SIGKILL);
            }
        }
        for entry in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let Ok(bytes) = std::fs::read(entry.path().join("meta.json")) else {
                continue;
            };
            let Ok(meta) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            if let Some(pgid) = meta["pgid"].as_i64().and_then(|p| i32::try_from(p).ok()) {
                let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
            }
            let sids: Vec<i32> = meta["sessions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s["sid"].as_i64().and_then(|p| i32::try_from(p).ok()))
                .collect();
            kill_sessions(&sids);
        }
    }
}

/// A web server for the check's step 10 to expose, or `None` without
/// `python3`. It binds its port later, so the port is chosen below the
/// kernel's ephemeral range (from 32768 by default): the port-0 binds of
/// tests running alongside cannot take it in the meantime.
pub fn python_desktop() -> Option<Desktop> {
    let path = std::env::var_os("PATH")?;
    if !std::env::split_paths(&path).any(|dir| dir.join("python3").is_file()) {
        return None;
    }
    let port = (0..1000)
        .map(|_| rand::random_range(20_000..32_000))
        .find(|port| std::net::TcpListener::bind(("127.0.0.1", *port)).is_ok())
        .expect("a free port between 20000 and 32000");
    Some(Desktop {
        command: format!("exec python3 -m http.server {port} --bind 127.0.0.1"),
        port,
    })
}
