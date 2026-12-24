//! The capsule's file archives (capsule.md, "What is in it" and
//! "Unpacking"): zstd-compressed tar archives of untracked and loose files,
//! packed within the caps and the deny list, and unpacked by rules that
//! keep every entry inside its directory.
//!
//! Everything here acts on the files of the process that calls it. The
//! daemon calls it through `agentop`, which runs it as the agent user, so
//! that root never reads or writes a path the agent can change.

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use nanode_proto::capsule::{Omitted, OmittedReason};
use serde::{Deserialize, Serialize};

/// Dependency caches and build output, never captured outside a
/// repository (`omitted.reason` `cache`).
pub const CACHE_DIRS: &[&str] = &["node_modules", "target", ".venv", "__pycache__", ".cache"];

/// The zstd level archives are written with.
const ZSTD_LEVEL: i32 = 3;

/// The most bytes an unpack writes in all; a hostile archive cannot fill
/// the disk beyond it (the capsule caps are far below).
pub const UNPACK_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// Whether a file's name is on the deny list (capsule.md): `.env*`,
/// `*.pem`, `*.key`, `id_*`, `.netrc`, `.git-credentials`.
pub fn is_secret_name(name: &str) -> bool {
    name.starts_with(".env")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.starts_with("id_")
        || name == ".netrc"
        || name == ".git-credentials"
}

/// Which files a pack takes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Select {
    /// The paths on the input, relative to the root, each ended by a NUL
    /// (a repository's untracked files as git lists them). On the input
    /// because there may be any number of them.
    Listed,
    /// Every file under the root, except in `skip` (relative paths: the
    /// repositories), `skip_abs` (the daemon's own directory, should it lie
    /// inside) and cache directories, which are reported as omitted.
    Walk {
        skip: Vec<String>,
        skip_abs: Vec<PathBuf>,
    },
}

/// What to pack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackRequest {
    /// The directory the paths are relative to.
    pub root: PathBuf,
    pub select: Select,
    /// The largest file taken.
    pub file_cap: u64,
    /// The bytes still allowed in all.
    pub total_cap: u64,
    /// Put before every path in `omitted` (the repository's path and `/`),
    /// so it names the file in the workspace.
    pub prefix: String,
}

/// What a pack took and left out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackReport {
    /// Entries in the archive.
    pub files: u64,
    /// Their content bytes, counted against the total cap.
    pub bytes: u64,
    pub omitted: Vec<Omitted>,
}

/// One entry chosen for the archive.
pub struct Chosen {
    path: String,
    kind: ChosenKind,
}

enum ChosenKind {
    File { size: u64, mode: u32, mtime: i64 },
    Symlink { target: PathBuf },
}

/// Chooses the entries of a pack (sorted, so an unchanged directory gives
/// the same archive) and writes the archive to `out`.
#[cfg(test)]
pub fn pack(request: &PackRequest, listed: impl Read, out: impl Write) -> io::Result<PackReport> {
    let (chosen, report) = choose_for(request, listed)?;
    write_chosen(&request.root, &chosen, out)?;
    Ok(report)
}

/// The entries a pack takes, and what it leaves out. `listed` holds the
/// paths of [`Select::Listed`].
pub fn choose_for(request: &PackRequest, listed: impl Read) -> io::Result<(Vec<Chosen>, PackReport)> {
    let mut report = PackReport::default();
    let candidates: Vec<String> = match &request.select {
        Select::Listed => read_list(listed)?,
        Select::Walk { skip, skip_abs } => {
            let mut found = Vec::new();
            walk(
                &request.root,
                "",
                skip,
                skip_abs,
                &mut found,
                &mut report,
                &request.prefix,
            )?;
            found.sort();
            found
        }
    };
    let mut chosen = Vec::new();
    for path in candidates {
        if !is_plain_relative(&path) {
            continue;
        }
        let name = path.rsplit('/').next().unwrap_or(&path);
        let full = request.root.join(&path);
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            continue;
        };
        if !(meta.is_file() || meta.file_type().is_symlink()) {
            continue;
        }
        let shown = format!("{}{path}", request.prefix);
        if is_secret_name(name) {
            report
                .omitted
                .push(omitted(shown, OmittedReason::SecretFile, None));
            continue;
        }
        let kind = if meta.file_type().is_symlink() {
            ChosenKind::Symlink {
                target: std::fs::read_link(&full)?,
            }
        } else {
            ChosenKind::File {
                size: meta.len(),
                mode: meta.mode() & 0o777,
                mtime: meta.mtime(),
            }
        };
        let size = match &kind {
            ChosenKind::File { size, .. } => *size,
            ChosenKind::Symlink { .. } => 0,
        };
        if size > request.file_cap {
            report
                .omitted
                .push(omitted(shown, OmittedReason::OverFileCap, Some(size)));
            continue;
        }
        if report.bytes + size > request.total_cap {
            report
                .omitted
                .push(omitted(shown, OmittedReason::OverTotalCap, Some(size)));
            continue;
        }
        report.bytes += size;
        report.files += 1;
        chosen.push(Chosen { path, kind });
    }
    Ok((chosen, report))
}

