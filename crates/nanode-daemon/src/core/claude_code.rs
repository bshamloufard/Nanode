//! The core's side of Claude Code as the harness (decision 0032;
//! harness-claude-code.md). The engine in `core.rs` drives Claude Code as
//! it drives Pi, through [`Running`]; what is Claude Code's alone is here:
//! the credential a process starts on and when it is started again, the
//! answers to its permission requests, what the end of what it was given
//! means (the run waits for background tasks, goes on on the user's key,
//! or ends), and the background tasks' notices within a run.

use std::path::PathBuf;
use std::time::Duration;

use chrono::Utc;
use nanode_proto::daemon::{ClaudePlanGetResult, ClaudePlanReportParams, DaemonCall};
use nanode_proto::events::NoticeLevel;
use nanode_proto::{ErrorInfo, Harness, Secret, codes};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::inputs::Cmd;
use super::launch::agent_home;
use super::requests::Purpose;
use super::{Core, Internal};
use crate::claude::{self, BeforeRun, Heard, Permission, RunEnd, Translator, Why};
use crate::harness::{Process, Running};

/// What a subagent gets from the tools that are the main agent's alone.
const NOT_FOR_CHILD: &str = "Not available to a subagent: report back to the main agent.";

/// The tools a Claude Code subagent may not use: the main agent's alone,
/// as under Pi (`extensions/nanode/index.ts`, `refusedToChild`).
fn refused_to_child(tool: &str) -> bool {
    matches!(
        tool,
        "run_subagent"
            | "start_thread"
            | "task_start"
            | "task_output"
            | "task_stop"
            | "request_approval"
            | "open_pull_request"
            | "record_screen"
            | "record_setup_step"
    ) || tool.starts_with("browser_")
        || tool.starts_with("screen_")
}

/// What the core keeps for Claude Code.
#[derive(Default)]
pub(super) struct ClaudeState {
    plan: claude::Plan,
    /// A `claude_plan.get` is out.
    asking: bool,
    /// An answer came since the last start: the next start uses it.
    fresh: bool,
    /// A start waits for that answer.
    start_waits: bool,
    /// The running process is being stopped on purpose: its exit starts
    /// the next one, and is no crash.
    restarting: bool,
    /// The open turn goes on in the next process on the user's key, and
    /// why it left the plan: once it is ready it is told to carry on.
    pub(super) switching: Option<Why>,
    /// The end of a run waits for its background tasks.
    settling: bool,
    /// Background-task notices taken within a run that ended before they
    /// could be given: they go with the next prompt.
    notes: String,
}

impl Core {
    pub(super) fn is_claude(&self) -> bool {
        self.config
            .as_ref()
            .is_some_and(|c| c.harness == Harness::ClaudeCode)
    }

    /// `CLAUDE_CONFIG_DIR`: in the agent's home, where Claude Code keeps
    /// its transcripts. The capsule carries the thread's transcript.
    pub(super) fn claude_config_dir(&self) -> PathBuf {
        agent_home(&self.runner, &self.settings).join(".claude")
    }

    // ---- The plan --------------------------------------------------------

    /// `claude_plan.changed`: asked again before the next run.
    pub(super) fn on_plan_changed(&mut self) {
        self.claude.plan.changed();
    }

    fn ask_plan(&mut self) {
        if self.claude.asking {
            return;
        }
        self.claude.asking = true;
        let key = self.new_key("claude-plan");
        self.add_request(
            key,
            DaemonCall::ClaudePlanGet(nanode_proto::Empty {}),
            Purpose::ClaudePlanGet,
        );
    }

