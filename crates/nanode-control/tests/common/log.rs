//! What the service logs, kept for a test to look through.

use std::sync::{Arc, Mutex};

/// Everything the service logged, at every level, in this test binary.
#[derive(Clone)]
pub struct CapturedLog(Arc<Mutex<Vec<u8>>>);

impl CapturedLog {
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

/// Capture the log of this test binary from now on (installed once).
pub fn capture_log() -> CapturedLog {
    static LOG: std::sync::OnceLock<CapturedLog> = std::sync::OnceLock::new();
    LOG.get_or_init(|| {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let writer = buf.clone();
        // Everything this crate logs; the WebSocket library's own frame
        // tracing is left out (it is off in any deployment).
        let filter = tracing_subscriber::EnvFilter::new(
            "debug,tungstenite=info,tokio_tungstenite=info,nanode_control=trace",
        );
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(move || LogWriter(writer.clone()))
            .try_init();
        CapturedLog(buf)
    })
    .clone()
}
