//! The configured snapshots: the startup check that each is there, of the
//! configured class and active, and activating one Daytona set inactive.

use std::collections::BTreeSet;

use reqwest::Method;
use tokio::time::Instant;

use super::DaytonaProvider;
use super::wire::WireSnapshot;
use crate::ProviderError;

impl DaytonaProvider {
    /// The startup check: every configured snapshot exists, is of the
    /// configured class (`DAYTONA_SANDBOX_CLASS`), and is active (an
    /// inactive one is activated). Refuses otherwise, because the snapshot
    /// decides the isolation class and the adapter reports the configured
    /// one. Classes are never mixed.
    pub async fn verify(&self) -> Result<(), ProviderError> {
        let class = self.config.sandbox_class;
        tracing::info!(
            sandbox_class = class.as_str(),
            isolation = ?class.isolation(),
            "daytona sandbox class"
        );
        let mut checked = BTreeSet::new();
        for (image, sizes) in &self.config.snapshots {
            for (size, snapshot) in sizes {
                if !checked.insert(snapshot.clone()) {
                    continue;
                }
                self.verify_snapshot(image, size, snapshot).await?;
            }
        }
        if checked.is_empty() {
            return Err(ProviderError::fatal("no Daytona snapshot is configured"));
        }
        Ok(())
    }

    async fn verify_snapshot(&self, image: &str, size: &str, name: &str) -> Result<(), ProviderError> {
        let deadline = Instant::now() + self.config.deadlines.request;
        let url = self.api(&["snapshots", name])?;
        let snap: WireSnapshot = match self
            .http
            .send_json(self.http.request(Method::GET, url), deadline)
            .await
        {
            Ok(s) => s,
            Err(f) if matches!(f.code(), Some(404)) => {
                return Err(ProviderError::fatal(format!("snapshot {name:?} does not exist")));
            }
            Err(f) => return Err(f.to_error()),
        };
        let class = snap.sandbox_class.as_deref().unwrap_or("unknown");
        let wanted = self.config.sandbox_class.as_str();
        if class != wanted {
            return Err(ProviderError::fatal(format!(
                "snapshot {name:?} is of class {class:?}, but DAYTONA_SANDBOX_CLASS asks for {wanted}; \
                 refusing to start"
            )));
        }
        match snap.state.as_deref().unwrap_or("unknown") {
            "active" => {}
            "inactive" => self.activate_snapshot(name, deadline).await?,
            other => {
                return Err(ProviderError::fatal(format!(
                    "snapshot {name:?} is {other}, not active"
                )));
            }
        }
        if let Some(class) = self.config.sizes.iter().find(|s| s.name == size) {
            let differs = snap.cpu.is_some_and(|c| c as u32 != class.vcpus)
                || snap.mem.is_some_and(|m| (m * 1024.0) as u32 != class.memory_mib)
                || snap.disk.is_some_and(|d| d as u32 != class.disk_gib);
            if differs {
                tracing::warn!(
                    snapshot = name,
                    image,
                    size,
                    "snapshot resources differ from the size class"
                );
            }
        }
        tracing::info!(snapshot = name, image, size, class, "daytona snapshot verified");
        Ok(())
    }

    pub(super) async fn activate_snapshot(&self, name: &str, deadline: Instant) -> Result<(), ProviderError> {
        tracing::info!(snapshot = name, "activating inactive daytona snapshot");
        let url = self.api(&["snapshots", name, "activate"])?;
        match self
            .http
            .send(self.http.request(Method::POST, url), deadline)
            .await
        {
            Ok(_) => Ok(()),
            // Activated meanwhile by someone else.
            Err(f) if f.code() == Some(400) && f.message.to_ascii_lowercase().contains("already") => Ok(()),
            Err(f) => Err(f.to_error()),
        }
    }
}
