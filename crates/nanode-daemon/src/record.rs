//! `record_screen` (`docs/specs/p5-tools.md`): records the display to H.264
//! in MP4 (`yuv420p`, `+faststart`) with `ffmpeg`, as the agent user, and
//! publishes it as a video artifact ([`crate::publish`]) within
//! [`PUBLISH_WAIT`]; a commit that gets no answer by then is reported as one
//! that may have been published.
//!
//! The file is written in a directory root owns and the agent cannot write
//! (`$NANODE_HOME/run/record`, mode 0711), into a file the daemon creates
//! and gives to the agent user: the agent's `ffmpeg` can write it, nobody
//! can put a link in its place, and the daemon reads it only there. The
//! agent can still write the file, so before `artifact.begin` the daemon
//! takes it back and checks, without decoding, that it is an MP4 with its
//! index ([`check_mp4`]); `ffmpeg` must also have ended cleanly.
//!
//! A recording belongs to the run open when it started, and none starts
//! outside a run. It is capped in length and size: `ffmpeg` stops itself at
//! the cap, and the recording is published at once if its run is still
//! open (discarded if not); the next answer of any tool in the run says so,
//! once, and the next `stop` gives its artifact. It is stopped and
//! discarded when the run ends without a `stop` (however it ends), when the
//! harness stops, and when the daemon exits; `ffmpeg` dies with the daemon
//! besides.

mod job;
mod mp4;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nanode_proto::ErrorInfo;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use uuid::Uuid;

use self::job::{Ending, Job, Outcome, describe, keep_errors, read_progress};
use crate::desktop::Screen;
use crate::process::Running;
use crate::publish::{ControlFn, RunFn};
use crate::screen::{AGENT_PATH, fit};
use crate::sync::lock;
use crate::users::Runner;

/// How long a publish (`artifact.begin`, the upload, `artifact.commit`) may
/// take in all, across reconnects; under the upload URL's 15 minutes.
pub const PUBLISH_WAIT: Duration = Duration::from_secs(10 * 60);
/// The longest recording.
pub const MAX_DURATION: Duration = Duration::from_secs(5 * 60);
/// The largest recording; under the contract's 512 MiB per artifact.
pub const MAX_BYTES: u64 = 256 * 1024 * 1024;
/// Frames per second.
const FRAME_RATE: u32 = 10;
/// The largest frame recorded; a larger display is scaled down.
const MAX_FRAME: (u32, u32) = (1280, 800);
/// The title when the agent gives none.
const DEFAULT_TITLE: &str = "Screen recording";
/// The longest title kept.
const MAX_TITLE: usize = 200;

/// Error codes of the recorder's answers on the local socket.
pub mod code {
    pub const INVALID_REQUEST: &str = nanode_proto::codes::INVALID_REQUEST;
    /// The recorder could not run.
    pub const RECORDER_UNAVAILABLE: &str = "recorder_unavailable";
    /// The recording could not be published.
    pub const PUBLISH_FAILED: &str = "publish_failed";
}

/// Where and as whom recordings are made.
#[derive(Clone)]
pub struct RecorderConfig {
    pub runner: Runner,
    /// `ffmpeg`'s working directory.
    pub cwd: PathBuf,
    /// Root's directory for recordings in progress.
    pub dir: PathBuf,
    /// Root's record of the recorder's process group (`run/recorder.pid`),
    /// for a later daemon to end it if this one dies first.
    pub pid_file: PathBuf,
    pub max_duration: Duration,
    pub max_bytes: u64,
    pub http: reqwest::Client,
}

/// A published recording.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Published {
    pub artifact_id: Uuid,
    pub duration_ms: u64,
    pub bytes: u64,
    /// The commit was answered. If not, it may or may not have been made.
    pub confirmed: bool,
}

struct Active {
    /// Taken by the first `stop` or discard.
    ending: Option<oneshot::Sender<Ending>>,
    done: oneshot::Receiver<Outcome>,
    #[cfg_attr(not(test), allow(dead_code))]
    pid: Option<u32>,
}

/// Whether a recording can be made on this machine: `ffmpeg` is installed
/// (`hello` lists `record` when this and the desktop are).
pub fn can_record() -> bool {
    crate::desktop::find_program("ffmpeg").is_some()
}

/// The recorder: at most one recording at a time.
pub struct Recorder {
    config: RecorderConfig,
    control: ControlFn,
    open_run: RunFn,
    state: tokio::sync::Mutex<Option<Active>>,
    next: AtomicU64,
    /// What the next tool answer of the run says about a recording that
    /// reached its cap, until one says it.
    note: Arc<Mutex<Option<String>>>,
}

