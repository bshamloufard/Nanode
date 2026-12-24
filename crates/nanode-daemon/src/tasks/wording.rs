//! The words for a task's state and its end, as the agent reads them.

use std::collections::VecDeque;

use chrono::{DateTime, Utc};
use nanode_proto::TaskState;
use nanode_proto::events::{TaskEndStatus, TaskStoppedBy};

use super::{Task, duration_ms};

/// The last lines of output a notice quotes, and their bytes at most.
const NOTICE_LINES: usize = 30;

const NOTICE_BYTES: usize = 4 * 1024;

/// What the agent is told of a task's end.
pub(super) fn notice_section(task: &Task, end: TaskEndStatus) -> String {
    if task.elsewhere {
        return format!(
            "Background task {} (`{}`) {}. Its output is gone. Start it again if it is still needed.",
            task.info.task_id,
            shown(&task.info.command, 200),
            GONE_ELSEWHERE
        );
    }
    let mut text = format!(
        "Background task {} (`{}`) {}.",
        task.info.task_id,
        shown(&task.info.command, 200),
        {
            let ran = human(duration_ms(
                task.info.started_at,
                task.info.ended_at.unwrap_or_else(Utc::now),
            ));
            match end {
                TaskEndStatus::Exited => match task.info.exit_code {
                    Some(code) => format!("exited with code {code} after {ran}"),
                    None => format!("exited after {ran}"),
                },
                TaskEndStatus::Stopped => match &task.stopped_by {
                    Some(TaskStoppedBy::User) => format!("was stopped by the user after {ran}"),
                    Some(TaskStoppedBy::Agent) => format!("was stopped by you after {ran}"),
                    _ => format!("was stopped by Nanode after {ran}, because the machine is stopping"),
                },
                TaskEndStatus::TimedOut => match task.timeout_secs {
                    Some(t) => format!("was stopped when it passed its timeout of {t} s"),
                    None => "was stopped when it passed its timeout".to_owned(),
                },
                TaskEndStatus::Lost => {
                    "is gone: the machine or Nanode's daemon restarted while it ran, and it no \
                                   longer runs"
                        .to_owned()
                }
                _ => format!("ended after {ran}"),
            }
        }
    );
    let lines = last_lines(&task.tail, NOTICE_LINES, NOTICE_BYTES);
    if lines.is_empty() {
        if task.produced == 0 && task.info.state != TaskState::Lost {
            text.push_str("\nIt printed nothing.");
        }
    } else {
        text.push_str("\nLast lines of its output:\n");
        text.push_str(&lines);
        if !lines.ends_with('\n') {
            text.push('\n');
        }
        text.push_str("(end of output)");
    }
    text.push_str(&format!("\nFull log: {}", task.log.display()));
    text
}

/// What `task_stop` answers.
pub(super) fn describe_end(task: &Task, stopped_here: bool) -> String {
    let now = Utc::now();
    let mut text = format!(
        "Task {} (`{}`) {}.",
        task.info.task_id,
        shown(&task.info.command, 200),
        state_phrase(task, now)
    );
    if stopped_here && task.info.state == TaskState::Exited {
        text.push_str(" It had already ended by itself.");
    }
    let lines = last_lines(&task.tail, NOTICE_LINES, NOTICE_BYTES);
    if !lines.is_empty() {
        text.push_str("\nLast lines of its output:\n");
        text.push_str(&lines);
        if !lines.ends_with('\n') {
            text.push('\n');
        }
        text.push_str("(end of output)");
    }
    if task.elsewhere {
        text.push_str(" Its output is gone.");
    } else {
        text.push_str(&format!("\nLog: {}", task.log.display()));
    }
    text
}

/// "running for 1m 2s", "exited with code 0 after 3s", and so on.
/// How a task that ran on a machine that is gone ended.
pub(super) const GONE_ELSEWHERE: &str =
    "is no longer running: the machine it ran on was replaced while this thread slept";

pub(super) fn state_phrase(task: &Task, now: DateTime<Utc>) -> String {
    if task.elsewhere {
        return GONE_ELSEWHERE.to_owned();
    }
    let ran = human(duration_ms(
        task.info.started_at,
        task.info.ended_at.unwrap_or(now),
    ));
    match task.info.state {
        TaskState::Running => format!("is running, for {ran} so far"),
        TaskState::Exited => match task.info.exit_code {
            Some(code) => format!("exited with code {code} after {ran}"),
            None => format!("exited after {ran}"),
        },
        TaskState::Stopped => match &task.stopped_by {
            Some(TaskStoppedBy::Agent) => format!("was stopped by you after {ran}"),
            Some(TaskStoppedBy::User) => format!("was stopped by the user after {ran}"),
            _ => format!("was stopped by Nanode after {ran}"),
        },
        TaskState::TimedOut => format!("was stopped at its timeout after {ran}"),
        TaskState::Lost => "is gone: the machine or Nanode's daemon restarted while it ran".to_owned(),
        _ => format!("ended after {ran}"),
    }
}

/// The last `lines` lines of `tail`, at most `bytes` of them.
fn last_lines(tail: &VecDeque<u8>, lines: usize, bytes: usize) -> String {
    let start = tail.len().saturating_sub(bytes);
    let raw: Vec<u8> = tail.range(start..).copied().collect();
    let text = String::from_utf8_lossy(&raw);
    let trimmed = text.trim_end_matches('\n');
    if trimmed.trim().is_empty() {
        return String::new();
    }
    let all: Vec<&str> = trimmed.split('\n').collect();
    let from = all.len().saturating_sub(lines);
    all[from..].join("\n")
}

/// A command as the agent's texts show it: its first line, cut.
pub(super) fn shown(command: &str, max: usize) -> String {
    let first = command.trim().lines().next().unwrap_or("");
    let cut = nanode_proto::text::cut_to_chars(first, max);
    if cut.len() < command.trim().len() {
        format!("{cut}…")
    } else {
        cut.to_owned()
    }
}

/// "250 ms", "42s", "2m 13s", "1h 4m".
pub(super) fn human(ms: u64) -> String {
    let s = ms / 1000;
    if ms < 1000 {
        format!("{ms} ms")
    } else if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {}s", s / 60, s % 60)
    } else {
        format!("{}h {}m", s / 3600, (s % 3600) / 60)
    }
}
