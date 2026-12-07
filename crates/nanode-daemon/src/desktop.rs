//! The desktop: a virtual display, a window manager and a VNC server with a
//! web port, started on demand as the agent user
//! (`docs/specs/p5-desktop.md`, daemon-protocol.md `desktop.*`).
//!
//! # The seam
//!
//! The screen tools (`browser`, `screen`, `record`) reach the desktop only
//! through three functions of [`Desktop`], whose signatures are fixed:
//!
//! - [`Desktop::ensure`]: start the desktop if it is not running, and say
//!   which display it is;
//! - [`Desktop::holder`]: who holds the mouse and keyboard;
//! - [`Desktop::input`]: send input as the agent, refused while the user
//!   holds control.
//!
//! [`Desktop::attached`] makes a desktop over a display something else
//! started, for the tools' tests.
//!
//! # What runs
//!
//! Nothing until something asks: `desktop.start` from the control plane (a
//! live view), or a tool through [`Desktop::ensure`]. Then, as the agent
//! user and in one process group ([`session`]): Xvfb, openbox, x11vnc on
//! loopback with a password new for each start, and `nanoded
//! desktop-bridge` on a loopback port the daemon binds, serving noVNC and
//! RFB over WebSocket under a path new for each start ([`bridge`]). All of
//! it ends on `desktop.stop`, on a pause (`capsule.write` with reason
//! `pause` or `repair`), when the daemon exits, and, through the
//! parent-death signal of the agent user's switch, when the daemon dies.
//! The group is recorded as soon as its leader starts, so a daemon started
//! after one that was killed ends what it left.
//!
//! # A pause
//!
//! The machine may be frozen the moment the pause's `capsule.write` is
//! answered, and the desktop runs outside the machine's process group. So
//! the daemon first [holds](Desktop::hold) the desktop (no start until the
//! machine runs again), kills it, waits until it is gone, and only then
//! writes the capsule. A start in progress when the kill comes ends at
//! once.
//!
//! # Control
//!
//! One holder at a time. While it is the agent, x11vnc is view-only: a
//! viewer watches but its keys and pointer are dropped. While it is the
//! user, x11vnc takes them and [`Desktop::input`] is refused. The user can
//! take control only of a running desktop, and control returns to the
//! agent whenever the desktop stops.

mod bridge;
mod rfb;
mod session;
mod setup;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nanode_proto::events::DesktopState;
use nanode_proto::{ControlHolder, DesktopInfo, Secret};
use tokio::sync::watch;

pub use bridge::command as bridge_command;
pub use setup::{Setup, find_program};

use crate::users::Runner;
use session::Session;

/// The screen size when `desktop.start` names none.
pub const DEFAULT_SIZE: (u32, u32) = (1280, 800);

/// The smallest and largest screens `desktop.start` accepts.
pub const MIN_SIZE: (u32, u32) = (320, 240);
pub const MAX_SIZE: (u32, u32) = (3840, 2160);

/// The longest a [`Desktop::hold`] lasts without a [`Desktop::release`]:
/// the control plane's own limit on a pause. By then the machine was
/// paused and runs again, or the pause gave way without a word to the
/// daemon.
pub const PAUSE_HOLD: Duration = Duration::from_secs(600);

/// Why a start is refused while the desktop is held.
const PAUSING: &str = "the machine is pausing; the desktop can start again once it runs";

/// A running desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    /// The X display, such as `:1`.
    pub display: String,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// What `desktop.start` answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Started {
    pub screen: Screen,
    /// The bridge's loopback port.
    pub web_port: u16,
    /// `/`, a random segment, `/`: noVNC at `{web_path}vnc.html`, RFB at
    /// `{web_path}websockify`. A credential: `Debug` does not show it.
    pub web_path: Secret,
}

/// Why a desktop call failed.
#[derive(Debug)]
pub enum DesktopError {
    /// This daemon has no desktop set up (a program it needs is missing),
    /// or what was asked needs a running desktop and none runs. Daemon
    /// code `desktop_unavailable`.
    Unavailable(String),
    /// The user holds the mouse and keyboard; the agent's input is refused.
    UserHasControl,
    /// The desktop could not do what was asked: it failed to start, it is
    /// held for a pause, or the input could not be sent. Daemon code
    /// `internal`.
    Failed(String),
}

impl std::fmt::Display for DesktopError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(why) => write!(f, "the desktop is unavailable: {why}"),
            Self::UserHasControl => {
                f.write_str("the user has control of the desktop; wait until it is handed back")
            }
            Self::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for DesktopError {}