impl Recorder {
    /// The recorder; ends a recorder an earlier daemon left running, and
    /// removes the files of its recordings.
    pub fn new(config: RecorderConfig, control: ControlFn, open_run: RunFn) -> Self {
        if crate::process::table::end_recorded_group(&config.pid_file) {
            tracing::warn!("ended the recorder a previous daemon left running");
        }
        // Only the daemon writes entries here (root's 0711 directory).
        if let Ok(entries) = std::fs::read_dir(&config.dir) {
            for entry in entries.flatten() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Self {
            config,
            control,
            open_run,
            state: tokio::sync::Mutex::new(None),
            next: AtomicU64::new(1),
            note: Arc::default(),
        }
    }

    /// The note on a recording that reached its cap, once.
    pub fn take_note(&self) -> Option<String> {
        lock(&self.note).take()
    }

    /// Whether a note waits for the next answer, without taking it. A
    /// recording that reaches its cap is committed before the note is made.
    #[cfg(test)]
    pub fn has_note(&self) -> bool {
        lock(&self.note).is_some()
    }

    /// The run ended: its recording is discarded, and a note it did not
    /// hear is dropped.
    pub async fn run_ended(&self) {
        self.discard().await;
        self.take_note();
    }

    /// The open run, or the refusal of a `start` outside one.
    pub fn run(&self) -> Result<Uuid, ErrorInfo> {
        (self.open_run)().ok_or_else(|| {
            ErrorInfo::new(
                code::INVALID_REQUEST,
                "no run is open: the screen is recorded only during a run",
            )
        })
    }

    /// The recorder's process id while it runs.
    #[cfg(test)]
    pub async fn pid(&self) -> Option<u32> {
        let state = self.state.lock().await;
        state.as_ref().and_then(|a| a.pid)
    }

    /// `record_screen {action: start, title?}`.
    pub async fn start(&self, screen: &Screen, title: Option<&str>) -> Result<Value, ErrorInfo> {
        let mut state = self.state.lock().await;
        // Under the lock the run's end takes to discard: a start that passes
        // here is discarded by that end.
        let run = self.run()?;
        let mut said = String::new();
        if let Some(active) = state.as_mut() {
            match active.done.try_recv() {
                // It ended at its cap: say so, and start the new one.
                Ok(outcome) => {
                    self.take_note();
                    said = format!("{} ", describe(&outcome));
                }
                Err(oneshot::error::TryRecvError::Closed) => {}
                Err(oneshot::error::TryRecvError::Empty) => {
                    return Err(ErrorInfo::new(
                        code::INVALID_REQUEST,
                        "a recording is already running; stop it first",
                    ));
                }
            }
            *state = None;
        }
        let title = clean_title(title);
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let path = self
            .prepare(n)
            .map_err(|e| ErrorInfo::new(code::RECORDER_UNAVAILABLE, e))?;
        let active = match self.spawn(screen, &path, title, run).await {
            Ok(active) => active,
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                return Err(ErrorInfo::new(code::RECORDER_UNAVAILABLE, e));
            }
        };
        *state = Some(active);
        said.push_str(&format!(
            "Recording the screen ({FRAME_RATE} frames per second, at most {} s and {} MiB). Call \
             record_screen with action stop to publish it.",
            self.config.max_duration.as_secs(),
            self.config.max_bytes / (1024 * 1024)
        ));
        Ok(json!({ "text": said }))
    }

    /// `record_screen {action: stop, title?}`: stops the recording,
    /// publishes it, and answers its artifact id.
    pub async fn stop(&self, title: Option<&str>) -> Result<Value, ErrorInfo> {
        let mut state = self.state.lock().await;
        let Some(mut active) = state.take() else {
            return Err(ErrorInfo::new(
                code::INVALID_REQUEST,
                "no recording is running; call record_screen with action start first",
            ));
        };
        if let Some(ending) = active.ending.take() {
            let title = title.map(|t| clean_title(Some(t)));
            let _ = ending.send(Ending::Publish(title.unwrap_or_default()));
        }
        let outcome = (&mut active.done).await.unwrap_or_else(|_| Outcome {
            result: Err("the recorder ended without an answer".to_owned()),
            at_cap: false,
        });
        self.take_note();
        match &outcome.result {
            Ok(published) => Ok(json!({
                "text": describe(&outcome),
                "artifact_id": published.artifact_id,
                "duration_ms": published.duration_ms,
                "bytes": published.bytes,
            })),
            Err(_) => Err(ErrorInfo::new(code::PUBLISH_FAILED, describe(&outcome))),
        }
    }

