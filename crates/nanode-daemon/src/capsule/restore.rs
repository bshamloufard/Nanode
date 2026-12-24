//! Restoring a capsule (capsule.md, Restoring steps 1 to 4): the blobs are
//! downloaded and checked into root's directory, then every repository,
//! the loose files, the notes and the session are rebuilt by the agent
//! user. Input marks, `restore.done` and the recipe are the core's.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use nanode_proto::Secret;
use nanode_proto::capsule::{BlobRef, Manifest, OmittedReason};

use super::agentop::{Input, Op, Output};
use super::archive::{UnpackReport, UnpackRequest};
use super::{Ctx, git, transfer};

/// The largest session file taken from a capsule.
const MAX_SESSION_BYTES: u64 = 512 * 1024 * 1024;

/// What a restore brought back, and what it could not.
#[derive(Clone, Debug, Default)]
pub struct Restored {
    /// For `restore.done.warnings`: refused entries, dropped merge states.
    pub warnings: Vec<String>,
    /// Paths omitted as `secret_file`, for the `files_not_restored` notice.
    pub secret_files: Vec<String>,
    /// The setup script, when the manifest has one, for the recipe.
    pub setup_script: Option<Vec<u8>>,
}

/// Where a restore keeps its downloads.
fn download_dir(ctx: &Ctx) -> PathBuf {
    ctx.dir().join("restore")
}

/// Restores `manifest` into the workspace. `pi_cwd` is the directory Pi
/// will start in: the session header's `cwd` is set to it. `Err` is a
/// failure of steps 1 to 4 (`restore.done` with `ok: false`).
///
/// `clear` is set when an earlier restore in this machine started and did
/// not finish: what it left in the workspace, the session directory and
/// the notes is removed first, so this one starts as on a fresh machine.
pub async fn restore(
    ctx: &Ctx,
    manifest: &Manifest,
    urls: &BTreeMap<BlobRef, Secret>,
    pi_cwd: impl Fn() -> PathBuf,
    client: &reqwest::Client,
    clear: bool,
) -> Result<Restored, String> {
    if !manifest.schema_is_known() {
        return Err(format!(
            "the manifest's schema {} is newer than this daemon's",
            manifest.schema
        ));
    }
    if manifest.thread_id != ctx.thread_id {
        return Err("the manifest is of another thread".to_owned());
    }
    // Unpacking and checking out a whole workspace is given longer.
    let ctx = &Ctx {
        git: git::Git {
            limit: git::RESTORE_COMMAND_LIMIT,
            ..ctx.git.clone()
        },
        ..ctx.clone()
    };
    super::ensure_dirs(ctx).map_err(|e| format!("preparing {}: {e}", ctx.dir().display()))?;
    if clear {
        clear_leftovers(ctx).await?;
    }
    let dir = download_dir(ctx);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).map_err(|e| format!("preparing {}: {e}", dir.display()))?;
    let result = restore_in(ctx, manifest, urls, &dir, pi_cwd, client).await;
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// Removes, as the agent user, what an unfinished restore wrote: the
/// workspace's contents (never the daemon's own directory, should it lie
/// inside), the session directory's, and the notes.
async fn clear_leftovers(ctx: &Ctx) -> Result<(), String> {
    tracing::warn!("an earlier restore did not finish; clearing what it left");
    for dir in [&ctx.workspace, &ctx.sessions_dir] {
        ctx.git
            .ask(Op::Clear {
                dir: dir.clone(),
                keep: vec![ctx.home.clone()],
            })
            .await
            .map_err(|e| format!("clearing {}: {e:#}", dir.display()))?;
    }
    ctx.git
        .op(
            Op::Write {
                path: ctx.notes.clone(),
                mode: 0o600,
                in_place: true,
            },
            Input::Bytes(Vec::new()),
            Output::Bytes(0),
        )
        .await
        .map_err(|e| format!("clearing the notes: {e:#}"))?;
    Ok(())
}