/// Paths as a pack's input: each ended by a NUL, which no path holds.
pub fn path_list(paths: &[String]) -> Vec<u8> {
    let mut list = Vec::with_capacity(paths.iter().map(|p| p.len() + 1).sum());
    for path in paths {
        list.extend_from_slice(path.as_bytes());
        list.push(0);
    }
    list
}

/// Reads a [`path_list`], sorted, each path once.
fn read_list(mut listed: impl Read) -> io::Result<Vec<String>> {
    let mut text = String::new();
    listed.read_to_string(&mut text)?;
    let paths: BTreeSet<&str> = text.split_terminator('\0').collect();
    Ok(paths.into_iter().map(str::to_owned).collect())
}

/// Opens the regular file at `path` for reading, never following a link in
/// its last part and never waiting: opening a FIFO nobody writes to would
/// otherwise block for good. `None` when there is nothing there.
pub fn open_regular(path: &Path) -> io::Result<Option<File>> {
    let flags = nix::fcntl::OFlag::O_NOFOLLOW | nix::fcntl::OFlag::O_NONBLOCK;
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits())
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(format!("{} is not a file", path.display())));
    }
    Ok(Some(file))
}

fn omitted(path: String, reason: OmittedReason, bytes: Option<u64>) -> Omitted {
    Omitted {
        path,
        reason,
        bytes,
        detail: None,
    }
}

/// Collects the files under `root/rel`, never following a symbolic link.
fn walk(
    root: &Path,
    rel: &str,
    skip: &[String],
    skip_abs: &[PathBuf],
    found: &mut Vec<String>,
    report: &mut PackReport,
    prefix: &str,
) -> io::Result<()> {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if rel.is_empty() => return Err(e),
        Err(_) => return Ok(()),
    };
    let mut names: Vec<String> = Vec::new();
    for e in entries.flatten() {
        match e.file_name().to_str() {
            Some(name) => names.push(name.to_owned()),
            None => {
                let name = e.file_name().to_string_lossy().into_owned();
                let path = if rel.is_empty() {
                    name
                } else {
                    format!("{rel}/{name}")
                };
                report.omitted.push(Omitted {
                    path: format!("{prefix}{path}"),
                    reason: OmittedReason::NotCaptured,
                    bytes: None,
                    detail: Some("its name is not UTF-8".to_owned()),
                });
            }
        }
    }
    names.sort();
    for name in names {
        let path = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        let full = root.join(&path);
        if skip.contains(&path) || skip_abs.contains(&full) || name == ".git" {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            continue;
        };
        if meta.is_dir() {
            if CACHE_DIRS.contains(&name.as_str()) {
                report
                    .omitted
                    .push(omitted(format!("{prefix}{path}"), OmittedReason::Cache, None));
                continue;
            }
            walk(root, &path, skip, skip_abs, found, report, prefix)?;
        } else if meta.is_file() || meta.file_type().is_symlink() {
            found.push(path);
        }
    }
    Ok(())
}

