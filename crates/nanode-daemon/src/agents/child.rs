//! One child process: its command line and session, its start, and the reading
//! of its records until it has ended and left nothing behind.

use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use nanode_proto::{ErrorInfo, codes};
use nix::sys::signal::Signal;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::watch;
use tokio::time::Instant;
use uuid::Uuid;

use super::answer::{Reading, Seen};
use super::{Agents, Report, Why, raised};
use crate::harness::{Launch, Output};
use crate::sync::sleep_until;
use crate::term::procs::{self, Target};
use crate::users::Runner;

/// The tools a fresh child has.
pub const CORE_TOOLS: &str = "read,bash,edit,write,grep,find,ls";

/// The variable that tells the extension it runs in a child: the item id of
/// the `run_subagent` call that started it.
pub const ID_VAR: &str = "NANODE_AGENT_ID";

/// The variable that tells the extension which child it runs in: `fresh` or
/// `fork`. A fresh child's `bash` says how its shell behaves; a fork keeps
/// the main agent's tool text byte for byte (the prompt cache) and its
/// message says how its shell differs.
pub const CONTEXT_VAR: &str = "NANODE_AGENT_CONTEXT";

/// The start of a fresh child's message; the job follows after a blank
/// line.
pub const FRESH_PREAMBLE: &str = "[Nanode: you are a subagent]\n\
You were started by the main agent of this thread to do one job. You work in the same checkout as the main \
agent, and other subagents may be working in it too: change only what your job needs. Your shell is private \
and nothing persists between commands. You cannot ask the user anything, start subagents, threads or \
background tasks, or open pull requests. When you are done, reply with a final message: it is the only thing \
the main agent will see, so put everything it needs there (what you found, file paths, what you changed, what \
you could not do). Your job:";

/// The start of a fork's message; the job follows after a blank line.
pub const FORK_PREAMBLE: &str = "[Nanode: you are a fork]\n\
You are a copy of the main agent, started by its `run_subagent` call to do one job with what you already \
know from the conversation above. Tool calls above are history: their processes, terminals and background \
tasks belong to the main agent, not to you. Your `bash` runs each command in a fresh private shell. Several \
tools (subagents, threads, background tasks, approvals, pull requests, the screen) will refuse you. Do only \
this job, then reply with a final message: it is the only thing the main agent will see. Your job:";

/// After a child said it settled, how long it has to exit by itself.
const SETTLED_EXIT: Duration = Duration::from_secs(5);

/// After a child exited, how long what it printed last is read.
const DRAIN: Duration = Duration::from_secs(2);

/// Child output counts as activity at most this often.
const ACTIVITY_EVERY: Duration = Duration::from_secs(5);

