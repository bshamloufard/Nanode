//! The screen tools' methods on the local socket (`docs/specs/p5-tools.md`):
//! `browser.*`, `screen.*` and `record.*`. Each call runs in a task of its
//! own, off the core's loop; the core only hands it over ([`serves`],
//! [`Tools::call`]).
//!
//! Every answer is `{text}` and, for a screenshot, `{image: {data,
//! mime_type, width, height}}` with `data` in base64. Nothing runs until a
//! tool asks: the desktop is started by [`Desktop::ensure`], the browser by
//! the first `browser.open`, `ffmpeg` per screenshot or recording.
//!
//! | `method` | `params` |
//! |---|---|
//! | `browser.open` | `url` |
//! | `browser.snapshot` | none |
//! | `browser.click` | `ref` |
//! | `browser.type` | `ref`, `text`, `clear?` (default true), `submit?` |
//! | `browser.press` | `key` (`Enter`, `Control+a`) |
//! | `browser.eval` | `expression` |
//! | `browser.screenshot` | `share?`, `title?` |
//! | `browser.close` | none |
//! | `screen.screenshot` | `share?`, `title?` |
//! | `screen.click` | `x`, `y`, `button?` (`left`, `middle`, `right`), `count?` |
//! | `screen.move` | `x`, `y` |
//! | `screen.drag` | `from_x`, `from_y`, `to_x`, `to_y` |
//! | `screen.type` | `text` |
//! | `screen.key` | `keys` (X key names joined by `+`: `Return`, `ctrl+a`) |
//! | `screen.scroll` | `x`, `y`, `dx?`, `dy?` (wheel steps; positive is right and down) |
//! | `record.start` | `title?` |
//! | `record.stop` | `title?` |
//! | `record.note` | none: what the next answer would add about a recording that reached its cap |
//!
//! While the user holds the desktop, every method that sends input (the
//! browser's included, as it acts on the screen the user is using) is
//! refused with `user_has_control`, before anything is started for it;
//! screenshots, snapshots and recording still work.
//!
//! A screenshot taken with `share: true` is also published as a screenshot
//! artifact (the image the agent was given, as it was given), so the user
//! sees it in the thread. Only during a run. If it cannot be shared, the
//! answer still carries the image and says why.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use nanode_proto::daemon::ArtifactBegin;
use nanode_proto::{ArtifactKind, ControlHolder, ErrorInfo, codes};
use serde_json::{Value, json};

use crate::browser::{Browser, BrowserConfig};
use crate::desktop::{Button, Desktop, DesktopError, Input, Screen};
use crate::publish::{Bytes as PublishBytes, ControlFn, RunFn, publish};
use crate::record::{Recorder, RecorderConfig};
use crate::screen::{self, MAX_SHOT};
use crate::settings::Settings;
use crate::socket::LocalReply;
use crate::users::Runner;

/// The code of a refusal while the user holds the desktop.
pub const USER_HAS_CONTROL: &str = "user_has_control";

/// The longest text `screen.type` takes.
const MAX_TYPED: usize = 10_000;

/// The most `screen.screenshot` calls at a time: each holds a PNG of up to
/// 32 MiB and its base64 in the daemon's memory.
const MAX_SHOTS: usize = 2;

/// How long sharing a screenshot (begin, upload, commit) may take.
const SHARE_WAIT: Duration = Duration::from_secs(60);
/// How long a screenshot waits for its turn before it is refused.
const SHOT_WAIT: Duration = Duration::from_secs(20);

/// How long [`Tools::show_screen`] waits for the browser's window to be
/// mapped once the browser answers.
const WINDOW_WAIT: Duration = Duration::from_secs(5);

/// Whether `method` is one of the screen tools'.
pub fn serves(method: &str) -> bool {
    method.starts_with("browser.") || method.starts_with("screen.") || method.starts_with("record.")
}

/// Whether the agent's tool `tool` is one of the screen tools (a
/// recording's note is not given with their results: they are the
/// daemon's own).
pub fn is_screen_tool(tool: &str) -> bool {
    tool.starts_with("browser_") || tool.starts_with("screen_") || tool == "record_screen"
}

