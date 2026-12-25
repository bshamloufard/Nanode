//! A push: its ref updates read before anything goes to GitHub, and
//! refused or passed on whole.

use axum::body::BodyDataStream;
use axum::extract::{Path, Request, State};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures_util::StreamExt as _;
use http::{HeaderMap, Method, StatusCode, header};
use nanode_proto::codes;

use super::gate::gate;
use super::head::{Head, HeadError, HeadReader};
use super::pktline::{PktError, Refusal, rejection};
use super::{
    CLIENT_IDLE_TIMEOUT, MAX_DRAIN_BYTES, Service, Shared, error, forward, github_failed, report, unavailable,
};
use crate::seams::RefUpdate;

/// Whether the push body is gzip; `None` for an encoding git never sends.
fn gzip_body(headers: &HeaderMap) -> Option<bool> {
    let mut values = headers.get_all(header::CONTENT_ENCODING).iter();
    let Some(first) = values.next() else {
        return Some(false);
    };
    if values.next().is_some() {
        return None;
    }
    match first.to_str().ok()?.trim().to_ascii_lowercase().as_str() {
        "gzip" | "x-gzip" => Some(true),
        "identity" => Some(false),
        _ => None,
    }
}

fn head_refusal(e: &HeadError) -> Response {
    tracing::info!(reason = %e, "git proxy: push refused");
    match e {
        HeadError::TooLarge | HeadError::Pkt(PktError::TooLarge | PktError::TooMany) => error(
            StatusCode::PAYLOAD_TOO_LARGE,
            codes::PAYLOAD_TOO_LARGE,
            e.to_string(),
        ),
        _ => error(StatusCode::BAD_REQUEST, codes::INVALID_REQUEST, e.to_string()),
    }
}

/// Read and discard what is left of a refused push, so that the client
/// reads the answer instead of failing to send.
async fn drain(mut body: BodyDataStream) {
    let mut total = 0u64;
    while let Ok(Some(Ok(chunk))) = tokio::time::timeout(CLIENT_IDLE_TIMEOUT, body.next()).await {
        total += chunk.len() as u64;
        if total > MAX_DRAIN_BYTES {
            return;
        }
    }
}

/// Refuse a whole push: nothing goes to GitHub, the rest of the body is
/// read and discarded, and every update is rejected in `report-status`
/// (403 for a client that did not ask for it).
async fn refuse_push(body: BodyDataStream, head: &Head, refusal: Refusal<'_>) -> Response {
    drain(body).await;
    if !head.report_status {
        return match refusal {
            Refusal::ApprovalRequired(branch) => error(
                StatusCode::FORBIDDEN,
                codes::APPROVAL_REQUIRED,
                format!("Pushing to {branch} needs approval (push_default_branch)."),
            ),
            Refusal::RefNotAllowed => error(
                StatusCode::FORBIDDEN,
                codes::REF_NOT_ALLOWED,
                "Only branches can be pushed.",
            ),
        };
    }
    let report = rejection(&head.commands, refusal, head.side_band);
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/x-git-receive-pack-result"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        report,
    )
        .into_response()
}

pub(super) async fn receive_pack(
    State(s): State<Shared>,
    Path((owner, repo)): Path<(String, String)>,
    req: Request,
) -> Response {
    let (parts, body) = req.into_parts();
    let gated = match gate(&s, &parts.headers, &owner, &repo).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    let (grant, repo) = (gated.grant.clone(), gated.repo.clone());
    let Some(gzip) = gzip_body(&parts.headers) else {
        return error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            codes::INVALID_REQUEST,
            "The push body must be plain or gzip.",
        );
    };

    // Step 3: the ref-update commands, read without reading the pack.
    let mut body = body.into_data_stream();
    let mut reader = HeadReader::new(gzip);
    loop {
        match tokio::time::timeout(CLIENT_IDLE_TIMEOUT, body.next()).await {
            Ok(Some(Ok(chunk))) => match reader.push(chunk) {
                Ok(true) => break,
                Ok(false) => {}
                Err(e) => return head_refusal(&e),
            },
            Ok(None) => break,
            Ok(Some(Err(_))) | Err(_) => {
                return error(
                    StatusCode::BAD_REQUEST,
                    codes::INVALID_REQUEST,
                    "The push body could not be read.",
                );
            }
        }
    }
    let head = match reader.finish() {
        Ok(h) => h,
        Err(e) => return head_refusal(&e),
    };

    // The approval each default-branch update used, by ref.
    let mut approvals = Vec::new();
    if !head.commands.is_empty() {
        // Only branches: a tag, note or pull-request ref is never pushed,
        // so it cannot start a workflow that branch rules do not cover.
        if let Some(c) = head
            .commands
            .iter()
            .find(|c| !c.refname.starts_with("refs/heads/"))
        {
            tracing::info!(
                thread_id = %grant.thread_id,
                repo = %repo.full_name(),
                git_ref = %c.refname,
                "git proxy: push of a ref that is not a branch refused"
            );
            return refuse_push(body, &head, Refusal::RefNotAllowed).await;
        }
        let branch = match s.github.default_branch(&repo).await {
            Ok(b) => b,
            Err(e) => return github_failed("default branch", &e),
        };
        let default_ref = format!("refs/heads/{branch}");
        let full_name = repo.full_name();
        let mut refused = false;
        for c in head
            .commands
            .iter()
            .filter(|c| c.refname.eq_ignore_ascii_case(&default_ref))
        {
            let update = RefUpdate {
                repo: &full_name,
                git_ref: &c.refname,
                old_sha: &c.old,
                new_sha: &c.new,
            };
            // Using the approval marks it used before anything reaches
            // GitHub: a push that then fails there needs a new one.
            match s.backend.push_approved(grant.thread_id, &update).await {
                Ok(Some(id)) => approvals.push((c.refname.clone(), id)),
                Ok(None) => refused = true,
                Err(_) => return unavailable(),
            }
        }
        if refused {
            tracing::info!(
                thread_id = %grant.thread_id,
                repo = %repo.full_name(),
                "git proxy: push to the default branch without approval refused"
            );
            return refuse_push(body, &head, Refusal::ApprovalRequired(&branch)).await;
        }
    }

    // Step 4: what was read, then the rest, unchanged.
    let (commands, side_band, report_status) = (head.commands.clone(), head.side_band, head.report_status);
    let prefix = futures_util::stream::iter(head.prefix.into_iter().map(Ok::<Bytes, axum::Error>));
    let body = reqwest::Body::wrap_stream(prefix.chain(body));
    let answer = forward(
        &s,
        gated,
        Method::POST,
        &[Service::ReceivePack.name()],
        None,
        &parts.headers,
        Some(body),
    )
    .await;
    // The branches GitHub accepted become the thread's watches,
    // and each a `git.pushed` event. Without `report-status` the proxy
    // cannot tell what GitHub accepted, and records nothing.
    if !report_status {
        return answer;
    }
    report::watch_answer(
        answer,
        side_band,
        report::Pushed {
            commands,
            approvals,
            backend: s.backend.clone(),
            thread_id: grant.thread_id,
            repo,
        },
    )
}
