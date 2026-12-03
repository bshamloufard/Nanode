//! What the desktop needs on the machine, looked for once when the daemon
//! starts. With anything missing the daemon has no desktop: `hello` does
//! not list the capability and `desktop.*` answers `desktop_unavailable`.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Where programs are looked for. Only root-owned system directories: a
/// root daemon must not pick up a program the agent wrote.
const SYSTEM_PATH: [&str; 6] = [
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
];

/// Where noVNC's pages may be, by distribution.
const NOVNC_DIRS: [&str; 3] = ["/usr/share/novnc", "/usr/share/webapps/novnc", "/opt/novnc"];

/// `PATH` for the desktop's processes.
pub const CHILD_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// The programs and places the desktop uses.
#[derive(Clone, Debug)]
pub struct Setup {
    /// The X virtual display server.
    pub xvfb: PathBuf,
    /// The window manager.
    pub openbox: PathBuf,
    /// The VNC server.
    pub x11vnc: PathBuf,
    /// Sends the agent's input.
    pub xdotool: PathBuf,
    /// Tells when the window manager is up.
    pub xprop: PathBuf,
    /// noVNC's pages (holds `vnc.html`).
    pub novnc: PathBuf,
    /// The daemon's own binary, run as `nanoded desktop-bridge`.
    pub bridge: PathBuf,
    /// `HOME` for the desktop's processes: the agent's home.
    pub home: PathBuf,
    /// Root's `run/` directory, for [`Setup::pid_file`] and
    /// [`Setup::env_file`].
    pub run_dir: PathBuf,
}

impl Setup {
    /// Looks for everything. The error names what is missing.
    pub fn find(exe: &Path, home: PathBuf, run_dir: PathBuf) -> Result<Self, String> {
        let mut missing = Vec::new();
        let mut program = |name: &str| {
            find_program(name).unwrap_or_else(|| {
                missing.push(name.to_owned());
                PathBuf::new()
            })
        };
        let xvfb = program("Xvfb");
        let openbox = program("openbox");
        let x11vnc = program("x11vnc");
        let xdotool = program("xdotool");
        let xprop = program("xprop");
        let novnc = NOVNC_DIRS
            .iter()
            .map(PathBuf::from)
            .find(|dir| dir.join("vnc.html").is_file());
        if novnc.is_none() {
            missing.push(format!(
                "noVNC's pages (vnc.html in one of {})",
                NOVNC_DIRS.join(", ")
            ));
        }
        if !is_executable(exe) {
            missing.push(format!("the daemon's own binary at {}", exe.display()));
        }
        if !missing.is_empty() {
            return Err(format!("missing: {}", missing.join(", ")));
        }
        Ok(Self {
            xvfb,
            openbox,
            x11vnc,
            xdotool,
            xprop,
            novnc: novnc.unwrap_or_default(),
            bridge: exe.to_owned(),
            home,
            run_dir,
        })
    }

    /// The running desktop's process group, so that a daemon started after
    /// a `SIGKILL` of the last one can end it (`harness::record_group`).
    pub fn pid_file(&self) -> PathBuf {
        self.run_dir.join("desktop.pid")
    }

    /// Read by the agent's shells (`BASH_ENV`): exports `DISPLAY` while the
    /// desktop runs, empty otherwise. Root writes it in its own directory;
    /// the agent can read it and change nothing.
    pub fn env_file(&self) -> PathBuf {
        self.run_dir.join("desktop.env")
    }
}

/// The first executable `name` in [`SYSTEM_PATH`].
fn find_program(name: &str) -> Option<PathBuf> {
    SYSTEM_PATH
        .iter()
        .map(|dir| Path::new(dir).join(name))
        .find(|path| is_executable(path))
}

fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_binary_is_named() {
        let dir = tempfile::tempdir().expect("tmp");
        let err = Setup::find(
            &dir.path().join("no-such-nanoded"),
            dir.path().to_owned(),
            dir.path().to_owned(),
        )
        .unwrap_err();
        assert!(err.contains("no-such-nanoded"), "{err}");
    }

    #[test]
    fn programs_are_found_only_in_system_directories() {
        assert!(find_program("no-such-program-for-nanode").is_none());
        assert!(find_program("sh").is_some_and(|p| SYSTEM_PATH.iter().any(|d| p.starts_with(d))));
    }
}
