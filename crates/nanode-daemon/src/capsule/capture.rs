//! Capturing a repository into two work-in-progress commits and a bundle
//! (capsule.md, Writing step 1): nothing in the user's index, working tree,
//! HEAD, branches or stash changes.
//!
//! Every git command is a program started as the agent user, so what one
//! command can answer is not asked with two, and what does not wait for
//! another runs beside it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use nanode_proto::capsule::{Omitted, OmittedReason, RepoWarning};

use super::agentop::{Copied, Op};
use super::git::{Git, REF_HEAD, REF_WIP_INDEX, REF_WIP_WORKTREE, delete_refs, same_remote, valid_branch};
use super::omitted;

/// The author and committer of the work-in-progress commits.
const WIP_NAME: &str = "nanode";
const WIP_EMAIL: &str = "nanode@invalid";

/// How long the fetch of the base branch may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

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
    let (git_dir, head, remote) = tokio::join!(
        git.text(&dir, &["rev-parse", "--absolute-git-dir"]),
        head(git, &dir),
        git.text(&dir, &["config", "--get", "remote.origin.url"]),
    );
    let git_dir = PathBuf::from(git_dir?);
    let remote = remote.ok().filter(|r| !r.is_empty());

    // The remote is asked while the local work is done: neither looks at
    // what the other changes (a remote-tracking ref; a copy of the index).
    let (base, local) = tokio::join!(
        remote_state(git, &dir, &head, remote.as_deref(), reachable, default_base),
        async {
            // An error of the listings waits: when both fail, the capsule
            // always lists the same one.
            let left = async { Ok(left_out(git, &dir, path, &head).await) };
            tokio::try_join!(wip_commits(git, &dir, &git_dir, &head), left)
        },
    );
    let (wip, left) = local?;
    let left = left?;
    Ok(Captured {
        path: path.to_owned(),
        remote,
        base_branch: base.branch,
        base_commit: base.commit,
        branch: head.branch,
        head_commit: head.commit,
        pushed: base.pushed,
        wip_index_commit: wip.index,
        wip_worktree_commit: wip.worktree,
        // The operation in progress is not carried.
        warnings: match wip.unmerged {
            true => vec![RepoWarning::MergeStateDropped],
            false => Vec::new(),
        },
        omitted: left.omitted,
        untracked: left.untracked,
        nested: left.nested,
    })
}

/// Where a repository's `HEAD` is.
#[derive(Default)]
struct Head {
    /// Absent before the first commit.
    commit: Option<String>,
    /// The committer date of `commit`, in seconds.
    date: Option<String>,
    /// Absent when `HEAD` is detached.
    branch: Option<String>,
    /// The names of all branches but `branch`.
    others: Vec<String>,
}

/// Reads `HEAD` and the branches, with one command when a branch with a
/// commit is checked out.
async fn head(git: &Git, dir: &Path) -> Head {
    // Names in full: a branch's short name is `heads/<name>` where a tag
    // has the same name.
    let format = "--format=%(HEAD)%(objectname) %(committerdate:unix) %(refname:lstrip=2)";
    let mut head = Head::default();
    match git.text(dir, &["for-each-ref", format, "refs/heads/"]).await {
        Ok(list) => {
            for line in list.lines() {
                let mut fields = line.trim_start().splitn(3, ' ');
                let (Some(commit), Some(date), Some(name)) = (fields.next(), fields.next(), fields.next())
                else {
                    continue;
                };
                match commit.strip_prefix('*') {
                    Some(commit) => {
                        head.commit = Some(commit.to_owned());
                        head.date = Some(date.to_owned());
                        head.branch = Some(name.to_owned());
                    }
                    None => head.others.push(name.to_owned()),
                }
            }
        }
        // A branch whose commit is missing must not hide the others.
        Err(_) => {
            let names = ["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads/"];
            let list = git.text(dir, &names).await.unwrap_or_default();
            head.others = list.lines().map(str::to_owned).collect();
        }
    }
    if head.commit.is_none() {
        // Detached, or on a branch with no commit yet.
        let (commit, branch) = tokio::join!(
            git.text(
                dir,
                &[
                    "log",
                    "-1",
                    "--no-show-signature",
                    "--format=%H %ct",
                    "HEAD",
                    "--"
                ]
            ),
            git.text(dir, &["symbolic-ref", "--quiet", "HEAD"]),
        );
        if let Some((commit, date)) = commit.as_deref().ok().and_then(|c| c.split_once(' ')) {
            head.commit = Some(commit.to_owned());
            head.date = Some(date.to_owned());
        }
        head.branch = branch
            .ok()
            .and_then(|b| b.strip_prefix("refs/heads/").map(str::to_owned));
        head.others.retain(|other| Some(other) != head.branch.as_ref());
    }
    head
}

