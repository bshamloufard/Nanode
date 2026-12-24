//! The user the agent runs as, when the tests run as root.

use std::path::Path;

use anyhow::Context as _;

/// Whether the tests run as root (effective user id 0).
pub fn running_as_root() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Uid:"))
                .map(|l| l.split_whitespace().nth(2) == Some("0"))
        })
        .unwrap_or(false)
}

/// A user the agent runs as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentUser {
    /// The login name.
    pub name: String,
    /// The user id.
    pub uid: u32,
    /// The primary group id.
    pub gid: u32,
}

impl AgentUser {
    /// The user named `name` in `/etc/passwd`, if there is one.
    pub fn lookup(name: &str) -> Option<Self> {
        let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
        passwd.lines().find_map(|line| {
            let fields: Vec<&str> = line.split(':').collect();
            if fields.len() < 4 || fields[0] != name {
                return None;
            }
            Some(Self {
                name: name.to_owned(),
                uid: fields[2].parse().ok()?,
                gid: fields[3].parse().ok()?,
            })
        })
    }
}

/// Makes `dir` passable by every user (0711), and checks that each of its
/// parents already is, so an agent user can reach the machines under it.
pub(super) fn make_passable(dir: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o711))
        .with_context(|| format!("making {} passable", dir.display()))?;
    for parent in dir.ancestors().skip(1) {
        let mode = std::fs::metadata(parent)
            .with_context(|| format!("reading {}", parent.display()))?
            .permissions()
            .mode();
        anyhow::ensure!(
            mode & 0o001 != 0,
            "{} is not passable by other users (mode {:o}), so the agent user cannot reach its machines; \
             set TMPDIR to a directory whose every parent is",
            parent.display(),
            mode & 0o7777
        );
    }
    Ok(())
}
