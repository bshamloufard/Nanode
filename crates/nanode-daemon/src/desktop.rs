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
//! desktop-bridge` on loopback serving noVNC and RFB over WebSocket
//! ([`bridge`]). All of it ends on `desktop.stop`, on a pause (`capsule.write`
//! with reason `pause` or `repair`), when the daemon exits, and, through the
//! parent-death signal of the agent user's switch, when the daemon dies.
//!
//! # Control
//!
//! One holder at a time. While it is the agent, x11vnc is view-only: a
//! viewer watches but its keys and pointer are dropped. While it is the
//! user, x11vnc takes them and [`Desktop::input`] is refused.

// Until the screen tools join, nothing but tests calls `ensure`, `holder`,
// `input` and what only they use. Remove at the join.
#![allow(dead_code)]

mod bridge;
mod rfb;
mod session;
mod setup;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use nanode_proto::events::DesktopState;
use nanode_proto::{ControlHolder, DesktopInfo};

pub use bridge::command as bridge_command;
pub use setup::Setup;

use crate::users::Runner;
use session::Session;

/// The screen size when `desktop.start` names none.
pub const DEFAULT_SIZE: (u32, u32) = (1280, 800);

/// The smallest and largest screens `desktop.start` accepts.
pub const MIN_SIZE: (u32, u32) = (320, 240);
pub const MAX_SIZE: (u32, u32) = (3840, 2160);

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
    /// The bridge's loopback port: noVNC at `/vnc.html`, RFB at `/websockify`.
    pub web_port: u16,
}

/// Why a desktop call failed.
#[derive(Debug)]
pub enum DesktopError {
    /// A program the desktop needs is missing, or it could not start.
    /// Daemon code `desktop_unavailable`.
    Unavailable(String),
    /// The user holds the mouse and keyboard; the agent's input is refused.
    UserHasControl,
    /// The input could not be sent.
    Failed(String),
}

impl std::fmt::Display for DesktopError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(why) => write!(f, "the desktop is unavailable: {why}"),
            Self::UserHasControl => {
                f.write_str("the user has control of the desktop; wait until it is handed back")
            }
            Self::Failed(why) => write!(f, "input failed: {why}"),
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
}

impl Desktop {
    /// A desktop that cannot start: nothing was looked for. Children run as
    /// `runner`'s user, from `cwd`.
    pub fn new(runner: Runner, cwd: &Path) -> Self {
        Self::build(runner, cwd, Err("this daemon has no desktop set up".to_owned()))
    }

    /// A desktop on a display something else started. For the tools' tests.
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
            running: state.session.is_some() || state.attached.is_some(),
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
    /// that starts it.
    pub async fn ensure(&self, size: Option<(u32, u32)>) -> Result<Screen, DesktopError> {
        if let Some(screen) = self.screen() {
            return Ok(screen);
        }
        self.start(size).await.map(|started| started.screen)
    }

    /// `desktop.start`: starts the desktop, or answers the running one.
    /// `size` is clamped to [`MIN_SIZE`]..=[`MAX_SIZE`].
    pub async fn start(&self, size: Option<(u32, u32)>) -> Result<Started, DesktopError> {
        let setup = self.inner.setup.clone().map_err(DesktopError::Unavailable)?;
        let _ops = self.inner.ops.lock().await;
        let (holder, generation) = {
            let mut state = self.state();
            if let Some(session) = &state.session {
                return Ok(Started {
                    screen: session.screen().clone(),
                    web_port: session.web_port(),
                });
            }
            if state.attached.is_some() {
                return Err(DesktopError::Unavailable(
                    "this desktop was started by something else and has no web port".to_owned(),
                ));
            }
            state.generation += 1;
            (state.holder.clone(), state.generation)
        };
        let (w, h) = size.unwrap_or(DEFAULT_SIZE);
        let size = (w.clamp(MIN_SIZE.0, MAX_SIZE.0), h.clamp(MIN_SIZE.1, MAX_SIZE.1));
        let weak = Arc::downgrade(&self.inner);
        let on_end: session::OnEnd = Box::new(move |reason| {
            if let Some(inner) = weak.upgrade() {
                Desktop { inner }.gave_up(generation, &reason);
            }
        });
        let session = Session::start(self.inner.runner.clone(), setup, size, holder.clone(), on_end)
            .await
            .map_err(|e| DesktopError::Unavailable(format!("it could not start: {e}")))?;
        let started = Started {
            screen: session.screen().clone(),
            web_port: session.web_port(),
        };
        self.state().session = Some(session);
        self.write_env(Some(&started.screen.display));
        self.report(true, holder, "started");
        Ok(started)
    }

    /// `desktop.stop`, a pause or the daemon's exit: ends every process of
    /// the desktop and waits until they are gone. Control returns to the
    /// agent. Nothing happens, and nothing is reported, when it is not
    /// running.
    pub async fn stop(&self, reason: &str) {
        let _ops = self.inner.ops.lock().await;
        let Some(session) = self.state().session.take() else {
            return;
        };
        session.stop().await;
        self.state().holder = ControlHolder::Agent;
        self.write_env(None);
        self.report(false, ControlHolder::Agent, reason);
    }

    /// Sends `SIGKILL` to every process of the desktop at once, without
    /// waiting; [`Desktop::stop`] then finishes. For a pause, after which
    /// the machine may be frozen at any moment.
    pub fn kill_now(&self) {
        if let Some(session) = &self.state().session {
            session.kill_now();
        }
    }

