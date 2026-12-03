//! Pi as a child process (harness-pi.md, Launch): its own process group, a
//! scrubbed environment, JSON lines on stdin and stdout split on LF only
//! with no length limit, stderr to the log and never parsed.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::users::Runner;

/// How to start Pi.
#[derive(Clone, Debug)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
}

/// What a running Pi says, tagged with the generation of the process.
#[derive(Debug)]
pub enum Output {
    /// One JSON record from stdout.
    Record(Value),
    /// The process exited; how.
    Exited(String),
}

/// A running Pi.
pub struct Pi {
    stdin: mpsc::UnboundedSender<String>,
    pgid: Option<i32>,
    exited: tokio::sync::watch::Receiver<bool>,
}

impl Pi {
    /// Starts Pi. Its records and its exit arrive on `out` as
    /// `(generation, Output)`.
    pub fn spawn(
        runner: &Runner,
        launch: &Launch,
        generation: u64,
        out: mpsc::UnboundedSender<(u64, Output)>,
    ) -> anyhow::Result<Self> {
        let mut cmd = runner.command(&launch.program);
        cmd.args(&launch.args)
            .current_dir(&launch.cwd)
            .envs(launch.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(false);
        let mut child = cmd
            .spawn()
            .map_err(|e| anyhow::anyhow!("starting {}: {e}", launch.program.display()))?;
        let pgid = child.id().and_then(|id| i32::try_from(id).ok());
        let mut stdin = child.stdin.take().ok_or_else(|| anyhow::anyhow!("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow::anyhow!("no stdout"))?;
        let stderr = child.stderr.take().ok_or_else(|| anyhow::anyhow!("no stderr"))?;
        tracing::info!(generation, ?pgid, "harness started");

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(line) = stdin_rx.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err() || stdin.write_all(b"\n").await.is_err() {
                    break;
                }
                let _ = stdin.flush().await;
            }
            // Dropping stdin starts Pi's orderly shutdown.
        });

        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::info!(target: "pi", generation, "{line}");
            }
        });

        let (exited_tx, exited) = tokio::sync::watch::channel(false);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let mut line: &[u8] = &buf;
                if let Some(rest) = line.strip_suffix(b"\n") {
                    line = rest;
                }
                if let Some(rest) = line.strip_suffix(b"\r") {
                    line = rest;
                }
                if line.is_empty() {
                    continue;
                }
                match serde_json::from_slice::<Value>(line) {
                    Ok(record) => {
                        if out.send((generation, Output::Record(record))).is_err() {
                            break;
                        }
                    }
                    // serde_json's message names a position, never content.
                    Err(e) => tracing::warn!(generation, error = %e, "a line from the harness is not JSON"),
                }
            }
            let how = match child.wait().await {
                Ok(status) => status.to_string(),
                Err(e) => format!("unknown ({e})"),
            };
            // Whatever Pi left running in its group (a tool's processes)
            // goes with it.
            if let Some(pgid) = pgid {
                let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
            }
            let _ = exited_tx.send(true);
            let _ = out.send((generation, Output::Exited(how)));
        });

        Ok(Self {
            stdin: stdin_tx,
            pgid,
            exited,
        })
    }

    /// Writes one command.
    pub fn send(&self, command: &Value) {
        let _ = self.stdin.send(command.to_string());
    }

    /// Stops Pi: closes stdin, then `SIGTERM` and `SIGKILL` to its process
    /// group if it has not gone within `grace`.
    pub async fn stop(self, grace: Duration) {
        let Self {
            stdin,
            pgid,
            mut exited,
            ..
        } = self;
        drop(stdin);
        if tokio::time::timeout(grace, exited.wait_for(|e| *e)).await.is_ok() {
            return;
        }
        if let Some(pgid) = pgid {
            let _ = killpg(Pid::from_raw(pgid), Signal::SIGTERM);
            if tokio::time::timeout(grace, exited.wait_for(|e| *e)).await.is_ok() {
                return;
            }
            let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
            let _ = tokio::time::timeout(grace, exited.wait_for(|e| *e)).await;
        }
    }
}

/// Pi's version, from the `package.json` of the package its binary belongs
/// to; empty when it cannot be found.
pub fn version(program: &std::path::Path) -> String {
    let Ok(real) = std::fs::canonicalize(program) else {
        return String::new();
    };
    for dir in real.ancestors().skip(1) {
        let Ok(text) = std::fs::read_to_string(dir.join("package.json")) else {
            continue;
        };
        let Ok(pkg) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if pkg.get("name").and_then(Value::as_str) == Some("@earendil-works/pi-coding-agent") {
            return pkg
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
        }
    }
    String::new()
}
