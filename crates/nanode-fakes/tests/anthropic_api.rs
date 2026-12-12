//! The fake Anthropic API over plain HTTP: checks, scripts, streams, usage
//! and the record. Fake-only: these pin the fake, not the provider.

use std::time::{Duration, Instant};

use nanode_fakes::anthropic::{
    CLOSING_TEXT, FakeAnthropic, FakeAnthropicConfig, NO_SCRIPT_TEXT, recall_text, script, usage_for,
};
use serde_json::{Value, json};

const VERSION: &str = "2023-06-01";

struct Api {
    fake: FakeAnthropic,
    http: reqwest::Client,
}

impl Api {
    async fn start() -> Self {
        let fake = FakeAnthropic::start(FakeAnthropicConfig::default())
            .await
            .expect("fake starts");
        let http = reqwest::Client::builder().no_proxy().build().expect("client");
        Self { fake, http }
    }

    fn request(&self, path: &str, body: &Value) -> reqwest::RequestBuilder {
        self.http
            .post(format!(
                "{}{}",
                self.fake.base_url(),
                path.trim_start_matches('/')
            ))
            .header("x-api-key", self.fake.api_key())
            .header("anthropic-version", VERSION)
            .header("content-type", "application/json")
            .body(body.to_string())
    }

    async fn send(&self, rb: reqwest::RequestBuilder) -> (u16, reqwest::header::HeaderMap, Value) {
        let r = rb.send().await.expect("request");
        let status = r.status().as_u16();
        let headers = r.headers().clone();
        let body = r.json().await.unwrap_or(Value::Null);
        (status, headers, body)
    }

    async fn post(&self, body: &Value) -> (u16, Value) {
        let (s, _, b) = self.send(self.request("/v1/messages", body)).await;
        (s, b)
    }

    /// A streaming call: status and the parsed `(event, data)` pairs.
    async fn stream(&self, body: &Value) -> (u16, Vec<(String, Value)>) {
        let mut body = body.clone();
        body["stream"] = json!(true);
        let r = self.request("/v1/messages", &body).send().await.expect("request");
        let status = r.status().as_u16();
        let text = r.text().await.expect("stream body");
        (status, parse_sse(&text))
    }
}

fn parse_sse(text: &str) -> Vec<(String, Value)> {
    text.split("\n\n")
        .filter(|f| !f.trim().is_empty())
        .map(|frame| {
            let mut event = String::new();
            let mut data = Value::Null;
            for line in frame.lines() {
                if let Some(e) = line.strip_prefix("event: ") {
                    event = e.to_owned();
                } else if let Some(d) = line.strip_prefix("data: ") {
                    data = serde_json::from_str(d).expect("data is JSON");
                }
            }
            (event, data)
        })
        .collect()
}

fn user(text: &str) -> Value {
    json!({"role": "user", "content": text})
}

fn body(messages: Vec<Value>) -> Value {
    json!({"model": "claude-opus-5-5", "max_tokens": 1024, "messages": messages})
}

/// The text of every text delta and the `tool_use` inputs of a stream.
fn stream_text(events: &[(String, Value)]) -> String {
    events
        .iter()
        .filter(|(e, _)| e == "content_block_delta")
        .filter_map(|(_, d)| d["delta"]["text"].as_str().map(str::to_owned))
        .collect()
}

fn names(events: &[(String, Value)]) -> Vec<&str> {
    events.iter().map(|(e, _)| e.as_str()).collect()
}

