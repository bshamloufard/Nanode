//! What the core knows of its harness: the process that runs, whether one may
//! start, the model it runs on, and how often it died of late.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use nanode_proto::daemon::HarnessStatus;
use tokio::sync::mpsc;

use crate::harness::{Launch, Output, Process, Running};
use crate::users::Runner;

pub(super) struct Harness {
    /// Pi, or Claude Code behind its translator; `None` while none runs.
    pub(super) running: Option<Running>,
    /// `get_state` was answered.
    pub(super) ready: bool,
    /// What `status` says of it.
    pub(super) status: HarnessStatus,
    /// The model it runs on, and is started on. The thread's model
    /// (`config.model`) can move away from it; the harness is then given
    /// that one between runs (harness-pi.md, Changing model).
    pub(super) model: Option<String>,
    /// A model Pi refused: not asked for again.
    pub(super) refused_model: Option<String>,
    /// When one that died is started again.
    pub(super) restart_at: Option<Instant>,
    /// Counts the processes: what an earlier one still says is dropped.
    generation: u64,
    blocked: bool,
    /// When it died, within the last while that counts.
    crashes: VecDeque<Instant>,
    output: mpsc::Sender<(u64, Output)>,
}

impl Harness {
    /// No harness yet; its processes will say what they say on `output`.
    pub(super) fn new(output: mpsc::Sender<(u64, Output)>) -> Self {
        Self {
            running: None,
            ready: false,
            status: HarnessStatus::Restarting,
            model: None,
            refused_model: None,
            restart_at: None,
            generation: 0,
            blocked: false,
            crashes: VecDeque::new(),
            output,
        }
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    /// Starts the next process.
    pub(super) fn spawn(&mut self, runner: &Runner, launch: &Launch) -> anyhow::Result<Process> {
        self.generation += 1;
        Process::spawn(runner, launch, self.generation, self.output.clone())
    }

    /// None may start from now on: it cannot, or it must not.
    pub(super) fn block(&mut self) {
        self.blocked = true;
        self.status = HarnessStatus::Unavailable;
        self.restart_at = None;
    }

    pub(super) fn is_blocked(&self) -> bool {
        self.blocked
    }

    /// It died at `now`. How often it did within `window`.
    pub(super) fn died(&mut self, now: Instant, window: Duration) -> usize {
        self.crashes.push_back(now);
        while self
            .crashes
            .front()
            .is_some_and(|t| now.duration_since(*t) > window)
        {
            self.crashes.pop_front();
        }
        self.crashes.len()
    }

    #[cfg(test)]
    pub(super) fn output(&self) -> mpsc::Sender<(u64, Output)> {
        self.output.clone()
    }
}
