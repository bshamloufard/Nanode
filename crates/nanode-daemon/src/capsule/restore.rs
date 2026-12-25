//! Restoring a capsule (capsule.md, Restoring steps 1 to 4): the blobs are
//! downloaded and checked into root's directory, then every repository,
//! the loose files, the notes and the session are rebuilt by the agent
//! user. Input marks, `restore.done` and the recipe are the core's.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use nanode_proto::Secret;
use nanode_proto::capsule::{BlobRef, Manifest, OmittedReason, RepoPart};

use super::agentop::{Input, Op, Output};
use super::archive::{UnpackReport, UnpackRequest};
use super::nesting::is_under;
use super::session::{joined_session, rewrite_cwd};
use super::{Ctx, git, rebuild, transfer};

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
    if !manifest.schema_agrees() {
        // Never the end of a conversation as if it were all of it.
        return Err("the manifest's session segments were lost on the way".to_owned());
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
    let _ = tokio::fs::remove_dir_all(&dir).await;
    let made = tokio::fs::create_dir(&dir).await;
    made.map_err(|e| format!("preparing {}: {e}", dir.display()))?;
    let result = restore_in(ctx, manifest, urls, &dir, pi_cwd, client).await;
    let _ = tokio::fs::remove_dir_all(&dir).await;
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
    write_file(ctx, &ctx.notes, true, Input::Bytes(Vec::new()))
        .await
        .map_err(|e| format!("clearing the notes: {e}"))
}

async fn restore_in(
    ctx: &Ctx,
    manifest: &Manifest,
    urls: &BTreeMap<BlobRef, Secret>,
    dir: &Path,
    pi_cwd: impl Fn() -> PathBuf,
    client: &reqwest::Client,
) -> Result<Restored, String> {
    let blobs = Downloads { dir };
    // 1 and 2. The blobs, and meanwhile the repositories that lie in no
    // other: a clone asks the remote, and needs none of the blobs. Then all
    // are filled, each before those inside it.
    let mut repos: Vec<_> = manifest.repos.iter().collect();
    repos.sort_by(|a, b| a.path.cmp(&b.path));
    let (inside, outer): (Vec<&RepoPart>, Vec<&RepoPart>) = repos
        .iter()
        .copied()
        .partition(|repo| repos.iter().any(|other| is_under(&repo.path, &other.path)));
    tokio::try_join!(blobs.fetch(manifest, urls, client), make_all(ctx, &outer))?;
    let mut warnings = Vec::new();
    for repo in repos {
        if inside.contains(&repo) {
            make_all(ctx, &[repo]).await?;
        }
        fill(ctx, repo, &blobs, &mut warnings).await?;
    }

    // 3. The loose files, never into a repository.
    if let Some(loose) = &manifest.loose_files {
        let refuse = manifest.repos.iter().map(|r| r.path.clone()).collect();
        let refused = unpack(ctx, &ctx.workspace, refuse, &blobs.file(&loose.blob))
            .await
            .map_err(|e| format!("unpacking the loose files: {e}"))?;
        warnings.extend(refused);
    }

    // 4. The notes, into the file set-up made, and the session.
    if let Some(notes) = &manifest.notes {
        let notes = Input::File(blobs.file(&notes.blob));
        write_file(ctx, &ctx.notes, true, notes)
            .await
            .map_err(|e| format!("restoring the notes: {e}"))?;
    }
    let segments = manifest.harness.segments();
    let session = segments.map(|segment| blobs.file(&segment.blob)).collect();
    restore_session(ctx, session, pi_cwd()).await?;

    // What the writer had to leave out whole is said, not only listed.
    for o in &manifest.omitted {
        if matches!(o.reason, OmittedReason::NotCaptured | OmittedReason::NestedRepo) {
            let why = o.detail.as_deref().unwrap_or(o.reason.as_str());
            warnings.push(format!("{}: not in the capsule: {why}", o.path));
        }
    }
    let setup_script = match &manifest.env.setup_script {
        Some(script) => tokio::fs::read(blobs.file(&script.blob)).await.ok(),
        None => None,
    };
    let secret_files = manifest
        .omitted
        .iter()
        .filter(|o| o.reason == OmittedReason::SecretFile)
        .map(|o| o.path.clone())
        .collect();
    Ok(Restored {
        warnings,
        secret_files,
        setup_script,
    })
}

/// The blobs of a capsule in root's directory, each under its digest.
struct Downloads<'a> {
    dir: &'a Path,
}

