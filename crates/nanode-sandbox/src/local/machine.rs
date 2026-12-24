//! One machine's directory: what is stored in it and where, its lock, and
//! the files the provider writes there.

use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use super::io_fatal;
use crate::types::{BootFile, ProviderError};

/// Where the daemon keeps its single-instance lock, relative to
/// `NANODE_HOME`. The daemon (`crates/nanode-daemon`) uses the same path; the
/// provider tries the lock to learn whether a daemon is running.
pub const DAEMON_LOCK_FILE: &str = "run/nanoded.lock";

/// What the provider stores about a machine, in `<dir>/meta.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Meta {
    pub(super) key: String,
    pub(super) labels: BTreeMap<String, String>,
    pub(super) state: StoredState,
    pub(super) created_at: DateTime<Utc>,
    /// The machine's process group; `None` while stopped.
    pub(super) pgid: Option<i32>,
    /// The start time of the group's leader, in clock ticks since boot
    /// (field 22 of `/proc/<pid>/stat`), to tell the group from a later one
    /// with the same id. Absent in machines made before it was recorded;
    /// their group is then not trusted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) pgid_start: Option<u64>,
    /// The sessions daemons were started in (see the module doc), until
    /// nothing but their placeholder is left.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) sessions: Vec<Session>,
}

impl Meta {
    /// The machine is stopped: no process group stands for it any more.
    pub(super) fn mark_stopped(&mut self) {
        self.state = StoredState::Stopped;
        self.pgid = None;
        self.pgid_start = None;
    }
}

/// A daemon's session: its id (its placeholder leader's process id) and
/// the leader's start time, to tell it from a later session with that id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Session {
    pub(super) sid: i32,
    pub(super) start: u64,
}

/// The state the provider last put a machine in. What `get` reports also
/// depends on whether the process group is still alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StoredState {
    Running,
    Paused,
    Stopped,
}

/// One machine directory.
pub(super) struct Machine {
    dir: PathBuf,
}

/// The exclusive per-machine lock; released on drop.
pub(super) type MachineLock = Flock<std::fs::File>;

impl Machine {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub(super) fn name(&self) -> String {
        self.dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn meta_file(&self) -> PathBuf {
        self.dir.join("meta.json")
    }

    pub(super) fn lock_file(&self) -> PathBuf {
        self.dir.join(".lock")
    }

    pub(super) fn boot_file(&self) -> PathBuf {
        self.dir.join("run/nanode/boot.json")
    }

    pub(super) fn nanode_home(&self) -> PathBuf {
        self.dir.join("var/lib/nanode")
    }

    pub(super) fn workspace(&self) -> PathBuf {
        self.dir.join("workspace")
    }

    pub(super) fn user_home(&self) -> PathBuf {
        self.dir.join("home")
    }

    pub(super) fn daemon_log(&self) -> PathBuf {
        self.dir.join("daemon.log")
    }

