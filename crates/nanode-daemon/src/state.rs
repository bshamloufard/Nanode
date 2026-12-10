//! `$NANODE_HOME/state.json`: the daemon's input mark, which must survive
//! the daemon (events.md, guarantee 12; harness-pi.md, Inputs), and the
//! fates of the inputs the mark passed whose events the control plane has
//! not yet acknowledged.
//!
//! The mark is the highest input `seq` such that every input at or below it
//! has been consumed or cancelled. Input seqs are event seqs, so they have
//! gaps; the daemon knows an input is the lowest unsettled one because the
//! control plane delivers inputs in `seq` order.
//!
//! Once the mark passes an input, the control plane does not send it again,
//! so its fate must not be lost with the daemon's memory: each fate is
//! written in the same atomic write that moves the mark, and stays in the
//! file until the event that carries it is acknowledged. A daemon that
//! starts sends the fates it finds there again (without a turn).
//!
//! It also lists the background tasks running, as the capsule carries them
//! (`tasks.rs`): a daemon that finds one there that its registry does not
//! know reports it lost.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use nanode_proto::CancelReason;
use nanode_proto::capsule::RunningTask;
use serde::{Deserialize, Serialize};

/// The most set-up steps kept, and their most bytes in all.
pub const MAX_STEPS: usize = 256;
pub const MAX_STEP_BYTES: usize = 256 * 1024;

/// What `state.json` holds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Persisted {
    /// The input mark.
    pub last_input_seq: i64,
    /// Settled inputs above the mark (an unsettled input lies below them).
    #[serde(default)]
    pub consumed_input_seqs: Vec<i64>,
    /// Fates whose events are not acknowledged yet.
    #[serde(default)]
    pub outcomes: Vec<Outcome>,
    /// Commands the agent recorded with `record_setup_step`, for the
    /// capsule's environment recipe.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setup_steps: Vec<String>,
    /// The capsule this home was restored from, so that a daemon that
    /// starts again does not restore it twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_n: Option<i64>,
    /// A restore started and not finished: set before the restore writes
    /// anything, cleared when it succeeds. A daemon that finds it set
    /// clears what that restore left before restoring again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restoring_n: Option<i64>,
    /// The background tasks running, scrubbed of secrets, for the capsule
    /// and for a daemon on another machine after a restore.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub running_tasks: Vec<RunningTask>,
}

/// An input's fate, as the event that carries it says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Outcome {
    /// `input.consumed` (or the input's place in `turn.started`).
    Consumed { input_seq: i64 },
    /// `input.cancelled`.
    Cancelled {
        input_seqs: Vec<i64>,
        reason: CancelReason,
    },
}

/// A fate kept until acknowledged, with the outbox tag of the event that
/// carries it (`None`: read from the file, not sent by this daemon yet).
#[derive(Clone, Debug)]
struct Kept {
    tag: Option<u64>,
    outcome: Outcome,
}

/// The inputs the daemon knows of and which of them are settled.
#[derive(Debug)]
pub struct InputMark {
    path: PathBuf,
    mark: i64,
    settled_above: BTreeSet<i64>,
    /// Inputs received and not yet settled. Not persisted: the control
    /// plane sends them again after a restart.
    open: BTreeSet<i64>,
    outcomes: Vec<Kept>,
    setup_steps: Vec<String>,
    restored_n: Option<i64>,
    restoring_n: Option<i64>,
    running_tasks: Vec<RunningTask>,
}