    /// The answer to `claude_plan.get`. Its token is never logged; it goes
    /// into the redactor and into the environment of `claude` alone.
    pub(super) fn on_plan_answer(&mut self, outcome: Result<Value, ErrorInfo>) {
        self.claude.asking = false;
        let answer = outcome.and_then(|v| {
            serde_json::from_value::<ClaudePlanGetResult>(v).map_err(|e| {
                ErrorInfo::new(
                    codes::INTERNAL,
                    format!("a malformed claude_plan.get result: {e}"),
                )
            })
        });
        let answer = match answer {
            Ok(answer) => {
                // Kept like a secret, for good: not one of the daemon's
                // rotating tokens, which drop out after a while, and a token
                // the user replaced may still be valid.
                if let Some(token) = &answer.token {
                    self.redactor.add_secrets([("claude_plan_token", token.expose())]);
                }
                tracing::info!(
                    plan = answer.token.is_some(),
                    resets_at = ?answer.resets_at,
                    user_key = answer.user_key,
                    "claude_plan.get answered"
                );
                Some(answer)
            }
            Err(e) => {
                tracing::warn!(code = %e.code, "claude_plan.get failed; the last answer stands");
                None
            }
        };
        self.claude.plan.on_answer(answer);
        self.claude.fresh = true;
        if std::mem::take(&mut self.claude.start_waits) && self.pi.is_none() {
            self.start_pi();
        }
        // A run that waited for the answer is started by `pump`.
    }

    fn report_plan(&mut self, report: ClaudePlanReportParams) {
        tracing::info!(status = report.status.as_str(), resets_at = ?report.resets_at, "claude_plan.report");
        let key = self.new_key("claude-plan-report");
        self.add_request(
            key,
            DaemonCall::ClaudePlanReport(report),
            Purpose::ClaudePlanReport,
        );
    }

    // ---- Starting ----------------------------------------------------------

    /// Starts `claude` (harness-claude-code.md, Launch), after asking
    /// `claude_plan.get` for this start.
    pub(super) fn start_claude(&mut self) {
        if !self.claude.fresh {
            self.claude.start_waits = true;
            self.ask_plan();
            return;
        }
        self.claude.fresh = false;
        let Some(thread) = self.thread_id else {
            return;
        };
        let credential = self.claude.plan.wanted(Utc::now(), self.forwarder);
        // A harness started again goes on with the model it ran.
        if self.pi_model.is_none() {
            self.pi_model = self.config.as_ref().map(|c| c.model.clone());
        }
        let config_dir = self.claude_config_dir();
        let resume = claude::find_transcript(&config_dir, thread);
        let model = self.pi_model.clone().unwrap_or_default();
        // A new token for this process alone (`mcp.rs`): the last one's
        // process is gone.
        let mcp_token = self.mcp.new_token();
        self.redactor.add("mcp_token", mcp_token.expose());
        let mcp = Secret::new(self.mcp.config(&mcp_token).to_string());
        let mut env = self.terminal_env();
        self.add_secrets(&mut env);
        let launch = claude::launch(&claude::Start {
            program: &self.settings.claude_bin,
            cwd: self
                .cwd
                .clone()
                .unwrap_or_else(|| self.settings.workspace.clone()),
            env,
            config_dir: &config_dir,
            mcp_config: &mcp,
            model: &model,
            session: thread,
            resume: resume.clone(),
            credential: &credential,
        });
        // Only a turn still open is carried on.
        if self.turn.is_none() {
            self.claude.switching = None;
        }
        let translator = if self.claude.switching.is_some() {
            Translator::resuming()
        } else {
            Translator::default()
        };
        tracing::info!(credential = ?credential, resume = resume.is_some(), %model, "starting Claude Code");
        self.pi_generation += 1;
        match Process::spawn(&self.runner, &launch, self.pi_generation, self.pi_tx.clone()) {
            Ok(process) => {
                self.claude.plan.started(credential);
                self.spawned(Running::claude(process, translator));
            }
            Err(e) => self.spawn_failed(&e),
        }
    }

    /// Stops the running `claude` on purpose; its exit starts the next one
    /// (with `--resume`). With `switching`, the open turn goes on in it.
    fn restart_claude(&mut self, switching: Option<Why>) {
        let Some(running) = self.pi.take() else {
            return;
        };
        tracing::info!(?switching, "restarting Claude Code");
        self.claude.restarting = true;
        self.claude.switching = switching;
        self.calls.set_main_pid(None);
        self.mcp.revoke();
        self.pi_ready = false;
        if let Some((_, Cmd::Prompt(input))) = self.in_flight.take() {
            self.waiting.insert(input.seq, input);
        }
        self.cmd_queue.clear();
        self.direct.clear();
        tokio::spawn(running.stop(Duration::from_secs(5)));
    }

