//! The user's Claude plan and their own key: which of them a `claude` process
//! starts on, and what the end of a run on the plan means (decision 0032,
//! rule 4; harness-claude-code.md, Credentials).

use std::net::SocketAddr;

use chrono::{DateTime, Utc};
use nanode_proto::daemon::{ClaudePlanGetResult, ClaudePlanReportParams, ClaudePlanReportStatus};
use nanode_proto::{ErrorInfo, codes};

use super::launch::Credential;

/// The message the daemon sends when a run goes on in a new `claude`
/// process after the plan ran out: the session is resumed, and this tells
/// the model to carry on (harness-claude-code.md, Plan used up).
pub const CONTINUE_ON_KEY: &str = "[Nanode: the user's Claude plan reached its usage limit, so this run goes on \
     on the user's own Anthropic API key. Nothing was lost. Carry on with the task from where you stopped.]";

/// The same, when Anthropic refused the plan's token.
pub const CONTINUE_ON_KEY_REFUSED: &str = "[Nanode: Anthropic refused the user's Claude plan sign-in, so this run \
     goes on on the user's own Anthropic API key. Nothing was lost. Carry on with the task from where you stopped.]";

/// What a `claude` process was started on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Plan,
    Key,
}

/// What to do before a run starts.
#[derive(Debug, PartialEq, Eq)]
pub enum BeforeRun {
    /// Ask `claude_plan.get` first.
    Ask,
    /// Start `claude` again on another credential (or model), then run.
    Restart,
    /// Run on the process as it is.
    Go,
}

/// What the end of a run on Claude Code means.
#[derive(Debug, PartialEq)]
pub enum RunEnd {
    /// The turn ends; with this failure when set.
    Finish(Option<ErrorInfo>),
    /// The plan ran out, or its token was refused, and the user has a
    /// key: the same turn goes on in a new process on the key.
    SwitchToKey(Why),
}

/// Why a turn left the plan for the key.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Why {
    Limited,
    Refused,
}

/// How long a plan found used up is taken to stay used up when Claude Code
/// gives no reset in the future: five hours, the plan's shortest window
/// and the control plane's own default.
pub const ASSUMED_RESET: chrono::TimeDelta = chrono::TimeDelta::hours(5);

/// The plan's state machine (decision 0032, rule 4;
/// harness-claude-code.md, Credentials). The token is kept in memory only.
#[derive(Default)]
pub struct Plan {
    pub(super) answer: Option<ClaudePlanGetResult>,
    /// Ask again before the next run: `claude_plan.changed` came, or the
    /// token was refused.
    pub(super) stale: bool,
    /// `claude_plan.changed` came since the last answer: an answer to it
    /// without a reset clears the limit this daemon found (another thread
    /// found the plan working, or the user connected another).
    pub(super) changed: bool,
    /// The credential the running process was started on.
    pub(super) started: Option<Credential>,
    /// When the plan whose token the running process uses was connected:
    /// what its reports carry, so that the control plane can tell them
    /// from reports about a token the user has since replaced.
    pub(super) connected_at: Option<DateTime<Utc>>,
    /// Until when this daemon found the plan used up (Claude Code's reset,
    /// or [`ASSUMED_RESET`] from when it found it): the plan is not used
    /// again before, whatever an answer says, unless a change clears it.
    pub(super) used_up_until: Option<DateTime<Utc>>,
    /// When the plan Anthropic refused was connected: its token is not
    /// used again, whatever an answer says, until the user connects
    /// another (a new `connected_at`).
    pub(super) refused: Option<DateTime<Utc>>,
    /// The reset Claude Code last gave, when it was ahead: the one a
    /// message names (an assumed one is not named).
    pub(super) told_reset: Option<DateTime<Utc>>,
    /// The plan ran out in the open run.
    pub(super) limited_in_run: bool,
    pub(super) refused_in_run: bool,
    /// The open turn switched from the plan to the key already: it does
    /// not again.
    pub(super) switched_in_turn: bool,
    /// `limited` or `refused` was reported (or the control plane knew of a
    /// limit) and no `ok` since.
    pub(super) bad_known: bool,
}

impl Plan {
    /// `claude_plan.get` was answered; `None` when it failed (the last
    /// answer, if any, stands).
    pub fn on_answer(&mut self, answer: Option<ClaudePlanGetResult>) {
        if let Some(answer) = answer {
            if answer.resets_at.is_some() {
                self.bad_known = true;
            }
            let replaced = self
                .answer
                .as_ref()
                .is_some_and(|a| a.connected_at != answer.connected_at);
            if replaced || (std::mem::take(&mut self.changed) && answer.resets_at.is_none()) {
                self.used_up_until = None;
            }
            self.answer = Some(answer);
        }
        self.stale = false;
    }

    /// `claude_plan.changed`.
    pub fn changed(&mut self) {
        self.stale = true;
        self.changed = true;
    }

    /// A turn starts: it may switch to the key once.
    pub fn turn_started(&mut self) {
        self.switched_in_turn = false;
    }

    /// The credential a process started now should use: the plan when
    /// there is a token and it is not used up (or there is no key to go on
    /// with), else the user's key.
    pub fn wanted(&self, now: DateTime<Utc>, forwarder: SocketAddr) -> Credential {
        let answer = self.answer.as_ref();
        let key = Credential::Key { forwarder };
        let refused = |a: &&ClaudePlanGetResult| a.connected_at.is_some() && a.connected_at == self.refused;
        let Some(token) = answer.filter(|a| !refused(a)).and_then(|a| a.token.clone()) else {
            return key;
        };
        let user_key = answer.is_some_and(|a| a.user_key);
        // A plan used up is still used when there is no key to go on with:
        // Claude Code then says when it resets.
        if self.resets_at().is_none_or(|r| r <= now) || !user_key {
            Credential::Plan(token)
        } else {
            key
        }
    }