impl InputMark {
    /// Reads `state.json` under `home`; a missing or unreadable file starts
    /// at 0 (the control plane then sends every input again).
    pub fn load(home: &Path) -> Self {
        let path = home.join("state.json");
        let persisted = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<Persisted>(&bytes).unwrap_or_else(|e| {
                tracing::error!(error = %e, "state.json does not parse; starting from mark 0");
                Persisted::default()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Persisted::default(),
            Err(e) => {
                tracing::error!(error = %e, "cannot read state.json; starting from mark 0");
                Persisted::default()
            }
        };
        Self {
            path,
            mark: persisted.last_input_seq,
            settled_above: persisted.consumed_input_seqs.into_iter().collect(),
            open: BTreeSet::new(),
            outcomes: persisted
                .outcomes
                .into_iter()
                .map(|outcome| Kept { tag: None, outcome })
                .collect(),
            setup_steps: persisted.setup_steps,
            restored_n: persisted.restored_n,
            restoring_n: persisted.restoring_n,
            running_tasks: persisted.running_tasks,
        }
    }

    /// The background tasks running, as last recorded.
    pub fn running_tasks(&self) -> &[RunningTask] {
        &self.running_tasks
    }

    /// Records the background tasks running (written only on a change).
    pub fn set_running_tasks(&mut self, tasks: Vec<RunningTask>) -> std::io::Result<()> {
        if tasks == self.running_tasks {
            return Ok(());
        }
        self.running_tasks = tasks;
        self.save()
    }

    /// Settled inputs above the mark.
    pub fn consumed_above(&self) -> Vec<i64> {
        self.settled_above.iter().copied().collect()
    }

    /// The recorded setup steps, in order.
    pub fn setup_steps(&self) -> &[String] {
        &self.setup_steps
    }

    /// Appends a setup step (once: a command already recorded is not
    /// added again). Returns whether it was added.
    /// `None` when [`MAX_STEPS`] or [`MAX_STEP_BYTES`] would be passed:
    /// every manifest carries the steps, so they stay small.
    pub fn record_step(&mut self, command: &str) -> std::io::Result<Option<bool>> {
        if self.setup_steps.iter().any(|s| s == command) {
            return Ok(Some(false));
        }
        let bytes: usize = self.setup_steps.iter().map(String::len).sum();
        if self.setup_steps.len() >= MAX_STEPS || bytes + command.len() > MAX_STEP_BYTES {
            return Ok(None);
        }
        self.setup_steps.push(command.to_owned());
        self.save().map(|()| Some(true))
    }

    /// The capsule this home was restored from.
    pub fn restored_n(&self) -> Option<i64> {
        self.restored_n
    }

    /// A restore started and not finished, by this daemon or an earlier one.
    pub fn restoring_n(&self) -> Option<i64> {
        self.restoring_n
    }

    /// Records that the restore of capsule `n` starts, before it writes
    /// anything.
    pub fn begin_restore(&mut self, n: i64) -> std::io::Result<()> {
        self.restoring_n = Some(n);
        self.save()
    }

    /// Takes the marks, steps and running tasks of a restored capsule
    /// (capsule.md, Restoring step 4): inputs at or below `mark` and those
    /// in `consumed` are settled. The restore is over.
    pub fn restore(
        &mut self,
        n: i64,
        mark: i64,
        consumed: &[i64],
        steps: &[String],
        running_tasks: &[RunningTask],
    ) -> std::io::Result<()> {
        self.mark = mark;
        self.settled_above = consumed.iter().copied().filter(|s| *s > mark).collect();
        self.open.clear();
        self.outcomes.clear();
        self.setup_steps = steps.to_vec();
        self.running_tasks = running_tasks.to_vec();
        self.restored_n = Some(n);
        self.restoring_n = None;
        self.save()
    }

    /// The mark.
    pub fn mark(&self) -> i64 {
        self.mark
    }

    /// Whether `seq` is settled or already held.
    pub fn knows(&self, seq: i64) -> bool {
        seq <= self.mark || self.settled_above.contains(&seq) || self.open.contains(&seq)
    }

    /// Notes an input received and not settled.
    pub fn open(&mut self, seq: i64) {
        if !self.knows(seq) {
            self.open.insert(seq);
        }
    }

    /// Settles inputs and keeps `outcomes` (each with the tag of the event
    /// that carries it), in one durable write before returning, so the
    /// event is sent only after the save.
    pub fn settle(&mut self, seqs: &[i64], outcomes: Vec<(u64, Outcome)>) -> std::io::Result<()> {
        for &seq in seqs {
            self.open.remove(&seq);
            if seq > self.mark {
                self.settled_above.insert(seq);
            }
        }
        let lowest_open = self.open.first().copied().unwrap_or(i64::MAX);
        let movable: Vec<i64> = self.settled_above.range(..lowest_open).copied().collect();
        for seq in movable {
            self.settled_above.remove(&seq);
            self.mark = self.mark.max(seq);
        }
        self.outcomes
            .extend(outcomes.into_iter().map(|(tag, outcome)| Kept {
                tag: Some(tag),
                outcome,
            }));
        self.save()
    }

    /// The control plane took the events with these tags: their fates are
    /// forgotten (written only when one was kept).
    pub fn acknowledge(&mut self, tags: &[u64]) -> std::io::Result<()> {
        let before = self.outcomes.len();
        self.outcomes.retain(|k| k.tag.is_none_or(|t| !tags.contains(&t)));
        if self.outcomes.len() == before {
            return Ok(());
        }
        self.save()
    }

    /// The fates whose events are gone without an acknowledgement (dropped,
    /// or never sent by this daemon), to be sent again. Each is passed to
    /// `resent` with the tag of its new event.
    pub fn unsent(&self, gone: &[u64]) -> Vec<(usize, Outcome)> {
        self.outcomes
            .iter()
            .enumerate()
            .filter(|(_, k)| k.tag.is_none_or(|t| gone.contains(&t)))
            .map(|(i, k)| (i, k.outcome.clone()))
            .collect()
    }

    /// The fate at `index` (from [`Self::unsent`]) is carried by the event
    /// tagged `tag` now. Tags live in memory only, so nothing is written.
    pub fn resent(&mut self, index: usize, tag: u64) {
        if let Some(kept) = self.outcomes.get_mut(index) {
            kept.tag = Some(tag);
        }
    }

    /// The fates kept, for tests.
    #[cfg(test)]
    pub fn outcomes(&self) -> Vec<Outcome> {
        self.outcomes.iter().map(|k| k.outcome.clone()).collect()
    }

    fn save(&self) -> std::io::Result<()> {
        let persisted = Persisted {
            last_input_seq: self.mark,
            consumed_input_seqs: self.settled_above.iter().copied().collect(),
            outcomes: self.outcomes.iter().map(|k| k.outcome.clone()).collect(),
            setup_steps: self.setup_steps.clone(),
            restored_n: self.restored_n,
            restoring_n: self.restoring_n,
            running_tasks: self.running_tasks.clone(),
        };
        let bytes = serde_json::to_vec(&persisted).map_err(std::io::Error::other)?;
        crate::files::write_atomic(&self.path, &bytes, 0o600)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_waits_for_the_lowest_open_input_and_survives_a_reload() {
        let home = tempfile::tempdir().expect("tmp");
        let mut m = InputMark::load(home.path());
        assert_eq!(m.mark(), 0);
        m.open(4);
        m.open(9);
        m.open(12);
        // 9 is consumed first (a steered input overtook 4).
        m.settle(&[9], Vec::new()).expect("save");
        assert_eq!(m.mark(), 0);
        let again = InputMark::load(home.path());
        assert_eq!((again.mark(), again.knows(9), again.knows(4)), (0, true, false));
        m.settle(&[4], Vec::new()).expect("save");
        assert_eq!(m.mark(), 9);
        m.settle(&[12], Vec::new()).expect("save");
        assert_eq!(m.mark(), 12);
        let again = InputMark::load(home.path());
        assert_eq!(again.mark(), 12);
        assert!(again.knows(11) && !again.knows(13));
    }

    #[test]
    fn fates_are_kept_with_the_mark_until_acknowledged() {
        let home = tempfile::tempdir().expect("tmp");
        let mut m = InputMark::load(home.path());
        m.open(3);
        m.open(5);
        let cancelled = Outcome::Cancelled {
            input_seqs: vec![5],
            reason: CancelReason::User,
        };
        m.settle(&[3], vec![(10, Outcome::Consumed { input_seq: 3 })])
            .expect("save");
        m.settle(&[5], vec![(11, cancelled.clone())]).expect("save");

        // A daemon that starts now finds both, with the mark.
        let reloaded = InputMark::load(home.path());
        assert_eq!(reloaded.mark(), 5);
        assert_eq!(
            reloaded
                .unsent(&[])
                .into_iter()
                .map(|(_, o)| o)
                .collect::<Vec<_>>(),
            vec![Outcome::Consumed { input_seq: 3 }, cancelled.clone()]
        );

        // Event 10 was dropped: its fate goes out again as event 12.
        let again = m.unsent(&[10]);
        assert_eq!(again.len(), 1);
        m.resent(again[0].0, 12);
        m.acknowledge(&[10]).expect("save");
        assert_eq!(m.outcomes().len(), 2, "10 no longer carries a fate");
        m.acknowledge(&[11, 12]).expect("save");
        assert!(m.outcomes().is_empty());
        assert!(InputMark::load(home.path()).outcomes().is_empty());
    }

    #[test]
    fn steps_and_a_restore_are_saved() {
        let home = tempfile::tempdir().expect("tmp");
        let mut m = InputMark::load(home.path());
        assert_eq!(m.record_step("npm i -g pnpm").expect("save"), Some(true));
        assert_eq!(m.record_step("npm i -g pnpm").expect("save"), Some(false));
        m.begin_restore(7).expect("save");
        assert_eq!(InputMark::load(home.path()).restoring_n(), Some(7));
        let task = RunningTask {
            task_id: "t-aaaaaa".to_owned(),
            title: "Dev server".to_owned(),
            command: "npm run dev".to_owned(),
            notify: false,
            started_at: chrono::DateTime::from_timestamp_millis(1_765_000_000_123).expect("time"),
        };
        m.restore(7, 20, &[22, 3], &["make".to_owned()], std::slice::from_ref(&task))
            .expect("save");
        let again = InputMark::load(home.path());
        assert_eq!(again.mark(), 20);
        assert_eq!(again.consumed_above(), [22]);
        assert!(again.knows(22) && !again.knows(21));
        assert_eq!(again.setup_steps(), ["make"]);
        assert_eq!(again.restored_n(), Some(7));
        assert_eq!(again.restoring_n(), None, "the restore is over");
        assert_eq!(again.running_tasks(), [task]);
        m.set_running_tasks(Vec::new()).expect("save");
        assert!(InputMark::load(home.path()).running_tasks().is_empty());
    }

    #[test]
    fn a_state_from_before_running_tasks_reads_as_none() {
        let text = r#"{"last_input_seq":4,"consumed_input_seqs":[],"outcomes":[]}"#;
        let p: Persisted = serde_json::from_str(text).expect("parse");
        assert!(p.running_tasks.is_empty());
        assert!(!serde_json::to_string(&p).expect("json").contains("running_tasks"));
    }

    #[test]
    fn steps_stop_at_their_count_and_their_bytes() {
        let home = tempfile::tempdir().expect("tmp");
        let mut m = InputMark::load(home.path());
        for i in 0..MAX_STEPS {
            assert_eq!(m.record_step(&format!("step {i}")).expect("save"), Some(true));
        }
        assert_eq!(m.record_step("one more").expect("save"), None);
        assert_eq!(m.record_step("step 3").expect("save"), Some(false), "a known one");
        assert_eq!(m.setup_steps().len(), MAX_STEPS);

        let home = tempfile::tempdir().expect("tmp");
        let mut m = InputMark::load(home.path());
        let long = "x".repeat(4096);
        for i in 0..MAX_STEP_BYTES / 4100 {
            assert_eq!(m.record_step(&format!("{i:03}{long}")).expect("save"), Some(true));
        }
        assert_eq!(m.record_step(&format!("new{long}")).expect("save"), None);
    }

    #[test]
    fn an_unknown_cancel_reason_is_kept_as_read() {
        let text = r#"{"last_input_seq":2,"outcomes":[{"type":"cancelled","input_seqs":[2],"reason":"later_reason"}]}"#;
        let p: Persisted = serde_json::from_str(text).expect("parse");
        assert_eq!(
            p.outcomes,
            vec![Outcome::Cancelled {
                input_seqs: vec![2],
                reason: CancelReason::Unknown("later_reason".into())
            }]
        );
        assert!(
            serde_json::to_string(&p.outcomes[0])
                .expect("json")
                .contains("later_reason")
        );
    }
}