impl Downloads<'_> {
    fn file(&self, blob: &BlobRef) -> PathBuf {
        self.dir.join(blob.digest().as_str())
    }

    /// Downloads every blob the manifest names and checks it.
    async fn fetch(
        &self,
        manifest: &Manifest,
        urls: &BTreeMap<BlobRef, Secret>,
        client: &reqwest::Client,
    ) -> Result<(), String> {
        let mut sizes: BTreeMap<&BlobRef, u64> = BTreeMap::new();
        let env = &manifest.env;
        let session = manifest.harness.segments();
        let single = manifest.notes.iter().chain(&env.setup_script);
        let bundles = manifest.repos.iter().map(|repo| &repo.bundle);
        for part in session.chain(single).chain(bundles) {
            sizes.insert(&part.blob, part.bytes);
        }
        let untracked = manifest.repos.iter().filter_map(|repo| repo.untracked.as_ref());
        for part in untracked.chain(&manifest.loose_files) {
            sizes.insert(&part.blob, part.bytes);
        }
        let downloads = sizes.into_iter().map(|(blob, bytes)| async move {
            let url = urls
                .get(blob)
                .ok_or_else(|| format!("no download URL for {blob}"))?;
            transfer::download(client, url.expose(), &self.file(blob), blob.digest(), bytes)
                .await
                .map_err(|e| format!("downloading {blob}: {e}"))
        });
        transfer::a_few_at_once(downloads).await
    }
}

/// Makes repositories, one after another, with no files yet (Restoring step
/// 2.1).
async fn make_all(ctx: &Ctx, repos: &[&RepoPart]) -> Result<(), String> {
    let reachable = ctx.thread_repo.as_ref().map(|t| t.remote.as_str());
    for repo in repos {
        rebuild::make(&ctx.git, &ctx.workspace, repo, reachable)
            .await
            .map_err(|e| format!("restoring {}: {e}", repo.path))?;
    }
    Ok(())
}

/// Fills a repository that was made, its untracked files included (Restoring
/// steps 2.2 to 2.7).
async fn fill(
    ctx: &Ctx,
    repo: &RepoPart,
    blobs: &Downloads<'_>,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    rebuild::fill(&ctx.git, &ctx.workspace, repo, &blobs.file(&repo.bundle.blob))
        .await
        .map_err(|e| format!("restoring {}: {e}", repo.path))?;
    warnings.extend(repo.warnings.iter().map(|w| format!("{}: {w}", repo.path)));
    if let Some(untracked) = &repo.untracked {
        let root = ctx.workspace.join(&repo.path);
        let refused = unpack(ctx, &root, Vec::new(), &blobs.file(&untracked.blob))
            .await
            .map_err(|e| format!("unpacking the untracked files of {}: {e}", repo.path))?;
        warnings.extend(refused.iter().map(|r| format!("{}: {r}", repo.path)));
    }
    Ok(())
}

/// The session log whose segments are in `blobs`, where the harness that
/// starts in `cwd` finds it.
async fn restore_session(ctx: &Ctx, blobs: Vec<PathBuf>, cwd: PathBuf) -> Result<(), String> {
    let (read, cwd) = tokio::task::spawn_blocking(move || {
        let cwd = std::fs::canonicalize(&cwd).unwrap_or(cwd);
        (joined_session(&blobs), cwd)
    })
    .await
    .map_err(|e| format!("the session blob: {e}"))?;
    let (name, log) = read?;
    let (path, log) = if ctx.harness == nanode_proto::Harness::ClaudeCode {
        // Claude Code is resumed from the transcript's path: it goes in
        // the project directory of the directory it runs in.
        let dir = ctx.sessions_dir.join(crate::claude::project_name(&cwd));
        ctx.git
            .ask(Op::MakeDir { path: dir.clone() })
            .await
            .map_err(|e| format!("restoring the session: {e:#}"))?;
        (dir.join(&name), log)
    } else {
        // Pi resumes a session whose header names its directory.
        (ctx.sessions_dir.join(&name), rewrite_cwd(&log, &cwd)?)
    };
    write_file(ctx, &path, false, Input::Bytes(log))
        .await
        .map_err(|e| format!("restoring the session: {e}"))
}

/// Writes a private file of the agent's.
async fn write_file(ctx: &Ctx, path: &Path, in_place: bool, input: Input) -> Result<(), String> {
    let write = Op::Write {
        path: path.to_owned(),
        mode: 0o600,
        in_place,
    };
    let written = ctx.git.op(write, input, Output::Bytes(0)).await;
    written.map(drop).map_err(|e| format!("{e:#}"))
}

/// Unpacks an archive into `root`, never under the paths in `refuse`; the
/// entries refused, with the reasons.
async fn unpack(ctx: &Ctx, root: &Path, refuse: Vec<String>, archive: &Path) -> Result<Vec<String>, String> {
    let request = UnpackRequest {
        root: root.to_owned(),
        refuse,
    };
    let archive = Input::File(archive.to_owned());
    let done = ctx.git.op(Op::Unpack(request), archive, Output::Bytes(0)).await;
    let report = done.and_then(|done| done.answer::<UnpackReport>());
    report.map(|r| r.refused).map_err(|e| format!("{e:#}"))
}
