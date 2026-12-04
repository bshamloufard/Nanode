//! `approvals`: requested by the daemon, decided by the user, withdrawn by
//! the daemon or closed with their turn. Each gets exactly one
//! `approval.resolved`.

use nanode_proto::EventData;
use nanode_proto::common::{ApprovalDecision, ApprovalKind, ResolvedBy};
use nanode_proto::events::{ApprovalRequested, ApprovalResolved};
use serde_json::{Map, Value};
use sqlx::PgConnection;
use uuid::Uuid;

use super::events::append_into;
use super::{Committed, NewEvent, Store, StoreResult};
use crate::seams::RefUpdate;

/// An `approvals` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ApprovalRow {
    /// The approval.
    pub id: Uuid,
    /// The thread.
    pub thread_id: Uuid,
    /// The turn that asked.
    pub turn_id: Option<Uuid>,
    /// `push_default_branch`, …
    pub kind: String,
    /// Null while pending.
    pub decision: Option<String>,
    /// Who resolved it.
    pub resolved_by: Option<String>,
}

/// An approval the daemon asks for.
#[derive(Debug, Clone)]
pub struct NewApproval {
    /// What it is for.
    pub kind: ApprovalKind,
    /// One line.
    pub summary: String,
    /// Kind-specific.
    pub details: Map<String, Value>,
    /// The tool call that asked.
    pub item_id: Option<String>,
}

/// What a user's decision did.
#[derive(Debug)]
// Returned once per call and consumed at once; boxing buys nothing.
#[allow(clippy::large_enum_variant)]
pub enum DecideOutcome {
    /// Recorded; `approval.resolved` appended.
    Resolved(Committed),
    /// The same decision by the user was already recorded.
    Same,
    /// It was resolved otherwise.
    Conflict,
    /// No such approval in this thread.
    NotFound,
}

/// Resolve one pending approval and append its `approval.resolved`. Returns
/// false when it was not pending.
pub(crate) async fn resolve(
    conn: &mut PgConnection,
    thread_id: Uuid,
    approval_id: Uuid,
    decision: &ApprovalDecision,
    by: &ResolvedBy,
    committed: &mut Committed,
) -> StoreResult<bool> {
    let updated = sqlx::query(
        "UPDATE approvals SET decision = $3, resolved_by = $4, resolved_at = now()
         WHERE id = $1 AND thread_id = $2 AND decision IS NULL",
    )
    .bind(approval_id)
    .bind(thread_id)
    .bind(decision.as_str())
    .bind(by.as_str())
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if updated == 0 {
        return Ok(false);
    }
    let event = NewEvent::control(
        None,
        &EventData::ApprovalResolved(ApprovalResolved {
            approval_id,
            decision: decision.clone(),
            by: by.clone(),
        }),
    )?;
    append_into(conn, thread_id, &event, committed).await?;
    Ok(true)
}

/// Cancel every pending approval of a turn, by `by`.
pub(crate) async fn cancel_turn(
    conn: &mut PgConnection,
    thread_id: Uuid,
    turn_id: Uuid,
    by: &ResolvedBy,
    committed: &mut Committed,
) -> StoreResult<Vec<Uuid>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM approvals WHERE thread_id = $1 AND turn_id = $2 AND decision IS NULL
         ORDER BY created_at, id",
    )
    .bind(thread_id)
    .bind(turn_id)
    .fetch_all(&mut *conn)
    .await?;
    let mut cancelled = Vec::new();
    for id in ids {
        if resolve(conn, thread_id, id, &ApprovalDecision::Cancelled, by, committed).await? {
            cancelled.push(id);
        }
    }
    Ok(cancelled)
}

