//! The run log, `<root>/.running.log`: when each machine may start running
//! and when it has stopped, in the order the changes happen, so a test can
//! check a limit on running machines from the provider's side. The parent
//! module says what each line means.

use std::io;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use chrono::{DateTime, Utc};

use super::{LocalProvider, io_fatal};
use crate::types::ProviderError;

/// The run log's file name under the provider's root (see the module
/// documentation). Hidden, so it is never taken for a machine.
pub const RUN_LOG: &str = ".running.log";

/// One line of the run log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunChange {
    /// When it was written.
    pub at: DateTime<Utc>,
    /// The machine's key.
    pub key: String,
    /// `true` (`up`): the machine may run from here on; `false` (`down`):
    /// none of its processes runs any more.
    pub running: bool,
}

/// The run log of the provider over `root`, in the order it was written;
/// empty when no machine was ever made there.
pub fn read_run_log(root: &Path) -> io::Result<Vec<RunChange>> {
    let text = match std::fs::read_to_string(root.join(RUN_LOG)) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    text.lines()
        .map(|line| {
            let bad = || io::Error::new(io::ErrorKind::InvalidData, format!("bad run log line {line:?}"));
            let mut parts = line.splitn(3, ' ');
            let (Some(at), Some(change), Some(key)) = (parts.next(), parts.next(), parts.next()) else {
                return Err(bad());
            };
            let at = DateTime::parse_from_rfc3339(at)
                .map_err(|_| bad())?
                .with_timezone(&Utc);
            let running = match change {
                "up" => true,
                "down" => false,
                _ => return Err(bad()),
            };
            Ok(RunChange {
                at,
                key: key.to_owned(),
                running,
            })
        })
        .collect()
}

/// The most machines `log` shows running at once. A repeated `up` or
/// `down` of one machine changes nothing.
pub fn most_running(log: &[RunChange]) -> usize {
    let mut running = std::collections::BTreeSet::new();
    let mut most = 0;
    for change in log {
        if change.running {
            running.insert(change.key.as_str());
        } else {
            running.remove(change.key.as_str());
        }
        most = most.max(running.len());
    }
    most
}

impl LocalProvider {
    /// Appends a line to the run log: one `write` to a file opened for
    /// appending, so concurrent lines never interleave.
    pub(super) async fn record_run(&self, key: &str, running: bool) -> Result<(), ProviderError> {
        let line = format!(
            "{} {} {key}\n",
            Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
            if running { "up" } else { "down" }
        );
        let path = self.config.root.join(RUN_LOG);
        tokio::task::spawn_blocking(move || {
            use std::io::Write as _;
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(&path)?
                .write_all(line.as_bytes())
        })
        .await
        .map_err(|e| ProviderError::fatal(format!("writing the run log: {e}")))?
        .map_err(|e| io_fatal("writing the run log", e))
    }
}
