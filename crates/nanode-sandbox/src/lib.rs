//! The sandbox provider interface (`docs/contracts/sandbox-provider.md`).
//!
//! The control plane reaches a sandbox vendor only through [`SandboxProvider`].
//! Adapters live in their own modules; nothing outside this crate names a
//! vendor.

#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::expect_used))]

mod types;

pub mod daytona;
pub mod local;

pub use types::*;
