//! The harness's session log in a capsule: a zstd-compressed tar archive
//! holding the one file.

use std::io::{Read, Write};
use std::path::Path;

use super::archive::ZSTD_LEVEL;
use super::blob::{Digested, HashedFile};
use crate::redact::Redactor;

/// The largest session log and notes file captured.
pub(super) const MAX_SESSION_BYTES: u64 = 512 * 1024 * 1024;

/// The session log as a capsule holds it.
pub(super) struct PackedSession {
    pub(super) archive: Digested,
    /// The length of the log in it.
    pub(super) len: usize,
    /// It was cut to fit the cap.
    pub(super) cut: bool,
}

/// Packs `log` into `out`: to its last complete line, redacted, and at most
/// `cap` bytes. Blocking, and long for a long thread.
pub(super) fn pack_session(
    name: &str,
    log: &[u8],
    cap: u64,
    redactor: &Redactor,
    out: &Path,
) -> std::io::Result<PackedSession> {
    let text = String::from_utf8_lossy(to_last_line(log));
    let mut redacted = redactor.text(&text);
    let cap = usize::try_from(cap).unwrap_or(usize::MAX);
    let cut = redacted.len() > cap;
    if cut {
        // Redaction, or bytes that are not UTF-8, made it longer.
        let end = to_last_line(&redacted.as_bytes()[..cap]).len();
        redacted.truncate(end);
    }
    Ok(PackedSession {
        archive: single_file_archive(name, redacted.as_bytes(), out)?,
        len: redacted.len(),
        cut,
    })
}

/// `bytes` cut after its last newline.
fn to_last_line(bytes: &[u8]) -> &[u8] {
    match bytes.iter().rposition(|b| *b == b'\n') {
        Some(i) => &bytes[..=i],
        None => &[],
    }
}

/// Writes a zstd-compressed tar archive holding one file to `out`.
fn single_file_archive(name: &str, data: &[u8], out: &Path) -> std::io::Result<Digested> {
    let encoder = zstd::stream::Encoder::new(HashedFile::create(out)?, ZSTD_LEVEL)?;
    let mut builder = tar::Builder::new(encoder);
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(data.len() as u64);
    header.set_mode(0o600);
    header.set_mtime(0);
    builder.append_data(&mut header, name, data)?;
    let mut file = builder.into_inner()?.finish()?;
    file.flush()?;
    Ok(file.finish())
}

/// The session file in a session blob: its name and bytes. The blob is
/// root's own download; nothing of it is written anywhere by root. Blocking.
pub fn session_from(path: &Path) -> Result<(String, Vec<u8>), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("opening the session blob: {e}"))?;
    let decoder = zstd::stream::Decoder::new(file).map_err(|e| format!("the session blob: {e}"))?;
    let mut archive = tar::Archive::new(decoder);
    let entries = archive.entries().map_err(|e| format!("the session blob: {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("the session blob: {e}"))?;
        if entry.header().entry_type() != tar::EntryType::Regular {
            continue;
        }
        let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let plain =
            !name.is_empty() && !name.contains('/') && !name.starts_with('.') && name.ends_with(".jsonl");
        if !plain {
            continue;
        }
        let mut bytes = Vec::new();
        (&mut entry)
            .take(MAX_SESSION_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("the session blob: {e}"))?;
        if bytes.len() as u64 > MAX_SESSION_BYTES {
            return Err("the session is too large".to_owned());
        }
        return Ok((name, bytes));
    }
    Err("the session blob holds no session file".to_owned())
}

/// The session with its header's `cwd` set to `cwd` (harness-pi.md,
/// Launch): Pi resumes only a session whose header names the directory it
/// starts in. An empty log stays empty.
pub fn rewrite_cwd(log: &[u8], cwd: &Path) -> Result<Vec<u8>, String> {
    if log.is_empty() {
        return Ok(Vec::new());
    }
    let end = log.iter().position(|b| *b == b'\n').unwrap_or(log.len());
    let mut header: serde_json::Value =
        serde_json::from_slice(&log[..end]).map_err(|e| format!("the session header does not parse: {e}"))?;
    if header["type"] != "session" {
        return Err("the session has no header".to_owned());
    }
    header["cwd"] = serde_json::Value::String(cwd.to_string_lossy().into_owned());
    let mut out = serde_json::to_vec(&header).map_err(|e| e.to_string())?;
    out.extend_from_slice(&log[end..]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_cwd_is_rewritten_and_the_rest_kept() {
        let log =
            b"{\"type\":\"session\",\"version\":3,\"id\":\"t\",\"cwd\":\"/old\"}\n{\"type\":\"message\"}\n";
        let out = rewrite_cwd(log, Path::new("/new/place")).expect("rewrite");
        let text = String::from_utf8(out).expect("utf-8");
        let mut lines = text.lines();
        let header: serde_json::Value = serde_json::from_str(lines.next().expect("header")).expect("json");
        assert_eq!(header["cwd"], "/new/place");
        assert_eq!(header["id"], "t");
        assert_eq!(lines.next(), Some("{\"type\":\"message\"}"));
        assert!(text.ends_with('\n'));
        assert!(rewrite_cwd(b"{\"type\":\"message\"}\n", Path::new("/x")).is_err());
    }
}
