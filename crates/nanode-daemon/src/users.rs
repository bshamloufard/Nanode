//! Who the agent's processes run as.
//!
//! When the daemon is root, the agent user is `NANODE_AGENT_USER`, else the
//! single name in the root-owned file [`AGENT_USER_FILE`]. With neither, a
//! root daemon does not start the harness (the agent would run as root),
//! unless `NANODE_ALLOW_ROOT_AGENT=1` allows it for local development. A
//! named user that does not exist, or is root, is a start-up error. When the
//! daemon is not root, all three are ignored and children run as the
//! daemon's own user.
//!
//! Children of a switched daemon are started through [`SETPRIV`], by its
//! fixed path, which gives them the user's uid, gid and own supplementary
//! groups, no-new-privileges, no capabilities, and a parent-death signal
//! (`unsafe` is forbidden here, and std cannot set groups). The child then
//! changes into its working directory through `env --chdir`, as the agent
//! user, so root never follows a path the agent can change.

use std::ffi::{OsStr, OsString};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use nix::unistd::{Uid, User};

/// The file the sandbox image provides to name the agent user.
pub const AGENT_USER_FILE: &str = "/etc/nanode/agent-user";

/// The program that starts a child as the agent user. A fixed path: a
/// `PATH` lookup by the root daemon could find a program the agent wrote.
pub const SETPRIV: &str = "/usr/bin/setpriv";

/// Where the daemon looks for the programs it starts itself. Only
/// root-owned system directories: a root daemon must not pick up a program
/// the agent wrote.
pub const SYSTEM_PATH: [&str; 6] = [
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
];

/// `PATH` for the programs the daemon itself runs as the agent user.
pub const AGENT_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// Changes into the child's working directory after the switch.
const ENV: &str = "/usr/bin/env";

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
    /// The daemon is root, no agent user is configured, and running the
    /// agent as root is allowed: children run as root. The string is the
    /// warning for the log and the notice.
    SameWithWarning(String),
    /// Children run as this user.
    Switch(AgentUser),
    /// The agent cannot be run safely. The harness is not started.
    Fatal(String),
}

/// Decides who children run as. `env_name` is `NANODE_AGENT_USER`; `file`
/// is [`AGENT_USER_FILE`] except in tests; `allow_root` is
/// `NANODE_ALLOW_ROOT_AGENT=1`.
pub fn resolve(is_root: bool, env_name: Option<&str>, file: &Path, allow_root: bool) -> Resolution {
    if !is_root {
        return Resolution::Same;
    }
    let name = match env_name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) => name.to_owned(),
        None => match read_user_file(file) {
            Ok(Some(name)) => name,
            Ok(None) if allow_root => {
                return Resolution::SameWithWarning(format!(
                    "the daemon runs as root and no agent user is configured (NANODE_AGENT_USER or {}); \
                     NANODE_ALLOW_ROOT_AGENT=1, so the agent's processes run as root",
                    file.display()
                ));
            }
            Ok(None) => {
                return Resolution::Fatal(format!(
                    "the daemon runs as root and no agent user is configured (NANODE_AGENT_USER or {}); \
                     the agent is not run as root (NANODE_ALLOW_ROOT_AGENT=1 allows that, for local \
                     development only)",
                    file.display()
                ));
            }
            Err(e) => return Resolution::Fatal(e),
        },
    };
    if !Path::new(SETPRIV).is_file() {
        return Resolution::Fatal(format!(
            "{SETPRIV} is missing, so the daemon cannot switch to the agent user {name:?}"
        ));
    }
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

/// The first executable `name` in [`SYSTEM_PATH`].
pub fn find_program(name: &str) -> Option<PathBuf> {
    SYSTEM_PATH
        .iter()
        .map(|dir| Path::new(dir).join(name))
        .find(|path| is_executable(path))
}

