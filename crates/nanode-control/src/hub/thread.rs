//! One thread as the hub holds it: who listens, how far each has got, and what
//! is open, so that `caught_up` agrees with the events before it.

use std::collections::HashMap;

use nanode_proto::Event;
use nanode_proto::client::{CaughtUp, ServerMsg};
use nanode_proto::common::{ControlHolder, DeltaKind, DesktopInfo, TaskInfo, TerminalInfo};
use nanode_proto::events::{Delta, OpenItem};
use uuid::Uuid;

use super::SocketId;
use super::held_text::HeldText;
use super::sink::{ClientSink, encode};

/// One open item.
#[derive(Debug)]
pub(super) struct OpenItemState {
    /// The delta kind its `kind` streams. An item restored after a restart
    /// takes the kind of its first delta.
    pub(super) main_kind: Option<DeltaKind>,
    /// Held text of the main kind, once a delta has arrived.
    pub(super) held: Option<HeldText>,
}

/// Where a subscriber is in its opening sequence.
#[derive(Debug)]
pub(super) enum SubState {
    /// Registered; the socket is replaying from Postgres. Live events are
    /// buffered.
    Opening { ticket: u64, buffer: Vec<Event> },
    /// Replay done up to `last_sent`, but the hub has not yet published that
    /// far; `caught_up` goes out when it has.
    Awaiting { last_sent: i64 },
    /// `caught_up` sent: events and deltas flow.
    Live { last_sent: i64 },
}

#[derive(Debug)]
pub(super) struct Subscriber {
    pub(super) sink: ClientSink,
    pub(super) state: SubState,
}

#[derive(Debug)]
pub(super) struct ThreadHub {
    /// The highest `seq` published since the process started.
    pub(super) last_seq: Option<i64>,
    pub(super) subscribers: HashMap<SocketId, Subscriber>,
    pub(super) items: HashMap<String, OpenItemState>,
    /// Items that hold text.
    pub(super) holding: usize,
    pub(super) terminals: Vec<TerminalInfo>,
    /// The background tasks the daemon last reported, with the
    /// `task.started` and `task.ended` published since applied, so that
    /// `caught_up` at `seq` agrees with the events up to `seq`.
    pub(super) tasks: Vec<TaskInfo>,
    pub(super) desktop: DesktopInfo,
    /// Some item has a pending delta, and the thread is in
    /// [`super::HubInner::dirty`].
    pub(super) dirty: bool,
}

impl Default for ThreadHub {
    fn default() -> Self {
        Self {
            last_seq: None,
            subscribers: HashMap::new(),
            items: HashMap::new(),
            holding: 0,
            terminals: Vec::new(),
            tasks: Vec::new(),
            desktop: DesktopInfo {
                running: false,
                control: ControlHolder::Agent,
            },
            dirty: false,
        }
    }
}

impl ThreadHub {
    pub(super) fn caught_up(&self, thread_id: Uuid, seq: i64) -> ServerMsg {
        let mut open_items = Vec::new();
        let mut ids: Vec<&String> = self.items.keys().collect();
        ids.sort();
        for id in ids {
            let item = &self.items[id];
            let Some(kind) = &item.main_kind else { continue };
            let (text_offset, text) = item.held.as_ref().map_or((0, ""), HeldText::snapshot);
            open_items.push(OpenItem {
                item_id: id.clone(),
                kind: kind.clone(),
                text: text.to_owned(),
                text_offset,
            });
        }
        ServerMsg::CaughtUp(CaughtUp {
            thread_id,
            seq,
            open_items,
            terminals: self.terminals.clone(),
            tasks: self.tasks.clone(),
            desktop: self.desktop.clone(),
        })
    }

    /// Whether a subscriber hears deltas now.
    pub(super) fn is_watched(&self) -> bool {
        self.subscribers
            .values()
            .any(|sub| matches!(sub.state, SubState::Live { .. }))
    }

    /// Forward the pending deltas of one item (or of all items) to live
    /// subscribers.
    pub(super) fn flush(&mut self, thread_id: Uuid, only: Option<&str>) {
        let mut out = Vec::new();
        for (id, item) in &mut self.items {
            if only.is_some_and(|o| o != id) {
                continue;
            }
            if let (Some(kind), Some(held)) = (&item.main_kind, &mut item.held)
                && let Some((offset, text, _)) = held.pending.take()
            {
                out.push(ServerMsg::Delta(Delta {
                    thread_id,
                    item_id: id.clone(),
                    kind: kind.clone(),
                    offset,
                    text,
                }));
            }
        }
        if only.is_none() {
            self.dirty = false;
        }
        if !self.is_watched() {
            return;
        }
        for msg in out {
            let Some(text) = encode(&msg) else { continue };
            for sub in self.subscribers.values() {
                if matches!(sub.state, SubState::Live { .. }) {
                    sub.sink.send_text(text.clone());
                }
            }
        }
    }
}

/// Item kinds and the delta kind each streams.
pub(super) fn main_delta_kind(item_kind: &str) -> Option<DeltaKind> {
    match item_kind {
        "agent_message" => Some(DeltaKind::Text),
        "reasoning" => Some(DeltaKind::Reasoning),
        "tool_call" => Some(DeltaKind::ToolOutput),
        _ => None,
    }
}

pub(super) fn item_of(event: &Event) -> Option<(String, String)> {
    let item = event.data.get("item")?;
    let id = item.get("id")?.as_str()?.to_owned();
    let kind = item.get("kind").and_then(|k| k.as_str()).unwrap_or("").to_owned();
    Some((id, kind))
}
