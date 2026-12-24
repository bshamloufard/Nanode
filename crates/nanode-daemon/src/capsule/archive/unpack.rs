//! Unpacking an archive by the rules for its entries (capsule.md, Unpacking).

use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

/// The most bytes an unpack writes in all; a hostile archive cannot fill
/// the disk beyond it (the capsule caps are far below).
pub const UNPACK_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// Where to unpack, and what may not be written there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnpackRequest {
    /// The directory entries are relative to; it must exist.
    pub root: PathBuf,
    /// Paths (relative to the root) no entry may be in or under: the
    /// repositories, when loose files are unpacked into the workspace.
    pub refuse: Vec<String>,
}

/// What an unpack wrote and refused.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnpackReport {
    pub files: u64,
    /// One line per refused entry: `refused <path>: <why>`.
    pub refused: Vec<String>,
}

/// Unpacks a zstd-compressed tar archive under `request.root` by the rules
/// of capsule.md: an entry with an absolute path, a `..` component, or of
/// type device, socket or FIFO is refused, and no entry is written through
/// a symbolic link, whether it was on disk or came earlier in the archive.
/// Entries inside a `.git` directory or under `refuse` are refused too.
pub fn unpack(request: &UnpackRequest, input: impl Read) -> io::Result<UnpackReport> {
    let root_meta = std::fs::symlink_metadata(&request.root)?;
    if !root_meta.is_dir() {
        return Err(io::Error::other(format!(
            "{} is not a directory",
            request.root.display()
        )));
    }
    let decoder = zstd::stream::Decoder::new(input)?;
    let mut archive = tar::Archive::new(decoder);
    let mut report = UnpackReport::default();
    let mut written: u64 = 0;
    for entry in archive.entries()? {
        let mut entry = entry?;
        let raw = entry.path_bytes().into_owned();
        let shown = String::from_utf8_lossy(&raw).into_owned();
        let mut refuse = |why: &str| report.refused.push(format!("refused {shown}: {why}"));
        let rel = match entry_path(&raw) {
            Ok(rel) => rel,
            Err(why) => {
                refuse(why);
                continue;
            }
        };
        if rel.components().any(|c| c.as_os_str() == ".git") {
            refuse("inside a .git directory");
            continue;
        }
        if request.refuse.iter().any(|r| rel.starts_with(Path::new(r))) {
            refuse("inside a repository");
            continue;
        }
        let kind = entry.header().entry_type();
        let what = match kind {
            tar::EntryType::Regular | tar::EntryType::Continuous => What::File,
            tar::EntryType::Symlink => What::Symlink,
            tar::EntryType::Directory => What::Dir,
            tar::EntryType::Char | tar::EntryType::Block => {
                refuse("a device");
                continue;
            }
            tar::EntryType::Fifo => {
                refuse("a FIFO");
                continue;
            }
            tar::EntryType::Link => {
                refuse("a hard link");
                continue;
            }
            // Pax and GNU long-name records are read by the tar crate
            // itself; anything else carries no file.
            _ => continue,
        };
        let size = entry.header().size().unwrap_or(0);
        if written + size > UNPACK_MAX_BYTES {
            refuse("over the unpack limit");
            continue;
        }
        let parent = match safe_parent(&request.root, &rel) {
            Ok(parent) => parent,
            Err(why) => {
                refuse(&why);
                continue;
            }
        };
        let target = request.root.join(&rel);
        let existing = std::fs::symlink_metadata(&target).ok();
        let result = match what {
            What::Dir => match existing {
                Some(meta) if meta.is_dir() => Ok(()),
                Some(_) => Err("something other than a directory is in the way".to_owned()),
                None => std::fs::create_dir(&target).map_err(|e| e.to_string()),
            },
            What::File | What::Symlink if existing.as_ref().is_some_and(|m| m.is_dir()) => {
                Err("a directory is in the way".to_owned())
            }
            What::File => {
                let mode = entry.header().mode().unwrap_or(0o644) & 0o777;
                let mtime = entry.header().mtime().ok();
                write_file(&parent, &target, mode, mtime, &mut entry).map(|n| written += n)
            }
            What::Symlink => match entry.link_name() {
                Ok(Some(link)) => write_symlink(&parent, &target, &link),
                _ => Err("a symbolic link without a target".to_owned()),
            },
        };
        match result {
            Ok(()) => {
                if !matches!(what, What::Dir) {
                    report.files += 1;
                }
            }
            Err(why) => refuse(&why),
        }
    }
    Ok(report)
}

enum What {
    File,
    Symlink,
    Dir,
}

/// An entry's path as a relative path of plain components (`.` dropped),
/// or why it is refused.
fn entry_path(raw: &[u8]) -> Result<PathBuf, &'static str> {
    let path = Path::new(std::ffi::OsStr::from_bytes(raw));
    if path.as_os_str().is_empty() {
        return Err("an empty path");
    }
    let mut rel = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Normal(part) => rel.push(part),
            Component::CurDir => {}
            Component::ParentDir => return Err("a .. component"),
            Component::RootDir | Component::Prefix(_) => return Err("an absolute path"),
        }
    }
    if rel.as_os_str().is_empty() {
        return Err("an empty path");
    }
    Ok(rel)
}

/// The entry's parent directory, created where missing. Refused when any
/// directory on the way is a symbolic link or not a directory.
fn safe_parent(root: &Path, rel: &Path) -> Result<PathBuf, String> {
    let mut dir = root.to_path_buf();
    let parts: Vec<_> = rel.components().collect();
    for part in &parts[..parts.len().saturating_sub(1)] {
        dir.push(part.as_os_str());
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err("a symbolic link is on its path".to_owned());
            }
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err("a file is on its path".to_owned()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(dir)
}

/// A temporary name beside `target`.
fn temp_beside(parent: &Path) -> PathBuf {
    parent.join(format!(".nanode-unpack-{}", uuid::Uuid::new_v4().simple()))
}

/// Writes a new file and renames it over `target`, so an entry that is a
/// symbolic link is replaced, never followed. Returns the bytes written.
fn write_file(
    parent: &Path,
    target: &Path,
    mode: u32,
    mtime: Option<u64>,
    data: &mut impl Read,
) -> Result<u64, String> {
    let tmp = temp_beside(parent);
    let result = (|| -> io::Result<u64> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let n = io::copy(data, &mut file)?;
        file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        if let Some(mtime) = mtime {
            file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(mtime))?;
        }
        std::fs::rename(&tmp, target)?;
        Ok(n)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map_err(|e| e.to_string())
}

fn write_symlink(parent: &Path, target: &Path, link: &Path) -> Result<(), String> {
    let tmp = temp_beside(parent);
    let result = std::os::unix::fs::symlink(link, &tmp).and_then(|()| std::fs::rename(&tmp, target));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map_err(|e| e.to_string())
}