    /// The exit of a process stopped on purpose: the next one starts. False
    /// for any other exit.
    pub(super) fn on_planned_exit(&mut self) -> bool {
        if !std::mem::take(&mut self.claude.restarting) {
            return false;
        }
        tracing::info!("Claude Code stopped for a restart");
        if self.stopping || self.harness_blocked {
            // The turn it was to carry on ends as a crash would end it.
            self.claude.switching = None;
            return false;
        }
        self.start_pi();
        true
    }

    /// Before a run starts on an idle `claude` (`pump`): whether it must
    /// wait, for `claude_plan.get` or for a restart on another credential
    /// or model.
    pub(super) fn claude_holds_run(&mut self) -> bool {
        if self.turn.is_some() || !self.pending_starts.is_empty() || !self.handed.is_empty() {
            return self.claude.settling;
        }
        if self.claude.asking || self.claude.restarting {
            return true;
        }
        let model_changed = self.model_due().is_some();
        let fresh = self.claude.fresh;
        match self.claude.plan.before_run(Utc::now(), self.forwarder, fresh) {
            BeforeRun::Ask => {
                self.ask_plan();
                true
            }
            BeforeRun::Restart => {
                self.restart_claude(None);
                true
            }
            BeforeRun::Go if model_changed => {
                if !fresh {
                    // A new start asks first.
                    self.ask_plan();
                } else if let Some(model) = self.model_due() {
                    tracing::info!(from = ?self.pi_model, to = %model, "Claude Code restarts on the thread's new model");
                    self.pi_model = Some(model);
                    self.restart_claude(None);
                }
                true
            }
            BeforeRun::Go => {
                self.claude.fresh = false;
                self.claude.plan.turn_started();
                false
            }
        }
    }

    /// `get_state` was answered: a process that carries on a turn is told
    /// to.
    pub(super) fn on_claude_ready(&mut self) {
        let Some(why) = self.claude.switching.take() else {
            return;
        };
        // An abort that came meanwhile ends the run (the translator is
        // idle once Claude Code answers the interrupt): nothing new starts.
        if self.turn.is_none() || self.aborting {
            return;
        }
        if let Some(running) = self.pi.as_mut() {
            let message = match why {
                Why::Limited => claude::CONTINUE_ON_KEY,
                Why::Refused => claude::CONTINUE_ON_KEY_REFUSED,
            };
            let records = running.send(&json!({"type": "continue", "message": message}));
            self.on_records(records);
        }
    }

    // ---- What Claude Code says --------------------------------------------

    pub(super) fn on_heard(&mut self, heard: Heard) {
        match heard {
            Heard::Record(record) => self.on_record(&record),
            Heard::Child { agent, record } => {
                let agent_id = crate::items::item_id(&agent);
                self.on_child_tool(agent_id, &record);
            }
            Heard::ChildUsage(used) => {
                if let Some(turn) = self.turn.as_mut() {
                    turn.usage.input_tokens += used.input_tokens;
                    turn.usage.output_tokens += used.output_tokens;
                    turn.usage.cache_read_tokens += used.cache_read_tokens;
                    turn.usage.cache_write_tokens += used.cache_write_tokens;
                    turn.usage.model_calls += used.model_calls;
                }
            }
            Heard::Permission(p) => self.on_permission(p),
            Heard::Reply(line) => {
                if let Some(running) = &self.pi {
                    running.write(&line);
                }
            }
            Heard::PlanLimited { resets_at } => {
                tracing::info!(?resets_at, "the Claude plan's usage limit is reached");
                if let Some(report) = self.claude.plan.on_limited(resets_at, Utc::now()) {
                    self.report_plan(report);
                }
            }
            Heard::AuthFailed => {
                tracing::warn!("Anthropic refused the Claude plan's token");
                if let Some(report) = self.claude.plan.on_auth_failed() {
                    self.report_plan(report);
                }
            }
            Heard::Init { session_id } => {
                tracing::debug!(%session_id, "Claude Code's session");
            }
            Heard::Idle { aborted, error } => self.on_claude_idle(aborted, error),
        }
    }

