//! The model proxy: records each request and streams the canned answer.

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::Value;

use super::{Cp, lock};
use crate::common::model::{MODEL, ModelRequest, Reply, sse_chunks};

pub(super) async fn model(State(cp): State<Cp>, headers: HeaderMap, body: Bytes) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let (reply, n, model) = {
        let mut inner = lock(&cp.inner);
        inner.model_requests.push(ModelRequest {
            headers: headers
                .iter()
                .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
                .collect(),
            body: body.clone(),
        });
        inner.model_n += 1;
        let reply = match inner.scripted.pop_front() {
            Some(reply) => reply,
            None => (inner.script)(&body),
        };
        (
            reply,
            inner.model_n,
            body["model"].as_str().unwrap_or(MODEL).to_owned(),
        )
    };
    if let Reply::Error(status, text) = &reply {
        return Response::builder()
            .status(*status)
            .header("content-type", "application/json")
            .body(Body::from(text.clone()))
            .expect("response");
    }
    let chunks = sse_chunks(n, &model, &reply);
    let stream = futures_util::stream::unfold(chunks.into_iter(), |mut it| async move {
        let (delay, chunk) = it.next()?;
        tokio::time::sleep(delay).await;
        Some((Ok::<_, std::io::Error>(Bytes::from(chunk)), it))
    });
    Response::builder()
        .status(200)
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-cache")
        .body(Body::from_stream(stream))
        .expect("response")
}
