//! The capsule writer and restorer (`docs/contracts/capsule.md`).
//!
//! Writing builds every part into a file of root's under
//! `$NANODE_HOME/capsule/`, hashes it, asks the control plane which blobs it
//! lacks, uploads those to the signed URLs it gets, and commits the
//! manifest. Whatever reads or writes the agent's files does so as the
//! agent user (`agentop`, `git`); root only handles its own copies.

pub mod agentop;
pub mod archive;
mod blob;
mod build;
mod capture;
pub mod git;
mod rebuild;
pub mod recipe;
pub mod restore;
pub mod schedule;
mod session;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod timing;
pub mod transfer;

use std::path::{Path, PathBuf};

use nanode_proto::ErrorInfo;
use nanode_proto::capsule::BlobRef;
use nanode_proto::daemon::{
    BlobSize, CapsuleBegin, CapsuleBeginResult, CapsuleCommit, CapsuleCommitResult, DaemonCall,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use self::build::{Built, build};
use crate::redact::Redactor;

/// `untracked_file_cap` unless `config.limits` gives one.
pub const DEFAULT_FILE_CAP: u64 = 5 * 1024 * 1024;
/// `untracked_total_cap` unless `config.limits` gives one.
pub const DEFAULT_TOTAL_CAP: u64 = 50 * 1024 * 1024;
/// The per-blob cap (daemon-protocol.md, Quotas) unless `config.limits`
/// gives `capsule_blob_cap`.
pub const DEFAULT_BLOB_CAP: u64 = 512 * 1024 * 1024;
/// The per-capsule cap unless `config.limits` gives `capsule_total_cap`.
pub const DEFAULT_CAPSULE_CAP: u64 = 2048 * 1024 * 1024;

/// What the writer and restorer work with.
#[derive(Clone)]
pub struct Ctx {
    pub home: PathBuf,
    pub workspace: PathBuf,
    /// Where the harness keeps its session: Pi's session directory, or
    /// Claude Code's `projects` directory (one directory per working
    /// directory, the transcript `<thread>.jsonl` in it).
    pub sessions_dir: PathBuf,
    /// The harness whose session the capsule carries.
    pub harness: nanode_proto::Harness,
    pub notes: PathBuf,
    pub git: git::Git,
    pub thread_id: Uuid,
    pub harness_version: String,
    pub redactor: Redactor,
    pub file_cap: u64,
    pub total_cap: u64,
    /// The caps storage enforces: what would pass them is left out and
    /// listed, so an agent cannot make every write fail.
    pub blob_cap: u64,
    pub capsule_cap: u64,
    /// The thread's own repository.
    pub thread_repo: Option<ThreadRepo>,
    /// The image's base lists ([`recipe::BASE_DIR`] except in tests).
    pub base_dir: PathBuf,
}

/// The thread's own repository (`welcome.config.repo`).
#[derive(Clone, Debug)]
pub struct ThreadRepo {
    /// Its directory in the workspace.
    pub path: String,
    pub base_branch: Option<String>,
    /// Its canonical remote: the only remote a fresh machine is known to
    /// reach (through the git proxy), so the only one a restore clones.
    pub remote: String,
}

impl Ctx {
    /// Root's directory for capsule files.
    pub fn dir(&self) -> PathBuf {
        self.home.join("capsule")
    }

    fn keep_dir(&self) -> PathBuf {
        self.dir().join("keep")
    }

    fn work_dir(&self) -> PathBuf {
        self.dir().join("work")
    }
}

/// The caps `config.limits` sets, else the contract's defaults.
pub fn caps(limits: &serde_json::Map<String, Value>) -> (u64, u64) {
    let get = |name: &str, default: u64| limits.get(name).and_then(Value::as_u64).unwrap_or(default);
    (
        get("untracked_file_cap", DEFAULT_FILE_CAP),
        get("untracked_total_cap", DEFAULT_TOTAL_CAP),
    )
}

/// The per-blob and per-capsule caps `config.limits` sets, else the
/// contract's defaults.
pub fn quota_caps(limits: &serde_json::Map<String, Value>) -> (u64, u64) {
    let get = |name: &str, default: u64| limits.get(name).and_then(Value::as_u64).unwrap_or(default);
    (
        get("capsule_blob_cap", DEFAULT_BLOB_CAP),
        get("capsule_total_cap", DEFAULT_CAPSULE_CAP),
    )
}

/// Makes root's capsule directories, mode 0700. `$NANODE_HOME` is root's,
/// so nothing the agent can change is on the way.
pub fn ensure_dirs(ctx: &Ctx) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    for dir in [ctx.dir(), ctx.keep_dir(), ctx.work_dir()] {
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// The marks a capsule records, taken from the core when a write starts.
#[derive(Clone, Debug, Default)]
pub struct Marks {
    pub at_seq: i64,
    pub last_input_seq: i64,
    pub consumed_input_seqs: Vec<i64>,
    pub steps: Vec<String>,
    /// The background tasks running, scrubbed of secrets.
    pub running_tasks: Vec<nanode_proto::capsule::RunningTask>,
}

/// What is remembered of the last capsule: its number, what it held (to
/// skip a write when nothing changed), and its bundles (to reuse them).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Last {
    pub n: Option<i64>,
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub bundles: Vec<KeptBundle>,
}

/// A bundle of the last capsule, kept at `keep/<digest>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptBundle {
    pub key: String,
    pub blob: BlobRef,
    pub bytes: u64,
}