#[tokio::test]
async fn wrong_or_missing_key_is_401() {
    let api = Api::start().await;
    let b = body(vec![user("hi")]);
    let (s, h, e) = api
        .send(
            api.http
                .post(format!("{}v1/messages", api.fake.base_url()))
                .header("x-api-key", "sk-ant-fake-wrong")
                .header("anthropic-version", VERSION)
                .body(b.to_string()),
        )
        .await;
    assert_eq!(s, 401);
    assert_eq!(e["type"], "error");
    assert_eq!(e["error"]["type"], "authentication_error");
    assert_eq!(e["error"]["message"], "invalid x-api-key");
    assert!(e["request_id"].as_str().unwrap().starts_with("req_"));
    assert_eq!(
        h["request-id"].to_str().unwrap(),
        e["request_id"].as_str().unwrap()
    );

    let (s, _, e) = api
        .send(
            api.http
                .post(format!("{}v1/messages", api.fake.base_url()))
                .header("anthropic-version", VERSION)
                .body(b.to_string()),
        )
        .await;
    assert_eq!(s, 401);
    assert_eq!(e["error"]["message"], "x-api-key header is required");

    let calls = api.fake.calls();
    assert_eq!(calls.len(), 2);
    assert!(!calls[0].key_matched);
    assert_eq!(calls[0].header("x-api-key"), Some("sk-ant-fake-wrong"));
    assert_eq!(calls[0].status, 401);
}

#[tokio::test]
async fn version_and_beta_headers_are_checked() {
    let api = Api::start().await;
    let b = body(vec![user("hi")]);
    let (s, _, e) = api
        .send(
            api.http
                .post(format!("{}v1/messages", api.fake.base_url()))
                .header("x-api-key", api.fake.api_key())
                .body(b.to_string()),
        )
        .await;
    assert_eq!(s, 400);
    assert_eq!(e["error"]["type"], "invalid_request_error");
    assert!(
        e["error"]["message"]
            .as_str()
            .unwrap()
            .contains("anthropic-version")
    );

    let (s, _, e) = api
        .send(
            api.http
                .post(format!("{}v1/messages", api.fake.base_url()))
                .header("x-api-key", api.fake.api_key())
                .header("anthropic-version", "2020-01-01")
                .body(b.to_string()),
        )
        .await;
    assert_eq!(s, 400);
    assert!(e["error"]["message"].as_str().unwrap().contains("2020-01-01"));

    let (s, _, e) = api
        .send(api.request("/v1/messages", &b).header(
            "anthropic-beta",
            "fine-grained-tool-streaming-2025-05-14,no-such-beta-2020-01-01",
        ))
        .await;
    assert_eq!(s, 400);
    assert_eq!(
        e["error"]["message"],
        "Unexpected value(s) `no-such-beta-2020-01-01` for the `anthropic-beta` header."
    );

    let (s, _, _) = api
        .send(api.request("/v1/messages", &b).header(
            "anthropic-beta",
            "fine-grained-tool-streaming-2025-05-14,interleaved-thinking-2025-05-14",
        ))
        .await;
    assert_eq!(s, 200);
}

#[tokio::test]
async fn thinking_rejections_follow_the_model() {
    let api = Api::start().await;
    let mut b = body(vec![user("hi")]);
    b["thinking"] = json!({"type": "disabled"});
    let (s, e) = api.post(&b).await;
    assert_eq!(s, 400);
    assert_eq!(e["error"]["type"], "invalid_request_error");
    assert_eq!(
        e["error"]["message"],
        "\"thinking.type.disabled\" is not supported for this model. Use \"thinking.type.adaptive\" and \"output_config.effort\" to control thinking behavior."
    );

    b["thinking"] = json!({"type": "enabled", "budget_tokens": 2048});
    b["max_tokens"] = json!(4096);
    let (s, e) = api.post(&b).await;
    assert_eq!(s, 400);
    assert!(
        e["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("\"thinking.type.enabled\"")
    );

    b["thinking"] = json!({"type": "adaptive"});
    let (s, _) = api.post(&b).await;
    assert_eq!(s, 200);

    // A legacy model takes both.
    b["model"] = json!("claude-haiku-4-5");
    b["thinking"] = json!({"type": "disabled"});
    assert_eq!(api.post(&b).await.0, 200);
    b["thinking"] = json!({"type": "enabled", "budget_tokens": 2048});
    assert_eq!(api.post(&b).await.0, 200);
    b["thinking"] = json!({"type": "enabled", "budget_tokens": 8192});
    assert_eq!(api.post(&b).await.0, 400, "budget must be below max_tokens");
}

