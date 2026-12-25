//! `approval.request` and `approval.cancel`.

use nanode_proto::ErrorCode;
use nanode_proto::common::ApprovalKind;
use nanode_proto::daemon::ApprovalRequestResult;
use uuid::Uuid;

use super::RequestCtx;
use super::pull_requests::push_details_valid;
use crate::store::{Committed, NewApproval, StoreResult, StoredResponse};

impl RequestCtx {
    pub(super) async fn approval_request(
        &self,
        key: &str,
        a: nanode_proto::daemon::ApprovalRequest,
    ) -> StoreResult<StoredResponse> {
        const METHOD: &str = "approval.request";
        if a.kind == ApprovalKind::PushDefaultBranch && !push_details_valid(&a.details) {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::InvalidRequest,
                    "details must be {repo, ref, old_sha, new_sha}, ref under refs/heads/.",
                )
                .await;
        }
        let (thread_id, user_id, key) = (self.thread_id, self.user_id, key.to_owned());
        let new = NewApproval {
            kind: a.kind,
            summary: a.summary,
            details: a.details,
            item_id: a.item_id,
        };
        let stored = self
            .core
            .commit(thread_id, move |store| async move {
                let turn = store.thread(thread_id).await?.and_then(|t| t.open_turn_id);
                store.request_approval(thread_id, user_id, &key, turn, &new).await
            })
            .await?;
        // Keep the result typed as the contract says.
        if let StoredResponse::Ok { result: Some(r) } = &stored {
            debug_assert!(serde_json::from_value::<ApprovalRequestResult>(r.clone()).is_ok());
        }
        Ok(stored)
    }

    pub(super) async fn approval_cancel(&self, key: &str, approval_id: Uuid) -> StoreResult<StoredResponse> {
        const METHOD: &str = "approval.cancel";
        let (thread_id, key2) = (self.thread_id, key.to_owned());
        let cancelled = self
            .core
            .commit(thread_id, move |store| async move {
                match store.cancel_approval(thread_id, &key2, approval_id).await? {
                    Some((stored, committed)) => Ok((Some(stored), committed)),
                    None => Ok((None, Committed::none())),
                }
            })
            .await?;
        match cancelled {
            Some(stored) => Ok(stored),
            None => {
                self.refuse(
                    key,
                    METHOD,
                    ErrorCode::ApprovalNotFound,
                    "No such approval in this thread.",
                )
                .await
            }
        }
    }
}
