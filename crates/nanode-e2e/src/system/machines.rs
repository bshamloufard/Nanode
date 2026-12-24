//! The machines of the system's local provider, seen from outside.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use nanode_sandbox::local::{LocalConfig, LocalProvider, RunChange};
use nanode_sandbox::{LABEL_THREAD, ProviderCheckHooks as _, SandboxInfo, SandboxProvider as _};
use uuid::Uuid;

use super::System;

impl System {
    /// The local provider, as the control plane made its own.
    fn provider(&self) -> LocalProvider {
        LocalProvider::new(LocalConfig::new(&self.sandbox_root, &self.bins.nanoded))
    }

    /// The machine directories under the local provider's root.
    pub fn sandbox_dirs(&self) -> Vec<PathBuf> {
        std::fs::read_dir(&self.sandbox_root)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|e| e.path())
                    // The provider keeps its own files under hidden names.
                    .filter(|p| {
                        p.is_dir()
                            && !p
                                .file_name()
                                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The local provider's root.
    pub fn sandbox_root(&self) -> &Path {
        &self.sandbox_root
    }

    /// Every machine the local provider reports, of any thread.
    pub async fn machines(&self) -> Vec<SandboxInfo> {
        self.provider()
            .list(&BTreeMap::new())
            .await
            .expect("listing the local provider's machines")
    }

    /// The machines the local provider reports for `thread`.
    pub async fn machines_of(&self, thread: Uuid) -> Vec<SandboxInfo> {
        let id = thread.to_string();
        self.machines()
            .await
            .into_iter()
            .filter(|m| m.labels.get(LABEL_THREAD) == Some(&id))
            .collect()
    }

    /// A machine's directory under the local provider's root.
    pub fn machine_dir(&self, machine: &SandboxInfo) -> PathBuf {
        self.sandbox_root.join(&machine.sandbox.id)
    }

    /// The thread's one machine; panics unless there is exactly one.
    pub async fn only_machine(&self, thread: Uuid) -> SandboxInfo {
        let mut machines = self.machines_of(thread).await;
        assert_eq!(machines.len(), 1, "one machine for {thread}: {machines:?}");
        machines.remove(0)
    }

    /// Kills every process of the machine (its daemon, Pi, whatever the
    /// agent runs) and keeps its directory, as a machine that crashed.
    pub async fn kill_machine(&self, machine: &SandboxInfo) {
        self.provider()
            .force_stop(&machine.sandbox)
            .await
            .expect("killing the machine's processes");
    }

    /// The thread's workspace in its one machine.
    pub async fn workspace(&self, thread: Uuid) -> PathBuf {
        let machine = self.only_machine(thread).await;
        self.machine_dir(&machine).join("workspace")
    }

    /// The local provider's run log: when each machine started and stopped
    /// running, as the provider recorded it (`nanode_sandbox::local`, "The
    /// run log").
    pub fn run_log(&self) -> Vec<RunChange> {
        nanode_sandbox::local::read_run_log(&self.sandbox_root).expect("reading the provider's run log")
    }
}

/// Kills every machine's processes and removes its directory, printing the
/// daemon logs first when asked.
pub(super) async fn destroy_machines(root: &Path, daemon_bin: &Path, show_logs: bool) {
    let provider = LocalProvider::new(LocalConfig::new(root, daemon_bin));
    let Ok(machines) = provider.list(&BTreeMap::new()).await else {
        return;
    };
    for machine in machines {
        if show_logs || std::env::var_os("NANODE_E2E_LOGS").is_some() {
            let log = root.join(&machine.sandbox.id).join("daemon.log");
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            eprintln!(
                "---- daemon.log of {} ----\n{text}---- end ----",
                machine.sandbox.id
            );
        }
        if let Err(e) = provider.destroy(&machine.sandbox).await {
            eprintln!("could not destroy sandbox {}: {e}", machine.sandbox.id);
        }
    }
}