#[tokio::test]
async fn other_model_rules() {
    let api = Api::start().await;
    let mut b = body(vec![user("hi")]);
    b["model"] = json!("claude-nonexistent-1");
    let (s, e) = api.post(&b).await;
    assert_eq!(s, 404);
    assert_eq!(e["error"]["type"], "not_found_error");
    assert_eq!(e["error"]["message"], "model: claude-nonexistent-1");

    let mut b = body(vec![user("hi")]);
    b["temperature"] = json!(0.5);
    assert_eq!(api.post(&b).await.0, 400);

    let mut b = body(vec![user("hi")]);
    b["tool_choice"] = json!({"type": "any"});
    let (s, e) = api.post(&b).await;
    assert_eq!(s, 400);
    assert_eq!(
        e["error"]["message"],
        "tool_choice: type \"tool\" and \"any\" are not supported for this model."
    );

    let b = body(vec![user("hi"), json!({"role": "assistant", "content": "Sure"})]);
    let (s, e) = api.post(&b).await;
    assert_eq!(s, 400);
    assert!(e["error"]["message"].as_str().unwrap().contains("prefill"));

    let mut b = body(vec![user("hi")]);
    b["max_tokens"] = json!(128_001);
    assert_eq!(api.post(&b).await.0, 400);
    b.as_object_mut().unwrap().remove("max_tokens");
    assert_eq!(api.post(&b).await.0, 400);

    assert_eq!(api.post(&body(vec![])).await.0, 400);
    let b = body(vec![json!({"role": "assistant", "content": "x"}), user("hi")]);
    assert_eq!(api.post(&b).await.0, 400, "first message must be the user's");

    // Two user messages in a row are merged, not refused.
    assert_eq!(api.post(&body(vec![user("a"), user("b")])).await.0, 200);

    let (s, _, e) = api
        .send(
            api.http
                .post(format!("{}v1/messages", api.fake.base_url()))
                .header("x-api-key", api.fake.api_key())
                .header("anthropic-version", VERSION)
                .body("{not json"),
        )
        .await;
    assert_eq!(s, 400);
    assert_eq!(e["error"]["type"], "invalid_request_error");
}

#[tokio::test]
async fn tool_use_and_results_must_pair() {
    let api = Api::start().await;
    let tool_turn = json!({"role": "assistant", "content": [
        {"type": "tool_use", "id": "toolu_1", "name": "bash", "input": {"command": "ls"}}
    ]});
    let b = body(vec![user("go"), tool_turn.clone(), user("no result")]);
    let (s, e) = api.post(&b).await;
    assert_eq!(s, 400);
    assert!(e["error"]["message"].as_str().unwrap().contains("toolu_1"));

    let result = json!({"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": "toolu_1", "content": "x"},
        {"type": "tool_result", "tool_use_id": "toolu_2", "content": "x"}
    ]});
    let (s, e) = api.post(&body(vec![user("go"), tool_turn.clone(), result])).await;
    assert_eq!(s, 400);
    assert!(e["error"]["message"].as_str().unwrap().contains("toolu_2"));

    let result = json!({"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": "toolu_1", "content": "x"}
    ]});
    assert_eq!(api.post(&body(vec![user("go"), tool_turn, result])).await.0, 200);
}

#[tokio::test]
async fn no_script_gets_the_fixed_answer_and_usage_follows_the_formula() {
    let api = Api::start().await;
    let b = body(vec![user("hello")]);
    let (s, m) = api.post(&b).await;
    assert_eq!(s, 200);
    assert_eq!(m["type"], "message");
    assert_eq!(m["role"], "assistant");
    assert_eq!(m["model"], "claude-opus-5-5");
    assert!(m["id"].as_str().unwrap().starts_with("msg_"));
    assert_eq!(m["content"], json!([{"type": "text", "text": NO_SCRIPT_TEXT}]));
    assert_eq!(m["stop_reason"], "end_turn");
    let sent = b.to_string();
    let t = (sent.len() as u64).div_ceil(4);
    assert_eq!(m["usage"]["input_tokens"], t);
    assert_eq!(m["usage"]["cache_read_input_tokens"], 0);
    assert_eq!(m["usage"]["cache_creation_input_tokens"], 0);
    assert_eq!(
        m["usage"]["output_tokens"],
        (NO_SCRIPT_TEXT.len() as u64).div_ceil(4)
    );
    let u = usage_for(sent.as_bytes(), &b, NO_SCRIPT_TEXT.len());
    assert_eq!(api.fake.message_calls()[0].usage, Some(u));
}

