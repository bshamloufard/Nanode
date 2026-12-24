//! What the screen's tests need besides a system: the screen programs of
//! this computer, a viewer ([`Vnc`]) and a reader of videos.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

mod video;
mod vnc;

pub use video::{VideoFacts, frames, index_first, mean_colour, probe, top_level_boxes};
pub use vnc::{Frame, Vnc, websocket_status};

/// Where the daemon looks for the desktop's programs: root-owned system
/// directories only (`nanoded`'s `desktop::Setup`).
const SYSTEM_DIRS: [&str; 6] = [
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
];

/// Where noVNC's pages may be, as the daemon looks for them.
const NOVNC_DIRS: [&str; 3] = ["/usr/share/novnc", "/usr/share/webapps/novnc", "/opt/novnc"];

/// Where a browser installed for browser automation keeps its builds.
const BROWSER_STORE: &str = "/opt/pw-browsers";

/// The names a browser has on `PATH`, as the daemon looks for them.
const BROWSER_NAMES: [&str; 3] = ["chromium", "chromium-browser", "google-chrome"];

fn executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn in_system_dirs(name: &str) -> Option<PathBuf> {
    SYSTEM_DIRS
        .iter()
        .map(|d| Path::new(d).join(name))
        .find(|p| executable(p))
}

/// The browser the daemon is given: `NANODE_CHROMIUM_BIN` when it names
/// one, else a Chromium in the browser store (`/opt/pw-browsers/chromium`,
/// or `<build>/chrome-linux64/chrome` there), else one on `PATH`.
pub fn chromium() -> Option<PathBuf> {
    if let Some(named) = std::env::var_os("NANODE_CHROMIUM_BIN").filter(|v| !v.is_empty()) {
        let named = PathBuf::from(named);
        return executable(&named).then_some(named);
    }
    let store = Path::new(BROWSER_STORE);
    let direct = store.join("chromium");
    if executable(&direct) {
        return Some(direct);
    }
    let mut builds: Vec<PathBuf> = std::fs::read_dir(store)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|e| e.path().join("chrome-linux64/chrome"))
                .filter(|p| executable(p))
                .collect()
        })
        .unwrap_or_default();
    builds.sort();
    if let Some(newest) = builds.pop() {
        return Some(newest);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .flat_map(|dir| BROWSER_NAMES.iter().map(move |n| dir.join(n)))
        .find(|p| executable(p))
}

/// What the screen tests need and this computer lacks: the desktop's
/// programs, noVNC's pages, `ffmpeg`, `ffprobe` and a browser. Empty when
/// everything is there.
pub fn missing_screen_programs() -> Vec<String> {
    let mut missing: Vec<String> = [
        "Xvfb", "openbox", "x11vnc", "xdotool", "xprop", "ffmpeg", "ffprobe",
    ]
    .into_iter()
    .filter(|name| in_system_dirs(name).is_none())
    .map(str::to_owned)
    .collect();
    if !NOVNC_DIRS.iter().any(|d| Path::new(d).join("vnc.html").is_file()) {
        missing.push("noVNC's pages".to_owned());
    }
    if chromium().is_none() {
        missing.push("a Chromium (set NANODE_CHROMIUM_BIN)".to_owned());
    }
    missing
}

/// Skips the test, saying why, when a screen program is missing.
#[macro_export]
macro_rules! screen_or_skip {
    ($name:expr) => {
        let missing = $crate::screen::missing_screen_programs();
        if !missing.is_empty() {
            eprintln!("SKIPPED {}: this computer lacks {}", $name, missing.join(", "));
            return;
        }
    };
}
