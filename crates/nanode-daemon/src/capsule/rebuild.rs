//! Rebuilding a repository from its bundle (capsule.md, Restoring step 2): it
//! is made, from its remote where a restore can count on one, and then
//! filled from the bundle.

use std::path::Path;
use std::time::Duration;

use nanode_proto::capsule::RepoPart;

use super::agentop::{Input, Op, Output};
use super::git::{Git, delete_refs, is_commit_id, same_remote, valid_branch};

/// How long a clone or fetch on restore may take.
const RESTORE_NET_TIMEOUT: Duration = Duration::from_secs(600);

/// Checks what the manifest says of a repository before anything of it is
/// handed to git.
fn check(r: &RepoPart) -> Result<(), String> {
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

/// Makes a repository with no files yet (Restoring step 2.1).
///
/// Only a remote this machine can reach is cloned: one the bundle depends
/// on (`base_commit` set), or `reachable` (the thread's own). Any other
/// repository, and one whose clone fails while its bundle is complete, is
/// made with `git init`, given its remote's URL back, and taken whole
/// from the bundle.
pub async fn make(git: &Git, workspace: &Path, r: &RepoPart, reachable: Option<&str>) -> Result<(), String> {
    check(r)?;
    let clone_from = r.remote.as_deref().filter(|remote| {
        r.base_commit.is_some() || reachable.is_some_and(|reachable| same_remote(remote, reachable))
    });
    let dir = workspace.join(&r.path);
    if let Some(remote) = clone_from {
        let args = ["clone", "--quiet", "--no-checkout", "--", remote, &r.path];
        let ran = git.run(workspace, &args, &[], Some(RESTORE_NET_TIMEOUT)).await;
        if ran.ok {
            return match &r.base_commit {
                Some(base) => have_commit(git, &dir, base).await,
                None => Ok(()),
            };
        }
        if r.base_commit.is_some() {
            return Err(format!("cloning {remote}: {}", ran.error()));
        }
        tracing::warn!(
            path = %r.path,
            error = %ran.error(),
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
    git.text(workspace, &["init", "--quiet", "--", &r.path]).await?;
    if let Some(remote) = &r.remote {
        git.text(&dir, &["remote", "add", "--", "origin", remote]).await?;
    }
    Ok(())
}

/// Fetches the commit `base` when the clone did not bring it.
async fn have_commit(git: &Git, dir: &Path, base: &str) -> Result<(), String> {
    let commit = format!("{base}^{{commit}}");
    if git.run(dir, &["cat-file", "-e", &commit], &[], None).await.ok {
        return Ok(());
    }
    let args = [
        "fetch",
        "--quiet",
        "--no-tags",
        "--no-write-fetch-head",
        "origin",
        base,
    ];
    let ran = git.run(dir, &args, &[], Some(RESTORE_NET_TIMEOUT)).await;
    match ran.ok {
        true => Ok(()),
        false => Err(format!("fetching the base commit {base}: {}", ran.error())),
    }
}

/// Fills a repository [`make`] made from its bundle, a file of root's
/// (Restoring step 2.2 to 2.6).
pub async fn fill(git: &Git, workspace: &Path, r: &RepoPart, bundle: &Path) -> Result<(), String> {
    let dir = workspace.join(&r.path);
    let in_repo = dir.join(".git/nanode-restore.bundle");
    git.op(
        Op::Write {
            path: in_repo.clone(),
            mode: 0o600,
            in_place: false,
        },
        Input::File(bundle.to_path_buf()),
        Output::Bytes(0),
    )
    .await
    .map_err(|e| format!("{e:#}"))?;
    let result = check_out(git, &dir, r, &in_repo.to_string_lossy()).await;
    delete_refs(git, &dir).await;
    let _ = git.ask(Op::Remove { paths: vec![in_repo] }).await;
    result
}

/// Puts the commits, the branch, the files and the index of `r` in place.
async fn check_out(git: &Git, dir: &Path, r: &RepoPart, bundle: &str) -> Result<(), String> {
    git.text(dir, &["bundle", "verify", "--quiet", bundle]).await?;
    let fetch = [
        "fetch",
        "--quiet",
        "--no-tags",
        "--no-write-fetch-head",
        bundle,
        "refs/nanode/*:refs/nanode/*",
    ];
    git.text(dir, &fetch).await?;
    let checkout = ["checkout", "--quiet", "--no-recurse-submodules"];
    let switch: &[&str] = match (&r.branch, &r.head_commit) {
        (Some(branch), Some(head)) => &["-B", branch, head],
        (None, Some(head)) => &["--detach", head],
        (Some(branch), None) => {
            let unborn = format!("refs/heads/{branch}");
            git.text(dir, &["symbolic-ref", "HEAD", &unborn]).await?;
            &[]
        }
        (None, None) => &[],
    };
    if !switch.is_empty() {
        git.text(dir, &[&checkout, switch].concat()).await?;
    }
    // The tracked files as they were on disk, deletions included, then the
    // index as it was. The other way round, with `git restore --worktree`,
    // a staged deletion's file would stay on disk, untracked.
    git.text(dir, &["read-tree", "--reset", "-u", &r.wip_worktree_commit])
        .await?;
    git.text(dir, &["read-tree", &r.wip_index_commit]).await?;
    Ok(())
}