    /// `can_use_tool` (harness-claude-code.md, Approvals): answered by the
    /// rules Pi's extension applies (`tool_call`): a subagent may not use
    /// the main agent's tools, and a command that pushes to the default
    /// branch without an approval is refused with the reason the agent
    /// acts on (`bash.check`). Everything else is allowed as it is.
    fn on_permission(&mut self, p: Permission) {
        let Some(running) = &self.pi else {
            return;
        };
        if p.child && refused_to_child(&p.tool) {
            running.write(&claude::deny(&p.request_id, NOT_FOR_CHILD));
            return;
        }
        let command = match p.tool.as_str() {
            "Bash" | "task_start" => p.input["command"].as_str().map(str::to_owned),
            _ => None,
        };
        let Some(command) = command else {
            running.write(&claude::allow(&p.request_id, &p.input));
            return;
        };
        let (tx, rx) = oneshot::channel();
        self.check_bash(json!({"command": command}), tx);
        let internal = self.internal_tx.clone();
        let generation = self.pi_generation;
        tokio::spawn(async move {
            let block = match rx.await {
                Ok(Ok(answer)) if answer["block"] == true => Some(
                    answer["reason"]
                        .as_str()
                        .unwrap_or("approval_required")
                        .to_owned(),
                ),
                _ => None,
            };
            let _ = internal.send(Internal::ClaudePermission {
                generation,
                request_id: p.request_id,
                input: p.input,
                block,
            });
        });
    }

    pub(super) fn on_permission_checked(
        &mut self,
        generation: u64,
        request_id: &str,
        input: &Value,
        block: Option<String>,
    ) {
        if generation != self.pi_generation {
            return;
        }
        if let Some(running) = &self.pi {
            let line = match &block {
                Some(reason) => claude::deny(request_id, reason),
                None => claude::allow(request_id, input),
            };
            running.write(&line);
        }
    }

    /// A tool call of the main agent ended within a run: the notices of
    /// background tasks that ended meanwhile, and a recording's note for a
    /// tool that is not the daemon's, are given to it as a message Claude
    /// Code adds at its next step (Pi's extension puts them in the tool's
    /// result).
    pub(super) fn claude_tool_ended(&mut self, tool: &str) {
        let record = !crate::tools::is_screen_tool(tool);
        let (tx, rx) = oneshot::channel();
        self.take_notes(&json!({"at": "tool", "record": record}), tx);
        let internal = self.internal_tx.clone();
        let generation = self.pi_generation;
        tokio::spawn(async move {
            if let Ok(Ok(answer)) = rx.await
                && let Some(text) = answer["text"].as_str().filter(|t| !t.is_empty())
            {
                let _ = internal.send(Internal::ClaudeNotes {
                    generation,
                    text: text.to_owned(),
                });
            }
        });
    }

    pub(super) fn on_claude_notes(&mut self, generation: u64, text: String) {
        let running = self.pi.as_mut().filter(|r| r.claude_busy());
        match running {
            // Not while the run is being aborted: no work starts after one.
            Some(running) if generation == self.pi_generation && !self.aborting => {
                let records = running.send(&json!({"type": "continue", "message": text}));
                self.on_records(records);
            }
            // The run is over: the next prompt carries them.
            _ => {
                if !self.claude.notes.is_empty() {
                    self.claude.notes.push_str("\n\n");
                }
                self.claude.notes.push_str(&text);
            }
        }
    }

    /// The notices a prompt that starts a run carries (Pi's
    /// `before_agent_start`): those of background tasks, with the tasks
    /// still running, and any taken too late for the last run.
    pub(super) fn claude_start_notes(&mut self) -> String {
        let mut notes = std::mem::take(&mut self.claude.notes);
        let now = self.tasks.take_notes(true);
        if !now.is_empty() {
            if !notes.is_empty() {
                notes.push_str("\n\n");
            }
            notes.push_str(&now);
        }
        notes
    }

