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
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nanode_proto::{ControlHolder, Secret};
use nix::sys::signal::{Signal, kill, killpg};
use nix::unistd::Pid;
use rand::TryRng;
use tokio::process::Child;
use tokio::sync::watch;

use super::Screen;
use super::parts::{
    Ctx, Part, display_ready, end_group, kill_group, pid_of, set_view_only, spawn_display, start_bridge,
    start_vnc, start_window_manager,
};
use super::setup::Setup;
use crate::sync::lock;
use crate::users::Runner;

/// Restarts allowed within [`RESTART_WINDOW`] before the desktop gives up.
const MAX_RESTARTS: usize = 5;
const RESTART_WINDOW: Duration = Duration::from_secs(60);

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
        lock(&self.shared.screen).clone()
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
            // Both need only the display.
            let (wm, (vnc, vnc_port)) = tokio::try_join!(
                start_window_manager(ctx, display, pgid),
                start_vnc(ctx, display, pgid, vnc_port, view_only),
            )?;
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
                let mut screen = lock(&shared.screen);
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

fn record(ctx: &Ctx, pgid: i32) {
    if let Err(e) = crate::process::table::record_group(&ctx.setup.pid_file(), pgid) {
        tracing::warn!(error = %e, "cannot record the desktop's process group");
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
