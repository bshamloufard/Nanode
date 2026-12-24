//! What the hot messages cost to write and read: a streamed delta, a small
//! event, an event with 32 KiB of tool output, and a terminal frame, each in
//! the form it has on the daemon's socket and on the client's.
//!
//! `cargo bench -p nanode-proto`

use std::hint::black_box;
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use nanode_proto::client::{EventMsg, ServerMsg, TermFrame};
use nanode_proto::daemon::{DaemonDelta, DaemonEvent, DaemonFrame, DaemonToControl};
use nanode_proto::events::{
    Delta, Event, EventData, Item, ItemDetail, ItemEvent, TextItem, ToolCall, ToolChannel, ToolOutput,
    ToolStatus,
};
use nanode_proto::frame::FrameKind;
use nanode_proto::time::parse_ts;
use nanode_proto::{DeltaKind, text};
use serde::Serialize;
use uuid::Uuid;

const THREAD: Uuid = Uuid::from_u128(0x0193_a6c2_7b1e_7c3a_9f00_5b1d_2c3e_4f01);
const TURN: Uuid = Uuid::from_u128(0x0193_a6c2_8000_7000_8000_0000_0000_a001);

/// About a line of streamed text.
const STREAMED: &str = "and then the parser reads the next token";

fn small_item() -> EventData {
    EventData::ItemCompleted(ItemEvent {
        item: Item {
            id: "it_17".to_owned(),
            title: "Message".to_owned(),
            detail: ItemDetail::AgentMessage(TextItem {
                text: "I'll start with the failing test.".to_owned(),
            }),
        },
    })
}

/// A finished command whose output fills what an event carries.
fn large_item() -> EventData {
    let line = "src/parser.rs:118:17: \"unexpected token\" in expression\n";
    let output = line.repeat(text::TOOL_OUTPUT_CAP_BYTES / line.len() + 1);
    EventData::ItemCompleted(ItemEvent {
        item: Item {
            id: "it_18".to_owned(),
            title: "cargo test".to_owned(),
            detail: ItemDetail::ToolCall(ToolCall {
                tool: "bash".to_owned(),
                channel: ToolChannel::Shell,
                input: serde_json::json!({ "command": "cargo test --workspace" }),
                status: ToolStatus::Ok,
                output: Some(ToolOutput::from_full(&output)),
                exit_code: Some(0),
                terminal_id: None,
                duration_ms: Some(5_210),
                agent_id: None,
            }),
        },
    })
}

fn json(message: &impl Serialize) -> String {
    serde_json::to_string(message).expect("a message is written")
}

fn deltas(c: &mut Criterion) {
    let from_daemon = DaemonToControl::Delta(DaemonDelta {
        item_id: "it_17".to_owned(),
        kind: DeltaKind::Text,
        offset: 1_204,
        text: STREAMED.to_owned(),
    });
    let to_client = ServerMsg::Delta(Delta {
        thread_id: THREAD,
        item_id: "it_17".to_owned(),
        kind: DeltaKind::Text,
        offset: 1_204,
        text: STREAMED.to_owned(),
    });
    let received = json(&from_daemon);

    let mut group = c.benchmark_group("delta");
    group.bench_function("daemon_encode", |b| b.iter(|| json(black_box(&from_daemon))));
    group.bench_function("daemon_decode", |b| {
        b.iter(|| serde_json::from_str::<DaemonToControl>(black_box(&received)).expect("read"))
    });
    group.bench_function("client_encode", |b| b.iter(|| json(black_box(&to_client))));
    group.finish();
}

fn events(c: &mut Criterion, name: &str, data: &EventData) {
    let ts = parse_ts("2026-12-03T01:02:03.123Z").expect("a time");
    let from_daemon = DaemonEvent::new(41, ts, Some(TURN), data).expect("an event");
    let stored = Event::new(THREAD, 87, ts, Some(TURN), data).expect("an event");
    let received = json(&DaemonToControl::Event(from_daemon.clone()));
    let from_daemon = DaemonToControl::Event(from_daemon);

    let mut group = c.benchmark_group(name);
    group.bench_function("daemon_encode", |b| b.iter(|| json(black_box(&from_daemon))));
    group.bench_function("daemon_decode", |b| {
        b.iter(|| serde_json::from_str::<DaemonToControl>(black_box(&received)).expect("read"))
    });
    group.bench_function("parse", |b| b.iter(|| black_box(&stored).parse().expect("typed")));
    // As the hub sends it: the event is only borrowed there.
    group.bench_function("client_encode", |b| {
        b.iter(|| {
            json(&ServerMsg::Event(EventMsg {
                event: black_box(&stored).clone(),
            }))
        })
    });
    group.finish();
}

fn small_event(c: &mut Criterion) {
    events(c, "small_event", &small_item());
}

fn large_event(c: &mut Criterion) {
    events(c, "tool_output_event", &large_item());
}

/// One relayed read of a busy terminal: read from the daemon's frame, written
/// as the client's.
fn terminal_frames(c: &mut Criterion) {
    let output = vec![b'x'; 16 * 1024];
    let received = DaemonFrame {
        kind: FrameKind::Output,
        number: 7,
        data: output.clone(),
    }
    .encode();

    let mut group = c.benchmark_group("terminal_frame");
    group.bench_function("encode", |b| {
        b.iter(|| {
            TermFrame {
                kind: FrameKind::Output,
                channel: 3,
                data: black_box(&output).clone(),
            }
            .encode()
        })
    });
    group.bench_function("decode", |b| {
        b.iter(|| DaemonFrame::decode(black_box(&received)).expect("a frame"))
    });
    group.finish();
}

criterion_group! {
    name = wire;
    config = Criterion::default()
        .warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_secs(2));
    targets = deltas, small_event, large_event, terminal_frames
}
criterion_main!(wire);
