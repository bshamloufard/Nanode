//! The desktop with the real programs (daemon-protocol.md, The desktop): the
//! real `nanoded` against the in-test control plane, Xvfb, openbox, x11vnc
//! and the web bridge, and a VNC viewer of the test's own speaking RFB over
//! the bridge's WebSocket. Each test is skipped, with a message, when a
//! program is missing. Run as root, the agent user is `nobody`.

mod common;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Cp, DEADLINE, Daemon, Sandbox};
use futures_util::{SinkExt, StreamExt};
use nanode_proto::ControlHolder;
use nanode_proto::daemon::{
    Capability, CapsuleWriteReason, ControlCall, DesktopControlParams, DesktopStart, DesktopStartResult,
    Shutdown,
};
use nanode_proto::events::DesktopState;
use nix::sys::signal::{Signal, kill};
use nix::unistd::{Pid, User};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

/// Programs the tests need beyond the daemon's.
const PROGRAMS: [&str; 8] = [
    "Xvfb", "openbox", "x11vnc", "xdotool", "xprop", "ffmpeg", "xdpyinfo", "xev",
];

/// Why the tests cannot run here, if they cannot.
fn missing() -> Option<String> {
    let missing: Vec<&str> = PROGRAMS
        .iter()
        .copied()
        .filter(|p| {
            !["/usr/bin", "/usr/local/bin", "/bin"]
                .iter()
                .any(|d| Path::new(d).join(p).is_file())
        })
        .collect();
    if !missing.is_empty() {
        return Some(format!("missing {}", missing.join(", ")));
    }
    if !Path::new("/usr/share/novnc/vnc.html").is_file() {
        return Some("missing noVNC's pages in /usr/share/novnc".into());
    }
    None
}

macro_rules! skip_without_programs {
    ($name:expr) => {
        if let Some(why) = missing() {
            eprintln!("SKIPPED {}: {why}", $name);
            return;
        }
    };
}

/// The agent user when the tests run as root and that user can run the
/// daemon's binary. The daemon runs its own binary as the agent user (the
/// web bridge); where that user cannot reach the build directory, the
/// tests run without switching users rather than fail, and say so.
fn agent_uid() -> Option<u32> {
    static UID: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *UID.get_or_init(|| {
        if !nix::unistd::Uid::effective().is_root() {
            return None;
        }
        let uid = User::from_name("nobody").ok().flatten()?.uid.as_raw();
        let bin = env!("CARGO_BIN_EXE_nanoded");
        let runs = std::process::Command::new("/usr/bin/setpriv")
            .arg(format!("--reuid={uid}"))
            .arg(format!("--regid={uid}"))
            .args(["--clear-groups", "--", bin, "--help"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !runs {
            eprintln!(
                "NOTE: the agent user `nobody` cannot run {bin} (a directory above it is closed to \
                 other users); the desktop tests run without switching users"
            );
            return None;
        }
        Some(uid)
    })
}

/// A control plane and a daemon with no harness: only the desktop is used.
async fn start() -> (Cp, Sandbox, Daemon) {
    let mut sb = Sandbox::new(PathBuf::from("/nonexistent/pi"));
    // The browser a bare screen gets runs in the workspace with its profile
    // in the agent's home, as on a machine, where the image makes both.
    let agent_home = sb.home.join("agent-home");
    for dir in [&sb.workspace, &agent_home] {
        std::fs::create_dir_all(dir).expect("a directory of the agent's");
        if let Some(uid) = agent_uid() {
            std::os::unix::fs::chown(dir, Some(uid), None).expect("chown");
        }
    }
    let cp = Cp::start(&sb.git_root).await;
    sb.write_boot(&cp, "tok-boot-1");
    let env: Vec<(&str, &str)> = if agent_uid().is_some() {
        vec![("NANODE_AGENT_USER", "nobody")]
    } else {
        vec![common::ROOT_AGENT]
    };
    let daemon = sb.spawn(&env);
    cp.wait("a hello", |cp| cp.hellos().into_iter().next()).await;
    (cp, sb, daemon)
}

async fn desktop_start(cp: &Cp, size: Option<(u32, u32)>) -> DesktopStartResult {
    let id = cp.request(ControlCall::DesktopStart(DesktopStart {
        width: size.map(|s| s.0),
        height: size.map(|s| s.1),
    }));
    let res = cp.wait_response(id).await;
    assert!(res.ok, "desktop.start failed: {:?}", res.error);
    res.result_as().expect("a desktop.start result")
}

async fn desktop_call(cp: &Cp, call: ControlCall) {
    let id = cp.request(call);
    let res = cp.wait_response(id).await;
    assert!(res.ok, "{:?}", res.error);
}

async fn set_holder(cp: &Cp, holder: ControlHolder) {
    desktop_call(cp, ControlCall::DesktopControl(DesktopControlParams { holder })).await;
}

/// The browser the tools start: `NANODE_CHROMIUM_BIN`, else the one a
/// browser-automation install keeps at `/opt/pw-browsers/chromium`.
fn browser() -> Option<PathBuf> {
    std::env::var_os("NANODE_CHROMIUM_BIN")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from("/opt/pw-browsers/chromium")))
        .filter(|p| p.is_file())
}

