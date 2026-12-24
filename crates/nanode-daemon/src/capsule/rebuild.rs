//! Rebuilding a repository from its bundle (capsule.md, Restoring step 2).

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::agentop::{Input, Op, Output};
use super::git::{Git, delete_refs, first_line, is_commit_id, same_remote, valid_branch};

/// How long a clone or fetch on restore may take.
const RESTORE_NET_TIMEOUT: Duration = Duration::from_secs(600);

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
