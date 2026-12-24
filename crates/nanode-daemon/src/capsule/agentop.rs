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

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

use super::archive::{self, PackRequest, UnpackRequest};
use super::git::Git;
use crate::process::Running;
use crate::users::Runner;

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
    /// Outputs a file's bytes; an error when it is longer than `max_bytes`,
    /// unless `cut`, which outputs its first `max_bytes` and answers
    /// `{"cut": true, "len": <its length>}`. Answers `{"exists": false}`
    /// (and outputs nothing) when it is absent.
    Read {
        path: PathBuf,
        max_bytes: u64,
        #[serde(default)]
        cut: bool,
    },
    /// Writes the input to `path`. `in_place` truncates the existing file
    /// (never following a symbolic link) for a file in a directory the
    /// agent cannot write; otherwise a new file is renamed over the entry.
    Write {
        path: PathBuf,
        mode: u32,
        in_place: bool,
    },
    /// Copies a regular file and its modification time; answers
    /// `{"copied": false}` when there is none. (A copy of git's index
    /// needs the time: git compares it with its files' to tell an edit
    /// made in the same instant as the index.)
    Copy { from: PathBuf, to: PathBuf },
    /// Removes a file; nothing when it is absent.
    Remove { path: PathBuf },
    /// Removes everything in the directory `dir` (not `dir` itself) except
    /// the paths in `keep` and the directories on their way. Symbolic
    /// links are removed, never followed. Nothing when `dir` is absent.
    Clear { dir: PathBuf, keep: Vec<PathBuf> },
    /// Answers `{"repos": [...]}`: the directories under `root` (relative)
    /// that hold a `.git`, repositories inside repositories included, not
    /// looking in `.git` directories, cache directories or `skip_abs`.
    FindRepos { root: PathBuf, skip_abs: Vec<PathBuf> },
    /// Answers `{"name": ...}`: the session file of `id` in `dir`, as a
    /// path relative to `dir`, or `null`. Claude Code's transcript is
    /// `<id>.jsonl` in `dir` or in one of its directories (its project
    /// directories); Pi's is the file in `dir` whose header names `id`.
    FindSession { dir: PathBuf, id: String },
    /// Creates a directory and those on its way, private to the agent
    /// user; nothing when it is there.
    MakeDir { path: PathBuf },
    /// `fs.read` (`workspace.rs`): answers a listing or a file's contents,
    /// or `{"not_found": true}`.
    ReadWorkspace(crate::workspace::ReadRequest),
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

/// An op's answer and, with [`Output::Bytes`], its output.
#[derive(Debug, Default)]
pub struct Done {
    pub answer: Value,
    pub bytes: Vec<u8>,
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
                let mut file = tokio::fs::File::open(&path).await?;
                tokio::io::copy(&mut file, &mut stdin).await?;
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
        match &output {
            Output::Bytes(max) => {
                let mut limited = reader.take(max.saturating_add(1));
                tokio::io::copy(&mut limited, &mut bytes).await?;
                if bytes.len() as u64 > *max {
                    return Err(io::Error::other("the output is too long"));
                }
            }
            Output::File(path) => {
                let mut file = tokio::fs::File::create(path).await?;
                tokio::io::copy(&mut reader, &mut file).await?;
                file.flush().await?;
            }
        }
        Ok::<_, io::Error>((first, bytes))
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
    let (first, bytes) = read.map_err(|e| anyhow::anyhow!("agent-op output: {e}"))?;
    let answer = serde_json::from_slice(&first).map_err(|e| anyhow::anyhow!("agent-op answer: {e}"))?;
    Ok(Done { answer, bytes })
}

fn run_in_process(op: &Op, input: Input, output: Output) -> anyhow::Result<Done> {
    let mut reader: Box<dyn Read> = match input {
        Input::None => Box::new(io::empty()),
        Input::Bytes(bytes) => Box::new(io::Cursor::new(bytes)),
        Input::File(path) => Box::new(File::open(path)?),
    };
    let rest: Box<dyn Write> = match &output {
        Output::Bytes(_) => Box::new(Vec::new()),
        Output::File(path) => Box::new(File::create(path)?),
    };
    let mut split = Split {
        line: Vec::new(),
        line_done: false,
        rest,
        kept: Vec::new(),
        keep: matches!(output, Output::Bytes(_)),
    };
    perform(op, &mut reader, &mut split).map_err(|e| anyhow::anyhow!("{e}"))?;
    split.flush()?;
    if let Output::Bytes(max) = output
        && split.kept.len() as u64 > max
    {
        anyhow::bail!("the output is too long");
    }
    let answer = serde_json::from_slice(&split.line).map_err(|e| anyhow::anyhow!("agent op answer: {e}"))?;
    Ok(Done {
        answer,
        bytes: split.kept,
    })
}

