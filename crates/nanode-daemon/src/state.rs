//! `$NANODE_HOME/state.json`: the daemon's input mark, which must survive
//! the daemon (events.md, guarantee 12; harness-pi.md, Inputs).
//!
//! The mark is the highest input `seq` such that every input at or below it
//! has been consumed or cancelled. Input seqs are event seqs, so they have
//! gaps; the daemon knows an input is the lowest unsettled one because the
//! control plane delivers inputs in `seq` order.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// What `state.json` holds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Persisted {
    /// The input mark.
    pub last_input_seq: i64,
    /// Settled inputs above the mark (an unsettled input lies below them).
    #[serde(default)]
    pub consumed_input_seqs: Vec<i64>,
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
        }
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

    /// Settles inputs and writes `state.json` durably before returning, so
    /// the event that records their fate is sent only after the save.
    pub fn settle(&mut self, seqs: &[i64]) -> std::io::Result<()> {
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
        self.save()
    }

    fn save(&self) -> std::io::Result<()> {
        let persisted = Persisted {
            last_input_seq: self.mark,
            consumed_input_seqs: self.settled_above.iter().copied().collect(),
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
        m.settle(&[9]).expect("save");
        assert_eq!(m.mark(), 0);
        let again = InputMark::load(home.path());
        assert_eq!((again.mark(), again.knows(9), again.knows(4)), (0, true, false));
        m.settle(&[4]).expect("save");
        assert_eq!(m.mark(), 9);
        m.settle(&[12]).expect("save");
        assert_eq!(m.mark(), 12);
        let again = InputMark::load(home.path());
        assert_eq!(again.mark(), 12);
        assert!(again.knows(11) && !again.knows(13));
    }
}
