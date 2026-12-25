//! `capsule.begin` and `capsule.commit`.

use nanode_proto::ErrorCode;
use nanode_proto::common::ErrorInfo;
use nanode_proto::daemon::Response;
use serde_json::Value;

use super::{RequestCtx, internal, stored_to_response};
use crate::capsule::{CapsuleError, CapsuleThread};
use crate::store::{StoreError, StoreResult, StoredResponse};

impl RequestCtx {
    fn capsule_thread(&self) -> CapsuleThread {
        CapsuleThread {
            thread_id: self.thread_id,
            user_id: self.user_id,
            generation: self.generation,
        }
    }

    /// Store a success for the key.
    async fn store_ok<T: serde::Serialize>(
        &self,
        key: &str,
        method: &str,
        result: &T,
    ) -> StoreResult<StoredResponse> {
        let result = serde_json::to_value(result).map_err(|e| StoreError::Corrupt(e.to_string()))?;
        self.core
            .store
            .store_request(
                self.thread_id,
                key,
                method,
                StoredResponse::Ok { result: Some(result) },
            )
            .await
    }

    /// A capsule service failure: a refusal is stored for the key; storage
    /// or database trouble (`unavailable`) is not, so a resend tries again.
    async fn capsule_failure(&self, key: &str, method: &str, e: CapsuleError) -> StoreResult<StoredResponse> {
        let code = ErrorCode::from(e.code());
        match e {
            CapsuleError::Storage(_) | CapsuleError::Store(_) => {
                tracing::warn!(thread_id = %self.thread_id, %method, error = %e, "capsule service unavailable");
                Ok(StoredResponse::Err {
                    error: ErrorInfo::new(code, "Capsule storage is unavailable; try again later."),
                })
            }
            other => self.refuse(key, method, code, other.to_string()).await,
        }
    }

    pub(super) async fn capsule_begin(
        &self,
        key: &str,
        b: nanode_proto::daemon::CapsuleBegin,
    ) -> StoreResult<StoredResponse> {
        const METHOD: &str = "capsule.begin";
        let _one_at_a_time = self.capsule_gate.lock().await;
        match self.core.capsules.begin(self.capsule_thread(), b).await {
            Ok(result) => {
                // An upload URL is a credential: the stored answer keeps
                // the digests, and a resend is signed afresh.
                let digests: Vec<Value> = result
                    .missing
                    .iter()
                    .map(|m| serde_json::json!({ "sha256": m.sha256 }))
                    .collect();
                self.store_ok(key, METHOD, &serde_json::json!({ "missing": digests }))
                    .await?;
                let result = serde_json::to_value(&result).map_err(|e| StoreError::Corrupt(e.to_string()))?;
                Ok(StoredResponse::Ok { result: Some(result) })
            }
            Err(e) => self.capsule_failure(key, METHOD, e).await,
        }
    }

    /// The answer to a repeated `capsule.begin`: fresh upload URLs for the
    /// digests the stored answer names, at the sizes the request names.
    pub(super) fn begin_again(
        &self,
        id: u64,
        b: &nanode_proto::daemon::CapsuleBegin,
        stored: StoredResponse,
    ) -> Response {
        let StoredResponse::Ok { result: Some(result) } = &stored else {
            return stored_to_response(id, stored);
        };
        let digests = result["missing"].as_array().cloned().unwrap_or_default();
        let mut blobs = Vec::with_capacity(digests.len());
        for d in &digests {
            let Some(blob) = b
                .blobs
                .iter()
                .find(|x| Some(x.sha256.as_str()) == d["sha256"].as_str())
            else {
                return Response::failure(
                    id,
                    ErrorInfo::new(ErrorCode::InvalidRequest, "A resend must repeat the request."),
                );
            };
            blobs.push(blob.clone());
        }
        match self.core.capsules.sign_uploads(self.capsule_thread(), &blobs) {
            Ok(missing) => match serde_json::to_value(nanode_proto::daemon::CapsuleBeginResult { missing }) {
                Ok(result) => stored_to_response(id, StoredResponse::Ok { result: Some(result) }),
                Err(_) => internal(id),
            },
            Err(e) => Response::failure(
                id,
                ErrorInfo::new(
                    ErrorCode::from(e.code()),
                    "Capsule storage is unavailable; try again later.",
                ),
            ),
        }
    }

    pub(super) async fn capsule_commit(
        &self,
        key: &str,
        c: nanode_proto::daemon::CapsuleCommit,
    ) -> StoreResult<StoredResponse> {
        const METHOD: &str = "capsule.commit";
        let _one_at_a_time = self.capsule_gate.lock().await;
        match crate::capsule::commit_and_publish(&self.core, self.capsule_thread(), c).await {
            Ok(result) => self.store_ok(key, METHOD, &result).await,
            Err(e) => self.capsule_failure(key, METHOD, e).await,
        }
    }
}