    /// Stops and discards a running recording, if there is one. One that
    /// already ended at its cap was published and stays so.
    pub async fn discard(&self) {
        let mut state = self.state.lock().await;
        let Some(mut active) = state.take() else {
            return;
        };
        if let Some(ending) = active.ending.take() {
            let _ = ending.send(Ending::Discard);
        }
        if tokio::time::timeout(Duration::from_secs(15), &mut active.done)
            .await
            .is_err()
        {
            tracing::warn!("the recorder did not end in time");
        }
    }

    /// The file for recording `n`, created empty and given to the agent.
    fn prepare(&self, n: u64) -> Result<PathBuf, String> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
        let dir = &self.config.dir;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o711)
            .create(dir)
            .map_err(|e| format!("creating {}: {e}", dir.display()))?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o711))
            .map_err(|e| format!("setting the mode of {}: {e}", dir.display()))?;
        let path = dir.join(format!("recording-{}-{n}.mp4", std::process::id()));
        let _ = std::fs::remove_file(&path);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("creating {}: {e}", path.display()))?;
        self.config.runner.give(&path).map_err(|e| format!("{e:#}"))?;
        Ok(path)
    }

    async fn spawn(&self, screen: &Screen, path: &Path, title: String, run: Uuid) -> Result<Active, String> {
        let config = &self.config;
        let (w, h, _) = fit(screen.width, screen.height, MAX_FRAME);
        // yuv420p wants even sizes.
        let (w, h) = ((w & !1).max(2), (h & !1).max(2));
        let mut cmd = config.runner.command("ffmpeg", &config.cwd);
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostats",
            "-progress",
            "pipe:1",
        ])
        .args(["-f", "x11grab", "-framerate", &FRAME_RATE.to_string()])
        .args(["-video_size", &format!("{}x{}", screen.width, screen.height)])
        .args(["-draw_mouse", "1", "-i", &screen.display])
        .args(["-t", &format!("{:.3}", config.max_duration.as_secs_f64())])
        .args(["-fs", &config.max_bytes.to_string()])
        .args(["-vf", &format!("scale={w}:{h}")])
        .args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "28"])
        .args(["-pix_fmt", "yuv420p", "-movflags", "+faststart", "-y"])
        .arg(path)
        .env("PATH", AGENT_PATH)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let mut ffmpeg = Running::start(&mut cmd).map_err(|e| format!("starting ffmpeg: {e}"))?;
        let pid = ffmpeg.child.id();
        let pgid = pid.and_then(|p| i32::try_from(p).ok());
        if let Some(pgid) = pgid
            && let Err(e) = crate::process::table::record_group(&config.pid_file, pgid)
        {
            tracing::warn!(error = %e, "cannot record the recorder's process group");
        }
        let forget = || {
            if let Some(pgid) = pgid {
                crate::process::table::forget_group(&config.pid_file, pgid);
            }
        };
        let (Some(stdin), Some(stdout), Some(stderr)) = (
            ffmpeg.child.stdin.take(),
            ffmpeg.child.stdout.take(),
            ffmpeg.child.stderr.take(),
        ) else {
            forget();
            return Err("ffmpeg's pipes are missing".to_owned());
        };
        let out_time_us = Arc::new(AtomicU64::new(0));
        tokio::spawn(read_progress(stdout, out_time_us.clone()));
        let errors = Arc::new(Mutex::new(String::new()));
        tokio::spawn(keep_errors(stderr, errors.clone()));
        // One that fails at once (no display, no encoder) says so now.
        if let Ok(Ok(status)) = tokio::time::timeout(Duration::from_millis(700), ffmpeg.wait()).await {
            forget();
            tokio::time::sleep(Duration::from_millis(50)).await;
            return Err(format!(
                "ffmpeg stopped at once ({status}): {}",
                lock(&errors).trim()
            ));
        }
        let (ending_tx, ending_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        let job = Job {
            ffmpeg,
            stdin,
            path: path.to_owned(),
            started: Instant::now(),
            out_time_us,
            errors,
            title,
            run,
            open_run: self.open_run.clone(),
            note: self.note.clone(),
            config: config.clone(),
            control: self.control.clone(),
        };
        let pid_file = config.pid_file.clone();
        tokio::spawn(async move {
            let outcome = job.run(ending_rx).await;
            // `ffmpeg` has ended by now, whichever way.
            if let Some(pgid) = pgid {
                crate::process::table::forget_group(&pid_file, pgid);
            }
            let _ = done_tx.send(outcome);
        });
        tracing::info!(?pid, display = %screen.display, "recording started");
        Ok(Active {
            ending: Some(ending_tx),
            done: done_rx,
            pid,
        })
    }
}

fn clean_title(title: Option<&str>) -> String {
    let title = title
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or(DEFAULT_TITLE);
    title
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TITLE)
        .collect()
}
