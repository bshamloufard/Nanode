//! The shared shell: the `agent` terminal's marks, and `bash.run`, which
//! runs one of the agent's commands there (`docs/contracts/harness-pi.md`,
//! The shared shell).

pub(super) mod output;
mod shell;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nanode_proto::{ErrorInfo, codes};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::watch;

use super::{Term, Terminals};
use output::{Deltas, deltas};
use shell::{Phase, St};

pub use shell::Shell;

/// The socket method.
pub const METHOD: &str = "bash.run";

/// `output` holds at most this much of the end of a command's output.
pub const OUTPUT_TAIL: usize = 64 * 1024;

/// How long a new shell may take to show its first prompt.
const START_WAIT: Duration = Duration::from_secs(15);

/// How long the shell may take to say it took a command.
const ACK_WAIT: Duration = Duration::from_secs(5);

/// After an interrupt, how long before what is left is killed; and after
/// that, how long before the shell is given up.
const INTERRUPT_GRACE: Duration = Duration::from_secs(2);

/// While a command runs, how often the shell is looked at; and how many
/// looks in a row must find it in its line editor before it is asked
/// whether it is at a new prompt.
const PROBE_TICK: Duration = Duration::from_millis(250);
const PROBE_AFTER: u32 = 2;

/// A prompt without the line editor's mark (a `PS1` the user's own
/// configuration rebuilt) counts as ready after this long.
const PROMPT_SETTLE: Duration = Duration::from_millis(300);

/// `bash.run` params.
#[derive(Debug, Deserialize)]
pub struct RunParams {
    pub command: String,
    #[serde(default)]
    pub timeout_secs: Option<f64>,
}

/// `bash.run`'s result.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct RunResult {
    pub exit_code: i32,
    pub output: String,
    pub truncated: bool,
    pub total_bytes: u64,
    pub timed_out: bool,
    /// The shell's state (its directory, its variables) was lost: the
    /// shell had exited and this command ran in a new one, or this
    /// command could not be stopped and the next one runs in a new one.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub state_lost: bool,
}

fn busy() -> ErrorInfo {
    ErrorInfo::new(
        "terminal_busy",
        "the user is using the agent's terminal: a program they started there is still running. \
         Try again later, or ask the user to finish it.",
    )
}

fn cancelled() -> ErrorInfo {
    ErrorInfo::new("aborted", "the command was cancelled")
}

