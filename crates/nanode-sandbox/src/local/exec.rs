//! Running one program in a machine and collecting what it prints.

use std::io;
use std::os::unix::process::ExitStatusExt;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use super::machine::{Machine, MachineLock};
use super::{EXEC_TIMEOUT_EXIT_CODE, LocalProvider, io_fatal};
use crate::types::{EXEC_OUTPUT_CAP, ExecOutput, ExecSpec, ProviderError};

impl LocalProvider {
    /// Runs `exec` on a machine that is known to be running in group `pgid`.
    pub(super) async fn run_program(
        &self,
        machine: &Machine,
        pgid: i32,
        spec: &ExecSpec,
        lock: MachineLock,
    ) -> Result<ExecOutput, ProviderError> {
        let mut cmd = Command::new(&spec.argv[0]);
        cmd.args(&spec.argv[1..])
            .current_dir(machine.workspace())
            .env_clear()
            .envs(self.base_env(machine))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(pgid)
            .kill_on_drop(true);
        let spawned = cmd.spawn();
        // Joined the group while the lock was held, so a concurrent pause
        // cannot miss the new process.
        drop(lock);
        let mut child = match spawned {
            Ok(child) => child,
            Err(e) => {
                // What a shell reports for a program it cannot run.
                let exit_code = match e.kind() {
                    io::ErrorKind::NotFound => 127,
                    io::ErrorKind::PermissionDenied => 126,
                    _ => return Err(io_fatal("starting the program", e)),
                };
                return Ok(ExecOutput {
                    exit_code,
                    output: format!("{}: {e}\n", spec.argv[0]).into_bytes(),
                    truncated: false,
                });
            }
        };

        let collected = Arc::new(Mutex::new(Collected::default()));
        let mut readers = tokio::task::JoinSet::new();
        if let Some(stdout) = child.stdout.take() {
            readers.spawn(collect(stdout, collected.clone()));
        }
        if let Some(stderr) = child.stderr.take() {
            readers.spawn(collect(stderr, collected.clone()));
        }

        let exit_code = match tokio::time::timeout(spec.timeout, child.wait()).await {
            Ok(Ok(status)) => exit_code(status),
            Ok(Err(e)) => return Err(io_fatal("waiting for the program", e)),
            Err(_) => {
                tracing::info!(machine = %machine.name(), "exec timed out; killing the program");
                let _ = child.start_kill();
                let _ = child.wait().await;
                EXEC_TIMEOUT_EXIT_CODE
            }
        };

        // A program that left a background process behind may have handed it
        // its output pipes, which then never close: read what is there and
        // stop.
        let grace = tokio::time::sleep(Duration::from_millis(500));
        tokio::pin!(grace);
        loop {
            tokio::select! {
                next = readers.join_next() => if next.is_none() { break },
                () = &mut grace => { readers.abort_all(); break }
            }
        }

        let collected = std::mem::take(&mut *lock_collected(&collected));
        Ok(ExecOutput {
            exit_code,
            output: collected.output,
            truncated: collected.truncated,
        })
    }
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(-1)
}

#[derive(Default)]
struct Collected {
    output: Vec<u8>,
    truncated: bool,
}

fn lock_collected(collected: &Mutex<Collected>) -> std::sync::MutexGuard<'_, Collected> {
    // A reader that panicked leaves usable bytes behind.
    collected.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Appends what `stream` produces to `collected`, up to the cap, and keeps
/// draining past it so the program never blocks on a full pipe.
async fn collect(mut stream: impl AsyncRead + Unpin, collected: Arc<Mutex<Collected>>) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        let mut c = lock_collected(&collected);
        let room = EXEC_OUTPUT_CAP.saturating_sub(c.output.len());
        if n > room {
            c.truncated = true;
        }
        let take = n.min(room);
        c.output.extend_from_slice(&buf[..take]);
    }
}
