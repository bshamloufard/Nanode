//! How long the real desktop takes to start, and a screenshot of it. An
//! ignored test that prints its numbers; it needs the desktop's programs:
//!
//! `cargo test --release -p nanode-daemon desktop::timing -- --ignored --nocapture`

use super::*;

const ROUNDS: usize = 9;

/// The middle of some durations, in milliseconds.
fn middle(mut took: Vec<Duration>) -> f64 {
    took.sort_unstable();
    took[took.len() / 2].as_secs_f64() * 1e3
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "prints timings; run it by name, in release"]
async fn a_start_and_a_screenshot() {
    let dir = tempfile::tempdir().expect("tmp");
    // In place of the daemon's own binary, which a unit test does not have.
    let bridge = dir.path().join("nanoded");
    nanode_fakes::executable::write(&bridge, "#!/bin/sh\necho READY\nexec sleep 600\n").expect("write");
    let runner = Runner::new(None);
    let (mut starts, mut shots) = (Vec::new(), Vec::new());
    for _ in 0..ROUNDS {
        let setup = Setup::find(&bridge, dir.path().to_owned(), dir.path().to_owned()).expect("programs");
        let desktop = Desktop::with_setup(runner.clone(), dir.path(), Ok(setup));
        let started = Instant::now();
        let screen = desktop.ensure(None).await.expect("started");
        starts.push(started.elapsed());
        let started = Instant::now();
        let shot = crate::screen::screenshot(&runner, dir.path(), &screen).await;
        shot.expect("a screenshot");
        shots.push(started.elapsed());
        desktop.stop("test").await;
    }
    println!(
        "desktop: a start takes {:.0} ms, a screenshot at full size {:.0} ms",
        middle(starts),
        middle(shots)
    );
}