/// Splits what an op writes into its answer line and its output.
struct Split {
    line: Vec<u8>,
    line_done: bool,
    rest: Box<dyn Write>,
    kept: Vec<u8>,
    keep: bool,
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
        if self.keep {
            self.kept.extend_from_slice(buf);
        } else {
            self.rest.write_all(buf)?;
        }
        Ok(total)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.rest.flush()
    }
}

/// `nanoded agent-op`: one op, as this process's user.
pub fn agent_op_command() -> std::process::ExitCode {
    let stdin = io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let mut line = Vec::new();
    if let Err(e) = Read::take(&mut input, MAX_LINE).read_until(b'\n', &mut line) {
        eprintln!("nanoded agent-op: reading the op: {e}");
        return std::process::ExitCode::FAILURE;
    }
    let op: Op = match serde_json::from_slice(&line) {
        Ok(op) => op,
        Err(e) => {
            eprintln!("nanoded agent-op: not an op: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    match perform(&op, &mut input, &mut out).and_then(|()| out.flush()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("nanoded agent-op: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn answer(out: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
    line.push(b'\n');
    out.write_all(&line)
}

/// Does one op: reads its input from `input`, writes its answer line and
/// output to `out`.
pub fn perform(op: &Op, input: &mut impl Read, out: &mut impl Write) -> io::Result<()> {
    match op {
        Op::Pack(request) => {
            // The report is known before the archive is written, so it can
            // go first; the archive is built in memory only as it streams.
            let (chosen, report) = archive::choose_for(request, input)?;
            answer(out, &report)?;
            archive::write_chosen(&request.root, &chosen, out)
        }
        Op::Unpack(request) => {
            let report = archive::unpack(request, input)?;
            answer(out, &report)
        }
        Op::Read { path, max_bytes, cut } => {
            let Some(file) = archive::open_regular(path)? else {
                return answer(out, &json!({"exists": false}));
            };
            let len = file.metadata()?.len();
            let over = len > *max_bytes;
            if over && !*cut {
                return Err(io::Error::other(format!(
                    "{} is larger than {max_bytes} bytes",
                    path.display()
                )));
            }
            answer(out, &json!({"exists": true, "cut": over, "len": len}))?;
            io::copy(&mut Read::take(file, *max_bytes), out)?;
            Ok(())
        }
        Op::Write { path, mode, in_place } => {
            if *in_place {
                let mut file = OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .custom_flags(nix::fcntl::OFlag::O_NOFOLLOW.bits())
                    .open(path)?;
                io::copy(input, &mut file)?;
                file.sync_all()?;
            } else {
                let parent = path.parent().unwrap_or(Path::new("/"));
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let tmp = parent.join(format!(".{name}.{}", uuid::Uuid::new_v4().simple()));
                let result = (|| {
                    let mut file = OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&tmp)?;
                    io::copy(input, &mut file)?;
                    file.set_permissions(std::fs::Permissions::from_mode(*mode))?;
                    file.sync_all()?;
                    std::fs::rename(&tmp, path)
                })();
                if result.is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
                result?;
            }
            answer(out, &json!({}))
        }
        Op::Copy { from, to } => {
            let Some(mut source) = archive::open_regular(from)? else {
                return answer(out, &json!({"copied": false}));
            };
            let mut target = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .custom_flags(nix::fcntl::OFlag::O_NOFOLLOW.bits())
                .open(to)?;
            io::copy(&mut source, &mut target)?;
            target.set_modified(source.metadata()?.modified()?)?;
            answer(out, &json!({"copied": true}))
        }
        Op::Remove { path } => {
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            answer(out, &json!({}))
        }
        Op::Clear { dir, keep } => {
            clear(dir, keep)?;
            answer(out, &json!({}))
        }
        Op::FindRepos { root, skip_abs } => {
            let mut repos = Vec::new();
            find_repos(root, "", skip_abs, &mut repos);
            repos.sort();
            answer(out, &json!({ "repos": repos }))
        }
        Op::FindSession { dir, id } => answer(
            out,
            &json!({ "name": find_transcript(dir, id).or_else(|| find_session(dir, id)) }),
        ),
        Op::MakeDir { path } => {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path)?;
            answer(out, &json!({}))
        }
        Op::ReadWorkspace(request) => answer(out, &crate::workspace::read(request)),
    }
}

/// Removes what is in `dir` except `keep` (see [`Op::Clear`]).
fn clear(dir: &Path, keep: &[PathBuf]) -> io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let path = entry?.path();
        if keep.contains(&path) {
            continue;
        }
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            if keep.iter().any(|k| k.starts_with(&path)) {
                clear(&path, keep)?;
            } else {
                std::fs::remove_dir_all(&path)?;
            }
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

/// The repositories under `root/rel`: directories holding `.git`.
fn find_repos(root: &Path, rel: &str, skip_abs: &[PathBuf], found: &mut Vec<String>) {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    if skip_abs.contains(&dir) {
        return;
    }
    // A repository's own directories are searched too: a repository may
    // hold another one (the writer decides what becomes of it).
    if !rel.is_empty() && std::fs::symlink_metadata(dir.join(".git")).is_ok() {
        found.push(rel.to_owned());
    }
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name == ".git" || archive::CACHE_DIRS.contains(&name.as_str()) {
            continue;
        }
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            let path = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            find_repos(root, &path, skip_abs, found);
        }
    }
}

