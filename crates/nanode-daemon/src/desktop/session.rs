//! A running desktop: the X virtual display, the window manager, the VNC
//! server and the web bridge, each run as the agent user, all in one
//! process group led by the display server. One task watches them: a part
//! that exits while the desktop is meant to run is started again (the
//! whole set when it is the display server, which takes its clients with
//! it), and when the desktop stops the group is ended.
//!
//! The VNC server is x11vnc. It listens on loopback only, asks for a
//! password that is new for each session, and starts view-only unless the
//! user holds control. Who may send input is switched while it runs with
//! its remote-control commands `viewonly` and `noviewonly` (x11vnc
//! `-remote`, sent over the display's `X11VNC_REMOTE` property), which
//! apply to viewers already connected without dropping them.

use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

use nanode_proto::{ControlHolder, Secret};
use nix::sys::signal::{Signal, kill, killpg};
use nix::unistd::Pid;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, watch};

use super::Screen;
use super::setup::{CHILD_PATH, Setup};
use crate::users::Runner;

/// How long a part may take to say it is ready.
const READY_TIMEOUT: Duration = Duration::from_secs(20);

/// How long the group has to exit after `SIGTERM` before `SIGKILL`.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// Restarts allowed within [`RESTART_WINDOW`] before the desktop gives up.
const MAX_RESTARTS: usize = 5;
const RESTART_WINDOW: Duration = Duration::from_secs(60);

/// The first port x11vnc tries.
const FIRST_VNC_PORT: &str = "5900";

/// Characters of the VNC password. VNC authentication uses eight bytes.
const PASSWORD_CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
const PASSWORD_LEN: usize = 8;

/// The variable that carries the password to x11vnc.
const PASSWORD_VAR: &str = "NANODE_VNC_PASSWORD";

/// Called once if the desktop gives up (a part keeps exiting), with the
/// reason. Not called for a stop that was asked for.
pub type OnEnd = Box<dyn FnOnce(String) + Send>;

/// The parts of a desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Display,
    WindowManager,
    Vnc,
    Bridge,
}

impl Part {
    fn name(self) -> &'static str {
        match self {
            Self::Display => "the display server",
            Self::WindowManager => "the window manager",
            Self::Vnc => "the VNC server",
            Self::Bridge => "the web bridge",
        }
    }
}

/// What every part is started with.
struct Ctx {
    runner: Runner,
    setup: Arc<Setup>,
    password: Secret,
    size: (u32, u32),
}

/// A running desktop. Cheap to clone; all clones are one session.
#[derive(Clone)]
pub struct Session {
    shared: Arc<Shared>,
}

struct Shared {
    ctx: Arc<Ctx>,
    screen: Screen,
    web_port: u16,
    /// The group now; it changes when the display server is restarted.
    pgid: AtomicI32,
    /// The VNC server's pid now.
    vnc_pid: AtomicI32,
    stop: watch::Sender<bool>,
    done: watch::Receiver<bool>,
    holder: watch::Sender<ControlHolder>,
}

impl Session {
    /// Starts every part and returns once all are ready.
    pub async fn start(
        runner: Runner,
        setup: Arc<Setup>,
        size: (u32, u32),
        holder: ControlHolder,
        on_end: OnEnd,
    ) -> Result<Self, String> {
        let ctx = Arc::new(Ctx {
            runner,
            setup,
            password: Secret::new(new_password()),
            size,
        });
        let stack = Stack::start(&ctx, None, None, None, view_only(&holder)).await?;
        record(&ctx, stack.pgid);
        tracing::info!(
            display = stack.display,
            web_port = stack.web_port,
            "desktop started"
        );
        let (stop_tx, stop_rx) = watch::channel(false);
        let (done_tx, done_rx) = watch::channel(false);
        let (holder_tx, holder_rx) = watch::channel(holder);
        let shared = Arc::new(Shared {
            ctx,
            screen: Screen {
                display: format!(":{}", stack.display),
                width: size.0,
                height: size.1,
            },
            web_port: stack.web_port,
            pgid: AtomicI32::new(stack.pgid),
            vnc_pid: AtomicI32::new(pid_of(&stack.vnc)),
            stop: stop_tx,
            done: done_rx,
            holder: holder_tx,
        });
        tokio::spawn(supervise(
            Arc::clone(&shared),
            stack,
            stop_rx,
            holder_rx,
            on_end,
            done_tx,
        ));
        Ok(Self { shared })
    }

