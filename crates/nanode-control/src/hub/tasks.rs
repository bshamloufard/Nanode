//! The background tasks a thread's machine runs, as clients see them.

use std::collections::HashSet;

use nanode_proto::Event;
use nanode_proto::common::{TaskInfo, TaskState};
use nanode_proto::events::EventData;
use nanode_proto::text::cut_to_bytes;
use uuid::Uuid;

/// The most running tasks the control plane keeps for a thread
/// (daemon-protocol.md, Background tasks).
pub const MAX_RUNNING_TASKS: usize = 8;

/// The most ended tasks it keeps.
pub const MAX_ENDED_TASKS: usize = 32;

/// The longest `title` or `command` it keeps, in bytes.
pub const MAX_TASK_TEXT_BYTES: usize = 512;

/// A task's text as the control plane keeps it: cut on a character
/// boundary.
fn cut_task_text(text: &mut String) {
    let cut = cut_to_bytes(text, MAX_TASK_TEXT_BYTES).len();
    text.truncate(cut);
}

/// Keeps at most [`MAX_RUNNING_TASKS`] running tasks (the first listed)
/// and [`MAX_ENDED_TASKS`] ended ones (the latest started), in the order
/// given, each with its text cut. A daemon may report what it likes; this
/// is all that reaches `caught_up`.
pub(super) fn cap_tasks(thread_id: Uuid, tasks: &mut Vec<TaskInfo>) {
    for task in tasks.iter_mut() {
        cut_task_text(&mut task.title);
        cut_task_text(&mut task.command);
    }
    let before = tasks.len();
    let mut ended: Vec<_> = tasks
        .iter()
        .filter(|t| t.state != TaskState::Running)
        .map(|t| (t.started_at, t.task_id.clone()))
        .collect();
    ended.sort();
    let dropped_ended: HashSet<String> = ended
        .iter()
        .take(ended.len().saturating_sub(MAX_ENDED_TASKS))
        .map(|(_, id)| id.clone())
        .collect();
    let mut running = 0;
    tasks.retain(|t| {
        if t.state == TaskState::Running {
            running += 1;
            running <= MAX_RUNNING_TASKS
        } else {
            !dropped_ended.contains(&t.task_id)
        }
    });
    if tasks.len() < before {
        tracing::debug!(%thread_id, dropped = before - tasks.len(), "tasks past the limits dropped");
    }
}

/// Applies a published `task.started` or `task.ended` to the thread's task
/// list: a started task is listed as running, an ended one takes its end.
/// A `task.ended` for a task not listed changes nothing (its title and
/// command are not known here).
pub(super) fn apply_task_event(thread_id: Uuid, tasks: &mut Vec<TaskInfo>, event: &Event) {
    match event.parse() {
        Ok(EventData::TaskStarted(t)) => {
            tasks.retain(|x| x.task_id != t.task_id);
            tasks.push(TaskInfo {
                task_id: t.task_id,
                title: t.title,
                command: t.command,
                state: TaskState::Running,
                exit_code: None,
                notify: t.notify,
                started_at: event.ts,
                ended_at: None,
                output_bytes: 0,
            });
        }
        Ok(EventData::TaskEnded(t)) => {
            // A task that already ended keeps its end: a second
            // `task.ended` (`lost`, from a daemon on a replaced machine) is
            // ignored, as events.md has readers do.
            if let Some(task) = tasks
                .iter_mut()
                .find(|x| x.task_id == t.task_id && x.state == TaskState::Running)
            {
                // The end statuses are task states of the same names.
                task.state = TaskState::from(t.status.as_str());
                task.exit_code = t.exit_code;
                task.ended_at = Some(event.ts);
            }
        }
        _ => return,
    }
    cap_tasks(thread_id, tasks);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task_event(seq: i64, ts: &str, ty: &str, data: serde_json::Value) -> Event {
        serde_json::from_value(serde_json::json!({
            "thread_id": "0193a3c2-1f6e-7a4b-9c1d-2e3f4a5b6c7d", "seq": seq, "ts": ts,
            "type": ty, "data": data
        }))
        .expect("an event")
    }

    /// A started task is listed running; its end is applied once: a later
    /// `task.ended` (`lost`) for a task already ended changes nothing.
    #[test]
    fn a_task_ends_once() {
        let thread_id = Uuid::now_v7();
        let mut tasks = Vec::new();
        let started = task_event(
            1,
            "2026-12-03T01:00:00.000Z",
            "task.started",
            serde_json::json!({ "task_id": "t-1", "title": "Tests", "command": "cargo test", "notify": true }),
        );
        apply_task_event(thread_id, &mut tasks, &started);
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].state, TaskState::Running);
        assert_eq!(tasks[0].started_at, started.ts);

        let ended = task_event(
            2,
            "2026-12-03T01:00:05.000Z",
            "task.ended",
            serde_json::json!({ "task_id": "t-1", "status": "exited", "exit_code": 0, "duration_ms": 5000 }),
        );
        apply_task_event(thread_id, &mut tasks, &ended);
        let after_end = tasks.clone();
        assert_eq!(after_end[0].state, TaskState::Exited);
        assert_eq!(after_end[0].exit_code, Some(0));
        assert_eq!(after_end[0].ended_at, Some(ended.ts));

        let lost = task_event(
            3,
            "2026-12-03T02:00:00.000Z",
            "task.ended",
            serde_json::json!({ "task_id": "t-1", "status": "lost", "duration_ms": 3_600_000 }),
        );
        apply_task_event(thread_id, &mut tasks, &lost);
        assert_eq!(tasks, after_end, "the first end stands");

        // A running task can still be lost.
        let other = task_event(
            4,
            "2026-12-03T02:00:01.000Z",
            "task.started",
            serde_json::json!({ "task_id": "t-2", "title": "", "command": "npm run dev", "notify": false }),
        );
        apply_task_event(thread_id, &mut tasks, &other);
        let lost = task_event(
            5,
            "2026-12-03T03:00:00.000Z",
            "task.ended",
            serde_json::json!({ "task_id": "t-2", "status": "lost", "duration_ms": 1 }),
        );
        apply_task_event(thread_id, &mut tasks, &lost);
        assert_eq!(tasks[1].state, TaskState::Lost);
        assert_eq!(tasks[1].ended_at, Some(lost.ts));
    }
}
