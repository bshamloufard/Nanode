//! The wire contracts of Nanode (`docs/contracts/`) as Rust types.
//!
//! Every crate that speaks a contract depends on this one and defines no wire
//! type of its own. The iOS app is written against the same JSON, using the
//! files under `fixtures/` as test vectors. Where the Rust types and the
//! documents differ, the types and their tests win and the document is fixed
//! (contracts README).
//!
//! Conventions every type here follows:
//!
//! - Unknown JSON fields are ignored on read.
//! - Unknown message, op, event and method types read as an `Unknown` variant
//!   that keeps the tag and payload, so a value read and written back is
//!   unchanged.
//! - Every enumerated string reads a value this build does not know into an
//!   `Unknown(String)` variant that keeps it.
//! - An optional field with no value is omitted on write; `null` reads as
//!   absent. Required arrays are written even when empty.
//! - Tokens, secret values and signed URLs in typed fields are [`Secret`]s,
//!   whose `Debug` prints `[redacted]`. Values kept as untyped JSON can hold
//!   them too, so `Debug` never prints those: the request and response
//!   envelopes (`req`, `res`) print method, id, `ok` and sizes but not
//!   `params` or `result`; the `Unknown` variant of every tagged message
//!   prints its tag and payload size; events print their type and the size
//!   of `data`. Other typed payloads with free-form JSON fields (for
//!   example a tool call's `input`) still print them.
//! - Money is `i64` micro-dollars; `seq` and `n` are `i64`; timestamps are
//!   `DateTime<Utc>` written with millisecond precision and `Z`; offsets count
//!   `char`s.

#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::expect_used))]

#[macro_use]
mod macros;

pub mod capsule;
pub mod client;
pub mod codes;
pub mod common;
pub mod daemon;
pub mod events;
pub mod frame;
pub mod json;
pub mod secret;
mod tagged;
pub mod text;
pub mod time;

#[cfg(test)]
mod coverage;
#[cfg(test)]
mod fixtures;

pub use codes::ErrorCode;
pub use common::*;
pub use events::{Event, EventData};
pub use macros::Empty;
pub use secret::Secret;
