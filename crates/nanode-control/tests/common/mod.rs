//! Test support: a database per test, a JWKS server with a key made at run
//! time, a scripted sandbox provider, an in-memory GitHub, and socket
//! clients that speak the wire types.
//!
//! Tests need Postgres at `NANODE_TEST_DATABASE_URL` and skip (with a
//! message) when it is not set.

// Each test program uses a part of it.
#![allow(dead_code, unused_imports)]

pub mod apns;
mod app;
mod blobs;
mod capsules;
mod client;
mod daemon;
mod database;
mod github;
pub mod github_app;
mod log;
mod provider;
mod pushes;
mod sockets;
mod tokens;

use std::time::Duration;

use nanode_control::secrets::KEY_BYTES;
use serde_json::Value;

pub use app::{CRON_SECRET, TestApp, USER_ANTHROPIC_KEY, fast_tunables, fetch, sleepy};
pub use blobs::{Blob, begin_of, blob, manifest_of, write_capsule};
pub use capsules::{CapsuleScript, ScriptedCapsules, manifest};
pub use client::ClientConn;
pub use daemon::{DaemonConn, error_code, ev, hello, item, status, turn_completed, turn_started};
pub use database::{TestDb, events_of, notices, rows_holding};
pub use github::{DEFAULT_INSTALLATION, DEFAULT_REPO, MemGitHub, github_id, login_of};
pub use log::{CapturedLog, capture_log, capture_log_of};
pub use provider::{StubProvider, StubState};
pub use pushes::PushLog;
pub use sockets::{Frame, GOING_AWAY, Read};
pub use tokens::Jwks;

/// How long a test waits for something that should happen at once.
pub const WAIT: Duration = Duration::from_secs(10);

/// Wait until `check` holds, for at most [`WAIT`].
#[track_caller]
pub fn eventually(what: &str, check: impl AsyncFnMut() -> bool) -> impl Future<Output = ()> {
    nanode_fakes::wait::eventually(what, WAIT, check)
}

/// A key that seals stored secrets, new each time.
pub fn random_key() -> [u8; KEY_BYTES] {
    let mut key = [0u8; KEY_BYTES];
    aws_lc_rs::rand::fill(&mut key).unwrap();
    key
}

/// A fixture of `nanode-proto`.
pub fn fixture(path: &str) -> Value {
    let file = format!("{}/../nanode-proto/fixtures/{path}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(&file).expect("fixture")).expect("fixture json")
}