/// Insert an approval and append `approval.requested`, inside the caller's
/// transaction.
pub(crate) async fn request(
    conn: &mut PgConnection,
    thread_id: Uuid,
    user_id: Uuid,
    turn_id: Option<Uuid>,
    new: &NewApproval,
    committed: &mut Committed,
) -> StoreResult<Uuid> {
    let id = Uuid::now_v7();
    let event = NewEvent::control(
        None,
        &EventData::ApprovalRequested(ApprovalRequested {
            approval_id: id,
            kind: new.kind.clone(),
            summary: new.summary.clone(),
            details: new.details.clone(),
            item_id: new.item_id.clone(),
            expires_at: None,
        }),
    )?;
    let stored = append_into(conn, thread_id, &event, committed).await?;
    sqlx::query(
        "INSERT INTO approvals (id, thread_id, user_id, turn_id, item_id, kind, summary, details, requested_seq)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(id)
    .bind(thread_id)
    .bind(user_id)
    .bind(turn_id)
    .bind(&new.item_id)
    .bind(new.kind.as_str())
    .bind(&new.summary)
    .bind(Value::Object(new.details.clone()))
    .bind(stored.seq)
    .execute(&mut *conn)
    .await?;
    Ok(id)
}

impl Store {
    /// An approval of this thread.
    pub async fn approval(&self, thread_id: Uuid, approval_id: Uuid) -> StoreResult<Option<ApprovalRow>> {
        Ok(sqlx::query_as(
            "SELECT id, thread_id, turn_id, kind, decision, resolved_by FROM approvals
             WHERE id = $1 AND thread_id = $2",
        )
        .bind(approval_id)
        .bind(thread_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// A decision from the user.
    pub async fn decide_approval(
        &self,
        thread_id: Uuid,
        approval_id: Uuid,
        decision: &ApprovalDecision,
    ) -> StoreResult<DecideOutcome> {
        let mut tx = self.pool.begin().await?;
        let mut committed = Committed::none();
        if resolve(
            &mut tx,
            thread_id,
            approval_id,
            decision,
            &ResolvedBy::User,
            &mut committed,
        )
        .await?
        {
            tx.commit().await?;
            return Ok(DecideOutcome::Resolved(committed));
        }
        tx.rollback().await?;
        Ok(match self.approval(thread_id, approval_id).await? {
            None => DecideOutcome::NotFound,
            Some(a)
                if a.decision.as_deref() == Some(decision.as_str())
                    && a.resolved_by.as_deref() == Some(ResolvedBy::User.as_str()) =>
            {
                DecideOutcome::Same
            }
            Some(_) => DecideOutcome::Conflict,
        })
    }

    /// Decisions on the given approvals that are resolved, in the order
    /// given. Unknown and pending ones are left out.
    pub async fn resolved_decisions(
        &self,
        thread_id: Uuid,
        ids: &[Uuid],
    ) -> StoreResult<Vec<(Uuid, ApprovalDecision)>> {
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT id, decision FROM approvals WHERE thread_id = $1 AND id = ANY($2) AND decision IS NOT NULL",
        )
        .bind(thread_id)
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        Ok(ids
            .iter()
            .filter_map(|id| {
                rows.iter()
                    .find(|(rid, _)| rid == id)
                    .map(|(_, d)| (*id, ApprovalDecision::from(d.as_str())))
            })
            .collect())
    }

    /// Use an approved, unused `push_default_branch` approval whose details
    /// are exactly this update: mark it used in the same statement that
    /// finds it, so it authorises one push. The repository compares without
    /// regard to case; ref and commits exactly. Its id; `None` when there
    /// is none.
    pub async fn use_push_approval(
        &self,
        thread_id: Uuid,
        update: &RefUpdate<'_>,
    ) -> StoreResult<Option<Uuid>> {
        let used: Option<Uuid> = sqlx::query_scalar(
            "UPDATE approvals SET used_at = now()
             WHERE used_at IS NULL AND id = (
               SELECT id FROM approvals
               WHERE thread_id = $1 AND kind = 'push_default_branch' AND decision = 'approved'
                 AND used_at IS NULL
                 AND lower(details->>'repo') = lower($2) AND details->>'ref' = $3
                 AND details->>'old_sha' = $4 AND details->>'new_sha' = $5
               ORDER BY created_at, id
               LIMIT 1
               FOR UPDATE SKIP LOCKED)
             RETURNING id",
        )
        .bind(thread_id)
        .bind(update.repo)
        .bind(update.git_ref)
        .bind(update.old_sha)
        .bind(update.new_sha)
        .fetch_optional(&self.pool)
        .await?;
        Ok(used)
    }
}
