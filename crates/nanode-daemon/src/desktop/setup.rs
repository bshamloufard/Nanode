//! What the desktop needs on the machine, looked for once when the daemon
//! starts. With anything missing the daemon has no desktop: `hello` does
//! not list the capability and `desktop.*` answers `desktop_unavailable`.
//! That includes `ffmpeg`: the desktop's screenshots and recordings need
//! it.

use std::path::{Path, PathBuf};

use crate::users::{find_program, is_executable};

/// Where noVNC's pages may be, by distribution.
const NOVNC_DIRS: [&str; 3] = ["/usr/share/novnc", "/usr/share/webapps/novnc", "/opt/novnc"];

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
        Self::find_with(exe, home, run_dir, find_program)
    }

    /// [`Setup::find`], with programs looked up by `lookup`.
    fn find_with(
        exe: &Path,
        home: PathBuf,
        run_dir: PathBuf,
        lookup: impl Fn(&str) -> Option<PathBuf>,
    ) -> Result<Self, String> {
        let mut missing = Vec::new();
        let mut program = |name: &str| {
            lookup(name).unwrap_or_else(|| {
                missing.push(name.to_owned());
                PathBuf::new()
            })
        };
        let xvfb = program("Xvfb");
        let openbox = program("openbox");
        let x11vnc = program("x11vnc");
        let xdotool = program("xdotool");
        let xprop = program("xprop");
        // Only looked for: the screen tools run it by name.
        program("ffmpeg");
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
    /// a `SIGKILL` of the last one can end it (`process::table::record_group`).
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

    /// Screenshots and recordings need `ffmpeg`: a machine without it has
    /// no desktop.
    #[test]
    fn ffmpeg_is_needed() {
        let dir = tempfile::tempdir().expect("tmp");
        let exe = std::env::current_exe().expect("exe");
        let err = Setup::find_with(&exe, dir.path().to_owned(), dir.path().to_owned(), |name| {
            (name != "ffmpeg").then(|| PathBuf::from("/bin/true"))
        })
        .unwrap_err();
        assert!(err.contains("ffmpeg"), "{err}");
    }
}
