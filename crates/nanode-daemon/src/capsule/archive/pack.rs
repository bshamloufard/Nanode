//! Choosing files and packing them.

use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use nanode_proto::capsule::{Omitted, OmittedReason};
use serde::{Deserialize, Serialize};

use super::{CACHE_DIRS, is_plain_relative, is_secret_name, open_regular};

/// The zstd level archives are written with.
const ZSTD_LEVEL: i32 = 3;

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

pub(super) fn omitted(path: String, reason: OmittedReason, bytes: Option<u64>) -> Omitted {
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
