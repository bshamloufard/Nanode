//! The endpoints: each records the request, checks it and answers.

use std::convert::Infallible;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::Response;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::answer::{Answer, OpenStream, stream_answer, wait_forever};
use super::checks::{check_headers, check_messages_body, model_rules, parse_body};
use super::respond::{ApiError, error_response, failure_error, success_headers};
use super::script::{self, Block, Ending, Plan, SCRIPT_OPEN};
use super::{Endpoint, RecordedCall, Shared, Usage, usage_for};
use crate::http::{header_str, json_response, path_and_query, recorded_headers, set_header};
use crate::keys::random_hex;

/// Starts the record of a request.
fn record(
    s: &Shared,
    endpoint: Endpoint,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &Bytes,
) -> RecordedCall {
    RecordedCall {
        seq: 0,
        endpoint,
        method: method.to_string(),
        path: path_and_query(uri),
        headers: recorded_headers(headers),
        body: serde_json::from_slice(body).unwrap_or(Value::Null),
        body_len: body.len(),
        key_matched: header_str(headers, "x-api-key").is_some_and(|k| s.accepts(k)),
        status: 0,
        stream: false,
        step: None,
        usage: None,
        request_id: format!("req_fake{}", random_hex(24)),
        error: None,
    }
}

/// Keeps a finished record. It is numbered here, under the lock, so that no
/// two requests answered at once get the same number.
fn store(s: &Shared, mut call: RecordedCall) {
    let mut w = s.world();
    call.seq = w.calls.len() as u64 + 1;
    w.calls.push(call);
}

/// Keeps the record of a refused request and answers with the error.
fn refuse(s: &Shared, mut call: RecordedCall, e: &ApiError) -> Response {
    call.status = e.status;
    call.error = Some(e.message.clone());
    let resp = error_response(s, e, &call.request_id);
    store(s, call);
    resp
}

/// The tool of the request's `tools` a script's `name` means: that name,
/// else Claude Code's for it, else `name` as it is.
fn offered_tool(tools: Option<&Value>, name: &str) -> String {
    let offered = |n: &str| {
        tools
            .and_then(Value::as_array)
            .is_some_and(|t| t.iter().any(|t| t["name"] == n))
    };
    let claude_code = if name == "bash" {
        "Bash".to_owned()
    } else {
        format!("mcp__nanode__{name}")
    };
    if !offered(name) && offered(&claude_code) {
        claude_code
    } else {
        name.to_owned()
    }
}

/// A Messages request that passed every check, and what answers it.
struct Accepted {
    plan: Plan,
    answer: Answer,
    usage: Usage,
}

/// Checks a Messages request and plans its answer, filling in what the
/// record says about it.
fn accept(
    s: &Shared,
    headers: &HeaderMap,
    body: &Bytes,
    call: &mut RecordedCall,
) -> Result<Accepted, ApiError> {
    let version = check_headers(s, headers)?;
    let parsed = parse_body(body)?;
    let (model, rules) = model_rules(s, &parsed)?;
    let (msgs, stream) = check_messages_body(&parsed, &model, rules, &version, true)?;
    call.stream = stream;
    let mut plan =
        script::plan_for(&msgs, parsed.get("system")).map_err(|e| ApiError::invalid(e.to_string()))?;
    for b in &mut plan.blocks {
        if let Block::ToolUse { name, .. } = b {
            *name = offered_tool(parsed.get("tools"), name);
        }
    }
    call.step = plan.step;
    if let Some(f) = plan.failure {
        return Err(failure_error(f));
    }
    if let (Some(f), Some(step)) = (plan.failure_once, plan.step) {
        let script_text = msgs
            .iter()
            .rev()
            .map(script::message_text)
            .find(|t| t.contains(SCRIPT_OPEN))
            .unwrap_or_default();
        if s.world().once_fired.insert((script_text, step)) {
            return Err(failure_error(f));
        }
        plan.failure_once = None;
    }

    let answer = Answer::build(&plan, &model);
    let usage = usage_for(body, &Value::Object(parsed), answer.output_bytes);
    // A stream that ends in an error or a hang reports no final usage.
    call.usage = (plan.ending == Ending::Complete || !stream).then_some(usage);
    if !stream && let Ending::StreamError(f) = plan.ending {
        return Err(failure_error(f));
    }
    Ok(Accepted { plan, answer, usage })
}