/// What the remote has of a repository.
#[derive(Default)]
struct RemoteState {
    /// The base branch and the merge base with it: both or neither.
    branch: Option<String>,
    commit: Option<String>,
    /// The remote's branch of the same name is at the head's commit.
    pushed: bool,
}

/// Fetches the base branch of a repository whose remote a restore can count
/// on, and finds where the work left it (Writing step 1.1).
async fn remote_state(
    git: &Git,
    dir: &Path,
    head: &Head,
    remote: Option<&str>,
    reachable: Option<&str>,
    default_base: Option<&str>,
) -> RemoteState {
    let Some(remote) = remote else {
        return RemoteState::default();
    };
    let base = match reachable.is_some_and(|reachable| same_remote(remote, reachable)) {
        true => fetched_base(git, dir, default_base).await,
        false => None,
    };
    // Read after the fetch, which may have moved them.
    let merge_base = async {
        let (commit, base) = (head.commit.as_deref()?, base.as_deref()?);
        let tracking = format!("refs/remotes/origin/{base}");
        let found = git.text(dir, &["merge-base", commit, &tracking]).await.ok()?;
        Some(found).filter(|commit| !commit.is_empty())
    };
    let pushed = async {
        let (Some(branch), Some(commit)) = (&head.branch, &head.commit) else {
            return false;
        };
        let tracking = format!("refs/remotes/origin/{branch}");
        git.text(dir, &["rev-parse", "--verify", "--quiet", &tracking])
            .await
            .is_ok_and(|theirs| theirs == *commit)
    };
    let (commit, pushed) = tokio::join!(merge_base, pushed);
    RemoteState {
        branch: base.filter(|_| commit.is_some()),
        commit,
        pushed,
    }
}

/// The base branch (`default`, else the remote's own default), when it could
/// be fetched just now: a restore could not count on it otherwise.
async fn fetched_base(git: &Git, dir: &Path, default: Option<&str>) -> Option<String> {
    let base = match default {
        Some(base) => base.to_owned(),
        None => {
            let args = ["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"];
            let default = git.text(dir, &args).await.ok()?;
            default.strip_prefix("refs/remotes/origin/")?.to_owned()
        }
    };
    if !valid_branch(&base) {
        return None;
    }
    // The remote-tracking ref is updated.
    let refspec = format!("+refs/heads/{base}:refs/remotes/origin/{base}");
    let args = [
        "fetch",
        "--quiet",
        "--no-tags",
        "--no-write-fetch-head",
        "origin",
        &refspec,
    ];
    let fetched = git.run(dir, &args, &[], Some(FETCH_TIMEOUT)).await;
    fetched.ok.then_some(base)
}

/// The work-in-progress commits of a repository.
struct Wip {
    index: String,
    worktree: String,
    /// The index had unmerged entries: both commits hold the working tree.
    unmerged: bool,
}

/// Writes the work-in-progress commits (Writing steps 1.2 to 1.4).
async fn wip_commits(git: &Git, dir: &Path, git_dir: &Path, head: &Head) -> Result<Wip, String> {
    // Both trees are written from copies of the index: even `write-tree`
    // may rewrite the index it reads (its cached trees).
    let copy = git_dir.join("nanode-capsule-index");
    let trees = trees(git, dir, &git_dir.join("index"), &copy).await;
    let _ = git.ask(Op::Remove { paths: vec![copy] }).await;
    let (index_tree, worktree_tree) = trees?;
    // The date of both commits is the head's, so an unchanged workspace
    // gives the same ids.
    let date = format!("@{} +0000", head.date.as_deref().unwrap_or("0"));
    let index = commit_tree(
        git,
        dir,
        &date,
        index_tree.as_ref().unwrap_or(&worktree_tree),
        head.commit.as_deref(),
        "nanode wip index",
    )
    .await?;
    let worktree = commit_tree(
        git,
        dir,
        &date,
        &worktree_tree,
        Some(&index),
        "nanode wip worktree",
    )
    .await?;
    Ok(Wip {
        index,
        worktree,
        unmerged: index_tree.is_none(),
    })
}

