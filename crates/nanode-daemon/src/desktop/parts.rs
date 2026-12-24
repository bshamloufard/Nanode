//! The parts of a desktop: how each is started, known to be ready, and ended.

use std::os::fd::OwnedFd;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use nanode_proto::Secret;
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;

use super::bridge::{PASSWORD_VAR, READY_LINE, WEB_PATH_VAR};
use super::setup::{CHILD_PATH, Setup};
use crate::process::{self, Capture, Failure, SMALL_OUTPUT};
use crate::users::Runner;

/// How long a part may take to say it is ready.
const READY_TIMEOUT: Duration = Duration::from_secs(20);

/// How long the group has to exit after `SIGTERM` before `SIGKILL`.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// The first port x11vnc tries.
const FIRST_VNC_PORT: &str = "5900";

/// How often x11vnc is asked to find a free port: it looks for one, then
/// listens on it, and another VNC server on the host can take the port in
/// between.
const VNC_TRIES: usize = 3;

/// The parts of a desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Display,
    WindowManager,
    Vnc,
    Bridge,
}

impl Part {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Display => "the display server",
            Self::WindowManager => "the window manager",
            Self::Vnc => "the VNC server",
            Self::Bridge => "the web bridge",
        }
    }
}

/// What every part is started with.
pub(super) struct Ctx {
    pub(super) runner: Runner,
    pub(super) setup: Arc<Setup>,
    pub(super) password: Secret,
    /// `/`, a random segment, `/`: the only path the bridge serves under.
    pub(super) web_path: Secret,
    pub(super) size: (u32, u32),
    /// The bridge's listening socket, bound by the daemon for the whole
    /// session; each bridge process gets a copy as its standard input.
    pub(super) web: std::net::TcpListener,
    pub(super) web_port: u16,
}

pub(super) fn pid_of(child: &Child) -> i32 {
    child.id().and_then(|id| i32::try_from(id).ok()).unwrap_or(0)
}

/// A command for one part, as the agent user, in the group `pgid` (0: a
/// new group led by this part).
fn command(ctx: &Ctx, program: &Path, display: Option<u32>, pgid: i32) -> Command {
    let mut cmd = ctx.runner.command(program, Path::new("/"));
    cmd.env("PATH", CHILD_PATH)
        .env("HOME", &ctx.setup.home)
        .env("LANG", "C.UTF-8");
    if let Some(display) = display {
        cmd.env("DISPLAY", format!(":{display}"));
    }
    cmd.process_group(pgid)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
}

fn spawn(cmd: &mut Command, part: Part) -> Result<Child, String> {
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("starting {}: {e}", part.name()))?;
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(target: "desktop", part = part.name(), "{line}");
            }
        });
    }
    Ok(child)
}

/// Reads the child's output until a line that starts with `prefix`, and
/// returns the rest of that line; later output is logged. Fails if the
/// child exits first or takes too long.
async fn ready(child: &mut Child, part: Part, prefix: &'static str) -> Result<String, String> {
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("{} has no output", part.name()))?;
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let mut tx = Some(tx);
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(rest) = line.strip_prefix(prefix)
                && let Some(tx) = tx.take()
            {
                let _ = tx.send(rest.trim().to_owned());
                continue;
            }
            tracing::debug!(target: "desktop", part = part.name(), "{line}");
        }
    });
    tokio::select! {
        line = tokio::time::timeout(READY_TIMEOUT, rx) => match line {
            Ok(Ok(line)) => Ok(line),
            Ok(Err(_)) => Err(format!("{} closed its output before it was ready", part.name())),
            Err(_) => Err(format!("{} was not ready within {} seconds", part.name(), READY_TIMEOUT.as_secs())),
        },
        status = child.wait() => Err(format!(
            "{} exited while starting ({})",
            part.name(),
            status.map_or_else(|e| e.to_string(), |s| s.to_string())
        )),
    }
}

/// Xvfb, leading a new group. It writes its display number to standard
/// output once it accepts clients (`-displayfd`, read by
/// [`display_ready`]); without a display number it takes the first free
/// one.
pub(super) fn spawn_display(ctx: &Ctx, display: Option<u32>) -> Result<Child, String> {
    let mut cmd = command(ctx, &ctx.setup.xvfb, None, 0);
    if let Some(display) = display {
        cmd.arg(format!(":{display}"));
    }
    cmd.args(["-displayfd", "1", "-screen", "0"])
        .arg(format!("{}x{}x24", ctx.size.0, ctx.size.1))
        // No TCP; no reset when the last client leaves; no access control
        // beyond the local socket, which only this machine's users reach.
        .args(["-nolisten", "tcp", "-noreset", "-dpi", "96"]);
    spawn(&mut cmd, Part::Display)
}

