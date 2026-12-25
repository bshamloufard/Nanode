//! One recording, from `ffmpeg`'s start to its publication or discard.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nanode_proto::ArtifactKind;
use nanode_proto::daemon::ArtifactBegin;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::mp4::check_mp4;
use super::{PUBLISH_WAIT, Published, RecorderConfig};
use crate::process::Running;
use crate::publish::{ControlFn, RunFn};
use crate::sync::lock;

/// A recording's media type, named in `artifact.begin` and sent with the
/// upload.
const MIME: &str = "video/mp4";

/// How a recording ended.
#[derive(Debug)]
pub(super) struct Outcome {
    pub(super) result: Result<Published, String>,
    /// It stopped at the cap, not when asked.
    pub(super) at_cap: bool,
}

pub(super) enum Ending {
    Publish(String),
    Discard,
}

/// One recording from `ffmpeg`'s start to its publication or discard.
pub(super) struct Job {
    pub(super) ffmpeg: Running,
    pub(super) stdin: tokio::process::ChildStdin,
    pub(super) path: PathBuf,
    pub(super) started: Instant,
    pub(super) out_time_us: Arc<AtomicU64>,
    pub(super) errors: Arc<Mutex<String>>,
    pub(super) title: String,
    /// The run it belongs to.
    pub(super) run: Uuid,
    pub(super) open_run: RunFn,
    pub(super) note: Arc<Mutex<Option<String>>>,
    pub(super) config: RecorderConfig,
    pub(super) control: ControlFn,
}

impl Job {
    pub(super) async fn run(mut self, ending: oneshot::Receiver<Ending>) -> Outcome {
        let (title, at_cap) = tokio::select! {
            status = self.ffmpeg.wait() => {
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
                    self.ffmpeg.kill();
                    let _ = self.ffmpeg.wait().await;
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
        if let Ok(status) = tokio::time::timeout(Duration::from_secs(10), self.ffmpeg.wait()).await {
            return self.stopped(status, false);
        }
        if let Some(pid) = self.ffmpeg.child.id().and_then(|p| i32::try_from(p).ok()) {
            let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGINT);
        }
        if let Ok(status) = tokio::time::timeout(Duration::from_secs(10), self.ffmpeg.wait()).await {
            return self.stopped(status, true);
        }
        self.ffmpeg.kill();
        let _ = self.ffmpeg.wait().await;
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
        let published = crate::publish::publish(
            &self.control,
            &self.config.http,
            begin,
            crate::publish::Bytes::File(&self.path),
            deadline,
        )
        .await?;
        Ok(Published {
            artifact_id: published.artifact_id,
            duration_ms,
            bytes,
            confirmed: published.confirmed,
        })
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

/// What the agent is told about a recording that ended.
pub(super) fn describe(outcome: &Outcome) -> String {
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

/// Reads `ffmpeg -progress` lines and keeps the last `out_time_us`.
pub(super) async fn read_progress(from: tokio::process::ChildStdout, out_time_us: Arc<AtomicU64>) {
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
pub(super) async fn keep_errors(mut from: tokio::process::ChildStderr, errors: Arc<Mutex<String>>) {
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

    use super::stopped_cleanly;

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