    /// `desktop.control`: who holds the mouse and keyboard. Returns once
    /// the VNC server follows it. Repeating it changes nothing.
    pub async fn control(&self, holder: ControlHolder) -> Result<(), DesktopError> {
        let _ops = self.inner.ops.lock().await;
        let (session, running) = {
            let mut state = self.state();
            if state.holder == holder {
                return Ok(());
            }
            state.holder = holder.clone();
            (state.session.clone(), state.session.is_some())
        };
        if let Some(session) = session {
            session.set_holder(holder.clone()).await;
        }
        self.report(running, holder, "control");
        Ok(())
    }

    /// Who holds the mouse and keyboard.
    pub fn holder(&self) -> ControlHolder {
        self.state().holder.clone()
    }

    /// For tests: hand control over without telling the VNC server.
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
            .map_err(|e| DesktopError::Failed(format!("xdotool: {e}")))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(DesktopError::Failed(
                String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            ))
        }
    }

    /// The running desktop's screen, if any.
    fn screen(&self) -> Option<Screen> {
        current_screen(&self.state())
    }

    /// A session gave up (a part kept exiting): unless a newer one runs,
    /// the desktop is stopped.
    fn gave_up(&self, generation: u64, reason: &str) {
        {
            let mut state = self.state();
            if state.generation != generation || state.session.is_none() {
                return;
            }
            state.session = None;
            state.holder = ControlHolder::Agent;
        }
        self.write_env(None);
        self.report(false, ControlHolder::Agent, &format!("failed: {reason}"));
    }

    fn report(&self, running: bool, control: ControlHolder, reason: &str) {
        let reporter = self
            .inner
            .reporter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(report) = reporter.as_ref() {
            report(DesktopState {
                running,
                control,
                reason: reason.to_owned(),
            });
        }
    }

    /// Writes the agent's environment file: `DISPLAY` for `display`, or
    /// nothing.
    fn write_env(&self, display: Option<&str>) {
        let Some(path) = self.env_file() else {
            return;
        };
        let text = display.map_or_else(String::new, env_text);
        if let Err(e) = crate::files::write_atomic(&path, text.as_bytes(), 0o644) {
            tracing::warn!(error = %e, path = %path.display(), "cannot write the desktop's environment file");
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn current_screen(state: &State) -> Option<Screen> {
    state
        .session
        .as_ref()
        .map(|s| s.screen().clone())
        .or_else(|| state.attached.clone())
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
mod tests {
    use super::*;

    #[test]
    fn a_click_moves_then_clicks() {
        let args = xdotool_args(&Input::Click {
            x: 10,
            y: 20,
            button: Button::Right,
            count: 2,
        });
        assert_eq!(args, ["mousemove", "10", "20", "click", "--repeat", "2", "3"]);
    }

    #[test]
    fn text_that_starts_with_a_dash_is_text() {
        let args = xdotool_args(&Input::Type {
            text: "--help".into(),
        });
        assert_eq!(args.last().unwrap(), "--help");
        assert!(args.contains(&"--".to_owned()));
    }

    #[test]
    fn sizes_are_checked() {
        assert_eq!(check_size(None, None), Ok(None));
        assert_eq!(check_size(Some(1024), Some(768)), Ok(Some((1024, 768))));
        assert!(check_size(Some(1024), None).is_err());
        assert!(check_size(Some(10), Some(768)).is_err());
        assert!(check_size(Some(1024), Some(100_000)).is_err());
    }

    #[test]
    fn the_environment_file_exports_the_display() {
        assert_eq!(env_text(":3"), "export DISPLAY=:3\n");
    }

    #[tokio::test]
    async fn input_is_refused_while_the_user_has_control() {
        let screen = Screen {
            display: ":99".into(),
            width: 10,
            height: 10,
        };
        let desktop = Desktop::attached(Runner::new(None), Path::new("/"), screen);
        desktop.set_holder_for_test(ControlHolder::User);
        let refused = desktop.input(Input::Move { x: 1, y: 1 }).await;
        assert!(matches!(refused, Err(DesktopError::UserHasControl)));
    }

    #[tokio::test]
    async fn a_desktop_that_is_not_running_takes_no_input() {
        let desktop = Desktop::new(Runner::new(None), Path::new("/"));
        assert!(matches!(
            desktop.input(Input::Move { x: 1, y: 1 }).await,
            Err(DesktopError::Unavailable(_))
        ));
        assert!(matches!(
            desktop.ensure(None).await,
            Err(DesktopError::Unavailable(_))
        ));
        assert!(desktop.unavailable().is_some());
        assert!(!desktop.info().running);
    }

    /// Control changes are reported, and repeating one changes nothing.
    #[tokio::test]
    async fn changes_of_hands_are_reported_once() {
        let desktop = Desktop::new(Runner::new(None), Path::new("/"));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        desktop.report_to(move |s| sink.lock().unwrap().push(s));
        desktop.control(ControlHolder::User).await.expect("control");
        desktop.control(ControlHolder::User).await.expect("control");
        assert_eq!(desktop.holder(), ControlHolder::User);
        assert!(matches!(
            desktop.input(Input::Move { x: 1, y: 1 }).await,
            Err(DesktopError::UserHasControl)
        ));
        desktop.control(ControlHolder::Agent).await.expect("control");
        let seen = seen.lock().unwrap().clone();
        assert_eq!(
            seen.iter()
                .map(|s| (s.running, s.control.clone()))
                .collect::<Vec<_>>(),
            [(false, ControlHolder::User), (false, ControlHolder::Agent)]
        );
        // Stopping a desktop that is not running reports nothing.
        desktop.stop("stopped").await;
    }
}
