//! The daemon's files: the boot file it consumes, the session token it
//! keeps, and its single-instance lock.

use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use anyhow::Context;
use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;
use url::Url;
use uuid::Uuid;

/// The boot file the sandbox adapter writes (`/run/nanode/boot.json` in a
/// real image). Same shape as `nanode_sandbox::BootFile`.
#[derive(Clone, Deserialize)]
pub struct BootFile {
    pub control_url: Url,
    pub boot_token: String,
    pub thread_id: Uuid,
}

impl std::fmt::Debug for BootFile {
    // The boot token must not reach a log through `{:?}`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BootFile")
            .field("control_url", &self.control_url.as_str())
            .field("boot_token", &"[redacted]")
            .field("thread_id", &self.thread_id)
            .finish()
    }
}

/// Reads the boot file and deletes it. `None` when there is none. A file
/// that cannot be parsed is deleted too, since it can never become valid.
pub async fn take_boot_file(path: &Path) -> Option<BootFile> {
    let bytes = match tokio::fs::read(path).await {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "cannot read the boot file");
            return None;
        }
    };
    if let Err(e) = tokio::fs::remove_file(path).await {
        // The token is single-use, so a copy left behind is spent once the
        // control plane accepts it.
        tracing::warn!(path = %path.display(), error = %e, "cannot delete the boot file");
    }
    match serde_json::from_slice::<BootFile>(&bytes) {
        Ok(boot) => {
            tracing::info!(thread_id = %boot.thread_id, "boot file read and deleted");
            Some(boot)
        }
        Err(e) => {
            // serde_json's message names a position, never the content.
            tracing::error!(error = %e, "the boot file is malformed; ignored");
            None
        }
    }
}

/// `$NANODE_HOME/run`, where the daemon keeps its private files.
pub fn run_dir(home: &Path) -> PathBuf {
    home.join("run")
}

/// Path of the session-token file.
pub fn session_token_path(home: &Path) -> PathBuf {
    run_dir(home).join("session_token")
}

/// Path of the single-instance lock. `crates/nanode-sandbox`'s local
/// provider tries the same file to learn whether a daemon runs.
pub fn lock_path(home: &Path) -> PathBuf {
    run_dir(home).join("nanoded.lock")
}

/// Creates `$NANODE_HOME/run` (mode 0700) if needed.
pub fn ensure_run_dir(home: &Path) -> anyhow::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(run_dir(home))
        .with_context(|| format!("creating {}", run_dir(home).display()))
}

/// Takes the single-instance lock. `Ok(None)` when another daemon holds it.
/// The lock lasts as long as the returned value.
pub fn try_lock(home: &Path) -> anyhow::Result<Option<Flock<std::fs::File>>> {
    let path = lock_path(home);
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
        Ok(lock) => Ok(Some(lock)),
        Err((_, Errno::EWOULDBLOCK)) => Ok(None),
        Err((_, errno)) => Err(anyhow::anyhow!("locking {}: {errno}", path.display())),
    }
}

/// The saved session token, if there is one.
pub async fn read_session_token(home: &Path) -> Option<String> {
    match tokio::fs::read_to_string(session_token_path(home)).await {
        Ok(token) if !token.trim().is_empty() => Some(token.trim().to_owned()),
        Ok(_) => None,
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => {
            tracing::warn!(error = %e, "cannot read the session-token file");
            None
        }
    }
}

/// Saves the session token durably (mode 0600, written to a new file,
/// synced, then renamed over the old one), so a daemon that dies at any
/// moment leaves either the old token or the new one.
pub async fn save_session_token(home: &Path, token: &str) -> io::Result<()> {
    let path = session_token_path(home);
    let tmp = run_dir(home).join(format!(".session_token.{}", Uuid::new_v4()));
    let result = async {
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .await?;
        file.write_all(token.as_bytes()).await?;
        file.sync_all().await?;
        drop(file);
        tokio::fs::rename(&tmp, &path).await
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[tokio::test]
    async fn session_token_round_trips_with_mode_0600() {
        let home = tempfile::tempdir().expect("tmp");
        ensure_run_dir(home.path()).expect("run dir");
        assert_eq!(read_session_token(home.path()).await, None);
        save_session_token(home.path(), "nanode-dummy-a")
            .await
            .expect("save");
        save_session_token(home.path(), "nanode-dummy-b")
            .await
            .expect("save");
        assert_eq!(
            read_session_token(home.path()).await.as_deref(),
            Some("nanode-dummy-b")
        );
        let mode = std::fs::metadata(session_token_path(home.path()))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        // Only the token file is left: no temporary files.
        assert_eq!(std::fs::read_dir(run_dir(home.path())).expect("dir").count(), 1);
    }

    #[test]
    fn the_lock_is_exclusive() {
        let home = tempfile::tempdir().expect("tmp");
        ensure_run_dir(home.path()).expect("run dir");
        let first = try_lock(home.path()).expect("lock").expect("free");
        assert!(try_lock(home.path()).expect("lock").is_none());
        drop(first);
        assert!(try_lock(home.path()).expect("lock").is_some());
    }

    #[tokio::test]
    async fn a_malformed_boot_file_is_deleted_and_ignored() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("boot.json");
        std::fs::write(&path, b"{not json").expect("write");
        assert!(take_boot_file(&path).await.is_none());
        assert!(!path.exists());
        assert!(take_boot_file(&path).await.is_none());
    }
}
