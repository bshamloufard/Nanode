//! Fakes of the vendors Nanode talks to. Each vendor has its own module;
//! [`serve`] holds the shared "serve this router on port 0" helper, and
//! [`wait`] what tests wait with.
//!
//! A test that passes only against a fake says so in its name or doc.

pub mod anthropic;
pub mod apns;
pub mod daytona;
pub mod executable;
pub mod github;
mod http;
mod keys;
pub mod openai;
pub mod s3;
pub mod serve;
pub mod supabase_auth;
pub mod wait;