/// The `desktop.state` events so far.
fn states(cp: &Cp) -> Vec<DesktopState> {
    common::unique(cp.events())
        .into_iter()
        .filter(|e| e.event_type == "desktop.state")
        .map(|e| serde_json::from_value(e.data).expect("desktop.state"))
        .collect()
}

/// The desktop's process group, from the daemon's record.
fn group(sb: &Sandbox) -> Option<i32> {
    std::fs::read_to_string(sb.home.join("run/desktop.pid"))
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// `(pid, uid, name)` of every live process in group `pgid`.
fn members(pgid: i32) -> Vec<(i32, u32, String)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/proc").expect("proc").flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some(close) = stat.rfind(')') else { continue };
        let name = stat[stat.find('(').unwrap_or(0) + 1..close].to_owned();
        let fields: Vec<&str> = stat[close + 2..].split(' ').collect();
        if fields.first() == Some(&"Z") || fields.get(2).and_then(|p| p.parse::<i32>().ok()) != Some(pgid) {
            continue;
        }
        let uid = std::fs::read_to_string(format!("/proc/{pid}/status"))
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("Uid:"))
                    .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
            })
            .unwrap_or(u32::MAX);
        out.push((pid, uid, name));
    }
    out
}

/// The processes of the sandbox in `root` whose name is one of the desktop's
/// programs and whose command line names `display`. Every part of a desktop
/// gets a `HOME` in its sandbox; other tests, here or in another checkout,
/// may have a process naming the same display number that ends later.
fn on_display(root: &Path, display: &str) -> Vec<i32> {
    named_on(display)
        .into_iter()
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|environ| {
                environ.split(|b| *b == 0).any(|var| {
                    var.strip_prefix(b"HOME=")
                        .is_some_and(|v| Path::new(&*String::from_utf8_lossy(v)).starts_with(root))
                })
            })
        })
        .collect()
}

/// Processes anywhere whose name is one of the desktop's programs and whose
/// command line names `display`.
fn named_on(display: &str) -> Vec<i32> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/proc").expect("proc").flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
            continue;
        };
        let args: Vec<String> = cmdline
            .split(|b| *b == 0)
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect();
        let program = args
            .first()
            .map(|a| a.rsplit('/').next().unwrap_or("").to_owned())
            .unwrap_or_default();
        if ["Xvfb", "x11vnc"].contains(&program.as_str()) && args.iter().any(|a| a == display) {
            out.push(pid);
        }
    }
    out
}

/// Which of `ours`, taken with [`on_display`] while the desktop ran, still
/// run. Tests run side by side, so a display number freed here may be taken
/// by another test's desktop at once: only our own processes count.
fn left_on_display(display: &str, ours: &[i32]) -> Vec<i32> {
    assert!(!ours.is_empty(), "nothing ran on {display}");
    named_on(display)
        .into_iter()
        .filter(|pid| ours.contains(pid))
        .collect()
}

/// `(pid, pgid)` of every live browser process on `display`: started with a
/// profile directory, with `DISPLAY` set to it.
fn browser_on(display: &str) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/proc").expect("proc").flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let (Ok(cmdline), Ok(environ), Ok(stat)) = (
            std::fs::read(format!("/proc/{pid}/cmdline")),
            std::fs::read(format!("/proc/{pid}/environ")),
            std::fs::read_to_string(format!("/proc/{pid}/stat")),
        ) else {
            continue;
        };
        let wanted = format!("DISPLAY={display}");
        if !String::from_utf8_lossy(&cmdline).contains("--user-data-dir=")
            || !environ.split(|b| *b == 0).any(|v| v == wanted.as_bytes())
        {
            continue;
        }
        let Some(close) = stat.rfind(')') else { continue };
        let fields: Vec<&str> = stat[close + 2..].split(' ').collect();
        if fields.first() == Some(&"Z") {
            continue;
        }
        if let Some(pgid) = fields.get(2).and_then(|p| p.parse().ok()) {
            out.push((pid, pgid));
        }
    }
    out
}

