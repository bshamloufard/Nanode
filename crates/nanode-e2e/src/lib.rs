//! The end-to-end harness: a whole Nanode system inside one test.
//!
//! [`System::start`] makes a fresh database, starts the fakes of Anthropic,
//! Supabase Auth, GitHub, S3 and Apple's push service, seeds `acme/web`
//! with one file, gives local machines a price, starts the
//! control plane on port 0 with the local provider (the real `nanoded`,
//! the real Pi from `harness/node_modules`, the extension from
//! `extensions/nanode`) and signs a user in with the real `nanode` binary.
//! Clients reach the control plane through a relay
//! ([`System::cut_client_connections`]). Everything is torn down when the
//! [`System`] is stopped or dropped, also when the test panics.
//!
//! Tests built on this are fake-only: every vendor is a fake. They need
//! `NANODE_TEST_DATABASE_URL` and `harness/node_modules`, and skip with a
//! message when either is missing.

pub mod bins;
pub mod db;
pub mod events;
pub mod git;
pub mod nanode;
pub mod procs;
pub mod relay;
pub mod screen;
pub mod socket;
pub mod system;
pub mod turns;

pub use git::RepoState;
pub use nanode::{Device, Output, Records, Running, files_containing};
pub use socket::Socket;
pub use system::{
    AgentUser, BUNDLE_ID, DEFAULT_BRANCH, LOCAL_MACHINE_MICROS_PER_SEC, Options, REPO_NAME, REPO_OWNER,
    SEED_FILE, SEED_TEXT, StartError, StoredEvent, System, TestUser, ThreadRow, captured_log, http_client,
};
