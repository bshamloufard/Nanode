//! What runs beside the main agent, as the thread's log shows it: background
//! tasks (`tasks.rs`) and the tool calls of subagents (`agents.rs`).

use std::collections::{BTreeMap, BTreeSet};

use chrono::Utc;
use nanode_proto::daemon::DaemonDelta;
use nanode_proto::events::EventData;
use serde_json::Value;

use super::Core;
use super::events::note_unsaved;
use super::turn::Turn;
use crate::items::{Items, Out};
use crate::redact::Redactor;
use crate::usage;

/// The tool calls of the open turn's subagents, by agent id (the item id of
/// the `run_subagent` call).
#[derive(Default)]
pub(super) struct Children {
    items: BTreeMap<String, Items>,
    /// Those whose `run_subagent` call ended: their items were closed with
    /// it, and what they report now is dropped.
    ended: BTreeSet<String>,
}

impl Children {
    /// What a tool record of the subagent `agent_id` adds.
    fn tool(&mut self, agent_id: String, record: &Value, redactor: &Redactor) -> Vec<Out> {
        if self.ended.contains(&agent_id) {
            return Vec::new();
        }
        let items = self
            .items
            .entry(agent_id)
            .or_insert_with_key(|agent_id| Items::for_agent(agent_id));
        match record.get("type").and_then(Value::as_str) {
            Some("tool_execution_start") => items.tool_start(record, redactor),
            Some("tool_execution_update") => items.tool_update(record, redactor),
            Some("tool_execution_end") => items.tool_end(record, redactor),
            _ => Vec::new(),
        }
    }

    /// The deltas that repeat what is open.
    pub(super) fn repair(&self) -> impl Iterator<Item = DaemonDelta> {
        self.items.values().flat_map(Items::repair)
    }
}

impl Core {
    /// A background task started or ended: its event, in the open turn when
    /// there is one, else in none (it is not the turn's work alone).
    /// `status` follows from the run loop, which sees the change.
    pub(super) fn on_task_report(&mut self, report: crate::tasks::Report) {
        let data = match report {
            crate::tasks::Report::Started(started) => EventData::TaskStarted(started),
            crate::tasks::Report::Ended(ended) => EventData::TaskEnded(ended),
        };
        let turn = self.visible_turn();
        self.emit(turn, data);
        self.record_running_tasks();
    }

    /// Keeps the running background tasks in `state.json`, and so in the
    /// capsule, as `task.started` carried them (scrubbed of secrets).
    fn record_running_tasks(&mut self) {
        let running: Vec<nanode_proto::capsule::RunningTask> = self
            .tasks
            .list()
            .into_iter()
            .filter(|t| t.state == nanode_proto::TaskState::Running)
            .map(|t| nanode_proto::capsule::RunningTask {
                title: self.redactor.text(&t.title),
                command: self.redactor.text(&t.command),
                task_id: t.task_id,
                notify: t.notify,
                started_at: t.started_at,
            })
            .collect();
        note_unsaved(self.mark.set_running_tasks(running));
    }

    /// The tasks `state.json` lists as running that the registry does not
    /// know (it came with a restored capsule, from another machine) are
    /// reported lost, as a task an earlier daemon left running is.
    pub(super) fn adopt_gone_tasks(&mut self) {
        let recorded = self.mark.running_tasks().to_vec();
        if !recorded.is_empty() {
            self.tasks.adopt_gone(&recorded);
        }
        self.record_running_tasks();
    }

    /// A subagent's report: its tool calls as items of the open turn with
    /// `agent_id`, its end, its activity. Reports of a turn that is no
    /// longer open are dropped (its items were closed with it).
    pub(super) fn on_agent_report(&mut self, report: crate::agents::Report) {
        use crate::agents::Report;
        let open = self.turn.as_ref().map(|t| t.id);
        match report {
            Report::Activity => self.last_activity = Utc::now(),
            Report::Tool {
                turn,
                agent_id,
                record,
            } if Some(turn) == open => self.on_child_tool(agent_id, &record),
            Report::Ended { turn, agent_id } if Some(turn) == open => self.end_child(&agent_id),
            Report::Tool { .. } | Report::Ended { .. } => {}
        }
    }

    /// A tool record of the open turn's subagent `agent_id` (the item id of
    /// the call that started it): its items. Dropped once that call ended.
    pub(super) fn on_child_tool(&mut self, agent_id: String, record: &Value) {
        if self.turn.is_none() {
            return;
        }
        let outs = self.children.tool(agent_id, record, &self.redactor);
        self.emit_outs(outs);
    }

    /// A subagent's call ended, or the child did: its items still open are
    /// closed, and nothing more of it is shown.
    pub(super) fn end_child(&mut self, agent_id: &str) {
        self.children.ended.insert(agent_id.to_owned());
        if let Some(mut items) = self.children.items.remove(agent_id) {
            let outs = items.close_all(&self.redactor);
            self.emit_outs(outs);
        }
    }

    /// What the turn's subagents used, read so far, counted in its usage
    /// as it closes (not when each child's end is reported, which can come
    /// after an aborted turn closed).
    pub(super) fn add_children_usage(&self, turn: &mut Turn) {
        usage::add(&mut turn.usage, &self.agents.take_usage(turn.id));
    }

    /// The run is over (it ended, or its harness exited): no tool call of
    /// the main agent runs, its subagents are ended, and their items still
    /// open are closed.
    pub(super) fn end_children(&mut self, why: &str) {
        self.calls.clear();
        self.agents.turn_ended();
        if !self.children.items.is_empty() {
            tracing::info!(
                why,
                children = self.children.items.len(),
                "closing subagents' open items"
            );
        }
        for (_, mut items) in std::mem::take(&mut self.children.items) {
            let outs = items.close_all(&self.redactor);
            self.emit_outs(outs);
        }
    }
}
