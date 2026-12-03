//! Who the agent's processes run as (`docs/specs/p1-daemon.md`, Users).
//!
//! When the daemon is root, the agent user is `NANODE_AGENT_USER`, else the
//! single name in the root-owned file [`AGENT_USER_FILE`], else there is
//! none: the daemon warns and runs its children as itself. A named user that
//! does not exist, or is root, is a start-up error. When the daemon is not
//! root, both are ignored and children run as the daemon's own user.
//!
//! Children of a switched daemon are started through `setpriv`, which sets
//! the user's uid, gid and supplementary groups and nothing of root's
//! (`unsafe` is forbidden here, and std cannot set groups).

use std::ffi::OsStr;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use nix::unistd::{Gid, Uid, User};

/// The file the sandbox image provides to name the agent user.
pub const AGENT_USER_FILE: &str = "/etc/nanode/agent-user";

/// The program that starts a child as the agent user.
const SETPRIV: &str = "setpriv";

/// An unprivileged user the agent's processes run as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentUser {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    /// The home directory from the password database, when it exists.
    pub home: Option<PathBuf>,
}

/// The outcome of [`resolve`].
#[derive(Debug, PartialEq, Eq)]
pub enum Resolution {
    /// Children run as the daemon's own user; nothing to say.
    Same,
    /// The daemon is root and no agent user is configured: children run as
    /// root. The string is the warning for the log and the notice.
    SameWithWarning(String),
    /// Children run as this user.
    Switch(AgentUser),
    /// A configured agent user cannot be used. The harness is not started.
    Fatal(String),
}

/// Decides who children run as. `env_name` is `NANODE_AGENT_USER`; `file`
/// is [`AGENT_USER_FILE`] except in tests.
pub fn resolve(is_root: bool, env_name: Option<&str>, file: &Path) -> Resolution {
    if !is_root {
        return Resolution::Same;
    }
    let name = match env_name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) => name.to_owned(),
        None => match read_user_file(file) {
            Ok(Some(name)) => name,
            Ok(None) => {
                return Resolution::SameWithWarning(format!(
                    "the daemon runs as root and no agent user is configured (NANODE_AGENT_USER or {}); \
                     the agent's processes run as root",
                    file.display()
                ));
            }
            Err(e) => return Resolution::Fatal(e),
        },
    };
    match User::from_name(&name) {
        Ok(Some(user)) if user.uid.is_root() => Resolution::Fatal(format!("the agent user {name:?} is root")),
        Ok(Some(user)) => Resolution::Switch(AgentUser {
            name,
            uid: user.uid.as_raw(),
            gid: user.gid.as_raw(),
            home: Some(user.dir).filter(|d| d.is_dir()),
        }),
        Ok(None) => Resolution::Fatal(format!("the agent user {name:?} does not exist")),
        Err(e) => Resolution::Fatal(format!("looking up the agent user {name:?}: {e}")),
    }
}

/// The name in the agent-user file. `Ok(None)` when there is no file; an
/// error for a file not owned by root, writable by group or others, or not
/// holding exactly one name.
fn read_user_file(path: &Path) -> Result<Option<String>, String> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("reading {}: {e}", path.display())),
    };
    if meta.uid() != 0 {
        return Err(format!("{} is not owned by root; refused", path.display()));
    }
    if meta.mode() & 0o022 != 0 {
        return Err(format!(
            "{} is writable by group or others; refused",
            path.display()
        ));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let name = text.trim();
    if name.is_empty() || name.contains(char::is_whitespace) {
        return Err(format!("{} must hold exactly one user name", path.display()));
    }
    Ok(Some(name.to_owned()))
}

/// Whether this process runs as root.
pub fn is_root() -> bool {
    Uid::effective().is_root()
}

/// Who the daemon's children run as, and how to start them.
#[derive(Clone, Debug)]
pub struct Runner {
    user: Option<AgentUser>,
}

impl Runner {
    pub fn new(user: Option<AgentUser>) -> Self {
        Self { user }
    }

