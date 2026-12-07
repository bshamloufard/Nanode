//! `nanode term`: a terminal in a thread's machine, in the caller's own
//! terminal (client-protocol.md, `term.*` and Binary frames).
//!
//! Three ways to use it:
//!
//! - **Interactive**, when standard input is a terminal: it is put in raw
//!   mode, every key goes to the remote shell, a window resize is
//!   forwarded, and Ctrl-] leaves (the remote terminal keeps running).
//! - **Piped**, when standard input is not a terminal: what it reads is
//!   sent as typed, and the output is followed until the terminal closes
//!   or the command is interrupted. With nothing to send (`</dev/null`) it
//!   watches a terminal, the agent's for one.
//! - **`--exec <line>`**, for scripts and tests: the line is typed with an
//!   Enter, the output is printed until none has come for `--quiet-ms`,
//!   and the command detaches and exits.
//!
//! When the connection drops it reconnects and attaches again to the same
//! terminal; the scrollback is sent again from the start, so an
//! interactive screen is cleared first. A terminal ends the command when
//! the server closes its channel (`term.closed`): with an exit code the
//! shell has ended; without, the thread went to sleep or lost its machine.
//!
//! The command opens a socket of its own under a `device_id` made for the
//! run: a device holds one socket, and a terminal is used beside `nanode
//! watch` on the same computer.

use std::io::{IsTerminal as _, Read as _, Write as _};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context as _, bail};
use futures_util::{SinkExt as _, StreamExt as _};
use nanode_proto::client::{ClientOp, ServerMsg, TermDetach, TermFrame, TermOpen, TermResize, close};
use nanode_proto::frame::FrameKind;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

use crate::api::Api;
use crate::client::{SILENCE_LIMIT, Ws, backoff, connect, refresh_delay, send, send_fresh_token};
use crate::output::json_line;

/// The key that leaves an interactive terminal: Ctrl-], as in telnet.
pub const ESCAPE: u8 = 0x1d;

/// The size given when standard output is not a terminal.
const DEFAULT_SIZE: (u16, u16) = (80, 24);

/// The most terminal bytes one input frame carries (client-protocol.md).
const MAX_INPUT_BYTES: usize = 64 * 1024;

/// Connection attempts before giving up, while none has ever succeeded.
const FIRST_CONNECT_ATTEMPTS: u32 = 6;

/// What `nanode term` was asked to do.
#[derive(Debug, Clone)]
pub struct TermOptions {
    /// The thread.
    pub thread: Uuid,
    /// The terminal to attach to (`agent`, `u1`, …); `None` opens a new
    /// user terminal.
    pub terminal: Option<String>,
    /// Type this line, print until quiet, and exit.
    pub exec: Option<String>,
    /// How long without output ends `--exec`.
    pub quiet: Duration,
    /// Print JSON records instead of the raw bytes.
    pub json: bool,
}

/// Runs `nanode term` to its end.
pub async fn run(api: Api, options: TermOptions) -> anyhow::Result<ExitCode> {
    let interactive = options.exec.is_none() && std::io::stdin().is_terminal();
    let raw = if interactive {
        Some(RawMode::enter()?)
    } else {
        None
    };
    let mut term = Term {
        input: options.exec.is_none().then(read_stdin),
        resize: if interactive {
            Some(
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change())
                    .context("watching for window resizes")?,
            )
        } else {
            None
        },
        terminal_id: options.terminal.clone(),
        attached_once: false,
        typed: false,
        carry: Utf8Carry::default(),
        raw: raw.is_some(),
        api,
        options,
    };
    let result = term.run().await;
    drop(raw);
    result
}

/// How a socket ended.
enum End {
    /// The command is done.
    Done(ExitCode),
    /// The socket closed with this code (1006 when it just went away).
    Closed(u16),
}

struct Term {
    api: Api,
    options: TermOptions,
    /// Standard input, read on a thread of its own; `None` once it ended
    /// or when nothing is read (`--exec`).
    input: Option<mpsc::Receiver<Vec<u8>>>,
    resize: Option<tokio::signal::unix::Signal>,
    /// The terminal attached to, once known: attaching again after a
    /// reconnect names it.
    terminal_id: Option<String>,
    attached_once: bool,
    /// Whether the `--exec` line was typed.
    typed: bool,
    carry: Utf8Carry,
    raw: bool,
}