pub fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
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

    /// A command for `program` that runs as the agent user in `cwd`. The
    /// caller sets the environment (cleared here) and stdio. When switching,
    /// a bare `program` is looked up in the `PATH` the caller gives the
    /// child, by the agent user.
    pub fn command(&self, program: impl AsRef<OsStr>, cwd: &Path) -> tokio::process::Command {
        let mut cmd = match &self.user {
            None => {
                let mut cmd = tokio::process::Command::new(program);
                cmd.current_dir(cwd);
                cmd
            }
            Some(user) => {
                let mut chdir = OsString::from("--chdir=");
                chdir.push(cwd);
                let mut cmd = tokio::process::Command::new(SETPRIV);
                cmd.arg(format!("--reuid={}", user.uid))
                    .arg(format!("--regid={}", user.gid))
                    .arg("--init-groups")
                    .arg("--no-new-privs")
                    .arg("--inh-caps=-all")
                    .arg("--bounding-set=-all")
                    // A daemon that dies takes the child with it.
                    .arg("--pdeathsig=KILL")
                    .arg("--")
                    .arg(ENV)
                    .arg(chdir)
                    .arg("--")
                    .arg(program)
                    // Root starts `setpriv` where the agent can change nothing.
                    .current_dir("/");
                cmd
            }
        };
        cmd.env_clear();
        cmd
    }

    /// Gives `path` itself to the agent user, never following a symbolic
    /// link (nothing when children do not switch). Only for a path in a
    /// directory the agent cannot write, so that it cannot swap the entry.
    pub fn give(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(user) = &self.user {
            std::os::unix::fs::lchown(path, Some(user.uid), Some(user.gid))
                .map_err(|e| anyhow::anyhow!("giving {} to {}: {e}", path.display(), user.name))?;
        }
        Ok(())
    }

    /// Gives an open file the daemon made for a child, such as a pipe, to
    /// the agent user (nothing when children do not switch). A pipe the
    /// root daemon makes is root's, readable by root alone: a child that
    /// reads its descriptor directly is not stopped, but one that opens it
    /// by path (`/dev/fd/N`, as Claude Code opens `--mcp-config`) is,
    /// since Linux checks the pipe's own owner.
    pub fn give_fd(&self, fd: impl std::os::fd::AsFd) -> anyhow::Result<()> {
        if let Some(user) = &self.user {
            nix::unistd::fchown(
                fd,
                Some(Uid::from_raw(user.uid)),
                Some(nix::unistd::Gid::from_raw(user.gid)),
            )
            .map_err(|e| anyhow::anyhow!("giving a descriptor to {}: {e}", user.name))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_found_only_in_system_directories() {
        assert!(find_program("no-such-program-for-nanode").is_none());
        assert!(find_program("sh").is_some_and(|p| SYSTEM_PATH.iter().any(|d| p.starts_with(d))));
    }

    #[test]
    fn a_daemon_that_is_not_root_ignores_the_settings() {
        assert_eq!(
            resolve(false, Some("nobody"), Path::new("/nonexistent"), false),
            Resolution::Same
        );
    }

    #[test]
    fn root_without_settings_does_not_run_the_agent_unless_allowed() {
        let dir = tempfile::tempdir().expect("tmp");
        let file = dir.path().join("agent-user");
        assert!(matches!(resolve(true, None, &file, false), Resolution::Fatal(_)));
        assert!(matches!(
            resolve(true, None, &file, true),
            Resolution::SameWithWarning(_)
        ));
    }

    #[test]
    fn unknown_or_root_users_are_fatal() {
        let dir = tempfile::tempdir().expect("tmp");
        let file = dir.path().join("agent-user");
        assert!(matches!(
            resolve(true, Some("no-such-user-for-nanode"), &file, true),
            Resolution::Fatal(_)
        ));
        assert!(matches!(
            resolve(true, Some("root"), &file, true),
            Resolution::Fatal(_)
        ));
    }

    #[test]
    fn the_variable_wins_over_the_file() {
        if !Path::new(SETPRIV).is_file() {
            eprintln!("SKIPPED the_variable_wins_over_the_file: {SETPRIV} is missing");
            return;
        }
        let dir = tempfile::tempdir().expect("tmp");
        let file = dir.path().join("agent-user");
        std::fs::write(&file, "root\n").expect("write");
        assert!(matches!(
            resolve(true, Some("nobody"), &file, false),
            Resolution::Switch(AgentUser { ref name, .. }) if name == "nobody"
        ));
    }

    /// Needs root to own the file, and a user `nobody`.
    #[test]
    fn the_file_is_read_only_when_root_owns_it_and_nobody_else_can_write_it() {
        if !is_root() || User::from_name("nobody").ok().flatten().is_none() || !Path::new(SETPRIV).is_file() {
            eprintln!(
                "SKIPPED the_file_is_read_only_when_root_owns_it_and_nobody_else_can_write_it: \
                 needs root, a user `nobody` and {SETPRIV}"
            );
            return;
        }
        let dir = tempfile::tempdir().expect("tmp");
        let file = dir.path().join("agent-user");
        std::fs::write(&file, "  nobody \n").expect("write");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("mode");
        assert!(matches!(
            resolve(true, None, &file, false),
            Resolution::Switch(AgentUser { ref name, .. }) if name == "nobody"
        ));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o664)).expect("mode");
        assert!(matches!(resolve(true, None, &file, true), Resolution::Fatal(_)));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("mode");
        nix::unistd::chown(&file, Some(Uid::from_raw(65534)), None).expect("chown");
        assert!(matches!(resolve(true, None, &file, true), Resolution::Fatal(_)));
        nix::unistd::chown(&file, Some(Uid::from_raw(0)), None).expect("chown");
        std::fs::write(&file, "two names\n").expect("write");
        assert!(matches!(resolve(true, None, &file, true), Resolution::Fatal(_)));
    }

    /// Runs a child through the switch and reads back what it got.
    #[tokio::test]
    async fn a_switched_child_has_no_privileges_left_and_starts_in_its_directory() {
        let Ok(Some(nobody)) = User::from_name("nobody") else {
            eprintln!(
                "SKIPPED a_switched_child_has_no_privileges_left_and_starts_in_its_directory: no user nobody"
            );
            return;
        };
        if !is_root() || !Path::new(SETPRIV).is_file() {
            eprintln!(
                "SKIPPED a_switched_child_has_no_privileges_left_and_starts_in_its_directory: needs root and {SETPRIV}"
            );
            return;
        }
        let dir = tempfile::tempdir().expect("tmp");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).expect("mode");
        let runner = Runner::new(Some(AgentUser {
            name: "nobody".into(),
            uid: nobody.uid.as_raw(),
            gid: nobody.gid.as_raw(),
            home: None,
        }));
        let out = runner
            .command("sh", dir.path())
            .env("PATH", "/usr/bin:/bin")
            .args([
                "-c",
                "pwd; grep -E '^(Uid|Groups|NoNewPrivs|CapEff|CapBnd)' /proc/self/status",
            ])
            .output()
            .await
            .expect("run");
        let text = String::from_utf8_lossy(&out.stdout);
        let line = |name: &str| {
            text.lines()
                .find(|l| l.starts_with(name))
                .map(|l| l.split_whitespace().skip(1).collect::<Vec<_>>().join(" "))
                .unwrap_or_default()
        };
        assert_eq!(
            text.lines().next(),
            Some(dir.path().to_str().expect("utf-8")),
            "{text}"
        );
        let uid = nobody.uid.to_string();
        assert_eq!(line("Uid:"), [uid.as_str(); 4].join(" "), "{text}");
        assert!(!line("Groups:").split(' ').any(|g| g == "0"), "{text}");
        assert_eq!(line("NoNewPrivs:"), "1", "{text}");
        assert_eq!(line("CapEff:"), "0000000000000000", "{text}");
        assert_eq!(line("CapBnd:"), "0000000000000000", "{text}");
    }
}