/// A mouse button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

/// One input from the agent, in display pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// Move the pointer.
    Move { x: i32, y: i32 },
    /// Press and release `button` at a point, `count` times.
    Click {
        x: i32,
        y: i32,
        button: Button,
        count: u8,
    },
    /// Press `button` at `from`, move to `to`, release.
    Drag {
        from: (i32, i32),
        to: (i32, i32),
        button: Button,
    },
    /// Type text as key presses.
    Type { text: String },
    /// Press a key or a chord, in X keysym names joined by `+`
    /// (`Return`, `ctrl+a`, `shift+Tab`).
    Key { keys: String },
    /// Scroll at a point: positive `dy` is down, positive `dx` is right, in
    /// wheel steps.
    Scroll { x: i32, y: i32, dx: i32, dy: i32 },
}

/// Told of every start, stop and change of hands, as the `desktop.state`
/// event the daemon appends.
pub type Reporter = Box<dyn Fn(DesktopState) + Send + Sync>;

/// The desktop of this machine. Cheap to clone; all clones are one desktop.
#[derive(Clone)]
pub struct Desktop {
    inner: Arc<Inner>,
}

struct Inner {
    runner: Runner,
    cwd: PathBuf,
    /// What the desktop needs, or why it cannot run here.
    setup: Result<Arc<Setup>, String>,
    state: Mutex<State>,
    /// Start, stop and control one at a time.
    ops: tokio::sync::Mutex<()>,
    reporter: Mutex<Option<Reporter>>,
}

struct State {
    holder: ControlHolder,
    /// A display something else started ([`Desktop::attached`]).
    attached: Option<Screen>,
    session: Option<Session>,
    /// Counts starts, so that a session that gave up after a newer one
    /// started changes nothing.
    generation: u64,
    /// The last generation that gave up, also before its start returned.
    gave_up: u64,
    /// The stop of a start in progress, set by [`Desktop::kill_now`] and
    /// [`Desktop::stop`].
    starting: Option<Arc<watch::Sender<bool>>>,
    /// No desktop starts before this: the machine is about to pause.
    held_until: Option<Instant>,
}

impl State {
    fn held(&self) -> bool {
        self.held_until.is_some_and(|until| Instant::now() < until)
    }

    fn running(&self) -> bool {
        self.session.is_some() || self.attached.is_some()
    }
}

impl Desktop {
    /// A desktop that cannot start: nothing was looked for. Children run as
    /// `runner`'s user, from `cwd`.
    #[cfg(test)]
    pub fn new(runner: Runner, cwd: &Path) -> Self {
        Self::build(runner, cwd, Err("this daemon has no desktop set up".to_owned()))
    }

    /// A desktop on a display something else started. For the tools' tests.
    #[cfg(test)]
    pub fn attached(runner: Runner, cwd: &Path, screen: Screen) -> Self {
        let desktop = Self::new(runner, cwd);
        desktop.state().attached = Some(screen);
        desktop
    }

    /// The daemon's desktop, with what [`Setup::find`] found (or why it
    /// cannot run). Ends a desktop an earlier daemon left behind, and
    /// empties the agent's environment file.
    pub fn with_setup(runner: Runner, cwd: &Path, setup: Result<Setup, String>) -> Self {
        let desktop = Self::build(runner, cwd, setup.map(Arc::new));
        if let Ok(setup) = &desktop.inner.setup {
            if crate::harness::end_recorded_group(&setup.pid_file()) {
                tracing::warn!("ended the desktop a previous daemon left running");
            }
            desktop.write_env(None);
        }
        desktop
    }

    fn build(runner: Runner, cwd: &Path, setup: Result<Arc<Setup>, String>) -> Self {
        Self {
            inner: Arc::new(Inner {
                runner,
                cwd: cwd.to_owned(),
                setup,
                state: Mutex::new(State {
                    holder: ControlHolder::Agent,
                    attached: None,
                    session: None,
                    generation: 0,
                    gave_up: 0,
                    starting: None,
                    held_until: None,
                }),
                ops: tokio::sync::Mutex::new(()),
                reporter: Mutex::new(None),
            }),
        }
    }