    /// Claude Code finished what it was given (its last `result`): what the
    /// plan's state says, then the turn ends, goes on on the key, or waits
    /// for its background tasks.
    fn on_claude_idle(&mut self, aborted: bool, error: Option<String>) {
        let aborted = aborted || self.aborting;
        let (end, report) = self.claude.plan.on_run_end(aborted, error.is_some());
        if let Some(report) = report {
            self.report_plan(report);
        }
        match end {
            RunEnd::SwitchToKey(why) => {
                let message = match why {
                    Why::Limited => {
                        let when = self
                            .claude
                            .plan
                            .resets_at()
                            .map(|r| format!(" until {}", r.format("%Y-%m-%d %H:%M UTC")))
                            .unwrap_or_default();
                        format!(
                            "The Claude plan's usage limit is reached{when}; this run goes on on your own Anthropic API key"
                        )
                    }
                    Why::Refused => {
                        "Anthropic refused the Claude plan's sign-in; this run goes on on your own \
                                     Anthropic API key. Connect the plan again in Settings, under Claude"
                            .to_owned()
                    }
                };
                self.notice(NoticeLevel::Warning, codes::MODEL_RETRY, &message);
                // What ran in the run so far is over; the turn stays open.
                self.cancel_approvals();
                self.end_children("the harness switched credentials");
                let outs = self.items.close_all(&self.redactor);
                self.emit_outs(outs);
                self.restart_claude(Some(why));
            }
            RunEnd::Finish(failure) => {
                let ended_on_error = error.is_some();
                if let Some(turn) = self.turn.as_mut() {
                    turn.last_error = error;
                    turn.failure = failure;
                }
                let failed = self
                    .turn
                    .as_ref()
                    .is_some_and(|t| t.last_error.is_some() || t.failure.is_some());
                if aborted || failed || !self.hold_allowed() {
                    self.on_settled(aborted);
                } else {
                    self.settle_claude_run();
                }
                // Claude Code ends its session after a run that ended on an
                // API error: it exits (status 1) with stdin still open. The
                // next run gets a new process, started on purpose, so that
                // exit is no crash and no input is given to the dying one.
                if ended_on_error {
                    self.restart_claude(None);
                }
            }
        }
    }

    /// A run that completed waits for the background tasks it started
    /// (Pi's `agent_before_settle`, `notes.settle`): their notices go to it
    /// as a message and it runs on; with none, the turn ends.
    fn settle_claude_run(&mut self) {
        self.claude.settling = true;
        let tasks = self.tasks.clone();
        let internal = self.internal_tx.clone();
        let generation = self.pi_generation;
        tokio::spawn(async move {
            let (text, taken) = tasks.settle_taking(true).await;
            let _ = internal.send(Internal::ClaudeSettled {
                generation,
                text,
                taken,
            });
        });
    }

    pub(super) fn on_claude_settled(&mut self, generation: u64, text: String, taken: crate::tasks::Taken) {
        self.claude.settling = false;
        let open = generation == self.pi_generation
            && self.turn.is_some()
            && self.pi.as_ref().is_some_and(|r| !r.claude_busy());
        if !open {
            self.tasks.give_back(taken);
            return;
        }
        if text.is_empty() || self.aborting {
            self.tasks.give_back(taken);
            let aborted = self.aborting;
            self.on_settled(aborted);
            return;
        }
        if let Some(running) = self.pi.as_mut() {
            let records = running.send(&json!({"type": "continue", "message": text}));
            self.on_records(records);
        }
    }

    /// An abort while the run is between processes (a switch to the key)
    /// or waits for its tasks: nothing runs that could end it, so it ends
    /// here.
    pub(super) fn abort_claude_between(&mut self) -> bool {
        if self.turn.is_none() {
            return false;
        }
        if self.claude.switching.is_some() && self.pi.is_none() {
            self.claude.switching = None;
            self.on_settled(true);
            return true;
        }
        false
    }
}
