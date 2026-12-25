//! `fs.read`: a listing of a directory, or a file's contents.

use std::collections::BinaryHeap;
use std::ffi::OsStr;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use nanode_proto::ErrorInfo;
use nanode_proto::client::{FileContents, FileKind};
use nanode_proto::codes;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{READ_TIMEOUT, not_found};
use crate::capsule::Ctx;
use crate::capsule::agentop::Op;

/// `max_bytes` when none is given, and the most it may be.
pub const DEFAULT_MAX_BYTES: u64 = 256 * 1024;

pub const MAX_MAX_BYTES: u64 = 1024 * 1024;

/// The most entries in a listing.
pub const MAX_ENTRIES: usize = 2000;

/// What `agent-op` reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadRequest {
    /// The workspace.
    pub root: PathBuf,
    /// Checked by [`clean_path`].
    pub path: String,
    pub max_bytes: u64,
}

/// `path` as a plain relative path: no root, no `..`, no NUL. Empty for
/// the workspace itself.
pub fn clean_path(path: &str) -> Option<String> {
    if path.contains('\0') || path.starts_with('/') {
        return None;
    }
    let mut parts = Vec::new();
    for c in Path::new(path).components() {
        match c {
            Component::Normal(p) => parts.push(p.to_str()?),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

pub(super) async fn fs_read(ctx: &Ctx, path: &str, max_bytes: Option<u64>) -> Result<Value, ErrorInfo> {
    let path = clean_path(path).ok_or_else(not_found)?;
    let max_bytes = max_bytes.unwrap_or(DEFAULT_MAX_BYTES).min(MAX_MAX_BYTES);
    let request = ReadRequest {
        root: ctx.workspace.clone(),
        path,
        max_bytes,
    };
    let done = ctx.git.ask(Op::ReadWorkspace(request)).await;
    let answer: Value = done.and_then(|done| done.answer()).map_err(|e| {
        tracing::warn!(error = format!("{e:#}"), "fs.read failed");
        ErrorInfo::new(codes::INTERNAL, "the read failed")
    })?;
    if answer["not_found"] == true {
        return Err(not_found());
    }
    Ok(answer)
}

/// Does `fs.read` as this process's user (the agent user in `agent-op`):
/// a listing or a file's contents, or `{"not_found": true}` for anything
/// absent, unreadable, or outside the workspace once links are followed.
pub fn read(request: &ReadRequest) -> Value {
    let deadline = Instant::now() + READ_TIMEOUT;
    read_inner(request, deadline).unwrap_or_else(|| json!({"not_found": true}))
}

fn read_inner(request: &ReadRequest, deadline: Instant) -> Option<Value> {
    let path = clean_path(&request.path)?;
    let root = std::fs::canonicalize(&request.root).ok()?;
    // Opened without being read, so opening a FIFO or a device does
    // nothing; then the place it resolved to is checked.
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((nix::fcntl::OFlag::O_PATH | nix::fcntl::OFlag::O_NOCTTY).bits())
        .open(root.join(&path))
        .ok()?;
    let proc_path = PathBuf::from(format!("/proc/self/fd/{}", handle.as_raw_fd()));
    let real = std::fs::read_link(&proc_path).ok()?;
    if !real.starts_with(&root) {
        return None;
    }
    let meta = handle.metadata().ok()?;
    if meta.is_dir() {
        return list(&proc_path, deadline);
    }
    if !meta.is_file() {
        // A FIFO, a socket, a device: never opened for reading.
        return serde_json::to_value(FileContents {
            path,
            bytes: 0,
            text: None,
            truncated: false,
        })
        .ok();
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((nix::fcntl::OFlag::O_NONBLOCK | nix::fcntl::OFlag::O_NOCTTY).bits())
        .open(&proc_path)
        .ok()?;
    let size = file.metadata().ok()?.len();
    let mut bytes = Vec::new();
    file.take(request.max_bytes).read_to_end(&mut bytes).ok()?;
    let cut = size > bytes.len() as u64;
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => Some(text.to_owned()),
        // Only the last character was cut by `max_bytes`.
        Err(e) if cut && e.error_len().is_none() => {
            Some(String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned())
        }
        Err(_) => None,
    };
    let truncated = text.is_some() && cut;
    serde_json::to_value(FileContents {
        path,
        bytes: size,
        text,
        truncated,
    })
    .ok()
}

/// The first [`MAX_ENTRIES`] entries of a directory by name (byte order),
/// links not followed. `truncated` when there were more, or the time ran
/// out.
fn list(dir: &Path, deadline: Instant) -> Option<Value> {
    let mut smallest: BinaryHeap<Vec<u8>> = BinaryHeap::new();
    let mut truncated = false;
    for (i, entry) in std::fs::read_dir(dir).ok()?.enumerate() {
        if i % 1024 == 1023 && Instant::now() > deadline {
            truncated = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().into_vec();
        smallest.push(name);
        if smallest.len() > MAX_ENTRIES {
            smallest.pop();
            truncated = true;
        }
    }
    let entries: Vec<Value> = smallest
        .into_sorted_vec()
        .into_iter()
        .map(|name| {
            let meta = std::fs::symlink_metadata(dir.join(OsStr::from_bytes(&name))).ok();
            let kind = match meta.as_ref().map(std::fs::Metadata::file_type) {
                Some(t) if t.is_file() => FileKind::File,
                Some(t) if t.is_dir() => FileKind::Directory,
                Some(t) if t.is_symlink() => FileKind::Symlink,
                _ => FileKind::Other,
            };
            let bytes = meta.filter(std::fs::Metadata::is_file).map(|m| m.len());
            let mut entry = json!({
                "name": String::from_utf8_lossy(&name),
                "kind": kind,
            });
            if let Some(bytes) = bytes {
                entry["bytes"] = json!(bytes);
            }
            entry
        })
        .collect();
    // `truncated` is in the contract; nanode-proto's listing lacks it.
    Some(json!({"entries": entries, "truncated": truncated}))
}