/// Waits until the display server accepts clients; its display number.
pub(super) async fn display_ready(xvfb: &mut Child) -> Result<u32, String> {
    let line = ready(xvfb, Part::Display, "").await?;
    line.parse::<u32>()
        .map_err(|_| format!("the display server gave no display number ({line:?})"))
}

/// Openbox, waited for until it manages the screen: until then xdotool's
/// pointer moves on Xvfb do nothing (seen with xdotool 3.20160805), so the
/// agent's first click would be lost. A window manager sets
/// `_NET_SUPPORTING_WM_CHECK` on the root window once it is up.
pub(super) async fn start_window_manager(ctx: &Ctx, display: u32, pgid: i32) -> Result<Child, String> {
    let mut cmd = command(ctx, &ctx.setup.openbox, Some(display), pgid);
    cmd.arg("--sm-disable");
    let mut child = spawn(&mut cmd, Part::WindowManager)?;
    let up = async {
        loop {
            let mut probe = command(ctx, &ctx.setup.xprop, Some(display), pgid);
            probe
                .args(["-root", "_NET_SUPPORTING_WM_CHECK"])
                .stderr(Stdio::null());
            if let Ok(out) = probe.output().await
                && String::from_utf8_lossy(&out.stdout).contains("window id")
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::select! {
        r = tokio::time::timeout(READY_TIMEOUT, up) => match r {
            Ok(()) => Ok(child),
            Err(_) => Err(format!(
                "{} was not ready within {} seconds",
                Part::WindowManager.name(),
                READY_TIMEOUT.as_secs()
            )),
        },
        status = child.wait() => Err(format!(
            "{} exited while starting ({})",
            Part::WindowManager.name(),
            status.map_or_else(|e| e.to_string(), |s| s.to_string())
        )),
    }
}

/// x11vnc on loopback, on `port` when it is free, else on a free one from
/// 5900 up. x11vnc exits at once when it cannot listen on the port asked
/// for (seen with 0.9.16).
pub(super) async fn start_vnc(
    ctx: &Ctx,
    display: u32,
    pgid: i32,
    port: Option<u16>,
    view_only: bool,
) -> Result<(Child, u16), String> {
    if let Some(port) = port {
        match start_vnc_on(ctx, display, pgid, Some(port), view_only).await {
            Ok(started) => return Ok(started),
            Err(e) => {
                tracing::warn!(error = %e, port, "the VNC server could not have its port again; taking a free one");
            }
        }
    }
    let mut tries = 1;
    loop {
        match start_vnc_on(ctx, display, pgid, None, view_only).await {
            Err(e) if tries < VNC_TRIES => {
                tracing::warn!(error = %e, "the VNC server could not start on the port it found free; trying again");
                tries += 1;
            }
            result => return result,
        }
    }
}

/// x11vnc on loopback. It prints `PORT=<port>` once it listens. The port
/// goes only to the bridge, never to the control plane.
///
/// The password reaches it in its environment, which only its own user
/// and root can read, never in an argument (any user can read those) or a
/// file. x11vnc runs the `-passwdfile cmd:` command again for every new
/// viewer and exits if it prints nothing, so the command reads that
/// variable rather than standard input.
async fn start_vnc_on(
    ctx: &Ctx,
    display: u32,
    pgid: i32,
    port: Option<u16>,
    view_only: bool,
) -> Result<(Child, u16), String> {
    let mut cmd = command(ctx, &ctx.setup.x11vnc, Some(display), pgid);
    cmd.arg("-display")
        .arg(format!(":{display}"))
        .args([
            // Loopback only, IPv4 only, no name lookups.
            "-localhost",
            "-no6",
            "-noipv6",
            "-nolookup",
            // Any number of viewers, and keep serving after they leave.
            "-forever",
            "-shared",
            // Read no ~/.x11vncrc: the agent writes the home directory.
            "-norc",
            "-xkb",
            // No System V shared memory: x11vnc removes its segments only
            // when it exits cleanly, and a pause kills it outright, so each
            // pause would leave about 7 MB and 42 of the host's 4096
            // segments behind for good, until no desktop could start.
            "-noshm",
            "-quiet",
            "-passwdfile",
        ])
        .arg(format!("cmd:printenv {PASSWORD_VAR}"))
        .env(PASSWORD_VAR, ctx.password.expose());
    match port {
        Some(port) => cmd.arg("-rfbport").arg(port.to_string()),
        None => cmd.args(["-autoport", FIRST_VNC_PORT]),
    };
    if view_only {
        cmd.arg("-viewonly");
    }
    let mut child = spawn(&mut cmd, Part::Vnc)?;
    let line = ready(&mut child, Part::Vnc, "PORT=").await?;
    let port = line
        .parse::<u16>()
        .map_err(|_| format!("the VNC server gave no port ({line:?})"))?;
    Ok((child, port))
}

/// `nanoded desktop-bridge` on the session's web socket, given as its
/// standard input; the password and the path reach it in its environment,
/// as the password reaches x11vnc. It prints [`READY_LINE`] once it
/// serves.
pub(super) async fn start_bridge(ctx: &Ctx, pgid: i32, vnc_port: u16) -> Result<Child, String> {
    let socket = ctx
        .web
        .try_clone()
        .map_err(|e| format!("passing the web port on: {e}"))?;
    let mut cmd = command(ctx, &ctx.setup.bridge, None, pgid);
    cmd.arg("desktop-bridge")
        .arg("--vnc-port")
        .arg(vnc_port.to_string())
        .arg("--web")
        .arg(&ctx.setup.novnc)
        .env(PASSWORD_VAR, ctx.password.expose())
        .env(WEB_PATH_VAR, ctx.web_path.expose())
        .stdin(Stdio::from(OwnedFd::from(socket)));
    let mut child = spawn(&mut cmd, Part::Bridge)?;
    ready(&mut child, Part::Bridge, READY_LINE).await?;
    Ok(child)
}

/// Switches viewers' input off (`view_only`) or on, with x11vnc's remote
/// control, and reads the setting back from the server in the same call.
pub(super) async fn set_view_only(ctx: &Ctx, display: &str, view_only: bool) -> Result<(), String> {
    let command_name = if view_only { "viewonly" } else { "noviewonly" };
    let mut cmd = ctx.runner.command(&ctx.setup.x11vnc, Path::new("/"));
    cmd.env("PATH", CHILD_PATH)
        .env("HOME", &ctx.setup.home)
        .env("DISPLAY", display)
        .args([
            "-display",
            display,
            "-norc",
            "-sync",
            "-remote",
            command_name,
            "-query",
            "viewonly",
        ]);
    let how = Capture::reading(SMALL_OUTPUT, Duration::from_secs(10));
    let out = process::capture(&mut cmd, how).await.map_err(|e| match e {
        Failure::TimedOut(_) => "x11vnc -remote did not answer".to_owned(),
        e => format!("running x11vnc -remote: {e}"),
    })?;
    let text = format!("{}\n{}", out.text(), out.stderr);
    let want = format!("ans=viewonly:{}", u8::from(view_only));
    if text.lines().any(|l| l.trim() == want) {
        Ok(())
    } else {
        Err(format!(
            "x11vnc did not confirm {command_name}: {}",
            text.lines().last().unwrap_or("").trim()
        ))
    }
}

/// Ends a group: `SIGTERM`, a grace period, `SIGKILL`; then reaps the
/// children given.
pub(super) async fn end_group(pgid: i32, children: &mut [Child]) {
    if pgid > 1 {
        let _ = killpg(Pid::from_raw(pgid), Signal::SIGTERM);
    }
    let all_exited = async {
        for child in children.iter_mut() {
            let _ = child.wait().await;
        }
    };
    if tokio::time::timeout(STOP_GRACE, all_exited).await.is_err() {
        kill_group(pgid, children).await;
    } else if pgid > 1 {
        // Anything a part started and left in the group.
        let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
    }
}

/// Ends a group at once with `SIGKILL`, then reaps the children given.
pub(super) async fn kill_group(pgid: i32, children: &mut [Child]) {
    if pgid > 1 {
        let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
    }
    for child in children.iter_mut() {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}
