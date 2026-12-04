//! Who owns what in a fake sandbox, and what the toolbox's file API may do.
//!
//! Daytona's file API acts as the sandbox's OS user, not as root: on a real
//! container made from Nanode's image (2026-12-04) it could not make
//! `/run/nanode` ("mkdir /run/nanode: permission denied", 400), write into
//! `/run`, give a file to root ("chown …: operation not permitted", 403) or
//! read `/etc/shadow` (403). The fake models that, so code that assumes a
//! root file API fails here as it does there.
//!
//! The fake runs every command and file call as the one user running the
//! tests, so ownership is logical: an owner recorded for a path (by
//! `/files/permissions`, by a file the API creates, or by the `chown` shim
//! in a command that runs as root) or, for a path with no record, the
//! image's owner of where it is (below). Modes are the real ones on disk.
//!
//! Approximations, all on the permissive side: groups are not modelled
//! (owner bits or other bits); records are kept by path, so a file a
//! command renames loses its record and falls back to its location's
//! owner; and commands themselves are not checked (a command run without
//! `sudo` can still write where only root could).

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use super::procs;

/// The file every owner record goes to, one `owner\tpath` line each; the
/// last line for a path wins.
pub fn owners_file(dir: &Path) -> PathBuf {
    procs::fake_dir(dir).join("owners")
}

fn canonical(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Every recorded owner, by canonical host path.
fn records(dir: &Path) -> BTreeMap<PathBuf, String> {
    let text = std::fs::read_to_string(owners_file(dir)).unwrap_or_default();
    text.lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(owner, path)| (PathBuf::from(path), owner.to_owned()))
        .collect()
}

/// Records `owner` for `host`, as a chown would.
pub fn record(dir: &Path, host: &Path, owner: &str) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(owners_file(dir))?;
    writeln!(f, "{owner}\t{}", canonical(host).display())
}

/// Forgets the records of `host` and everything under it (a delete).
pub fn forget(dir: &Path, host: &Path) {
    let host = canonical(host);
    let kept: String = records(dir)
        .into_iter()
        .filter(|(p, _)| !p.starts_with(&host))
        .map(|(p, o)| format!("{o}\t{}\n", p.display()))
        .collect();
    let _ = std::fs::write(owners_file(dir), kept);
}

/// Moves the records of `from` (and under it) to `to` (a rename keeps the
/// owner).
pub fn rename(dir: &Path, from: &Path, to: &Path) {
    let (from, to) = (canonical(from), canonical(to));
    let moved: String = records(dir)
        .into_iter()
        .filter(|(p, _)| !p.starts_with(&to))
        .map(|(p, o)| match p.strip_prefix(&from) {
            Ok(rest) if rest.as_os_str().is_empty() => (to.clone(), o),
            Ok(rest) => (to.join(rest), o),
            Err(_) => (p, o),
        })
        .map(|(p, o)| format!("{o}\t{}\n", p.display()))
        .collect();
    let _ = std::fs::write(owners_file(dir), moved);
}

/// The image's owner of a path nobody recorded an owner for: a user's home
/// is that user's; `/workspace`, and anything inside `/dev/shm` or `/tmp`
/// (made there by a command run as the sandbox's user), are the sandbox
/// user's; everything else is root's (`/`, `/run`, `/var/lib/nanode`, …).
fn default_owner(rel: &Path, user: &str) -> String {
    let parts: Vec<&str> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    match parts.as_slice() {
        ["home", name, ..] => (*name).to_owned(),
        ["workspace", ..] => user.to_owned(),
        ["dev", "shm", _, ..] | ["tmp", _, ..] => user.to_owned(),
        _ => "root".to_owned(),
    }
}

/// The logical owner of a host path inside the sandbox directory `dir`.
pub fn owner_of(dir: &Path, user: &str, host: &Path) -> String {
    let dir = canonical(dir);
    let host = canonical(host);
    if let Some(o) = records(&dir).get(&host) {
        return o.clone();
    }
    default_owner(host.strip_prefix(&dir).unwrap_or(Path::new("")), user)
}

/// The sandbox's user, acting through the file API.
pub struct Acting<'a> {
    pub dir: &'a Path,
    pub user: &'a str,
}

