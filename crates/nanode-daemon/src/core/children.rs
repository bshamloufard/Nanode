//! What runs beside the main agent, as the thread's log shows it: background
//! tasks (`tasks.rs`) and the tool calls of subagents (`agents.rs`).

use chrono::Utc;
use nanode_proto::events::EventData;
use serde_json::Value;

use super::Core;
use super::turn::Turn;
use crate::items::Items;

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
        if let Err(e) = self.mark.set_running_tasks(running) {
            tracing::error!(error = %e, "cannot write state.json");
        }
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
        if self.turn.is_none() || self.ended_children.contains(&agent_id) {
            return;
        }
        let items = self
            .child_items
            .entry(agent_id.clone())
            .or_insert_with(|| Items::for_agent(&agent_id));
        let outs = match record.get("type").and_then(Value::as_str) {
            Some("tool_execution_start") => items.tool_start(record, &self.redactor),
            Some("tool_execution_update") => items.tool_update(record, &self.redactor),
            Some("tool_execution_end") => items.tool_end(record, &self.redactor),
            _ => Vec::new(),
        };
        self.emit_outs(outs);
    }

    /// A subagent's call ended, or the child did: its items still open are
    /// closed, and nothing more of it is shown.
    pub(super) fn end_child(&mut self, agent_id: &str) {
        self.ended_children.insert(agent_id.to_owned());
        if let Some(mut items) = self.child_items.remove(agent_id) {
            let outs = items.close_all(&self.redactor);
            self.emit_outs(outs);
        }
    }

    /// What the turn's subagents used, read so far, counted in its usage
    /// as it closes (not when each child's end is reported, which can come
    /// after an aborted turn closed).
    pub(super) fn add_children_usage(&self, turn: &mut Turn) {
        let used = self.agents.take_usage(turn.id);
        turn.usage.input_tokens += used.input_tokens;
        turn.usage.output_tokens += used.output_tokens;
        turn.usage.cache_read_tokens += used.cache_read_tokens;
        turn.usage.cache_write_tokens += used.cache_write_tokens;
        turn.usage.model_calls += used.model_calls;
    }

    /// The run is over (it ended, or its harness exited): no tool call of
    /// the main agent runs, its subagents are ended, and their items still
    /// open are closed.
    pub(super) fn end_children(&mut self, why: &str) {
        self.calls.clear();
        self.agents.turn_ended();
        if !self.child_items.is_empty() {
            tracing::info!(
                why,
                children = self.child_items.len(),
                "closing subagents' open items"
            );
        }
        for (_, mut items) in std::mem::take(&mut self.child_items) {
            let outs = items.close_all(&self.redactor);
            self.emit_outs(outs);
        }
    }
}
