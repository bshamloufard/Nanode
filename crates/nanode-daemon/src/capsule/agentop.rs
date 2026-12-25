//! File work on the agent's files for the capsule, done as the agent user.
//!
//! The root daemon never opens a path the agent can change (`agentfs`): the
//! agent may have put a symbolic link to a file of root's anywhere in its
//! workspace or its directories. So reading, packing, unpacking and
//! writing those files is done by `nanoded agent-op`, a short-lived child
//! running as the agent user, which can do nothing the agent could not do
//! itself. When the daemon does not switch users, the same code runs in
//! the daemon's own process.
//!
//! The child reads one JSON line, the [`Op`], then the op's input until the
//! end of its standard input. It writes one JSON line, the op's answer,
//! then the op's output bytes.

mod child;

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

use super::archive::{self, PackRequest, UnpackRequest};
use super::blob::{self, BUFFER, Digested, HashedFile};
use super::git::Git;
use crate::process::Running;
use crate::users::Runner;

pub use child::{agent_op_command, perform};

/// The longest op line, and the longest answer line read back: a listing's
/// or a pack's, with an entry for each file it names.
const MAX_LINE: u64 = 64 * 1024 * 1024;

/// One piece of work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Packs files (the input names them for [`archive::Select::Listed`]);
    /// answers a [`archive::PackReport`], outputs the archive.
    Pack(PackRequest),
    /// Unpacks the archive on the input; answers an
    /// [`archive::UnpackReport`].
    Unpack(UnpackRequest),
    /// Outputs a file's bytes, none when it is absent; an error when it is
    /// longer than `max_bytes`.
    Read { path: PathBuf, max_bytes: u64 },
    /// Writes the input to `path`. `in_place` truncates the existing file
    /// (never following a symbolic link) for a file in a directory the
    /// agent cannot write; otherwise a new file is renamed over the entry.
    Write {
        path: PathBuf,
        mode: u32,
        in_place: bool,
    },
    /// Copies a regular file and its modification time; answers a
    /// [`Copied`]. With nothing to copy, there is nothing at `to` either.
    /// (A copy of git's index needs the time: git compares it with its
    /// files' to tell an edit made in the same instant as the index.)
    Copy { from: PathBuf, to: PathBuf },
    /// Removes files; those that are absent are passed over.
    Remove { paths: Vec<PathBuf> },
    /// Removes the files in `dir` whose names start with `prefix`; answers a
    /// [`Removed`].
    RemoveStarting { dir: PathBuf, prefix: String },
    /// Removes everything in the directory `dir` (not `dir` itself) except
    /// the paths in `keep` and the directories on their way. Symbolic
    /// links are removed, never followed. Nothing when `dir` is absent.
    Clear { dir: PathBuf, keep: Vec<PathBuf> },
    /// Answers a [`FoundRepos`]: the directories under `root` (relative)
    /// that hold a `.git`, repositories inside repositories included, not
    /// looking in `.git` directories, cache directories or `skip_abs`.
    FindRepos { root: PathBuf, skip_abs: Vec<PathBuf> },
    /// Answers a [`SessionFile`] and outputs the first `max_bytes` of the
    /// session file of `id` in `dir`. Claude Code's transcript is
    /// `<id>.jsonl` in `dir` or in one of its directories (its project
    /// directories); Pi's is the file in `dir` whose header names `id`.
    ReadSession {
        dir: PathBuf,
        id: String,
        max_bytes: u64,
    },
    /// Creates a directory and those on its way, private to the agent
    /// user; nothing when it is there.
    MakeDir { path: PathBuf },
    /// `fs.read` (`workspace.rs`): answers a listing or a file's contents,
    /// or `{"not_found": true}`.
    ReadWorkspace(crate::workspace::ReadRequest),
}

/// The answer to [`Op::Copy`].
#[derive(Debug, Serialize, Deserialize)]
pub struct Copied {
    pub copied: bool,
}

/// The answer to [`Op::RemoveStarting`].
#[derive(Debug, Serialize, Deserialize)]
pub struct Removed {
    pub paths: Vec<PathBuf>,
}

/// The answer to [`Op::FindRepos`].
#[derive(Debug, Serialize, Deserialize)]
pub struct FoundRepos {
    pub repos: Vec<String>,
}

/// The answer to [`Op::ReadSession`].
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SessionFile {
    /// The file, as a path relative to `dir`; absent when there is none.
    pub name: Option<String>,
    /// Its whole length.
    pub len: Option<u64>,
}

/// What a child gets on its standard input after the op.
pub enum Input {
    None,
    Bytes(Vec<u8>),
    /// A file of root's, streamed in.
    File(PathBuf),
}

/// Where a child's output bytes go.
pub enum Output {
    /// Kept in memory, up to this many bytes.
    Bytes(u64),
    /// Written to a file of root's (created or truncated).
    File(PathBuf),
}

/// An op's answer and its output.
#[derive(Debug)]
pub struct Done {
    /// The answer's JSON line.
    answer: Vec<u8>,
    /// The output, with [`Output::Bytes`].
    pub bytes: Vec<u8>,
    /// What the file holds, with [`Output::File`].
    pub written: Option<Digested>,
}

impl Done {
    /// The answer, as the op's documentation names it.
    pub fn answer<T: DeserializeOwned>(&self) -> anyhow::Result<T> {
        serde_json::from_slice(&self.answer).map_err(|e| anyhow::anyhow!("agent-op answer: {e}"))
    }
}