/// The screen tools. Cheap to clone.
#[derive(Clone)]
pub struct Tools {
    inner: Arc<Inner>,
}

struct Inner {
    desktop: Desktop,
    runner: Runner,
    cwd: PathBuf,
    browser: Browser,
    recorder: Recorder,
    /// For publishing shared screenshots.
    control: ControlFn,
    open_run: RunFn,
    http: reqwest::Client,
    /// Turns for `screen.screenshot` ([`MAX_SHOTS`]).
    shots: tokio::sync::Semaphore,
    /// [`SHOT_WAIT`], in milliseconds; shorter in tests.
    shot_wait_ms: AtomicU64,
}

impl Tools {
    /// The tools for the agent run by `runner`, on `desktop`, asking the
    /// control plane through `control`; `open_run` says which run is open.
    pub fn new(
        desktop: Desktop,
        runner: Runner,
        settings: &Settings,
        control: ControlFn,
        open_run: RunFn,
    ) -> Self {
        let home = agent_home(&runner, settings);
        let cwd = settings.workspace.clone();
        // Beside the desktop's `desktop.pid`.
        let run_dir = crate::files::run_dir(&settings.home);
        Self::with(
            desktop,
            BrowserConfig {
                bin: settings.chromium_bin.clone(),
                runner: runner.clone(),
                home,
                cwd: cwd.clone(),
                pid_file: run_dir.join("browser.pid"),
            },
            RecorderConfig {
                runner,
                cwd,
                dir: run_dir.join("record"),
                pid_file: run_dir.join("recorder.pid"),
                max_duration: crate::record::MAX_DURATION,
                max_bytes: crate::record::MAX_BYTES,
                http: crate::capsule::transfer::client(),
            },
            control,
            open_run,
        )
    }

