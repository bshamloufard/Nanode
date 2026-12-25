//! `nanode`, the command-line client: the stand-in for the phone and the
//! reference client of the client protocol (`docs/contracts/client-protocol.md`).
//!
//! The library half holds everything but `main`, so tests drive it in
//! process:
//!
//! - [`log::ThreadLog`]: one thread as a client holds it, with the `seq`,
//!   delta and `rev` rules; pure state.
//! - [`client::Connection`]: following threads, with resubscriptions,
//!   reporting to a [`client::Handler`]; [`socket`]: the socket itself,
//!   reconnects, token refresh and close codes.
//! - [`api::Api`]: the HTTP API; [`session::Sessions`]: Supabase sign-in.
//! - [`output::Printer`]: output for people or `--json`.
//! - [`term`]: a terminal in a thread's machine.
//! - [`tty`]: the caller's own terminal, and prompts on it.
//! - [`cli`]: the commands.

#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::expect_used))]

pub mod api;
pub mod cli;
pub mod client;
pub mod config;
pub mod log;
pub mod output;
pub mod session;
pub mod socket;
pub mod term;
pub mod tty;