async fn restore_in(
    ctx: &Ctx,
    manifest: &Manifest,
    urls: &BTreeMap<BlobRef, Secret>,
    dir: &Path,
    pi_cwd: impl Fn() -> PathBuf,
    client: &reqwest::Client,
) -> Result<Restored, String> {
    // 1. Every blob, checked.
    let mut sizes: BTreeMap<BlobRef, u64> = BTreeMap::new();
    let parts = [
        Some(&manifest.harness.session),
        manifest.notes.as_ref(),
        manifest.env.setup_script.as_ref(),
    ];
    for part in parts.into_iter().flatten() {
        sizes.insert(part.blob.clone(), part.bytes);
    }
    for repo in &manifest.repos {
        sizes.insert(repo.bundle.blob.clone(), repo.bundle.bytes);
        if let Some(u) = &repo.untracked {
            sizes.insert(u.blob.clone(), u.bytes);
        }
    }
    if let Some(l) = &manifest.loose_files {
        sizes.insert(l.blob.clone(), l.bytes);
    }
    let downloads = sizes.iter().map(|(blob, bytes)| async move {
        let url = urls
            .get(blob)
            .ok_or_else(|| format!("no download URL for {blob}"))?;
        let out = dir.join(blob.digest().as_str());
        transfer::download(client, url.expose(), &out, blob.digest(), *bytes)
            .await
            .map_err(|e| format!("downloading {blob}: {e}"))
    });
    transfer::a_few_at_once(downloads).await?;
    let file = |blob: &BlobRef| dir.join(blob.digest().as_str());
    let op = |op: Op, input: Input| ctx.git.op(op, input, Output::Bytes(0));
    let mut restored = Restored::default();

    // 2. The repositories, each before those inside it.
    let mut warnings = Vec::new();
    let mut repos: Vec<_> = manifest.repos.iter().collect();
    repos.sort_by(|a, b| a.path.cmp(&b.path));
    for repo in repos {
        let to = git::ToRestore {
            path: repo.path.clone(),
            remote: repo.remote.clone(),
            base_commit: repo.base_commit.clone(),
            branch: repo.branch.clone(),
            head_commit: repo.head_commit.clone(),
            wip_index_commit: repo.wip_index_commit.clone(),
            wip_worktree_commit: repo.wip_worktree_commit.clone(),
        };
        let reachable = ctx.thread_repo.as_ref().map(|t| t.remote.as_str());
        let repo_dir = git::restore(&ctx.git, &ctx.workspace, &to, &file(&repo.bundle.blob), reachable)
            .await
            .map_err(|e| format!("restoring {}: {e}", repo.path))?;
        for w in &repo.warnings {
            warnings.push(format!("{}: {w}", repo.path));
        }
        if let Some(untracked) = &repo.untracked {
            let done = op(
                Op::Unpack(UnpackRequest {
                    root: repo_dir,
                    refuse: Vec::new(),
                }),
                Input::File(file(&untracked.blob)),
            )
            .await
            .map_err(|e| format!("unpacking the untracked files of {}: {e:#}", repo.path))?;
            let report: UnpackReport =
                serde_json::from_value(done.answer).map_err(|e| format!("an unpack report: {e}"))?;
            for r in report.refused {
                warnings.push(format!("{}: {r}", repo.path));
            }
        }
    }

    // 3. The loose files, never into a repository.
    if let Some(loose) = &manifest.loose_files {
        let done = op(
            Op::Unpack(UnpackRequest {
                root: ctx.workspace.clone(),
                refuse: manifest.repos.iter().map(|r| r.path.clone()).collect(),
            }),
            Input::File(file(&loose.blob)),
        )
        .await
        .map_err(|e| format!("unpacking the loose files: {e:#}"))?;
        let report: UnpackReport =
            serde_json::from_value(done.answer).map_err(|e| format!("an unpack report: {e}"))?;
        warnings.extend(report.refused);
    }

    // 4. The notes, into the file set-up made, and the session.
    if let Some(notes) = &manifest.notes {
        op(
            Op::Write {
                path: ctx.notes.clone(),
                mode: 0o600,
                in_place: true,
            },
            Input::File(file(&notes.blob)),
        )
        .await
        .map_err(|e| format!("restoring the notes: {e:#}"))?;
    }
    let blob = file(&manifest.harness.session.blob);
    let (name, log) = tokio::task::spawn_blocking(move || session_from(&blob))
        .await
        .map_err(|e| format!("the session blob: {e}"))??;
    let cwd = pi_cwd();
    let cwd = std::fs::canonicalize(&cwd).unwrap_or(cwd);
    let (path, log) = if ctx.harness == nanode_proto::Harness::ClaudeCode {
        // Claude Code is resumed from the transcript's path: it goes in
        // the project directory of the directory it runs in.
        let dir = ctx.sessions_dir.join(crate::claude::project_name(&cwd));
        op(Op::MakeDir { path: dir.clone() }, Input::None)
            .await
            .map_err(|e| format!("restoring the session: {e:#}"))?;
        (dir.join(&name), log)
    } else {
        // Pi resumes a session whose header names its directory.
        (ctx.sessions_dir.join(&name), rewrite_cwd(&log, &cwd)?)
    };
    op(
        Op::Write {
            path,
            mode: 0o600,
            in_place: false,
        },
        Input::Bytes(log),
    )
    .await
    .map_err(|e| format!("restoring the session: {e:#}"))?;

    if let Some(script) = &manifest.env.setup_script {
        restored.setup_script = std::fs::read(file(&script.blob)).ok();
    }
    // What the writer had to leave out whole is said, not only listed.
    for o in &manifest.omitted {
        if matches!(o.reason, OmittedReason::NotCaptured | OmittedReason::NestedRepo) {
            let why = o.detail.as_deref().unwrap_or(o.reason.as_str());
            warnings.push(format!("{}: not in the capsule: {why}", o.path));
        }
    }
    restored.warnings = warnings;
    restored.secret_files = manifest
        .omitted
        .iter()
        .filter(|o| o.reason == OmittedReason::SecretFile)
        .map(|o| o.path.clone())
        .collect();
    Ok(restored)
}

