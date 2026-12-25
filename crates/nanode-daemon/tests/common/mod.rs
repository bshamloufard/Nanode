//! Support for the tests that run the real daemon with the real Pi: an
//! in-test control plane speaking the daemon protocol with `nanode-proto`'s
//! types, a canned Anthropic SSE responder behind its model proxy route,
//! and a real git server (`git http-backend`) behind its git proxy route.
//! All three share one listener, as they share the control plane's URL.

// Each test program compiles all of it and uses a part.
#![allow(dead_code)]

mod control_plane;
mod events;
mod harness;
mod model;
mod processes;
mod repository;
mod sandbox;
mod setup;
mod wait;

#[allow(unused_imports)]
pub(crate) use self::harness::pi_or_skip;
#[allow(unused_imports)]
pub use self::{
    control_plane::{Cp, NextWelcome},
    events::{rebuild, unique},
    harness::{AS_NOBODY, ROOT_AGENT, agent_user, nobody, pi, repo_root},
    model::{
        MODEL, ModelRequest, OTHER_MODEL, Reply, default_reply, flatten, last_text, last_user_text, messages,
        say, tool,
    },
    processes::{
        Process, agent_groups, command_line, environ, is_agent, is_task, kill_sessions, pi_pids, process,
        processes, processes_and_zombies, running, session_members, task_groups, terminal_sessions, uid_of,
        wait_pi,
    },
    repository::make_repo,
    sandbox::{Daemon, Sandbox, local_call},
    setup::Setup,
    wait::DEADLINE,
};