/// Every TCP socket in LISTEN state held by `pids`, as `(address, port)`.
fn listening(pids: &[i32]) -> Vec<(String, u16)> {
    let mut inodes = HashSet::new();
    for pid in pids {
        let Ok(dir) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            continue;
        };
        for fd in dir.flatten() {
            if let Ok(target) = std::fs::read_link(fd.path()) {
                let target = target.to_string_lossy().into_owned();
                if let Some(inode) = target.strip_prefix("socket:[").and_then(|t| t.strip_suffix(']')) {
                    inodes.insert(inode.to_owned());
                }
            }
        }
    }
    let mut out = Vec::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let text = std::fs::read_to_string(table).unwrap_or_default();
        for line in text.lines().skip(1) {
            let f: Vec<&str> = line.split_whitespace().collect();
            // local_address, rem_address, st, ..., inode at 9.
            if f.len() > 9 && f[3] == "0A" && inodes.contains(f[9]) {
                let (addr, port) = f[1].split_once(':').expect("address");
                out.push((addr.to_owned(), u16::from_str_radix(port, 16).expect("port")));
            }
        }
    }
    out
}

/// Runs a program as the agent user (or as the test's user) on `display`.
fn as_agent(program: &str, display: &str) -> tokio::process::Command {
    let mut cmd = match agent_uid() {
        Some(uid) => {
            let mut cmd = tokio::process::Command::new("/usr/bin/setpriv");
            cmd.arg(format!("--reuid={uid}"))
                .arg(format!("--regid={uid}"))
                .arg("--clear-groups")
                .arg("--")
                .arg(program);
            cmd
        }
        None => tokio::process::Command::new(program),
    };
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("DISPLAY", display)
        .current_dir("/")
        .kill_on_drop(true);
    cmd
}

/// A VNC viewer over the bridge's WebSocket.
struct Viewer {
    ws: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    buf: Vec<u8>,
}

impl Viewer {
    /// Connects and completes the RFB opening; returns the screen size from
    /// `ServerInit`.
    async fn connect(web_port: u16, web_path: &str) -> (Self, (u16, u16)) {
        let (ws, _) =
            tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{web_port}{web_path}websockify"))
                .await
                .expect("websocket");
        let mut viewer = Self { ws, buf: Vec::new() };
        assert_eq!(viewer.read(12).await, b"RFB 003.008\n");
        viewer.send(b"RFB 003.008\n").await;
        assert_eq!(viewer.read(2).await, [1, 1], "only security type None is offered");
        viewer.send(&[1]).await;
        assert_eq!(viewer.read(4).await, [0, 0, 0, 0], "security result");
        viewer.send(&[1]).await; // ClientInit, shared
        let init = viewer.read(24).await;
        let name_len = u32::from_be_bytes([init[20], init[21], init[22], init[23]]) as usize;
        viewer.read(name_len).await;
        let size = (
            u16::from_be_bytes([init[0], init[1]]),
            u16::from_be_bytes([init[2], init[3]]),
        );
        (viewer, size)
    }

    async fn read(&mut self, n: usize) -> Vec<u8> {
        let until = Instant::now() + DEADLINE;
        while self.buf.len() < n {
            let left = until.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, self.ws.next()).await {
                Ok(Some(Ok(Message::Binary(bytes)))) => self.buf.extend_from_slice(&bytes),
                Ok(Some(Ok(_))) => {}
                other => panic!("the viewer's connection ended: {other:?}"),
            }
        }
        self.buf.drain(..n).collect()
    }

    async fn send(&mut self, bytes: &[u8]) {
        self.ws
            .send(Message::Binary(bytes.to_vec().into()))
            .await
            .expect("send");
    }

    /// A key press and release (RFB KeyEvent).
    async fn key(&mut self, keysym: u32) {
        for down in [1u8, 0] {
            let mut event = vec![4, down, 0, 0];
            event.extend_from_slice(&keysym.to_be_bytes());
            self.send(&event).await;
        }
    }

    /// Whether the connection is still open: a FramebufferUpdateRequest
    /// gets an answer.
    async fn alive(&mut self) -> bool {
        self.send(&[3, 0, 0, 0, 0, 0, 0, 10, 0, 10]).await;
        tokio::time::timeout(Duration::from_secs(10), self.ws.next())
            .await
            .is_ok_and(|m| matches!(m, Some(Ok(Message::Binary(_)))))
    }
}