impl Terminals {
    /// Runs one of the agent's commands in the `agent` terminal. Deltas of
    /// its output go to `deltas` as they arrive. Setting `cancel` (or
    /// dropping its sender) aborts the command.
    pub async fn run(
        &self,
        params: RunParams,
        deltas: Deltas,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<RunResult, ErrorInfo> {
        if params.command.contains('\0') {
            return Err(ErrorInfo::new(
                codes::INVALID_REQUEST,
                "the command holds a NUL byte",
            ));
        }
        let timeout = params
            .timeout_secs
            .filter(|t| t.is_finite() && *t > 0.0)
            .map(|t| Duration::from_secs_f64(t.min(1e9)));
        // One command at a time; a second waits for the first.
        let _one = tokio::select! {
            guard = self.inner.run_lock.lock() => guard,
            () = cancelled_future(&mut cancel) => return Err(cancelled()),
        };
        let (term, mut state_lost) = self.agent_terminal()?;
        let Some(shell) = term.agent.clone() else {
            return Err(ErrorInfo::new(codes::INTERNAL, "the agent terminal has no marks"));
        };

        self.wait_ready(&shell, &mut cancel).await?;

        // What is in the shell's process group before the command: for the
        // interrupt.
        let pid = term.pid;
        let before = tokio::task::spawn_blocking(move || super::procs::group_members(pid, pid))
            .await
            .unwrap_or_default();
        self.hand_over(&term, &shell, &params.command, deltas, &mut cancel)
            .await?;
        let deadline = timeout.map(|t| Instant::now() + t);
        let ended = until_ended(&term, &shell, deadline, &mut cancel).await;
        let (exit_code, timed_out) = match ended {
            Some(Ok(status)) => (status, false),
            Some(Err(shell_exit)) => {
                // The command ended the shell (`exit`, or it was killed).
                state_lost = true;
                (shell_exit.unwrap_or(1), false)
            }
            None => {
                let timed_out = !*cancel.borrow();
                match self.interrupt(&term, &shell, &before).await {
                    Some(status) => (status, timed_out),
                    None => {
                        state_lost = true;
                        (137, timed_out)
                    }
                }
            }
        };
        let (output, truncated, total_bytes) = shell.lock().take_output();
        Ok(RunResult {
            exit_code,
            output,
            truncated,
            total_bytes,
            timed_out,
            state_lost,
        })
    }

    /// Gives the shell, at its prompt, the command, and waits until it says
    /// it took it.
    async fn hand_over(
        &self,
        term: &Term,
        shell: &Shell,
        command: &str,
        deltas: Deltas,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<(), ErrorInfo> {
        let nonce = hex::encode(rand::random::<[u8; 8]>());
        let id = shell.lock().start_capture(&nonce, deltas);
        let mut again = false;
        loop {
            let _ = term.write(super::shell::payload(id, &nonce, command));
            let acked = shell
                .wait(Instant::now() + ACK_WAIT, cancel, |st| {
                    match (st.phase, st.capture.as_mut()) {
                        (_, Some(c)) if c.acked => Some(Ok(())),
                        (_, Some(c)) if c.again => {
                            c.again = false;
                            Some(Err(true))
                        }
                        (Phase::Gone, _) => Some(Err(false)),
                        _ => None,
                    }
                })
                .await;
            let failed = match acked {
                Some(Ok(())) => return Ok(()),
                // The shell ran an empty line, so that its prompt hook puts
                // PS0 back, and asks for the command again: once.
                Some(Err(true)) if !again => {
                    again = true;
                    match self.wait_ready(shell, cancel).await {
                        Ok(()) => continue,
                        Err(e) => e,
                    }
                }
                _ if *cancel.borrow() => cancelled(),
                _ => ErrorInfo::new(codes::INTERNAL, "the agent's shell did not take the command"),
            };
            shell.lock().capture = None;
            return Err(failed);
        }
    }

    /// Waits for the shell's prompt: a new shell gets time to start; a busy
    /// one, the busy wait.
    async fn wait_ready(&self, shell: &Shell, cancel: &mut watch::Receiver<bool>) -> Result<(), ErrorInfo> {
        let started_at = Instant::now();
        let busy_wait = self.inner.busy_wait;
        // The busy wait counts from when the shell is seen started: a new
        // shell slow to show its first prompt is not the user's program.
        let mut up_at: Option<Instant> = None;
        let mut check = |st: &mut St| {
            if st.phase != Phase::Starting && up_at.is_none() {
                up_at = Some(Instant::now());
            }
            match st.phase {
                Phase::Ready => Some(Ok(())),
                Phase::Prompt(at) if at.elapsed() >= PROMPT_SETTLE => Some(Ok(())),
                Phase::Gone => Some(Err(ErrorInfo::new(
                    codes::INTERNAL,
                    "the agent's shell exited before it could run the command",
                ))),
                Phase::Starting if started_at.elapsed() >= START_WAIT => Some(Err(ErrorInfo::new(
                    codes::INTERNAL,
                    "the agent's shell did not start",
                ))),
                Phase::Busy | Phase::Prompt(_) if up_at.is_some_and(|t| t.elapsed() >= busy_wait) => {
                    Some(Err(busy()))
                }
                _ => None,
            }
        };
        // Looked at again on a timer too: a busy shell may print nothing.
        loop {
            let tick = Instant::now() + Duration::from_millis(100);
            if let Some(r) = shell.wait(tick, cancel, &mut check).await {
                return r;
            }
            if *cancel.borrow() {
                return Err(cancelled());
            }
        }
    }

    /// Stops the running command as Ctrl-C would, then kills what is left
    /// of it, then gives the shell up. The command's status when the shell
    /// came back to its prompt; `None` when the terminal was ended.
    async fn interrupt(&self, term: &Arc<Term>, shell: &Shell, before: &BTreeSet<(i32, u64)>) -> Option<i32> {
        // Its prompt comes after whatever output is still on the way.
        if let Some(c) = shell.lock().capture.as_ref() {
            c.deltas.unbind();
        }
        let (_keep, mut never) = watch::channel(false);
        let status = |st: &mut St| {
            if st.phase == Phase::Gone {
                return Some(None);
            }
            st.capture.as_ref().and_then(|c| c.status).map(Some)
        };
        super::procs::signal_foreground(term.pid, nix::sys::signal::Signal::SIGINT);
        if let Some(got) = shell
            .wait(Instant::now() + INTERRUPT_GRACE, &mut never, status)
            .await
        {
            return got;
        }
        // What is left of it: the foreground job, or, with job control off,
        // what the command started in the shell's group, but not the shell.
        let killed = super::procs::kill_foreground(term.pid, before);
        if killed > 0 {
            tracing::info!(killed, "killed what was left of the agent's command");
        }
        if let Some(got) = shell
            .wait(Instant::now() + INTERRUPT_GRACE, &mut never, status)
            .await
        {
            return got;
        }
        tracing::warn!("the agent's shell did not come back to its prompt; ending its terminal");
        self.end_terminal(term).await;
        None
    }
}

/// Waits until the command ends (its status), the shell does (`Err`, with
/// its exit code), or it must be stopped: cancelled, or at `deadline`.
async fn until_ended(
    term: &Term,
    shell: &Shell,
    deadline: Option<Instant>,
    cancel: &mut watch::Receiver<bool>,
) -> Option<Result<i32, Option<i32>>> {
    let mut idle = 0;
    loop {
        // Looked at again on a timer too: a command that replaced the
        // prompt settings ends with no mark at all.
        let tick = Instant::now() + PROBE_TICK;
        let until = deadline.map_or(tick, |d| d.min(tick));
        let got = shell
            .wait(until, cancel, |st| {
                if let Some(status) = st.capture.as_ref().and_then(|c| c.status) {
                    return Some(Ok(status));
                }
                st.exit.map(Err)
            })
            .await;
        if got.is_some() || *cancel.borrow() || deadline.is_some_and(|d| Instant::now() >= d) {
            return got;
        }
        // The command started, its end mark has not come, and the shell
        // waits in its line editor: ask it, once each time it is found so,
        // whether it is at a new prompt. The answer comes after anything
        // the shell printed before, its end mark among them.
        let started = shell.lock().capture.as_ref().is_some_and(|c| c.started);
        if started && super::procs::in_line_editor(term.pid) {
            idle += 1;
            if idle == PROBE_AFTER {
                let _ = term.write(super::shell::PROBE.to_vec());
            }
        } else {
            idle = 0;
        }
    }
}

async fn cancelled_future(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|c| *c).await;
}

/// Serves `bash.run` on one socket connection: deltas, then the result,
/// one JSON line each. The client closing its side aborts the command.
pub async fn serve<R, W>(terms: &Terminals, params: Value, mut read: R, mut write: W) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let params: RunParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            let error = ErrorInfo::new(codes::INVALID_REQUEST, format!("bad bash.run params: {e}"));
            write_line(&mut write, &json!({"ok": false, "error": error})).await?;
            return write.shutdown().await;
        }
    };
    let (delta_tx, mut output) = deltas();
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let runner = terms.clone();
    let mut run = tokio::spawn(async move { runner.run(params, delta_tx, cancel_rx).await });
    let mut buf = [0u8; 256];
    loop {
        tokio::select! {
            biased;
            Some(text) = output.next() => {
                if write_line(&mut write, &Delta { delta: &text }).await.is_err() {
                    let _ = cancel_tx.send(true);
                    return Ok(());
                }
                output.sent(text.len());
            }
            result = &mut run => {
                let text = output.rest();
                if !text.is_empty() {
                    write_line(&mut write, &Delta { delta: &text }).await?;
                }
                let body = match result {
                    Ok(Ok(result)) => json!({"ok": true, "result": result}),
                    Ok(Err(error)) => json!({"ok": false, "error": error}),
                    Err(e) => json!({"ok": false, "error": ErrorInfo::new(codes::INTERNAL, format!("bash.run failed: {e}"))}),
                };
                write_line(&mut write, &body).await?;
                return write.shutdown().await;
            }
            n = read.read(&mut buf) => {
                if matches!(n, Ok(0) | Err(_)) {
                    // The client went away: the command is aborted, and
                    // the run carries on alone until it has stopped it.
                    let _ = cancel_tx.send(true);
                    return Ok(());
                }
            }
        }
    }
}

/// A part of a command's output, as one line.
#[derive(Serialize)]
struct Delta<'a> {
    delta: &'a str,
}

async fn write_line(write: &mut (impl AsyncWrite + Unpin), value: &impl Serialize) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    write.write_all(&line).await
}

#[cfg(test)]
mod tests;
