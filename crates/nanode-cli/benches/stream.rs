//! What following a long answer costs the client per run of deltas:
//! reading each frame, and adding its text to the thread's log.

use std::hint::black_box;
use std::time::Duration;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use nanode_cli::log::ThreadLog;
use nanode_proto::client::{CaughtUp, ServerMsg, Thread};
use nanode_proto::events::Delta;
use serde_json::{Value, json};
use uuid::Uuid;

/// An answer of 200 KB, four characters at a time.
const DELTAS: u64 = 50_000;

fn thread() -> Thread {
    serde_json::from_value(json!({
        "id": Uuid::from_u128(7), "title": "t", "model": "m", "state": "active", "rev": 1,
        "last_seq": 0, "last_read_seq": 0, "last_activity_at": "2026-12-03T01:02:03.123Z",
        "created_at": "2026-12-03T01:02:03.123Z", "archived": false, "waiting_for_slot": false,
        "usage": {
            "input_tokens": 0, "output_tokens": 0, "cache_read_tokens": 0, "cache_write_tokens": 0,
            "model_calls": 0, "model_cost_usd_micros": 0, "sandbox_secs": 0,
            "sandbox_cost_usd_micros": 0, "stored_bytes": 0
        }
    }))
    .expect("a thread")
}

/// A log that follows the thread live.
fn live_log() -> ThreadLog {
    let mut log = ThreadLog::new(Uuid::from_u128(7), Some(0));
    log.subscribing();
    log.on_baseline(thread());
    let caught_up: CaughtUp = serde_json::from_value(json!({
        "thread_id": Uuid::from_u128(7), "seq": 0, "open_items": [], "terminals": [], "tasks": [],
        "desktop": { "running": false, "control": "agent" }
    }))
    .expect("a caught_up");
    log.on_caught_up(&caught_up);
    log
}

/// The frames of the answer, as the control plane sends them.
fn frames() -> Vec<String> {
    (0..DELTAS)
        .map(|n| {
            json!({
                "op": "delta", "thread_id": Uuid::from_u128(7), "item_id": "msg_01", "kind": "text",
                "offset": n * 4, "text": "abc "
            })
            .to_string()
        })
        .collect()
}

fn deltas(c: &mut Criterion) {
    let frames = frames();
    let deltas: Vec<Delta> = frames
        .iter()
        .map(|f| serde_json::from_str(f).expect("a delta"))
        .collect();
    let mut group = c.benchmark_group("stream");
    group
        .throughput(Throughput::Elements(DELTAS))
        .sample_size(10)
        .measurement_time(Duration::from_secs(5));
    group.bench_function("add_to_log", |b| {
        b.iter_batched(
            live_log,
            |mut log| {
                for delta in &deltas {
                    black_box(log.on_delta(delta));
                }
                log
            },
            BatchSize::PerIteration,
        );
    });
    group.bench_function("read_frame", |b| {
        b.iter(|| {
            for frame in &frames {
                let raw: Value = serde_json::from_str(frame).expect("JSON");
                black_box(serde_json::from_value::<ServerMsg>(raw).expect("a message"));
            }
        });
    });
    group.finish();
}

criterion_group!(benches, deltas);
criterion_main!(benches);
