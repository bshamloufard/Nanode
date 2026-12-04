//! The end-to-end harness: a whole Nanode system inside one test.
//!
//! [`System::start`] makes a fresh database, starts the fakes of Anthropic,
//! Supabase Auth, GitHub and S3, seeds `acme/web` with one file, starts the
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
pub mod git;
pub mod nanode;
pub mod relay;
pub mod system;

pub use git::RepoState;
pub use nanode::{Device, Output, Records, Running, files_containing};
pub use system::{
    AgentUser, DEFAULT_BRANCH, Options, REPO_NAME, REPO_OWNER, SEED_FILE, SEED_TEXT, StartError, StoredEvent,
    System, TestUser, ThreadRow,
};