    /// The tools with every setting given. Ends a browser and a recorder
    /// an earlier daemon left running, and empties the recordings'
    /// directory.
    pub fn with(
        desktop: Desktop,
        browser: BrowserConfig,
        recorder: RecorderConfig,
        control: ControlFn,
        open_run: RunFn,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                desktop,
                runner: recorder.runner.clone(),
                cwd: recorder.cwd.clone(),
                browser: Browser::new(browser),
                http: recorder.http.clone(),
                recorder: Recorder::new(recorder, control.clone(), open_run.clone()),
                control,
                open_run,
                shots: tokio::sync::Semaphore::new(MAX_SHOTS),
                shot_wait_ms: AtomicU64::new(SHOT_WAIT.as_millis() as u64),
            }),
        }
    }

    /// Answers one call. The first answer after a recording reached its cap
    /// says so; `record.note` answers only that (the extension asks it after
    /// the tools the daemon does not answer).
    pub async fn call(&self, method: &str, params: &Value) -> LocalReply {
        let recorder = &self.inner.recorder;
        if method == "record.note" {
            return Ok(json!({ "text": recorder.take_note().unwrap_or_default() }));
        }
        let answer = self.answer(method, params).await;
        let Some(note) = recorder.take_note() else {
            return answer;
        };
        match answer {
            Ok(mut value) => {
                let text = value["text"].as_str().unwrap_or_default();
                value["text"] = json!(format!("{text}\n\nNote: {note}"));
                Ok(value)
            }
            Err(mut e) => {
                e.message = format!("{}\n\nNote: {note}", e.message);
                Err(e)
            }
        }
    }

    async fn answer(&self, method: &str, params: &Value) -> LocalReply {
        let inner = &self.inner;
        let text = |name: &str| params.get(name).and_then(Value::as_str);
        let required = |name: &str| {
            text(name).ok_or_else(|| ErrorInfo::new(codes::INVALID_REQUEST, format!("{name} is required")))
        };
        match method {
            "browser.open" => {
                self.agent_holds()?;
                let url = required("url")?;
                crate::browser::allowed_url(url)?;
                inner.browser.check_installed().await?;
                let screen = self.screen().await?;
                inner.browser.open(&screen, url).await
            }
            "browser.snapshot" => inner.browser.snapshot().await,
            "browser.click" => {
                self.agent_holds()?;
                inner.browser.click(required("ref")?).await
            }
            "browser.type" => {
                self.agent_holds()?;
                let clear = params.get("clear").and_then(Value::as_bool).unwrap_or(true);
                let submit = params.get("submit").and_then(Value::as_bool).unwrap_or(false);
                inner
                    .browser
                    .type_text(required("ref")?, required("text")?, clear, submit)
                    .await
            }
            "browser.press" => {
                self.agent_holds()?;
                inner.browser.press_key(required("key")?).await
            }
            "browser.eval" => {
                self.agent_holds()?;
                inner.browser.eval(required("expression")?).await
            }
            "browser.screenshot" => {
                let (png, width, height, notes) = inner.browser.screenshot(MAX_SHOT).await?;
                let mut said = format!("The browser's page as it shows now, {width}×{height} pixels.");
                for note in notes {
                    said.push_str("\nNote: ");
                    said.push_str(&note);
                }
                self.share(params, "Screenshot of the page", &png, &mut said)
                    .await;
                Ok(image(said, &png, width, height))
            }
            "browser.close" => {
                self.agent_holds()?;
                inner.browser.close().await
            }
            "screen.screenshot" => {
                let wait = Duration::from_millis(inner.shot_wait_ms.load(Ordering::Relaxed));
                let _turn = tokio::time::timeout(wait, inner.shots.acquire())
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .ok_or_else(|| {
                        ErrorInfo::new(
                            codes::RATE_LIMITED,
                            format!(
                                "{MAX_SHOTS} screenshots were already being taken for {} s; try again",
                                wait.as_secs()
                            ),
                        )
                    })?;
                let screen = self.screen().await?;
                let shot = screen::screenshot(&inner.runner, &inner.cwd, &screen)
                    .await
                    .map_err(|e| ErrorInfo::new(codes::DESKTOP_UNAVAILABLE, e))?;
                let said = if shot.scale > 1.0 {
                    format!(
                        "The screen, {}×{} pixels, shrunk from {}×{} (each pixel here is {:.3} on the display). \
                         Give the screen tools coordinates in this image; they are scaled for you.",
                        shot.width, shot.height, screen.width, screen.height, shot.scale
                    )
                } else {
                    format!(
                        "The screen, {}×{} pixels at full size (scale 1). Give the screen tools coordinates in \
                         this image.",
                        shot.width, shot.height
                    )
                };
                let mut said = said;
                self.share(params, "Screenshot", &shot.png, &mut said).await;
                Ok(image(said, &shot.png, shot.width, shot.height))
            }
            "screen.click" => {
                self.agent_holds()?;
                let screen = self.screen().await?;
                let (x, y) = point(&screen, params, "x", "y")?;
                let button = match text("button").unwrap_or("left") {
                    "left" => Button::Left,
                    "middle" => Button::Middle,
                    "right" => Button::Right,
                    other => {
                        return Err(ErrorInfo::new(
                            codes::INVALID_REQUEST,
                            format!("button {other:?} is not left, middle or right"),
                        ));
                    }
                };
                let count = params
                    .get("count")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    .clamp(1, 3) as u8;
                self.input(Input::Click { x, y, button, count }).await?;
                Ok(json!({"text": format!("Clicked at ({x}, {y}) on the display.")}))
            }
            "screen.move" => {
                self.agent_holds()?;
                let screen = self.screen().await?;
                let (x, y) = point(&screen, params, "x", "y")?;
                self.input(Input::Move { x, y }).await?;
                Ok(json!({"text": format!("Moved the pointer to ({x}, {y}) on the display.")}))
            }
            "screen.drag" => {
                self.agent_holds()?;
                let screen = self.screen().await?;
                let from = point(&screen, params, "from_x", "from_y")?;
                let to = point(&screen, params, "to_x", "to_y")?;
                self.input(Input::Drag {
                    from,
                    to,
                    button: Button::Left,
                })
                .await?;
                Ok(json!({"text": "Dragged."}))
            }
            "screen.type" => {
                self.agent_holds()?;
                let typed = required("text")?;
                if typed.chars().count() > MAX_TYPED {
                    return Err(ErrorInfo::new(
                        codes::INVALID_REQUEST,
                        format!("text is longer than {MAX_TYPED} characters"),
                    ));
                }
                self.screen().await?;
                self.input(Input::Type {
                    text: typed.to_owned(),
                })
                .await?;
                Ok(json!({"text": format!("Typed {} characters.", typed.chars().count())}))
            }
            "screen.key" => {
                self.agent_holds()?;
                let keys = required("keys")?;
                self.screen().await?;
                self.input(Input::Key {
                    keys: keys.to_owned(),
                })
                .await?;
                Ok(json!({"text": format!("Pressed {keys}.")}))
            }
            "screen.scroll" => {
                self.agent_holds()?;
                let screen = self.screen().await?;
                let (x, y) = point(&screen, params, "x", "y")?;
                let steps = |name: &str| {
                    params
                        .get(name)
                        .and_then(Value::as_i64)
                        .unwrap_or(0)
                        .clamp(-50, 50) as i32
                };
                let (dx, dy) = (steps("dx"), steps("dy"));
                self.input(Input::Scroll { x, y, dx, dy }).await?;
                Ok(json!({"text": format!("Scrolled {dx} right and {dy} down at ({x}, {y}).")}))
            }
            "record.start" => {
                // Before the desktop is started for it.
                inner.recorder.run()?;
                let screen = self.screen().await?;
                inner.recorder.start(&screen, text("title")).await
            }
            "record.stop" => inner.recorder.stop(text("title")).await,
            other => Err(ErrorInfo::new(
                codes::UNKNOWN_METHOD,
                format!("unknown method {other}"),
            )),
        }
    }

    /// With `share: true`, publishes `png` as a screenshot artifact titled
    /// `title` (or `default_title`) and says in `said` whether it was.
    async fn share(&self, params: &Value, default_title: &str, png: &[u8], said: &mut String) {
        if params.get("share").and_then(Value::as_bool) != Some(true) {
            return;
        }
        let inner = &self.inner;
        let title = params
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or(default_title);
        let result = if (inner.open_run)().is_none() {
            Err("no run is open: a screenshot is shared only during a run".to_owned())
        } else {
            let begin = ArtifactBegin {
                kind: ArtifactKind::Screenshot,
                title: title.to_owned(),
                mime: "image/png".to_owned(),
                bytes: png.len() as u64,
                duration_ms: None,
            };
            let deadline = std::time::Instant::now() + SHARE_WAIT;
            publish(
                &inner.control,
                &inner.http,
                begin,
                PublishBytes::Memory(png),
                deadline,
            )
            .await
        };
        match result {
            Ok(p) if p.confirmed => {
                tracing::info!(artifact_id = %p.artifact_id, "screenshot shared");
                said.push_str(&format!("\nShared with the user in the thread (artifact {}).", p.artifact_id));
            }
            Ok(p) => said.push_str(&format!(
                "\nThe screenshot was sent to the thread but no confirmation came: it may not show (artifact {}).",
                p.artifact_id
            )),
            Err(why) => {
                tracing::warn!(error = %why, "a screenshot could not be shared");
                said.push_str(&format!("\nNote: it was not shared with the user: {why}"));
            }
        }
    }

    /// The run ended, however it ended: a recording that was not stopped
    /// is discarded.
    pub async fn run_ended(&self) {
        self.inner.recorder.run_ended().await;
    }

    /// The harness stopped, the desktop is stopping or the daemon is
    /// exiting: the browser (its page remembered) and any recording end.
    pub async fn stop(&self) {
        let inner = &self.inner;
        tokio::join!(inner.recorder.run_ended(), inner.browser.put_away());
    }

    /// Someone opened the screen (a live view). A desktop with no window
    /// on it is the bare X root, black but for the pointer, which reads as
    /// a broken screen and leaves the user nothing to drive; so when the
    /// screen is bare the browser opens, on the page it showed before a
    /// pause ended it, or on a blank page. A screen with any window on it
    /// (the agent's own, say) is left as it is.
    pub async fn show_screen(&self) {
        let inner = &self.inner;
        let Some(screen) = inner.desktop.screen() else {
            return;
        };
        if inner.browser.is_open().await || !inner.desktop.is_bare().await {
            return;
        }
        if let Err(e) = inner.browser.show(&screen).await {
            tracing::warn!(error = %e, "the browser could not be opened for the screen's viewer");
            return;
        }
        // The browser answers before its window is mapped; a window opened
        // in between (by the agent, say) would lose the focus to it. So
        // this returns once the window is on the screen.
        let deadline = tokio::time::Instant::now() + WINDOW_WAIT;
        while inner.desktop.is_bare().await && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// For tests: the browser's process group and the recorder's process.
    #[cfg(test)]
    pub async fn processes(&self) -> (Option<i32>, Option<u32>) {
        (
            self.inner.browser.process_group().await,
            self.inner.recorder.pid().await,
        )
    }

    /// For tests: holds `n` screenshot turns.
    #[cfg(test)]
    pub async fn hold_shots(&self, n: u32) -> tokio::sync::SemaphorePermit<'_> {
        self.inner.shots.acquire_many(n).await.expect("open")
    }

    /// For tests: how long a screenshot waits for its turn.
    #[cfg(test)]
    pub fn set_shot_wait(&self, wait: Duration) {
        self.inner
            .shot_wait_ms
            .store(wait.as_millis() as u64, Ordering::Relaxed);
    }

    async fn screen(&self) -> Result<Screen, ErrorInfo> {
        self.inner.desktop.ensure(None).await.map_err(desktop_error)
    }

    async fn input(&self, input: Input) -> Result<(), ErrorInfo> {
        self.inner.desktop.input(input).await.map_err(desktop_error)
    }

    fn agent_holds(&self) -> Result<(), ErrorInfo> {
        if self.inner.desktop.holder() == ControlHolder::User {
            Err(desktop_error(DesktopError::UserHasControl))
        } else {
            Ok(())
        }
    }
}