impl Agents {
    /// Reads a child's records until it exits, ends it when asked, at its
    /// timeout, or when it lingers after it settled, then ends what it
    /// left. Returns what was read, why it was ended, and how it exited.
    pub(super) async fn pump(
        &self,
        agent_id: &str,
        turn: Uuid,
        mark: &str,
        spawned: Spawned,
        ends: Ends,
    ) -> (Reading, Option<Why>, Option<String>) {
        let Ends {
            mut stop,
            mut gone,
            mut cancel,
        } = ends;
        let Spawned {
            mut child,
            stdout,
            pid,
        } = spawned;
        let limits = &self.inner.limits;
        let mut reader = BufReader::new(stdout);
        let mut buf = Vec::new();
        let mut records = Records {
            agents: self,
            agent_id,
            turn,
            reading: Reading::default(),
            active_at: None,
        };
        let mut eof = false;
        let mut why: Option<Why> = None;
        let mut ending = false;
        let mut kill_at: Option<Instant> = None;
        let mut settled_at: Option<Instant> = None;
        let deadline = Instant::now() + limits.timeout;
        let target = Target::task(pid, mark.to_owned());
        let status = loop {
            let linger = settled_at.filter(|_| !ending).map(|at| at + SETTLED_EXIT);
            tokio::select! {
                read = reader.read_until(b'\n', &mut buf), if !eof => {
                    match read {
                        Ok(0) | Err(_) => eof = true,
                        Ok(_) if buf.ends_with(b"\n") => {
                            records.line(&buf);
                            buf.clear();
                            if records.reading.settled && settled_at.is_none() {
                                settled_at = Some(Instant::now());
                            }
                        }
                        Ok(_) => {}
                    }
                }
                status = child.wait() => break status.ok().map(|s| s.to_string()),
                () = raised(&mut gone), if !ending => {
                    why = Some(Why::Gone);
                }
                () = raised(&mut cancel), if !ending => {
                    why = Some(Why::TurnEnded);
                }
                changed = stop.changed(), if !ending => {
                    match changed {
                        Ok(()) => why = stop.borrow_and_update().clone(),
                        // Never dropped while the child is registered.
                        Err(_) => why = Some(Why::Stopped("the daemon dropped the subagent".to_owned())),
                    }
                }
                () = sleep_until(Some(deadline)), if !ending => {
                    why = Some(Why::Timeout);
                }
                () = sleep_until(linger) => {
                    // It answered and settled, and does not exit.
                    tracing::info!(agent_id, "a subagent did not exit after it settled");
                    ending = true;
                    procs::signal(target.clone(), Signal::SIGTERM).await;
                    kill_at = Some(Instant::now() + limits.grace);
                }
                () = sleep_until(kill_at) => {
                    procs::end(target.clone()).await;
                    kill_at = None;
                }
            }
            if why.is_some() && !ending {
                tracing::info!(agent_id, why = ?why, "ending a subagent");
                ending = true;
                procs::signal(target.clone(), Signal::SIGTERM).await;
                kill_at = Some(Instant::now() + limits.grace);
            }
        };
        // Its leader is reaped: from here its processes are found by the
        // mark alone. What it left goes too, after what is left of the
        // grace an end gave it.
        let marked = Target::task(None, mark.to_owned());
        if let Some(at) = kill_at {
            procs::wait_gone(marked.clone(), at).await;
        }
        procs::end(marked).await;
        let drain_until = Instant::now() + DRAIN;
        while !eof {
            match tokio::time::timeout_at(drain_until, reader.read_until(b'\n', &mut buf)).await {
                Ok(Ok(n)) if n > 0 => {
                    if buf.ends_with(b"\n") {
                        records.line(&buf);
                        buf.clear();
                    }
                }
                _ => eof = true,
            }
        }
        if !buf.is_empty() {
            records.line(&buf);
        }
        (records.reading, why, status)
    }
}

/// What asks a child to end before it is done.
pub(super) struct Ends {
    /// Somebody ends it, and why.
    pub(super) stop: watch::Receiver<Option<Why>>,
    /// The caller gave up.
    pub(super) gone: watch::Receiver<bool>,
    /// The turn ended.
    pub(super) cancel: watch::Receiver<bool>,
}

/// A child's records as they come.
struct Records<'a> {
    agents: &'a Agents,
    agent_id: &'a str,
    turn: Uuid,
    reading: Reading,
    /// When its activity was last reported.
    active_at: Option<Instant>,
}

impl Records<'_> {
    /// Takes in one line of the child's output.
    fn line(&mut self, line: &[u8]) {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            return;
        }
        let output = match Output::read(line) {
            Ok(output) => output,
            // serde_json's message names a position, never content.
            Err(e) => {
                tracing::warn!(agent_id = self.agent_id, error = %e, "a line from a subagent is not JSON");
                return;
            }
        };
        // Its streamed text is shown to nobody.
        if let Output::Record(record) = output {
            match self.reading.record(&record) {
                Seen::Tool => self.agents.report(Report::Tool {
                    turn: self.turn,
                    agent_id: self.agent_id.to_owned(),
                    record,
                }),
                Seen::Usage(used) => self.agents.add_usage(self.turn, &used),
                Seen::Other => {}
            }
        }
        if self.active_at.is_none_or(|at| at.elapsed() >= ACTIVITY_EVERY) {
            self.active_at = Some(Instant::now());
            self.agents.report(Report::Activity);
        }
    }
}

/// Where a child's session is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Session {
    /// A new session with this id, in the children's directory.
    Fresh(Uuid),
    /// The copy of the main agent's session a fork resumes.
    Fork(PathBuf),
}

