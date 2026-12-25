//! The references of the last snapshot, by which the agent names an element.

use std::collections::HashMap;

use nanode_proto::ErrorInfo;

use super::outline::Target;
use super::{code, error};

/// The references handed out. They are numbered on from one snapshot to the
/// next and never used twice, so an old one is told from one that never was.
pub(super) struct References {
    /// The next number.
    next: u64,
    /// Numbers below this are from an older snapshot.
    first: u64,
    targets: HashMap<u64, Target>,
}

impl Default for References {
    fn default() -> Self {
        Self {
            next: 1,
            first: 1,
            targets: HashMap::new(),
        }
    }
}

impl References {
    /// The number the next snapshot's references start at.
    pub(super) fn next(&self) -> u64 {
        self.next
    }

    /// Takes the references of a new snapshot, numbered from
    /// [`References::next`] on. All earlier ones are stale.
    pub(super) fn renew(&mut self, targets: Vec<Target>) {
        self.first = self.next;
        self.next += targets.len() as u64;
        self.targets = targets.into_iter().map(|t| (t.number, t)).collect();
    }

    /// Makes every reference stale: the page they were on is gone.
    pub(super) fn forget(&mut self) {
        self.renew(Vec::new());
    }

    /// The element `reference` names, written `e12`, `ref=e12` or
    /// `[ref=e12]`.
    pub(super) fn get(&self, reference: &str) -> Result<Target, ErrorInfo> {
        let digits = reference
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim_start_matches("ref=")
            .trim_start_matches('e');
        let Ok(number) = digits.parse::<u64>() else {
            return Err(error(
                code::INVALID_REQUEST,
                format!("{reference:?} is not a reference; use one such as e12 from browser_snapshot"),
            ));
        };
        if let Some(target) = self.targets.get(&number) {
            return Ok(target.clone());
        }
        let why = if number < self.first {
            format!(
                "e{number} is from an older snapshot or an earlier page; take a new browser_snapshot and use \
                 its references"
            )
        } else {
            format!("there is no e{number} in the last snapshot; take a browser_snapshot first")
        };
        Err(error(code::STALE_REFERENCE, why))
    }
}
