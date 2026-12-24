//! Building a capsule (capsule.md, Writing steps 1 and 2): every blob of it
//! into a file of root's, and the manifest that names them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::Utc;
use nanode_proto::capsule::{
    BlobFormat, BlobPart, BlobRef, EnvPart, FilesPart, HarnessPart, MANIFEST_SCHEMA, Manifest, Omitted,
    OmittedReason, RepoPart,
};

use super::agentop::{self, Input, Op, Output};
use super::archive::{self, PackReport, PackRequest, Select};
use super::blob::{self, Digested};
use super::session::{MAX_SESSION_BYTES, pack_session};
use super::{Ctx, KeptBundle, Last, Marks, capture, ensure_dirs, git, is_under, recipe};

const MAX_NOTES_BYTES: u64 = 16 * 1024 * 1024;

/// The most repositories captured: with two blobs each, a capsule stays
/// well under the 2,048 blobs `capsule.begin` takes.
const MAX_REPOS: usize = 256;

/// The most `omitted` entries listed, and their most path and detail
/// bytes in all; one `not_listed` entry counts the rest.
const MAX_OMITTED: usize = 1000;
const MAX_OMITTED_BYTES: usize = 1024 * 1024;

/// How long all repositories of one capsule may take together. One that
/// has not started by then is left out and listed: many slow ones must not
/// take the write past what the control plane waits for (5 minutes).
const REPOS_BUDGET: Duration = Duration::from_secs(180);

/// A capsule built and ready to send.
pub struct Built {
    pub manifest: Manifest,
    /// Each blob's file and size.
    pub files: BTreeMap<BlobRef, (PathBuf, u64)>,
    pub fingerprint: String,
    pub bundles: Vec<KeptBundle>,
}

/// A capsule's blobs, built, and what the manifest says of them.
struct Parts {
    repos: Vec<RepoPart>,
    loose_files: Option<FilesPart>,
    session: BlobPart,
    notes: Option<BlobPart>,
    omitted: Vec<Omitted>,
    /// Each blob's file and size.
    files: BTreeMap<BlobRef, (PathBuf, u64)>,
    bundles: Vec<KeptBundle>,
}

/// Builds a capsule (Writing steps 1 and 2). With `repair`, a bundle kept
/// from the last capsule is reused only when its bytes still hash to its
/// name.
pub async fn build(ctx: &Ctx, marks: &Marks, last: &Last, repair: bool) -> Result<Built, String> {
    // The package managers take long to answer and look at nothing the parts
    // are made of, so they are asked meanwhile.
    let installed = recipe::installed(&ctx.git.runner, &ctx.git.env, &ctx.base_dir, marks.steps.clone());
    let (parts, installed) = tokio::try_join!(build_parts(ctx, last, repair), async { Ok(installed.await) })?;
    let Parts {
        repos,
        loose_files,
        session,
        notes,
        omitted,
        files,
        bundles,
    } = parts;
    let env = EnvPart {
        base_image: recipe::base_image(&ctx.base_dir),
        setup_script: None,
        installed,
    };

    let mut manifest = Manifest {
        schema: MANIFEST_SCHEMA,
        thread_id: ctx.thread_id,
        n: None,
        created_at: chrono::DateTime::UNIX_EPOCH,
        at_seq: 0,
        last_input_seq: marks.last_input_seq,
        consumed_input_seqs: marks.consumed_input_seqs.clone(),
        daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
        harness: HarnessPart {
            name: ctx.harness.as_str().to_owned(),
            version: ctx.harness_version.clone(),
            session,
            session_id: ctx.thread_id.to_string(),
        },
        repos,
        loose_files,
        env,
        notes,
        omitted,
        total_bytes: files.values().map(|(_, bytes)| *bytes).sum(),
        running_tasks: marks.running_tasks.clone(),
    };
    // What is compared to skip a write: everything but the time and the
    // event mark. Kept in `last.json` as a hash: the manifest may hold what
    // the agent wrote (a remote's URL).
    let fingerprint = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    let fingerprint = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&fingerprint));
    manifest.created_at = Utc::now();
    manifest.at_seq = marks.at_seq;
    Ok(Built {
        manifest,
        files,
        fingerprint,
        bundles,
    })
}