    /// Where every start, stop and change of hands is reported.
    pub fn report_to(&self, reporter: impl Fn(DesktopState) + Send + Sync + 'static) {
        *self
            .inner
            .reporter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(reporter));
    }

    /// Why this machine cannot run a desktop; `None` when it can.
    pub fn unavailable(&self) -> Option<&str> {
        self.inner.setup.as_ref().err().map(String::as_str)
    }

    /// `status.desktop`.
    pub fn info(&self) -> DesktopInfo {
        let state = self.state();
        DesktopInfo {
            running: state.running(),
            control: state.holder.clone(),
        }
    }

    /// The file the agent's shells read (`BASH_ENV`): `DISPLAY` while the
    /// desktop runs. `None` without a desktop.
    pub fn env_file(&self) -> Option<PathBuf> {
        self.inner.setup.as_ref().ok().map(|s| s.env_file())
    }

    /// Start the desktop if it is not running and return its screen.
    /// Repeating it starts nothing more. `size` is used only by the call
    /// that starts it. Refused while the desktop is held for a pause.
    pub async fn ensure(&self, size: Option<(u32, u32)>) -> Result<Screen, DesktopError> {
        if self.state().held() {
            return Err(DesktopError::Failed(PAUSING.to_owned()));
        }
        if let Some(screen) = self.screen() {
            return Ok(screen);
        }
        self.start(size).await.map(|started| started.screen)
    }

    /// `desktop.start`: starts the desktop, or answers the running one.
    /// `size` is clamped to [`MIN_SIZE`]..=[`MAX_SIZE`]. Refused while the
    /// desktop is held for a pause.
    pub async fn start(&self, size: Option<(u32, u32)>) -> Result<Started, DesktopError> {
        let setup = self.inner.setup.clone().map_err(DesktopError::Unavailable)?;
        let _ops = self.inner.ops.lock().await;
        let (holder, generation, stop) = {
            let mut state = self.state();
            if state.held() {
                return Err(DesktopError::Failed(PAUSING.to_owned()));
            }
            if let Some(session) = &state.session {
                return Ok(started(session));
            }
            if state.attached.is_some() {
                return Err(DesktopError::Unavailable(
                    "this desktop was started by something else and has no web port".to_owned(),
                ));
            }
            state.generation += 1;
            let stop = Arc::new(watch::channel(false).0);
            state.starting = Some(Arc::clone(&stop));
            (state.holder.clone(), state.generation, stop)
        };
        let (w, h) = size.unwrap_or(DEFAULT_SIZE);
        let size = (w.clamp(MIN_SIZE.0, MAX_SIZE.0), h.clamp(MIN_SIZE.1, MAX_SIZE.1));
        let weak = Arc::downgrade(&self.inner);
        let on_end: session::OnEnd = Box::new(move |reason| {
            if let Some(inner) = weak.upgrade() {
                Desktop { inner }.gave_up(generation, &reason);
            }
        });
        let result = Session::start(self.inner.runner.clone(), setup, size, holder, on_end, stop).await;
        let mut state = self.state();
        state.starting = None;
        let session =
            result.map_err(|e| DesktopError::Failed(format!("the desktop could not start: {e}")))?;
        if state.gave_up == generation {
            return Err(DesktopError::Failed(
                "the desktop could not start: it ended as soon as it started".to_owned(),
            ));
        }
        // Stored even when a kill came after the start returned: the
        // session is ending, and a stop then waits until it has.
        let answer = started(&session);
        state.session = Some(session);
        self.write_env(Some(&answer.screen.display));
        self.report(&state, "started");
        Ok(answer)
    }

    /// `desktop.stop`, a pause or the daemon's exit: ends every process of
    /// the desktop (a start in progress included) and waits until they are
    /// gone. Control returns to the agent in every case; a change is
    /// reported, and nothing when nothing ran and nothing changed.
    pub async fn stop(&self, reason: &str) {
        self.end_start();
        let _ops = self.inner.ops.lock().await;
        let session = self.state().session.take();
        if let Some(session) = &session {
            session.stop().await;
        }
        let mut state = self.state();
        let handed_back = state.holder != ControlHolder::Agent;
        state.holder = ControlHolder::Agent;
        if session.is_some() {
            self.write_env(None);
        }
        if session.is_some() || handed_back {
            self.report(&state, reason);
        }
    }

    /// Sends `SIGKILL` to every process of the desktop at once, without
    /// waiting, and ends a start in progress; [`Desktop::stop`] then
    /// finishes. For a pause, after which the machine may be frozen at any
    /// moment.
    pub fn kill_now(&self) {
        let state = self.state();
        if let Some(stop) = &state.starting {
            stop.send_replace(true);
        }
        if let Some(session) = &state.session {
            session.kill_now();
        }
    }

    /// No desktop starts, through `desktop.start` or a tool, until
    /// [`Desktop::release`] (or for [`PAUSE_HOLD`] at most): the machine
    /// is about to pause. A running desktop is not touched.
    pub fn hold(&self) {
        self.state().held_until = Some(Instant::now() + PAUSE_HOLD);
    }

    /// The machine runs again (or will not pause): the desktop may start.
    pub fn release(&self) {
        self.state().held_until = None;
    }

    /// `desktop.control`: who holds the mouse and keyboard. Returns once
    /// the VNC server follows it. Repeating it changes nothing. The user
    /// can take control only of a running desktop
    /// ([`DesktopError::Unavailable`] otherwise); handing it to the agent
    /// always succeeds.
    pub async fn control(&self, holder: ControlHolder) -> Result<(), DesktopError> {
        let _ops = self.inner.ops.lock().await;
        let session = {
            let mut state = self.state();
            if holder == ControlHolder::User && !state.running() {
                return Err(DesktopError::Unavailable(
                    "the desktop is not running; start it before taking control".to_owned(),
                ));
            }
            if state.holder == holder {
                return Ok(());
            }
            state.holder = holder.clone();
            state.session.clone()
        };
        if let Some(session) = session {
            session.set_holder(holder).await;
        }
        // Read again: the desktop may have given up meanwhile.
        let state = self.state();
        self.report(&state, "control");
        Ok(())
    }

    /// Who holds the mouse and keyboard.
    pub fn holder(&self) -> ControlHolder {
        self.state().holder.clone()
    }

    /// For tests: hand control over without telling the VNC server.
    #[cfg(test)]
    pub fn set_holder_for_test(&self, holder: ControlHolder) {
        self.state().holder = holder;
    }

    /// Send input as the agent. Refused with
    /// [`DesktopError::UserHasControl`] while the user holds control, and
    /// with [`DesktopError::Unavailable`] when the desktop is not running
    /// (it does not start one).
    pub async fn input(&self, input: Input) -> Result<(), DesktopError> {
        let screen = {
            let state = self.state();
            if state.holder == ControlHolder::User {
                return Err(DesktopError::UserHasControl);
            }
            current_screen(&state)
        };
        let Some(screen) = screen else {
            return Err(DesktopError::Unavailable("the desktop is not running".to_owned()));
        };
        let program = match &self.inner.setup {
            Ok(setup) => setup.xdotool.clone(),
            Err(_) => PathBuf::from("xdotool"),
        };
        let mut cmd = self.inner.runner.command(&program, &self.inner.cwd);
        cmd.env("DISPLAY", &screen.display)
            .env("PATH", setup::CHILD_PATH)
            .args(xdotool_args(&input))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let out = cmd
            .output()
            .await
            .map_err(|e| DesktopError::Failed(format!("input failed: xdotool: {e}")))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(DesktopError::Failed(format!(
                "input failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )))
        }
    }

    /// Whether the running desktop shows no window at all: the window
    /// manager lists none (`_NET_CLIENT_LIST` on the root window). Such a
    /// screen is the bare X root, black but for the pointer. `false` when
    /// no desktop runs or the list cannot be read.
    pub async fn is_bare(&self) -> bool {
        let Some(screen) = self.screen() else {
            return false;
        };
        let program = match &self.inner.setup {
            Ok(setup) => setup.xprop.clone(),
            Err(_) => PathBuf::from("xprop"),
        };
        // From `/`, as the desktop's own parts run: the workspace may be
        // gone, and a check that cannot start says nothing.
        let mut cmd = self.inner.runner.command(&program, Path::new("/"));
        cmd.env("DISPLAY", &screen.display)
            .env("PATH", setup::CHILD_PATH)
            .args(["-root", "_NET_CLIENT_LIST"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        match tokio::time::timeout(Duration::from_secs(5), cmd.output()).await {
            Ok(Ok(out)) if out.status.success() => lists_no_window(&String::from_utf8_lossy(&out.stdout)),
            _ => false,
        }
    }

    /// The running desktop's screen, if any.
    pub fn screen(&self) -> Option<Screen> {
        current_screen(&self.state())
    }

    /// Ends a start in progress at once.
    fn end_start(&self) {
        if let Some(stop) = &self.state().starting {
            stop.send_replace(true);
        }
    }

    /// A session gave up (a part kept exiting): unless a newer one runs,
    /// the desktop is stopped.
    fn gave_up(&self, generation: u64, reason: &str) {
        let mut state = self.state();
        if state.generation != generation {
            return;
        }
        state.gave_up = generation;
        if state.session.is_none() {
            return;
        }
        state.session = None;
        state.holder = ControlHolder::Agent;
        self.write_env(None);
        self.report(&state, &format!("failed: {reason}"));
    }

    /// Reports `state` as it is. Called with the state locked, so that the
    /// reports come in the order of the changes and the last one says what
    /// is true.
    fn report(&self, state: &State, reason: &str) {
        let reporter = self
            .inner
            .reporter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(report) = reporter.as_ref() {
            report(DesktopState {
                running: state.running(),
                control: state.holder.clone(),
                reason: reason.to_owned(),
            });
        }
    }

    /// Writes the agent's environment file: `DISPLAY` for `display`, or
    /// nothing.
    fn write_env(&self, display: Option<&str>) {
        if let Some(path) = self.env_file() {
            write_env_file(&path, display);
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// What `desktop.start` answers for a running session.
fn started(session: &Session) -> Started {
    Started {
        screen: session.screen(),
        web_port: session.web_port(),
        web_path: session.web_path().clone(),
    }
}

fn current_screen(state: &State) -> Option<Screen> {
    state
        .session
        .as_ref()
        .map(Session::screen)
        .or_else(|| state.attached.clone())
}

/// Whether `xprop -root _NET_CLIENT_LIST`'s output names no window. A
/// window manager that manages none sets the property empty (no `0x`
/// window id) or not at all.
fn lists_no_window(xprop: &str) -> bool {
    !xprop.contains("0x")
}

/// Writes the agent's environment file at `path`: `DISPLAY` for
/// `display`, or nothing.
fn write_env_file(path: &Path, display: Option<&str>) {
    let text = display.map_or_else(String::new, env_text);
    if let Err(e) = crate::files::write_atomic(path, text.as_bytes(), 0o644) {
        tracing::warn!(error = %e, path = %path.display(), "cannot write the desktop's environment file");
    }
}

/// The environment file's text while the desktop runs on `display`.
fn env_text(display: &str) -> String {
    format!("export DISPLAY={display}\n")
}

/// The size `desktop.start` asks for, checked: both or neither of width and
/// height, within [`MIN_SIZE`]..=[`MAX_SIZE`].
pub fn check_size(width: Option<u32>, height: Option<u32>) -> Result<Option<(u32, u32)>, String> {
    match (width, height) {
        (None, None) => Ok(None),
        (Some(w), Some(h))
            if (MIN_SIZE.0..=MAX_SIZE.0).contains(&w) && (MIN_SIZE.1..=MAX_SIZE.1).contains(&h) =>
        {
            Ok(Some((w, h)))
        }
        (Some(_), Some(_)) => Err(format!(
            "width and height must be within {}x{} and {}x{}",
            MIN_SIZE.0, MIN_SIZE.1, MAX_SIZE.0, MAX_SIZE.1
        )),
        _ => Err("give both width and height, or neither".to_owned()),
    }
}

fn button_number(button: Button) -> &'static str {
    match button {
        Button::Left => "1",
        Button::Middle => "2",
        Button::Right => "3",
    }
}

/// The `xdotool` arguments for one input.
fn xdotool_args(input: &Input) -> Vec<String> {
    let s = |v: &str| v.to_owned();
    match input {
        Input::Move { x, y } => vec![s("mousemove"), x.to_string(), y.to_string()],
        Input::Click { x, y, button, count } => vec![
            s("mousemove"),
            x.to_string(),
            y.to_string(),
            s("click"),
            s("--repeat"),
            (*count).max(1).to_string(),
            s(button_number(*button)),
        ],
        Input::Drag { from, to, button } => vec![
            s("mousemove"),
            from.0.to_string(),
            from.1.to_string(),
            s("mousedown"),
            s(button_number(*button)),
            s("mousemove"),
            to.0.to_string(),
            to.1.to_string(),
            s("mouseup"),
            s(button_number(*button)),
        ],
        // `--` so that text starting with a dash is not read as an option.
        Input::Type { text } => vec![s("type"), s("--delay"), s("12"), s("--"), text.clone()],
        Input::Key { keys } => vec![s("key"), s("--"), keys.clone()],
        Input::Scroll { x, y, dx, dy } => {
            let mut args = vec![s("mousemove"), x.to_string(), y.to_string()];
            // Wheel buttons: 4 up, 5 down, 6 left, 7 right.
            for (steps, back, forward) in [(*dy, "4", "5"), (*dx, "6", "7")] {
                if steps != 0 {
                    args.extend([
                        s("click"),
                        s("--repeat"),
                        steps.unsigned_abs().to_string(),
                        s(if steps < 0 { back } else { forward }),
                    ]);
                }
            }
            args
        }
    }
}

#[cfg(test)]
mod tests;
