//! The caller's own terminal: changing its settings for a while, and
//! reading a line it does not show.
//!
//! Settings are changed with `stty`, as a shell script would: the crate
//! forbids `unsafe`, and it happens a few times in a run at most.

use std::io::{BufRead as _, IsTerminal as _, Write as _};
use std::process::Command;

use anyhow::{Context as _, bail};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;

/// Runs `stty` on the controlling terminal and returns what it printed.
fn stty(args: &[&str]) -> anyhow::Result<String> {
    let tty = std::fs::File::open("/dev/tty").context("opening /dev/tty")?;
    let out = Command::new("stty")
        .args(args)
        .stdin(tty)
        .output()
        .context("running stty")?;
    if !out.status.success() {
        bail!("stty {} failed", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The controlling terminal's `(cols, rows)`.
pub fn size() -> Option<(u16, u16)> {
    let size = stty(&["size"]).ok()?;
    let (rows, cols) = size.split_once(' ')?;
    Some((cols.trim().parse().ok()?, rows.trim().parse().ok()?))
}

/// The controlling terminal with changed settings, until this is dropped.
///
/// A signal that ends the process runs no destructor, so from the first
/// change on, one that asks the process to end puts the settings back and
/// then ends it, with the status a shell gives for that signal.
#[derive(Debug)]
pub struct Changed {
    saved: String,
}

impl Changed {
    /// Raw mode without echo: every key is read as typed.
    pub fn raw() -> anyhow::Result<Self> {
        Self::with(&["raw", "-echo"])
    }

    /// What is typed is not shown.
    pub fn without_echo() -> anyhow::Result<Self> {
        Self::with(&["-echo"])
    }

    /// Needs a tokio runtime, whose workers watch for the signals.
    fn with(settings: &[&str]) -> anyhow::Result<Self> {
        let saved = stty(&["-g"])?;
        // Watched before anything changes, so no signal finds the terminal
        // changed and nobody to put it back.
        for kind in [
            SignalKind::interrupt(),
            SignalKind::terminate(),
            SignalKind::hangup(),
        ] {
            let mut signals = signal(kind).context("watching for signals")?;
            let saved = saved.clone();
            // For the rest of the run, not only until the settings are
            // back: once watched, a signal no longer ends the process.
            tokio::spawn(async move {
                signals.recv().await;
                let _ = stty(&[&saved]);
                std::process::exit(128 + kind.as_raw_value());
            });
        }
        let changed = Self { saved };
        stty(settings)?;
        Ok(changed)
    }
}

impl Drop for Changed {
    fn drop(&mut self) {
        let _ = stty(&[&self.saved]);
    }
}

/// Asks on standard error and reads one line, without echo when standard
/// input is a terminal.
pub async fn prompt_hidden(prompt: &str) -> anyhow::Result<String> {
    let hidden = if std::io::stdin().is_terminal() {
        // A terminal that cannot be changed is still asked.
        Some(Changed::without_echo().ok())
    } else {
        None
    };
    eprint!("{prompt}");
    let _ = std::io::stderr().flush();
    // On a thread of its own: a blocking read must hold up neither the
    // runtime, which waits for the signals, nor its end.
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let mut answer = String::new();
        let read = std::io::stdin().lock().read_line(&mut answer);
        let _ = tx.send(read.map(|_| answer));
    });
    let read = rx.await.context("reading standard input")?;
    if let Some(changed) = hidden {
        drop(changed);
        eprintln!();
    }
    let answer = read.context("reading standard input")?;
    Ok(answer.trim_end_matches(['\r', '\n']).to_owned())
}
