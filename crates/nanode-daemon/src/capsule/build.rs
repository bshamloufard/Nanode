//! Building a capsule (capsule.md, Writing steps 1 and 2): every blob of it
//! into a file of root's, and the manifest that names them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::Utc;
use nanode_proto::capsule::{
    BlobFormat, BlobPart, BlobRef, EnvPart, FilesPart, HarnessPart, Manifest, Omitted, OmittedReason,
    RepoPart,
};

use super::agentop::{Done, Input, Op, Output, SessionFile};
use super::archive::{self, PackReport, PackRequest, Select};
use super::blob::{self, Digested};
use super::capture::{self, Captured};
use super::git::Git;
use super::nesting::{Nesting, Place};
use super::session::{MAX_SESSION_BYTES, Sealed, SessionLog, single_file_archive};
use super::{Ctx, KeptBlob, Last, Marks, ensure_dirs, omitted, recipe};

/// The largest notes file captured.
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
    pub bundles: Vec<KeptBlob>,
    pub segments: Vec<KeptBlob>,
}

/// Builds a capsule (Writing steps 1 and 2). With `repair`, a blob kept
/// from the last capsule is reused only when its bytes still hash to its
/// name.
pub async fn build(ctx: &Ctx, marks: &Marks, last: &Last, repair: bool) -> Result<Built, String> {
    let mut parts = Builder {
        ctx,
        last,
        repair,
        work: ctx.work_dir(),
        remaining: ctx.total_cap,
        files: BTreeMap::new(),
        omitted: Vec::new(),
        bundles: Vec::new(),
        segments: Vec::new(),
    };
    // The package managers take long to answer and look at nothing the parts
    // are made of, so they are asked meanwhile.
    let installed = recipe::installed(&ctx.git.runner, &ctx.git.env, &ctx.base_dir, marks.steps.clone());
    let (named, installed) = tokio::try_join!(parts.build(), async { Ok(installed.await) })?;
    let Builder {
        files,
        omitted,
        bundles,
        segments,
        ..
    } = parts;

    let harness = HarnessPart {
        name: ctx.harness.as_str().to_owned(),
        version: ctx.harness_version.clone(),
        session_sealed: named.session_sealed,
        session: named.session,
        session_id: ctx.thread_id.to_string(),
    };
    let mut manifest = Manifest {
        schema: harness.schema(),
        thread_id: ctx.thread_id,
        n: None,
        created_at: chrono::DateTime::UNIX_EPOCH,
        at_seq: 0,
        last_input_seq: marks.last_input_seq,
        consumed_input_seqs: marks.consumed_input_seqs.clone(),
        daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
        harness,
        repos: named.repos,
        loose_files: named.loose_files,
        env: EnvPart {
            base_image: recipe::base_image(&ctx.base_dir),
            setup_script: None,
            installed,
        },
        notes: named.notes,
        omitted: bound_omitted(omitted),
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
        segments,
    })
}

/// What the manifest says of a capsule's blobs.
struct Named {
    repos: Vec<RepoPart>,
    loose_files: Option<FilesPart>,
    session_sealed: Vec<BlobPart>,
    session: BlobPart,
    notes: Option<BlobPart>,
}

impl Named {
    /// Every blob named.
    fn blobs(&self) -> Vec<&BlobRef> {
        let mut blobs = vec![&self.session.blob];
        blobs.extend(self.session_sealed.iter().map(|s| &s.blob));
        blobs.extend(self.notes.as_ref().map(|n| &n.blob));
        blobs.extend(self.loose_files.as_ref().map(|l| &l.blob));
        for repo in &self.repos {
            blobs.push(&repo.bundle.blob);
            blobs.extend(repo.untracked.as_ref().map(|u| &u.blob));
        }
        blobs
    }
}

