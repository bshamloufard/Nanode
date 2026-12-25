//! What the service logs, kept for a test to look through.

use std::sync::{Arc, Mutex};

/// Everything the service logged, at every level, in this test binary.
#[derive(Clone)]
pub struct CapturedLog(Arc<Mutex<Vec<u8>>>);

impl CapturedLog {
    /// All of it so far.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }

    /// Whether `needle` appears anywhere in what was logged.
    pub fn contains(&self, needle: &str) -> bool {
        let bytes = self.0.lock().unwrap();
        String::from_utf8_lossy(&bytes).contains(needle)
    }

    /// How many logged lines hold every one of `needles`.
    pub fn lines_with(&self, needles: &[&str]) -> usize {
        let bytes = self.0.lock().unwrap();
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|l| needles.iter().all(|n| l.contains(n)))
            .count()
    }
}

struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Capture the log of this test binary from now on: everything this crate
/// logs. The WebSocket library's own frame tracing is left out (it is off in
/// any deployment).
pub fn capture_log() -> CapturedLog {
    capture_log_of("debug,tungstenite=info,tokio_tungstenite=info,nanode_control=trace")
}

/// [`capture_log`] with the filter `directives`; the first capture of a test
/// binary sets it. Global: a subscriber scoped to one test's thread misses
/// events when tests run in parallel (the callsite interest cache is shared).
pub fn capture_log_of(directives: &str) -> CapturedLog {
    static LOG: std::sync::OnceLock<CapturedLog> = std::sync::OnceLock::new();
    LOG.get_or_init(|| {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let writer = buf.clone();
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new(directives))
            .with_ansi(false)
            .with_writer(move || LogWriter(writer.clone()))
            .try_init();
        CapturedLog(buf)
    })
    .clone()
}
