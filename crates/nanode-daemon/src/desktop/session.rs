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
//!
//! The web port is a loopback socket the daemon binds once per session and
//! hands to every bridge process it starts, as its standard input. So the
//! port the daemon reports is the one it bound (nothing a process prints
//! decides it), and it stays the same when the bridge, or the whole set,
//! is started again: a live view keeps working across a restart. The
//! bridge's path ([`bridge`](super::bridge)) is made once per session too.
//!
//! A restart tries the display number and the VNC port it had, and takes
//! free ones when another program took them meanwhile (on the local
//! provider every machine shares the host's ports and displays).
//!
//! A stop, or [`Session::kill_now`], is seen at every step, also while a
//! part or the whole set is being started again: what was started for it
//! is ended at once.

use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nanode_proto::{ControlHolder, Secret};
use nix::sys::signal::{Signal, kill, killpg};
use nix::unistd::Pid;
use rand::TryRng;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, watch};

use super::Screen;
use super::bridge::{PASSWORD_VAR, READY_LINE, WEB_PATH_VAR};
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

/// Random bytes in the web path's segment, from the operating system's
/// random source: 160 bits, written as 40 lowercase hexadecimal digits.
const WEB_PATH_BYTES: usize = 20;

/// Why a start ended early: a stop was asked for.
pub const STOPPED: &str = "the desktop was stopped while it was starting";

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
    /// `/`, a random segment, `/`: the only path the bridge serves under.
    web_path: Secret,
    size: (u32, u32),
    /// The bridge's listening socket, bound by the daemon for the whole
    /// session; each bridge process gets a copy as its standard input.
    web: std::net::TcpListener,
    web_port: u16,
}

/// A running desktop. Cheap to clone; all clones are one session.
#[derive(Clone)]
pub struct Session {
    shared: Arc<Shared>,
}

struct Shared {
    ctx: Arc<Ctx>,
    /// The screen now; its display changes when the display server had to
    /// take another one on a restart.
    screen: Mutex<Screen>,
    /// The group now; it changes when the display server is restarted.
    pgid: AtomicI32,
    /// The VNC server's pid now.
    vnc_pid: AtomicI32,
    stop: Arc<watch::Sender<bool>>,
    done: watch::Receiver<bool>,
    holder: watch::Sender<ControlHolder>,
}