    pub fn screen(&self) -> &Screen {
        &self.shared.screen
    }

    pub fn web_port(&self) -> u16 {
        self.shared.web_port
    }

    /// Lets viewers send input (`user`) or only watch (`agent`), without
    /// dropping them. Should the VNC server not take the command, it is
    /// restarted, and starts with the new setting.
    pub async fn set_holder(&self, holder: ControlHolder) {
        let want = view_only(&holder);
        self.shared.holder.send_replace(holder);
        let mut last = String::new();
        for _ in 0..3 {
            match set_view_only(&self.shared.ctx, &self.shared.screen.display, want).await {
                Ok(()) => return,
                Err(e) => last = e,
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        tracing::warn!(error = %last, "the VNC server did not take the control change; restarting it");
        let pid = self.shared.vnc_pid.load(Ordering::SeqCst);
        if pid > 1 {
            let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
        }
    }

    /// Ends every part and waits until they are gone.
    pub async fn stop(&self) {
        self.shared.stop.send_replace(true);
        let mut done = self.shared.done.clone();
        let _ = done.wait_for(|d| *d).await;
    }

    /// Sends `SIGKILL` to the group at once, without waiting; the watching
    /// task then finishes the stop. For a pause, where the machine may be
    /// frozen moments later.
    pub fn kill_now(&self) {
        self.shared.stop.send_replace(true);
        let pgid = self.shared.pgid.load(Ordering::SeqCst);
        if pgid > 1 {
            let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
        }
    }
}

/// The running parts.
struct Stack {
    display: u32,
    pgid: i32,
    vnc_port: u16,
    web_port: u16,
    xvfb: Child,
    wm: Child,
    vnc: Child,
    bridge: Child,
}

impl Stack {
    /// Starts every part. `None` lets each choose its display or port;
    /// a restart passes the ones in use, so the screen and the web port
    /// stay the same.
    async fn start(
        ctx: &Ctx,
        display: Option<u32>,
        vnc_port: Option<u16>,
        web_port: Option<u16>,
        view_only: bool,
    ) -> Result<Self, String> {
        let (xvfb, display) = start_display(ctx, display).await?;
        let pgid = pid_of(&xvfb);
        let rest = async {
            let wm = start_window_manager(ctx, display, pgid).await?;
            let (vnc, vnc_port) = start_vnc(ctx, display, pgid, vnc_port, view_only).await?;
            let (bridge, web_port) = start_bridge(ctx, pgid, vnc_port, web_port).await?;
            Ok::<_, String>((wm, vnc, vnc_port, bridge, web_port))
        }
        .await;
        match rest {
            Ok((wm, vnc, vnc_port, bridge, web_port)) => Ok(Self {
                display,
                pgid,
                vnc_port,
                web_port,
                xvfb,
                wm,
                vnc,
                bridge,
            }),
            Err(e) => {
                end_group(pgid, &mut [xvfb]).await;
                Err(e)
            }
        }
    }

    /// Ends the group: `SIGTERM`, then `SIGKILL` to what is left.
    async fn end(self) {
        let Self {
            pgid,
            xvfb,
            wm,
            vnc,
            bridge,
            ..
        } = self;
        end_group(pgid, &mut [xvfb, wm, vnc, bridge]).await;
    }
}

/// Watches the parts until the session is stopped or gives up.
async fn supervise(
    shared: Arc<Shared>,
    stack: Stack,
    mut stop: watch::Receiver<bool>,
    holder: watch::Receiver<ControlHolder>,
    on_end: OnEnd,
    done: watch::Sender<bool>,
) {
    let ctx = Arc::clone(&shared.ctx);
    let mut restarts = Restarts::default();
    // `None` only while the whole set is being started again.
    let mut current = Some(stack);
    let gave_up = loop {
        let Some(stack) = current.as_mut() else {
            break Some("the desktop is gone".to_owned());
        };
        let (part, status) = tokio::select! {
            _ = stop.wait_for(|s| *s) => break None,
            status = stack.xvfb.wait() => (Part::Display, status),
            status = stack.wm.wait() => (Part::WindowManager, status),
            status = stack.vnc.wait() => (Part::Vnc, status),
            status = stack.bridge.wait() => (Part::Bridge, status),
        };
        let how = status.map_or_else(|e| e.to_string(), |s| s.to_string());
        tracing::warn!(part = part.name(), %how, "a part of the desktop exited; starting it again");
        let Some(delay) = restarts.next() else {
            break Some(format!("{} keeps exiting ({how})", part.name()));
        };
        tokio::select! {
            _ = stop.wait_for(|s| *s) => break None,
            () = tokio::time::sleep(delay) => {}
        }
        // A client of the display can notice the display server's end
        // before its exit is seen; then the whole set goes again.
        let display_gone = current
            .as_mut()
            .is_some_and(|s| matches!(s.xvfb.try_wait(), Ok(Some(_)) | Err(_)));
        let part = if display_gone { Part::Display } else { part };
        let wanted = view_only(&holder.borrow());
        if let Err(e) = restart(&ctx, &mut current, part, wanted).await {
            break Some(format!("{} could not be started again: {e}", part.name()));
        }
        let Some(stack) = current.as_mut() else {
            continue;
        };
        if part == Part::Display {
            shared.pgid.store(stack.pgid, Ordering::SeqCst);
            record(&ctx, stack.pgid);
        }
        shared.vnc_pid.store(pid_of(&stack.vnc), Ordering::SeqCst);
        // Control may have changed hands while the VNC server was starting.
        let now = view_only(&holder.borrow());
        if now != wanted && set_view_only(&ctx, &shared.screen.display, now).await.is_err() {
            let _ = stack.vnc.start_kill();
        }
    };
    if let Some(stack) = current {
        stack.end().await;
    }
    let _ = std::fs::remove_file(ctx.setup.pid_file());
    match gave_up {
        Some(reason) => {
            tracing::error!(%reason, "the desktop gave up");
            on_end(reason);
        }
        None => tracing::info!("desktop stopped"),
    }
    done.send_replace(true);
}

/// Starts one part again. The display server's clients went with it, so
/// for it the whole set is ended and started again, on the same display
/// and ports.
async fn restart(ctx: &Ctx, current: &mut Option<Stack>, part: Part, view_only: bool) -> Result<(), String> {
    let Some(stack) = current.as_mut() else {
        return Err("the desktop is gone".to_owned());
    };
    match part {
        Part::Display => {
            let (display, vnc_port, web_port) = (stack.display, stack.vnc_port, stack.web_port);
            if let Some(old) = current.take() {
                old.end().await;
            }
            *current =
                Some(Stack::start(ctx, Some(display), Some(vnc_port), Some(web_port), view_only).await?);
        }
        Part::WindowManager => stack.wm = start_window_manager(ctx, stack.display, stack.pgid).await?,
        Part::Vnc => {
            stack.vnc = start_vnc(ctx, stack.display, stack.pgid, Some(stack.vnc_port), view_only)
                .await?
                .0;
        }
        Part::Bridge => {
            stack.bridge = start_bridge(ctx, stack.pgid, stack.vnc_port, Some(stack.web_port))
                .await?
                .0;
        }
    }
    Ok(())
}

/// Counts restarts: the delay before the next, or `None` when there have
/// been too many lately.
#[derive(Default)]
struct Restarts {
    at: VecDeque<Instant>,
}

impl Restarts {
    fn next(&mut self) -> Option<Duration> {
        let now = Instant::now();
        while self
            .at
            .front()
            .is_some_and(|t| now.duration_since(*t) > RESTART_WINDOW)
        {
            self.at.pop_front();
        }
        if self.at.len() >= MAX_RESTARTS {
            return None;
        }
        self.at.push_back(now);
        let exp = u32::try_from(self.at.len() - 1).unwrap_or(4).min(4);
        Some(Duration::from_millis(250) * 2u32.pow(exp))
    }
}

fn view_only(holder: &ControlHolder) -> bool {
    *holder != ControlHolder::User
}

fn new_password() -> String {
    (0..PASSWORD_LEN)
        .map(|_| char::from(PASSWORD_CHARS[rand::random_range(0..PASSWORD_CHARS.len())]))
        .collect()
}

fn pid_of(child: &Child) -> i32 {
    child.id().and_then(|id| i32::try_from(id).ok()).unwrap_or(0)
}

fn record(ctx: &Ctx, pgid: i32) {
    if let Err(e) = crate::harness::record_group(&ctx.setup.pid_file(), pgid) {
        tracing::warn!(error = %e, "cannot record the desktop's process group");
    }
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
/// output once it accepts clients (`-displayfd`); without a display
/// number it takes the first free one.
async fn start_display(ctx: &Ctx, display: Option<u32>) -> Result<(Child, u32), String> {
    let mut cmd = command(ctx, &ctx.setup.xvfb, None, 0);
    if let Some(display) = display {
        cmd.arg(format!(":{display}"));
    }
    cmd.args(["-displayfd", "1", "-screen", "0"])
        .arg(format!("{}x{}x24", ctx.size.0, ctx.size.1))
        // No TCP; no reset when the last client leaves; no access control
        // beyond the local socket, which only this machine's users reach.
        .args(["-nolisten", "tcp", "-noreset", "-dpi", "96"]);
    let mut child = spawn(&mut cmd, Part::Display)?;
    let line = ready(&mut child, Part::Display, "").await?;
    let number = line
        .parse::<u32>()
        .map_err(|_| format!("the display server gave no display number ({line:?})"))?;
    Ok((child, number))
}

/// Openbox, waited for until it manages the screen: until then xdotool's
/// pointer moves on Xvfb do nothing (seen with xdotool 3.20160805), so the
/// agent's first click would be lost. A window manager sets
/// `_NET_SUPPORTING_WM_CHECK` on the root window once it is up.
async fn start_window_manager(ctx: &Ctx, display: u32, pgid: i32) -> Result<Child, String> {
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

/// x11vnc on loopback. It prints `PORT=<port>` once it listens.
///
/// The password reaches it in its environment, which only its own user
/// and root can read, never in an argument (any user can read those) or a
/// file. x11vnc runs the `-passwdfile cmd:` command again for every new
/// viewer and exits if it prints nothing, so the command reads that
/// variable rather than standard input.
async fn start_vnc(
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

/// `nanoded desktop-bridge` on loopback; prints `PORT=<port>`.
async fn start_bridge(
    ctx: &Ctx,
    pgid: i32,
    vnc_port: u16,
    port: Option<u16>,
) -> Result<(Child, u16), String> {
    let mut cmd = command(ctx, &ctx.setup.bridge, None, pgid);
    cmd.arg("desktop-bridge")
        .arg("--port")
        .arg(port.unwrap_or(0).to_string())
        .arg("--vnc-port")
        .arg(vnc_port.to_string())
        .arg("--web")
        .arg(&ctx.setup.novnc)
        .stdin(Stdio::piped());
    let mut child = spawn(&mut cmd, Part::Bridge)?;
    give_password(&mut child, ctx).await?;
    let line = ready(&mut child, Part::Bridge, "PORT=").await?;
    let port = line
        .parse::<u16>()
        .map_err(|_| format!("the web bridge gave no port ({line:?})"))?;
    Ok((child, port))
}

/// Writes the password and a newline to the child's standard input and
/// closes it.
async fn give_password(child: &mut Child, ctx: &Ctx) -> Result<(), String> {
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "no standard input to pass the password on".to_owned())?;
    let line = format!("{}\n", ctx.password.expose());
    stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("passing the password: {e}"))?;
    Ok(())
}

/// Switches viewers' input off (`view_only`) or on, with x11vnc's remote
/// control, and reads the setting back from the server in the same call.
async fn set_view_only(ctx: &Ctx, display: &str, view_only: bool) -> Result<(), String> {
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
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(10), cmd.output())
        .await
        .map_err(|_| "x11vnc -remote did not answer".to_owned())?
        .map_err(|e| format!("running x11vnc -remote: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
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
async fn end_group(pgid: i32, children: &mut [Child]) {
    if pgid > 1 {
        let _ = killpg(Pid::from_raw(pgid), Signal::SIGTERM);
    }
    let all_exited = async {
        for child in children.iter_mut() {
            let _ = child.wait().await;
        }
    };
    if tokio::time::timeout(STOP_GRACE, all_exited).await.is_err() {
        if pgid > 1 {
            let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
        }
        for child in children.iter_mut() {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
    } else if pgid > 1 {
        // Anything a part started and left in the group.
        let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restarts_back_off_and_then_give_up() {
        let mut restarts = Restarts::default();
        let delays: Vec<_> = std::iter::from_fn(|| restarts.next()).collect();
        assert_eq!(delays.len(), MAX_RESTARTS);
        assert!(delays.windows(2).all(|w| w[0] < w[1]), "{delays:?}");
    }

    #[test]
    fn passwords_are_new_each_time_and_eight_characters() {
        let a = new_password();
        assert_eq!(a.len(), PASSWORD_LEN);
        assert!(a.bytes().all(|b| PASSWORD_CHARS.contains(&b)));
        assert_ne!(a, new_password());
    }
}
