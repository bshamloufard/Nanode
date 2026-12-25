//! `daemon_requests`: the result of each daemon request per thread and
//! `key`, so a resend is answered without acting again. Requests that write
//! events store their result in the same transaction as the events.

use nanode_proto::common::{ApprovalDecision, ArtifactKind, ErrorInfo, ResolvedBy};
use nanode_proto::events::ArtifactCreated;
use nanode_proto::{ErrorCode, EventData};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::approvals::{NewApproval, request, resolve};
use super::events::append_into;
use super::{Committed, NewEvent, Store, StoreError, StoreResult};

/// A stored answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "ok_kind", rename_all = "snake_case")]
pub enum StoredResponse {
    /// Success, with the method's result (`None` for a method without one).
    Ok {
        /// The result.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
    },
    /// Failure other than `internal`.
    Err {
        /// The error.
        error: ErrorInfo,
    },
}

impl StoredResponse {
    /// A refusal.
    pub(super) fn refused(code: ErrorCode, message: impl Into<String>) -> Self {
        ErrorInfo::new(code, message).into()
    }
}

impl From<ErrorInfo> for StoredResponse {
    fn from(error: ErrorInfo) -> Self {
        Self::Err { error }
    }
}

/// The refusal of a request from a daemon whose thread is not running at its
/// generation.
pub fn not_running() -> ErrorInfo {
    ErrorInfo::new(
        ErrorCode::ThreadNotRunning,
        "The thread is not running at this connection's generation.",
    )
}

/// Insert the result row and commit, unless another connection stored one
/// for the same key first: then roll back and return that one.
pub(super) async fn finish(
    store: &Store,
    mut tx: Transaction<'static, Postgres>,
    thread_id: Uuid,
    key: &str,
    method: &str,
    response: StoredResponse,
    committed: Committed,
) -> StoreResult<(StoredResponse, Committed)> {
    let inserted = insert(&mut tx, thread_id, key, method, &response).await?;
    if inserted {
        tx.commit().await?;
        return Ok((response, committed));
    }
    tx.rollback().await?;
    let stored = store
        .stored_request(thread_id, key)
        .await?
        .ok_or_else(|| StoreError::Corrupt("daemon request vanished".into()))?;
    Ok((stored, Committed::none()))
}

/// Insert the result row; `false` when one is stored for the key already.
pub(super) async fn insert(
    conn: &mut PgConnection,
    thread_id: Uuid,
    key: &str,
    method: &str,
    response: &StoredResponse,
) -> StoreResult<bool> {
    Ok(sqlx::query(
        "INSERT INTO daemon_requests (thread_id, key, method, result) VALUES ($1, $2, $3, $4)
         ON CONFLICT (thread_id, key) DO NOTHING",
    )
    .bind(thread_id)
    .bind(key)
    .bind(method)
    .bind(serde_json::to_value(response)?)
    .execute(&mut *conn)
    .await?
    .rows_affected()
        == 1)
}

/// An artifact stored elsewhere (a pull request, a link).
#[derive(Debug, Clone)]
pub struct LinkedArtifact {
    /// What it is.
    pub kind: ArtifactKind,
    /// What the UI shows.
    pub title: String,
    /// Where it lives.
    pub url: String,
}

impl Store {
    /// The stored answer for a key, if any.
    pub async fn stored_request(&self, thread_id: Uuid, key: &str) -> StoreResult<Option<StoredResponse>> {
        let value: Option<Value> =
            sqlx::query_scalar("SELECT result FROM daemon_requests WHERE thread_id = $1 AND key = $2")
                .bind(thread_id)
                .bind(key)
                .fetch_optional(&self.pool)
                .await?;
        Ok(value.map(serde_json::from_value).transpose()?)
    }

    /// Store an answer that wrote nothing else. Returns the answer that is
    /// stored for the key, which is an earlier one if there was one.
    pub async fn store_request(
        &self,
        thread_id: Uuid,
        key: &str,
        method: &str,
        response: StoredResponse,
    ) -> StoreResult<StoredResponse> {
        let tx = self.pool.begin().await?;
        Ok(
            finish(self, tx, thread_id, key, method, response, Committed::none())
                .await?
                .0,
        )
    }

    /// Record an artifact that lives elsewhere and append `artifact.created`;
    /// `result` builds the method's result from the new artifact's id.
    pub async fn link_artifact(
        &self,
        thread_id: Uuid,
        user_id: Uuid,
        key: &str,
        method: &str,
        artifact: &LinkedArtifact,
        result: impl FnOnce(Uuid) -> Value,
    ) -> StoreResult<(StoredResponse, Committed)> {
        let mut tx = self.pool.begin().await?;
        let mut committed = Committed::none();
        let id = Uuid::now_v7();
        let event = NewEvent::control(
            None,
            &EventData::ArtifactCreated(ArtifactCreated {
                artifact_id: id,
                kind: artifact.kind.clone(),
                title: artifact.title.clone(),
                mime: None,
                bytes: None,
                duration_ms: None,
                url: Some(artifact.url.clone()),
                stored: false,
                expires_at: None,
            }),
        )?;
        let seq = append_into(&mut tx, thread_id, event, &mut committed).await?;
        sqlx::query(
            "INSERT INTO artifacts (id, thread_id, user_id, kind, title, url, seq) VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(id)
        .bind(thread_id)
        .bind(user_id)
        .bind(artifact.kind.as_str())
        .bind(&artifact.title)
        .bind(&artifact.url)
        .bind(seq)
        .execute(&mut *tx)
        .await?;
        let response = StoredResponse::Ok {
            result: Some(result(id)),
        };
        finish(self, tx, thread_id, key, method, response, committed).await
    }

    /// Record an approval request and append `approval.requested`.
    pub async fn request_approval(
        &self,
        thread_id: Uuid,
        user_id: Uuid,
        key: &str,
        turn_id: Option<Uuid>,
        new: &NewApproval,
    ) -> StoreResult<(StoredResponse, Committed)> {
        let mut tx = self.pool.begin().await?;
        let mut committed = Committed::none();
        let id = request(&mut tx, thread_id, user_id, turn_id, new, &mut committed).await?;
        let response = StoredResponse::Ok {
            result: Some(serde_json::json!({ "approval_id": id })),
        };
        finish(self, tx, thread_id, key, "approval.request", response, committed).await
    }

    /// The daemon withdraws an approval: resolved `cancelled` by `daemon` if
    /// pending; nothing if already resolved; `None` if there is no such
    /// approval in the thread.
    pub async fn cancel_approval(
        &self,
        thread_id: Uuid,
        key: &str,
        approval_id: Uuid,
    ) -> StoreResult<Option<(StoredResponse, Committed)>> {
        if self.approval(thread_id, approval_id).await?.is_none() {
            return Ok(None);
        }
        let mut tx = self.pool.begin().await?;
        let mut committed = Committed::none();
        resolve(
            &mut tx,
            thread_id,
            approval_id,
            &ApprovalDecision::Cancelled,
            &ResolvedBy::Daemon,
            &mut committed,
        )
        .await?;
        let response = StoredResponse::Ok { result: None };
        Ok(Some(
            finish(self, tx, thread_id, key, "approval.cancel", response, committed).await?,
        ))
    }
}
