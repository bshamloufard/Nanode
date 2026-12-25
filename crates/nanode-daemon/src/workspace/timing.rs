//! How long `git.diff` takes of a clone with work and untracked files in it.
//! An ignored test that prints its number:
//!
//! `cargo test --release -p nanode-daemon workspace::timing -- --ignored --nocapture`

use std::time::{Duration, Instant};

use super::diff::git_diff;

const ROUNDS: usize = 9;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "prints timings; run it by name, in release"]
async fn a_diff() {
    let world = crate::capsule::timing::workspace();
    let mut took: Vec<Duration> = Vec::new();
    for _ in 0..ROUNDS {
        let started = Instant::now();
        let diff = git_diff(&world.ctx).await.expect("a diff");
        took.push(started.elapsed());
        assert_eq!(diff.repos.len(), 1);
    }
    took.sort_unstable();
    println!(
        "workspace: a diff takes {:.0} ms",
        took[ROUNDS / 2].as_secs_f64() * 1e3
    );
}