/// The session file in a session blob: its name and bytes. The blob is
/// root's own download; nothing of it is written anywhere by root. Blocking.
pub fn session_from(path: &Path) -> Result<(String, Vec<u8>), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("opening the session blob: {e}"))?;
    let decoder = zstd::stream::Decoder::new(file).map_err(|e| format!("the session blob: {e}"))?;
    let mut archive = tar::Archive::new(decoder);
    let entries = archive.entries().map_err(|e| format!("the session blob: {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("the session blob: {e}"))?;
        if entry.header().entry_type() != tar::EntryType::Regular {
            continue;
        }
        let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let plain =
            !name.is_empty() && !name.contains('/') && !name.starts_with('.') && name.ends_with(".jsonl");
        if !plain {
            continue;
        }
        let mut bytes = Vec::new();
        (&mut entry)
            .take(MAX_SESSION_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("the session blob: {e}"))?;
        if bytes.len() as u64 > MAX_SESSION_BYTES {
            return Err("the session is too large".to_owned());
        }
        return Ok((name, bytes));
    }
    Err("the session blob holds no session file".to_owned())
}

/// The session with its header's `cwd` set to `cwd` (harness-pi.md,
/// Launch): Pi resumes only a session whose header names the directory it
/// starts in. An empty log stays empty.
pub fn rewrite_cwd(log: &[u8], cwd: &Path) -> Result<Vec<u8>, String> {
    if log.is_empty() {
        return Ok(Vec::new());
    }
    let end = log.iter().position(|b| *b == b'\n').unwrap_or(log.len());
    let mut header: serde_json::Value =
        serde_json::from_slice(&log[..end]).map_err(|e| format!("the session header does not parse: {e}"))?;
    if header["type"] != "session" {
        return Err("the session has no header".to_owned());
    }
    header["cwd"] = serde_json::Value::String(cwd.to_string_lossy().into_owned());
    let mut out = serde_json::to_vec(&header).map_err(|e| e.to_string())?;
    out.extend_from_slice(&log[end..]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_cwd_is_rewritten_and_the_rest_kept() {
        let log =
            b"{\"type\":\"session\",\"version\":3,\"id\":\"t\",\"cwd\":\"/old\"}\n{\"type\":\"message\"}\n";
        let out = rewrite_cwd(log, Path::new("/new/place")).expect("rewrite");
        let text = String::from_utf8(out).expect("utf-8");
        let mut lines = text.lines();
        let header: serde_json::Value = serde_json::from_str(lines.next().expect("header")).expect("json");
        assert_eq!(header["cwd"], "/new/place");
        assert_eq!(header["id"], "t");
        assert_eq!(lines.next(), Some("{\"type\":\"message\"}"));
        assert!(text.ends_with('\n'));
        assert!(rewrite_cwd(b"{\"type\":\"message\"}\n", Path::new("/x")).is_err());
    }
}
