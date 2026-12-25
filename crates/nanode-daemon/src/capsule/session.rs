//! The harness's session log in a capsule (capsule.md, The session log): cut
//! into segments, each a zstd-compressed tar archive holding that part of the
//! file, so that a turn stores the end of the log and not all of it again.
//!
//! Every write redacts every segment with the values known now, so nothing
//! has to remember what was redacted before: a segment is stored again when
//! its redacted text is not what it was.

use std::io::{Read, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::archive::ZSTD_LEVEL;
use super::blob::{Digested, HashedFile};
use crate::redact::Redactor;

/// The largest session log and notes file captured.
pub(super) const MAX_SESSION_BYTES: u64 = 512 * 1024 * 1024;

/// The most sealed segments: with the repositories' blobs, a capsule stays
/// under the 2,048 blobs `capsule.begin` takes whatever segment length the
/// control plane asks for. What is past them stays in the open segment.
const MAX_SEALED: usize = 1024;

/// A segment of the log that later lines do not change.
pub(super) struct Sealed {
    /// Names what its archive holds: the file's name and the redacted text.
    pub(super) key: String,
    pub(super) text: String,
}

/// The session log as a capsule holds it: redacted, in segments.
pub(super) struct SessionLog {
    pub(super) sealed: Vec<Sealed>,
    /// The end of the log, which the next turn makes longer.
    pub(super) open: String,
    /// It was cut to fit the cap.
    pub(super) cut: bool,
}

impl SessionLog {
    /// `log`, the file `name`, to its last complete line, redacted, and at
    /// most `cap` bytes. Without a `segment` length all of it is the open
    /// segment. Blocking, and long for a long thread.
    pub(super) fn read(
        name: &str,
        log: &[u8],
        cap: u64,
        segment: Option<NonZeroUsize>,
        redactor: &Redactor,
    ) -> Self {
        let mut left = usize::try_from(cap).unwrap_or(usize::MAX);
        let (sealed, open) = segments(to_last_line(log), segment);
        let mut read = Self {
            sealed: Vec::with_capacity(sealed.len()),
            open: String::new(),
            cut: false,
        };
        for part in sealed {
            let text = redactor.text(&String::from_utf8_lossy(part));
            if text.len() > left {
                read.end_with(text, left);
                return read;
            }
            left -= text.len();
            let key = Sha256::new()
                .chain_update(name)
                .chain_update([0])
                .chain_update(&text);
            read.sealed.push(Sealed {
                key: hex::encode(key.finalize()),
                text,
            });
        }
        read.end_with(redactor.text(&String::from_utf8_lossy(open)), left);
        read
    }

    /// Makes `text` the open segment, cut at a line to `left` bytes: redaction,
    /// or bytes that are not UTF-8, may have made the log longer than its cap.
    fn end_with(&mut self, mut text: String, left: usize) {
        self.cut = text.len() > left;
        if self.cut {
            text.truncate(to_last_line(&text.as_bytes()[..left]).len());
        }
        self.open = text;
    }

    /// The length of the log in it.
    pub(super) fn len(&self) -> usize {
        self.sealed
            .iter()
            .map(|segment| segment.text.len())
            .sum::<usize>()
            + self.open.len()
    }
}

/// `log`, whole lines, as its sealed segments and its open one. A segment is
/// sealed at the first line end `len` bytes or more from its start, once there
/// are lines after it. The cuts are made before redaction: a value replaced
/// later then changes one segment and moves no cut.
fn segments(log: &[u8], len: Option<NonZeroUsize>) -> (Vec<&[u8]>, &[u8]) {
    let mut sealed = Vec::new();
    let mut open = log;
    while let Some(len) = len
        && sealed.len() < MAX_SEALED
        && open.len() > len.get()
    {
        let last = len.get() - 1;
        let end = open[last..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|i| last + i + 1);
        let Some(end) = end.filter(|&end| end < open.len()) else {
            break;
        };
        let (segment, rest) = open.split_at(end);
        sealed.push(segment);
        open = rest;
    }
    (sealed, open)
}

/// `bytes` cut after its last newline.
fn to_last_line(bytes: &[u8]) -> &[u8] {
    match bytes.iter().rposition(|b| *b == b'\n') {
        Some(i) => &bytes[..=i],
        None => &[],
    }
}

/// Writes a zstd-compressed tar archive holding one file to `out`.
pub(super) fn single_file_archive(name: &str, data: &[u8], out: &Path) -> std::io::Result<Digested> {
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

/// The session file whose segments are in `blobs`, in order: its name and
/// bytes. Blocking.
pub fn joined_session(blobs: &[PathBuf]) -> Result<(String, Vec<u8>), String> {
    let mut joined: Option<(String, Vec<u8>)> = None;
    for blob in blobs {
        let (name, bytes) = session_from(blob)?;
        match &mut joined {
            None => joined = Some((name, bytes)),
            Some((first, log)) => {
                if *first != name {
                    return Err("the session's segments are of different files".to_owned());
                }
                if (log.len() + bytes.len()) as u64 > MAX_SESSION_BYTES {
                    return Err("the session is too large".to_owned());
                }
                log.extend_from_slice(&bytes);
            }
        }
    }
    joined.ok_or_else(|| "the capsule names no session blob".to_owned())
}

/// The session file, or a segment of it, in a session blob: its name and
/// bytes. The blob is root's own download; nothing of it is written anywhere
/// by root. Blocking.
pub(super) fn session_from(path: &Path) -> Result<(String, Vec<u8>), String> {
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

    fn cut(log: &str, len: usize) -> Vec<&str> {
        let (mut parts, open) = segments(log.as_bytes(), NonZeroUsize::new(len));
        parts.push(open);
        let parts: Vec<&str> = parts
            .into_iter()
            .map(|p| std::str::from_utf8(p).expect("utf-8"))
            .collect();
        assert_eq!(parts.concat(), log);
        parts
    }

    #[test]
    fn a_segment_ends_at_a_line_end_and_only_when_lines_follow() {
        assert_eq!(cut("", 4), [""]);
        assert_eq!(cut("abc\n", 4), ["abc\n"]);
        assert_eq!(cut("abc\nd\n", 4), ["abc\n", "d\n"]);
        assert_eq!(cut("abcdefgh\n", 4), ["abcdefgh\n"], "one long line");
        assert_eq!(cut("abcdefgh\ni\n", 4), ["abcdefgh\n", "i\n"]);
        assert_eq!(cut("a\nb\nc\nd\ne\n", 4), ["a\nb\n", "c\nd\n", "e\n"]);
        assert_eq!(cut("a\nb\nc\n", 100), ["a\nb\nc\n"]);
        let (sealed, open) = segments(b"a\nb\nc\n", None);
        assert_eq!(
            (sealed.len(), open),
            (0, &b"a\nb\nc\n"[..]),
            "no length, no segments"
        );
    }

    #[test]
    fn there_are_never_more_segments_than_a_capsule_can_name() {
        let log = "a\n".repeat(MAX_SEALED + 10);
        let parts = cut(&log, 1);
        assert_eq!(parts.len(), MAX_SEALED + 1);
        assert_eq!(parts[MAX_SEALED].len(), 20);
    }

    #[test]
    fn lines_added_later_leave_the_sealed_segments_as_they_were() {
        let log: String = (0..100).map(|i| format!("line {i}\n")).collect();
        for shorter in (0..log.len()).step_by(7) {
            let before = &log[..to_last_line(&log.as_bytes()[..shorter]).len()];
            let before = cut(before, 40);
            let after = cut(&log, 40);
            assert_eq!(before[..before.len() - 1], after[..before.len() - 1]);
        }
    }

    #[test]
    fn a_log_that_redaction_makes_too_long_is_cut_in_whichever_segment_passes_the_cap() {
        let redactor = Redactor::default();
        redactor.add_secrets([("A_LONG_NAME", "12345678")]);
        let log = "12345678\n".repeat(6);
        let line = "[redacted:A_LONG_NAME]\n";
        let read = |cap: usize| {
            let read = SessionLog::read("s", log.as_bytes(), cap as u64, NonZeroUsize::new(18), &redactor);
            (read.sealed.len(), read.open.clone(), read.cut, read.len())
        };
        let all = line.len() * 6;
        assert_eq!(read(all), (2, line.repeat(2), false, all));
        assert_eq!(read(all - 1), (2, line.to_owned(), true, line.len() * 5));
        assert_eq!(
            read(line.len() * 3 + 1),
            (1, line.to_owned(), true, line.len() * 3)
        );
    }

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
