//! The sandbox provider interface (`docs/contracts/sandbox-provider.md`).
//!
//! The control plane reaches a sandbox vendor only through [`SandboxProvider`].
//! Adapters live in their own modules; nothing outside this crate names a
//! vendor.

mod types;

pub mod daytona;
pub mod local;

pub use types::*;