/// The tree of the index (none when it has unmerged entries) and the tree of
/// the tracked files as they are on disk, both written from `copy`.
async fn trees(git: &Git, dir: &Path, index: &Path, copy: &Path) -> Result<(Option<String>, String), String> {
    // With no index yet there is no copy either, and git starts an empty
    // one.
    let copied = git
        .ask(Op::Copy {
            from: index.to_owned(),
            to: copy.to_owned(),
        })
        .await;
    copied
        .and_then(|done| done.answer::<Copied>())
        .map_err(|e| format!("copying the index: {e:#}"))?;
    let copy = copy.to_string_lossy();
    let with_copy = [("GIT_INDEX_FILE", copy.as_ref())];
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
    Ok((index_tree.ok(), worktree_tree))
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

/// What the work-in-progress commits do not hold.
#[derive(Default)]
struct LeftOut {
    omitted: Vec<Omitted>,
    untracked: Vec<String>,
    nested: Vec<String>,
}

/// Lists what the commits do not hold. A listing git refuses is left out,
/// except that of the untracked files, which the capsule must have.
async fn left_out(git: &Git, dir: &Path, path: &str, head: &Head) -> Result<LeftOut, String> {
    let status = [
        "status",
        "--ignored=traditional",
        "--untracked-files=normal",
        "--porcelain",
        "-z",
    ];
    let (ignored, stashes, tracked, lfs, untracked) = tokio::join!(
        git.run(dir, &status, &[], None),
        git.run(dir, &["stash", "list", "-z", "--format=%gd: %gs"], &[], None),
        git.run(dir, &["ls-files", "--stage", "-z"], &[], None),
        git.run(dir, &["ls-files", "-z", "--", ":(attr:filter=lfs)"], &[], None),
        git.run(
            dir,
            &["ls-files", "--others", "--exclude-standard", "-z"],
            &[],
            None
        ),
    );
    if !untracked.ok {
        return Err(format!("listing untracked files: {}", untracked.error()));
    }

    let mut left = LeftOut::default();
    let inside = |p: &[u8]| format!("{path}/{}", String::from_utf8_lossy(p));
    let mut omit = |path: String, reason, detail| left.omitted.push(omitted(path, reason, None, detail));
    // In this order always: the order is part of what tells one capsule
    // from the next.
    for entry in ignored.entries() {
        if let Some(p) = entry.strip_prefix(b"!! ") {
            let p = p.strip_suffix(b"/").unwrap_or(p);
            omit(inside(p), OmittedReason::Ignored, None);
        }
    }
    for stash in stashes.entries() {
        let stash = String::from_utf8_lossy(stash).into_owned();
        omit(path.to_owned(), OmittedReason::Stash, Some(stash));
    }
    for branch in &head.others {
        omit(path.to_owned(), OmittedReason::Branch, Some(branch.clone()));
    }
    for entry in tracked.entries().filter(|e| e.starts_with(b"160000 ")) {
        if let Some(tab) = entry.iter().position(|b| *b == b'\t') {
            omit(inside(&entry[tab + 1..]), OmittedReason::Submodule, None);
        }
    }
    let lfs = lfs.entries().count();
    if lfs > 0 {
        let objects = format!("{lfs} LFS objects");
        omit(path.to_owned(), OmittedReason::Lfs, Some(objects));
    }
    // Git lists a directory holding a repository of its own as `dir/`.
    for entry in untracked.entries() {
        match (entry.strip_suffix(b"/"), std::str::from_utf8(entry)) {
            (Some(nested), _) => left.nested.push(inside(nested)),
            (None, Ok(name)) => left.untracked.push(name.to_owned()),
            (None, Err(_)) => {
                let detail = "its name is not UTF-8".to_owned();
                omit(inside(entry), OmittedReason::NotCaptured, Some(detail));
            }
        }
    }
    Ok(left)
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
    let updates: String = refs
        .iter()
        .map(|(name, commit)| format!("update {name} {commit}\n"))
        .collect();
    let result = async {
        git.update_refs(&dir, &updates).await?;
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
