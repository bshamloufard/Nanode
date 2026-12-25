//! The Nanode control plane.
//!
//! One service: the client API and socket, the daemon gateway, the thread
//! lifecycle, the model proxy and the git proxy. It is a library first, so a
//! test can run the whole thing on port 0 inside its own process; the binary
//! is a thin `main`.
//!
//! The seams between its parts are in
//! [`seams`]; tokens in [`tokens`]; every setting in [`config`].

#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::expect_used))]

pub mod account;
pub mod api;
pub mod app;
pub mod artifacts;
pub mod auth;
pub mod backend;
pub mod capsule;
pub mod check;
pub mod client_ws;
pub mod config;
pub mod core;
pub mod daemon_ws;
pub mod desktop;
pub mod error;
pub mod files;
pub mod http;
pub mod hub;
pub mod lifecycle;
pub mod metering;
pub mod objects;
pub mod ops;
pub mod push;
pub mod rate;
pub mod seams;
pub mod secrets;
pub mod store;
mod sync;
pub mod terminals;
pub mod text;
pub mod tokens;
pub mod tunables;
mod web_socket;

// Security-boundary modules (docs/history/specs/p1-proxies.md).
pub mod git_proxy;
pub mod github;
pub mod model_accounts;
pub mod model_proxy;
pub mod models;
pub mod pricing;

// What GitHub tells the control plane, and CI triggers.
pub mod triggers;
pub mod webhooks;

pub use app::{Deps, Service, build};
pub use core::{Core, ProviderHandle};
pub use tunables::Tunables;