/// Waits until `f` is true.
async fn until(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + DEADLINE;
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Waits until the browser that a start opens on a bare screen is open and
/// the window manager lists its window. `desktop.start` waits for it a
/// while, not for ever, so on a slow machine it comes after the answer.
/// The window alone is not enough: it is listed while the browser still
/// starts, and the browser takes the focus again when it has.
async fn until_the_browser_shows(sb: &Sandbox, display: &str) {
    until("the browser to open", || {
        sb.log(1)
            .contains("the browser was opened for the screen's viewer")
    })
    .await;
    let deadline = Instant::now() + DEADLINE;
    loop {
        let windows = as_agent("xprop", display)
            .args(["-root", "_NET_CLIENT_LIST"])
            .output()
            .await
            .expect("xprop");
        let listed = String::from_utf8_lossy(&windows.stdout).into_owned();
        if listed.contains("0x") {
            return;
        }
        assert!(Instant::now() < deadline, "the screen is bare: {listed}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Waits until `n` `desktop.state` events have come; all of them then. An
/// event and the answer to the request that caused it come in either order
/// (daemon-protocol.md, The desktop).
async fn wait_states(cp: &Cp, n: usize) -> Vec<DesktopState> {
    cp.wait(&format!("{n} desktop.state events"), |cp| {
        let states = states(cp);
        (states.len() >= n).then_some(states)
    })
    .await
}

/// A viewer, once the desktop takes one again after a restart.
async fn reconnect(web_port: u16, web_path: &str) -> Viewer {
    for _ in 0..100 {
        let web_path = web_path.to_owned();
        let attempt = tokio::spawn(async move { Viewer::connect(web_port, &web_path).await });
        if let Ok(Ok((viewer, _))) = tokio::time::timeout(Duration::from_secs(5), attempt).await {
            return viewer;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no viewer could connect after the restart");
}

#[tokio::test]
async fn the_desktop_starts_once_on_loopback_as_the_agent_and_stops_clean() {
    skip_without_programs!("the_desktop_starts_once_on_loopback_as_the_agent_and_stops_clean");
    let (cp, sb, mut daemon) = start().await;
    assert_eq!(
        cp.hellos()[0].capabilities,
        [Capability::Terminals, Capability::Desktop, Capability::Record],
        "hello lists the terminals, the desktop and the recorder"
    );
    // The user cannot take control of a desktop that does not run.
    let refused = cp
        .wait_response(cp.request(ControlCall::DesktopControl(DesktopControlParams {
            holder: ControlHolder::User,
        })))
        .await;
    assert!(!refused.ok);
    assert_eq!(refused.error.expect("error").code.as_str(), "desktop_unavailable");
    // Nothing runs before something asks.
    assert_eq!(group(&sb), None, "a desktop runs before anything asked for one");
    let env_file = sb.home.join("run/desktop.env");
    assert_eq!(std::fs::read_to_string(&env_file).unwrap_or_default(), "");

    let started = desktop_start(&cp, Some((1024, 768))).await;
    let pgid = group(&sb).expect("the desktop's group is recorded");
    let first = members(pgid);
    assert!(first.len() >= 4, "{first:?}");
    if let Some(uid) = agent_uid() {
        assert!(
            first.iter().all(|(_, u, _)| *u == uid),
            "not all the agent's: {first:?}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(&env_file).expect("env file"),
        format!("export DISPLAY={}\n", started.display)
    );

    // The display works for the agent user.
    let out = as_agent("xdpyinfo", &started.display)
        .output()
        .await
        .expect("xdpyinfo");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("1024x768 pixels"));
    // A viewer never gets the bare X root (black but for the pointer): the
    // start found no window and opened the browser.
    until_the_browser_shows(&sb, &started.display).await;
    // The window manager is up by the time start answers: before it is,
    // xdotool cannot move the pointer.
    let moved = as_agent("xdotool", &started.display)
        .args(["mousemove", "10", "20", "getmouselocation"])
        .output()
        .await
        .expect("xdotool");
    assert!(
        String::from_utf8_lossy(&moved.stdout).contains("x:10 y:20"),
        "{}",
        String::from_utf8_lossy(&moved.stdout)
    );

    // Only loopback is listened on, and the VNC server itself wants a
    // password.
    let pids: Vec<i32> = first.iter().map(|m| m.0).collect();
    let ports = listening(&pids);
    assert!(ports.iter().any(|(_, p)| *p == started.web_port), "{ports:?}");
    // 127.0.0.1, or ::1 as /proc/net/tcp6 writes it.
    let loopback = |addr: &str| addr == "0100007F" || addr == "00000000000000000000000001000000";
    assert!(ports.iter().all(|(addr, _)| loopback(addr)), "{ports:?}");
    let vnc_port = ports
        .iter()
        .map(|(_, p)| *p)
        .find(|p| *p != started.web_port)
        .expect("the VNC server listens");
    let mut raw = tokio::net::TcpStream::connect(("127.0.0.1", vnc_port))
        .await
        .expect("vnc");
    let mut version = [0u8; 12];
    raw.read_exact(&mut version).await.expect("version");
    raw.write_all(b"RFB 003.008\n").await.expect("version");
    let count = raw.read_u8().await.expect("count") as usize;
    let mut types = vec![0u8; count];
    raw.read_exact(&mut types).await.expect("types");
    assert_eq!(types, [2], "the VNC server must offer VNC authentication only");
    drop(raw);

    // The page and an RFB session through the bridge, under the path made
    // for this start only.
    let path = started.web_path.clone();
    let segment = path
        .strip_prefix('/')
        .and_then(|p| p.strip_suffix('/'))
        .expect("web_path is /segment/");
    assert!(segment.len() >= 32 && !segment.contains('/'), "a short path");
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");
    let get = |p: String| {
        client
            .get(format!("http://127.0.0.1:{}{p}", started.web_port))
            .send()
    };
    let page = get(format!("{path}vnc.html")).await.expect("vnc.html");
    assert_eq!(page.status(), 200);
    assert!(page.text().await.expect("body").contains("noVNC"));
    let script = get(format!("{path}app/ui.js")).await.expect("ui.js");
    assert_eq!(script.status(), 200);
    let mut other = segment.to_owned();
    let last = other.pop();
    other.push(if last == Some('0') { '1' } else { '0' });
    for wrong in [
        "/".to_owned(),
        "/vnc.html".to_owned(),
        "/websockify".to_owned(),
        format!("/{other}/vnc.html"),
    ] {
        assert_eq!(get(wrong.clone()).await.expect("get").status(), 404, "{wrong}");
    }
    let (mut viewer, size) = Viewer::connect(started.web_port, &path).await;
    assert_eq!(size, (1024, 768));
    assert!(viewer.alive().await);

    // Starting again answers the same and starts nothing.
    assert_eq!(desktop_start(&cp, Some((800, 600))).await, started);
    let again: HashSet<i32> = members(pgid).iter().map(|m| m.0).collect();
    assert_eq!(again, first.iter().map(|m| m.0).collect::<HashSet<_>>());
    let running = wait_states(&cp, 1).await;
    assert_eq!(running.len(), 1, "{running:?}");
    assert!(running[0].running && running[0].control == ControlHolder::Agent);
    cp.wait_status(|s| s.desktop.running).await;

    // The VNC server comes back when killed, on the same port.
    let vnc_pid = first
        .iter()
        .find(|m| m.2 == "x11vnc")
        .map(|m| m.0)
        .expect("x11vnc runs");
    kill(Pid::from_raw(vnc_pid), Signal::SIGKILL).expect("kill x11vnc");
    until("x11vnc to come back", || {
        members(pgid).iter().any(|m| m.2 == "x11vnc" && m.0 != vnc_pid)
    })
    .await;
    let mut back = reconnect(started.web_port, &started.web_path).await;
    assert!(back.alive().await);
    drop(back);
    drop(viewer);

    // Stop leaves nothing.
    let ours = on_display(sb.tmp.path(), &started.display);
    desktop_call(&cp, ControlCall::DesktopStop(Default::default())).await;
    assert!(members(pgid).is_empty(), "{:?}", members(pgid));
    assert_eq!(left_on_display(&started.display, &ours), Vec::<i32>::new());
    assert_eq!(group(&sb), None);
    assert_eq!(std::fs::read_to_string(&env_file).expect("env file"), "");
    let stopped = wait_states(&cp, 2).await;
    assert_eq!(stopped.len(), 2, "{stopped:?}");
    assert!(!stopped[1].running);
    cp.wait_status(|s| !s.desktop.running).await;
    daemon.kill().await;
}

/// A viewer's keys reach a window only while the user holds control; the
/// viewer stays connected through each change.
#[tokio::test]
async fn a_viewer_types_only_while_the_user_holds_control() {
    skip_without_programs!("a_viewer_types_only_while_the_user_holds_control");
    let (cp, sb, mut daemon) = start().await;
    let started = desktop_start(&cp, None).await;

    // The browser takes the focus as it opens, so it is open before the
    // test's own window is.
    until_the_browser_shows(&sb, &started.display).await;

    // A window that prints the key presses it gets.
    let mut xev = as_agent("xev", &started.display)
        .args(["-event", "keyboard", "-geometry", "400x300+0+0"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("xev");
    let seen = Arc::new(Mutex::new(String::new()));
    let out = xev.stdout.take().expect("stdout");
    let sink = Arc::clone(&seen);
    tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(out).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            sink.lock().unwrap().push_str(&line);
            sink.lock().unwrap().push('\n');
        }
    });
    let has = |keysym: &str| seen.lock().unwrap().contains(keysym);
    // The start put the browser on the screen, and it has the focus. A key
    // pressed there before xev's window maps counts with openbox as the
    // user working in another window, and openbox then keeps the focus
    // from the new window; so the window is activated, as a click would.
    let activated = as_agent("xdotool", &started.display)
        .args([
            "search",
            "--sync",
            "--name",
            "Event Tester",
            "windowactivate",
            "--sync",
        ])
        .status()
        .await
        .expect("xdotool");
    assert!(activated.success(), "xev's window could not be activated");
    // The window has focus once xdotool's key reaches it.
    until("xev's window to take keys", || {
        let display = started.display.clone();
        std::thread::spawn(move || {
            let _ = std::process::Command::new("xdotool")
                .env("DISPLAY", display)
                .args(["key", "F1"])
                .status();
        })
        .join()
        .ok();
        has("(keysym 0xffbe, F1)")
    })
    .await;

    let (mut viewer, _) = Viewer::connect(started.web_port, &started.web_path).await;
    viewer.key(0x61).await; // a
    // Held by the agent: the key is dropped. Give it time to arrive.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!has("keysym 0x61"), "a key passed while the agent held control");

    set_holder(&cp, ControlHolder::User).await;
    viewer.key(0x62).await; // b
    until("the viewer's key to reach the window", || has("keysym 0x62")).await;
    cp.wait_status(|s| s.desktop.control == ControlHolder::User).await;

    set_holder(&cp, ControlHolder::Agent).await;
    viewer.key(0x63).await; // c
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!has("keysym 0x63"), "a key passed after control was handed back");
    assert!(viewer.alive().await, "the viewer was dropped");

    // Repeating a hand-over changes nothing.
    set_holder(&cp, ControlHolder::Agent).await;
    let changes: Vec<ControlHolder> = wait_states(&cp, 3).await.into_iter().map(|s| s.control).collect();
    assert_eq!(
        changes,
        [ControlHolder::Agent, ControlHolder::User, ControlHolder::Agent]
    );
    cp.wait_status(|s| s.desktop.running && s.desktop.control == ControlHolder::Agent)
        .await;

    let _ = xev.kill().await;
    let pgid = group(&sb).expect("group");
    desktop_call(&cp, ControlCall::DesktopStop(Default::default())).await;
    assert!(members(pgid).is_empty());
    daemon.kill().await;
}

/// A pause ends the desktop, and so does a daemon told to shut down.
#[tokio::test]
async fn a_pause_or_a_shutdown_leaves_no_desktop() {
    skip_without_programs!("a_pause_or_a_shutdown_leaves_no_desktop");
    let (cp, sb, mut daemon) = start().await;
    let started = desktop_start(&cp, None).await;
    let pgid = group(&sb).expect("group");
    set_holder(&cp, ControlHolder::User).await;
    let ours = on_display(sb.tmp.path(), &started.display);
    cp.capsule_write_for(CapsuleWriteReason::Pause);
    let stop = cp
        .wait_event("desktop.state", |e| e.data["running"] == false)
        .await;
    assert_eq!(stop.data["reason"], "pause");
    // Control goes back to the agent with the desktop.
    assert_eq!(stop.data["control"], "agent");
    assert!(members(pgid).is_empty(), "{:?}", members(pgid));
    assert_eq!(left_on_display(&started.display, &ours), Vec::<i32>::new());

    // Until the machine runs again, nothing starts a desktop: not the
    // control plane, not a tool.
    let refused = cp
        .wait_response(cp.request(ControlCall::DesktopStart(DesktopStart {
            width: None,
            height: None,
        })))
        .await;
    assert!(!refused.ok);
    assert_eq!(refused.error.expect("error").code.as_str(), "internal");
    let tool = common::local_call(&sb.socket(), "screen.screenshot", serde_json::json!({})).await;
    assert_eq!(tool["ok"], false, "{tool}");
    assert_eq!(group(&sb), None, "a desktop started while the machine pauses");
    // Resumed, the daemon says hello again, and the desktop starts, under
    // a new path.
    let connections = cp.connections();
    cp.close(1001);
    cp.wait("a hello after the resume", |cp| {
        (cp.hellos().len() > connections).then_some(())
    })
    .await;
    let first_path = started.web_path.clone();
    let started = desktop_start(&cp, None).await;
    assert_ne!(started.web_path, first_path, "a new start keeps the old path");
    let pgid = group(&sb).expect("group");
    assert!(!members(pgid).is_empty());
    let ours = on_display(sb.tmp.path(), &started.display);
    let id = cp.request(ControlCall::Shutdown(Shutdown {
        reason: "test".into(),
    }));
    cp.wait_response(id).await;
    let status = tokio::time::timeout(DEADLINE, daemon.child.wait())
        .await
        .expect("the daemon exits")
        .expect("wait");
    assert!(status.success(), "{status}");
    assert!(members(pgid).is_empty(), "{:?}", members(pgid));
    assert_eq!(left_on_display(&started.display, &ours), Vec::<i32>::new());
    daemon.kill().await;
}

/// `(shmid, creator pid)` of every System V shared memory segment.
fn shared_memory() -> Vec<(i64, i32)> {
    let table = std::fs::read_to_string("/proc/sysvipc/shm").expect("/proc/sysvipc/shm");
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            Some((fields.get(1)?.parse().ok()?, fields.get(4)?.parse().ok()?))
        })
        .collect()
}

/// A pause kills the desktop outright, so nothing of it may hold what only
/// a clean exit gives back: no shared memory segment made by any of its
/// processes outlives it (the host has 4096 in all, and each is memory).
#[tokio::test]
async fn a_paused_desktop_leaves_no_shared_memory() {
    skip_without_programs!("a_paused_desktop_leaves_no_shared_memory");
    let (cp, sb, mut daemon) = start().await;
    let started = desktop_start(&cp, None).await;
    let pgid = group(&sb).expect("group");
    // A viewer, so the VNC server reads the screen.
    let (viewer, _) = Viewer::connect(started.web_port, &started.web_path).await;
    let pids: Vec<i32> = members(pgid).into_iter().map(|(pid, _, _)| pid).collect();
    assert!(!pids.is_empty());
    cp.capsule_write_for(CapsuleWriteReason::Pause);
    cp.wait_event("desktop.state", |e| e.data["running"] == false)
        .await;
    until("the desktop to end", || members(pgid).is_empty()).await;
    let left: Vec<(i64, i32)> = shared_memory()
        .into_iter()
        .filter(|(_, creator)| pids.contains(creator))
        .collect();
    assert_eq!(left, Vec::new(), "segments of the desktop's processes");
    drop(viewer);
    daemon.kill().await;
}

/// The provider may freeze the machine the moment `capsule.write` for a
/// pause is answered, and the desktop does not live in the machine's
/// process group: by then the desktop must be gone and its stop reported,
/// or it runs on while the thread is asleep and clients are told it runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_pause_is_answered_only_once_the_desktop_is_gone() {
    skip_without_programs!("a_pause_is_answered_only_once_the_desktop_is_gone");
    let Some(pi) = common::pi("a_pause_is_answered_only_once_the_desktop_is_gone") else {
        return;
    };
    // A browser on the desktop, as after a browser tool.
    let Some(browser) = browser() else {
        eprintln!(
            "SKIPPED a_pause_is_answered_only_once_the_desktop_is_gone: no Chromium (NANODE_CHROMIUM_BIN)"
        );
        return;
    };
    let browser = browser.display().to_string();
    let mut env: Vec<(&str, &str)> = if agent_uid().is_some() {
        vec![("NANODE_AGENT_USER", "nobody")]
    } else {
        vec![common::ROOT_AGENT]
    };
    env.push(("NANODE_CHROMIUM_BIN", &browser));
    let s = common::Setup::start(pi, true, &env).await;
    // A capsule already written, as at the end of every turn: the pause's
    // own write then finds nothing changed and answers at once.
    let first = s.cp.wait_response(s.cp.capsule_write()).await;
    assert!(first.ok, "{:?}", first.error);
    let started = desktop_start(&s.cp, None).await;
    let pgid = group(&s.sb).expect("group");
    let opened = common::local_call(
        &s.sb.socket(),
        "browser.open",
        serde_json::json!({"url": "data:text/html,<title>Page</title>"}),
    )
    .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let ours = on_display(s.sb.tmp.path(), &started.display);
    let browser = browser_on(&started.display);
    // A browser that does not answer `Browser.close`: its main process is
    // stopped, so ending it takes as long as the daemon gives it.
    let leader = browser
        .iter()
        .find(|(pid, pgid)| pid == pgid)
        .map(|(pid, _)| *pid)
        .unwrap_or_else(|| panic!("no browser leads its group: {browser:?}"));
    kill(Pid::from_raw(leader), Signal::SIGSTOP).expect("stop the browser");
    let id = s.cp.capsule_write_for(CapsuleWriteReason::Pause);
    let written = s.cp.wait_response(id).await;
    assert!(written.ok, "{:?}", written.error);
    assert!(
        members(pgid).is_empty(),
        "the desktop still runs when capsule.write answers: {:?}",
        members(pgid)
    );
    assert_eq!(left_on_display(&started.display, &ours), Vec::<i32>::new());
    let pids: Vec<i32> = browser.iter().map(|(pid, _)| *pid).collect();
    let left: Vec<(i32, i32)> = browser_on(&started.display)
        .into_iter()
        .filter(|(pid, _)| pids.contains(pid))
        .collect();
    assert_eq!(
        left,
        Vec::new(),
        "the browser still runs when capsule.write answers"
    );
    // Nor is its temporary link left in /tmp (made when the home is too
    // deep for the browser's socket).
    let links: Vec<std::path::PathBuf> = std::fs::read_dir("/tmp")
        .expect("/tmp")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("nanode-b-"))
        .map(|e| e.path())
        .filter(|p| std::fs::read_link(p).is_ok_and(|to| to.starts_with(s.sb.tmp.path())))
        .collect();
    assert_eq!(
        links,
        Vec::<std::path::PathBuf>::new(),
        "the browser's link is left"
    );
    let stop = states(&s.cp)
        .into_iter()
        .find(|state| !state.running)
        .expect("the desktop's stop is reported before capsule.write answers");
    assert_eq!(stop.reason, "pause");
    let mut daemon = s.daemon;
    daemon.kill().await;
}

