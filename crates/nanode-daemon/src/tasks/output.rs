//! What a task printed, for the agent (`task.output`) and for the control
//! plane (`task.read`).

use std::collections::VecDeque;
use std::path::Path;

use chrono::Utc;
use nanode_proto::daemon::{TaskRead, TaskReadResult};
use nanode_proto::{ErrorInfo, TaskState, codes};
use serde_json::json;

use super::wording::{GONE_ELSEWHERE, shown, state_phrase};
use super::{Tasks, not_found};
use crate::redact::Redactor;
use crate::socket::LocalReply;
use crate::sync::lock;

impl Tasks {
    /// `task.output`: task `id`'s output since the agent last read it, and
    /// its state; with no id, the list of tasks.
    pub(super) fn output(&self, id: Option<&str>) -> LocalReply {
        let mut st = lock(&self.inner.state);
        let Some(id) = id else {
            let now = Utc::now();
            let mut text = String::new();
            if st.tasks.is_empty() {
                text.push_str("No background tasks.");
            } else {
                text.push_str("Background tasks:\n");
                for t in &st.tasks {
                    let log = if t.elsewhere {
                        "its output is gone".to_owned()
                    } else {
                        format!("log {}", t.log.display())
                    };
                    text.push_str(&format!(
                        "- {} `{}`: {}; {log}\n",
                        t.info.task_id,
                        shown(&t.info.command, 120),
                        state_phrase(t, now),
                    ));
                }
            }
            return Ok(json!({ "text": cut_tail(&text, self.inner.limits.result_cap) }));
        };
        let cap = self.inner.limits.result_cap;
        let Some(task) = st.task_mut(id) else {
            return Err(not_found(id));
        };
        if task.elsewhere {
            let text = format!(
                "Task {} (`{}`) {}. Its output is gone. Start it again if it is still needed.",
                task.info.task_id,
                shown(&task.info.command, 200),
                GONE_ELSEWHERE
            );
            let info = task.info.clone();
            if task.notice.take().is_some() {
                self.save(&st);
            }
            return Ok(json!({ "text": text, "task": info }));
        }
        let new = task.produced.saturating_sub(task.read_at);
        // The new bytes still in memory, the end of them that fits; what
        // is not shown counted in bytes of output.
        let held = usize::try_from(new).unwrap_or(usize::MAX).min(task.tail.len());
        let bytes: Vec<u8> = task.tail.range(task.tail.len() - held..).copied().collect();
        let (shown_output, used) = lossy_tail(&bytes, cap.saturating_sub(1024));
        let not_shown = new.saturating_sub(used as u64);
        task.read_at = task.produced;
        let mut text = format!(
            "Task {} (`{}`) {}.\n",
            task.info.task_id,
            shown(&task.info.command, 200),
            state_phrase(task, Utc::now())
        );
        if new == 0 {
            text.push_str("No new output since your last read.\n");
        } else {
            if not_shown > 0 {
                text.push_str(&format!(
                    "[{not_shown} earlier bytes of new output are not shown here; the whole output is in the log]\n"
                ));
            }
            text.push_str("New output since your last read:\n");
            text.push_str(&shown_output);
            if !shown_output.ends_with('\n') {
                text.push('\n');
            }
        }
        text.push_str(&format!("Log: {}", task.log.display()));
        let ended = task.info.state != TaskState::Running;
        let info = task.info.clone();
        // An end this answer shows is not given again as a notice.
        if ended {
            task.notice = None;
        }
        // How much was read is kept, for a daemon that starts after this one.
        self.save(&st);
        Ok(json!({ "text": text, "task": info }))
    }

    /// `task.read` (the control plane): bytes of task `id`'s log; with no
    /// offset, the last `limit`. The text is scrubbed of secrets.
    pub async fn read(&self, p: &TaskRead, redactor: &Redactor) -> Result<TaskReadResult, ErrorInfo> {
        let (log, total, state, exit_code) = {
            let st = lock(&self.inner.state);
            let task = st.task(&p.task_id).ok_or_else(|| not_found(&p.task_id))?;
            (
                task.log.clone(),
                task.info.output_bytes,
                task.info.state.clone(),
                task.info.exit_code,
            )
        };
        let limit = nanode_proto::common::task_read_limit(p.limit);
        if total == 0 {
            // Nothing logged (or no log: it ran on a machine that is gone).
            return Ok(TaskReadResult {
                text: String::new(),
                offset: 0,
                next_offset: 0,
                total_bytes: 0,
                state,
                exit_code,
            });
        }
        let offset = match p.offset {
            Some(offset) => offset.min(total),
            None => total.saturating_sub(limit),
        };
        let want = limit.min(total - offset);
        // Read with the longest secret's length more on each side, so that
        // a secret only partly in the range is found whole and replaced.
        let margin = redactor.longest() as u64;
        let from = offset.saturating_sub(margin);
        let window_len = (offset - from) + want + margin;
        let window = tokio::task::spawn_blocking(move || read_at(&log, from, window_len))
            .await
            .map_err(|e| ErrorInfo::new(codes::INTERNAL, format!("reading the log: {e}")))?
            .map_err(|e| ErrorInfo::new(codes::INTERNAL, format!("reading the log: {e}")))?;
        let lead = usize::try_from(offset - from)
            .unwrap_or(usize::MAX)
            .min(window.len());
        let got = usize::try_from(want)
            .unwrap_or(usize::MAX)
            .min(window.len() - lead);
        Ok(TaskReadResult {
            text: redactor.bytes_in(&window, lead..lead + got),
            offset,
            next_offset: offset + got as u64,
            total_bytes: total,
            state,
            exit_code,
        })
    }
}

/// The last `max` bytes of a log, for a task found lost.
pub(super) fn read_tail(log: &Path, max: usize) -> VecDeque<u8> {
    let Ok(meta) = std::fs::metadata(log) else {
        return VecDeque::new();
    };
    let len = meta.len();
    let from = len.saturating_sub(max as u64);
    read_at(log, from, len - from)
        .map(VecDeque::from)
        .unwrap_or_default()
}

/// `want` bytes of `path` from `offset`, fewer at its end.
pub(super) fn read_at(path: &Path, offset: u64, want: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut out = Vec::new();
    file.take(want).read_to_end(&mut out)?;
    Ok(out)
}

/// `text` cut to its last `cap` bytes, at a character boundary.
pub(super) fn cut_tail(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_owned();
    }
    let mut start = text.len() - cap;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

/// The end of `bytes` as text (invalid UTF-8 replaced, as
/// `String::from_utf8_lossy` does) within `cap` bytes of text, and how
/// many of `bytes` it shows.
pub(super) fn lossy_tail(bytes: &[u8], cap: usize) -> (String, usize) {
    const REPLACEMENT: &str = "\u{FFFD}";
    let chunks: Vec<_> = bytes.utf8_chunks().collect();
    let mut parts: Vec<&str> = Vec::new();
    let mut len = 0;
    let mut used = 0;
    for chunk in chunks.iter().rev() {
        if !chunk.invalid().is_empty() {
            if len + REPLACEMENT.len() > cap {
                break;
            }
            parts.push(REPLACEMENT);
            len += REPLACEMENT.len();
            used += chunk.invalid().len();
        }
        let valid = chunk.valid();
        let room = cap - len;
        if valid.len() <= room {
            parts.push(valid);
            len += valid.len();
            used += valid.len();
        } else {
            let mut start = valid.len() - room;
            while !valid.is_char_boundary(start) {
                start += 1;
            }
            parts.push(&valid[start..]);
            used += valid.len() - start;
            break;
        }
    }
    parts.reverse();
    (parts.concat(), used)
}