/// Runs `op` as the agent user (in this process when the daemon does not
/// switch users), within `git`'s limit: a file system that hangs must not hold
/// the daemon's work for good.
pub async fn run(git: &Git, op: Op, input: Input, output: Output) -> anyhow::Result<Done> {
    let limit = git.limit;
    let work = async {
        if git.runner.user().is_some() {
            return run_as_agent(&git.runner, &git.exe, &op, input, output).await;
        }
        tokio::task::spawn_blocking(move || run_in_process(&op, input, output))
            .await
            .map_err(|e| anyhow::anyhow!("agent op: {e}"))?
    };
    tokio::time::timeout(limit, work)
        .await
        .map_err(|_| anyhow::anyhow!("agent op: took longer than {} s", limit.as_secs()))?
}

/// Runs `op` in a child. Dropped, it kills the child.
async fn run_as_agent(
    runner: &Runner,
    exe: &Path,
    op: &Op,
    input: Input,
    output: Output,
) -> anyhow::Result<Done> {
    let mut command = runner.command(exe, Path::new("/"));
    command
        .arg("agent-op")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut running = Running::start(&mut command)
        .map_err(|e| anyhow::anyhow!("starting {} agent-op: {e}", exe.display()))?;
    let child = &mut running.child;
    let mut stdin = child.stdin.take().ok_or_else(|| anyhow::anyhow!("no stdin"))?;
    let stdout = child.stdout.take().ok_or_else(|| anyhow::anyhow!("no stdout"))?;
    let mut stderr = child.stderr.take().ok_or_else(|| anyhow::anyhow!("no stderr"))?;
    let mut line = serde_json::to_vec(op)?;
    line.push(b'\n');
    let feed = async move {
        stdin.write_all(&line).await?;
        match input {
            Input::None => {}
            Input::Bytes(bytes) => stdin.write_all(&bytes).await?,
            Input::File(path) => {
                let file = tokio::fs::File::open(&path).await?;
                let mut file = tokio::io::BufReader::with_capacity(BUFFER, file);
                tokio::io::copy_buf(&mut file, &mut stdin).await?;
            }
        }
        stdin.shutdown().await?;
        drop(stdin);
        Ok::<(), io::Error>(())
    };
    let read = async move {
        let mut reader = tokio::io::BufReader::new(stdout);
        let mut first = Vec::new();
        (&mut reader).take(MAX_LINE).read_until(b'\n', &mut first).await?;
        if first.len() as u64 == MAX_LINE {
            return Err(io::Error::other("the answer is too long"));
        }
        let mut bytes = Vec::new();
        let mut written = None;
        match &output {
            Output::Bytes(max) => {
                let mut limited = reader.take(max.saturating_add(1));
                tokio::io::copy(&mut limited, &mut bytes).await?;
                if bytes.len() as u64 > *max {
                    return Err(io::Error::other("the output is too long"));
                }
            }
            Output::File(path) => written = Some(blob::copy_into(reader, path).await?),
        }
        Ok::<_, io::Error>((first, bytes, written))
    };
    let errors = async move {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text).await;
        text
    };
    let (fed, read, errors) = tokio::join!(feed, read, errors);
    let status = running.wait().await?;
    let errors = String::from_utf8_lossy(&errors).trim().to_owned();
    if !status.success() {
        return Err(anyhow::anyhow!("agent-op failed ({status}): {errors}"));
    }
    // A child that stopped reading early has said why on stderr.
    fed.map_err(|e| anyhow::anyhow!("agent-op input: {e} {errors}"))?;
    let (answer, bytes, written) = read.map_err(|e| anyhow::anyhow!("agent-op output: {e}"))?;
    Ok(Done {
        answer,
        bytes,
        written,
    })
}

fn run_in_process(op: &Op, input: Input, output: Output) -> anyhow::Result<Done> {
    let mut reader: Box<dyn Read> = match input {
        Input::None => Box::new(io::empty()),
        Input::Bytes(bytes) => Box::new(io::Cursor::new(bytes)),
        Input::File(path) => Box::new(File::open(path)?),
    };
    let mut split = Split {
        line: Vec::new(),
        line_done: false,
        kept: Vec::new(),
        file: match &output {
            Output::Bytes(_) => None,
            Output::File(path) => Some(HashedFile::create(path)?),
        },
    };
    perform(op, &mut reader, &mut split).map_err(|e| anyhow::anyhow!("{e}"))?;
    split.flush()?;
    if let Output::Bytes(max) = output
        && split.kept.len() as u64 > max
    {
        anyhow::bail!("the output is too long");
    }
    Ok(Done {
        answer: split.line,
        bytes: split.kept,
        written: split.file.map(HashedFile::finish),
    })
}

/// Splits what an op writes into its answer line and its output.
struct Split {
    line: Vec<u8>,
    line_done: bool,
    kept: Vec<u8>,
    /// Where the output goes; kept in memory without one.
    file: Option<HashedFile>,
}

impl Write for Split {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut buf = buf;
        let total = buf.len();
        if !self.line_done {
            match buf.iter().position(|b| *b == b'\n') {
                Some(i) => {
                    self.line.extend_from_slice(&buf[..i]);
                    self.line_done = true;
                    buf = &buf[i + 1..];
                }
                None => {
                    self.line.extend_from_slice(buf);
                    return Ok(total);
                }
            }
        }
        match &mut self.file {
            Some(file) => file.write_all(buf)?,
            None => self.kept.extend_from_slice(buf),
        }
        Ok(total)
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.file {
            Some(file) => file.flush(),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests;
