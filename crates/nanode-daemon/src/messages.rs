//! `hello` and `status`, built from `nanode-proto`'s types so the control
//! plane parses exactly what it gets (daemon-protocol.md, Handshake and
//! `status`), and the reading of incoming frames.

use chrono::{DateTime, Utc};
use nanode_proto::daemon::{
    Capability, ControlToDaemon, DaemonToControl, HarnessInfo, HarnessStatus, Hello, StartKind, Status,
    Welcome,
};
use nanode_proto::{DesktopInfo, TerminalInfo};
use uuid::Uuid;

/// Protocol version spoken here.
pub const PROTOCOL: u32 = 1;

/// What `hello` reports of the daemon's state; the core fills it in.
#[derive(Clone, Debug, Default)]
pub struct HelloState {
    /// The harness the thread's configuration names (`pi` until a
    /// `welcome` said), and its version.
    pub harness: nanode_proto::Harness,
    pub harness_version: String,
    pub last_input_seq: i64,
    pub next_event_n: i64,
    pub turn_id: Option<Uuid>,
    pub open_approvals: Vec<Uuid>,
    /// What this machine can do.
    pub capabilities: Vec<Capability>,
}

/// First message on every connection.
pub fn hello(boot_id: Uuid, start: StartKind, state: HelloState) -> DaemonToControl {
    DaemonToControl::Hello(Hello {
        protocol: PROTOCOL,
        daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
        boot_id,
        harness: HarnessInfo {
            name: state.harness.as_str().to_owned(),
            version: state.harness_version,
        },
        start,
        last_input_seq: state.last_input_seq,
        next_event_n: state.next_event_n,
        turn_id: state.turn_id,
        open_approvals: state.open_approvals,
        capabilities: state.capabilities,
    })
}

/// The daemon's state report.
#[allow(clippy::too_many_arguments)]
pub fn status(
    turn_id: Option<Uuid>,
    last_input_seq: i64,
    last_activity_at: DateTime<Utc>,
    harness: HarnessStatus,
    dirty: bool,
    desktop: DesktopInfo,
    terminals: Vec<TerminalInfo>,
    tasks: Vec<nanode_proto::TaskInfo>,
) -> DaemonToControl {
    DaemonToControl::Status(Status {
        turn_id,
        last_input_seq,
        last_activity_at,
        terminals,
        tasks,
        desktop,
        dirty,
        harness,
    })
}

/// What an incoming text frame is.
pub enum Incoming {
    /// A `welcome` that parsed.
    Welcome(Box<Welcome>),
    /// A `welcome` that did not parse; the reason (never its content).
    BadWelcome(String),
    /// Any other message that parsed.
    Message(Box<ControlToDaemon>),
    /// A frame that did not parse, by its tag when it has one.
    Unreadable(Option<String>),
}

/// Reads one text frame from the control plane.
pub fn read(text: &str) -> Incoming {
    match serde_json::from_str::<ControlToDaemon>(text) {
        Ok(ControlToDaemon::Welcome(w)) => Incoming::Welcome(Box::new(w)),
        Ok(other) => Incoming::Message(Box::new(other)),
        Err(e) => {
            let tag = serde_json::from_str::<serde_json::Value>(text)
                .ok()
                .and_then(|v| v.get("t").and_then(|t| t.as_str()).map(str::to_owned));
            match tag.as_deref() {
                // serde_json's message names a position, never content.
                Some("welcome") => Incoming::BadWelcome(e.to_string()),
                _ => Incoming::Unreadable(tag),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanode_proto::ControlHolder;

    #[test]
    fn hello_and_status_read_back_as_nanode_proto_and_hold_no_null() {
        // Timestamps travel with millisecond precision.
        let at = DateTime::from_timestamp_millis(1_796_000_000_123).expect("time");
        let state = HelloState {
            harness: nanode_proto::Harness::Pi,
            harness_version: "1.7.0".into(),
            last_input_seq: 7,
            next_event_n: 3,
            turn_id: None,
            open_approvals: vec![],
            capabilities: vec![Capability::Desktop],
        };
        let desktop = |running, control| DesktopInfo { running, control };
        for msg in [
            hello(Uuid::new_v4(), StartKind::Restarted, state.clone()),
            status(
                None,
                7,
                at,
                HarnessStatus::Running,
                true,
                desktop(true, ControlHolder::User),
                vec![TerminalInfo {
                    terminal_id: "u1".into(),
                    title: "Terminal 1".into(),
                    owner: nanode_proto::TerminalOwner::User,
                    cols: 80,
                    rows: 24,
                }],
                vec![nanode_proto::TaskInfo {
                    task_id: "t-abcdef".into(),
                    title: "cargo test".into(),
                    command: "cargo test".into(),
                    state: nanode_proto::TaskState::Exited,
                    exit_code: Some(0),
                    notify: true,
                    started_at: at,
                    ended_at: Some(at),
                    output_bytes: 12,
                }],
            ),
        ] {
            let text = serde_json::to_string(&msg).expect("json");
            assert!(!text.contains("null"), "{text}");
            let back: DaemonToControl = serde_json::from_str(&text).expect("parses");
            assert_eq!(back, msg);
        }
        let v = serde_json::to_value(hello(Uuid::nil(), StartKind::Fresh, state)).expect("json");
        assert_eq!(v["t"], "hello");
        assert_eq!(v["start"], "fresh");
        assert_eq!(v["last_input_seq"], 7);
        assert_eq!(v["capabilities"], serde_json::json!(["desktop"]));
        assert_eq!(
            v["harness"],
            serde_json::json!({"name": "pi", "version": "1.7.0"})
        );
        let v = serde_json::to_value(status(
            None,
            0,
            Utc::now(),
            HarnessStatus::Unavailable,
            false,
            desktop(false, ControlHolder::Agent),
            Vec::new(),
            Vec::new(),
        ))
        .expect("json");
        assert_eq!(v["dirty"], false);
        assert_eq!(v["terminals"], serde_json::json!([]));
        assert!(v.get("tasks").is_none(), "an empty list is left out");
        assert_eq!(v["harness"], "unavailable");
        assert_eq!(
            v["desktop"],
            serde_json::json!({"running": false, "control": "agent"})
        );
    }

    #[test]
    fn a_welcome_is_read_and_its_token_stays_out_of_debug() {
        let text = r#"{"t":"welcome","protocol":1,"thread_id":"6f1c9a52-8e0b-4c39-9a41-0d4b0c7f2a10",
            "session_token":"nanode-dummy-s","proxy_token":"nanode-dummy-p","git_token":"nanode-dummy-g",
            "acked_event_n":0,"resolved_approvals":[],
            "config":{"model":"m","limits":{},"git_user":{"name":"n","email":"e"},"git_proxy_url":"http://x/"}}"#;
        let Incoming::Welcome(w) = read(text) else {
            panic!("not read as a welcome")
        };
        assert_eq!(w.session_token.expose(), "nanode-dummy-s");
        assert!(!format!("{w:?}").contains("nanode-dummy"));
        assert!(matches!(
            read(r#"{"t":"welcome","protocol":1}"#),
            Incoming::BadWelcome(_)
        ));
        assert!(matches!(read(r#"{"t":"event.ack","n":3}"#), Incoming::Message(m) if m.tag() == "event.ack"));
        assert!(matches!(read("not json"), Incoming::Unreadable(None)));
    }
}
