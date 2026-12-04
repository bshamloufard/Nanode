//! `record_screen` (`docs/specs/p5-tools.md`): records the display to H.264
//! in MP4 (`yuv420p`, `+faststart`) with `ffmpeg`, as the agent user, and
//! publishes it as a video artifact: `artifact.begin`, a PUT of the bytes to
//! the signed URL, `artifact.commit` (daemon-protocol.md). The three share
//! one deadline ([`PUBLISH_WAIT`]), across reconnects; a commit that gets no
//! answer by then is reported as one that may have been published.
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
/// sends it with a key of its own and resends it across reconnects until
/// the deadline given; then it drops the reply unanswered.
pub type ControlFn =
    Arc<dyn Fn(DaemonCall, Instant) -> oneshot::Receiver<Result<Value, ErrorInfo>> + Send + Sync>;

/// The run (turn) open now, if any, as the core last published it. The
/// local socket answers any agent process at any time; a recording belongs
/// to a run.
pub type RunFn = Arc<dyn Fn() -> Option<Uuid> + Send + Sync>;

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

/// Why a request to the control plane has no result.
enum NoResult {
    /// The control plane answered with an error.
    Refused(String),
    /// No answer came by the deadline, or the daemon is stopping: the
    /// request may have been carried out.
    Unknown(String),
}

