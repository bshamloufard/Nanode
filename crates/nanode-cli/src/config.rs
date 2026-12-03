//! Where the client points and where it keeps its state.
//!
//! | Variable | Meaning |
//! |---|---|
//! | `NANODE_URL` | The control plane, e.g. `https://api.nanode.example` |
//! | `SUPABASE_URL` | The Supabase project (sign-in and refresh) |
//! | `SUPABASE_PUBLISHABLE_KEY` | Its publishable key |
//! | `NANODE_CONFIG_DIR` | The state directory; default `<config dir>/nanode` |
//!
//! The state directory holds `session.json` (mode 0600) and `device_id`.

use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};
use url::Url;
use uuid::Uuid;

/// The client's settings, read once from the environment.
#[derive(Clone, Debug)]
pub struct Settings {
    nanode_url: Option<Url>,
    supabase_url: Option<Url>,
    publishable_key: Option<String>,
    /// The state directory.
    pub dir: PathBuf,
}

fn url_var(name: &str) -> anyhow::Result<Option<Url>> {
    match std::env::var(name) {
        Ok(v) if !v.trim().is_empty() => Url::parse(v.trim().trim_end_matches('/'))
            .map(Some)
            .with_context(|| format!("{name} is not a URL")),
        _ => Ok(None),
    }
}

impl Settings {
    /// Reads the environment.
    pub fn from_env() -> anyhow::Result<Self> {
        let dir = match std::env::var_os("NANODE_CONFIG_DIR").filter(|v| !v.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => default_dir().context("no configuration directory: set NANODE_CONFIG_DIR")?,
        };
        Ok(Self {
            nanode_url: url_var("NANODE_URL")?,
            supabase_url: url_var("SUPABASE_URL")?,
            publishable_key: std::env::var("SUPABASE_PUBLISHABLE_KEY")
                .ok()
                .filter(|v| !v.trim().is_empty()),
            dir,
        })
    }

    /// Settings with every value given, for tests.
    pub fn new(nanode_url: Url, supabase_url: Url, publishable_key: String, dir: PathBuf) -> Self {
        Self {
            nanode_url: Some(nanode_url),
            supabase_url: Some(supabase_url),
            publishable_key: Some(publishable_key),
            dir,
        }
    }

    /// `NANODE_URL`.
    pub fn nanode_url(&self) -> anyhow::Result<&Url> {
        self.nanode_url.as_ref().context("NANODE_URL is not set")
    }

    /// `SUPABASE_URL` and `SUPABASE_PUBLISHABLE_KEY`.
    pub fn supabase(&self) -> anyhow::Result<(&Url, &str)> {
        let url = self.supabase_url.as_ref().context("SUPABASE_URL is not set")?;
        let key = self
            .publishable_key
            .as_deref()
            .context("SUPABASE_PUBLISHABLE_KEY is not set")?;
        Ok((url, key))
    }

    /// The session file.
    pub fn session_path(&self) -> PathBuf {
        self.dir.join("session.json")
    }

    /// This install's `device_id`, made and stored on first use.
    pub fn device_id(&self) -> anyhow::Result<Uuid> {
        let path = self.dir.join("device_id");
        match std::fs::read_to_string(&path) {
            Ok(text) => Uuid::parse_str(text.trim())
                .with_context(|| format!("{} does not hold a UUID", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let id = Uuid::new_v4();
                write_private(&path, format!("{id}\n").as_bytes())?;
                Ok(id)
            }
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }
}

/// `$XDG_CONFIG_HOME/nanode` or `~/.config/nanode`; on macOS
/// `~/Library/Application Support/nanode`.
fn default_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from);
    if cfg!(target_os = "macos") {
        return home.map(|h| h.join("Library/Application Support/nanode"));
    }
    match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir).join("nanode")),
        None => home.map(|h| h.join(".config/nanode")),
    }
}

/// Writes `bytes` to `path` with mode 0600, replacing it atomically. The
/// directory is made (mode 0700) when missing.
pub fn write_private(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let dir = path.parent().context("a file path has a directory")?;
    if !dir.exists() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .with_context(|| format!("making {}", dir.display()))?;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        bail!("bad file name {}", path.display());
    };
    let tmp = dir.join(format!(".{name}.{}", Uuid::new_v4().simple()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| format!("writing {}", tmp.display()))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn device_id_is_made_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let s = Settings {
            nanode_url: None,
            supabase_url: None,
            publishable_key: None,
            dir: dir.path().join("state"),
        };
        let a = s.device_id().unwrap();
        assert_eq!(s.device_id().unwrap(), a);
        let mode = std::fs::metadata(dir.path().join("state/device_id"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
