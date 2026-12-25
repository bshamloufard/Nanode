//! The capsule manifest (`docs/contracts/capsule.md`, Manifest) and the blob
//! reference form `sha256:<64 lower-case hex>`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

use crate::macros::null_default;

/// The highest manifest schema this build reads. A manifest is written at the
/// lowest that can say what it holds ([`HarnessPart::schema`]).
pub const MANIFEST_SCHEMA: u32 = 2;
/// The first schema, in which the session log is one blob.
const SCHEMA_ONE_SESSION_BLOB: u32 = 1;
/// The schema that added `harness.session_sealed`.
const SCHEMA_SESSION_SEGMENTS: u32 = 2;
/// The largest blob of a capsule, unless `welcome.config.limits` says
/// otherwise with `capsule_blob_cap` (daemon-protocol.md, Handshake).
pub const DEFAULT_BLOB_CAP_BYTES: u64 = 512 * 1024 * 1024;
/// The largest capsule, unless `capsule_total_cap` says otherwise.
pub const DEFAULT_TOTAL_CAP_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// How long a segment of the session log is, before the end of its last line
/// (`capsule_session_segment`; decision 0038). A turn uploads the open segment
/// again, so a longer one costs bytes; each segment is one more storage
/// request in a commit, so a shorter one costs time.
pub const DEFAULT_SESSION_SEGMENT_BYTES: u64 = 4 * 1024 * 1024;

/// A malformed digest or blob reference.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BlobRefError {
    /// Not `sha256:` followed by the digest.
    #[error("blob reference does not start with `sha256:`")]
    MissingPrefix,
    /// The digest is not 64 lower-case hex characters.
    #[error("digest is not 64 lower-case hex characters")]
    BadDigest,
}

/// A SHA-256 digest as 64 lower-case hex characters: the storage key of a
/// blob (`blobs/{sha256}`) and the `sha256` field of `capsule.begin`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sha256Hex(String);

impl Sha256Hex {
    /// Check and wrap a digest.
    pub fn parse(s: &str) -> Result<Self, BlobRefError> {
        let ok = s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if ok {
            Ok(Self(s.to_owned()))
        } else {
            Err(BlobRefError::BadDigest)
        }
    }

    /// The hex digest.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Sha256Hex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Sha256Hex({})", self.0)
    }
}

impl std::fmt::Display for Sha256Hex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for Sha256Hex {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Sha256Hex {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// A blob reference: `sha256:` plus the lower-case hex digest of the stored
/// bytes. Reading a malformed one fails, which is `manifest_invalid`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlobRef(Sha256Hex);

impl BlobRef {
    /// The prefix every reference starts with.
    pub const PREFIX: &'static str = "sha256:";

    /// Check and wrap a reference.
    pub fn parse(s: &str) -> Result<Self, BlobRefError> {
        let digest = s.strip_prefix(Self::PREFIX).ok_or(BlobRefError::MissingPrefix)?;
        Ok(Self(Sha256Hex::parse(digest)?))
    }

    /// The reference to a digest.
    pub fn from_digest(digest: Sha256Hex) -> Self {
        Self(digest)
    }

    /// The digest, which is also the blob's storage key.
    pub fn digest(&self) -> &Sha256Hex {
        &self.0
    }
}

impl std::fmt::Display for BlobRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", Self::PREFIX, self.0)
    }
}

impl std::fmt::Debug for BlobRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BlobRef({self})")
    }
}

impl std::str::FromStr for BlobRef {
    type Err = BlobRefError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for BlobRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for BlobRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::parse(&s).map_err(serde::de::Error::custom)
    }
}

string_enum! {
    /// How a blob is stored.
    pub enum BlobFormat {
        /// A zstd-compressed tar archive.
        TarZstd => "tar+zstd",
        /// A git bundle.
        GitBundle => "git-bundle",
        /// A plain file.
        Text => "text",
    }
}

string_enum! {
    /// Why something was left out of a capsule (`omitted.reason`).
    pub enum OmittedReason {
        /// A file over `untracked_file_cap`.
        OverFileCap => "over_file_cap",
        /// Past `untracked_total_cap` in all.
        OverTotalCap => "over_total_cap",
        /// Matches the deny list (`.env*`, keys, token files).
        SecretFile => "secret_file",
        /// Ignored by `.gitignore`.
        Ignored => "ignored",
        /// A dependency cache or build output outside any repository.
        Cache => "cache",
        /// A stash.
        Stash => "stash",
        /// A local branch other than the current one.
        Branch => "branch",
        /// Submodule contents.
        Submodule => "submodule",
        /// Git LFS objects.
        Lfs => "lfs",
        /// A repository inside another one (not a submodule) that cannot
        /// be captured as a repository of its own.
        NestedRepo => "nested_repo",
        /// A repository, the notes or the end of the session that could
        /// not be captured or would pass a cap; `detail` says why.
        NotCaptured => "not_captured",
        /// Entries past the most a manifest lists; `detail` gives how
        /// many.
        NotListed => "not_listed",
    }
}

