//! The few Daytona v0 shapes the adapter reads and writes, and the
//! contract's state table. Unknown fields are ignored; fields the adapter
//! can live without are optional, so a small change on Daytona's side does
//! not break parsing.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::SandboxState;

/// `Sandbox` and `SandboxListItem`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireSandbox {
    pub id: String,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub labels: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub recoverable: Option<bool>,
    #[serde(default)]
    pub error_reason: Option<String>,
    #[serde(default)]
    pub toolbox_proxy_url: Option<String>,
    /// The OS user the toolbox runs sessions as.
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub auto_stop_interval: Option<f64>,
    #[serde(default)]
    pub auto_pause_interval: Option<f64>,
    #[serde(default)]
    pub auto_archive_interval: Option<f64>,
    #[serde(default)]
    pub auto_delete_interval: Option<f64>,
}

impl WireSandbox {
    /// The state string, or `unknown` when Daytona sent none.
    pub fn state(&self) -> &str {
        self.state.as_deref().unwrap_or("unknown")
    }

    /// The contract's mapping, or `None` when the sandbox is destroyed.
    pub fn mapped_state(&self) -> Option<SandboxState> {
        map_state(self.state(), self.recoverable.unwrap_or(false))
    }

    /// `createdAt`, in either of the two formats Daytona's documents show.
    pub fn created_at(&self) -> Option<DateTime<Utc>> {
        parse_time(self.created_at.as_deref()?)
    }
}

/// The contract's Daytona state table. `None` means destroyed, which `get`
/// reports as `NotFound`.
pub fn map_state(state: &str, recoverable: bool) -> Option<SandboxState> {
    Some(match state {
        "creating" | "pulling_snapshot" | "pending_build" | "building_snapshot" | "starting"
        | "restoring" | "resuming" => SandboxState::Starting,
        "started" | "resizing" | "snapshotting" | "forking" => SandboxState::Running,
        "pausing" => SandboxState::Pausing,
        "paused" => SandboxState::Paused,
        "stopping" | "stopped" | "archiving" | "archived" => SandboxState::Stopped,
        "destroying" => SandboxState::Destroying,
        "destroyed" => return None,
        "error" | "build_failed" => SandboxState::Error { recoverable },
        _ => SandboxState::Unknown,
    })
}

/// Whether Daytona is moving the sandbox between states, so that a
/// lifecycle call now would be answered 409.
pub fn is_transitional(state: &str) -> bool {
    matches!(
        state,
        "creating"
            | "pulling_snapshot"
            | "pending_build"
            | "building_snapshot"
            | "starting"
            | "restoring"
            | "resuming"
            | "stopping"
            | "pausing"
            | "archiving"
            | "destroying"
            | "resizing"
            | "snapshotting"
            | "forking"
    )
}

/// Daytona's documents show RFC 3339 and also `2024-10-01 12:00:00+00:00`.
pub fn parse_time(s: &str) -> Option<DateTime<Utc>> {
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Some(t.with_timezone(&Utc));
    }
    DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f%:z")
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// `CreateSandbox`, only the fields Nanode sets.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSandbox<'a> {
    pub name: &'a str,
    pub snapshot: &'a str,
    pub user: &'a str,
    pub labels: &'a BTreeMap<String, String>,
    pub public: bool,
    pub auto_stop_interval: i64,
    /// VM only; never sent for a container (decision 0021).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_pause_interval: Option<i64>,
    /// Container only (Daytona does not archive a VM); never sent for a VM.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_archive_interval: Option<i64>,
    pub auto_delete_interval: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<&'a str>,
}

/// `ListSandboxesResponse`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListPage {
    #[serde(default)]
    pub items: Vec<WireSandbox>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// `SnapshotDto`, the fields `verify()` reads.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireSnapshot {
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub sandbox_class: Option<String>,
    #[serde(default)]
    pub cpu: Option<f64>,
    #[serde(default)]
    pub mem: Option<f64>,
    #[serde(default)]
    pub disk: Option<f64>,
}

/// `SignedPortPreviewUrl`.
#[derive(Debug, Deserialize)]
pub struct SignedPreview {
    pub url: String,
    pub token: String,
}

/// Toolbox `ExecuteRequest`.
#[derive(Debug, Serialize)]
pub struct ExecuteRequest<'a> {
    pub command: &'a str,
    pub timeout: u64,
}

/// Toolbox `ExecuteResponse`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteResponse {
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub result: String,
}

/// Toolbox `Session`.
#[derive(Debug, Deserialize)]
pub struct Session {
    #[serde(default)]
    pub commands: Option<Vec<SessionCommand>>,
}

/// Toolbox `Command`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCommand {
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
}

/// Toolbox `SessionExecuteRequest`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionExecuteRequest<'a> {
    pub command: &'a str,
    pub run_async: bool,
}

/// Error bodies of both APIs carry `message`; nothing else is relied on.
#[derive(Debug, Deserialize)]
pub struct ErrorBody {
    #[serde(default)]
    pub message: Option<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every row of the contract's state table, and every value of the live
    /// `SandboxState` enum.
    #[test]
    fn state_table() {
        use SandboxState::*;
        let rows: &[(&str, Option<SandboxState>)] = &[
            ("creating", Some(Starting)),
            ("pulling_snapshot", Some(Starting)),
            ("pending_build", Some(Starting)),
            ("building_snapshot", Some(Starting)),
            ("starting", Some(Starting)),
            ("restoring", Some(Starting)),
            ("resuming", Some(Starting)),
            ("started", Some(Running)),
            ("resizing", Some(Running)),
            ("snapshotting", Some(Running)),
            ("forking", Some(Running)),
            ("pausing", Some(Pausing)),
            ("paused", Some(Paused)),
            ("stopping", Some(Stopped)),
            ("stopped", Some(Stopped)),
            ("archiving", Some(Stopped)),
            ("archived", Some(Stopped)),
            ("destroying", Some(Destroying)),
            ("destroyed", None),
            ("error", Some(Error { recoverable: true })),
            ("build_failed", Some(Error { recoverable: true })),
            ("unknown", Some(Unknown)),
            ("something_new", Some(Unknown)),
        ];
        for (state, want) in rows {
            assert_eq!(map_state(state, true), *want, "state {state}");
        }
        assert_eq!(map_state("error", false), Some(Error { recoverable: false }));
    }

    #[test]
    fn both_time_formats_parse() {
        assert!(parse_time("2026-12-03T10:00:00.000Z").is_some());
        assert!(parse_time("2024-10-01 12:00:00+00:00").is_some());
        assert!(parse_time("yesterday").is_none());
    }
}
