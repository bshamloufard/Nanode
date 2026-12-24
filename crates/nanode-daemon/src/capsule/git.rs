//! A repository's part of the capsule: capturing its state into two
//! work-in-progress commits and a bundle, and rebuilding it from them
//! (capsule.md, Writing step 1 and Restoring step 2).
//!
//! Every git command runs as the agent user, with the agent's
//! configuration, without a shell, with hooks and the file-system monitor
//! turned off, and, while capturing, without taking optional locks, so the
//! user's index is never rewritten.
//!
//! None of them may run without end: a command of the user's own (a clean
//! filter, a credential helper) can hang, and one that did would stop every
//! later capsule.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::agentop::{self, Input, Op, Output};
use crate::process::{self, Capture, Failure, Stdout};
use crate::users::Runner;

/// The three refs the bundle carries.
pub const REF_HEAD: &str = "refs/nanode/head";
pub const REF_WIP_INDEX: &str = "refs/nanode/wip-index";
pub const REF_WIP_WORKTREE: &str = "refs/nanode/wip-worktree";

/// How long one local git command, or one `agent-op`, may take: far more
/// than the largest workspace a capsule holds needs, and well inside the
/// control plane's wait for a `capsule.write` (5 minutes).
pub const COMMAND_LIMIT: Duration = Duration::from_secs(120);

/// The same on a restore, where a whole repository is unpacked and checked
/// out and nothing else waits.
pub const RESTORE_COMMAND_LIMIT: Duration = Duration::from_secs(600);

/// The most one git command may list. More than any listing of a workspace
/// that fits a capsule.
const MAX_LISTING: usize = 256 * 1024 * 1024;

/// Git for the capsule: the agent's git with the options above.
#[derive(Clone)]
pub struct Git {
    pub runner: Runner,
    /// The environment of the agent's git (`PATH`, `HOME`, `LANG`, its
    /// global configuration).
    pub env: Vec<(String, String)>,
    /// The daemon's binary, for `agent-op`.
    pub exe: PathBuf,
    /// How long one local command or `agent-op` may take.
    pub limit: Duration,
}

/// The result of a git command.
pub struct Ran {
    pub ok: bool,
    /// It was stopped because its time was over.
    pub timed_out: bool,
    /// It was stopped because it printed too much; `stdout` is the start.
    pub cut: bool,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl Ran {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_owned()
    }
}