/// Builds every blob of a capsule.
async fn build_parts(ctx: &Ctx, last: &Last, repair: bool) -> Result<Parts, String> {
    ensure_dirs(ctx).map_err(|e| format!("preparing {}: {e}", ctx.dir().display()))?;
    let work = ctx.work_dir();
    let _ = std::fs::remove_dir_all(&work);
    ensure_dirs(ctx).map_err(|e| format!("preparing {}: {e}", work.display()))?;
    let mut files: BTreeMap<BlobRef, (PathBuf, u64)> = BTreeMap::new();
    let mut omitted: Vec<Omitted> = Vec::new();
    let mut remaining = ctx.total_cap;
    let tmp = |name: &str| work.join(format!("tmp-{name}"));
    let op = |op: Op, input: Input, output: Output| ctx.git.op(op, input, output);

    // 1. The repositories.
    let found = ctx
        .git
        .ask(Op::FindRepos {
            root: ctx.workspace.clone(),
            skip_abs: vec![ctx.home.clone()],
        })
        .await
        .map_err(|e| format!("finding the repositories: {e:#}"))?;
    let paths: Vec<String> = serde_json::from_value(found.answer["repos"].clone()).unwrap_or_default();
    let mut repos = Vec::new();
    let mut bundles = Vec::new();
    // Sorted, so a repository comes before those inside it. One inside
    // another is captured as a repository of its own, unless it is a
    // submodule's checkout (not carried, as the outer one records) or the
    // outer one tracks files in it (listed as `nested_repo`).
    let mut captured: Vec<&str> = Vec::new();
    let mut submodules: Vec<&str> = Vec::new();
    let mut nested: Vec<String> = Vec::new();
    let started = Instant::now();
    for path in &paths {
        if submodules.iter().any(|s| is_under(path, s)) {
            continue;
        }
        if let Some(outer) = captured
            .iter()
            .filter(|c| is_under(path, c))
            .max_by_key(|c| c.len())
        {
            let rel = &path[outer.len() + 1..];
            match git::tracked_under(&ctx.git, &ctx.workspace, outer, rel).await {
                Ok(git::Tracked::Nothing) => {}
                Ok(git::Tracked::Submodule) => {
                    submodules.push(path);
                    continue;
                }
                Ok(git::Tracked::Files) | Err(_) => {
                    omitted.push(Omitted {
                        path: path.clone(),
                        reason: OmittedReason::NestedRepo,
                        bytes: None,
                        detail: Some(format!("{outer} tracks files in it")),
                    });
                    continue;
                }
            }
        }
        // What cannot be carried is left out and listed, never a failed
        // write: an agent must not be able to stop every capsule.
        if repos.len() >= MAX_REPOS {
            omitted.push(not_captured(
                path,
                None,
                format!("more than {MAX_REPOS} repositories"),
            ));
            continue;
        }
        let left = REPOS_BUDGET.saturating_sub(started.elapsed());
        if left.is_zero() {
            omitted.push(not_captured(
                path,
                None,
                "the repositories before it took all the time there is".to_owned(),
            ));
            continue;
        }
        let git = ctx.git.within(left);
        let own = ctx.thread_repo.as_ref();
        let base = own
            .filter(|t| t.path == *path)
            .and_then(|t| t.base_branch.as_deref());
        let reachable = own.map(|t| t.remote.as_str());
        let c = match capture::capture(&git, &ctx.workspace, path, reachable, base).await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(repo = %path, error = %e, "a repository is not captured");
                omitted.push(not_captured(path, None, e));
                continue;
            }
        };
        let key = c.bundle_key();
        let mut reused = last
            .bundles
            .iter()
            .find(|b| b.key == key)
            .filter(|b| ctx.keep_dir().join(b.blob.digest().as_str()).is_file());
        if repair && let Some(kept) = reused {
            let file = ctx.keep_dir().join(kept.blob.digest().as_str());
            let intact = blob::digest_of(&file)
                .await
                .is_ok_and(|found| found.sha256 == *kept.blob.digest() && found.bytes == kept.bytes);
            if !intact {
                tracing::warn!(blob = %kept.blob, "a kept bundle does not match its name; it is built again");
                reused = None;
            }
        }
        let bundle = match reused {
            Some(kept) => kept.clone(),
            None => {
                let out = tmp("bundle");
                if let Err(e) = capture::bundle(&git, &ctx.workspace, &c, &out).await {
                    tracing::warn!(repo = %path, error = %e, "a repository is not captured");
                    omitted.push(not_captured(path, None, e));
                    continue;
                }
                // Git wrote it itself, straight into the file.
                let built = blob::digest_of(&out)
                    .await
                    .map_err(|e| format!("hashing {}: {e}", out.display()))?;
                let (blob, bytes, _) = finish_blob(&out, built, &ctx.keep_dir())?;
                KeptBundle { key, blob, bytes }
            }
        };
        if bundle.bytes > ctx.blob_cap {
            if !last.bundles.iter().any(|b| b.blob == bundle.blob) {
                let _ = std::fs::remove_file(ctx.keep_dir().join(bundle.blob.digest().as_str()));
            }
            omitted.push(not_captured(
                path,
                Some(bundle.bytes),
                format!("its bundle is over the {}-byte blob cap", ctx.blob_cap),
            ));
            continue;
        }
        files.insert(
            bundle.blob.clone(),
            (ctx.keep_dir().join(bundle.blob.digest().as_str()), bundle.bytes),
        );
        bundles.push(bundle.clone());

        let untracked = if c.untracked.is_empty() {
            None
        } else {
            let out = tmp("untracked");
            let request = PackRequest {
                root: ctx.workspace.join(path),
                select: Select::Listed,
                file_cap: ctx.file_cap,
                total_cap: remaining,
                prefix: format!("{path}/"),
            };
            let listed = Input::Bytes(archive::path_list(&c.untracked));
            let packed = git.op(Op::Pack(request), listed, Output::File(out.clone())).await;
            match packed {
                Ok(done) => {
                    let (report, built) = pack_result(done)?;
                    remaining = remaining.saturating_sub(report.bytes);
                    omitted.extend(report.omitted);
                    if report.files == 0 {
                        None
                    } else {
                        let (blob, bytes, file) = finish_blob(&out, built, &work)?;
                        files.insert(blob.clone(), (file, bytes));
                        Some(FilesPart {
                            blob,
                            bytes,
                            format: BlobFormat::TarZstd,
                            files: report.files,
                        })
                    }
                }
                // The repository goes without them, and says so.
                Err(e) => {
                    let e = format!("its untracked files: {e:#}");
                    tracing::warn!(repo = %path, error = %e, "untracked files are not captured");
                    omitted.push(not_captured(path, None, e));
                    None
                }
            }
        };
        omitted.extend(c.omitted.iter().cloned());
        repos.push(RepoPart {
            path: c.path.clone(),
            remote: c.remote.clone(),
            base_branch: c.base_branch.clone(),
            base_commit: c.base_commit.clone(),
            branch: c.branch.clone(),
            head_commit: c.head_commit.clone(),
            pushed: c.pushed,
            bundle: BlobPart {
                blob: bundle.blob,
                bytes: bundle.bytes,
                format: BlobFormat::GitBundle,
            },
            wip_index_commit: c.wip_index_commit.clone(),
            wip_worktree_commit: c.wip_worktree_commit.clone(),
            untracked,
            warnings: c.warnings.clone(),
        });
        captured.push(path);
        nested.extend(c.nested);
    }
    // A repository git saw inside another that was not found (in a cache
    // directory, say) is listed, never dropped silently.
    for path in nested {
        if !captured.contains(&path.as_str()) && !omitted.iter().any(|o| o.path == path) {
            omitted.push(Omitted {
                path,
                reason: OmittedReason::NestedRepo,
                bytes: None,
                detail: None,
            });
        }
    }

    // Files outside any repository.
    let out = tmp("loose");
    let done = op(
        Op::Pack(PackRequest {
            root: ctx.workspace.clone(),
            select: Select::Walk {
                skip: paths.clone(),
                skip_abs: vec![ctx.home.clone()],
            },
            file_cap: ctx.file_cap,
            total_cap: remaining,
            prefix: String::new(),
        }),
        Input::None,
        Output::File(out.clone()),
    )
    .await
    .map_err(|e| format!("packing the loose files: {e:#}"))?;
    let (report, built) = pack_result(done)?;
    omitted.extend(report.omitted);
    let loose_files = if report.files == 0 {
        None
    } else {
        let (blob, bytes, file) = finish_blob(&out, built, &work)?;
        files.insert(blob.clone(), (file, bytes));
        Some(FilesPart {
            blob,
            bytes,
            format: BlobFormat::TarZstd,
            files: report.files,
        })
    };

    // 2. The session log, to its last complete line, redacted. One that
    // would pass the blob cap keeps its beginning, to a line, and the rest
    // is listed: Pi resumes from an earlier point rather than no capsule.
    // (The margin covers the archive's headers and zstd's worst case.)
    let cap = MAX_SESSION_BYTES.min(ctx.blob_cap.saturating_sub(ctx.blob_cap / 64 + 4096));
    let thread = ctx.thread_id.to_string();
    let found = op(
        Op::FindSession {
            dir: ctx.sessions_dir.clone(),
            id: thread.clone(),
        },
        Input::None,
        Output::Bytes(0),
    )
    .await
    .map_err(|e| format!("finding the session: {e:#}"))?;
    let name = found.answer["name"].as_str().map(str::to_owned);
    let (name, log, len) = match name {
        Some(found) => {
            // Archived under its file name alone (a Claude Code transcript
            // is found in a project directory).
            let name = found.rsplit('/').next().unwrap_or(&found).to_owned();
            let found = ctx.sessions_dir.join(&found);
            let read = op(
                Op::Read {
                    path: found,
                    max_bytes: cap,
                    cut: true,
                },
                Input::None,
                Output::Bytes(cap),
            )
            .await
            .map_err(|e| format!("reading the session: {e:#}"))?;
            let len = read.answer["len"].as_u64();
            (name, read.bytes, len)
        }
        // No session yet (no turn has run): an empty log.
        None => (format!("{thread}.jsonl"), Vec::new(), None),
    };
    let out = tmp("session");
    let packed = {
        let (name, redactor, out) = (name.clone(), ctx.redactor.clone(), out.clone());
        tokio::task::spawn_blocking(move || pack_session(&name, &log, cap, &redactor, &out))
            .await
            .map_err(|e| format!("packing the session: {e}"))?
            .map_err(|e| format!("packing the session: {e}"))?
    };
    if packed.cut || len.is_some_and(|len| len > cap) {
        omitted.push(not_captured(
            &name,
            len,
            format!("the session log past its first {} bytes", packed.len),
        ));
    }
    let (blob, bytes, file) = finish_blob(&out, packed.archive, &work)?;
    files.insert(blob.clone(), (file, bytes));
    let session = BlobPart {
        blob,
        bytes,
        format: BlobFormat::TarZstd,
    };

    // The notes.
    let read = op(
        Op::Read {
            path: ctx.notes.clone(),
            max_bytes: MAX_NOTES_BYTES,
            cut: false,
        },
        Input::None,
        Output::Bytes(MAX_NOTES_BYTES),
    )
    .await;
    let notes = match read {
        Ok(done) if !done.bytes.is_empty() => {
            let out = tmp("notes");
            let built = blob::copy_into(done.bytes.as_slice(), &out)
                .await
                .map_err(|e| format!("writing {}: {e}", out.display()))?;
            let (blob, bytes, file) = finish_blob(&out, built, &work)?;
            files.insert(blob.clone(), (file, bytes));
            Some(BlobPart {
                blob,
                bytes,
                format: BlobFormat::Text,
            })
        }
        Ok(_) => None,
        Err(e) => {
            tracing::warn!(error = format!("{e:#}"), "the notes are not captured");
            let name = ctx.notes.file_name().unwrap_or_default().to_string_lossy();
            omitted.push(not_captured(&name, None, format!("{e:#}")));
            None
        }
    };

    // Past the per-capsule cap, the largest repositories are left out.
    let part_bytes = |r: &RepoPart| r.bundle.bytes + r.untracked.as_ref().map_or(0, |u| u.bytes);
    let mut total_bytes: u64 = files.values().map(|(_, b)| *b).sum();
    while total_bytes > ctx.capsule_cap {
        let Some(i) = (0..repos.len()).max_by_key(|&i| part_bytes(&repos[i])) else {
            return Err(format!(
                "the capsule is {total_bytes} bytes, over the {}-byte cap, with no repository to leave out",
                ctx.capsule_cap
            ));
        };
        let r = repos.remove(i);
        omitted.push(not_captured(
            &r.path,
            Some(part_bytes(&r)),
            format!("the capsule would pass its {}-byte cap", ctx.capsule_cap),
        ));
        // A blob goes unless another part has the same bytes.
        let mut used: Vec<&BlobRef> = vec![&session.blob];
        used.extend(notes.as_ref().map(|n| &n.blob));
        used.extend(loose_files.as_ref().map(|l| &l.blob));
        for other in &repos {
            used.push(&other.bundle.blob);
            used.extend(other.untracked.as_ref().map(|u| &u.blob));
        }
        files.retain(|blob, _| used.contains(&blob));
        bundles.retain(|b| {
            let keep = used.contains(&&b.blob);
            if !keep && !last.bundles.iter().any(|old| old.blob == b.blob) {
                let _ = std::fs::remove_file(ctx.keep_dir().join(b.blob.digest().as_str()));
            }
            keep
        });
        total_bytes = files.values().map(|(_, b)| *b).sum();
    }
    Ok(Parts {
        repos,
        loose_files,
        session,
        notes,
        omitted: bound_omitted(omitted),
        files,
        bundles,
    })
}

