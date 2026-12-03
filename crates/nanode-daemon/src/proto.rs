//! The few daemon-protocol messages the connection half needs
//! (`docs/contracts/daemon-protocol.md`, Handshake and `status`).
//!
//! Phase 1 replaces this module with `crates/nanode-proto`, which was being
//! written in parallel when this was.

use serde::{Deserialize, Serialize};

/// Protocol version spoken here.
pub const PROTOCOL: u32 = 1;

/// How this daemon process came to send its `hello`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Start {
    /// New machine: first connect, no session-token file.
    Fresh,
    /// The same process reconnecting.
    Resumed,
    /// A new process in a machine that already served the thread (a
    /// session-token file was there).
    Restarted,
}

/// First message on every connection.
#[derive(Debug, Clone, Serialize)]
pub struct Hello {
    pub t: &'static str,
    pub protocol: u32,
    pub daemon_version: &'static str,
    pub boot_id: String,
    // `harness` is omitted: this cut runs no harness.
    pub start: Start,
    pub last_input_seq: u64,
    pub next_event_n: u64,
    pub open_approvals: Vec<String>,
    pub capabilities: Vec<String>,
}

impl Hello {
    pub fn new(boot_id: String, start: Start) -> Self {
        Self {
            t: "hello",
            protocol: PROTOCOL,
            daemon_version: env!("CARGO_PKG_VERSION"),
            boot_id,
            start,
            last_input_seq: 0,
            next_event_n: 1,
            open_approvals: Vec::new(),
            capabilities: Vec::new(),
        }
    }
}

/// The parts of `welcome` this cut acts on. Everything else is ignored.
#[derive(Deserialize)]
pub struct Welcome {
    pub session_token: String,
    #[serde(default)]
    pub thread_id: Option<String>,
}

impl std::fmt::Debug for Welcome {
    // The session token must not reach a log through `{:?}`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Welcome")
            .field("session_token", &"[redacted]")
            .field("thread_id", &self.thread_id)
            .finish()
    }
}

/// Just the type tag of an incoming text frame.
#[derive(Deserialize)]
pub struct Tag {
    pub t: String,
}

/// The daemon's state report. Sent after every `welcome` (confirming the
/// session token is saved) and at least every 30 seconds.
#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub t: &'static str,
    pub last_input_seq: u64,
    pub last_activity_at: chrono::DateTime<chrono::Utc>,
    pub terminals: Vec<serde_json::Value>,
    pub desktop: Option<serde_json::Value>,
    pub dirty: bool,
    /// No harness runs in this cut.
    pub harness: &'static str,
}

impl Status {
    pub fn new(last_activity_at: chrono::DateTime<chrono::Utc>) -> Self {
        Self {
            t: "status",
            last_input_seq: 0,
            last_activity_at,
            terminals: Vec::new(),
            desktop: None,
            dirty: false,
            harness: "unavailable",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_has_the_contract_shape() {
        let v = serde_json::to_value(Hello::new("b".into(), Start::Restarted)).expect("json");
        assert_eq!(v["t"], "hello");
        assert_eq!(v["protocol"], 1);
        assert_eq!(v["start"], "restarted");
        assert_eq!(v["next_event_n"], 1);
        assert!(v.get("turn_id").is_none());
    }

    #[test]
    fn welcome_ignores_what_it_does_not_need() {
        let w: Welcome = serde_json::from_str(
            r#"{"t":"welcome","protocol":1,"thread_id":"x","session_token":"nanode-dummy-s",
                "proxy_token":"p","git_token":"g","acked_event_n":0,"config":{}}"#,
        )
        .expect("welcome");
        assert_eq!(w.session_token, "nanode-dummy-s");
        assert!(!format!("{w:?}").contains("nanode-dummy-s"));
    }
}