/// Builds a capsule's blobs, one part after another, and keeps count of what
/// they hold and what is left out.
struct Builder<'a> {
    ctx: &'a Ctx,
    last: &'a Last,
    /// Kept blobs are checked before they are used again.
    repair: bool,
    /// Where the blobs are built.
    work: PathBuf,
    /// The bytes of untracked and loose files still allowed.
    remaining: u64,
    /// Each blob's file and size.
    files: BTreeMap<BlobRef, (PathBuf, u64)>,
    omitted: Vec<Omitted>,
    bundles: Vec<KeptBlob>,
    segments: Vec<KeptBlob>,
}

impl Builder<'_> {
    async fn build(&mut self) -> Result<Named, String> {
        let ctx = self.ctx;
        let _ = tokio::fs::remove_dir_all(&self.work).await;
        ensure_dirs(ctx).map_err(|e| format!("preparing {}: {e}", self.work.display()))?;
        let paths = ctx
            .git
            .find_repos(&ctx.workspace, &ctx.home)
            .await
            .map_err(|e| format!("finding the repositories: {e:#}"))?;
        let repos = self.repositories(&paths).await?;
        let loose_files = self.loose_files(paths).await?;
        // After the files, so that the session is never older than they are.
        let (session_sealed, session) = self.session().await?;
        let mut named = Named {
            repos,
            loose_files,
            session_sealed,
            session,
            notes: self.notes().await?,
        };
        self.fit(&mut named)?;
        Ok(named)
    }

    /// The repositories at `paths`, which are sorted.
    async fn repositories(&mut self, paths: &[String]) -> Result<Vec<RepoPart>, String> {
        let ctx = self.ctx;
        let mut repos = Vec::new();
        let mut nesting = Nesting::default();
        let mut seen_inside: Vec<String> = Vec::new();
        let started = Instant::now();
        for path in paths {
            match nesting.place(&ctx.git, &ctx.workspace, path).await {
                Place::Own => {}
                Place::Submodule => continue,
                Place::Tracked(outer) => {
                    let detail = format!("{outer} tracks files in it");
                    self.omit(path.clone(), OmittedReason::NestedRepo, None, Some(detail));
                    continue;
                }
            }
            // What cannot be carried is left out and listed, never a failed
            // write: an agent must not be able to stop every capsule.
            if repos.len() >= MAX_REPOS {
                self.not_captured(path, None, format!("more than {MAX_REPOS} repositories"));
                continue;
            }
            let left = REPOS_BUDGET.saturating_sub(started.elapsed());
            if left.is_zero() {
                let why = "the repositories before it took all the time there is";
                self.not_captured(path, None, why.to_owned());
                continue;
            }
            if let Some((repo, nested)) = self.repository(path, &ctx.git.within(left)).await? {
                repos.push(repo);
                nesting.took(path);
                seen_inside.extend(nested);
            }
        }
        // A repository git saw inside another that was not found (in a cache
        // directory, say) is listed, never dropped silently.
        for path in seen_inside {
            if !nesting.has(&path) && !self.omitted.iter().any(|o| o.path == path) {
                self.omit(path, OmittedReason::NestedRepo, None, None);
            }
        }
        Ok(repos)
    }

    /// One repository, and the repositories git saw inside it; `None` when it
    /// is left out.
    async fn repository(&mut self, path: &str, git: &Git) -> Result<Option<(RepoPart, Vec<String>)>, String> {
        let own = self.ctx.thread_repo.as_ref();
        let base = own
            .filter(|t| t.path == path)
            .and_then(|t| t.base_branch.as_deref());
        let reachable = own.map(|t| t.remote.as_str());
        let c = match capture::capture(git, &self.ctx.workspace, path, reachable, base).await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(repo = %path, error = %e, "a repository is not captured");
                self.not_captured(path, None, e);
                return Ok(None);
            }
        };
        let Some(bundle) = self.bundle(git, &c).await? else {
            return Ok(None);
        };
        let untracked = self.untracked(git, &c).await?;
        self.omitted.extend(c.omitted);
        let repo = RepoPart {
            path: c.path,
            remote: c.remote,
            base_branch: c.base_branch,
            base_commit: c.base_commit,
            branch: c.branch,
            head_commit: c.head_commit,
            pushed: c.pushed,
            bundle,
            wip_index_commit: c.wip_index_commit,
            wip_worktree_commit: c.wip_worktree_commit,
            untracked,
            warnings: c.warnings,
        };
        Ok(Some((repo, c.nested)))
    }

    /// A repository's bundle: the last capsule's when it holds the same
    /// commits. `None` when the repository is left out for it.
    async fn bundle(&mut self, git: &Git, c: &Captured) -> Result<Option<BlobPart>, String> {
        let ctx = self.ctx;
        let key = c.bundle_key();
        let bundle = match self.kept(&self.last.bundles, &key).await {
            Some(kept) => kept,
            None => {
                let out = self.tmp("bundle");
                if let Err(e) = capture::bundle(git, &ctx.workspace, c, &out).await {
                    tracing::warn!(repo = %c.path, error = %e, "a repository is not captured");
                    self.not_captured(&c.path, None, e);
                    return Ok(None);
                }
                // Git wrote it itself, straight into the file.
                let built = blob::digest_of(&out)
                    .await
                    .map_err(|e| format!("hashing {}: {e}", out.display()))?;
                let bytes = built.bytes;
                let (blob, _) = keep(&out, built, &ctx.keep_dir()).await?;
                KeptBlob { key, blob, bytes }
            }
        };
        if bundle.bytes > ctx.blob_cap {
            let why = format!("its bundle is over the {}-byte blob cap", ctx.blob_cap);
            self.not_captured(&c.path, Some(bundle.bytes), why);
            let _ = tokio::fs::remove_file(ctx.kept(&bundle.blob)).await;
            return Ok(None);
        }
        let part = BlobPart {
            blob: bundle.blob.clone(),
            bytes: bundle.bytes,
            format: BlobFormat::GitBundle,
        };
        let file = ctx.kept(&bundle.blob);
        self.files.insert(bundle.blob.clone(), (file, bundle.bytes));
        self.bundles.push(bundle);
        Ok(Some(part))
    }

    /// The blob made of `key` that was kept from the last capsule.
    async fn kept(&self, last: &[KeptBlob], key: &str) -> Option<KeptBlob> {
        let kept = last.iter().find(|b| b.key == key)?;
        let file = self.ctx.kept(&kept.blob);
        if self.repair {
            let found = blob::digest_of(&file).await;
            if !found.is_ok_and(|found| found.sha256 == *kept.blob.digest() && found.bytes == kept.bytes) {
                tracing::warn!(blob = %kept.blob, "a kept blob does not match its name; it is built again");
                return None;
            }
        }
        file.is_file().then(|| kept.clone())
    }

    /// A repository's untracked files. When they cannot be packed, the
    /// repository goes without them, and says so.
    async fn untracked(&mut self, git: &Git, c: &Captured) -> Result<Option<FilesPart>, String> {
        if c.untracked.is_empty() {
            return Ok(None);
        }
        let request = PackRequest {
            root: self.ctx.workspace.join(&c.path),
            select: Select::Listed,
            file_cap: self.ctx.file_cap,
            total_cap: self.remaining,
            prefix: format!("{}/", c.path),
        };
        let out = self.tmp("untracked");
        let listed = Input::Bytes(archive::path_list(&c.untracked));
        match git.op(Op::Pack(request), listed, Output::File(out.clone())).await {
            Ok(done) => self.packed(done, &out).await,
            Err(e) => {
                let e = format!("its untracked files: {e:#}");
                tracing::warn!(repo = %c.path, error = %e, "untracked files are not captured");
                self.not_captured(&c.path, None, e);
                Ok(None)
            }
        }
    }

    /// The files outside the repositories at `repos`.
    async fn loose_files(&mut self, repos: Vec<String>) -> Result<Option<FilesPart>, String> {
        let ctx = self.ctx;
        let request = PackRequest {
            root: ctx.workspace.clone(),
            select: Select::Walk {
                skip: repos,
                skip_abs: vec![ctx.home.clone()],
            },
            file_cap: ctx.file_cap,
            total_cap: self.remaining,
            prefix: String::new(),
        };
        let out = self.tmp("loose");
        let done = ctx
            .git
            .op(Op::Pack(request), Input::None, Output::File(out.clone()))
            .await
            .map_err(|e| format!("packing the loose files: {e:#}"))?;
        self.packed(done, &out).await
    }

    /// The part an [`Op::Pack`] into `out` made; `None` when it took no file.
    async fn packed(&mut self, done: Done, out: &Path) -> Result<Option<FilesPart>, String> {
        let report: PackReport = done.answer().map_err(|e| format!("a pack report: {e}"))?;
        let built = done.written.ok_or("a pack wrote no file")?;
        self.remaining = self.remaining.saturating_sub(report.bytes);
        self.omitted.extend(report.omitted);
        if report.files == 0 {
            return Ok(None);
        }
        let part = self.add(out, built, BlobFormat::TarZstd).await?;
        Ok(Some(FilesPart {
            blob: part.blob,
            bytes: part.bytes,
            format: part.format,
            files: report.files,
        }))
    }

    /// The session log's sealed segments and its open one: to its last
    /// complete line, redacted. One that would pass the blob cap keeps its
    /// beginning, to a line, and the rest is listed: Pi resumes from an earlier
    /// point rather than no capsule.
    async fn session(&mut self) -> Result<(Vec<BlobPart>, BlobPart), String> {
        let ctx = self.ctx;
        // The margin covers the archive's headers and zstd's worst case.
        let cap = MAX_SESSION_BYTES.min(ctx.blob_cap.saturating_sub(ctx.blob_cap / 64 + 4096));
        let thread = ctx.thread_id.to_string();
        let find = Op::ReadSession {
            dir: ctx.sessions_dir.clone(),
            id: thread.clone(),
            max_bytes: cap,
        };
        let read = ctx
            .git
            .op(find, Input::None, Output::Bytes(cap))
            .await
            .map_err(|e| format!("reading the session: {e:#}"))?;
        let found: SessionFile = read.answer().map_err(|e| format!("reading the session: {e}"))?;
        // Archived under its file name alone (a Claude Code transcript is
        // found in a project directory). With no session yet (no turn has
        // run), an empty log.
        let name = match &found.name {
            Some(name) => name.rsplit('/').next().unwrap_or(name).to_owned(),
            None => format!("{thread}.jsonl"),
        };
        let log = {
            let (name, redactor, segment) = (name.clone(), ctx.redactor.clone(), ctx.session_segment);
            tokio::task::spawn_blocking(move || SessionLog::read(&name, &read.bytes, cap, segment, &redactor))
                .await
                .map_err(|e| format!("reading the session: {e}"))?
        };
        if log.cut || found.len.is_some_and(|len| len > cap) {
            let why = format!("the session log past its first {} bytes", log.len());
            self.not_captured(&name, found.len, why);
        }
        let mut sealed = Vec::with_capacity(log.sealed.len());
        for segment in log.sealed {
            sealed.push(self.sealed_segment(&name, segment).await?);
        }
        let out = self.tmp("session");
        let open = pack_session(&name, log.open, &out).await?;
        Ok((sealed, self.add(&out, open, BlobFormat::TarZstd).await?))
    }

    /// A sealed segment of the session log: the last capsule's when it held
    /// the same text.
    async fn sealed_segment(&mut self, name: &str, segment: Sealed) -> Result<BlobPart, String> {
        let Sealed { key, text } = segment;
        let kept = match self.kept(&self.last.segments, &key).await {
            Some(kept) => kept,
            None => {
                let out = self.tmp("segment");
                let built = pack_session(name, text, &out).await?;
                let bytes = built.bytes;
                let (blob, _) = keep(&out, built, &self.ctx.keep_dir()).await?;
                KeptBlob { key, blob, bytes }
            }
        };
        let part = BlobPart {
            blob: kept.blob.clone(),
            bytes: kept.bytes,
            format: BlobFormat::TarZstd,
        };
        let file = self.ctx.kept(&kept.blob);
        self.files.insert(kept.blob.clone(), (file, kept.bytes));
        self.segments.push(kept);
        Ok(part)
    }

    /// The notes, when there are any.
    async fn notes(&mut self) -> Result<Option<BlobPart>, String> {
        let ctx = self.ctx;
        let read = Op::Read {
            path: ctx.notes.clone(),
            max_bytes: MAX_NOTES_BYTES,
        };
        match ctx
            .git
            .op(read, Input::None, Output::Bytes(MAX_NOTES_BYTES))
            .await
        {
            Ok(done) if done.bytes.is_empty() => Ok(None),
            Ok(done) => {
                let out = self.tmp("notes");
                let built = blob::copy_into(done.bytes.as_slice(), &out)
                    .await
                    .map_err(|e| format!("writing {}: {e}", out.display()))?;
                self.add(&out, built, BlobFormat::Text).await.map(Some)
            }
            Err(e) => {
                tracing::warn!(error = format!("{e:#}"), "the notes are not captured");
                let name = ctx.notes.file_name().unwrap_or_default().to_string_lossy();
                self.not_captured(&name, None, format!("{e:#}"));
                Ok(None)
            }
        }
    }

    /// Leaves out the largest repositories until the capsule is within its
    /// cap.
    fn fit(&mut self, named: &mut Named) -> Result<(), String> {
        let cap = self.ctx.capsule_cap;
        let part_bytes = |r: &RepoPart| r.bundle.bytes + r.untracked.as_ref().map_or(0, |u| u.bytes);
        loop {
            let total: u64 = self.files.values().map(|(_, bytes)| *bytes).sum();
            if total <= cap {
                return Ok(());
            }
            let repos = &mut named.repos;
            let Some(largest) = (0..repos.len()).max_by_key(|&i| part_bytes(&repos[i])) else {
                return Err(format!(
                    "the capsule is {total} bytes, over the {cap}-byte cap, with no repository to leave out"
                ));
            };
            let repo = repos.remove(largest);
            let why = format!("the capsule would pass its {cap}-byte cap");
            self.not_captured(&repo.path, Some(part_bytes(&repo)), why);
            // A blob goes unless another part has the same bytes.
            let used = named.blobs();
            self.files.retain(|blob, _| used.contains(&blob));
            self.bundles.retain(|bundle| used.contains(&&bundle.blob));
        }
    }

    /// Makes the file built at `tmp` a blob of the capsule.
    async fn add(&mut self, tmp: &Path, built: Digested, format: BlobFormat) -> Result<BlobPart, String> {
        let bytes = built.bytes;
        let (blob, file) = keep(tmp, built, &self.work).await?;
        self.files.insert(blob.clone(), (file, bytes));
        Ok(BlobPart { blob, bytes, format })
    }

    fn tmp(&self, name: &str) -> PathBuf {
        self.work.join(format!("tmp-{name}"))
    }

    fn omit(&mut self, path: String, reason: OmittedReason, bytes: Option<u64>, detail: Option<String>) {
        self.omitted.push(omitted(path, reason, bytes, detail));
    }

    /// Lists something left out whole.
    fn not_captured(&mut self, path: &str, bytes: Option<u64>, why: String) {
        self.omit(path.to_owned(), OmittedReason::NotCaptured, bytes, Some(why));
    }
}

/// Packs `text`, a segment of the session file `name`, into `out`.
async fn pack_session(name: &str, text: String, out: &Path) -> Result<Digested, String> {
    let (name, out) = (name.to_owned(), out.to_owned());
    tokio::task::spawn_blocking(move || single_file_archive(&name, text.as_bytes(), &out))
        .await
        .map_err(|e| format!("packing the session: {e}"))?
        .map_err(|e| format!("packing the session: {e}"))
}

/// Moves a built file to `dir/<digest>`; its reference and new path.
async fn keep(tmp: &Path, built: Digested, dir: &Path) -> Result<(BlobRef, PathBuf), String> {
    let path = dir.join(built.sha256.as_str());
    tokio::fs::rename(tmp, &path)
        .await
        .map_err(|e| format!("keeping {}: {e}", path.display()))?;
    Ok((BlobRef::from_digest(built.sha256), path))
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