/// Moves a built file to `dir/<digest>` and returns its reference.
fn finish_blob(tmp: &Path, built: Digested, dir: &Path) -> Result<(BlobRef, u64, PathBuf), String> {
    let path = dir.join(built.sha256.as_str());
    std::fs::rename(tmp, &path).map_err(|e| format!("keeping {}: {e}", path.display()))?;
    Ok((BlobRef::from_digest(built.sha256), built.bytes, path))
}

/// What an [`Op::Pack`] into a file reported and wrote.
fn pack_result(done: agentop::Done) -> Result<(PackReport, Digested), String> {
    let report = serde_json::from_value(done.answer).map_err(|e| format!("a pack report: {e}"))?;
    let built = done.written.ok_or("a pack wrote no file")?;
    Ok((report, built))
}

/// An `omitted` entry for something left out whole.
fn not_captured(path: &str, bytes: Option<u64>, detail: String) -> Omitted {
    Omitted {
        path: path.to_owned(),
        reason: OmittedReason::NotCaptured,
        bytes,
        detail: Some(detail),
    }
}

/// `omitted` cut to [`MAX_OMITTED`] entries and [`MAX_OMITTED_BYTES`],
/// with one entry counting the rest, so the manifest stays small however
/// many files an agent makes. What was left out whole is listed first.
fn bound_omitted(mut omitted: Vec<Omitted>) -> Vec<Omitted> {
    let size = |o: &Omitted| o.path.len() + o.detail.as_ref().map_or(0, String::len);
    if omitted.len() > MAX_OMITTED || omitted.iter().map(size).sum::<usize>() > MAX_OMITTED_BYTES {
        omitted.sort_by_key(|o| !matches!(o.reason, OmittedReason::NotCaptured | OmittedReason::NestedRepo));
    }
    let mut used = 0;
    let keep = omitted
        .iter()
        .position(|o| {
            used += size(o);
            used > MAX_OMITTED_BYTES
        })
        .unwrap_or(omitted.len())
        .min(MAX_OMITTED);
    if keep < omitted.len() {
        let rest = omitted.len() - keep;
        omitted.truncate(keep);
        omitted.push(Omitted {
            path: ".".to_owned(),
            reason: OmittedReason::NotListed,
            bytes: None,
            detail: Some(format!("{rest} more entries")),
        });
    }
    omitted
}