    /// The agent user, when children switch to one.
    pub fn user(&self) -> Option<&AgentUser> {
        self.user.as_ref()
    }

    /// A command for `program` that runs as the agent user. The caller sets
    /// the environment (cleared here), the working directory and stdio.
    pub fn command(&self, program: impl AsRef<OsStr>) -> tokio::process::Command {
        let mut cmd = match &self.user {
            None => tokio::process::Command::new(program),
            Some(user) => {
                let mut cmd = tokio::process::Command::new(SETPRIV);
                cmd.arg(format!("--reuid={}", user.uid))
                    .arg(format!("--regid={}", user.gid))
                    .arg("--init-groups")
                    .arg("--")
                    .arg(program);
                cmd
            }
        };
        cmd.env_clear();
        cmd
    }

    /// Gives `path` to the agent user (nothing when children do not switch).
    pub fn chown(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(user) = &self.user {
            nix::unistd::chown(path, Some(Uid::from_raw(user.uid)), Some(Gid::from_raw(user.gid)))
                .map_err(|e| anyhow::anyhow!("giving {} to {}: {e}", path.display(), user.name))?;
        }
        Ok(())
    }

    /// [`Runner::chown`] for `path` and everything under it, without
    /// following symbolic links.
    pub fn chown_tree(&self, path: &Path) -> anyhow::Result<()> {
        if self.user.is_none() {
            return Ok(());
        }
        let meta = std::fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() {
            return Ok(());
        }
        self.chown(path)?;
        if meta.is_dir() {
            for entry in std::fs::read_dir(path)? {
                self.chown_tree(&entry?.path())?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_daemon_that_is_not_root_ignores_both_settings() {
        assert_eq!(
            resolve(false, Some("nobody"), Path::new("/nonexistent")),
            Resolution::Same
        );
    }

    #[test]
    fn root_without_settings_warns_and_runs_children_as_itself() {
        let dir = tempfile::tempdir().expect("tmp");
        assert!(matches!(
            resolve(true, None, &dir.path().join("agent-user")),
            Resolution::SameWithWarning(_)
        ));
    }

    #[test]
    fn unknown_or_root_users_are_fatal() {
        let dir = tempfile::tempdir().expect("tmp");
        let file = dir.path().join("agent-user");
        assert!(matches!(
            resolve(true, Some("no-such-user-for-nanode"), &file),
            Resolution::Fatal(_)
        ));
        assert!(matches!(resolve(true, Some("root"), &file), Resolution::Fatal(_)));
    }

    #[test]
    fn the_variable_wins_over_the_file() {
        let dir = tempfile::tempdir().expect("tmp");
        let file = dir.path().join("agent-user");
        std::fs::write(&file, "root\n").expect("write");
        assert!(matches!(
            resolve(true, Some("nobody"), &file),
            Resolution::Switch(AgentUser { ref name, .. }) if name == "nobody"
        ));
    }

    /// Needs root to own the file, and a user `nobody`.
    #[test]
    fn the_file_is_read_only_when_root_owns_it_and_nobody_else_can_write_it() {
        if !is_root() || User::from_name("nobody").ok().flatten().is_none() {
            eprintln!("skipped: needs root and a user `nobody`");
            return;
        }
        let dir = tempfile::tempdir().expect("tmp");
        let file = dir.path().join("agent-user");
        std::fs::write(&file, "  nobody \n").expect("write");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("mode");
        assert!(matches!(
            resolve(true, None, &file),
            Resolution::Switch(AgentUser { ref name, .. }) if name == "nobody"
        ));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o664)).expect("mode");
        assert!(matches!(resolve(true, None, &file), Resolution::Fatal(_)));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("mode");
        nix::unistd::chown(&file, Some(Uid::from_raw(65534)), None).expect("chown");
        assert!(matches!(resolve(true, None, &file), Resolution::Fatal(_)));
        nix::unistd::chown(&file, Some(Uid::from_raw(0)), None).expect("chown");
        std::fs::write(&file, "two names\n").expect("write");
        assert!(matches!(resolve(true, None, &file), Resolution::Fatal(_)));
    }
}
