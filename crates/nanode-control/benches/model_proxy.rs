//! What the model proxy does with the bytes of a call, without the network:
//! checking a request, holding a stream's preamble back, and reading an
//! answer's usage as it passes (design-language.md, Speed).
//!
//! ```text
//! cargo bench -p nanode-control --bench model_proxy
//! ```
//!
//! The modules measured are private to the library, so they are compiled
//! into this program a second time.

#![allow(
    dead_code,
    unused_imports,
    reason = "each module is measured through a few of its functions, and its tests are not built here"
)]

#[path = "../src/model_proxy/plan_limit.rs"]
mod plan_limit;
#[path = "../src/model_proxy/request.rs"]
mod request;
#[path = "../src/model_proxy/usage.rs"]
mod usage;
#[path = "../src/http"]
mod http {
    pub(crate) mod body;
    pub(crate) mod idle;
}
/// What the modules above use of others, as the library has it.
mod model_accounts {
    pub(crate) const MAX_RESET: chrono::Duration = chrono::Duration::days(8);
}
mod wire {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Wire {
        Anthropic,
        OpenAi,
    }
}

use std::hint::black_box;
use std::time::Duration;

use bytes::Bytes;
use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use nanode_control::pricing;
use serde_json::json;

use http::body::read_whole;
use http::idle::IdleTimeout;
use request::Rules;
use usage::{BodyKind, UsageReader};
use wire::Wire;

const MODEL: &str = "gpt-6.2-codex";
/// A long thread's transcript.
const REQUEST_BYTES: usize = 2 << 20;
/// What one read of a socket brings.
const READ_BYTES: usize = 16 << 10;
/// The deltas of a long answer.
const DELTAS: usize = 5_000;
/// The instructions and tools that OpenAI's preamble repeats, twice.
const ECHOED_BYTES: usize = 300 << 10;

/// A Responses call as Pi makes it: a transcript of messages and tool
/// output, with the quotes and line ends of code in it.
fn responses_request() -> Bytes {
    let output = "    let answer = \"42\";\n".repeat(200);
    let item = json!({"type": "function_call_output", "call_id": "call_1", "output": output});
    let items = REQUEST_BYTES / item.to_string().len();
    let body = json!({
        "model": MODEL,
        "instructions": "You write code.",
        "input": vec![item; items],
        "tools": [{"type": "function", "name": "bash", "parameters": {"type": "object"}}],
        "reasoning": {"effort": "high"},
        "store": false,
        "stream": true,
        "prompt_cache_retention": "24h",
    });
    Bytes::from(body.to_string())
}

fn request_checks(c: &mut Criterion) {
    let body = responses_request();
    let allowed = [MODEL.to_owned()];
    let rules = |plan| Rules {
        thread_model: MODEL,
        allowed_models: &allowed,
        rewrite_thinking: false,
        effort: Some("high"),
        effort_key: "reasoning",
        plan,
        responses: true,
    };
    let mut group = c.benchmark_group("request");
    group.throughput(Throughput::Bytes(body.len() as u64));
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    group.bench_function("read from the network's chunks", |b| {
        b.iter(|| {
            let chunks = (0..body.len())
                .step_by(READ_BYTES)
                .map(|at| Ok::<_, std::io::Error>(body.slice(at..body.len().min(at + READ_BYTES))));
            let read = read_whole(futures_util::stream::iter(chunks), 32 << 20);
            runtime.block_on(read).map(|read| read.len()).ok()
        });
    });
    group.bench_function("on a key", |b| {
        b.iter(|| request::check(black_box(body.clone()), &rules(false)).unwrap());
    });
    group.bench_function("on a plan, and as the key would send it", |b| {
        b.iter(|| {
            let plan = request::check(black_box(body.clone()), &rules(true)).unwrap();
            (plan, request::check(body.clone(), &rules(false)).unwrap())
        });
    });
    group.finish();
}

/// Each event as a chunk of its own, as they come.
fn anthropic_stream() -> Vec<Bytes> {
    let event = |kind: &str, data: serde_json::Value| Bytes::from(format!("event: {kind}\ndata: {data}\n\n"));
    let mut events = vec![event(
        "message_start",
        json!({"type": "message_start", "message": {"id": "msg_1", "usage": {"input_tokens": 10, "output_tokens": 1}}}),
    )];
    let delta = json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "of the \"file\"\n"}});
    events.extend(vec![event("content_block_delta", delta); DELTAS]);
    events.push(event(
        "message_delta",
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 5000}}),
    ));
    events
}

fn openai_event(data: &serde_json::Value) -> Bytes {
    let kind = data["type"].as_str().unwrap_or_default();
    Bytes::from(format!("event: {kind}\ndata: {data}\n\n"))
}

fn openai_deltas() -> Vec<Bytes> {
    let delta = json!({
        "type": "response.output_text.delta", "sequence_number": 7, "item_id": "msg_1", "output_index": 0,
        "content_index": 0, "delta": "of the \"file\"\n", "logprobs": [], "obfuscation": "a8s7d6f",
    });
    let completed = json!({
        "type": "response.completed",
        "response": {"id": "resp_1", "output": [], "usage": {"input_tokens": 100, "output_tokens": 5000}},
    });
    let mut events = vec![openai_event(&delta); DELTAS];
    events.push(openai_event(&completed));
    events
}

/// `response.created` and `response.in_progress`, in the chunks the network
/// gives, and the first event past them.
fn openai_preamble() -> Vec<Bytes> {
    let tools = vec![
        json!({"type": "function", "name": "bash", "parameters": {"type": "object", "properties": {"command": {"type": "string"}}}});
        ECHOED_BYTES / 2 / 120
    ];
    let response =
        json!({"id": "resp_1", "instructions": "a line\n".repeat(ECHOED_BYTES / 2 / 8), "tools": tools});
    let mut text = Vec::new();
    for kind in ["response.created", "response.in_progress"] {
        text.extend_from_slice(&openai_event(&json!({"type": kind, "response": response})));
    }
    text.extend_from_slice(&openai_event(
        &json!({"type": "response.output_item.added", "item": {"type": "message"}}),
    ));
    text.chunks(16 << 10).map(Bytes::copy_from_slice).collect()
}

fn answers(c: &mut Criterion) {
    let mut group = c.benchmark_group("answer");
    for (name, wire, stream) in [
        (
            "usage of an Anthropic stream",
            Wire::Anthropic,
            anthropic_stream(),
        ),
        ("usage of an OpenAI stream", Wire::OpenAi, openai_deltas()),
        ("usage of an OpenAI preamble", Wire::OpenAi, openai_preamble()),
    ] {
        group.throughput(Throughput::Bytes(stream.iter().map(|c| c.len() as u64).sum()));
        group.bench_function(name, |b| {
            b.iter(|| {
                let mut reader = UsageReader::reading(BodyKind::Sse, wire);
                for chunk in &stream {
                    reader.observe(black_box(chunk));
                }
                reader.charge(REQUEST_BYTES, None)
            });
        });
    }
    let preamble = openai_preamble();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a runtime");
    group.bench_function("an OpenAI preamble held back", |b| {
        b.iter_batched(
            || {
                let chunks = preamble.clone().into_iter().map(Ok::<_, std::io::Error>);
                let _context = runtime.enter();
                IdleTimeout::new(futures_util::stream::iter(chunks), Duration::from_secs(60))
            },
            |mut stream| runtime.block_on(plan_limit::peek(&mut stream)).held.len(),
            BatchSize::SmallInput,
        );
    });
    group.finish();
}

criterion_group!(benches, request_checks, answers);
criterion_main!(benches);