/// Deletes the record of a process group made with
/// [`crate::harness::record_group`], if it still names `pgid`.
pub fn forget_group(path: &std::path::Path, pgid: i32) {
    let names_it = std::fs::read_to_string(path)
        .is_ok_and(|text| text.split_whitespace().next() == Some(pgid.to_string().as_str()));
    if names_it {
        let _ = std::fs::remove_file(path);
    }
}

fn desktop_error(e: DesktopError) -> ErrorInfo {
    let code = match e {
        DesktopError::Unavailable(_) => codes::DESKTOP_UNAVAILABLE,
        DesktopError::UserHasControl => USER_HAS_CONTROL,
        DesktopError::Failed(_) => codes::INTERNAL,
    };
    ErrorInfo::new(code, e.to_string())
}

/// A point given in screenshot coordinates, on the display.
fn point(screen: &Screen, params: &Value, x: &str, y: &str) -> Result<(i32, i32), ErrorInfo> {
    let number = |name: &str| {
        params
            .get(name)
            .and_then(Value::as_f64)
            .ok_or_else(|| ErrorInfo::new(codes::INVALID_REQUEST, format!("{name} is required (a number)")))
    };
    Ok(screen::to_display(screen, number(x)?, number(y)?))
}

fn image(text: String, png: &[u8], width: u32, height: u32) -> Value {
    json!({
        "text": text,
        "image": {
            "data": base64::engine::general_purpose::STANDARD.encode(png),
            "mime_type": "image/png",
            "width": width,
            "height": height,
        }
    })
}

/// The agent's home, as `HOME` is set for its processes.
fn agent_home(runner: &Runner, settings: &Settings) -> PathBuf {
    match runner.user() {
        Some(user) => user
            .home
            .clone()
            .unwrap_or_else(|| settings.fallback_agent_home()),
        None => std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map_or_else(|| settings.fallback_agent_home(), PathBuf::from),
    }
}

#[cfg(test)]
mod tests;