string_enum! {
    /// What a repository's capture could not carry (`repos[].warnings`).
    pub enum RepoWarning {
        /// An in-progress merge, rebase or cherry-pick was dropped.
        MergeStateDropped => "merge_state_dropped",
    }
}

/// A capsule: its manifest (capsule.md, Manifest).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Schema version. A reader refuses one higher than it knows.
    pub schema: u32,
    /// The thread.
    pub thread_id: Uuid,
    /// Assigned by the control plane: absent in `capsule.commit`, present in
    /// a stored manifest and in `welcome.restore`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<i64>,
    /// When it was captured.
    #[serde(with = "crate::time::ts")]
    pub created_at: DateTime<Utc>,
    /// The `seq` of the last event the control plane had acknowledged to the
    /// daemon at capture. A consistency marker.
    pub at_seq: i64,
    /// The daemon's input mark at capture.
    pub last_input_seq: i64,
    /// Inputs above the mark already consumed; omitted when none.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub consumed_input_seqs: Vec<i64>,
    /// The daemon that wrote it.
    pub daemon_version: String,
    /// The harness and its session.
    pub harness: HarnessPart,
    /// One per repository.
    pub repos: Vec<RepoPart>,
    /// Files in the workspace outside any repository; omitted when empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loose_files: Option<FilesPart>,
    /// The environment recipe.
    pub env: EnvPart,
    /// The agent's `notes.md`. The contract shows it always present; it is
    /// optional here so a thread whose agent wrote no notes yet has a capsule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<BlobPart>,
    /// What was left out on purpose.
    pub omitted: Vec<Omitted>,
    /// Total stored bytes of every blob.
    pub total_bytes: u64,
    /// The background tasks running at capture; omitted when none. A
    /// restore reports each lost: the machine it ran on is gone.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub running_tasks: Vec<RunningTask>,
}

/// A background task running when a capsule was captured (capsule.md,
/// Manifest). `title` and `command` are as `task.started` carried them:
/// scrubbed of secrets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningTask {
    pub task_id: String,
    pub title: String,
    pub command: String,
    pub notify: bool,
    #[serde(with = "crate::time::ts")]
    pub started_at: DateTime<Utc>,
}

impl Manifest {
    /// Whether this build can read the manifest's schema.
    pub fn schema_is_known(&self) -> bool {
        self.schema <= MANIFEST_SCHEMA
    }

    /// Whether the schema is the one what the manifest holds needs. One of
    /// schema 2 with no sealed segments went through a program that does not
    /// know them and dropped them: its `session` is the end of a log, not a log.
    pub fn schema_agrees(&self) -> bool {
        self.schema == self.harness.schema()
    }

    /// Every blob the manifest refers to, in manifest order (with repeats).
    pub fn blob_refs(&self) -> Vec<&BlobRef> {
        let mut refs: Vec<&BlobRef> = self.harness.segments().map(|segment| &segment.blob).collect();
        for repo in &self.repos {
            refs.push(&repo.bundle.blob);
            if let Some(untracked) = &repo.untracked {
                refs.push(&untracked.blob);
            }
        }
        if let Some(loose) = &self.loose_files {
            refs.push(&loose.blob);
        }
        if let Some(script) = &self.env.setup_script {
            refs.push(&script.blob);
        }
        if let Some(notes) = &self.notes {
            refs.push(&notes.blob);
        }
        refs
    }
}

/// A part stored as one blob.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobPart {
    /// Where it is.
    pub blob: BlobRef,
    /// Its stored size.
    pub bytes: u64,
    /// How it is stored.
    pub format: BlobFormat,
}

/// An archive of files stored as one blob.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesPart {
    /// Where it is.
    pub blob: BlobRef,
    /// Its stored size.
    pub bytes: u64,
    /// How it is stored.
    pub format: BlobFormat,
    /// How many files it holds.
    pub files: u64,
}

/// The harness and its session log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessPart {
    /// `pi`.
    pub name: String,
    /// Its version.
    pub version: String,
    /// The sealed segments of the session log, in order: all of it but the
    /// end, which is in `session`. Omitted when there are none.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub session_sealed: Vec<BlobPart>,
    /// The session log, secrets redacted, from the end of the sealed segments
    /// on.
    pub session: BlobPart,
    /// The harness's session id.
    pub session_id: String,
}

impl HarnessPart {
    /// The blobs of the session log, in the order of the log.
    pub fn segments(&self) -> impl Iterator<Item = &BlobPart> {
        self.session_sealed.iter().chain(std::iter::once(&self.session))
    }

    /// The lowest manifest schema that can say this. A reader that knows only
    /// an older one refuses the manifest: it would take the end of the log for
    /// the whole.
    pub fn schema(&self) -> u32 {
        if self.session_sealed.is_empty() {
            SCHEMA_ONE_SESSION_BLOB
        } else {
            SCHEMA_SESSION_SEGMENTS
        }
    }
}