/// Claude Code's transcript of session `id`: `<id>.jsonl` in `dir` or in
/// one of its directories, relative to `dir`.
fn find_transcript(dir: &Path, id: &str) -> Option<String> {
    let name = format!("{id}.jsonl");
    if dir.join(&name).is_file() {
        return Some(name);
    }
    let mut subs: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .collect();
    subs.sort();
    subs.into_iter()
        .find(|sub| dir.join(sub).join(&name).is_file())
        .map(|sub| format!("{sub}/{name}"))
}

/// The name of the session file in `dir` whose header has this `id`: Pi
/// names its files `<timestamp>_<id>.jsonl` and starts each with a
/// `{"type":"session", "id": ...}` line.
fn find_session(dir: &Path, id: &str) -> Option<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .filter(|n| n.ends_with(".jsonl"))
        .collect();
    names.sort();
    // The newest file of that id, should there be more than one.
    names.into_iter().rev().find(|name| {
        let Ok(file) = File::open(dir.join(name)) else {
            return false;
        };
        let mut first = String::new();
        if BufReader::new(Read::take(file, 64 * 1024))
            .read_line(&mut first)
            .is_err()
        {
            return false;
        }
        serde_json::from_str::<Value>(&first)
            .is_ok_and(|h| h["type"] == "session" && h["id"].as_str() == Some(id))
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn ops_run_in_process_and_split_answer_from_output() {
        let dir = tempfile::tempdir().expect("tmp");
        let git = Git {
            runner: Runner::new(None),
            env: Vec::new(),
            exe: PathBuf::from("/nonexistent"),
            limit: Duration::from_secs(60),
        };
        let file = dir.path().join("a.txt");
        run(
            &git,
            Op::Write {
                path: file.clone(),
                mode: 0o640,
                in_place: false,
            },
            Input::Bytes(b"hello\nworld".to_vec()),
            Output::Bytes(0),
        )
        .await
        .expect("write");
        let done = run(
            &git,
            Op::Read {
                path: file.clone(),
                max_bytes: 100,
                cut: false,
            },
            Input::None,
            Output::Bytes(100),
        )
        .await
        .expect("read");
        assert_eq!(done.answer["exists"], true);
        assert_eq!(done.answer["cut"], false);
        assert_eq!(done.bytes, b"hello\nworld");
        assert!(
            run(
                &git,
                Op::Read {
                    path: file.clone(),
                    max_bytes: 3,
                    cut: false,
                },
                Input::None,
                Output::Bytes(100)
            )
            .await
            .is_err()
        );
        let cut = run(
            &git,
            Op::Read {
                path: file.clone(),
                max_bytes: 3,
                cut: true,
            },
            Input::None,
            Output::Bytes(100),
        )
        .await
        .expect("read");
        assert_eq!(
            (&cut.answer["cut"], &cut.answer["len"]),
            (&json!(true), &json!(11))
        );
        assert_eq!(cut.bytes, b"hel");
        let missing = run(
            &git,
            Op::Read {
                path: dir.path().join("none"),
                max_bytes: 3,
                cut: false,
            },
            Input::None,
            Output::Bytes(100),
        )
        .await
        .expect("read");
        assert_eq!(missing.answer["exists"], false);
        // In place, through no symbolic link.
        std::os::unix::fs::symlink(&file, dir.path().join("link")).expect("symlink");
        assert!(
            run(
                &git,
                Op::Write {
                    path: dir.path().join("link"),
                    mode: 0o600,
                    in_place: true
                },
                Input::Bytes(b"x".to_vec()),
                Output::Bytes(0)
            )
            .await
            .is_err()
        );
        assert_eq!(std::fs::read(&file).expect("read"), b"hello\nworld");
    }

    #[test]
    fn a_clear_removes_all_but_what_is_kept_and_follows_no_link() {
        let dir = tempfile::tempdir().expect("tmp");
        let ws = dir.path().join("ws");
        let outside = dir.path().join("outside");
        for d in ["ws/repo/.git", "ws/deep/home/run", "ws/deep/other", "outside"] {
            std::fs::create_dir_all(dir.path().join(d)).expect("dirs");
        }
        std::fs::write(outside.join("keep.txt"), "keep").expect("write");
        std::fs::write(ws.join("a.txt"), "a").expect("write");
        std::fs::write(ws.join("deep/home/run/token"), "t").expect("write");
        std::fs::write(ws.join("deep/other/b.txt"), "b").expect("write");
        std::os::unix::fs::symlink(&outside, ws.join("link")).expect("symlink");
        std::os::unix::fs::symlink(&outside, ws.join("repo/link")).expect("symlink");
        perform(
            &Op::Clear {
                dir: ws.clone(),
                keep: vec![ws.join("deep/home")],
            },
            &mut io::empty(),
            &mut Vec::new(),
        )
        .expect("clear");
        let mut left: Vec<String> = walk_all(&ws)
            .iter()
            .map(|p| {
                p.strip_prefix(&ws)
                    .expect("inside")
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        left.sort();
        assert_eq!(
            left,
            ["deep", "deep/home", "deep/home/run", "deep/home/run/token"]
        );
        assert_eq!(
            std::fs::read_to_string(outside.join("keep.txt")).expect("kept"),
            "keep"
        );
        // An absent directory is nothing to clear.
        perform(
            &Op::Clear {
                dir: dir.path().join("none"),
                keep: vec![],
            },
            &mut io::empty(),
            &mut Vec::new(),
        )
        .expect("clear");
    }

    fn walk_all(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).expect("dir").flatten() {
            let p = e.path();
            out.push(p.clone());
            if std::fs::symlink_metadata(&p).expect("meta").is_dir() {
                out.extend(walk_all(&p));
            }
        }
        out
    }

    #[test]
    fn repositories_and_sessions_are_found() {
        let dir = tempfile::tempdir().expect("tmp");
        for d in [
            "web/.git",
            "web/inner/.git",
            "tools/api/.git",
            "node_modules/x/.git",
            "home/r/.git",
        ] {
            std::fs::create_dir_all(dir.path().join(d)).expect("dirs");
        }
        let mut found = Vec::new();
        find_repos(dir.path(), "", &[dir.path().join("home")], &mut found);
        found.sort();
        assert_eq!(found, ["tools/api", "web", "web/inner"]);

        let sessions = dir.path().join("s");
        std::fs::create_dir(&sessions).expect("dir");
        std::fs::write(
            sessions.join("2026_x.jsonl"),
            "{\"type\":\"session\",\"id\":\"other\"}\n",
        )
        .expect("write");
        std::fs::write(
            sessions.join("2026_t.jsonl"),
            "{\"type\":\"session\",\"id\":\"t-1\",\"cwd\":\"/w\"}\n{}\n",
        )
        .expect("write");
        assert_eq!(find_session(&sessions, "t-1").as_deref(), Some("2026_t.jsonl"));
        assert_eq!(find_session(&sessions, "t-2"), None);
        // Claude Code's transcripts, by name, in a project directory.
        std::fs::create_dir_all(sessions.join("-workspace-repo")).expect("dir");
        std::fs::write(sessions.join("-workspace-repo/t-3.jsonl"), "{}\n").expect("write");
        assert_eq!(
            find_transcript(&sessions, "t-3").as_deref(),
            Some("-workspace-repo/t-3.jsonl")
        );
        assert_eq!(find_transcript(&sessions, "t-1"), None);
    }
}