    /// The process was started on `credential`.
    pub fn started(&mut self, credential: Credential) {
        self.connected_at = match credential {
            Credential::Plan(_) => self.answer.as_ref().and_then(|a| a.connected_at),
            Credential::Key { .. } => None,
        };
        self.started = Some(credential);
        self.limited_in_run = false;
        self.refused_in_run = false;
    }

    /// The mode the running process uses.
    pub fn mode(&self) -> Option<Mode> {
        self.started.as_ref().map(|c| match c {
            Credential::Plan(_) => Mode::Plan,
            Credential::Key { .. } => Mode::Key,
        })
    }

    /// Before a run starts on an idle process.
    pub fn before_run(&self, now: DateTime<Utc>, forwarder: SocketAddr, fresh: bool) -> BeforeRun {
        let differs = Some(self.wanted(now, forwarder)) != self.started;
        if !fresh && (self.stale || differs) {
            return BeforeRun::Ask;
        }
        if differs {
            BeforeRun::Restart
        } else {
            BeforeRun::Go
        }
    }

    /// A report about the running process's plan; none when the answer
    /// it started from had no `connected_at`.
    fn report(
        &self,
        status: ClaudePlanReportStatus,
        resets_at: Option<DateTime<Utc>>,
    ) -> Option<ClaudePlanReportParams> {
        Some(ClaudePlanReportParams {
            status,
            resets_at,
            connected_at: self.connected_at?,
        })
    }

    /// The run ended on the plan's limit, with Claude Code's reset if it
    /// gave one. The plan is taken as used up until that reset, or for
    /// [`ASSUMED_RESET`] when it is absent or past; the report to send, the
    /// first time in a run, says so.
    pub fn on_limited(
        &mut self,
        resets_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Option<ClaudePlanReportParams> {
        if self.mode() != Some(Mode::Plan) || self.limited_in_run {
            return None;
        }
        self.limited_in_run = true;
        self.bad_known = true;
        self.told_reset = resets_at.filter(|r| *r > now);
        let until = self.told_reset.unwrap_or(now + ASSUMED_RESET);
        self.used_up_until = Some(until.max(self.used_up_until.unwrap_or(until)));
        self.report(ClaudePlanReportStatus::Limited, Some(until))
    }

    /// Anthropic refused the plan's token. The report to send, once.
    pub fn on_auth_failed(&mut self) -> Option<ClaudePlanReportParams> {
        if self.mode() != Some(Mode::Plan) || self.refused_in_run {
            return None;
        }
        self.refused_in_run = true;
        self.refused = self.connected_at;
        self.bad_known = true;
        self.stale = true;
        self.report(ClaudePlanReportStatus::Refused, None)
    }

    /// The run ended (Claude Code is idle). What the turn does, and an
    /// `ok` to report when a run on the plan worked after a bad report.
    pub fn on_run_end(&mut self, aborted: bool, failed: bool) -> (RunEnd, Option<ClaudePlanReportParams>) {
        let limited = std::mem::take(&mut self.limited_in_run);
        let refused = std::mem::take(&mut self.refused_in_run);
        if refused {
            if !aborted && self.may_switch() {
                return (RunEnd::SwitchToKey(Why::Refused), None);
            }
            let error = ErrorInfo::new(
                codes::MODEL_ACCOUNT_MISSING,
                "Anthropic refused the Claude plan's token; connect the plan again in Settings, under Claude",
            );
            return (RunEnd::Finish(Some(error)), None);
        }
        if limited {
            if aborted {
                return (RunEnd::Finish(None), None);
            }
            if self.may_switch() {
                return (RunEnd::SwitchToKey(Why::Limited), None);
            }
            let told = self
                .answer
                .as_ref()
                .and_then(|a| a.resets_at)
                .max(self.told_reset);
            return (RunEnd::Finish(Some(usage_limit(told))), None);
        }
        if self.mode() == Some(Mode::Plan) && !failed && !aborted && self.bad_known {
            self.bad_known = false;
            self.used_up_until = None;
            self.told_reset = None;
            if let Some(answer) = self.answer.as_mut() {
                answer.resets_at = None;
            }
            return (
                RunEnd::Finish(None),
                self.report(ClaudePlanReportStatus::Ok, None),
            );
        }
        (RunEnd::Finish(None), None)
    }

    /// Whether the turn may leave the plan for the key, which it then
    /// does: once a turn, so that a key that cannot go on either ends it.
    fn may_switch(&mut self) -> bool {
        let may = self.answer.as_ref().is_some_and(|a| a.user_key) && !self.switched_in_turn;
        self.switched_in_turn |= may;
        may
    }

    /// When the plan resets, as last known: the control plane's or this
    /// daemon's, whichever is later.
    pub fn resets_at(&self) -> Option<DateTime<Utc>> {
        self.answer
            .as_ref()
            .and_then(|a| a.resets_at)
            .max(self.used_up_until)
    }
}

/// `usage_limit`, naming when the plan resets.
pub fn usage_limit(resets_at: Option<DateTime<Utc>>) -> ErrorInfo {
    let when = resets_at
        .map(|r| format!(" until {}", r.format("%Y-%m-%d %H:%M UTC")))
        .unwrap_or_default();
    ErrorInfo::new(
        codes::USAGE_LIMIT,
        format!(
            "The Claude plan's usage limit is reached{when}. Connect an Anthropic API key of your own in \
             Settings, under Claude, to go on before then."
        ),
    )
}

#[cfg(test)]
mod tests;