#[tokio::test]
async fn cache_control_reports_cache_fields() {
    let api = Api::start().await;
    let mut b = body(vec![json!({"role": "user", "content": [
        {"type": "text", "text": "hello", "cache_control": {"type": "ephemeral"}}
    ]})]);
    let sent = b.to_string();
    let t = (sent.len() as u64).div_ceil(4);
    let (s, m) = api.post(&b).await;
    assert_eq!(s, 200);
    let u = &m["usage"];
    assert_eq!(u["cache_creation_input_tokens"], t / 4);
    assert_eq!(u["cache_read_input_tokens"], t / 4);
    assert_eq!(u["input_tokens"], t - 2 * (t / 4));
    assert_eq!(u["cache_creation"]["ephemeral_5m_input_tokens"], t / 4);
    assert_eq!(u["cache_creation"]["ephemeral_1h_input_tokens"], 0);

    b["system"] =
        json!([{"type": "text", "text": "sys", "cache_control": {"type": "ephemeral", "ttl": "1h"}}]);
    let t = (b.to_string().len() as u64).div_ceil(4);
    let (_, m) = api.post(&b).await;
    assert_eq!(m["usage"]["cache_creation"]["ephemeral_1h_input_tokens"], t / 4);
    assert_eq!(m["usage"]["cache_creation"]["ephemeral_5m_input_tokens"], 0);
}

#[tokio::test]
async fn stream_follows_the_event_sequence() {
    let api = Api::start().await;
    let prompt = format!("go\n{}", script(&["say: Looking.\nbash: ls -la"]));
    let b = body(vec![user(&prompt)]);
    let (s, ev) = api.stream(&b).await;
    assert_eq!(s, 200);
    let n = names(&ev);
    assert_eq!(n[0], "message_start");
    assert_eq!(n[1], "content_block_start");
    assert_eq!(n[2], "ping");
    assert_eq!(n[n.len() - 2], "message_delta");
    assert_eq!(n[n.len() - 1], "message_stop");
    let start = &ev[0].1["message"];
    assert_eq!(start["usage"]["output_tokens"], 1);
    assert_eq!(start["content"], json!([]));
    assert_eq!(stream_text(&ev), "Looking.");

    let tool_start = ev
        .iter()
        .find(|(e, d)| e == "content_block_start" && d["content_block"]["type"] == "tool_use")
        .expect("tool block");
    assert_eq!(tool_start.1["index"], 1);
    assert_eq!(tool_start.1["content_block"]["name"], "bash");
    assert_eq!(tool_start.1["content_block"]["input"], json!({}));
    assert!(
        tool_start.1["content_block"]["id"]
            .as_str()
            .unwrap()
            .starts_with("toolu_")
    );
    let partial: Vec<&str> = ev
        .iter()
        .filter(|(_, d)| d["delta"]["type"] == "input_json_delta")
        .map(|(_, d)| d["delta"]["partial_json"].as_str().unwrap())
        .collect();
    assert_eq!(
        partial[0], "",
        "the first input delta is empty, as the provider sends it"
    );
    let input: Value = serde_json::from_str(&partial.concat()).unwrap();
    assert_eq!(input, json!({"command": "ls -la"}));

    let delta = &ev[ev.len() - 2].1;
    assert_eq!(delta["delta"]["stop_reason"], "tool_use");
    let output = "Looking.".len() + "bash".len() + json!({"command": "ls -la"}).to_string().len();
    let rec = &api.fake.message_calls()[0];
    assert!(rec.stream);
    assert_eq!(rec.step, Some(1));
    let u = rec.usage.expect("usage recorded");
    assert_eq!(delta["usage"]["output_tokens"], u.output_tokens);
    assert_eq!(delta["usage"]["input_tokens"], u.input_tokens);
    assert_eq!(u.output_tokens, (output as u64).div_ceil(4));
    assert_eq!(u.input_tokens, (rec.body_len as u64).div_ceil(4));
}

