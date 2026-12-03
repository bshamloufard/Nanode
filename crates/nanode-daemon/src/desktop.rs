//! The desktop: a virtual display, a window manager and a VNC server with a
//! web port, started on demand as the agent user
//! (`docs/specs/p5-desktop.md`, daemon-protocol.md `desktop.*`).
//!
//! # The seam
//!
//! This file was written first, as the meeting point of two pieces built at
//! the same time. The screen tools (`browser`, `screen`, `record`) reach the
//! desktop only through three functions of [`Desktop`], whose signatures
//! are fixed:
//!
//! - [`Desktop::ensure`]: start the desktop if it is not running, and say
//!   which display it is;
//! - [`Desktop::holder`]: who holds the mouse and keyboard;
//! - [`Desktop::input`]: send input as the agent, refused while the user
//!   holds control.
//!
//! What is here now is the least that lets the tools be built and tested:
//! a desktop that is *attached* to a display something else started
//! ([`Desktop::attached`]), with input sent by `xdotool`. Starting and
//! stopping the real thing, the VNC server, control hand-over and
//! `desktop.state` are the desktop implementer's, who may rewrite
//! everything below the three signatures.

// Nothing calls this until the two pieces land.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use nanode_proto::ControlHolder;

use crate::users::Runner;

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

/// The desktop of this machine. Cheap to clone; all clones are one desktop.
#[derive(Clone)]
pub struct Desktop {
    inner: Arc<Inner>,
}

struct Inner {
    runner: Runner,
    cwd: PathBuf,
    state: Mutex<State>,
}

struct State {
    screen: Option<Screen>,
    holder: ControlHolder,
}

impl Desktop {
    /// A desktop that is not running. Children run as `runner`'s user, from
    /// `cwd`.
    pub fn new(runner: Runner, cwd: &Path) -> Self {
        Self {
            inner: Arc::new(Inner {
                runner,
                cwd: cwd.to_owned(),
                state: Mutex::new(State {
                    screen: None,
                    holder: ControlHolder::Agent,
                }),
            }),
        }
    }

    /// A desktop on a display something else started. For the tools' tests.
    pub fn attached(runner: Runner, cwd: &Path, screen: Screen) -> Self {
        let desktop = Self::new(runner, cwd);
        desktop.state().screen = Some(screen);
        desktop
    }

    /// Start the desktop if it is not running and return its screen.
    /// Repeating it starts nothing more. `size` is used only by the call
    /// that starts it.
    pub async fn ensure(&self, _size: Option<(u32, u32)>) -> Result<Screen, DesktopError> {
        match self.state().screen.clone() {
            Some(screen) => Ok(screen),
            None => Err(DesktopError::Unavailable(
                "this daemon cannot start a desktop yet".to_owned(),
            )),
        }
    }

    /// Who holds the mouse and keyboard.
    pub fn holder(&self) -> ControlHolder {
        self.state().holder.clone()
    }

    /// For tests: hand control over.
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
            state.screen.clone()
        };
        let Some(screen) = screen else {
            return Err(DesktopError::Unavailable("the desktop is not running".to_owned()));
        };
        let mut cmd = self.inner.runner.command("xdotool", &self.inner.cwd);
        cmd.env("DISPLAY", &screen.display)
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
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

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
    }
}
