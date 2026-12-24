//! What this test process logs: printed as `RUST_LOG` asks, and kept, so a
//! test can check that nothing secret was logged.

use std::sync::{Mutex, Once};

/// Every log record of this test process (the control plane's, the
/// harness's) at `info` and above, and `debug` for Nanode's own crates,
/// whatever `RUST_LOG` prints: a test reads it with [`captured_log`].
static CAPTURED_LOG: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// What the log capture keeps.
const CAPTURE_FILTER: &str = "info,nanode_control=debug,nanode_sandbox=debug,nanode_e2e=debug";

/// The log this test process wrote so far, of every system it started
/// (see [`CAPTURED_LOG`]).
pub fn captured_log() -> Vec<u8> {
    CAPTURED_LOG
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Appends what it is given to [`CAPTURED_LOG`].
struct CaptureWriter;

impl std::io::Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        CAPTURED_LOG
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) fn init_tracing() {
    use tracing_subscriber::Layer as _;
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;

    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let filter = tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
        let printed = tracing_subscriber::fmt::layer()
            .with_test_writer()
            .with_filter(filter);
        let captured = tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(|| CaptureWriter)
            .with_filter(tracing_subscriber::EnvFilter::new(CAPTURE_FILTER));
        let _ = tracing_subscriber::registry()
            .with(printed)
            .with(captured)
            .try_init();
    });
}
