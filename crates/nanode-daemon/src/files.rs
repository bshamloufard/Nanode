//! The daemon's files: the boot file it consumes, the session token it
//! keeps, and its single-instance lock.

use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::Context;
use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg};
use serde::Deserialize;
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

/// Deletes a boot file the daemon does not need, after a `welcome`: its
/// token is good for 15 minutes and must not sit on disk unused.
pub async fn discard_boot_file(path: &Path) {
    match tokio::fs::remove_file(path).await {
        Ok(()) => tracing::info!(path = %path.display(), "unused boot file deleted after welcome"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!(path = %path.display(), error = %e, "cannot delete the boot file"),
    }
}

/// `$NANODE_HOME/run`, where the daemon keeps its files. Traversable by
/// everyone (the agent user will reach `daemon.sock` here) but not
/// listable; the token files in it are root-only.
pub fn run_dir(home: &Path) -> PathBuf {
    home.join("run")
}

/// Mode of [`run_dir`].
const RUN_DIR_MODE: u32 = 0o711;

/// Path of the session-token file.
pub fn session_token_path(home: &Path) -> PathBuf {
    run_dir(home).join("session_token")
}

/// Path of the file holding the control plane's URL, kept beside the
/// session token so a restarted daemon without a boot file knows where to
/// dial.
pub fn control_url_path(home: &Path) -> PathBuf {
    run_dir(home).join("control_url")
}

/// Path of the single-instance lock. `crates/nanode-sandbox`'s local
/// provider tries the same file to learn whether a daemon runs.
pub fn lock_path(home: &Path) -> PathBuf {
    run_dir(home).join("nanoded.lock")
}

/// Creates `$NANODE_HOME/run` if needed and gives it mode 0711, also when
/// an earlier daemon made it 0700.
pub fn ensure_run_dir(home: &Path) -> anyhow::Result<()> {
    let dir = run_dir(home);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(RUN_DIR_MODE)
        .create(&dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(RUN_DIR_MODE))
        .with_context(|| format!("setting the mode of {}", dir.display()))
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

/// The saved control URL, if there is one that parses.
pub async fn read_control_url(home: &Path) -> Option<Url> {
    match tokio::fs::read_to_string(control_url_path(home)).await {
        Ok(text) => match Url::parse(text.trim()) {
            Ok(url) => Some(url),
            Err(e) => {
                tracing::warn!(error = %e, "the saved control URL does not parse; ignored");
                None
            }
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => {
            tracing::warn!(error = %e, "cannot read the control-URL file");
            None
        }
    }
}

/// Saves the session token durably; see [`write_private`].
pub async fn save_session_token(home: &Path, token: &str) -> io::Result<()> {
    write_private(&session_token_path(home), token.as_bytes()).await
}

/// Saves the control URL durably; see [`write_private`].
pub async fn save_control_url(home: &Path, url: &Url) -> io::Result<()> {
    write_private(&control_url_path(home), url.as_str().as_bytes()).await
}

/// Writes a root-only file (mode 0600) durably, off the runtime's workers;
/// see [`replace`].
async fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let (path, bytes) = (path.to_owned(), bytes.to_owned());
    tokio::task::spawn_blocking(move || write_atomic(&path, &bytes, 0o600)).await?
}

/// Writes a small file the daemon must not lose (`state.json`), blocking;
/// see [`replace`].
pub fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    replace(path, mode, |file| file.write_all(bytes))
}

/// Replaces the file at `path` whole and durably: what `write` puts into a
/// new file beside it (made with `mode`, less the umask) is synced, renamed
/// over the old entry, and the directory synced. A process or machine that
/// dies at any moment leaves either the old content or the new one, and
/// never loses the rename; an old entry that is a symbolic link is
/// replaced, not followed.
pub fn replace(
    path: &Path,
    mode: u32,
    write: impl FnOnce(&mut std::fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::other(format!(
            "{} is not a file's path",
            path.display()
        )));
    };
    let tmp = dir.join(format!(".{}.{}", name.to_string_lossy(), Uuid::new_v4()));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)
        .and_then(|mut file| {
            write(&mut file)?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return written;
    }
    // The rename is durable only once the directory entry is on disk.
    std::fs::File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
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

    #[tokio::test]
    async fn control_url_round_trips_with_mode_0600() {
        let home = tempfile::tempdir().expect("tmp");
        ensure_run_dir(home.path()).expect("run dir");
        assert_eq!(read_control_url(home.path()).await, None);
        let url = Url::parse("https://cp.example/base/").expect("url");
        save_control_url(home.path(), &url).await.expect("save");
        assert_eq!(read_control_url(home.path()).await, Some(url));
        let mode = std::fs::metadata(control_url_path(home.path()))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::write(control_url_path(home.path()), "not a url").expect("write");
        assert_eq!(read_control_url(home.path()).await, None);
    }

    #[test]
    fn an_old_0700_run_dir_becomes_traversable() {
        let home = tempfile::tempdir().expect("tmp");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(run_dir(home.path()))
            .expect("old dir");
        ensure_run_dir(home.path()).expect("run dir");
        let mode = std::fs::metadata(run_dir(home.path()))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o711);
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

    #[test]
    fn a_replacement_that_fails_leaves_the_old_file_and_nothing_else() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("state.json");
        write_atomic(&path, b"old", 0o600).expect("write");
        let failed = replace(&path, 0o600, |file| {
            file.write_all(b"half")?;
            Err(io::Error::other("no more"))
        });
        assert!(failed.is_err());
        assert_eq!(std::fs::read(&path).expect("read"), b"old");
        assert_eq!(std::fs::read_dir(dir.path()).expect("dir").count(), 1);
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
