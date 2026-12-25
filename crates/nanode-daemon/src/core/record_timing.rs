//! What one record of the harness costs from its line to the items' deltas,
//! without the connection (`delta_timing.rs` has that). An ignored test that
//! prints its numbers:
//!
//! `cargo test --release -p nanode-daemon record_timing -- --ignored --nocapture`

use std::hint::black_box;
use std::time::Instant;

use serde_json::{Value, json};

use super::{Items, Output};
use crate::redact::Redactor;

/// Times `each` over `lines`, the best of five.
fn time(what: &str, lines: &[String], mut each: impl FnMut(&mut Items, &str)) {
    let mut best = f64::MAX;
    for _ in 0..5 {
        let mut items = Items::default();
        items.message_start(&json!({"responseId": "msg_1"}));
        let started = Instant::now();
        for line in lines {
            each(&mut items, line);
        }
        best = best.min(started.elapsed().as_secs_f64() * 1e6 / lines.len() as f64);
    }
    println!("{what}: {best:.2} us a record");
}

fn redactor() -> Redactor {
    let redactor = Redactor::process();
    redactor.add("daemon_token", "nanode-dummy-daemon-token");
    redactor.add("proxy_token", "nanode-dummy-proxy-token");
    redactor
}

fn update(event: Value) -> String {
    format!(
        r#"{{"type":"message_update","usage":{{"input":1250,"output":1,"cacheRead":400,"cacheWrite":800,"totalTokens":2451,"cost":{{"input":0.0037500000000000003,"output":0.000015,"cacheRead":0.00011999999999999999,"cacheWrite":0.003,"total":0.0068850000000000005,"totalFromProvider":false}},"cacheWrite1h":0}},"assistantMessageEvent":{event}}}"#
    )
}

#[test]
#[ignore = "prints timings; run it by name, in release"]
fn a_record_from_line_to_delta() {
    let redactor = redactor();
    let mut lines = vec![update(json!({"type": "text_start", "contentIndex": 0}))];
    lines.extend(
        (0..20_000).map(|_| {
            update(json!({"type": "text_delta", "contentIndex": 0, "delta": "a few streamed words "}))
        }),
    );
    time("text delta, read only", &lines, |_, line| {
        black_box(Output::read(line.as_bytes()).expect("json"));
    });
    time("text delta", &lines, |items, line| {
        let Ok(Output::Text(streamed)) = Output::read(line.as_bytes()) else {
            panic!("not a text delta");
        };
        black_box(items.message_update(streamed, &redactor));
    });

    // A command that prints 50 KB in a thousand pieces.
    let mut lines = vec![
        json!({"type": "tool_execution_start", "toolCallId": "t", "toolName": "bash", "args": {"command": "make"}})
            .to_string(),
    ];
    let mut output = String::new();
    for n in 0..1_000 {
        output.push_str(&format!("compiling the crate number {n:04} of many crates\n"));
        lines.push(
            json!({"type": "tool_execution_update", "toolCallId": "t", "toolName": "bash",
                "args": {"command": "make"},
                "partialResult": {"content": [{"type": "text", "text": output}], "details": {}}})
            .to_string(),
        );
    }
    time("tool update, read only", &lines, |_, line| {
        black_box(serde_json::from_str::<Value>(line).expect("json"));
    });
    time("tool update", &lines, |items, line| {
        let r: Value = serde_json::from_str(line).expect("json");
        if r["type"] == "tool_execution_start" {
            black_box(items.tool_start(&r, &redactor));
        } else {
            black_box(items.tool_update(&r, &redactor));
        }
    });
    let end = json!({"type": "tool_execution_end", "toolCallId": "t", "toolName": "bash",
        "result": {"content": [{"type": "text", "text": output}]}, "isError": false})
    .to_string();
    let lines: Vec<String> = (0..200).flat_map(|_| [lines[0].clone(), end.clone()]).collect();
    time("tool start and end", &lines, |items, line| {
        let r: Value = serde_json::from_str(line).expect("json");
        if r["type"] == "tool_execution_start" {
            black_box(items.tool_start(&r, &redactor));
        } else {
            black_box(items.tool_end(&r, &redactor));
        }
    });
}