impl Session {
    /// Starts every part and returns once all are ready. Setting `stop`
    /// ends the start at once (with [`STOPPED`]) and, later, the session.
    pub async fn start(
        runner: Runner,
        setup: Arc<Setup>,
        size: (u32, u32),
        holder: ControlHolder,
        on_end: OnEnd,
        stop: Arc<watch::Sender<bool>>,
    ) -> Result<Self, String> {
        let web = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .map_err(|e| format!("binding the web port: {e}"))?;
        let web_port = web
            .local_addr()
            .map_err(|e| format!("reading the web port: {e}"))?
            .port();
        let ctx = Arc::new(Ctx {
            runner,
            setup,
            password: Secret::new(new_password()),
            web_path: Secret::new(new_web_path()?),
            size,
            web,
            web_port,
        });
        let mut stop_rx = stop.subscribe();
        let stack = match Stack::start(&ctx, None, None, view_only(&holder), &mut stop_rx).await {
            Ok(stack) => stack,
            Err(e) => {
                let _ = std::fs::remove_file(ctx.setup.pid_file());
                return Err(e);
            }
        };
        tracing::info!(display = stack.display, web_port, "desktop started");
        let (done_tx, done_rx) = watch::channel(false);
        let (holder_tx, holder_rx) = watch::channel(holder);
        let shared = Arc::new(Shared {
            screen: Mutex::new(Screen {
                display: format!(":{}", stack.display),
                width: size.0,
                height: size.1,
            }),
            ctx,
            pgid: AtomicI32::new(stack.pgid),
            vnc_pid: AtomicI32::new(pid_of(&stack.vnc)),
            stop,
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

    /// The screen now.
    pub fn screen(&self) -> Screen {
        self.shared
            .screen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn web_port(&self) -> u16 {
        self.shared.ctx.web_port
    }

    /// `/`, this session's random segment, `/`.
    pub fn web_path(&self) -> &Secret {
        &self.shared.ctx.web_path
    }

    /// Lets viewers send input (`user`) or only watch (`agent`), without
    /// dropping them. Should the VNC server not take the command, it is
    /// restarted, and starts with the new setting.
    pub async fn set_holder(&self, holder: ControlHolder) {
        let want = view_only(&holder);
        self.shared.holder.send_replace(holder);
        let display = self.screen().display;
        let mut last = String::new();
        for _ in 0..3 {
            match set_view_only(&self.shared.ctx, &display, want).await {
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
    /// frozen moments later. A set being started again sees the stop and
    /// kills its own new group.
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
    xvfb: Child,
    wm: Child,
    vnc: Child,
    bridge: Child,
}

impl Stack {
    /// Starts every part. `display` and `vnc_port` are the ones a restart
    /// had: they are tried first, and free ones are taken when that fails.
    /// `None` lets each choose.
    async fn start(
        ctx: &Ctx,
        display: Option<u32>,
        vnc_port: Option<u16>,
        view_only: bool,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<Self, String> {
        let Some(number) = display else {
            return Self::start_on(ctx, None, vnc_port, view_only, stop).await;
        };
        match Self::start_on(ctx, Some(number), vnc_port, view_only, stop).await {
            Err(e) if !*stop.borrow() => {
                tracing::warn!(error = %e, display = number, "the desktop could not start on its display again; taking a free one");
                Self::start_on(ctx, None, vnc_port, view_only, stop).await
            }
            other => other,
        }
    }

    /// [`Stack::start`] on one display (`None`: a free one).
    async fn start_on(
        ctx: &Ctx,
        display: Option<u32>,
        vnc_port: Option<u16>,
        view_only: bool,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<Self, String> {
        if *stop.borrow() {
            return Err(STOPPED.to_owned());
        }
        let mut xvfb = spawn_display(ctx, display)?;
        let pgid = pid_of(&xvfb);
        // Recorded before it is ready: a daemon killed from here on leaves
        // a group the next daemon can end.
        record(ctx, pgid);
        let rest = async {
            let display = display_ready(&mut xvfb).await?;
            let wm = start_window_manager(ctx, display, pgid).await?;
            let (vnc, vnc_port) = start_vnc(ctx, display, pgid, vnc_port, view_only).await?;
            let bridge = start_bridge(ctx, pgid, vnc_port).await?;
            Ok::<_, String>((display, wm, vnc, vnc_port, bridge))
        };
        // A part being started when the stop comes is dropped, which kills
        // it; the rest of the group goes below.
        let rest = tokio::select! {
            _ = stop.wait_for(|s| *s) => Err(STOPPED.to_owned()),
            rest = rest => rest,
        };
        match rest {
            Ok((display, wm, vnc, vnc_port, bridge)) => Ok(Self {
                display,
                pgid,
                vnc_port,
                xvfb,
                wm,
                vnc,
                bridge,
            }),
            Err(e) => {
                if *stop.borrow() {
                    kill_group(pgid, &mut [xvfb]).await;
                } else {
                    end_group(pgid, &mut [xvfb]).await;
                }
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
        if let Err(e) = restart(&ctx, &mut current, part, wanted, &mut stop).await {
            if *stop.borrow() {
                break None;
            }
            break Some(format!("{} could not be started again: {e}", part.name()));
        }
        let Some(stack) = current.as_mut() else {
            continue;
        };
        let display = format!(":{}", stack.display);
        if part == Part::Display {
            shared.pgid.store(stack.pgid, Ordering::SeqCst);
            let moved = {
                let mut screen = shared
                    .screen
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let moved = screen.display != display;
                screen.display.clone_from(&display);
                moved
            };
            if moved {
                tracing::warn!(
                    display = stack.display,
                    "the desktop had to move to another display"
                );
                super::write_env_file(&ctx.setup.env_file(), Some(&display));
            }
        }
        shared.vnc_pid.store(pid_of(&stack.vnc), Ordering::SeqCst);
        // Control may have changed hands while the VNC server was starting.
        let now = view_only(&holder.borrow());
        if now != wanted && set_view_only(&ctx, &display, now).await.is_err() {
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
/// and VNC port while they are free. A VNC server that had to take another
/// port gets a new bridge pointed at it; the web port never changes.
/// Returns at once, with an error, when `stop` is set.
async fn restart(
    ctx: &Ctx,
    current: &mut Option<Stack>,
    part: Part,
    view_only: bool,
    stop: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    if part == Part::Display {
        let Some(old) = current.take() else {
            return Err("the desktop is gone".to_owned());
        };
        let (display, vnc_port) = (old.display, old.vnc_port);
        old.end().await;
        *current = Some(Stack::start(ctx, Some(display), Some(vnc_port), view_only, stop).await?);
        return Ok(());
    }
    let Some(stack) = current.as_mut() else {
        return Err("the desktop is gone".to_owned());
    };
    // A part dropped half-started is killed; the stack's group, which it
    // is in, is ended by the caller.
    let started = async {
        match part {
            Part::WindowManager => {
                stack.wm = start_window_manager(ctx, stack.display, stack.pgid).await?;
            }
            Part::Vnc => {
                let (vnc, port) =
                    start_vnc(ctx, stack.display, stack.pgid, Some(stack.vnc_port), view_only).await?;
                stack.vnc = vnc;
                if port != stack.vnc_port {
                    tracing::warn!(
                        port,
                        "the VNC server took another port; starting the bridge again"
                    );
                    stack.vnc_port = port;
                    let _ = stack.bridge.start_kill();
                    let _ = stack.bridge.wait().await;
                    stack.bridge = start_bridge(ctx, stack.pgid, port).await?;
                }
            }
            Part::Bridge | Part::Display => {
                stack.bridge = start_bridge(ctx, stack.pgid, stack.vnc_port).await?;
            }
        }
        Ok(())
    };
    tokio::select! {
        _ = stop.wait_for(|s| *s) => Err(STOPPED.to_owned()),
        result = started => result,
    }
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

/// `/`, [`WEB_PATH_BYTES`] from the operating system's random source in
/// hexadecimal, `/`.
fn new_web_path() -> Result<String, String> {
    let mut bytes = [0u8; WEB_PATH_BYTES];
    rand::rngs::SysRng
        .try_fill_bytes(&mut bytes)
        .map_err(|e| format!("no random bytes for the web path: {e}"))?;
    Ok(format!("/{}/", hex::encode(bytes)))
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
/// output once it accepts clients (`-displayfd`, read by
/// [`display_ready`]); without a display number it takes the first free
/// one.
fn spawn_display(ctx: &Ctx, display: Option<u32>) -> Result<Child, String> {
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
async fn display_ready(xvfb: &mut Child) -> Result<u32, String> {
    let line = ready(xvfb, Part::Display, "").await?;
    line.parse::<u32>()
        .map_err(|_| format!("the display server gave no display number ({line:?})"))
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

/// How often x11vnc is asked to find a free port: it looks for one, then
/// listens on it, and another VNC server on the host can take the port in
/// between.
const VNC_TRIES: usize = 3;

/// x11vnc on loopback, on `port` when it is free, else on a free one from
/// 5900 up. x11vnc exits at once when it cannot listen on the port asked
/// for (seen with 0.9.16).
async fn start_vnc(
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
async fn start_bridge(ctx: &Ctx, pgid: i32, vnc_port: u16) -> Result<Child, String> {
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
        kill_group(pgid, children).await;
    } else if pgid > 1 {
        // Anything a part started and left in the group.
        let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
    }
}

/// Ends a group at once with `SIGKILL`, then reaps the children given.
async fn kill_group(pgid: i32, children: &mut [Child]) {
    if pgid > 1 {
        let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
    }
    for child in children.iter_mut() {
        let _ = child.start_kill();
        let _ = child.wait().await;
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

    #[test]
    fn web_paths_are_one_long_random_segment() {
        let a = new_web_path().expect("random");
        assert_eq!(a.len(), 2 + 2 * WEB_PATH_BYTES);
        let segment = a
            .strip_prefix('/')
            .and_then(|a| a.strip_suffix('/'))
            .expect("slashes");
        assert!(
            segment
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert_ne!(a, new_web_path().expect("random"));
    }
}