impl Acting<'_> {
    fn is_root(&self) -> bool {
        self.user == "root"
    }

    /// The owner of `host`.
    pub fn owner(&self, host: &Path) -> String {
        owner_of(self.dir, self.user, host)
    }

    /// Whether the acting user has `bit` (4 read, 2 write, 1 search) on
    /// `host`, by its logical owner and real mode.
    fn has(&self, host: &Path, bit: u32) -> bool {
        if self.is_root() {
            return true;
        }
        let Ok(meta) = std::fs::metadata(host) else {
            return false;
        };
        let mode = meta.permissions().mode();
        if self.owner(host) == self.user {
            mode & (bit << 6) != 0
        } else {
            mode & bit != 0
        }
    }

    /// Whether every directory from the sandbox's `/` down to `host`'s
    /// parent can be searched.
    pub fn may_reach(&self, host: &Path) -> bool {
        if self.is_root() {
            return true;
        }
        let Some(parent) = host.parent() else {
            return true;
        };
        let Ok(rel) = parent.strip_prefix(self.dir) else {
            return false;
        };
        let mut at = self.dir.to_path_buf();
        if !self.has(&at, 1) {
            return false;
        }
        for c in rel.components() {
            at.push(c);
            if at.exists() && !self.has(&at, 1) {
                return false;
            }
        }
        true
    }

    /// Whether the user may make, remove or rename entries in `dir_host`.
    pub fn may_write_in(&self, dir_host: &Path) -> bool {
        self.may_reach(dir_host) && self.has(dir_host, 1) && self.has(dir_host, 2)
    }

    /// Whether the user may make `host` and whatever directories above it
    /// are missing (`MkdirAll`): the deepest existing ancestor must be
    /// writable.
    pub fn may_create(&self, host: &Path) -> bool {
        let mut at = host.parent();
        while let Some(p) = at {
            if p.exists() {
                return self.may_write_in(p);
            }
            at = p.parent();
        }
        false
    }

    /// Whether the user may read the file `host`.
    pub fn may_read(&self, host: &Path) -> bool {
        self.may_reach(host) && self.has(host, 4)
    }

    /// Whether the user may overwrite the existing file `host`.
    pub fn may_write(&self, host: &Path) -> bool {
        self.may_reach(host) && self.has(host, 2)
    }

    /// Whether the user may change the mode of `host` (it must own it).
    pub fn may_chmod(&self, host: &Path) -> bool {
        self.is_root() || (self.may_reach(host) && self.owner(host) == self.user)
    }

    /// Whether the user may give `host` to `owner`: root may give anything
    /// to anyone; anyone else only to themselves, what they own.
    pub fn may_chown(&self, host: &Path, owner: &str) -> bool {
        self.is_root() || (owner == self.user && self.may_chmod(host))
    }

    /// Records a file the user just made as theirs.
    pub fn made(&self, host: &Path) {
        let _ = record(self.dir, host, self.user);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_sandbox_user_cannot_write_roots_directories_or_give_files_to_root() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sb");
        procs::make_sandbox_dir(&dir, "daytona").await.unwrap();
        let dir = canonical(&dir);
        let me = Acting {
            dir: &dir,
            user: "daytona",
        };
        // Nanode's image: /run is root's, no /run/nanode.
        assert_eq!(me.owner(&dir.join("run")), "root");
        assert!(!dir.join("run/nanode").exists());
        assert!(!me.may_create(&dir.join("run/nanode")));
        assert!(!me.may_create(&dir.join("run/nanode/boot.json")));
        // /dev/shm and /tmp are open; what is made there is the user's.
        assert!(me.may_create(&dir.join("dev/shm/x/boot.json")));
        std::fs::create_dir(dir.join("dev/shm/x")).unwrap();
        assert_eq!(me.owner(&dir.join("dev/shm/x")), "daytona");
        assert!(me.may_chown(&dir.join("dev/shm/x"), "daytona"));
        assert!(!me.may_chown(&dir.join("dev/shm/x"), "root"));
        // The home is the user's.
        assert!(me.may_create(&dir.join("home/daytona/a/b")));

        // A root 0700 directory: the user cannot reach into it.
        let nanode = dir.join("run/nanode");
        std::fs::create_dir(&nanode).unwrap();
        std::fs::set_permissions(&nanode, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(nanode.join("boot.json"), "{}").unwrap();
        assert!(!me.may_read(&nanode.join("boot.json")));
        assert!(!me.may_write_in(&nanode));
        assert!(!me.may_chmod(&nanode));
        // Recorded owners win, and follow a rename; a delete forgets them.
        record(&dir, &nanode, "daytona").unwrap();
        assert!(me.may_write_in(&nanode));
        rename(&dir, &nanode, &dir.join("run/elsewhere"));
        assert_eq!(me.owner(&nanode), "root");
        forget(&dir, &dir.join("run/elsewhere"));
        assert!(records(&dir).is_empty());

        // Root may do anything.
        let root = Acting {
            dir: &dir,
            user: "root",
        };
        assert!(root.may_create(&dir.join("run/nanode/boot.json")));
        assert!(root.may_chown(&dir.join("dev/shm/x"), "root"));
    }

    #[tokio::test]
    async fn the_chown_shim_lets_only_root_give_a_file_away() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sb");
        procs::make_sandbox_dir(&dir, "daytona").await.unwrap();
        let dir = canonical(&dir);
        let f = dir.join("tmp/f");
        std::fs::write(&f, "x").unwrap();
        let run = |user: &str| {
            let env = procs::Launch::base_env(&dir, user, &BTreeMap::new());
            std::process::Command::new("sh")
                .arg("-c")
                .arg(format!("chown root:root '{}'", f.display()))
                .env_clear()
                .envs(&env)
                .output()
                .unwrap()
        };
        let out = run("daytona");
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("Operation not permitted"));
        assert_eq!(owner_of(&dir, "daytona", &f), "daytona");
        let out = run("root");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(owner_of(&dir, "daytona", &f), "root");
    }
}
