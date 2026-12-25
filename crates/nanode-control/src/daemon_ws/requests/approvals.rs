//! `approval.request` and `approval.cancel`.

use nanode_proto::ErrorCode;
use nanode_proto::common::ApprovalKind;
use nanode_proto::daemon::{ApprovalRequest, ApprovalRequestResult};
use uuid::Uuid;

use super::pull_requests::push_details_valid;
use super::{Request, RequestError, RequestResult};
use crate::store::{NewApproval, StoredResponse};

impl Request {
    pub(super) async fn approval_request(&self, a: ApprovalRequest) -> RequestResult {
        if a.kind == ApprovalKind::PushDefaultBranch && !push_details_valid(&a.details) {
            return Err(RequestError::refused(
                ErrorCode::InvalidRequest,
                "details must be {repo, ref, old_sha, new_sha}, ref under refs/heads/.",
            ));
        }
        let (thread_id, user_id, key) = (self.thread_id, self.user_id, self.key.clone());
        let new = NewApproval {
            kind: a.kind,
            summary: a.summary,
            details: a.details,
            item_id: a.item_id,
        };
        let (answer, _) = self
            .core
            .commit(thread_id, move |store| async move {
                let turn = store.thread(thread_id).await?.and_then(|t| t.open_turn_id);
                store.request_approval(thread_id, user_id, &key, turn, &new).await
            })
            .await?;
        // Keep the result typed as the contract says.
        if let StoredResponse::Ok { result: Some(r) } = &answer {
            debug_assert!(serde_json::from_value::<ApprovalRequestResult>(r.clone()).is_ok());
        }
        Ok(answer)
    }

    pub(super) async fn approval_cancel(&self, approval_id: Uuid) -> RequestResult {
        let (thread_id, key) = (self.thread_id, self.key.clone());
        let cancelled = self
            .core
            .commit(thread_id, move |store| async move {
                store.cancel_approval(thread_id, &key, approval_id).await
            })
            .await?;
        match cancelled {
            Some((answer, _)) => Ok(answer),
            None => Err(RequestError::refused(
                ErrorCode::ApprovalNotFound,
                "No such approval in this thread.",
            )),
        }
    }
}