/// A child's arguments, made from the main Pi's so that they never drift:
/// `--mode json -p` for `--mode rpc`, the children's directory for the
/// session directory, its own session for the thread's, the rest as they
/// are; a fresh child gets the core tools only; the message last.
pub(super) fn child_args(main: &[String], dir: &Path, session: &Session, message: &str) -> Vec<String> {
    let dir = dir.to_string_lossy().into_owned();
    let session_args = || match session {
        Session::Fresh(id) => vec!["--session-id".to_owned(), id.to_string()],
        Session::Fork(file) => vec!["--session".to_owned(), file.to_string_lossy().into_owned()],
    };
    let mut out = Vec::new();
    let (mut mode, mut session_dir, mut session_set) = (false, false, false);
    let mut args = main.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mode" => {
                args.next();
                out.extend(["--mode".to_owned(), "json".to_owned(), "-p".to_owned()]);
                mode = true;
            }
            "--session-dir" => {
                args.next();
                out.extend(["--session-dir".to_owned(), dir.clone()]);
                session_dir = true;
            }
            "--session-id" | "--session" => {
                args.next();
                out.extend(session_args());
                session_set = true;
            }
            _ => out.push(arg.clone()),
        }
    }
    if !mode {
        out.splice(0..0, ["--mode".to_owned(), "json".to_owned(), "-p".to_owned()]);
    }
    if !session_dir {
        out.extend(["--session-dir".to_owned(), dir]);
    }
    if !session_set {
        out.extend(session_args());
    }
    if matches!(session, Session::Fresh(_)) {
        out.extend(["--tools".to_owned(), CORE_TOOLS.to_owned()]);
    }
    out.push(message.to_owned());
    out
}

/// Checks a fork's copy: an absolute path to a regular file (not a link)
/// directly inside `dir`, with a plain `.jsonl` name. The daemon only hands
/// it to the child, which runs as the agent user; root never opens it.
pub fn check_fork_file(dir: &Path, given: &str) -> Result<PathBuf, ErrorInfo> {
    let refuse = |why: &str| {
        ErrorInfo::new(
            codes::INVALID_REQUEST,
            format!(
                "session_file {why}: a fork's copy must be a file directly in {}",
                dir.display()
            ),
        )
    };
    let path = PathBuf::from(given);
    if !path.is_absolute() {
        return Err(refuse("is not an absolute path"));
    }
    // `components` hides a `.`; the text does not.
    if given.split('/').any(|part| part == "." || part == "..")
        || path
            .components()
            .any(|c| !matches!(c, Component::RootDir | Component::Normal(_)))
    {
        return Err(refuse("is not a plain path"));
    }
    if path.parent() != Some(dir) {
        return Err(refuse("is not in the subagents' directory"));
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if name.starts_with('.') || !name.ends_with(".jsonl") {
        return Err(refuse("is not a .jsonl file"));
    }
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_file() => Ok(path),
        Ok(_) => Err(refuse("is not a regular file")),
        Err(_) => Err(refuse("does not exist")),
    }
}

/// Removes a fresh child's session file (`<timestamp>_<id>.jsonl`). Root
/// only unlinks entries of the directory, which follows no link.
pub(super) fn remove_session(dir: &Path, id: Uuid) {
    let suffix = format!("_{id}.jsonl");
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().ends_with(&suffix) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// Removes a file when dropped.
pub(super) struct RemoveOnDrop(pub(super) PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A child as started.
pub(super) struct Spawned {
    pub(super) child: tokio::process::Child,
    pub(super) stdout: tokio::process::ChildStdout,
    /// Its pid, which is its process group's id.
    pub(super) pid: Option<i32>,
}

/// Starts a child as the agent user, in a process group of its own, with
/// standard input `/dev/null`. Its standard error goes to the log, as the
/// main Pi's does.
pub(super) fn spawn(
    runner: &Runner,
    launch: &Launch,
    args: &[String],
    env: &[(String, String)],
) -> anyhow::Result<Spawned> {
    let mut cmd = runner.command(&launch.program, &launch.cwd);
    cmd.args(args)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(false);
    let mut child = cmd
        .spawn()
        .map_err(|e| anyhow::anyhow!("starting {}: {e}", launch.program.display()))?;
    let pid = child.id().and_then(|p| i32::try_from(p).ok());
    let stdout = child.stdout.take().ok_or_else(|| anyhow::anyhow!("no stdout"))?;
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::info!(target: "pi", subagent = true, "{line}");
            }
        });
    }
    Ok(Spawned { child, stdout, pid })
}

/// Eight random lower-case base32 characters.
pub(super) fn short_id() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    (0..8)
        .map(|_| char::from(ALPHABET[rand::random_range(0..ALPHABET.len())]))
        .collect()
}
