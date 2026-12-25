//! The sweep: machines, rows and stored objects that nothing names any more.

use std::collections::BTreeMap;

use chrono::Utc;
use nanode_sandbox::{LABEL_ENV, LABEL_KEY, LABEL_NANODE};
use serde::Serialize;

use crate::core::Core;
use crate::store::StoreResult;

/// What one sweep did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct SweepReport {
    /// Machines destroyed.
    pub machines_destroyed: u64,
    /// `sandboxes` rows whose create never reached the provider, cleared.
    pub rows_cleared: u64,
    /// Capsule blobs deleted.
    pub blobs_deleted: u64,
    /// Expired `daemon_requests` rows deleted.
    pub rows_expired: u64,
    /// Stored artifacts past `expires_at` whose bytes were deleted.
    pub artifacts_expired: u64,
    /// Artifacts begun and never committed, deleted with their bytes.
    pub artifacts_abandoned: u64,
}

impl Core {
    /// Start a sweep in the background, unless one runs in this process
    /// (data-model.md, The reaper: a second asked for meanwhile is not
    /// started). `false` when one was running. The service's timer and
    /// `POST /internal/cron/sweep` both start it this way, so neither a
    /// request's time limit nor a caller that hangs up cuts it short.
    pub fn sweep_soon(&self) -> bool {
        let Ok(held) = self.sweeping.clone().try_lock_owned() else {
            return false;
        };
        let core = self.clone();
        tokio::spawn(async move {
            match core.sweep_held().await {
                Ok(report) => tracing::info!(?report, "sweep done"),
                Err(e) => tracing::warn!(error = %e, "sweep failed"),
            }
            drop(held);
        });
        true
    }

    /// One sweep now, unless one runs in this process: `None` then.
    pub async fn sweep(&self) -> StoreResult<Option<SweepReport>> {
        let Ok(_held) = self.sweeping.try_lock() else {
            return Ok(None);
        };
        self.sweep_held().await.map(Some)
    }

    /// The sweep (data-model.md, The reaper), with [`CoreInner::sweeping`]
    /// held: destroy machines carrying Nanode's label (for this
    /// environment) that the database does not know, believes destroyed,
    /// holds for an older generation, or whose thread should have none;
    /// skip any younger than the waking deadline. Then clear rows whose
    /// create never reached the provider, unreferenced capsule blobs, and
    /// expired rows.
    async fn sweep_held(&self) -> StoreResult<SweepReport> {
        let mut report = SweepReport::default();
        let young =
            Utc::now() - chrono::Duration::from_std(self.tunables.waking_deadline).unwrap_or_default();
        let labels = BTreeMap::from([
            (LABEL_NANODE.to_owned(), "1".to_owned()),
            (LABEL_ENV.to_owned(), self.config.env.clone()),
        ]);
        let machines = match self.provider.provider.list(&labels).await {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(error = %e, "sweep: listing machines failed");
                Vec::new()
            }
        };
        for info in machines {
            let key = info.labels.get(LABEL_KEY).cloned().unwrap_or_default();
            let known = if key.is_empty() {
                None
            } else {
                self.store.sandbox_by_key(&key).await?
            };
            let created = info.created_at.or(known.as_ref().map(|(r, _, _)| r.created_at));
            if created.is_some_and(|c| c > young) {
                continue;
            }
            // A row is written before every create, so a machine with no
            // row (or whose thread is gone) was never one this database
            // waits for.
            let unwanted = match &known {
                None => true,
                Some((row, state, generation)) => {
                    // A `failed` thread's paused machine at its generation
                    // was kept on purpose: it holds unsaved work.
                    let kept = state == "failed" && row.generation == *generation && row.paused_at.is_some();
                    row.destroyed_at.is_some()
                        || row.generation < *generation
                        || matches!(state.as_str(), "cold" | "deleting")
                        || (state == "failed" && !kept)
                }
            };
            if !unwanted {
                continue;
            }
            tracing::info!(machine = %info.sandbox.id, %key, "sweep: destroying a machine");
            if self.destroy_machine(&info.sandbox).await {
                report.machines_destroyed += 1;
                if let Some((row, _, _)) = known {
                    self.store.sandbox_destroyed(row.id).await?;
                }
            }
        }
        // Rows whose create never returned (phase 1, Known gaps 7).
        for row in self
            .store
            .unconfirmed_sandboxes(self.tunables.waking_deadline)
            .await?
        {
            let Some(found) = self.machines_by_key(&row.key).await else {
                continue;
            };
            let mut ok = true;
            for sandbox in found {
                ok &= self.destroy_machine(&sandbox).await;
            }
            if ok {
                self.store.sandbox_destroyed(row.id).await?;
                report.rows_cleared += 1;
            }
        }
        match self.capsules.sweep_blobs().await {
            Ok(n) => report.blobs_deleted = n,
            Err(e) => tracing::warn!(error = %e, "sweep: deleting unreferenced blobs failed"),
        }
        let artifacts = crate::artifacts::sweep(self).await;
        report.artifacts_expired = artifacts.expired;
        report.artifacts_abandoned = artifacts.abandoned;
        report.rows_expired = self
            .store
            .delete_expired(self.tunables.daemon_request_ttl)
            .await?;
        // GitHub: old webhook deliveries and linking attempts.
        crate::webhooks::sweep(self).await;
        crate::account::sweep(self).await;
        crate::model_accounts::sweep(self).await;
        if report.machines_destroyed > 0 || report.rows_cleared > 0 {
            // Each may have held a slot.
            self.promote(None).await?;
        }
        Ok(report)
    }
}
