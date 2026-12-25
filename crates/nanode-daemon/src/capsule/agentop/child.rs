//! The child's side of an operation: `nanoded agent-op`, and the work itself.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Value, json};

use super::{Copied, FoundRepos, MAX_LINE, Op, Removed, SessionFile, archive};
use crate::files;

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
        Op::Read { path, max_bytes } => {
            let file = archive::open_regular(path)?;
            if let Some(file) = &file
                && file.metadata()?.len() > *max_bytes
            {
                return Err(io::Error::other(format!(
                    "{} is larger than {max_bytes} bytes",
                    path.display()
                )));
            }
            answer(out, &json!({}))?;
            if let Some(file) = file {
                io::copy(&mut Read::take(file, *max_bytes), out)?;
            }
            Ok(())
        }
        Op::ReadSession { dir, id, max_bytes } => {
            let name = find_transcript(dir, id).or_else(|| find_session(dir, id));
            let file = match &name {
                Some(name) => archive::open_regular(&dir.join(name))?,
                None => None,
            };
            let len = file.as_ref().map(File::metadata).transpose()?.map(|m| m.len());
            answer(out, &SessionFile { name, len })?;
            if let Some(file) = file {
                io::copy(&mut Read::take(file, *max_bytes), out)?;
            }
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
                files::replace(path, 0o600, |file| {
                    io::copy(input, file)?;
                    // Exactly this mode, whatever the umask.
                    file.set_permissions(std::fs::Permissions::from_mode(*mode))
                })?;
            }
            answer(out, &json!({}))
        }
        Op::Copy { from, to } => {
            let Some(mut source) = archive::open_regular(from)? else {
                remove(to)?;
                return answer(out, &Copied { copied: false });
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
            answer(out, &Copied { copied: true })
        }
        Op::Remove { paths } => {
            paths.iter().try_for_each(|path| remove(path))?;
            answer(out, &json!({}))
        }
        Op::RemoveStarting { dir, prefix } => {
            let mut paths = Vec::new();
            for entry in std::fs::read_dir(dir)?.flatten() {
                if entry.file_name().as_bytes().starts_with(prefix.as_bytes())
                    && remove(&entry.path()).is_ok()
                {
                    paths.push(entry.path());
                }
            }
            answer(out, &Removed { paths })
        }
        Op::Clear { dir, keep } => {
            clear(dir, keep)?;
            answer(out, &json!({}))
        }
        Op::FindRepos { root, skip_abs } => {
            let mut repos = Vec::new();
            find_repos(root, "", skip_abs, &mut repos);
            repos.sort();
            answer(out, &FoundRepos { repos })
        }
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

/// Removes the file at `path`, when there is one.
fn remove(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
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
pub(super) fn find_repos(root: &Path, rel: &str, skip_abs: &[PathBuf], found: &mut Vec<String>) {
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
pub(super) fn find_transcript(dir: &Path, id: &str) -> Option<String> {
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
pub(super) fn find_session(dir: &Path, id: &str) -> Option<String> {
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
