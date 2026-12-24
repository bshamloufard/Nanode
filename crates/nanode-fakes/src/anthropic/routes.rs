//! The endpoints: each records the request, checks it and answers.

use std::convert::Infallible;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::answer::{Answer, OpenStream, stream_answer, wait_forever};
use super::checks::{check_headers, check_messages_body, model_rules, parse_body};
use super::respond::{ApiError, error_response, failure_error, success_headers};
use super::script::{self, Block, Ending, SCRIPT_OPEN};
use super::{Endpoint, RecordedCall, Shared, header_str, usage_for};
use crate::keys::random_hex;

/// The request id for one answer.
fn request_id() -> String {
    format!("req_fake{}", random_hex(24))
}

/// Starts a record and runs the common checks.
fn record(
    s: &Shared,
    endpoint: Endpoint,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &Bytes,
    request_id: &str,
) -> RecordedCall {
    let seq = s.world().calls.len() as u64 + 1;
    RecordedCall {
        seq,
        endpoint,
        method: method.to_string(),
        path: uri
            .path_and_query()
            .map_or_else(|| uri.path().to_owned(), |p| p.to_string()),
        headers: headers
            .iter()
            .map(|(k, v)| {
                (
                    k.as_str().to_owned(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect(),
        body: serde_json::from_slice(body).unwrap_or(Value::Null),
        body_len: body.len(),
        key_matched: header_str(headers, "x-api-key").is_some_and(|k| s.accepts(k)),
        status: 0,
        stream: false,
        step: None,
        usage: None,
        request_id: request_id.to_owned(),
        error: None,
    }
}

fn store(s: &Shared, call: RecordedCall) {
    let mut w = s.world();
    w.calls.push(call);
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

pub(super) async fn messages(
    State(s): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let rid = request_id();
    let mut call = record(&s, Endpoint::Messages, &method, &uri, &headers, &body, &rid);
    let fail = |call: &mut RecordedCall, e: ApiError| {
        call.status = e.status;
        call.error = Some(e.message.clone());
        let resp = error_response(&s, &e, &rid);
        store(&s, call.clone());
        resp
    };
    let version = match check_headers(&s, &headers) {
        Ok(v) => v,
        Err(e) => return fail(&mut call, e),
    };
    let parsed = match parse_body(&body) {
        Ok(p) => p,
        Err(e) => return fail(&mut call, e),
    };
    let (model, rules) = match model_rules(&s, &parsed) {
        Ok(m) => m,
        Err(e) => return fail(&mut call, e),
    };
    let (msgs, stream) = match check_messages_body(&parsed, &model, rules, &version, true) {
        Ok(x) => x,
        Err(e) => return fail(&mut call, e),
    };
    call.stream = stream;
    let mut plan = match script::plan_for(&msgs, parsed.get("system")) {
        Ok(p) => p,
        Err(e) => return fail(&mut call, ApiError::invalid(e.to_string())),
    };
    for b in &mut plan.blocks {
        if let Block::ToolUse { name, .. } = b {
            *name = offered_tool(parsed.get("tools"), name);
        }
    }
    call.step = plan.step;
    if let Some(f) = plan.failure {
        return fail(&mut call, failure_error(f));
    }
    if let (Some(f), Some(step)) = (plan.failure_once, plan.step) {
        let script_text = msgs
            .iter()
            .rev()
            .map(script::message_text)
            .find(|t| t.contains(SCRIPT_OPEN))
            .unwrap_or_default();
        let first = s.world().once_fired.insert((script_text, step));
        if first {
            return fail(&mut call, failure_error(f));
        }
        plan.failure_once = None;
    }

    let answer = Answer::build(&plan, &model);
    let usage = usage_for(&body, &Value::Object(parsed), answer.output_bytes);
    call.status = 200;
    // A stream that ends in an error or a hang reports no final usage.
    call.usage = (plan.ending == Ending::Complete || !stream).then_some(usage);
    if !stream {
        if let Ending::StreamError(f) = plan.ending {
            return fail(&mut call, failure_error(f));
        }
        store(&s, call);
        let total = plan.delay * answer.delta_count(plan.chunk) as u32;
        if plan.ending == Ending::Hang {
            wait_forever(s.stopping.clone(), None).await;
            return error_response(
                &s,
                &ApiError::new(500, "fake stopped while the request hung"),
                &rid,
            );
        }
        tokio::time::sleep(total).await;
        let mut resp = (
            StatusCode::OK,
            [("content-type", "application/json")],
            answer.message_json(&usage).to_string(),
        )
            .into_response();
        success_headers(resp.headers_mut(), &rid);
        return resp;
    }
    store(&s, call);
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
    let rid = request_id();
    let mut call = record(&s, Endpoint::CountTokens, &method, &uri, &headers, &body, &rid);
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
            store(&s, call);
            let mut resp = (
                StatusCode::OK,
                [("content-type", "application/json")],
                json!({ "input_tokens": tokens }).to_string(),
            )
                .into_response();
            success_headers(resp.headers_mut(), &rid);
            resp
        }
        Err(e) => {
            call.status = e.status;
            call.error = Some(e.message.clone());
            store(&s, call);
            error_response(&s, &e, &rid)
        }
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
    let rid = request_id();
    let mut call = record(&s, Endpoint::Models, &method, &uri, &headers, &Bytes::new(), &rid);
    if let Err(e) = check_headers(&s, &headers) {
        call.status = e.status;
        call.error = Some(e.message.clone());
        store(&s, call);
        return error_response(&s, &e, &rid);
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
    store(&s, call);
    let body = json!({
        "data": data,
        "has_more": data.len() < s.cfg.models.len(),
        "first_id": data.first().and_then(|m| m.get("id")),
        "last_id": data.last().and_then(|m| m.get("id")),
    });
    let mut resp = (
        StatusCode::OK,
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response();
    if let Ok(v) = HeaderValue::from_str(&rid) {
        resp.headers_mut().insert("request-id", v);
    }
    resp
}

pub(super) async fn other(
    State(s): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let rid = request_id();
    let mut call = record(&s, Endpoint::Other, &method, &uri, &headers, &body, &rid);
    let e = ApiError::new(404, "Not Found");
    call.status = 404;
    call.error = Some(e.message.clone());
    store(&s, call);
    error_response(&s, &e, &rid)
}
