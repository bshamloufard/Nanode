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

use nanode_proto::capsule::{Omitted, OmittedReason, RepoWarning};

use super::agentop::{self, Input, Op, Output};
use crate::process::{self, Capture, Failure, Stdout};
use crate::users::Runner;

/// The three refs the bundle carries.
pub const REF_HEAD: &str = "refs/nanode/head";
pub const REF_WIP_INDEX: &str = "refs/nanode/wip-index";
pub const REF_WIP_WORKTREE: &str = "refs/nanode/wip-worktree";

/// The author and committer of the work-in-progress commits.
const WIP_NAME: &str = "nanode";
const WIP_EMAIL: &str = "nanode@invalid";

/// How long the fetch of the base branch may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a clone or fetch on restore may take.
const RESTORE_NET_TIMEOUT: Duration = Duration::from_secs(600);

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

    async fn text_env(&self, cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<String, String> {
        let ran = self.run(cwd, args, env, None).await;
        if ran.ok {
            Ok(ran.text())
        } else {
            Err(format!("git {}: {}", args.join(" "), first_line(&ran.stderr)))
        }
    }

    /// Runs git with its standard output going to a file of root's.
    async fn to_file(&self, cwd: &Path, args: &[&str], out: &Path) -> Result<(), String> {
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

fn first_line(s: &str) -> String {
    nanode_proto::text::cut_to_chars(s.lines().find(|l| !l.trim().is_empty()).unwrap_or(""), 500).to_owned()
}

/// What the capture of one repository found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Captured {
    /// Relative to the workspace.
    pub path: String,
    pub remote: Option<String>,
    pub base_branch: Option<String>,
    pub base_commit: Option<String>,
    pub branch: Option<String>,
    pub head_commit: Option<String>,
    pub pushed: bool,
    pub wip_index_commit: String,
    pub wip_worktree_commit: String,
    pub warnings: Vec<RepoWarning>,
    /// Ignored files, stashes, other branches, submodules, LFS objects.
    pub omitted: Vec<Omitted>,
    /// What `git ls-files --others --exclude-standard` lists, but for
    /// directories.
    pub untracked: Vec<String>,
    /// The directories it lists: repositories inside this one, relative to
    /// the workspace.
    pub nested: Vec<String>,
    /// The repository's git directory (absolute).
    pub git_dir: PathBuf,
}

impl Captured {
    /// The commits the bundle holds, and its prerequisite: when these are
    /// the same as last time, so is the bundle.
    pub fn bundle_key(&self) -> String {
        format!(
            "{} {} {} ^{}",
            self.head_commit.as_deref().unwrap_or("-"),
            self.wip_index_commit,
            self.wip_worktree_commit,
            self.base_commit.as_deref().unwrap_or("-")
        )
    }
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

/// Captures the repository at `workspace/path` (Writing step 1.1 to 1.4):
/// nothing in the user's index, working tree, HEAD, branches or stash
/// changes. `default_base` is the thread's base branch, for its own
/// repository.
///
/// A capsule depends on a remote only when a fresh machine can reach it:
/// `reachable` is that remote (the thread's own). For any other `origin`,
/// or when the base branch cannot be fetched now, `base_commit` is left
/// out, so the bundle holds the whole history.
pub async fn capture(
    git: &Git,
    workspace: &Path,
    path: &str,
    reachable: Option<&str>,
    default_base: Option<&str>,
) -> Result<Captured, String> {
    let dir = workspace.join(path);
    let mut c = Captured {
        path: path.to_owned(),
        ..Captured::default()
    };
    c.git_dir = PathBuf::from(git.text(&dir, &["rev-parse", "--absolute-git-dir"]).await?);
    c.head_commit = git
        .text(&dir, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .await
        .ok();
    c.head_commit = c.head_commit.filter(|h| !h.is_empty());
    c.branch = git
        .text(&dir, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .await
        .ok()
        .filter(|b| !b.is_empty());
    c.remote = git
        .text(&dir, &["config", "--get", "remote.origin.url"])
        .await
        .ok()
        .filter(|r| !r.is_empty());

    // The remote is asked while the local work is done: neither looks at
    // what the other changes (a remote-tracking ref; a copy of the index).
    let head = c.clone();
    let (base, local) = tokio::join!(
        remote_state(git, &dir, &head, reachable, default_base),
        local_state(git, &dir, &mut c),
    );
    local?;
    c.base_branch = base.branch;
    c.base_commit = base.commit;
    c.pushed = base.pushed;
    Ok(c)
}

/// What the remote has of a repository.
#[derive(Default)]
struct RemoteState {
    /// The base branch and the merge base with it: both or neither.
    branch: Option<String>,
    commit: Option<String>,
    pushed: bool,
}

/// Fetches the base branch of a repository whose remote a restore can count
/// on, and finds where the work left it (Writing step 1.1). `head` has the
/// repository's head, branch and remote.
async fn remote_state(
    git: &Git,
    dir: &Path,
    head: &Captured,
    reachable: Option<&str>,
    default_base: Option<&str>,
) -> RemoteState {
    let mut state = RemoteState::default();
    let can_clone = head
        .remote
        .as_deref()
        .zip(reachable)
        .is_some_and(|(remote, reachable)| same_remote(remote, reachable));
    if can_clone {
        let base = match default_base {
            Some(base) => Some(base.to_owned()),
            None => git
                .text(
                    dir,
                    &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"],
                )
                .await
                .ok()
                .and_then(|b| b.strip_prefix("origin/").map(str::to_owned)),
        };
        if let Some(base) = base.filter(|b| valid_branch(b)) {
            // The remote-tracking ref is updated. When the fetch fails, the
            // restore could not count on the base either: no base.
            let refspec = format!("+refs/heads/{base}:refs/remotes/origin/{base}");
            let fetched = git
                .run(
                    dir,
                    &[
                        "fetch",
                        "--quiet",
                        "--no-tags",
                        "--no-write-fetch-head",
                        "origin",
                        &refspec,
                    ],
                    &[],
                    Some(FETCH_TIMEOUT),
                )
                .await;
            if let Some(commit) = &head.head_commit
                && fetched.ok
            {
                let tracking = format!("refs/remotes/origin/{base}");
                if let Ok(mb) = git.text(dir, &["merge-base", commit, &tracking]).await
                    && !mb.is_empty()
                {
                    state.commit = Some(mb);
                    state.branch = Some(base);
                }
            }
        }
    }
    if head.remote.is_some()
        && let (Some(branch), Some(commit)) = (&head.branch, &head.head_commit)
    {
        let tracking = format!("refs/remotes/origin/{branch}");
        state.pushed = git
            .text(dir, &["rev-parse", "--verify", "--quiet", &tracking])
            .await
            .is_ok_and(|t| t == *commit);
    }
    state
}

/// Writes the work-in-progress commits of a repository and lists what they
/// do not hold (Writing steps 1.2 to 1.4), into `c`.
async fn local_state(git: &Git, dir: &Path, c: &mut Captured) -> Result<(), String> {
    let path = c.path.clone();
    // The date of both commits: the committer date of the head, so an
    // unchanged workspace gives the same ids.
    let date = match &c.head_commit {
        Some(head) => format!(
            "@{} +0000",
            git.text(dir, &["log", "-1", "--format=%ct", head]).await?
        ),
        None => "@0 +0000".to_owned(),
    };
    // Both trees are written from copies of the index: even `write-tree`
    // may rewrite the index it reads (its cached trees).
    let index = PathBuf::from(
        git.text(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )
        .await?,
    );
    let copy = c.git_dir.join("nanode-capsule-index");
    let copy_str = copy.to_string_lossy().into_owned();
    let trees = async {
        let copied = git
            .ask(Op::Copy {
                from: index.clone(),
                to: copy.clone(),
            })
            .await
            .map_err(|e| format!("copying the index: {e:#}"))?;
        if copied.answer["copied"] != true {
            // No index yet: an empty one is used.
            let _ = git.ask(Op::Remove { path: copy.clone() }).await;
        }
        let with_copy = [("GIT_INDEX_FILE", copy_str.as_str())];
        let index_tree = git.text_env(dir, &["write-tree"], &with_copy).await;
        // Files marked assume-unchanged are looked at too. Its exit status
        // only says some files need updating, which `add` does next.
        let refreshed = git
            .run(dir, &["update-index", "-q", "--really-refresh"], &with_copy, None)
            .await;
        if refreshed.timed_out {
            // `add` would wait for the same thing.
            return Err(refreshed.stderr);
        }
        // No pathspec: with one, a newer git (seen with 2.56) fails a
        // repository that has no tracked file yet ("pathspec '.' did not
        // match any file(s) known to git"), and the repository would not
        // be captured. Without one, `--update` takes the whole work tree.
        git.text_env(dir, &["add", "--update"], &with_copy).await?;
        let worktree_tree = git.text_env(dir, &["write-tree"], &with_copy).await?;
        Ok::<_, String>((index_tree, worktree_tree))
    }
    .await;
    let _ = git.ask(Op::Remove { path: copy.clone() }).await;
    let (index_tree, worktree_tree) = trees?;
    let index_tree = match index_tree {
        Ok(tree) => tree,
        Err(_) => {
            // Unmerged entries: the operation in progress is not carried.
            c.warnings.push(RepoWarning::MergeStateDropped);
            worktree_tree.clone()
        }
    };
    let parent = c.head_commit.clone();
    c.wip_index_commit = commit_tree(
        git,
        dir,
        &date,
        &index_tree,
        parent.as_deref(),
        "nanode wip index",
    )
    .await?;
    let parent = c.wip_index_commit.clone();
    c.wip_worktree_commit = commit_tree(
        git,
        dir,
        &date,
        &worktree_tree,
        Some(&parent),
        "nanode wip worktree",
    )
    .await?;

    // What is not carried.
    let prefix = |p: &str| format!("{path}/{p}");
    let ran = git
        .run(
            dir,
            &[
                "status",
                "--ignored=traditional",
                "--untracked-files=normal",
                "--porcelain",
                "-z",
            ],
            &[],
            None,
        )
        .await;
    if ran.ok {
        for entry in ran.stdout.split(|b| *b == 0) {
            if let Some(p) = entry.strip_prefix(b"!! ") {
                let p = String::from_utf8_lossy(p);
                c.omitted.push(omitted(
                    prefix(p.trim_end_matches('/')),
                    OmittedReason::Ignored,
                    None,
                ));
            }
        }
    }
    if let Ok(list) = git.text(dir, &["stash", "list", "--format=%gd: %gs"]).await {
        for stash in list.lines().filter(|l| !l.is_empty()) {
            c.omitted.push(omitted(
                path.to_owned(),
                OmittedReason::Stash,
                Some(stash.to_owned()),
            ));
        }
    }
    if let Ok(list) = git
        .text(dir, &["for-each-ref", "--format=%(refname:short)", "refs/heads/"])
        .await
    {
        for branch in list.lines().filter(|b| !b.is_empty()) {
            if Some(branch) != c.branch.as_deref() {
                c.omitted.push(omitted(
                    path.to_owned(),
                    OmittedReason::Branch,
                    Some(branch.to_owned()),
                ));
            }
        }
    }
    let ran = git.run(dir, &["ls-files", "--stage", "-z"], &[], None).await;
    if ran.ok {
        for entry in ran.stdout.split(|b| *b == 0) {
            let entry = String::from_utf8_lossy(entry);
            if let Some((meta, p)) = entry.split_once('\t')
                && meta.starts_with("160000 ")
            {
                c.omitted.push(omitted(prefix(p), OmittedReason::Submodule, None));
            }
        }
    }
    let ran = git
        .run(dir, &["ls-files", "-z", "--", ":(attr:filter=lfs)"], &[], None)
        .await;
    if ran.ok {
        let count = ran.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()).count();
        if count > 0 {
            c.omitted.push(omitted(
                path.to_owned(),
                OmittedReason::Lfs,
                Some(format!("{count} LFS objects")),
            ));
        }
    }
    let ran = git
        .run(
            dir,
            &["ls-files", "--others", "--exclude-standard", "-z"],
            &[],
            None,
        )
        .await;
    if !ran.ok {
        return Err(format!("listing untracked files: {}", first_line(&ran.stderr)));
    }
    // Git lists a directory holding a repository of its own as `dir/`.
    for entry in ran.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        match entry.strip_suffix(b"/") {
            Some(nested) => c.nested.push(prefix(&String::from_utf8_lossy(nested))),
            None => match std::str::from_utf8(entry) {
                Ok(name) => c.untracked.push(name.to_owned()),
                Err(_) => c.omitted.push(omitted(
                    prefix(&String::from_utf8_lossy(entry)),
                    OmittedReason::NotCaptured,
                    Some("its name is not UTF-8".to_owned()),
                )),
            },
        }
    }
    Ok(())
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

/// A work-in-progress commit (Writing step 1.4).
async fn commit_tree(
    git: &Git,
    dir: &Path,
    date: &str,
    tree: &str,
    parent: Option<&str>,
    message: &str,
) -> Result<String, String> {
    let env = [
        ("GIT_AUTHOR_NAME", WIP_NAME),
        ("GIT_AUTHOR_EMAIL", WIP_EMAIL),
        ("GIT_COMMITTER_NAME", WIP_NAME),
        ("GIT_COMMITTER_EMAIL", WIP_EMAIL),
        ("GIT_AUTHOR_DATE", date),
        ("GIT_COMMITTER_DATE", date),
    ];
    let mut args = vec!["commit-tree", "--no-gpg-sign", "-m", message];
    if let Some(p) = parent {
        args.extend(["-p", p]);
    }
    args.push(tree);
    git.text_env(dir, &args, &env).await
}

fn omitted(path: String, reason: OmittedReason, detail: Option<String>) -> Omitted {
    Omitted {
        path,
        reason,
        bytes: None,
        detail,
    }
}

/// Points the three refs at their commits, writes the bundle to `out` (a
/// file of root's), and deletes the refs again (Writing step 1.5).
pub async fn bundle(git: &Git, workspace: &Path, c: &Captured, out: &Path) -> Result<(), String> {
    let dir = workspace.join(&c.path);
    let mut refs = Vec::new();
    if let Some(head) = &c.head_commit {
        refs.push((REF_HEAD, head.as_str()));
    }
    refs.push((REF_WIP_INDEX, c.wip_index_commit.as_str()));
    refs.push((REF_WIP_WORKTREE, c.wip_worktree_commit.as_str()));
    let result = async {
        for (name, commit) in &refs {
            git.text(&dir, &["update-ref", name, commit]).await?;
        }
        let exclude = c.base_commit.as_ref().map(|b| format!("^{b}"));
        let mut args = vec!["bundle", "create", "--quiet", "-"];
        args.extend(refs.iter().map(|(name, _)| *name));
        if let Some(exclude) = &exclude {
            args.push(exclude.as_str());
        }
        git.to_file(&dir, &args, out).await
    }
    .await;
    delete_refs(git, &dir).await;
    result
}

async fn delete_refs(git: &Git, dir: &Path) {
    for name in [REF_HEAD, REF_WIP_INDEX, REF_WIP_WORKTREE] {
        let _ = git.run(dir, &["update-ref", "-d", name], &[], None).await;
    }
}

/// A repository to rebuild, from the manifest.
#[derive(Clone, Debug)]
pub struct ToRestore {
    pub path: String,
    pub remote: Option<String>,
    pub base_commit: Option<String>,
    pub branch: Option<String>,
    pub head_commit: Option<String>,
    pub wip_index_commit: String,
    pub wip_worktree_commit: String,
}

/// Whether `s` is a full commit id.
pub fn is_commit_id(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A branch name the restore may hand to git.
fn valid_branch(b: &str) -> bool {
    !b.is_empty()
        && !b.starts_with('-')
        && !b.contains("..")
        && b.bytes()
            .all(|c| c > b' ' && c != 0x7f && !b"~^:?*[\\".contains(&c))
}

/// Checks what the manifest says of a repository before anything of it is
/// handed to git.
pub fn check(r: &ToRestore) -> Result<(), String> {
    if !super::archive::is_plain_relative(&r.path) || r.path.split('/').any(|p| p == ".git") {
        return Err(format!(
            "the repository path {:?} is not a plain relative path",
            r.path
        ));
    }
    for commit in [r.base_commit.as_deref(), r.head_commit.as_deref()]
        .into_iter()
        .flatten()
        .chain([r.wip_index_commit.as_str(), r.wip_worktree_commit.as_str()])
    {
        if !is_commit_id(commit) {
            return Err(format!("{:?} is not a commit id", commit));
        }
    }
    if let Some(branch) = &r.branch
        && !valid_branch(branch)
    {
        return Err(format!("{branch:?} is not a branch name"));
    }
    if r.remote
        .as_deref()
        .is_some_and(|u| u.starts_with('-') || u.is_empty())
    {
        return Err("the remote is not a URL".to_owned());
    }
    Ok(())
}

/// Rebuilds a repository (Restoring step 2.1 to 2.6) from its bundle, a
/// file of root's.
///
/// Only a remote this machine can reach is cloned: one the bundle depends
/// on (`base_commit` set), or `reachable` (the thread's own). Any other
/// repository, and one whose clone fails while its bundle is complete, is
/// made with `git init`, given its remote's URL back, and taken whole
/// from the bundle.
pub async fn restore(
    git: &Git,
    workspace: &Path,
    r: &ToRestore,
    bundle_file: &Path,
    reachable: Option<&str>,
) -> Result<PathBuf, String> {
    check(r)?;
    let dir = workspace.join(&r.path);
    let clone_from = r.remote.as_deref().filter(|remote| {
        r.base_commit.is_some() || reachable.is_some_and(|reachable| same_remote(remote, reachable))
    });
    let mut cloned = false;
    if let Some(remote) = clone_from {
        let ran = git
            .run(
                workspace,
                &["clone", "--quiet", "--no-checkout", "--", remote, &r.path],
                &[],
                Some(RESTORE_NET_TIMEOUT),
            )
            .await;
        if ran.ok {
            cloned = true;
        } else if r.base_commit.is_some() {
            return Err(format!("cloning {remote}: {}", first_line(&ran.stderr)));
        } else {
            tracing::warn!(
                path = %r.path,
                error = %first_line(&ran.stderr),
                "the clone failed; the repository is taken from its bundle alone"
            );
            // A clone stopped by its timeout may have left files.
            git.ask(Op::Clear {
                dir: dir.clone(),
                keep: Vec::new(),
            })
            .await
            .map_err(|e| format!("{e:#}"))?;
        }
    }
    if cloned {
        if let Some(base) = &r.base_commit
            && !git
                .run(
                    &dir,
                    &["cat-file", "-e", &format!("{base}^{{commit}}")],
                    &[],
                    None,
                )
                .await
                .ok
        {
            let ran = git
                .run(
                    &dir,
                    &[
                        "fetch",
                        "--quiet",
                        "--no-tags",
                        "--no-write-fetch-head",
                        "origin",
                        base,
                    ],
                    &[],
                    Some(RESTORE_NET_TIMEOUT),
                )
                .await;
            if !ran.ok {
                return Err(format!(
                    "fetching the base commit {base}: {}",
                    first_line(&ran.stderr)
                ));
            }
        }
    } else {
        git.text(workspace, &["init", "--quiet", "--", &r.path]).await?;
        if let Some(remote) = &r.remote {
            git.text(&dir, &["remote", "add", "--", "origin", remote]).await?;
        }
    }
    let git_dir = PathBuf::from(git.text(&dir, &["rev-parse", "--absolute-git-dir"]).await?);
    let in_repo = git_dir.join("nanode-restore.bundle");
    let in_repo_str = in_repo.to_string_lossy().into_owned();
    git.op(
        Op::Write {
            path: in_repo.clone(),
            mode: 0o600,
            in_place: false,
        },
        Input::File(bundle_file.to_path_buf()),
        Output::Bytes(0),
    )
    .await
    .map_err(|e| format!("{e:#}"))?;
    let result = async {
        git.text(&dir, &["bundle", "verify", "--quiet", &in_repo_str])
            .await?;
        git.text(
            &dir,
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-write-fetch-head",
                &in_repo_str,
                "refs/nanode/*:refs/nanode/*",
            ],
        )
        .await?;
        match (&r.branch, &r.head_commit) {
            (Some(branch), Some(head)) => {
                git.text(
                    &dir,
                    &[
                        "checkout",
                        "--quiet",
                        "--no-recurse-submodules",
                        "-B",
                        branch,
                        head,
                    ],
                )
                .await?;
            }
            (None, Some(head)) => {
                git.text(
                    &dir,
                    &["checkout", "--quiet", "--no-recurse-submodules", "--detach", head],
                )
                .await?;
            }
            (Some(branch), None) => {
                git.text(&dir, &["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")])
                    .await?;
            }
            (None, None) => {}
        }
        // The tracked files as they were on disk, deletions included, then
        // the index as it was. (capsule.md has `git read-tree <wip_index>`
        // then `git restore --source=<wip_worktree> --worktree -- .`; that
        // leaves a staged deletion's file on disk, untracked, so this
        // order is used instead.)
        git.text(&dir, &["read-tree", "--reset", "-u", &r.wip_worktree_commit])
            .await?;
        git.text(&dir, &["read-tree", &r.wip_index_commit]).await?;
        Ok::<_, String>(())
    }
    .await;
    delete_refs(git, &dir).await;
    let _ = git.ask(Op::Remove { path: in_repo }).await;
    result.map(|()| dir)
}
