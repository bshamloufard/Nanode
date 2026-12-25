//! Capturing a repository into two work-in-progress commits and a bundle
//! (capsule.md, Writing step 1): nothing in the user's index, working tree,
//! HEAD, branches or stash changes.

use std::path::{Path, PathBuf};
use std::time::Duration;

use nanode_proto::capsule::{Omitted, OmittedReason, RepoWarning};

use super::agentop::Op;
use super::git::{
    Git, REF_HEAD, REF_WIP_INDEX, REF_WIP_WORKTREE, delete_refs, first_line, same_remote, valid_branch,
};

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
    // Never git's short names: `heads/<name>` where a tag has the same name.
    c.branch = git
        .text(&dir, &["symbolic-ref", "--quiet", "HEAD"])
        .await
        .ok()
        .and_then(|b| b.strip_prefix("refs/heads/").map(str::to_owned));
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
                .text(dir, &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"])
                .await
                .ok()
                .and_then(|b| b.strip_prefix("refs/remotes/origin/").map(str::to_owned)),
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
        .text(
            dir,
            &["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads/"],
        )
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