impl Term {
    async fn run(&mut self) -> anyhow::Result<ExitCode> {
        let device_id = Uuid::new_v4();
        let mut failures: u32 = 0;
        let mut connected_once = false;
        let mut unauthorized_in_a_row = 0;
        loop {
            let end = match connect(&self.api, device_id).await? {
                Some(ws) => self.session(ws, &mut failures, &mut connected_once).await?,
                None => End::Closed(1006),
            };
            let code = match end {
                End::Done(code) => return Ok(code),
                End::Closed(code) => code,
            };
            if !connected_once && failures + 1 >= FIRST_CONNECT_ATTEMPTS {
                bail!("cannot connect to the control plane (last close code {code})");
            }
            match code {
                close::REPLACED => bail!("replaced by a newer connection (4409)"),
                close::BAD_REQUEST => bail!("the control plane refused the connection request (4400)"),
                close::ACCOUNT_DELETING => {
                    let _ = self.api.sessions().lock().await.logout().await;
                    bail!(
                        "closed with 4403: the account is being deleted, or this account may not use \
                         this control plane (NANODE_ALLOWED_USERS); signed out"
                    )
                }
                close::UNAUTHORIZED => {
                    unauthorized_in_a_row += 1;
                    if unauthorized_in_a_row > 2 {
                        bail!("the control plane keeps refusing the session (4401): run `nanode login`");
                    }
                    self.api.sessions().lock().await.refresh().await?;
                    continue;
                }
                close::TOO_MANY_CONNECTIONS => failures = failures.max(5),
                _ => {}
            }
            unauthorized_in_a_row = 0;
            let delay = backoff(failures);
            failures = failures.saturating_add(1);
            tracing::debug!(code, ?delay, "reconnecting");
            tokio::time::sleep(delay).await;
        }
    }

