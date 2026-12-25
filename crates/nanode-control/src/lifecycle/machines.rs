//! A thread's machines at the provider: calls tried again while they may pass,
//! and machines destroyed until none is left.

use std::collections::BTreeMap;

use nanode_sandbox::{LABEL_KEY, ProviderError, SandboxRef};
use uuid::Uuid;

use crate::core::Core;
use crate::store::StoreResult;

impl Core {
    /// Call the provider, retrying `Transient` with exponential backoff
    /// (at least what the vendor asked for).
    pub(crate) async fn with_retries<T, F, Fut>(&self, mut call: F) -> Result<T, ProviderError>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<T, ProviderError>>,
    {
        let mut backoff = self.tunables.provider_backoff;
        let mut tries = 0;
        loop {
            match call().await {
                Err(ProviderError::Transient { retry_after }) if tries < self.tunables.provider_retries => {
                    tries += 1;
                    let wait = retry_after.map_or(backoff, |r| r.max(backoff));
                    tokio::select! {
                        () = tokio::time::sleep(wait) => {}
                        () = self.shutdown.cancelled() => return Err(ProviderError::Transient { retry_after }),
                    }
                    backoff = backoff.saturating_mul(2);
                }
                other => return other,
            }
        }
    }

    /// Destroy one machine; `true` when it is gone.
    pub(super) async fn destroy_machine(&self, sandbox: &SandboxRef) -> bool {
        let provider = self.provider.provider.clone();
        match self
            .with_retries(|| {
                let (provider, sandbox) = (provider.clone(), sandbox.clone());
                async move { provider.destroy(&sandbox).await }
            })
            .await
        {
            Ok(()) | Err(ProviderError::NotFound) => true,
            Err(e) => {
                tracing::warn!(machine = %sandbox.id, error = %e, "destroy failed");
                false
            }
        }
    }

    /// The machines carrying a sandbox key, for a row whose `create` never
    /// returned.
    pub(super) async fn machines_by_key(&self, key: &str) -> Option<Vec<SandboxRef>> {
        let labels = BTreeMap::from([(LABEL_KEY.to_owned(), key.to_owned())]);
        match self.provider.provider.list(&labels).await {
            Ok(found) => Some(found.into_iter().map(|i| i.sandbox).collect()),
            Err(e) => {
                tracing::warn!(%key, error = %e, "listing machines failed");
                None
            }
        }
    }

    /// Destroy the thread's live sandboxes: all of them, or those of
    /// generations older than `below`. A row whose `create` never returned
    /// is looked up by its key; when nothing carries it yet the row stays
    /// live (the create may still be in flight, and a superseded attempt
    /// destroys its own machine); the sweep clears it once it is older than
    /// the waking deadline. Failures are logged and left for the next pass.
    pub async fn destroy_sandboxes(&self, thread_id: Uuid, below: Option<i64>) {
        let rows = match self.store.live_sandboxes(thread_id).await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!(%thread_id, error = %e, "listing sandboxes failed");
                return;
            }
        };
        for row in rows {
            if below.is_some_and(|b| row.generation >= b) {
                continue;
            }
            let refs = if row.provider_ref.is_empty() {
                match self.machines_by_key(&row.key).await {
                    Some(found) if found.is_empty() => continue,
                    Some(found) => found,
                    None => continue,
                }
            } else {
                vec![SandboxRef {
                    provider: row.provider.clone(),
                    id: row.provider_ref.clone(),
                }]
            };
            let mut ok = true;
            for sandbox in refs {
                ok &= self.destroy_machine(&sandbox).await;
            }
            if ok && let Err(e) = self.store.sandbox_destroyed(row.id).await {
                tracing::warn!(%thread_id, error = %e, "recording a destroyed sandbox failed");
            }
        }
    }

    /// Whether a machine the provider confirmed is still recorded live. A
    /// row whose create never returned does not count: the sweep clears it,
    /// and destroys any machine that carries its key.
    pub(super) async fn machines_left(&self, thread_id: Uuid) -> StoreResult<bool> {
        Ok(self
            .store
            .live_sandboxes(thread_id)
            .await?
            .iter()
            .any(|r| !r.provider_ref.is_empty()))
    }
}