#[tokio::test]
async fn steps_follow_the_assistant_count_and_close() {
    let api = Api::start().await;
    let prompt = script(&["bash: echo one", "say: second"]);
    let (_, m1) = api.post(&body(vec![user(&prompt)])).await;
    let tool = &m1["content"][0];
    assert_eq!(tool["type"], "tool_use");
    assert_eq!(m1["stop_reason"], "tool_use");
    let result = json!({"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": tool["id"], "content": "one"}
    ]});
    let history = vec![
        user(&prompt),
        json!({"role": "assistant", "content": m1["content"]}),
        result,
    ];
    let (_, m2) = api.post(&body(history.clone())).await;
    assert_eq!(m2["content"][0]["text"], "second");
    assert_eq!(m2["stop_reason"], "end_turn");
    let mut history = history;
    history.push(json!({"role": "assistant", "content": m2["content"]}));
    history.push(user("anything else?"));
    let (_, m3) = api.post(&body(history)).await;
    assert_eq!(m3["content"][0]["text"], CLOSING_TEXT);
}

#[tokio::test]
async fn a_tool_takes_claude_codes_name_when_only_that_is_offered() {
    let api = Api::start().await;
    let prompt = script(&["bash: echo one\ntool: open_pull_request {}\ntool: Read {}"]);
    let mut b = body(vec![user(&prompt)]);
    b["tools"] = json!([{"name": "Bash"}, {"name": "mcp__nanode__open_pull_request"}, {"name": "Read"}]);
    let (_, m) = api.post(&b).await;
    let names: Vec<&str> = (0..3)
        .map(|i| m["content"][i]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Bash", "mcp__nanode__open_pull_request", "Read"]);
}

#[tokio::test]
async fn think_tool_echo_and_recall() {
    let api = Api::start().await;
    let prompt = format!(
        "The code word is pelican.\n{}",
        script(&[
            "think: Pondering.\n| Second line.\ntool: open_pull_request {\"title\": \"T\", \"draft\": false}",
            "echo-result\nrecall: pelican\nrecall: walrus",
        ])
    );
    let (_, ev) = api.stream(&body(vec![user(&prompt)])).await;
    let thinking: String = ev
        .iter()
        .filter_map(|(_, d)| d["delta"]["thinking"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(thinking, "Pondering.\nSecond line.");
    assert!(
        ev.iter()
            .any(|(_, d)| d["delta"]["type"] == "signature_delta" && d["delta"]["signature"].is_string())
    );
    let start = ev
        .iter()
        .find(|(e, d)| e == "content_block_start" && d["index"] == 0)
        .unwrap();
    assert_eq!(
        start.1["content_block"],
        json!({"type": "thinking", "thinking": "", "signature": ""})
    );

    let (_, m1) = api.post(&body(vec![user(&prompt)])).await;
    assert_eq!(m1["content"][0]["type"], "thinking");
    assert!(
        m1["content"][0]["signature"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    let tool = &m1["content"][1];
    assert_eq!(tool["name"], "open_pull_request");
    assert_eq!(tool["input"], json!({"title": "T", "draft": false}));
    let history = vec![
        user(&prompt),
        json!({"role": "assistant", "content": m1["content"]}),
        json!({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": tool["id"], "content": [{"type": "text", "text": "PR #7 opened"}]}
        ]}),
    ];
    let (s, m2) = api.post(&body(history)).await;
    assert_eq!(s, 200, "{m2}");
    assert_eq!(m2["content"][0]["text"], "PR #7 opened");
    assert_eq!(m2["content"][1]["text"], recall_text("pelican", true));
    assert_eq!(m2["content"][2]["text"], recall_text("walrus", false));
}

#[tokio::test]
async fn chunk_and_slow_shape_the_stream() {
    let api = Api::start().await;
    let prompt = script(&["chunk: 3\nslow: 40\nsay: abcdefgh"]);
    let t0 = Instant::now();
    let (_, ev) = api.stream(&body(vec![user(&prompt)])).await;
    let texts: Vec<&str> = ev
        .iter()
        .filter_map(|(_, d)| d["delta"]["text"].as_str())
        .collect();
    assert_eq!(texts, vec!["abc", "def", "gh"]);
    assert!(t0.elapsed() >= Duration::from_millis(120));

    let t0 = Instant::now();
    let (s, m) = api.post(&body(vec![user(&prompt)])).await;
    assert_eq!(s, 200);
    assert_eq!(m["content"][0]["text"], "abcdefgh");
    assert!(t0.elapsed() >= Duration::from_millis(120));
}

#[tokio::test]
async fn scripted_errors() {
    let api = Api::start().await;
    for (status, kind) in [
        (400, "invalid_request_error"),
        (401, "authentication_error"),
        (402, "billing_error"),
        (403, "permission_error"),
        (404, "not_found_error"),
        (409, "conflict_error"),
        (413, "request_too_large"),
        (429, "rate_limit_error"),
        (500, "api_error"),
        (504, "timeout_error"),
        (529, "overloaded_error"),
    ] {
        let prompt = script(&[&format!("error: {status}")]);
        let (s, h, e) = api
            .send(api.request("/v1/messages", &body(vec![user(&prompt)])))
            .await;
        assert_eq!(s, status);
        assert_eq!(e["error"]["type"], kind, "{status}");
        assert_eq!(e["type"], "error");
        assert_eq!(
            h.get("retry-after").map(|v| v.to_str().unwrap().to_owned()),
            matches!(status, 429 | 529).then(|| "1".to_owned()),
            "{status}"
        );
    }
    let prompt = script(&["error: spend-cap"]);
    let (s, h, e) = api
        .send(api.request("/v1/messages", &body(vec![user(&prompt)])))
        .await;
    assert_eq!(s, 429);
    assert_eq!(
        e["error"]["details"]["error_code"],
        "enforced_spend_limit_reached"
    );
    assert!(h.get("retry-after").is_none());
}

#[tokio::test]
async fn error_once_fails_then_answers() {
    let api = Api::start().await;
    let prompt = script(&["error-once: 529\nsay: after the retry"]);
    let b = body(vec![user(&prompt)]);
    let (s, e) = api.post(&b).await;
    assert_eq!(s, 529);
    assert_eq!(e["error"]["type"], "overloaded_error");
    let (s, m) = api.post(&b).await;
    assert_eq!(s, 200);
    assert_eq!(m["content"][0]["text"], "after the retry");
    api.fake.clear();
    assert_eq!(api.post(&b).await.0, 529);
}

#[tokio::test]
async fn stream_error_ends_the_stream() {
    let api = Api::start().await;
    let prompt = script(&["say: partial\nstream-error: 529"]);
    let (s, ev) = api.stream(&body(vec![user(&prompt)])).await;
    assert_eq!(s, 200);
    assert_eq!(stream_text(&ev), "partial");
    let (last, data) = ev.last().unwrap();
    assert_eq!(last, "error");
    assert_eq!(
        data,
        &json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}})
    );
    assert!(!names(&ev).contains(&"message_stop"));
    let (s, _) = api.post(&body(vec![user(&prompt)])).await;
    assert_eq!(s, 529);
}

#[tokio::test]
async fn hang_holds_the_stream_open() {
    let api = Api::start().await;
    let prompt = script(&["hang"]);
    let mut b = body(vec![user(&prompt)]);
    b["stream"] = json!(true);
    let mut r = api
        .request("/v1/messages", &b)
        .send()
        .await
        .expect("headers arrive");
    assert_eq!(r.status(), 200);
    let first = r.chunk().await.expect("read").expect("message_start");
    assert!(String::from_utf8_lossy(&first).starts_with("event: message_start"));
    let more = tokio::time::timeout(Duration::from_millis(300), r.chunk()).await;
    assert!(more.is_err(), "nothing after message_start");
    drop(r);
    api.fake.shutdown().await;
}

#[tokio::test]
async fn bad_scripts_name_the_problem() {
    let api = Api::start().await;
    let prompt = script(&["say: ok\nfrobnicate: now"]);
    let (s, e) = api.post(&body(vec![user(&prompt)])).await;
    assert_eq!(s, 400);
    assert_eq!(e["error"]["type"], "invalid_request_error");
    let msg = e["error"]["message"].as_str().unwrap();
    assert!(msg.starts_with("nanode fake script: line"), "{msg}");
    assert!(msg.contains("frobnicate"), "{msg}");

    let (s, e) = api
        .post(&body(vec![user("[[nanode-fake-script\n1:\n  say: x\n")]))
        .await;
    assert_eq!(s, 400);
    assert!(e["error"]["message"].as_str().unwrap().contains("]]"));

    let (s, e) = api.post(&body(vec![user(&script(&["echo-result"]))])).await;
    assert_eq!(s, 400);
    assert!(e["error"]["message"].as_str().unwrap().contains("echo-result"));
}

#[tokio::test]
async fn requests_are_recorded() {
    let api = Api::start().await;
    let b = body(vec![user("record me")]);
    let (s, _, _) = api
        .send(
            api.http
                .post(format!("{}v1/messages?beta=true", api.fake.base_url()))
                .header("x-api-key", api.fake.api_key())
                .header("anthropic-version", VERSION)
                .header("anthropic-beta", "fine-grained-tool-streaming-2025-05-14")
                .header("x-nanode-thread", "thr-1")
                .body(b.to_string()),
        )
        .await;
    assert_eq!(s, 200);
    let calls = api.fake.message_calls();
    assert_eq!(calls.len(), 1);
    let c = &calls[0];
    assert_eq!(c.seq, 1);
    assert_eq!(c.method, "POST");
    assert_eq!(c.path, "/v1/messages?beta=true");
    assert!(c.key_matched);
    assert_eq!(c.header("X-Nanode-Thread"), Some("thr-1"));
    assert_eq!(
        c.header("anthropic-beta"),
        Some("fine-grained-tool-streaming-2025-05-14")
    );
    assert_eq!(c.body, b);
    assert_eq!(c.body_len, b.to_string().len());
    assert_eq!(c.status, 200);
    assert!(!c.stream);
    assert!(c.contains("record me"));
    assert!(c.contains(api.fake.api_key()));
}

#[tokio::test]
async fn count_tokens_uses_the_same_formula() {
    let api = Api::start().await;
    let b = json!({"model": "claude-opus-5-5", "messages": [user("count")]});
    let (s, _, r) = api.send(api.request("/v1/messages/count_tokens", &b)).await;
    assert_eq!(s, 200);
    assert_eq!(
        r,
        json!({"input_tokens": (b.to_string().len() as u64).div_ceil(4)})
    );
    let (s, _, _) = api
        .send(
            api.http
                .post(format!("{}v1/messages/count_tokens", api.fake.base_url()))
                .body(b.to_string()),
        )
        .await;
    assert_eq!(s, 401);
}

#[tokio::test]
async fn configured_key_is_used() {
    let fake = FakeAnthropic::start(FakeAnthropicConfig {
        api_key: Some("sk-ant-fake-given".to_owned()),
        ..FakeAnthropicConfig::default()
    })
    .await
    .unwrap();
    assert_eq!(fake.api_key(), "sk-ant-fake-given");
    let generated = FakeAnthropic::start(FakeAnthropicConfig::default())
        .await
        .unwrap();
    assert!(generated.api_key().starts_with("sk-ant-fake-"));
}