impl Last {
    /// Reads `capsule/last.json`; nothing when it is missing or unreadable.
    pub fn load(ctx_dir: &Path) -> Self {
        std::fs::read(ctx_dir.join("last.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save(&self, ctx_dir: &Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(self).map_err(std::io::Error::other)?;
        crate::files::write_atomic(&ctx_dir.join("last.json"), &bytes, 0o600)
    }
}

/// How a write ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Written {
    /// Nothing changed since the last capsule.
    Skipped {
        n: Option<i64>,
    },
    Committed {
        n: i64,
        uploaded: usize,
    },
}

/// Asks the control plane, through the core.
#[derive(Clone)]
pub struct Caller {
    pub tx: mpsc::UnboundedSender<(DaemonCall, oneshot::Sender<Result<Value, ErrorInfo>>)>,
}

impl Caller {
    async fn call(&self, call: DaemonCall) -> Result<Value, String> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send((call, reply))
            .map_err(|_| "the daemon is stopping".to_owned())?;
        match answer.await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(format!("{}: {}", e.code, e.message)),
            Err(_) => Err("the daemon is stopping".to_owned()),
        }
    }
}

/// Whether the relative path `path` lies inside the directory `dir`.
pub(crate) fn is_under(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

/// Writes a capsule (Writing steps 1 to 5). Returns how it ended, and what
/// to remember of it. A `repair` write is never skipped: the stored capsule
/// is known to be bad, so it asks for what storage lacks and commits even
/// when nothing changed (daemon-protocol.md, `capsule.write`).
pub async fn write(
    ctx: &Ctx,
    marks: &Marks,
    last: Last,
    repair: bool,
    caller: &Caller,
    client: &reqwest::Client,
) -> (Result<Written, String>, Last) {
    let built = match build(ctx, marks, &last, repair).await {
        Ok(built) => built,
        Err(e) => return (Err(e), last),
    };
    if !repair && last.n.is_some() && last.fingerprint.as_deref() == Some(built.fingerprint.as_str()) {
        let _ = std::fs::remove_dir_all(ctx.work_dir());
        return (Ok(Written::Skipped { n: last.n }), last);
    }
    let result = send(&built, caller, client).await;
    let _ = std::fs::remove_dir_all(ctx.work_dir());
    match result {
        Ok((n, uploaded)) => {
            // Only the new capsule's bundles are kept.
            for old in &last.bundles {
                if !built.bundles.iter().any(|b| b.blob == old.blob) {
                    let _ = std::fs::remove_file(ctx.keep_dir().join(old.blob.digest().as_str()));
                }
            }
            let now = Last {
                n: Some(n),
                fingerprint: Some(built.fingerprint),
                bundles: built.bundles,
            };
            if let Err(e) = now.save(&ctx.dir()) {
                tracing::warn!(error = %e, "cannot save capsule/last.json");
            }
            (Ok(Written::Committed { n, uploaded }), now)
        }
        Err(e) => {
            // New bundles that no capsule refers to go.
            for b in &built.bundles {
                if !last.bundles.iter().any(|old| old.blob == b.blob) {
                    let _ = std::fs::remove_file(ctx.keep_dir().join(b.blob.digest().as_str()));
                }
            }
            (Err(e), last)
        }
    }
}

/// `capsule.begin`, the uploads, `capsule.commit` (Writing steps 3 to 5).
async fn send(built: &Built, caller: &Caller, client: &reqwest::Client) -> Result<(i64, usize), String> {
    let blobs = built
        .files
        .iter()
        .map(|(blob, (_, bytes))| BlobSize {
            sha256: blob.digest().clone(),
            bytes: *bytes,
        })
        .collect();
    let answer = caller
        .call(DaemonCall::CapsuleBegin(CapsuleBegin { blobs }))
        .await
        .map_err(|e| format!("capsule.begin: {e}"))?;
    let begun: CapsuleBeginResult =
        serde_json::from_value(answer).map_err(|e| format!("a malformed capsule.begin result: {e}"))?;
    let uploads = begun.missing.iter().map(|missing| async {
        let blob = BlobRef::from_digest(missing.sha256.clone());
        let Some((file, bytes)) = built.files.get(&blob) else {
            return Err(format!(
                "capsule.begin asked for {blob}, which is not in this capsule"
            ));
        };
        transfer::upload(client, missing.put_url.expose(), file, *bytes)
            .await
            .map_err(|e| format!("uploading {blob}: {e}"))
    });
    transfer::a_few_at_once(uploads).await?;
    let uploaded = begun.missing.len();
    let answer = caller
        .call(DaemonCall::CapsuleCommit(CapsuleCommit {
            manifest: built.manifest.clone(),
        }))
        .await
        .map_err(|e| format!("capsule.commit: {e}"))?;
    let committed: CapsuleCommitResult =
        serde_json::from_value(answer).map_err(|e| format!("a malformed capsule.commit result: {e}"))?;
    Ok((committed.capsule_n, uploaded))
}