    /// One socket: `ready`, `term.open`, then bytes both ways until the
    /// command ends or the socket closes.
    async fn session(
        &mut self,
        mut ws: Ws,
        failures: &mut u32,
        connected_once: &mut bool,
    ) -> anyhow::Result<End> {
        let ready = match next_text(&mut ws).await {
            Ok(raw) => raw,
            Err(code) => return Ok(End::Closed(code)),
        };
        if ready["op"] != "ready" {
            bail!("the control plane did not start with ready: {ready}");
        }
        self.record(&ready);
        if *connected_once {
            self.record(&json!({ "client": "reconnected", "attempts": *failures + 1 }));
        }
        *connected_once = true;
        *failures = 0;

        let req_id = Uuid::new_v4().to_string();
        let (cols, rows) = self.size();
        send(
            &mut ws,
            &ClientOp::TermOpen(TermOpen {
                thread_id: self.options.thread,
                terminal_id: self.terminal_id.clone(),
                cols,
                rows,
                req_id: req_id.clone(),
                no_wake: false,
            }),
        )
        .await;

        let mut channel: Option<u16> = None;
        let mut heard = Instant::now();
        // With `--exec`: when the command is over, moved by every output
        // frame after the line was typed.
        let mut quiet_at: Option<Instant> = None;
        loop {
            let refresh_in = refresh_delay(&self.api).await;
            let input = async {
                match (&mut self.input, channel) {
                    (Some(rx), Some(_)) => rx.recv().await,
                    _ => std::future::pending().await,
                }
            };
            let resized = async {
                match &mut self.resize {
                    Some(signal) => signal.recv().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                frame = ws.next() => {
                    heard = Instant::now();
                    match frame {
                        Some(Ok(Message::Text(text))) => {
                            let Ok(raw) = serde_json::from_str::<Value>(text.as_str()) else {
                                continue;
                            };
                            self.record(&raw);
                            match serde_json::from_value::<ServerMsg>(raw) {
                                Ok(ServerMsg::TermAttached(a)) if a.req_id == req_id => {
                                    channel = Some(a.channel);
                                    self.attached(&a.terminal_id);
                                    if let Some(line) = self.options.exec.clone().filter(|_| !self.typed) {
                                        self.typed = true;
                                        let mut bytes = line.into_bytes();
                                        bytes.push(b'\r');
                                        send_input(&mut ws, a.channel, &bytes).await;
                                    }
                                    if self.typed {
                                        quiet_at = Some(Instant::now() + self.options.quiet);
                                    }
                                }
                                Ok(ServerMsg::Error(e)) if e.reference.as_deref() == Some(req_id.as_str()) => {
                                    bail!("{} ({})", e.message, e.code.as_str());
                                }
                                Ok(ServerMsg::TermClosed(c)) if Some(c.channel) == channel => {
                                    self.note(&match c.exit_code {
                                        Some(code) => format!("The terminal's shell exited with {code}."),
                                        None => "The terminal was detached: the thread went to sleep or lost its machine.".to_owned(),
                                    });
                                    return Ok(End::Done(ExitCode::SUCCESS));
                                }
                                _ => {}
                            }
                        }
                        Some(Ok(Message::Binary(bytes))) => {
                            if let Ok(frame) = TermFrame::decode(&bytes)
                                && frame.kind == FrameKind::Output
                                && Some(frame.channel) == channel
                            {
                                self.output(frame.channel, &frame.data);
                                if quiet_at.is_some() {
                                    quiet_at = Some(Instant::now() + self.options.quiet);
                                }
                            }
                        }
                        Some(Ok(Message::Close(frame))) => {
                            return Ok(End::Closed(frame.map_or(1005, |f| u16::from(f.code))));
                        }
                        // Pings are answered by the socket library.
                        Some(Ok(_)) => {}
                        Some(Err(_)) | None => return Ok(End::Closed(1006)),
                    }
                }
                chunk = input => match (chunk, channel) {
                    (Some(bytes), Some(channel)) => {
                        let (typed, leave) = match bytes.iter().position(|&b| self.raw && b == ESCAPE) {
                            Some(at) => (&bytes[..at], true),
                            None => (&bytes[..], false),
                        };
                        send_input(&mut ws, channel, typed).await;
                        if leave {
                            detach(&mut ws, channel).await;
                            self.note("Left the terminal; it keeps running.");
                            return Ok(End::Done(ExitCode::SUCCESS));
                        }
                    }
                    // Standard input ended: keep following the output.
                    _ => self.input = None,
                },
                Some(()) = resized => {
                    if let Some(channel) = channel {
                        let (cols, rows) = self.size();
                        send(&mut ws, &ClientOp::TermResize(TermResize { channel, cols, rows })).await;
                    }
                }
                () = sleep_until(quiet_at) => {
                    if let Some(channel) = channel {
                        detach(&mut ws, channel).await;
                    }
                    return Ok(End::Done(ExitCode::SUCCESS));
                }
                () = tokio::time::sleep_until(heard + SILENCE_LIMIT) => return Ok(End::Closed(1006)),
                () = tokio::time::sleep(refresh_in) => send_fresh_token(&self.api, &mut ws).await?,
            }
        }
    }

    /// A channel is attached to `terminal_id`. Attaching again sends the
    /// scrollback from the start, so what was shown is cleared first.
    fn attached(&mut self, terminal_id: &str) {
        self.carry = Utf8Carry::default();
        if self.attached_once {
            if self.raw {
                write_stdout(b"\x1b[H\x1b[2J\x1b[3J");
            }
            self.note(&format!(
                "Attached again to terminal {terminal_id}; its scrollback follows."
            ));
        } else if self.raw {
            self.note(&format!(
                "Attached to terminal {terminal_id}. Ctrl-] leaves it running."
            ));
        } else if !self.options.json {
            self.note(&format!("Attached to terminal {terminal_id}."));
        }
        self.attached_once = true;
        self.terminal_id = Some(terminal_id.to_owned());
    }

    fn output(&mut self, channel: u16, data: &[u8]) {
        if self.options.json {
            let text = self.carry.push(data);
            json_line(&json!({ "client": "output", "channel": channel, "text": text }));
        } else {
            write_stdout(data);
        }
    }

    /// A server message as received, with `--json`.
    fn record(&self, raw: &Value) {
        if self.options.json {
            json_line(raw);
        }
    }

    /// A line for the person, on standard error.
    fn note(&self, text: &str) {
        let end = if self.raw { "\r\n" } else { "\n" };
        let mut err = std::io::stderr().lock();
        let _ = write!(err, "[{text}]{end}");
        let _ = err.flush();
    }

    fn size(&self) -> (u16, u16) {
        if self.raw {
            tty_size().unwrap_or(DEFAULT_SIZE)
        } else {
            DEFAULT_SIZE
        }
    }
}

/// The next text frame as JSON, or the close code.
async fn next_text(ws: &mut Ws) -> Result<Value, u16> {
    loop {
        let next = tokio::time::timeout(SILENCE_LIMIT, ws.next())
            .await
            .map_err(|_| 1006u16)?;
        match next {
            Some(Ok(Message::Text(text))) => {
                if let Ok(v) = serde_json::from_str(text.as_str()) {
                    return Ok(v);
                }
            }
            Some(Ok(Message::Close(frame))) => return Err(frame.map_or(1005, |f| u16::from(f.code))),
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return Err(1006),
        }
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

async fn send_input(ws: &mut Ws, channel: u16, bytes: &[u8]) {
    for chunk in bytes.chunks(MAX_INPUT_BYTES) {
        let frame = TermFrame {
            kind: FrameKind::Input,
            channel,
            data: chunk.to_vec(),
        };
        // A failed send shows up as the socket closing on the next read.
        let _ = ws.send(Message::binary(frame.encode())).await;
    }
}

async fn detach(ws: &mut Ws, channel: u16) {
    send(ws, &ClientOp::TermDetach(TermDetach { channel })).await;
    let _ = ws.close(None).await;
}

fn write_stdout(bytes: &[u8]) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(bytes);
    let _ = out.flush();
}

/// Standard input, read on a thread of its own: a blocking read cannot be
/// cancelled, and a thread is not waited for when the command exits.
fn read_stdin() -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel(16);
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = [0u8; 4096];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    rx
}

/// Runs `stty` on the controlling terminal and returns what it printed.
fn stty(args: &[&str]) -> anyhow::Result<String> {
    let tty = std::fs::File::open("/dev/tty").context("opening /dev/tty")?;
    let out = std::process::Command::new("stty")
        .args(args)
        .stdin(tty)
        .output()
        .context("running stty")?;
    if !out.status.success() {
        bail!("stty {} failed", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The controlling terminal's `(cols, rows)`.
fn tty_size() -> Option<(u16, u16)> {
    let size = stty(&["size"]).ok()?;
    let (rows, cols) = size.split_once(' ')?;
    Some((cols.trim().parse().ok()?, rows.trim().parse().ok()?))
}

/// The caller's terminal in raw mode, without echo, until dropped.
struct RawMode {
    saved: String,
}

impl RawMode {
    fn enter() -> anyhow::Result<Self> {
        let saved = stty(&["-g"])?;
        stty(&["raw", "-echo"])?;
        Ok(Self { saved })
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = stty(&[&self.saved]);
    }
}

/// Turns bytes that arrive in pieces into text without breaking a
/// character split between two frames. Bytes that are not UTF-8 become
/// U+FFFD.
#[derive(Debug, Default)]
struct Utf8Carry(Vec<u8>);

impl Utf8Carry {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.0.extend_from_slice(bytes);
        let whole = match std::str::from_utf8(&self.0) {
            Ok(_) => self.0.len(),
            // Only the end is cut: keep it for the next frame.
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            Err(_) => self.0.len(),
        };
        let rest = self.0.split_off(whole);
        let text = String::from_utf8_lossy(&self.0).into_owned();
        self.0 = rest;
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_character_split_between_frames_is_kept_whole() {
        let mut carry = Utf8Carry::default();
        let snowman = "\u{2603}".as_bytes();
        assert_eq!(carry.push(b"a"), "a");
        assert_eq!(carry.push(&snowman[..1]), "");
        assert_eq!(carry.push(&snowman[1..]), "\u{2603}");
        assert_eq!(carry.push(b"\xffb"), "\u{fffd}b");
    }
}
