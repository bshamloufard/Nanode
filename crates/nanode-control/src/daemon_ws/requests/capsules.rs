//! `capsule.begin` and `capsule.commit`.

use nanode_proto::ErrorCode;
use nanode_proto::daemon::{CapsuleBegin, CapsuleBeginResult, CapsuleCommit};
use serde_json::{Value, json};

use super::{Request, RequestError, RequestResult};
use crate::capsule::{CapsuleError, CapsuleThread};
use crate::store::StoredResponse;

/// Storage or database trouble: not stored, so a resend tries again.
fn unavailable(e: &CapsuleError) -> RequestError {
    RequestError::unstored(
        ErrorCode::from(e.code()),
        "Capsule storage is unavailable; try again later.",
    )
}

impl Request {
    fn capsule_thread(&self) -> CapsuleThread {
        CapsuleThread {
            thread_id: self.thread_id,
            user_id: self.user_id,
            generation: self.generation,
        }
    }

    fn capsule_failure(&self, e: &CapsuleError) -> RequestError {
        match e {
            CapsuleError::Storage(_) | CapsuleError::Store(_) => {
                tracing::warn!(thread_id = %self.thread_id, method = %self.method, error = %e, "capsule service unavailable");
                unavailable(e)
            }
            _ => RequestError::refused(ErrorCode::from(e.code()), e.to_string()),
        }
    }

    pub(super) async fn capsule_begin(&self, b: CapsuleBegin) -> RequestResult {
        let _one_at_a_time = self.capsule_gate.lock().await;
        let result = self
            .core
            .capsules
            .begin(self.capsule_thread(), b)
            .await
            .map_err(|e| self.capsule_failure(&e))?;
        // An upload URL is a credential: the stored answer keeps the
        // digests, and a resend is signed afresh.
        let digests: Vec<Value> = result
            .missing
            .iter()
            .map(|m| json!({ "sha256": m.sha256 }))
            .collect();
        self.store(StoredResponse::Ok {
            result: Some(json!({ "missing": digests })),
        })
        .await?;
        Ok(StoredResponse::Ok {
            result: Some(serde_json::to_value(result)?),
        })
    }

    /// The answer to a repeated `capsule.begin`: fresh upload URLs for the
    /// digests the stored answer names, at the sizes the request names.
    pub(super) fn begin_again(&self, b: &CapsuleBegin, stored: StoredResponse) -> RequestResult {
        let StoredResponse::Ok { result: Some(result) } = &stored else {
            return Ok(stored);
        };
        let digests = result["missing"].as_array().map_or(&[][..], Vec::as_slice);
        let mut blobs = Vec::with_capacity(digests.len());
        for d in digests {
            let named = d["sha256"].as_str();
            let Some(blob) = b.blobs.iter().find(|x| Some(x.sha256.as_str()) == named) else {
                return Err(RequestError::unstored(
                    ErrorCode::InvalidRequest,
                    "A resend must repeat the request.",
                ));
            };
            blobs.push(blob.clone());
        }
        let missing = self
            .core
            .capsules
            .sign_uploads(self.capsule_thread(), &blobs)
            .map_err(|e| unavailable(&e))?;
        Ok(StoredResponse::Ok {
            result: Some(serde_json::to_value(CapsuleBeginResult { missing })?),
        })
    }

    pub(super) async fn capsule_commit(&self, c: CapsuleCommit) -> RequestResult {
        let _one_at_a_time = self.capsule_gate.lock().await;
        let result = crate::capsule::commit_and_publish(&self.core, self.capsule_thread(), c)
            .await
            .map_err(|e| self.capsule_failure(&e))?;
        self.store(StoredResponse::Ok {
            result: Some(serde_json::to_value(result)?),
        })
        .await
    }
}
