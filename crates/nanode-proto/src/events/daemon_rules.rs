//! Which events the daemon may write (events.md, What the daemon may write).

use uuid::Uuid;

/// What a daemon event's `turn_id` must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TurnIdRule {
    /// A new turn's id: absent from the log so far, with no turn open.
    NewTurn,
    /// The open turn.
    OpenTurn,
    /// The open turn, or absent.
    OpenTurnOrAbsent,
    /// Absent.
    Absent,
}

/// The `turn_id` rule for each type the daemon may write (events.md, What the
/// daemon may write), or `None` for any other type.
fn daemon_turn_rule(event_type: &str) -> Option<TurnIdRule> {
    Some(match event_type {
        "turn.started" => TurnIdRule::NewTurn,
        "turn.completed" | "item.started" | "item.completed" | "context.compacted" => TurnIdRule::OpenTurn,
        "input.consumed" | "notice" | "terminal.opened" | "terminal.closed" | "desktop.state"
        | "task.started" | "task.ended" => TurnIdRule::OpenTurnOrAbsent,
        "input.cancelled" => TurnIdRule::Absent,
        _ => return None,
    })
}

/// What the control plane does with an event from the daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DaemonEventVerdict {
    /// Append it.
    Append,
    /// Its `turn_id` names a turn already closed: acknowledge and drop it.
    Drop,
    /// A type the daemon may not write, or a wrong `turn_id`: close the
    /// socket with 4400.
    Reject,
}

/// Check a daemon event against the thread's open turn (events.md, What the
/// daemon may write).
///
/// `open_turn` is the thread's open turn. `turn_in_log` says whether a turn id
/// already appears in the thread's log; a turn in the log that is not the open
/// one is closed.
pub fn check_daemon_event(
    event_type: &str,
    turn_id: Option<Uuid>,
    open_turn: Option<Uuid>,
    turn_in_log: impl Fn(Uuid) -> bool,
) -> DaemonEventVerdict {
    use DaemonEventVerdict::*;
    let Some(rule) = daemon_turn_rule(event_type) else {
        return Reject;
    };
    let Some(turn) = turn_id else {
        return match rule {
            TurnIdRule::OpenTurnOrAbsent | TurnIdRule::Absent => Append,
            TurnIdRule::NewTurn | TurnIdRule::OpenTurn => Reject,
        };
    };
    if open_turn == Some(turn) {
        return match rule {
            TurnIdRule::OpenTurn | TurnIdRule::OpenTurnOrAbsent => Append,
            TurnIdRule::NewTurn | TurnIdRule::Absent => Reject,
        };
    }
    if turn_in_log(turn) {
        // A closed turn: whatever the type, the event is late, not wrong.
        return Drop;
    }
    match rule {
        TurnIdRule::NewTurn if open_turn.is_none() => Append,
        _ => Reject,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::EventData;

    fn uuid(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    #[test]
    fn the_daemon_may_write_these_types_and_no_other() {
        let writable = [
            "turn.started",
            "input.consumed",
            "input.cancelled",
            "turn.completed",
            "item.started",
            "item.completed",
            "context.compacted",
            "notice",
            "terminal.opened",
            "terminal.closed",
            "desktop.state",
            "task.started",
            "task.ended",
        ];
        let allowed: Vec<_> = EventData::KNOWN
            .iter()
            .filter(|t| daemon_turn_rule(t).is_some())
            .collect();
        assert_eq!(allowed, writable.iter().collect::<Vec<_>>());
        assert_eq!(daemon_turn_rule("future.type"), None);
    }

    #[test]
    fn daemon_event_checks() {
        use DaemonEventVerdict::*;
        let open = uuid(1);
        let closed = uuid(2);
        let fresh = uuid(3);
        let in_log = |t: Uuid| t == open || t == closed;

        assert_eq!(
            check_daemon_event("turn.started", Some(fresh), None, in_log),
            Append
        );
        assert_eq!(
            check_daemon_event("turn.started", Some(fresh), Some(open), in_log),
            Reject
        );
        assert_eq!(
            check_daemon_event("turn.started", Some(open), Some(open), in_log),
            Reject
        );
        assert_eq!(check_daemon_event("turn.started", None, None, in_log), Reject);
        assert_eq!(
            check_daemon_event("turn.started", Some(closed), None, in_log),
            Drop
        );

        assert_eq!(
            check_daemon_event("item.completed", Some(open), Some(open), in_log),
            Append
        );
        assert_eq!(
            check_daemon_event("item.completed", None, Some(open), in_log),
            Reject
        );
        assert_eq!(
            check_daemon_event("item.completed", Some(closed), Some(open), in_log),
            Drop
        );
        assert_eq!(
            check_daemon_event("item.completed", Some(fresh), Some(open), in_log),
            Reject
        );

        assert_eq!(check_daemon_event("input.consumed", None, None, in_log), Append);
        assert_eq!(
            check_daemon_event("input.consumed", Some(open), Some(open), in_log),
            Append
        );
        assert_eq!(
            check_daemon_event("input.cancelled", None, Some(open), in_log),
            Append
        );
        assert_eq!(
            check_daemon_event("input.cancelled", Some(open), Some(open), in_log),
            Reject
        );
        assert_eq!(check_daemon_event("notice", None, Some(open), in_log), Append);
        assert_eq!(
            check_daemon_event("desktop.state", Some(closed), None, in_log),
            Drop
        );
        assert_eq!(check_daemon_event("task.started", None, None, in_log), Append);
        assert_eq!(
            check_daemon_event("task.ended", Some(open), Some(open), in_log),
            Append
        );
        assert_eq!(
            check_daemon_event("task.ended", Some(fresh), Some(open), in_log),
            Reject
        );
        assert_eq!(check_daemon_event("thread.spawned", None, None, in_log), Reject);

        assert_eq!(check_daemon_event("message.user", None, None, in_log), Reject);
        assert_eq!(check_daemon_event("future.type", None, None, in_log), Reject);
    }
}
