//! `record_screen` (`docs/specs/p5-tools.md`): records the display to H.264
//! in MP4 (`yuv420p`, `+faststart`) with `ffmpeg`, as the agent user, and
//! publishes it as a video artifact: `artifact.begin`, a PUT of the bytes to
//! the signed URL, `artifact.commit` (daemon-protocol.md).
//!
//! The file is written in a directory root owns and the agent cannot write
//! (`$NANODE_HOME/run/record`, mode 0711), into a file the daemon creates
//! and gives to the agent user: the agent's `ffmpeg` can write it, nobody
//! can put a link in its place, and the daemon reads it only there.
//!
//! A recording is capped in length and size: `ffmpeg` stops itself at the
//! cap, and the recording is published at once; the next `stop` reports it.
//! It is stopped and discarded when the run ends without a `stop` (an
//! aborted turn included), when the harness stops, and when the daemon
//! exits; `ffmpeg` dies with the daemon besides.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nanode_proto::daemon::{ArtifactBegin, ArtifactBeginResult, ArtifactCommit, DaemonCall};
use nanode_proto::{ArtifactKind, ErrorInfo};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::desktop::Screen;
use crate::screen::{AGENT_PATH, fit};
use crate::users::Runner;

/// The longest recording.
pub const MAX_DURATION: Duration = Duration::from_secs(5 * 60);
/// The largest recording; under the contract's 512 MiB per artifact.
pub const MAX_BYTES: u64 = 256 * 1024 * 1024;
/// Frames per second.
const FRAME_RATE: u32 = 10;
/// The largest frame recorded; a larger display is scaled down.
const MAX_FRAME: (u32, u32) = (1280, 800);
/// A recording's media type, named in `artifact.begin` and sent with the
/// upload.
const MIME: &str = "video/mp4";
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

/// Sends a request to the control plane and gives its answer. The core
/// sends it with a key of its own and resends it across reconnects.
pub type ControlFn = Arc<dyn Fn(DaemonCall) -> oneshot::Receiver<Result<Value, ErrorInfo>> + Send + Sync>;

/// Where and as whom recordings are made.
#[derive(Clone)]
pub struct RecorderConfig {
    pub runner: Runner,
    /// `ffmpeg`'s working directory.
    pub cwd: PathBuf,
    /// Root's directory for recordings in progress.
    pub dir: PathBuf,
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
}

/// How a recording ended.
#[derive(Debug)]
struct Outcome {
    result: Result<Published, String>,
    /// It stopped at the cap, not when asked.
    at_cap: bool,
}

enum Ending {
    Publish(String),
    Discard,
}

struct Active {
    /// Taken by the first `stop` or discard.
    ending: Option<oneshot::Sender<Ending>>,
    done: oneshot::Receiver<Outcome>,
    #[cfg_attr(not(test), allow(dead_code))]
    pid: Option<u32>,
}

/// The recorder: at most one recording at a time.
pub struct Recorder {
    config: RecorderConfig,
    control: ControlFn,
    state: tokio::sync::Mutex<Option<Active>>,
    next: AtomicU64,
}

