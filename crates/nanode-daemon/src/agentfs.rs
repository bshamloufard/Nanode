//! Writing into directories the agent user owns.
//!
//! The root daemon never acts on a path the agent can change: the agent may
//! have replaced any entry there with a symbolic link to a file of root's.
//! So the files the daemon puts into such a directory (Pi's configuration in
//! `pi-agent/`) are written by a short-lived child running as the agent
//! user, `nanoded write-files`, which can do nothing the agent could not do
//! itself. Directories the agent is to own are created by root in a
//! root-owned directory and handed over once, while new and empty
//! ([`fresh_dir`]).

use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::process::{self, Capture, Failure, Stdout};
use crate::users::Runner;

/// The most bytes `write-files` reads from its standard input.
pub const MAX_REQUEST_BYTES: u64 = 16 * 1024 * 1024;

/// How long `write-files` may take: a few small files.
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);

/// Files to write under one directory, as `write-files` reads them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteFiles {
    /// The directory, which must exist.
    pub dir: PathBuf,
    pub files: Vec<FileText>,
}

/// One file: a path relative to the directory, and its whole content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileText {
    pub path: PathBuf,
    pub text: String,
}

/// Writes the files as this process's user: missing parent directories are
/// made, and each file is replaced whole (a new file, renamed over the old
/// entry, so an entry that was a symbolic link is replaced, not followed).
pub fn write_here(request: &WriteFiles) -> std::io::Result<()> {
    for file in &request.files {
        let relative = file.path.components().all(|c| matches!(c, Component::Normal(_)));
        if !relative || file.path.as_os_str().is_empty() {
            return Err(std::io::Error::other(format!(
                "{} is not a plain relative path",
                file.path.display()
            )));
        }
        let path = request.dir.join(&file.path);
        let parent = path.parent().unwrap_or(&request.dir);
        std::fs::create_dir_all(parent)?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let tmp = parent.join(format!(".{name}.{}", uuid::Uuid::new_v4()));
        let result = (|| {
            let mut out = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            out.write_all(file.text.as_bytes())?;
            out.sync_all()?;
            std::fs::rename(&tmp, &path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
            result?;
        }
    }
    Ok(())
}

/// Writes the files as the agent user: through `nanoded write-files` when
/// the daemon switches users, else in this process (which is then the
/// agent's own user).
pub async fn write_as_agent(runner: &Runner, exe: &Path, request: WriteFiles) -> anyhow::Result<()> {
    if runner.user().is_none() {
        return tokio::task::spawn_blocking(move || write_here(&request))
            .await
            .map_err(|e| anyhow::anyhow!("writing files: {e}"))?
            .map_err(|e| anyhow::anyhow!("writing files: {e}"));
    }
    let body = serde_json::to_vec(&request)?;
    let mut command = runner.command(exe, &request.dir);
    command.arg("write-files");
    let how = Capture {
        limit: WRITE_TIMEOUT,
        input: Some(&body),
        stdout: Stdout::Discard,
    };
    let out = match process::capture(&mut command, how).await {
        Ok(out) => out,
        Err(Failure::Start(e)) => anyhow::bail!("starting {} write-files: {e}", exe.display()),
        Err(e) => anyhow::bail!("writing files as the agent user: {e}"),
    };
    if out.ok() {
        Ok(())
    } else {
        Err(anyhow::anyhow!(
            "writing files as the agent user failed ({}): {}",
            out.status,
            out.stderr
        ))
    }
}

/// `nanoded write-files`: reads a [`WriteFiles`] from standard input and
/// writes it as this process's user.
pub fn write_files_command() -> std::process::ExitCode {
    use std::io::Read;
    let mut body = Vec::new();
    if let Err(e) = std::io::stdin().take(MAX_REQUEST_BYTES).read_to_end(&mut body) {
        eprintln!("nanoded write-files: reading the request: {e}");
        return std::process::ExitCode::FAILURE;
    }
    let request: WriteFiles = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(e) => {
            eprintln!("nanoded write-files: not a request: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    match write_here(&request) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("nanoded write-files: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// Makes `path` a directory the agent owns. A missing one is created by
/// root and handed over at once, while empty; its parent must be a
/// directory the agent cannot write. One that exists is left as it is: it
/// may hold anything the agent put there, so root does not touch it.
pub fn fresh_dir(runner: &Runner, path: &Path) -> anyhow::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(anyhow::anyhow!(
            "{} exists and is not a directory",
            path.display()
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir(path).map_err(|e| anyhow::anyhow!("creating {}: {e}", path.display()))?;
            runner.give(path)
        }
        Err(e) => Err(anyhow::anyhow!("reading {}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_replace_what_is_there_and_paths_stay_inside() {
        let dir = tempfile::tempdir().expect("tmp");
        let outside = dir.path().join("outside");
        std::fs::write(&outside, "keep").expect("write");
        let inside = dir.path().join("inside");
        std::fs::create_dir(&inside).expect("dir");
        std::os::unix::fs::symlink(&outside, inside.join("a.json")).expect("symlink");
        let request = WriteFiles {
            dir: inside.clone(),
            files: vec![
                FileText {
                    path: "a.json".into(),
                    text: "{}\n".into(),
                },
                FileText {
                    path: "skills/x/SKILL.md".into(),
                    text: "skill".into(),
                },
            ],
        };
        write_here(&request).expect("write");
        assert_eq!(std::fs::read_to_string(&outside).expect("read"), "keep");
        assert!(
            !std::fs::symlink_metadata(inside.join("a.json"))
                .expect("meta")
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read_to_string(inside.join("skills/x/SKILL.md")).expect("read"),
            "skill"
        );
        for bad in ["../outside", "/etc/passwd", ""] {
            let request = WriteFiles {
                dir: inside.clone(),
                files: vec![FileText {
                    path: bad.into(),
                    text: "x".into(),
                }],
            };
            assert!(write_here(&request).is_err(), "{bad:?}");
        }
        assert_eq!(std::fs::read_to_string(&outside).expect("read"), "keep");
    }
}
