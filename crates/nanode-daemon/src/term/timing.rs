//! How long the daemon takes with a terminal's output: sent to an attach,
//! and as the output of one of the agent's commands. An ignored test that
//! prints its numbers:
//!
//! `cargo test --release -p nanode-daemon term::timing -- --ignored --nocapture`

use std::time::{Duration, Instant};

use nanode_proto::daemon::{ControlCall, ControlRequest, TermOpen};

use super::tests::{agent_terminals, run};
use super::*;

/// The output is a file of this many bytes, in lines of text.
const BYTES: usize = 64 * 1024 * 1024;

/// Each kind is timed this many times; the median is printed.
const ROUNDS: usize = 5;

/// This process's processor time so far. The shells and `cat` are not in it.
fn processor_time() -> Duration {
    let threads = std::fs::read_dir("/proc/self/task").expect("threads").flatten();
    let nanoseconds = threads.filter_map(|thread| {
        let stat = std::fs::read_to_string(thread.path().join("schedstat")).ok()?;
        stat.split(' ').next()?.parse::<u64>().ok()
    });
    Duration::from_nanos(nanoseconds.sum())
}

fn median(mut times: Vec<Duration>) -> f64 {
    times.sort_unstable();
    times[times.len() / 2].as_secs_f64() * 1e3
}

/// Runs `cat` in a terminal someone has attached to, and takes its output
/// as the connection does; the number of frames.
async fn through_an_attach(link: &mut Link, term: &Term) -> usize {
    let _ = term.write(b"cat big.txt; printf 'the %s\\n' end\r".to_vec());
    let (mut frames, mut end) = (0, Vec::new());
    loop {
        let Some(LinkOut::Frame(frame, counted)) = link.recv().await else {
            continue;
        };
        link.sent(counted);
        frames += 1;
        end.extend_from_slice(&frame[frame.len().saturating_sub(64)..]);
        end.drain(..end.len().saturating_sub(64));
        if String::from_utf8_lossy(&end).contains("the end\r\n") {
            return frames;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "prints timings; run it by name, in release"]
async fn much_output_through_an_attach_and_from_a_command() {
    let (dir, terms) = agent_terminals("the terminals' timing").expect("an agent user");
    let line = "a line of a build's output, with \u{1b}[32mcolour\u{1b}[0m in it and some more words\n";
    std::fs::write(
        dir.path().join("workspace/big.txt"),
        line.repeat(BYTES / line.len()),
    )
    .expect("write");

    let mut link = terms.connect();
    let (term, _) = terms.create_user(160, 48).expect("a terminal");
    link.request(ControlRequest {
        id: 1,
        call: ControlCall::TermOpen(TermOpen {
            terminal_id: Some(term.id.clone()),
            cols: 160,
            rows: 48,
        }),
    });
    let (mut took, mut used, mut frames) = (Vec::new(), Vec::new(), 0);
    for _ in 0..ROUNDS {
        let (started, before) = (Instant::now(), processor_time());
        frames = through_an_attach(&mut link, &term).await;
        took.push(started.elapsed());
        used.push(processor_time() - before);
    }
    println!(
        "terminal: 64 MiB to an attach takes {:.0} ms, {:.0} ms of processor, {frames} frames",
        median(took),
        median(used)
    );

    let (mut took, mut used) = (Vec::new(), Vec::new());
    run(&terms, "true", None).await;
    for _ in 0..ROUNDS {
        let (started, before) = (Instant::now(), processor_time());
        let ran = run(&terms, "cat big.txt", None).await;
        took.push(started.elapsed());
        used.push(processor_time() - before);
        assert!(ran.truncated, "{} bytes", ran.total_bytes);
    }
    println!(
        "terminal: 64 MiB from a command takes {:.0} ms, {:.0} ms of processor",
        median(took),
        median(used)
    );
    let mut short = Vec::new();
    for _ in 0..50 {
        let started = Instant::now();
        run(&terms, "true", None).await;
        short.push(started.elapsed());
    }
    println!(
        "terminal: a command that prints nothing takes {:.1} ms",
        median(short)
    );
    terms.shutdown().await;
}