impl Recorder {
    pub fn new(config: RecorderConfig, control: ControlFn) -> Self {
        Self {
            config,
            control,
            state: tokio::sync::Mutex::new(None),
            next: AtomicU64::new(1),
        }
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
        let mut said = String::new();
        if let Some(active) = state.as_mut() {
            match active.done.try_recv() {
                // It ended at its cap: say so, and start the new one.
                Ok(outcome) => said = format!("{} ", describe(&outcome)),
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
        let active = match self.spawn(screen, &path, title).await {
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

    async fn spawn(&self, screen: &Screen, path: &Path, title: String) -> Result<Active, String> {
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
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| format!("starting ffmpeg: {e}"))?;
        let pid = child.id();
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err("ffmpeg's pipes are missing".to_owned());
        };
        let out_time_us = Arc::new(AtomicU64::new(0));
        tokio::spawn(read_progress(stdout, out_time_us.clone()));
        let errors = Arc::new(Mutex::new(String::new()));
        tokio::spawn(keep_errors(stderr, errors.clone()));
        // One that fails at once (no display, no encoder) says so now.
        if let Ok(Ok(status)) = tokio::time::timeout(Duration::from_millis(700), child.wait()).await {
            tokio::time::sleep(Duration::from_millis(50)).await;
            return Err(format!(
                "ffmpeg stopped at once ({status}): {}",
                lock(&errors).trim()
            ));
        }
        let (ending_tx, ending_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        let job = Job {
            child,
            stdin,
            path: path.to_owned(),
            started: Instant::now(),
            out_time_us,
            errors,
            title,
            config: config.clone(),
            control: self.control.clone(),
        };
        tokio::spawn(async move {
            let outcome = job.run(ending_rx).await;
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

/// One recording from `ffmpeg`'s start to its publication or discard.
struct Job {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    path: PathBuf,
    started: Instant,
    out_time_us: Arc<AtomicU64>,
    errors: Arc<Mutex<String>>,
    title: String,
    config: RecorderConfig,
    control: ControlFn,
}

impl Job {
    async fn run(mut self, ending: oneshot::Receiver<Ending>) -> Outcome {
        let (title, at_cap) = tokio::select! {
            status = self.child.wait() => {
                // It stopped by itself: at the cap, or it failed.
                let ok = status.as_ref().is_ok_and(std::process::ExitStatus::success);
                if !ok {
                    let why = format!("the recorder stopped ({}): {}", describe_status(&status), lock(&self.errors).trim());
                    self.remove();
                    return Outcome { result: Err(why), at_cap: false };
                }
                (self.title.clone(), true)
            }
            asked = ending => match asked {
                Ok(Ending::Publish(title)) => {
                    if let Err(why) = self.finish().await {
                        self.remove();
                        return Outcome { result: Err(why), at_cap: false };
                    }
                    (if title.is_empty() { self.title.clone() } else { title }, false)
                }
                Ok(Ending::Discard) | Err(_) => {
                    let _ = self.child.start_kill();
                    let _ = self.child.wait().await;
                    self.remove();
                    tracing::info!("recording discarded");
                    return Outcome { result: Err("the recording was discarded".to_owned()), at_cap: false };
                }
            }
        };
        let result = self.publish(&title).await;
        self.remove();
        match &result {
            Ok(p) => tracing::info!(artifact_id = %p.artifact_id, bytes = p.bytes, "recording published"),
            Err(e) => tracing::warn!(error = %e, "a recording could not be published"),
        }
        Outcome { result, at_cap }
    }

    /// Asks `ffmpeg` to stop (`q`), which writes the index and moves it to
    /// the front; an interrupt if it does not, then a kill.
    async fn finish(&mut self) -> Result<(), String> {
        let _ = self.stdin.write_all(b"q").await;
        let _ = self.stdin.flush().await;
        if let Ok(status) = tokio::time::timeout(Duration::from_secs(10), self.child.wait()).await {
            return status.map(drop).map_err(|e| e.to_string());
        }
        if let Some(pid) = self.child.id().and_then(|p| i32::try_from(p).ok()) {
            let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGINT);
        }
        if let Ok(status) = tokio::time::timeout(Duration::from_secs(10), self.child.wait()).await {
            return status.map(drop).map_err(|e| e.to_string());
        }
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
        Err("the recorder did not stop when asked and was killed; nothing was published".to_owned())
    }

    async fn publish(&self, title: &str) -> Result<Published, String> {
        let meta =
            std::fs::symlink_metadata(&self.path).map_err(|e| format!("the recording is missing: {e}"))?;
        if !meta.file_type().is_file() {
            return Err("the recording is not a regular file".to_owned());
        }
        let bytes = meta.len();
        if bytes == 0 {
            return Err("the recording is empty".to_owned());
        }
        if bytes > self.config.max_bytes + self.config.max_bytes / 8 {
            return Err(format!("the recording is {bytes} bytes, over its cap"));
        }
        let measured = self.out_time_us.load(Ordering::Relaxed) / 1000;
        let duration_ms = if measured > 0 {
            measured
        } else {
            self.started.elapsed().as_millis() as u64
        };
        let begin = ArtifactBegin {
            kind: ArtifactKind::Video,
            title: title.to_owned(),
            mime: MIME.to_owned(),
            bytes,
            duration_ms: Some(duration_ms),
        };
        // The upload sends the media type the begin named: it is signed into
        // the upload URL.
        let mime = begin.mime.clone();
        let begun: ArtifactBeginResult =
            serde_json::from_value(self.ask(DaemonCall::ArtifactBegin(begin)).await?)
                .map_err(|e| format!("a malformed artifact.begin result: {e}"))?;
        crate::capsule::transfer::upload_as(
            &self.config.http,
            begun.put_url.expose(),
            &self.path,
            bytes,
            Some(&mime),
        )
        .await?;
        self.ask(DaemonCall::ArtifactCommit(ArtifactCommit {
            artifact_id: begun.artifact_id,
        }))
        .await?;
        Ok(Published {
            artifact_id: begun.artifact_id,
            duration_ms,
            bytes,
        })
    }

    async fn ask(&self, call: DaemonCall) -> Result<Value, String> {
        let method = call.tag().to_owned();
        let answer = (self.control)(call);
        match tokio::time::timeout(Duration::from_secs(120), answer).await {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(e))) => Err(format!("{method} failed: {}: {}", e.code, e.message)),
            Ok(Err(_)) => Err(format!("{method} got no answer: the daemon is stopping")),
            Err(_) => Err(format!("{method} got no answer in time")),
        }
    }

    fn remove(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// What the agent is told about a recording that ended.
fn describe(outcome: &Outcome) -> String {
    let cap = if outcome.at_cap {
        "The recording reached its cap (length or size) and was stopped there. "
    } else {
        ""
    };
    match &outcome.result {
        Ok(p) => format!(
            "{cap}Published the recording ({:.1} s, {} bytes) as artifact {}.",
            p.duration_ms as f64 / 1000.0,
            p.bytes,
            p.artifact_id
        ),
        Err(e) => format!("{cap}The recording was not published: {e}"),
    }
}

fn describe_status(status: &std::io::Result<std::process::ExitStatus>) -> String {
    match status {
        Ok(s) => s.to_string(),
        Err(e) => e.to_string(),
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

fn lock(m: &Mutex<String>) -> std::sync::MutexGuard<'_, String> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Reads `ffmpeg -progress` lines and keeps the last `out_time_us`.
async fn read_progress(from: tokio::process::ChildStdout, out_time_us: Arc<AtomicU64>) {
    let mut lines = BufReader::new(from.take(64 * 1024 * 1024)).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if let Some(us) = line
            .strip_prefix("out_time_us=")
            .and_then(|v| v.trim().parse::<u64>().ok())
        {
            out_time_us.store(us, Ordering::Relaxed);
        }
    }
}

/// Keeps the first 4 KiB `ffmpeg` says on standard error, and drains the
/// rest.
async fn keep_errors(mut from: tokio::process::ChildStderr, errors: Arc<Mutex<String>>) {
    let mut buf = [0u8; 4096];
    loop {
        match from.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                let mut errors = lock(&errors);
                if errors.len() < 4096 {
                    errors.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
            }
        }
    }
}