/// The display server's end takes the whole set down and back up on the
/// same display and web port; a daemon killed outright leaves no desktop.
#[tokio::test]
async fn the_desktop_outlives_its_display_server_but_not_its_daemon() {
    skip_without_programs!("the_desktop_outlives_its_display_server_but_not_its_daemon");
    let (cp, mut sb, mut daemon) = start().await;
    let started = desktop_start(&cp, None).await;
    let pgid = group(&sb).expect("group");
    kill(Pid::from_raw(pgid), Signal::SIGKILL).expect("kill Xvfb");
    // A group is recorded as soon as its display server starts, so a try on
    // the old display that fails (another program took it) is recorded
    // before the group on a free one: the set comes back in the last group.
    until("the whole set to be back", || {
        group(&sb).is_some_and(|g| g != pgid && members(g).len() >= 4)
    })
    .await;
    let pgid = group(&sb).expect("group");
    // The same web port and path: a live view keeps working. The display is
    // the same unless another program took it meanwhile; the daemon names
    // the new one once the restart is complete, a moment after the last
    // part started.
    let deadline = Instant::now() + DEADLINE;
    let again = loop {
        let again = desktop_start(&cp, None).await;
        if !on_display(sb.tmp.path(), &again.display).is_empty() {
            break again;
        }
        assert!(
            Instant::now() < deadline,
            "nothing of this desktop runs on {}",
            again.display
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(
        (again.web_port, &again.web_path),
        (started.web_port, &started.web_path)
    );
    let started = again;
    let mut viewer = reconnect(started.web_port, &started.web_path).await;
    assert!(viewer.alive().await);
    let out = as_agent("xdpyinfo", &started.display)
        .output()
        .await
        .expect("xdpyinfo");
    assert!(
        out.status.success(),
        "the display did not come back on {}",
        started.display
    );
    assert_eq!(states(&cp).len(), 1, "a restart is not a change of state");
    drop(viewer);

    let ours = on_display(sb.tmp.path(), &started.display);
    daemon.kill().await;
    if agent_uid().is_some() {
        // The agent user's switch gives every part a parent-death signal.
        until("the desktop to end with its daemon", || members(pgid).is_empty()).await;
    } else {
        // Without the switch, the next daemon ends what the last one left.
        let _next = sb.spawn(&[common::ROOT_AGENT]);
        until("the next daemon to end the desktop", || members(pgid).is_empty()).await;
    }
    assert_eq!(left_on_display(&started.display, &ours), Vec::<i32>::new());
}