/// One repository of the workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoPart {
    /// Its directory in the workspace.
    pub path: String,
    /// The canonical GitHub URL; omitted without a remote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// Omitted, with `base_commit`, when there is no remote or no merge base.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    /// The merge base of `head_commit` with the remote's `base_branch`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    /// Omitted when HEAD is detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Omitted when the repository has no commits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_commit: Option<String>,
    /// Whether `head_commit` was on the remote under `branch`. Informational.
    pub pushed: bool,
    /// Always present: `refs/nanode/head`, `wip-index`, `wip-worktree`.
    pub bundle: BlobPart,
    /// A commit whose tree is the index.
    pub wip_index_commit: String,
    /// A commit whose tree is every tracked file as it is on disk.
    pub wip_worktree_commit: String,
    /// Untracked files within the caps; omitted when empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untracked: Option<FilesPart>,
    /// What could not be carried; omitted when empty.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub warnings: Vec<RepoWarning>,
}

/// The environment recipe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvPart {
    /// The base image name.
    pub base_image: String,
    /// The setup script. The contract shows it present; optional here for a
    /// thread without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_script: Option<BlobPart>,
    /// What was installed since the base image.
    pub installed: Installed,
}

/// Tools installed since the base image, re-run in this order on restore.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    /// apt packages.
    pub apt: Vec<String>,
    /// Global npm packages.
    pub npm_global: Vec<String>,
    /// pip packages.
    pub pip: Vec<String>,
    /// Commands recorded with `record_setup_step`.
    pub steps: Vec<String>,
}

/// One thing left out of the capsule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Omitted {
    /// Its path in the workspace.
    pub path: String,
    /// Why.
    pub reason: OmittedReason,
    /// Its size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// The stash, branch or LFS object count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEX: &str = "3b1f6a0c9d2e4f5a6b7c8d9e0f1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c";

    #[test]
    fn blob_ref_validation() {
        let r = BlobRef::parse(&format!("sha256:{HEX}")).unwrap();
        assert_eq!(r.digest().as_str(), HEX);
        assert_eq!(r.to_string(), format!("sha256:{HEX}"));
        assert_eq!(serde_json::to_string(&r).unwrap(), format!("\"sha256:{HEX}\""));

        assert_eq!(BlobRef::parse(HEX), Err(BlobRefError::MissingPrefix));
        assert_eq!(BlobRef::parse("sha1:abc"), Err(BlobRefError::MissingPrefix));
        assert_eq!(BlobRef::parse("sha256:abc"), Err(BlobRefError::BadDigest));
        assert_eq!(
            BlobRef::parse(&format!("sha256:{}", HEX.to_uppercase())),
            Err(BlobRefError::BadDigest)
        );
        assert_eq!(
            BlobRef::parse(&format!("sha256:{HEX}0")),
            Err(BlobRefError::BadDigest)
        );
        assert_eq!(
            BlobRef::parse(&format!("sha256:{}g", &HEX[..63])),
            Err(BlobRefError::BadDigest)
        );
        assert!(serde_json::from_str::<BlobRef>("\"sha256:zz\"").is_err());
        assert!(Sha256Hex::parse(HEX).is_ok());
        assert!(Sha256Hex::parse(&format!("sha256:{HEX}")).is_err());
    }

    #[test]
    fn schema_check() {
        let raw = include_str!("../fixtures/capsule/manifest.json");
        let mut m: Manifest = serde_json::from_str(raw).unwrap();
        assert!(m.schema_is_known());
        m.schema = MANIFEST_SCHEMA + 1;
        assert!(!m.schema_is_known());
        assert!(m.blob_refs().len() >= 5);
        assert_eq!(m.running_tasks.len(), 1);
        assert_eq!(m.running_tasks[0].task_id, "t-k3x9qa");
    }

    #[test]
    fn a_log_in_segments_needs_schema_2_and_a_short_one_does_not() {
        let raw = include_str!("../fixtures/capsule/manifest__session_in_segments.json");
        let mut m: Manifest = serde_json::from_str(raw).unwrap();
        assert_eq!(m.schema, 2);
        assert!(m.schema_is_known() && m.schema_agrees());
        assert_eq!(m.harness.session_sealed.len(), 2);
        let segments: Vec<&BlobRef> = m.harness.segments().map(|s| &s.blob).collect();
        assert_eq!(
            segments[2], &m.harness.session.blob,
            "the open segment is the last"
        );
        assert_eq!(m.blob_refs()[..3], segments[..]);

        m.harness.session_sealed.clear();
        assert!(!m.schema_agrees(), "its segments were dropped on the way");
        m.schema = m.harness.schema();
        assert_eq!(m.schema, 1);
        let written = serde_json::to_value(&m).unwrap();
        assert!(written["harness"].get("session_sealed").is_none(), "{written}");
    }
}
