//! Running things for the fake: process groups, the sandbox's directory
//! layout, and mapping the absolute paths the adapter uses into it.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use nix::sys::signal::{Signal, killpg};
use nix::unistd::{Pid, getpgrp};
use tokio::process::{Child, Command};

/// Sends a signal to a process group, never to our own group or to the
/// special groups 0 and 1.
pub fn signal_group(pgid: i32, signal: Signal) {
    if pgid <= 1 || pgid == getpgrp().as_raw() {
        tracing::warn!(pgid, "refusing to signal this process group");
        return;
    }
    if let Err(e) = killpg(Pid::from_raw(pgid), signal) {
        tracing::debug!(pgid, error = %e, "signal to process group failed");
    }
}

/// A stand-in for `sudo` placed first on every sandbox command's `PATH`.
/// It cannot change the uid (the fake runs as whoever runs the tests); it
/// switches `USER`, `LOGNAME` and `HOME`, which is what the tests check.
pub const SUDO_SHIM: &str = r#"#!/bin/sh
# sudo for the fake Daytona: switches the user's name and home only.
user=root
while [ $# -gt 0 ]; do
  case "$1" in
    -u) user="$2"; shift 2 ;;
    -n|-H|-E|-i) shift ;;
    --) shift; break ;;
    -*) echo "fake sudo: unsupported option $1" >&2; exit 1 ;;
    *) break ;;
  esac
done
if [ $# -eq 0 ]; then echo "fake sudo: no command" >&2; exit 1; fi
export USER="$user" LOGNAME="$user" HOME="$FAKE_DAYTONA_HOME_ROOT/$user"
mkdir -p "$HOME"
cd "$HOME" 2>/dev/null || true
exec "$@"
"#;

/// A stand-in for `chown`. The fake runs every command as one user, so it
/// cannot really give a file away; it records the new owner in the file
/// the toolbox's file API reads (`$FAKE_DAYTONA_OWNERS`, see `perms.rs`).
/// As on Linux, only root (`USER=root`, which the `sudo` shim sets) may
/// give a file to another user. Options are ignored, `-R` included.
pub const CHOWN_SHIM: &str = r#"#!/bin/sh
# chown for the fake Daytona: records the owner instead of changing it.
while [ $# -gt 0 ]; do
  case "$1" in
    --) shift; break ;;
    -*) shift ;;
    *) break ;;
  esac