/// Writes the archive of `chosen` (from [`choose_for`]) to `out`.
pub fn write_chosen(root: &Path, chosen: &[Chosen], out: impl Write) -> io::Result<()> {
    let encoder = zstd::stream::Encoder::new(out, ZSTD_LEVEL)?;
    let mut builder = tar::Builder::new(encoder);
    for entry in chosen {
        let mut header = tar::Header::new_gnu();
        header.set_uid(0);
        header.set_gid(0);
        match &entry.kind {
            ChosenKind::File { size, mode, mtime } => {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_size(*size);
                header.set_mode(*mode);
                header.set_mtime(u64::try_from(*mtime).unwrap_or(0));
                // A file that vanished since it was chosen is stored empty.
                let data: Box<dyn Read> = match open_regular(&root.join(&entry.path)) {
                    Ok(Some(file)) => Box::new(file),
                    Ok(None) | Err(_) => Box::new(io::empty()),
                };
                builder.append_data(&mut header, &entry.path, Exactly::new(data, *size))?;
            }
            ChosenKind::Symlink { target } => {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_size(0);
                header.set_mode(0o777);
                header.set_mtime(0);
                builder.append_link(&mut header, &entry.path, target)?;
            }
        }
    }
    let encoder = builder.into_inner()?;
    encoder.finish()?.flush()
}

/// Exactly `len` bytes of `inner`: cut when it is longer, padded with
/// zeros when it is shorter (a file that changed while it was packed), as
/// a tar entry's header has already said how long it is.
struct Exactly<R> {
    inner: R,
    left: u64,
}

impl<R: Read> Exactly<R> {
    fn new(inner: R, len: u64) -> Self {
        Self { inner, left: len }
    }
}

impl<R: Read> Read for Exactly<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            return Ok(0);
        }
        let want = buf.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let got = match self.inner.read(&mut buf[..want])? {
            0 => {
                buf[..want].fill(0);
                want
            }
            n => n,
        };
        self.left -= got as u64;
        Ok(got)
    }
}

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