impl Git {
    /// Git with the options above.
    fn command(&self, cwd: &Path, env: &[(&str, &str)]) -> tokio::process::Command {
        let mut cmd = self.runner.command("git", cwd);
        cmd.envs(self.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .envs(env.iter().copied())
            .args([
                "--no-optional-locks",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "protocol.ext.allow=never",
                "-c",
                "gc.auto=0",
            ]);
        cmd
    }

    /// The same git, with at most `limit` for each command.
    pub fn within(&self, limit: Duration) -> Self {
        Self {
            limit: self.limit.min(limit),
            ..self.clone()
        }
    }

    /// Runs git and waits, for `timeout` when one is given (the network's)
    /// and otherwise for as long as a local command may take.
    pub async fn run(
        &self,
        cwd: &Path,
        args: &[&str],
        env: &[(&str, &str)],
        timeout: Option<Duration>,
    ) -> Ran {
        let limit = timeout.unwrap_or(self.limit);
        self.capture(cwd, args, env, Capture::reading(MAX_LISTING, limit))
            .await
    }

    /// Runs git with its input, output and limit as `how` says.
    pub async fn capture(&self, cwd: &Path, args: &[&str], env: &[(&str, &str)], how: Capture<'_>) -> Ran {
        let failed = |stderr: String, timed_out: bool| Ran {
            ok: false,
            timed_out,
            cut: false,
            stdout: Vec::new(),
            stderr,
        };
        let name = args.first().unwrap_or(&"");
        match process::capture(self.command(cwd, env).args(args), how).await {
            Ok(out) => Ran {
                ok: out.ok(),
                timed_out: false,
                cut: out.cut,
                stderr: match out.cut {
                    true => format!("git {name} printed too much"),
                    false => out.stderr,
                },
                stdout: out.stdout,
            },
            Err(Failure::TimedOut(limit)) => {
                failed(format!("git {name} took longer than {}s", limit.as_secs()), true)
            }
            Err(Failure::Start(e) | Failure::Io(e)) => failed(format!("running git: {e}"), false),
        }
    }

    /// Git's trimmed output, or its error.
    pub async fn text(&self, cwd: &Path, args: &[&str]) -> Result<String, String> {
        let ran = self.run(cwd, args, &[], None).await;
        if ran.ok {
            Ok(ran.text())
        } else {
            Err(format!("git {}: {}", args.join(" "), first_line(&ran.stderr)))
        }
    }

    pub(super) async fn text_env(
        &self,
        cwd: &Path,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Result<String, String> {
        let ran = self.run(cwd, args, env, None).await;
        if ran.ok {
            Ok(ran.text())
        } else {
            Err(format!("git {}: {}", args.join(" "), first_line(&ran.stderr)))
        }
    }

    /// Runs git with its standard output going to a file of root's.
    pub(super) async fn to_file(&self, cwd: &Path, args: &[&str], out: &Path) -> Result<(), String> {
        let file = std::fs::File::create(out).map_err(|e| format!("creating {}: {e}", out.display()))?;
        let how = Capture {
            limit: self.limit,
            input: None,
            stdout: Stdout::File(file),
        };
        let ran = self.capture(cwd, args, &[], how).await;
        if ran.ok {
            Ok(())
        } else {
            Err(format!("git {}: {}", args.join(" "), first_line(&ran.stderr)))
        }
    }

    /// Runs a file operation as the agent user, within the limit.
    pub async fn op(&self, op: Op, input: Input, output: Output) -> anyhow::Result<agentop::Done> {
        agentop::run(self, op, input, output).await
    }

    /// Runs an operation that is only its answer: nothing goes in or out.
    pub async fn ask(&self, op: Op) -> anyhow::Result<agentop::Done> {
        self.op(op, Input::None, Output::Bytes(0)).await
    }
}

pub(super) fn first_line(s: &str) -> String {
    nanode_proto::text::cut_to_chars(s.lines().find(|l| !l.trim().is_empty()).unwrap_or(""), 500).to_owned()
}

/// Whether two remote URLs name the same repository: the same after the
/// GitHub SSH forms are read as HTTPS, and a trailing `/` and `.git` are
/// dropped, in any letter case.
pub fn same_remote(a: &str, b: &str) -> bool {
    fn norm(url: &str) -> String {
        let url = url.trim();
        let url = url
            .strip_prefix("git@github.com:")
            .or_else(|| url.strip_prefix("ssh://git@github.com/"))
            .map_or_else(|| url.to_owned(), |rest| format!("https://github.com/{rest}"));
        let url = url.trim_end_matches('/');
        url.strip_suffix(".git").unwrap_or(url).to_ascii_lowercase()
    }
    norm(a) == norm(b)
}

/// What a repository tracks at or under `rel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tracked {
    Nothing,
    /// A submodule at `rel` itself.
    Submodule,
    /// Files.
    Files,
}

/// What the repository at `workspace/path` tracks at or under `rel` (a
/// path inside it), for a repository found at `rel`: a submodule's
/// checkout is not captured, nor one whose files the outer one tracks.
pub async fn tracked_under(git: &Git, workspace: &Path, path: &str, rel: &str) -> Result<Tracked, String> {
    let spec = format!(":(literal){rel}");
    let ran = git
        .run(
            &workspace.join(path),
            &["ls-files", "--stage", "-z", "--", &spec],
            &[],
            None,
        )
        .await;
    if !ran.ok {
        return Err(format!("listing {rel} in {path}: {}", first_line(&ran.stderr)));
    }
    let mut tracked = Tracked::Nothing;
    for entry in ran.stdout.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let entry = String::from_utf8_lossy(entry);
        if let Some((meta, p)) = entry.split_once('\t')
            && meta.starts_with("160000 ")
            && p == rel
        {
            return Ok(Tracked::Submodule);
        }
        tracked = Tracked::Files;
    }
    Ok(tracked)
}

pub(super) async fn delete_refs(git: &Git, dir: &Path) {
    for name in [REF_HEAD, REF_WIP_INDEX, REF_WIP_WORKTREE] {
        let _ = git.run(dir, &["update-ref", "-d", name], &[], None).await;
    }
}

/// Whether `s` is a full commit id.
pub fn is_commit_id(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A branch name the restore may hand to git.
pub(super) fn valid_branch(b: &str) -> bool {
    !b.is_empty()
        && !b.starts_with('-')
        && !b.contains("..")
        && b.bytes()
            .all(|c| c > b' ' && c != 0x7f && !b"~^:?*[\\".contains(&c))
}
