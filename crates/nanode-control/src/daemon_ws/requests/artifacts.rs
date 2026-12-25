//! `artifact.link`, `artifact.begin` and `artifact.commit`.

use chrono::Utc;
use nanode_proto::ErrorCode;
use nanode_proto::common::{ArtifactKind, ErrorInfo};
use serde_json::Value;
use uuid::Uuid;

use super::RequestCtx;
use crate::store::{LinkedArtifact, StoreError, StoreResult, StoredResponse};

impl RequestCtx {
    pub(super) async fn artifact_link(
        &self,
        key: &str,
        a: nanode_proto::daemon::ArtifactLink,
    ) -> StoreResult<StoredResponse> {
        const METHOD: &str = "artifact.link";
        // Only pr.open makes pull_request artifacts: a linked one could
        // point anywhere while the app shows it as the thread's PR.
        if a.kind == ArtifactKind::PullRequest {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::InvalidRequest,
                    "pull_request artifacts come from pr.open.",
                )
                .await;
        }
        let url_ok = url::Url::parse(&a.url).is_ok_and(|u| u.scheme() == "https" && u.host().is_some());
        if !url_ok || a.title.is_empty() {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::InvalidRequest,
                    "An https url and a title are required.",
                )
                .await;
        }
        let artifact = LinkedArtifact {
            kind: a.kind,
            title: a.title,
            url: a.url,
        };
        self.link(key, METHOD, artifact, Value::Null).await
    }

    pub(super) async fn artifact_begin(
        &self,
        key: &str,
        b: nanode_proto::daemon::ArtifactBegin,
    ) -> StoreResult<StoredResponse> {
        const METHOD: &str = "artifact.begin";
        let limits = &self.core.tunables.artifacts;
        let new = match crate::artifacts::check_begin(limits, b) {
            Ok(new) => new,
            Err((code, message)) => return self.refuse(key, METHOD, code, message).await,
        };
        let stored = self
            .core
            .store
            .begin_artifact(
                self.thread_id,
                self.generation,
                key,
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
    pub(super) async fn with_put_url(&self, stored: StoredResponse) -> StoreResult<StoredResponse> {
        let StoredResponse::Ok { result: Some(result) } = &stored else {
            return Ok(stored);
        };
        let artifact_id = result
            .get("artifact_id")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| StoreError::Corrupt("artifact.begin answer without an id".into()))?;
        let fail = |code, message: &str| StoredResponse::Err {
            error: ErrorInfo::new(code, message),
        };
        let row = self
            .core
            .store
            .thread_artifact(self.thread_id, artifact_id)
            .await?
            .filter(|r| r.stored && r.pending);
        let Some(row) = row else {
            return Ok(fail(
                ErrorCode::InvalidRequest,
                "The artifact no longer waits for its bytes.",
            ));
        };
        // An upload URL never outlives the row's pending window.
        let Some(ttl) = crate::artifacts::put_url_ttl(&self.core.tunables.artifacts, &row, Utc::now()) else {
            return Ok(fail(
                ErrorCode::InvalidRequest,
                "The artifact no longer waits for its bytes; begin it again under a new key.",
            ));
        };
        if !self.runs_here().await? {
            return Ok(fail(
                ErrorCode::ThreadNotRunning,
                "The thread is not running at this connection's generation.",
            ));
        }
        match crate::artifacts::sign_put(&self.core, &row, ttl) {
            Ok(put_url) => {
                let result =
                    serde_json::to_value(nanode_proto::daemon::ArtifactBeginResult { artifact_id, put_url })
                        .map_err(|e| StoreError::Corrupt(e.to_string()))?;
                Ok(StoredResponse::Ok { result: Some(result) })
            }
            Err(e) => {
                tracing::warn!(thread_id = %self.thread_id, error = %e, "artifact.begin: signing the upload failed");
                // `internal`: the daemon protocol's code for a fault on this
                // side, retried with the same key.
                Ok(fail(
                    ErrorCode::Internal,
                    "Storage is unavailable; try again later.",
                ))
            }
        }
    }

    pub(super) async fn artifact_commit(
        &self,
        key: &str,
        c: nanode_proto::daemon::ArtifactCommit,
    ) -> StoreResult<StoredResponse> {
        const METHOD: &str = "artifact.commit";
        let row = self
            .core
            .store
            .thread_artifact(self.thread_id, c.artifact_id)
            .await?
            .filter(|r| r.stored);
        let Some(row) = row else {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::ArtifactNotFound,
                    "No such artifact in this thread.",
                )
                .await;
        };
        if !row.pending {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::InvalidRequest,
                    "The artifact is already committed.",
                )
                .await;
        }
        if !self.runs_here().await? {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::ThreadNotRunning,
                    "The thread is not running at this connection's generation.",
                )
                .await;
        }
        // Storage first, outside any transaction; the row is checked again
        // under the thread's lock.
        let object_key = row.key();
        let found = match self.core.objects.head(&object_key).await {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!(thread_id = %self.thread_id, error = %e, "artifact.commit: storage unavailable");
                return Ok(StoredResponse::Err {
                    error: ErrorInfo::new(ErrorCode::Internal, "Storage is unavailable; try again later."),
                });
            }
        };
        let begun = row.bytes.and_then(|b| u64::try_from(b).ok());
        match found {
            None => {
                return self
                    .refuse(
                        key,
                        METHOD,
                        ErrorCode::ArtifactNotFound,
                        "The artifact's bytes were not uploaded.",
                    )
                    .await;
            }
            Some(info) if Some(info.bytes) != begun => {
                // Not what begin signed for: it goes, and the artifact
                // waits for a correct upload until the sweep drops it.
                if let Err(e) = self.core.objects.delete(&object_key).await {
                    tracing::warn!(thread_id = %self.thread_id, error = %e, "artifact.commit: deleting a mis-sized upload failed");
                }
                return self
                    .refuse(
                        key,
                        METHOD,
                        ErrorCode::ArtifactNotFound,
                        "The uploaded bytes are not the size begun.",
                    )
                    .await;
            }
            Some(_) => {}
        }
        let (thread_id, generation, key) = (self.thread_id, self.generation, key.to_owned());
        let (artifact_id, video_ttl) = (c.artifact_id, self.core.tunables.artifacts.video_ttl);
        self.core
            .commit(thread_id, move |store| async move {
                store
                    .commit_artifact(thread_id, generation, &key, artifact_id, video_ttl)
                    .await
            })
            .await
    }
}