/// Whether `path` is a relative path of plain components.
pub fn is_plain_relative(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(root: &Path, select: Select) -> PackRequest {
        PackRequest {
            root: root.to_path_buf(),
            select,
            file_cap: 100,
            total_cap: 250,
            prefix: "web/".into(),
        }
    }

    fn files_of(dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        fn go(root: &Path, rel: &Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(root.join(rel)).expect("dir").flatten() {
                let p = rel.join(e.file_name());
                let meta = std::fs::symlink_metadata(root.join(&p)).expect("meta");
                if meta.is_dir() {
                    go(root, &p, out);
                } else {
                    out.push(p.to_string_lossy().into_owned());
                }
            }
        }
        go(dir, Path::new(""), &mut out);
        out.sort();
        out
    }

    #[test]
    fn the_deny_list_matches_by_name() {
        for name in [
            ".env",
            ".env.local",
            "server.pem",
            "tls.key",
            "id_ed25519",
            ".netrc",
            ".git-credentials",
        ] {
            assert!(is_secret_name(name), "{name}");
        }
        for name in ["env", "keys.txt", "my_id", "README.md", "a.pem.txt"] {
            assert!(!is_secret_name(name), "{name}");
        }
    }

    #[test]
    fn a_pack_keeps_to_the_caps_and_round_trips_modes_and_links() {
        let src = tempfile::tempdir().expect("tmp");
        let root = src.path();
        std::fs::create_dir_all(root.join("a/b")).expect("dirs");
        std::fs::write(root.join("a/b/small.txt"), "small").expect("write");
        std::fs::write(root.join("run.sh"), "#!/bin/sh\n").expect("write");
        std::fs::set_permissions(root.join("run.sh"), std::fs::Permissions::from_mode(0o755)).expect("mode");
        std::fs::write(root.join("big.bin"), vec![1u8; 101]).expect("write");
        std::fs::write(root.join("m1"), vec![2u8; 90]).expect("write");
        std::fs::write(root.join("m2"), vec![3u8; 90]).expect("write");
        std::fs::write(root.join("m3"), vec![4u8; 90]).expect("write");
        std::fs::write(root.join(".env"), "SECRET=1").expect("write");
        std::os::unix::fs::symlink("a/b/small.txt", root.join("link")).expect("symlink");
        let paths: Vec<String> = [
            "a/b/small.txt",
            "run.sh",
            "big.bin",
            "m1",
            "m2",
            "m3",
            ".env",
            "link",
            "gone",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let mut out = Vec::new();
        let report = pack(&caps(root, Select::Listed), &path_list(&paths)[..], &mut out).expect("pack");
        let reasons: Vec<(String, OmittedReason)> = report
            .omitted
            .iter()
            .map(|o| (o.path.clone(), o.reason.clone()))
            .collect();
        assert!(
            reasons.contains(&("web/.env".into(), OmittedReason::SecretFile)),
            "{reasons:?}"
        );
        assert!(
            reasons.contains(&("web/big.bin".into(), OmittedReason::OverFileCap)),
            "{reasons:?}"
        );
        // Sorted: small.txt (5), link, m1 (90), m2 (90) fit in 250; m3 does not; run.sh (10) does.
        assert!(
            reasons.contains(&("web/m3".into(), OmittedReason::OverTotalCap)),
            "{reasons:?}"
        );
        assert_eq!(report.files, 5);
        // The same files give the same bytes.
        let mut again = Vec::new();
        pack(&caps(root, Select::Listed), &path_list(&paths)[..], &mut again).expect("pack");
        assert_eq!(out, again);

        let dst = tempfile::tempdir().expect("tmp");
        let unpacked = unpack(
            &UnpackRequest {
                root: dst.path().to_path_buf(),
                refuse: vec![],
            },
            &out[..],
        )
        .expect("unpack");
        assert_eq!(unpacked.files, 5, "{unpacked:?}");
        assert!(unpacked.refused.is_empty());
        assert_eq!(
            files_of(dst.path()),
            ["a/b/small.txt", "link", "m1", "m2", "run.sh"]
        );
        let mode = std::fs::metadata(dst.path().join("run.sh")).expect("meta").mode() & 0o777;
        assert_eq!(mode, 0o755);
        assert_eq!(
            std::fs::read_link(dst.path().join("link")).expect("link"),
            Path::new("a/b/small.txt")
        );
        assert_eq!(
            std::fs::metadata(dst.path().join("m1")).expect("meta").mtime(),
            std::fs::metadata(root.join("m1")).expect("meta").mtime()
        );
    }

    #[test]
    fn a_walk_skips_repositories_caches_and_the_daemons_directory() {
        let src = tempfile::tempdir().expect("tmp");
        let root = src.path();
        for dir in ["web/.git", "node_modules/x", "home/run", "notes/deep"] {
            std::fs::create_dir_all(root.join(dir)).expect("dirs");
        }
        std::fs::write(root.join("web/a.txt"), "repo file").expect("write");
        std::fs::write(root.join("node_modules/x/i.js"), "cache").expect("write");
        std::fs::write(root.join("home/run/session_token"), "token").expect("write");
        std::fs::write(root.join("notes/deep/plan.md"), "plan").expect("write");
        std::fs::write(root.join("top.txt"), "top").expect("write");
        let request = PackRequest {
            root: root.to_path_buf(),
            select: Select::Walk {
                skip: vec!["web".into()],
                skip_abs: vec![root.join("home")],
            },
            file_cap: 1000,
            total_cap: 1000,
            prefix: String::new(),
        };
        let mut out = Vec::new();
        let report = pack(&request, io::empty(), &mut out).expect("pack");
        assert_eq!(report.files, 2);
        assert_eq!(
            report.omitted,
            vec![omitted("node_modules".into(), OmittedReason::Cache, None)]
        );
        let dst = tempfile::tempdir().expect("tmp");
        unpack(
            &UnpackRequest {
                root: dst.path().to_path_buf(),
                refuse: vec![],
            },
            &out[..],
        )
        .expect("unpack");
        assert_eq!(files_of(dst.path()), ["notes/deep/plan.md", "top.txt"]);
    }

    /// A tar.zst built by hand, entry by entry, with no checks.
    fn hostile(entries: &[(&str, tar::EntryType, &[u8], Option<&str>)]) -> Vec<u8> {
        let mut tar_bytes = Vec::new();
        for (path, kind, data, link) in entries {
            let mut header = tar::Header::new_old();
            {
                let raw = header.as_old_mut();
                raw.name[..path.len()].copy_from_slice(path.as_bytes());
                if let Some(link) = link {
                    raw.linkname[..link.len()].copy_from_slice(link.as_bytes());
                }
            }
            header.set_entry_type(*kind);
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar_bytes.extend_from_slice(header.as_bytes());
            tar_bytes.extend_from_slice(data);
            let pad = (512 - data.len() % 512) % 512;
            tar_bytes.extend(std::iter::repeat_n(0u8, pad));
        }
        tar_bytes.extend([0u8; 1024]);
        zstd::stream::encode_all(&tar_bytes[..], 3).expect("zstd")
    }

    #[test]
    fn hostile_entries_are_refused_and_nothing_lands_outside() {
        let base = tempfile::tempdir().expect("tmp");
        let root = base.path().join("ws");
        let outside = base.path().join("outside");
        std::fs::create_dir_all(&root).expect("dir");
        std::fs::create_dir_all(&outside).expect("dir");
        // A link the agent left on disk, pointing out of the workspace.
        std::os::unix::fs::symlink(&outside, root.join("planted")).expect("symlink");
        let abs = format!("{}/abs.txt", outside.display());
        let archive = hostile(&[
            (abs.as_str(), tar::EntryType::Regular, b"x", None),
            ("../escape.txt", tar::EntryType::Regular, b"x", None),
            ("a/../../escape2.txt", tar::EntryType::Regular, b"x", None),
            (
                "evil",
                tar::EntryType::Symlink,
                b"",
                Some(outside.to_str().expect("utf-8")),
            ),
            ("evil/through.txt", tar::EntryType::Regular, b"x", None),
            ("planted/through-disk.txt", tar::EntryType::Regular, b"x", None),
            ("dev", tar::EntryType::Char, b"", None),
            ("blk", tar::EntryType::Block, b"", None),
            ("fifo", tar::EntryType::Fifo, b"", None),
            ("hard", tar::EntryType::Link, b"", Some("/etc/passwd")),
            (
                ".git/hooks/post-checkout",
                tar::EntryType::Regular,
                b"#!/bin/sh\n",
                None,
            ),
            ("web/x.txt", tar::EntryType::Regular, b"x", None),
            ("ok/fine.txt", tar::EntryType::Regular, b"fine", None),
            // A file entry over a symbolic link replaces the link.
            ("planted", tar::EntryType::Regular, b"replaced", None),
        ]);
        let report = unpack(
            &UnpackRequest {
                root: root.clone(),
                refuse: vec!["web".into()],
            },
            &archive[..],
        )
        .expect("unpack");
        assert!(files_of(&outside).is_empty(), "{:?}", files_of(&outside));
        assert!(!base.path().join("escape.txt").exists());
        assert!(!base.path().join("escape2.txt").exists());
        let refused = report.refused.join("\n");
        for (path, why) in [
            (abs.as_str(), "an absolute path"),
            ("../escape.txt", "a .. component"),
            ("a/../../escape2.txt", "a .. component"),
            ("evil/through.txt", "a symbolic link is on its path"),
            ("planted/through-disk.txt", "a symbolic link is on its path"),
            ("dev", "a device"),
            ("blk", "a device"),
            ("fifo", "a FIFO"),
            ("hard", "a hard link"),
            (".git/hooks/post-checkout", "inside a .git directory"),
            ("web/x.txt", "inside a repository"),
        ] {
            assert!(
                refused.contains(&format!("refused {path}: {why}")),
                "{path}: {refused}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(root.join("ok/fine.txt")).expect("read"),
            "fine"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("planted")).expect("read"),
            "replaced"
        );
        assert!(
            std::fs::symlink_metadata(root.join("evil"))
                .expect("meta")
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn a_truncated_archive_is_an_error() {
        let src = tempfile::tempdir().expect("tmp");
        std::fs::write(src.path().join("f"), vec![7u8; 5000]).expect("write");
        let mut out = Vec::new();
        pack(
            &PackRequest {
                root: src.path().to_path_buf(),
                select: Select::Listed,
                file_cap: 10_000,
                total_cap: 10_000,
                prefix: String::new(),
            },
            &path_list(&["f".into()])[..],
            &mut out,
        )
        .expect("pack");
        let dst = tempfile::tempdir().expect("tmp");
        let cut = &out[..out.len() / 2];
        assert!(
            unpack(
                &UnpackRequest {
                    root: dst.path().to_path_buf(),
                    refuse: vec![],
                },
                cut
            )
            .is_err()
        );
    }
}