impl From<NoResult> for String {
    fn from(why: NoResult) -> Self {
        match why {
            NoResult::Refused(why) | NoResult::Unknown(why) => why,
        }
    }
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
        if crate::harness::end_recorded_group(&config.pid_file) {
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
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| format!("starting ffmpeg: {e}"))?;
        let pid = child.id();
        let pgid = pid.and_then(|p| i32::try_from(p).ok());
        if let Some(pgid) = pgid
            && let Err(e) = crate::harness::record_group(&config.pid_file, pgid)
        {
            tracing::warn!(error = %e, "cannot record the recorder's process group");
        }
        let forget = || {
            if let Some(pgid) = pgid {
                crate::tools::forget_group(&config.pid_file, pgid);
            }
        };
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            forget();
            return Err("ffmpeg's pipes are missing".to_owned());
        };
        let out_time_us = Arc::new(AtomicU64::new(0));
        tokio::spawn(read_progress(stdout, out_time_us.clone()));
        let errors = Arc::new(Mutex::new(String::new()));
        tokio::spawn(keep_errors(stderr, errors.clone()));
        // One that fails at once (no display, no encoder) says so now.
        if let Ok(Ok(status)) = tokio::time::timeout(Duration::from_millis(700), child.wait()).await {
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
            child,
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
                crate::tools::forget_group(&pid_file, pgid);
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

/// One recording from `ffmpeg`'s start to its publication or discard.
struct Job {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    path: PathBuf,
    started: Instant,
    out_time_us: Arc<AtomicU64>,
    errors: Arc<Mutex<String>>,
    title: String,
    /// The run it belongs to.
    run: Uuid,
    open_run: RunFn,
    note: Arc<Mutex<Option<String>>>,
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
                // Its run ended before the run's end could discard it.
                if (self.open_run)() != Some(self.run) {
                    self.remove();
                    tracing::info!("a recording that reached its cap after its run ended was discarded");
                    let why = "it reached its cap after its run ended and was discarded".to_owned();
                    return Outcome { result: Err(why), at_cap: true };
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
        let outcome = Outcome { result, at_cap };
        // The agent hears of it in the next answer of its run, whatever tool.
        if at_cap && (self.open_run)() == Some(self.run) {
            *lock(&self.note) = Some(format!(
                "{} Call record_screen with action start to record again.",
                describe(&outcome)
            ));
        }
        outcome
    }

    /// Asks `ffmpeg` to stop (`q`), which writes the index and moves it to
    /// the front; an interrupt if it does not, then a kill.
    async fn finish(&mut self) -> Result<(), String> {
        let _ = self.stdin.write_all(b"q").await;
        let _ = self.stdin.flush().await;
        if let Ok(status) = tokio::time::timeout(Duration::from_secs(10), self.child.wait()).await {
            return self.stopped(status, false);
        }
        if let Some(pid) = self.child.id().and_then(|p| i32::try_from(p).ok()) {
            let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGINT);
        }
        if let Ok(status) = tokio::time::timeout(Duration::from_secs(10), self.child.wait()).await {
            return self.stopped(status, true);
        }
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
        Err("the recorder did not stop when asked and was killed; nothing was published".to_owned())
    }

    /// Whether `ffmpeg` ended cleanly when asked to stop.
    fn stopped(
        &self,
        status: std::io::Result<std::process::ExitStatus>,
        interrupted: bool,
    ) -> Result<(), String> {
        match status {
            Ok(status) if stopped_cleanly(status, interrupted) => Ok(()),
            status => Err(format!(
                "the recorder failed as it stopped ({}): {}",
                describe_status(&status),
                lock(&self.errors).trim()
            )),
        }
    }

    async fn publish(&self, title: &str) -> Result<Published, String> {
        let meta =
            std::fs::symlink_metadata(&self.path).map_err(|e| format!("the recording is missing: {e}"))?;
        if !meta.file_type().is_file() {
            return Err("the recording is not a regular file".to_owned());
        }
        // Root's again, so the agent's processes can no longer open it (one
        // that has it open already still can write it).
        if self.config.runner.user().is_some() {
            std::os::unix::fs::lchown(
                &self.path,
                Some(nix::unistd::Uid::effective().as_raw()),
                Some(nix::unistd::Gid::effective().as_raw()),
            )
            .map_err(|e| format!("taking the recording back: {e}"))?;
        }
        // Whatever ffmpeg said, the file is the agent's to write: only an MP4
        // with its index is published.
        let bytes = check_mp4(&self.path)?;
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
        // One deadline for the whole publish; the core keeps the requests
        // across reconnects until then.
        let deadline = Instant::now() + PUBLISH_WAIT;
        // The upload sends the media type the begin named: it is signed into
        // the upload URL.
        let mime = begin.mime.clone();
        let begun: ArtifactBeginResult =
            serde_json::from_value(self.ask(DaemonCall::ArtifactBegin(begin), deadline).await?)
                .map_err(|e| format!("a malformed artifact.begin result: {e}"))?;
        tokio::time::timeout_at(
            deadline.into(),
            crate::capsule::transfer::upload_as(
                &self.config.http,
                begun.put_url.expose(),
                &self.path,
                bytes,
                Some(&mime),
            ),
        )
        .await
        .map_err(|_| "the upload did not finish in time".to_owned())??;
        let commit = DaemonCall::ArtifactCommit(ArtifactCommit {
            artifact_id: begun.artifact_id,
        });
        let confirmed = match self.ask(commit, deadline).await {
            Ok(_) => true,
            Err(NoResult::Unknown(why)) => {
                tracing::warn!(artifact_id = %begun.artifact_id, %why, "a recording's commit got no answer");
                false
            }
            Err(NoResult::Refused(why)) => return Err(why),
        };
        Ok(Published {
            artifact_id: begun.artifact_id,
            duration_ms,
            bytes,
            confirmed,
        })
    }

    async fn ask(&self, call: DaemonCall, deadline: Instant) -> Result<Value, NoResult> {
        let method = call.tag().to_owned();
        let answer = (self.control)(call, deadline);
        match tokio::time::timeout_at(deadline.into(), answer).await {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(e))) => Err(NoResult::Refused(format!(
                "{method} failed: {}: {}",
                e.code, e.message
            ))),
            Ok(Err(_)) | Err(_) => Err(NoResult::Unknown(format!("{method} got no answer in time"))),
        }
    }

    fn remove(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Whether an exit of `ffmpeg` asked to stop is a clean one: 0, or 255
/// after an interrupt (how it ends on `SIGINT` once the file is finished).
fn stopped_cleanly(status: std::process::ExitStatus, interrupted: bool) -> bool {
    status.success() || (interrupted && status.code() == Some(255))
}

/// The most top-level boxes an MP4 is read for.
const MAX_BOXES: usize = 10_000;

/// Checks, without decoding, that `path` holds an MP4 with its index: a
/// run of top-level boxes whose sizes add up to the file's length, an
/// `ftyp` box first and a `moov` box among them. Returns its length.
pub fn check_mp4(path: &Path) -> Result<u64, String> {
    use std::io::{Read, Seek, SeekFrom};
    let unreadable = |e: std::io::Error| format!("the recording cannot be read: {e}");
    let not_mp4 = |why: String| format!("the recording is not an MP4 with its index: {why}");
    let mut file = std::fs::File::open(path).map_err(unreadable)?;
    let len = file.metadata().map_err(unreadable)?.len();
    if len == 0 {
        return Err("the recording is empty".to_owned());
    }
    let (mut at, mut boxes, mut moov) = (0u64, 0usize, false);
    while at < len {
        boxes += 1;
        if boxes > MAX_BOXES {
            return Err(not_mp4(format!("more than {MAX_BOXES} boxes")));
        }
        if len - at < 8 {
            return Err(not_mp4(format!("a box header cut short at byte {at}")));
        }
        let mut head = [0u8; 16];
        file.seek(SeekFrom::Start(at))
            .and_then(|_| file.read_exact(&mut head[..8]))
            .map_err(unreadable)?;
        let kind = [head[4], head[5], head[6], head[7]];
        if !kind.iter().all(|b| b.is_ascii_alphanumeric() || *b == b' ') {
            return Err(not_mp4(format!("no box type at byte {at}")));
        }
        let size = match u32::from_be_bytes([head[0], head[1], head[2], head[3]]) {
            // The last box, to the end of the file.
            0 => len - at,
            1 => {
                if len - at < 16 {
                    return Err(not_mp4(format!("a box header cut short at byte {at}")));
                }
                file.read_exact(&mut head[8..16]).map_err(unreadable)?;
                let mut large = [0u8; 8];
                large.copy_from_slice(&head[8..16]);
                match u64::from_be_bytes(large) {
                    size if size < 16 => {
                        return Err(not_mp4(format!("a box of {size} bytes at byte {at}")));
                    }
                    size => size,
                }
            }
            n if n < 8 => return Err(not_mp4(format!("a box of {n} bytes at byte {at}"))),
            n => u64::from(n),
        };
        if size > len - at {
            return Err(not_mp4(format!(
                "the box at byte {at} runs {} bytes past the end",
                size - (len - at)
            )));
        }
        if at == 0 && &kind != b"ftyp" {
            return Err(not_mp4("it does not start with an ftyp box".to_owned()));
        }
        if &kind == b"moov" {
            if size <= 8 {
                return Err(not_mp4("its moov box is empty".to_owned()));
            }
            moov = true;
        }
        at += size;
    }
    if !moov {
        return Err(not_mp4("it has no moov box".to_owned()));
    }
    Ok(len)
}

/// What the agent is told about a recording that ended.
fn describe(outcome: &Outcome) -> String {
    let cap = if outcome.at_cap {
        "The recording reached its cap (length or size) and was stopped there. "
    } else {
        ""
    };
    match &outcome.result {
        Ok(p) if p.confirmed => format!(
            "{cap}Published the recording ({:.1} s, {} bytes) as artifact {}.",
            p.duration_ms as f64 / 1000.0,
            p.bytes,
            p.artifact_id
        ),
        Ok(p) => format!(
            "{cap}Uploaded the recording ({:.1} s, {} bytes) as artifact {}, but no answer came \
             to its commit: it may have been published.",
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

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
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

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;

    use super::*;

    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = u32::try_from(body.len() + 8)
            .expect("small")
            .to_be_bytes()
            .to_vec();
        b.extend(kind);
        b.extend(body);
        b
    }

    fn mp4(boxes: &[Vec<u8>]) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().expect("tmp");
        std::fs::write(file.path(), boxes.concat()).expect("write");
        file
    }

    #[test]
    fn an_mp4_needs_ftyp_first_a_moov_and_sizes_that_add_up() {
        let ftyp = mp4_box(b"ftyp", b"isomiso2");
        let moov = mp4_box(b"moov", &[0; 40]);
        let mdat = mp4_box(b"mdat", &[7; 100]);
        let good = mp4(&[ftyp.clone(), moov.clone(), mdat.clone()]);
        assert_eq!(check_mp4(good.path()), Ok(16 + 48 + 108));
        // A last box that runs to the end (size 0), and a 64-bit size.
        let mut open_ended = mdat.clone();
        open_ended[..4].copy_from_slice(&0u32.to_be_bytes());
        assert!(check_mp4(mp4(&[ftyp.clone(), moov.clone(), open_ended]).path()).is_ok());
        let mut large = 1u32.to_be_bytes().to_vec();
        large.extend(b"free");
        large.extend(24u64.to_be_bytes());
        large.extend([0; 8]);
        assert!(check_mp4(mp4(&[ftyp.clone(), large, moov.clone()]).path()).is_ok());

        for (bad, why) in [
            (mp4(&[]), "empty"),
            (mp4(&[moov.clone(), ftyp.clone()]), "ftyp"),
            (mp4(&[ftyp.clone(), mdat.clone()]), "no moov"),
            (mp4(&[ftyp.clone(), mp4_box(b"moov", b"")]), "moov box is empty"),
            // Cut short, as a recording killed before it wrote its index.
            (
                mp4(&[ftyp.clone(), moov.clone(), mdat[..50].to_vec()]),
                "past the end",
            ),
            (mp4(&[ftyp.clone(), moov.clone(), vec![0, 0, 0]]), "cut short"),
            (
                mp4(&[
                    ftyp.clone(),
                    moov.clone(),
                    vec![0, 0, 0, 4, b'f', b'r', b'e', b'e'],
                ]),
                "4 bytes",
            ),
            (mp4(&[ftyp.clone(), moov.clone(), vec![0; 64]]), "no box type"),
            (
                mp4(&[b"<html><body>not a video</body></html>".to_vec()]),
                "no box type",
            ),
        ] {
            let e = check_mp4(bad.path()).expect_err(why);
            assert!(e.contains(why), "{why}: {e}");
        }
    }

    #[test]
    fn ffmpeg_stopped_cleanly_only_with_a_clean_exit() {
        let exit = |code: i32| std::process::ExitStatus::from_raw(code << 8);
        assert!(stopped_cleanly(exit(0), false));
        assert!(!stopped_cleanly(exit(1), false));
        assert!(!stopped_cleanly(exit(255), false));
        assert!(stopped_cleanly(exit(255), true));
        assert!(!stopped_cleanly(exit(1), true));
        // Killed by a signal.
        assert!(!stopped_cleanly(std::process::ExitStatus::from_raw(9), true));
    }
}