    /// Makes the machine's directories, all 0700, except that with
    /// `passable` the machine directory and `NANODE_HOME`, with the
    /// directories between them, are 0711 for an agent user.
    pub(super) async fn make_dirs(&self, passable: bool) -> Result<(), ProviderError> {
        let open = if passable { 0o711 } else { 0o700 };
        for (dir, mode) in [
            (self.dir.clone(), open),
            (self.dir.join("run/nanode"), 0o700),
            (self.dir.join("var"), open),
            (self.dir.join("var/lib"), open),
            (self.nanode_home(), open),
            (self.workspace(), 0o700),
            (self.user_home(), 0o700),
        ] {
            tokio::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .await
                .map_err(|e| io_fatal("creating the machine directory", e))?;
            // Set apart from creating: the umask may narrow a created mode.
            tokio::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode))
                .await
                .map_err(|e| io_fatal("creating the machine directory", e))?;
        }
        Ok(())
    }

    /// Takes the machine's lock, waiting for whoever holds it. `NotFound`
    /// when the machine does not exist.
    pub(super) async fn lock(&self) -> Result<MachineLock, ProviderError> {
        if !tokio::fs::try_exists(&self.dir).await.unwrap_or(false) {
            return Err(ProviderError::NotFound);
        }
        lock_file(self.lock_file()).await
    }

    pub(super) async fn read_meta(&self) -> Result<Meta, ProviderError> {
        let bytes = match tokio::fs::read(self.meta_file()).await {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(ProviderError::NotFound),
            Err(e) => return Err(io_fatal("reading meta.json", e)),
        };
        serde_json::from_slice(&bytes)
            .map_err(|e| ProviderError::fatal(format!("meta.json of {} is malformed: {e}", self.name())))
    }

    pub(super) async fn write_meta(&self, meta: &Meta) -> Result<(), ProviderError> {
        let bytes = serde_json::to_vec_pretty(meta)
            .map_err(|e| ProviderError::fatal(format!("encoding meta.json: {e}")))?;
        write_atomically(&self.meta_file(), &bytes).await
    }

    /// Writes the boot file with mode 0600, atomically, so the daemon never
    /// reads half of it.
    pub(super) async fn write_boot_file(&self, boot: &BootFile) -> Result<(), ProviderError> {
        let bytes = serde_json::to_vec(boot)
            .map_err(|e| ProviderError::fatal(format!("encoding the boot file: {e}")))?;
        write_atomically(&self.boot_file(), &bytes).await
    }
}

/// Writes `bytes` to a new file beside `path` with mode 0600 and renames it
/// over `path`.
async fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), ProviderError> {
    let file_name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{file_name}.{}", uuid::Uuid::new_v4()));
    let result = async {
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .await?;
        file.write_all(bytes).await?;
        file.flush().await?;
        drop(file);
        tokio::fs::rename(&tmp, path).await
    }
    .await;
    if let Err(e) = result {
        let _ = tokio::fs::remove_file(&tmp).await;
        if e.kind() == io::ErrorKind::NotFound {
            // The directory is gone: the machine was destroyed meanwhile.
            return Err(ProviderError::NotFound);
        }
        return Err(io_fatal("writing a machine file", e));
    }
    Ok(())
}

pub(super) async fn lock_file(path: PathBuf) -> Result<MachineLock, ProviderError> {
    tokio::task::spawn_blocking(move || {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(|e| match e.kind() {
                io::ErrorKind::NotFound => ProviderError::NotFound,
                _ => io_fatal("opening the machine lock", e),
            })?;
        Flock::lock(file, FlockArg::LockExclusive)
            .map_err(|(_, errno)| ProviderError::fatal(format!("locking the machine: {errno}")))
    })
    .await
    .map_err(|e| ProviderError::fatal(format!("locking the machine: {e}")))?
}

/// Whether a daemon holds its single-instance lock in this machine.
pub(super) async fn daemon_running(machine: &Machine) -> bool {
    let path = machine.nanode_home().join(DAEMON_LOCK_FILE);
    tokio::task::spawn_blocking(move || {
        let Ok(file) = std::fs::File::open(&path) else {
            return false;
        };
        match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            // Nobody held it; dropping releases it at once.
            Ok(_lock) => false,
            Err((_, errno)) => errno == Errno::EWOULDBLOCK,
        }
    })
    .await
    .unwrap_or(false)
}

pub(super) async fn remove_machine_dir(machine: &Machine) -> Result<(), ProviderError> {
    match tokio::fs::remove_dir_all(&machine.dir).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_fatal("removing the machine directory", e)),
    }
}

/// Machine names become directory names, so only a safe alphabet is
/// accepted.
pub(super) fn validate_name(name: &str) -> Result<(), ProviderError> {
    let ok = !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if ok {
        Ok(())
    } else {
        Err(ProviderError::fatal(format!(
            "{name:?} is not a valid local machine name"
        )))
    }
}