pub(super) async fn messages(
    State(s): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut call = record(&s, Endpoint::Messages, &method, &uri, &headers, &body);
    let Accepted { plan, answer, usage } = match accept(&s, &headers, &body, &mut call) {
        Ok(accepted) => accepted,
        Err(e) => return refuse(&s, call, &e),
    };
    call.status = 200;
    let (rid, stream) = (call.request_id.clone(), call.stream);
    store(&s, call);
    if !stream {
        if plan.ending == Ending::Hang {
            wait_forever(s.stopping.clone(), None).await;
            return error_response(
                &s,
                &ApiError::new(500, "fake stopped while the request hung"),
                &rid,
            );
        }
        tokio::time::sleep(plan.delay * answer.delta_count(plan.chunk) as u32).await;
        let mut resp = json_response(StatusCode::OK, &answer.message_json(&usage));
        success_headers(resp.headers_mut(), &rid);
        return resp;
    }
    let (tx, mut rx) = mpsc::channel::<Bytes>(32);
    let open = OpenStream::new(&s.open_streams);
    tokio::spawn(async move {
        stream_answer(tx, answer, plan, usage, s.stopping.clone()).await;
        drop(open);
    });
    let body = Body::from_stream(futures_util::stream::poll_fn(move |cx| {
        rx.poll_recv(cx).map(|o| o.map(Ok::<_, Infallible>))
    }));
    let mut resp = Response::new(body);
    let h = resp.headers_mut();
    h.insert(
        "content-type",
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    h.insert("cache-control", HeaderValue::from_static("no-cache"));
    success_headers(h, &rid);
    resp
}

pub(super) async fn count_tokens(
    State(s): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut call = record(&s, Endpoint::CountTokens, &method, &uri, &headers, &body);
    let result = (|| {
        let version = check_headers(&s, &headers)?;
        let parsed = parse_body(&body)?;
        let (model, rules) = model_rules(&s, &parsed)?;
        check_messages_body(&parsed, &model, rules, &version, false)?;
        Ok::<_, ApiError>((body.len() as u64).div_ceil(4))
    })();
    match result {
        Ok(tokens) => {
            call.status = 200;
            let mut resp = json_response(StatusCode::OK, &json!({ "input_tokens": tokens }));
            success_headers(resp.headers_mut(), &call.request_id);
            store(&s, call);
            resp
        }
        Err(e) => refuse(&s, call, &e),
    }
}

/// `GET /v1/models`: the models the fake knows, as the provider lists
/// them.
pub(super) async fn list_models(
    State(s): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let mut call = record(&s, Endpoint::Models, &method, &uri, &headers, &Bytes::new());
    if let Err(e) = check_headers(&s, &headers) {
        return refuse(&s, call, &e);
    }
    let limit = uri
        .query()
        .and_then(|q| q.split('&').find_map(|p| p.strip_prefix("limit=")))
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(20);
    let data: Vec<Value> = s
        .cfg
        .models
        .keys()
        .take(limit)
        .map(
            |id| json!({"type": "model", "id": id, "display_name": id, "created_at": "2026-01-01T00:00:00Z"}),
        )
        .collect();
    call.status = 200;
    let body = json!({
        "data": data,
        "has_more": data.len() < s.cfg.models.len(),
        "first_id": data.first().and_then(|m| m.get("id")),
        "last_id": data.last().and_then(|m| m.get("id")),
    });
    let mut resp = json_response(StatusCode::OK, &body);
    set_header(resp.headers_mut(), "request-id", &call.request_id);
    store(&s, call);
    resp
}

pub(super) async fn other(
    State(s): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let call = record(&s, Endpoint::Other, &method, &uri, &headers, &body);
    refuse(&s, call, &ApiError::new(404, "Not Found"))
}