done
spec="$1"; shift
owner="${spec%%:*}"
if [ -z "$owner" ] || [ $# -eq 0 ]; then echo "fake chown: usage: chown OWNER[:GROUP] FILE..." >&2; exit 1; fi
for p in "$@"; do
  if [ ! -e "$p" ]; then echo "chown: cannot access '$p': No such file or directory" >&2; exit 1; fi
  if [ "$USER" != root ] && [ "$owner" != "$USER" ]; then
    echo "chown: changing ownership of '$p': Operation not permitted" >&2; exit 1
  fi
  printf '%s\t%s\n' "$owner" "$(realpath "$p")" >> "$FAKE_DAYTONA_OWNERS"
done
"#;

/// A stand-in for `mount`: the fake mounts nothing (it may run as root on
/// the test machine, where a real mount would outlive the test). Fails as
/// `mount` does when it may not mount.
pub const MOUNT_SHIM: &str = r#"#!/bin/sh
echo "mount: the fake Daytona does not mount filesystems" >&2
exit 32
"#;

/// Where a sandbox keeps the fake's own files.
pub fn fake_dir(dir: &Path) -> PathBuf {
    dir.join(".fake")
}

/// `NANODE_HOME` of processes in the sandbox.
pub fn nanode_home(dir: &Path) -> PathBuf {
    dir.join("var/lib/nanode")
}

/// The user's home directory inside the sandbox.
pub fn home(dir: &Path, user: &str) -> PathBuf {
    dir.join("home").join(user)
}

/// Lays out a new sandbox directory as Nanode's image has it: `/run` but
/// no `/run/nanode` (the adapter makes that), `/var/lib/nanode`, the
/// user's home, `/workspace`, and `/dev/shm` and `/tmp` open to everyone
/// with the sticky bit. Ownership is logical (`perms.rs`); the real modes
/// are set here so the fake's permission checks can read them.
pub async fn make_sandbox_dir(dir: &Path, user: &str) -> std::io::Result<()> {
    for d in [
        home(dir, user),
        dir.join("run"),
        nanode_home(dir),
        dir.join("workspace"),
        dir.join("dev/shm"),
        dir.join("tmp"),
        fake_dir(dir).join("bin"),
        fake_dir(dir).join("out"),
    ] {
        tokio::fs::create_dir_all(&d).await?;
    }
    {
        use std::os::unix::fs::PermissionsExt;
        for (d, mode) in [
            (dir.to_path_buf(), 0o755),
            (dir.join("run"), 0o755),
            (dir.join("dev"), 0o755),
            (dir.join("dev/shm"), 0o1777),
            (dir.join("tmp"), 0o1777),
        ] {
            tokio::fs::set_permissions(&d, std::fs::Permissions::from_mode(mode)).await?;
        }
    }
    // Run as soon as a process starts, maybe while this process starts
    // another sandbox's: see [`crate::executable`].
    let bin = fake_dir(dir).join("bin");
    tokio::task::spawn_blocking(move || {
        for (name, text) in [("sudo", SUDO_SHIM), ("chown", CHOWN_SHIM), ("mount", MOUNT_SHIM)] {
            crate::executable::write(&bin.join(name), text)?;
        }
        Ok::<(), std::io::Error>(())
    })
    .await
    .map_err(std::io::Error::other)??;
    Ok(())
}

/// Maps a path from the file API into the sandbox's directory. Every
/// absolute path lands under the directory; a relative one is relative to
/// the user's home. `..` is refused so nothing escapes.
pub fn map_file_path(dir: &Path, user: &str, path: &str) -> Option<PathBuf> {
    let p = Path::new(path);
    if path.is_empty() || p.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    let rel: PathBuf = p
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .collect();
    Some(if p.is_absolute() {
        dir.join(rel)
    } else {
        home(dir, user).join(rel)
    })
}

fn boundary_before(c: Option<char>) -> bool {
    c.is_none_or(|c| c.is_whitespace() || "'\"=:;(|&<>`$".contains(c))
}

fn boundary_after(c: Option<char>) -> bool {
    c.is_none_or(|c| c.is_whitespace() || "/'\":;)|&<>`".contains(c))
}

/// Rewrites absolute paths in a shell command so they land in the
/// sandbox's directory: the daemon path becomes the real daemon binary,
/// and each mapped prefix (for example `/run/nanode`) becomes
/// `<dir>/run/nanode`. A prefix is replaced only where it stands as a
/// whole path, not inside a longer word.
pub fn map_command(command: &str, dir: &Path, daemon: Option<(&str, &Path)>, prefixes: &[String]) -> String {
    let mut maps: Vec<(String, String)> = Vec::new();
    if let Some((from, to)) = daemon {
        maps.push((from.to_owned(), to.to_string_lossy().into_owned()));
    }
    for p in prefixes {
        let p = p.trim_end_matches('/');
        if p.starts_with('/') && p.len() > 1 {
            maps.push((p.to_owned(), format!("{}{}", dir.to_string_lossy(), p)));
        }
    }
    // Longest first, so `/opt/nanode/bin/nanoded` wins over a shorter prefix.
    maps.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
    let mut out = String::with_capacity(command.len());
    let mut i = 0;
    'scan: while i < command.len() {
        let rest = &command[i..];
        let before = command[..i].chars().next_back();
        if rest.starts_with('/') && boundary_before(before) {
            for (from, to) in &maps {
                if let Some(after) = rest.strip_prefix(from.as_str())
                    && boundary_after(after.chars().next())
                {
                    out.push_str(to);
                    i += from.len();
                    continue 'scan;
                }
            }
        }
        let Some(c) = rest.chars().next() else { break };
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// What a command in a sandbox runs with.
#[derive(Debug, Clone)]
pub struct Launch {
    pub pgid: i32,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
}

impl Launch {
    /// The environment every sandbox command gets; nothing of the test
    /// process leaks in except `PATH`.
    pub fn base_env(dir: &Path, user: &str, extra: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        let host_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into());
        let mut env = BTreeMap::from([
            (
                "PATH".to_owned(),
                format!("{}:{host_path}", fake_dir(dir).join("bin").to_string_lossy()),
            ),
            ("HOME".to_owned(), home(dir, user).to_string_lossy().into_owned()),
            ("USER".to_owned(), user.to_owned()),
            ("LOGNAME".to_owned(), user.to_owned()),
            ("LANG".to_owned(), "C.UTF-8".to_owned()),
            (
                "NANODE_HOME".to_owned(),
                nanode_home(dir).to_string_lossy().into_owned(),
            ),
            (
                "FAKE_DAYTONA_HOME_ROOT".to_owned(),
                dir.join("home").to_string_lossy().into_owned(),
            ),
            (
                "FAKE_DAYTONA_OWNERS".to_owned(),
                super::perms::owners_file(dir).to_string_lossy().into_owned(),
            ),
        ]);
        env.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
        env
    }

    /// Spawns `sh -c command` in the sandbox's process group, with stdout
    /// and stderr going to the given files (which may be the same).
    pub fn spawn(&self, command: &str, stdout: &Path, stderr: &Path) -> std::io::Result<Child> {
        let out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(stdout)?;
        let err = if stderr == stdout {
            out.try_clone()?
        } else {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(stderr)?
        };
        Command::new("sh")
            .arg("-c")
            .arg(command)
            .current_dir(&self.cwd)
            .env_clear()
            .envs(&self.env)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .process_group(self.pgid)
            .kill_on_drop(false)
            .spawn()
    }
}

/// Starts the idle process that leads a sandbox's process group.
pub fn spawn_anchor(dir: &Path) -> std::io::Result<(Child, i32)> {
    let child = Command::new("sleep")
        .arg("2147483647")
        .current_dir(dir)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(false)
        .spawn()?;
    let pid = child
        .id()
        .ok_or_else(|| std::io::Error::other("anchor exited at once"))?;
    let pgid = i32::try_from(pid).map_err(std::io::Error::other)?;
    Ok((child, pgid))
}

/// An exit status as Daytona reports it: the code, or 128 + the signal.
pub fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(-1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_mapped_at_path_boundaries_only() {
        let dir = Path::new("/tmp/sb");
        let prefixes = vec!["/run/nanode".to_owned(), "/home".to_owned()];
        let daemon = Some(("/opt/nanode/bin/nanoded", Path::new("/build/nanoded")));
        assert_eq!(
            map_command(
                "/opt/nanode/bin/nanoded --boot-file /run/nanode/boot.json",
                dir,
                daemon,
                &prefixes
            ),
            "/build/nanoded --boot-file /tmp/sb/run/nanode/boot.json"
        );
        assert_eq!(
            map_command(
                "cat '/run/nanode/boot.json' x=/home/daytona",
                dir,
                daemon,
                &prefixes
            ),
            "cat '/tmp/sb/run/nanode/boot.json' x=/tmp/sb/home/daytona"
        );
        // Not whole paths: left alone.
        assert_eq!(
            map_command("/run/nanodex /homes a/run/nanode", dir, daemon, &prefixes),
            "/run/nanodex /homes a/run/nanode"
        );
        assert_eq!(
            map_command("echo é /home", dir, None, &prefixes),
            "echo é /tmp/sb/home"
        );
    }

    #[test]
    fn file_paths_stay_inside() {
        let dir = Path::new("/tmp/sb");
        assert_eq!(
            map_file_path(dir, "u", "/run/nanode/boot.json").unwrap(),
            dir.join("run/nanode/boot.json")
        );
        assert_eq!(
            map_file_path(dir, "u", "a.txt").unwrap(),
            dir.join("home/u/a.txt")
        );
        assert!(map_file_path(dir, "u", "/../etc/passwd").is_none());
        assert!(map_file_path(dir, "u", "").is_none());
    }
}
