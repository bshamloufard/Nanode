//! Reading a repository in a machine's workspace from outside, to compare
//! a thread's work before and after a restore.

use std::path::Path;
use std::process::Command;

/// What a repository looks like from outside: everything a restore must
/// carry (capsule.md, "The restore test", step 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoState {
    /// `git rev-parse HEAD`.
    pub head: String,
    /// `git symbolic-ref -q HEAD` (empty when detached).
    pub branch: String,
    /// `git diff --cached --binary`: the staged changes.
    pub staged: String,
    /// `git diff --binary`: the unstaged changes, modes included.
    pub unstaged: String,
    /// `git ls-files --others --exclude-standard`: the untracked files.
    pub untracked: Vec<String>,
}

impl RepoState {
    /// Reads the repository at `dir`. Read-only: no optional locks, so the
    /// index is not refreshed behind the daemon's back.
    pub fn read(dir: &Path) -> Self {
        Self {
            head: git(dir, &["rev-parse", "HEAD"]).trim().to_owned(),
            branch: git_lax(dir, &["symbolic-ref", "-q", "HEAD"]).trim().to_owned(),
            staged: git(dir, &["diff", "--cached", "--binary"]),
            unstaged: git(dir, &["diff", "--binary"]),
            untracked: git(dir, &["ls-files", "--others", "--exclude-standard"])
                .lines()
                .map(str::to_owned)
                .collect(),
        }
    }
}

/// `git <args>` in `dir`, as the test process, ignoring the user's and the
/// system's configuration; panics when git fails.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = command(dir, args).output().expect("running git");
    assert!(
        out.status.success(),
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Like [`git`], but a failure gives what was printed (nothing, usually).
fn git_lax(dir: &Path, args: &[&str]) -> String {
    let out = command(dir, args).output().expect("running git");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn command(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.args([
        "--no-optional-locks",
        "-c",
        "safe.directory=*",
        "-c",
        "core.fileMode=true",
    ])
    .args(args)
    .current_dir(dir)
    .env("GIT_CONFIG_GLOBAL", "/dev/null")
    .env("GIT_CONFIG_NOSYSTEM", "1");
    cmd
}
