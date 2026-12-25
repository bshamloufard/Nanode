//! `artifact.link`, `artifact.begin` and `artifact.commit`.

use chrono::Utc;
use nanode_proto::ErrorCode;
use nanode_proto::common::ArtifactKind;
use nanode_proto::daemon::{
    ArtifactBegin, ArtifactBeginResult, ArtifactCommit, ArtifactLink, ArtifactLinkResult,
};
use serde_json::Value;
use uuid::Uuid;

use super::{Request, RequestError, RequestResult};
use crate::store::{LinkedArtifact, StoreError, StoredResponse, not_running};

/// Object storage failed: not stored, so a resend tries again.
fn storage_unavailable() -> RequestError {
    RequestError::unstored(ErrorCode::Internal, "Storage is unavailable; try again later.")
}

impl Request {
    pub(super) async fn artifact_link(&self, a: ArtifactLink) -> RequestResult {
        let invalid = |message: &str| Err(RequestError::refused(ErrorCode::InvalidRequest, message));
        // Only pr.open makes pull_request artifacts: a linked one could
        // point anywhere while the app shows it as the thread's PR.
        if a.kind == ArtifactKind::PullRequest {
            return invalid("pull_request artifacts come from pr.open.");
        }
        let url_ok = url::Url::parse(&a.url).is_ok_and(|u| u.scheme() == "https" && u.host().is_some());
        if !url_ok || a.title.is_empty() {
            return invalid("An https url and a title are required.");
        }
        let artifact = LinkedArtifact {
            kind: a.kind,
            title: a.title,
            url: a.url,
        };
        self.link(artifact, |artifact_id| {
            serde_json::to_value(ArtifactLinkResult { artifact_id }).unwrap_or(Value::Null)
        })
        .await
    }

    pub(super) async fn artifact_begin(&self, b: ArtifactBegin) -> RequestResult {
        let limits = &self.core.tunables.artifacts;
        let new = crate::artifacts::check_begin(limits, b)
            .map_err(|(code, message)| RequestError::refused(code, message))?;
        let stored = self
            .core
            .store
            .begin_artifact(
                self.thread_id,
                self.generation,
                &self.key,
                &new,
                limits.thread_max_bytes,
            )
            .await?;
        self.with_put_url(stored).await
    }

    /// The answer to `artifact.begin` from what is stored for its key: an
    /// upload URL is a credential, so the stored answer keeps the id only
    /// and each answer is signed afresh, at the size begin recorded, while
    /// the artifact waits for its commit and the thread runs at this
    /// connection's generation.
    pub(super) async fn with_put_url(&self, stored: StoredResponse) -> RequestResult {
        let StoredResponse::Ok { result: Some(result) } = &stored else {
            return Ok(stored);
        };
        let artifact_id = result
            .get("artifact_id")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| StoreError::Corrupt("artifact.begin answer without an id".into()))?;
        let row = self
            .core
            .store
            .thread_artifact(self.thread_id, artifact_id)
            .await?
            .filter(|r| r.stored && r.pending)
            .ok_or_else(|| {
                RequestError::unstored(
                    ErrorCode::InvalidRequest,
                    "The artifact no longer waits for its bytes.",
                )
            })?;
        // An upload URL never outlives the row's pending window.
        let ttl = crate::artifacts::put_url_ttl(&self.core.tunables.artifacts, &row, Utc::now()).ok_or_else(
            || {
                RequestError::unstored(
                    ErrorCode::InvalidRequest,
                    "The artifact no longer waits for its bytes; begin it again under a new key.",
                )
            },
        )?;
        if !self.runs_here().await? {
            return Err(RequestError::Unstored(not_running()));
        }
        let put_url = crate::artifacts::sign_put(&self.core, &row, ttl).map_err(|e| {
            tracing::warn!(thread_id = %self.thread_id, error = %e, "artifact.begin: signing the upload failed");
            storage_unavailable()
        })?;
        Ok(StoredResponse::Ok {
            result: Some(serde_json::to_value(ArtifactBeginResult {
                artifact_id,
                put_url,
            })?),
        })
    }

    pub(super) async fn artifact_commit(&self, c: ArtifactCommit) -> RequestResult {
        let not_found = |message: &str| RequestError::refused(ErrorCode::ArtifactNotFound, message);
        let row = self
            .core
            .store
            .thread_artifact(self.thread_id, c.artifact_id)
            .await?
            .filter(|r| r.stored)
            .ok_or_else(|| not_found("No such artifact in this thread."))?;
        if !row.pending {
            return Err(RequestError::refused(
                ErrorCode::InvalidRequest,
                "The artifact is already committed.",
            ));
        }
        if !self.runs_here().await? {
            return Err(RequestError::Refused(not_running()));
        }
        // Storage first, outside any transaction; the row is checked again
        // under the thread's lock.
        let object_key = row.key();
        let found = self.core.objects.head(&object_key).await.map_err(|e| {
            tracing::warn!(thread_id = %self.thread_id, error = %e, "artifact.commit: storage unavailable");
            storage_unavailable()
        })?;
        let uploaded = found.ok_or_else(|| not_found("The artifact's bytes were not uploaded."))?;
        if Some(uploaded.bytes) != row.bytes.and_then(|b| u64::try_from(b).ok()) {
            // Not what begin signed for: it goes, and the artifact waits for
            // a correct upload until the sweep drops it.
            if let Err(e) = self.core.objects.delete(&object_key).await {
                tracing::warn!(thread_id = %self.thread_id, error = %e, "artifact.commit: deleting a mis-sized upload failed");
            }
            return Err(not_found("The uploaded bytes are not the size begun."));
        }
        let (thread_id, generation, key) = (self.thread_id, self.generation, self.key.clone());
        let (artifact_id, video_ttl) = (c.artifact_id, self.core.tunables.artifacts.video_ttl);
        let (answer, _) = self
            .core
            .commit(thread_id, move |store| async move {
                store
                    .commit_artifact(thread_id, generation, &key, artifact_id, video_ttl)
                    .await
            })
            .await?;
        Ok(answer)
    }
}
