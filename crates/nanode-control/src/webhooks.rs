//! `POST /v1/webhooks/github` (webhooks.md; decision 0019, rule 5).
//!
//! The order of checks: the body is read up to [`MAX_BODY`] (413 past
//! it); `X-Hub-Signature-256` is checked over the bytes as received, in
//! constant time (401); the delivery and event headers are checked (400);
//! the delivery id is inserted, so a delivery acts once; the event is
//! handled in the same transaction; the answer is 200 `{}`. A failing CI
//! run's log is fetched after the answer, and the scheduler's tick takes up
//! work left undone for longer than a minute.
//!
//! From GitHub's documentation ("Validating webhook deliveries"): the
//! signature is `sha256=` and the hex HMAC-SHA256 of the payload keyed with
//! the webhook secret; `X-Hub-Signature` (SHA-1) is legacy and ignored here.

use axum::Json;
use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use chrono::Utc;
use hmac::{Hmac, KeyInit as _, Mac as _};
use nanode_proto::ErrorCode;
use serde_json::{Value, json};
use sha2::Sha256;

use crate::core::Core;
use crate::error::ApiError;
use crate::store::{CiRun, CiWork, DeliveryAction, Recorded};

/// The largest body read.
pub const MAX_BODY: usize = 1024 * 1024;
/// The longest `X-GitHub-Delivery` and `X-GitHub-Event`.
pub const MAX_HEADER: usize = 64;
/// How many deliveries' work one tick takes up.
const TICK_BATCH: i64 = 20;

/// The webhook route, for `api::router`.
pub fn routes() -> Router<Core> {
    Router::new().route("/v1/webhooks/github", post(github))
}

fn webhook_secret(core: &Core) -> Option<&str> {
    core.config
        .github_app
        .as_ref()?
        .webhook_secret
        .as_ref()
        .map(|s| s.expose())
        .filter(|s| !s.is_empty())
}

/// Whether `X-Hub-Signature-256` is the HMAC of `body` keyed with `secret`.
pub fn signature_ok(secret: &str, headers: &HeaderMap, body: &[u8]) -> bool {
    let Some(given) = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("sha256="))
    else {
        return false;
    };
    let Ok(given) = hex::decode(given) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(body);
    // Constant time.
    mac.verify_slice(&given).is_ok()
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .filter(|v| (1..=MAX_HEADER).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_graphic()))
}

async fn github(State(core): State<Core>, req: Request) -> Response {
    let Some(secret) = webhook_secret(&core) else {
        return ApiError::route_not_found().into_response();
    };
    let (parts, body) = req.into_parts();
    // 1. The whole body, up to 1 MiB.
    let Ok(body) = axum::body::to_bytes(body, MAX_BODY).await else {
        return ApiError::new(ErrorCode::PayloadTooLarge, "The body is larger than 1 MiB.").into_response();
    };
    // 2. The signature, before anything is parsed.
    if !signature_ok(secret, &parts.headers, &body) {
        tracing::info!("webhook: a delivery with a missing or wrong signature");
        return ApiError::unauthorized().into_response();
    }
    // 3. The delivery's id and event.
    let (Some(delivery_id), Some(event)) = (
        header(&parts.headers, "x-github-delivery"),
        header(&parts.headers, "x-github-event"),
    ) else {
        return ApiError::invalid("X-GitHub-Delivery and X-GitHub-Event must be 1 to 64 characters.")
            .into_response();
    };
    // 4 and 5. Insert the id and handle the event, in one transaction.
    let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let action = action(event, &payload);
    let recorded = match core.store.record_delivery(delivery_id, event, &action).await {
        Ok(r) => r,
        Err(e) => {
            tracing::error!(error = %e, "webhook: recording a delivery failed");
            return ApiError::internal().into_response();
        }
    };
    match recorded {
        Recorded::Duplicate => {
            tracing::info!(delivery_id, event, "webhook: a delivery seen before");
        }
        Recorded::Done => {
            if matches!(
                action,
                DeliveryAction::InstallationDeleted { .. } | DeliveryAction::ReposRemoved { .. }
            ) {
                core.github_state.forget_all();
            }
        }
        Recorded::Work(work) => {
            let (core, id) = (core.clone(), delivery_id.to_owned());
            tokio::spawn(async move { crate::triggers::ci_failed(&core, &id, work).await });
        }
    }
    (StatusCode::OK, Json(json!({}))).into_response()
}

fn str_at<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    path.iter().try_fold(v, |v, k| v.get(k))?.as_str()
}

fn i64_at(v: &Value, path: &[&str]) -> Option<i64> {
    path.iter().try_fold(v, |v, k| v.get(k))?.as_i64()
}

fn u64_at(v: &Value, path: &[&str]) -> Option<u64> {
    path.iter().try_fold(v, |v, k| v.get(k))?.as_u64()
}

/// What a delivery asks for; anything not understood is ignored.
pub fn action(event: &str, p: &Value) -> DeliveryAction {
    let act = str_at(p, &["action"]);
    let parsed = match (event, act) {
        ("installation", Some("deleted")) => i64_at(p, &["installation", "id"])
            .map(|installation_id| DeliveryAction::InstallationDeleted { installation_id }),
        ("installation_repositories", Some("removed")) => {
            i64_at(p, &["installation", "id"]).and_then(|installation_id| {
                let removed = p.get("repositories_removed")?.as_array()?;
                let repo_ids = removed.iter().filter_map(|r| r.get("id")?.as_i64()).collect();
                Some(DeliveryAction::ReposRemoved {
                    installation_id,
                    repo_ids,
                })
            })
        }
        ("pull_request", Some("closed")) => {
            match (str_at(p, &["repository", "full_name"]), i64_at(p, &["number"])) {
                (Some(repo), Some(number)) => Some(DeliveryAction::PullRequestClosed {
                    repo_full_name: repo.to_owned(),
                    number,
                }),
                _ => None,
            }
        }
        // A passing run changes nothing: only a message from the user
        // starts the count of failures again (decision 0019, rule 7).
        ("workflow_run", Some("completed")) => ci_run(p).and_then(|(run, conclusion)| match conclusion {
            "failure" | "timed_out" | "startup_failure" => Some(DeliveryAction::CiFailed(run)),
            _ => None,
        }),
        _ => None,
    };
    parsed.unwrap_or(DeliveryAction::Ignore)
}

/// The run and its conclusion, when it counts: it ran on the repository's
/// own branch (`head_repository.id` is `repository.id`, so not a fork's
/// pull request) and a push or a pull request started it (not a run
/// started by hand or by a schedule). Decision 0019, rule 8.
fn ci_run(p: &Value) -> Option<(CiRun, &str)> {
    let run = p.get("workflow_run")?;
    let own_branch = i64_at(run, &["head_repository", "id"])? == i64_at(p, &["repository", "id"])?;
    let event = str_at(run, &["event"])?;
    if !own_branch || !matches!(event, "push" | "pull_request") {
        return None;
    }
    Some((
        CiRun {
            installation_id: i64_at(p, &["installation", "id"])?,
            repo_full_name: str_at(p, &["repository", "full_name"])?.to_owned(),
            branch: str_at(run, &["head_branch"])?.to_owned(),
            head_sha: str_at(run, &["head_sha"])?.to_owned(),
            run_id: u64_at(run, &["id"])?,
            run_attempt: u64_at(run, &["run_attempt"])?,
            workflow: str_at(run, &["name"])?.to_owned(),
            run_url: str_at(run, &["html_url"])?.to_owned(),
        },
        str_at(run, &["conclusion"])?,
    ))
}

/// The tick's part: take up work left undone for longer than
/// `webhook_work_stale`, and say when the oldest remaining work will be,
/// so an idle timer wakes for it.
pub async fn tick(core: &Core) -> Option<chrono::DateTime<Utc>> {
    let stale = core.tunables.webhook_work_stale;
    match core.store.take_stale_deliveries(stale, TICK_BATCH).await {
        Ok(rows) => {
            for (id, work) in rows {
                match serde_json::from_value::<CiWork>(work) {
                    Ok(work) => {
                        let core = core.clone();
                        tokio::spawn(async move { crate::triggers::ci_failed(&core, &id, work).await });
                    }
                    Err(e) => {
                        tracing::warn!(delivery_id = %id, error = %e, "webhook: unreadable work dropped");
                        let _ = core.store.finish_delivery(&id).await;
                    }
                }
            }
        }
        Err(e) => tracing::warn!(error = %e, "webhook: taking up work failed"),
    }
    match core.store.oldest_pending_delivery().await {
        Ok(oldest) => oldest.map(|at| at + chrono::Duration::from_std(stale).unwrap_or_default()),
        Err(e) => {
            tracing::warn!(error = %e, "webhook: reading pending work failed");
            None
        }
    }
}

/// The sweep's part: deliveries older than seven days, linking attempts an
/// hour past their expiry.
pub async fn sweep(core: &Core) {
    if let Err(e) = core.store.sweep_deliveries().await {
        tracing::warn!(error = %e, "sweep: deleting old webhook deliveries failed");
    }
    if let Err(e) = core.store.sweep_link_attempts().await {
        tracing::warn!(error = %e, "sweep: deleting old linking attempts failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sign(secret: &str, body: &[u8]) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(body);
        format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
    }

    #[test]
    fn only_the_right_sha256_signature_passes() {
        let body = br#"{"action":"closed"}"#;
        let mut h = HeaderMap::new();
        assert!(!signature_ok("s3", &h, body));
        h.insert("x-hub-signature", "sha1=0000".parse().unwrap());
        assert!(!signature_ok("s3", &h, body), "SHA-1 alone is not enough");
        h.insert("x-hub-signature-256", sign("s3", body).parse().unwrap());
        assert!(signature_ok("s3", &h, body));
        assert!(!signature_ok("other", &h, body));
        assert!(!signature_ok("s3", &h, b"{\"action\":\"opened\"}"));
        h.insert("x-hub-signature-256", "sha256=zz".parse().unwrap());
        assert!(!signature_ok("s3", &h, body));
        h.insert(
            "x-hub-signature-256",
            sign("s3", body).replace("sha256=", "sha1=").parse().unwrap(),
        );
        assert!(!signature_ok("s3", &h, body));
    }

    #[test]
    fn actions_are_read_from_the_documented_fields() {
        let run = json!({
            "action": "completed",
            "installation": {"id": 7},
            "repository": {"id": 55, "full_name": "acme/web"},
            "workflow_run": {
                "id": 123, "run_attempt": 2, "name": "test", "head_branch": "nanode/x",
                "head_sha": "abc", "conclusion": "failure", "event": "push",
                "head_repository": {"id": 55, "full_name": "acme/web"},
                "html_url": "https://github.com/acme/web/actions/runs/123"
            }
        });
        let DeliveryAction::CiFailed(r) = action("workflow_run", &run) else {
            panic!("not a failure")
        };
        assert_eq!((r.run_id, r.run_attempt, r.installation_id), (123, 2, 7));
        let mut pull = run.clone();
        pull["workflow_run"]["event"] = json!("pull_request");
        assert!(matches!(
            action("workflow_run", &pull),
            DeliveryAction::CiFailed(_)
        ));
        // A fork's pull request with the same branch and commit, a run
        // started by hand or by a schedule, or a run with the fields
        // missing: nothing.
        let mut fork = pull.clone();
        fork["workflow_run"]["head_repository"] = json!({"id": 56, "full_name": "stranger/web"});
        assert_eq!(action("workflow_run", &fork), DeliveryAction::Ignore);
        for event in [
            "workflow_dispatch",
            "schedule",
            "pull_request_target",
            "repository_dispatch",
        ] {
            let mut other = run.clone();
            other["workflow_run"]["event"] = json!(event);
            assert_eq!(action("workflow_run", &other), DeliveryAction::Ignore, "{event}");
        }
        for path in [
            &["repository", "id"][..],
            &["workflow_run", "head_repository"],
            &["workflow_run", "event"],
        ] {
            let mut missing = run.clone();
            let (last, parent) = path.split_last().unwrap();
            parent
                .iter()
                .fold(&mut missing, |v, k| &mut v[*k])
                .as_object_mut()
                .unwrap()
                .remove(*last);
            assert_eq!(
                action("workflow_run", &missing),
                DeliveryAction::Ignore,
                "{path:?}"
            );
        }
        // A passing run changes nothing, like the other conclusions.
        for c in [
            "success",
            "cancelled",
            "skipped",
            "neutral",
            "action_required",
            "stale",
        ] {
            let mut other = run.clone();
            other["workflow_run"]["conclusion"] = json!(c);
            assert_eq!(action("workflow_run", &other), DeliveryAction::Ignore, "{c}");
        }
        let mut requested = run.clone();
        requested["action"] = json!("requested");
        assert_eq!(action("workflow_run", &requested), DeliveryAction::Ignore);
        assert_eq!(action("workflow_run", &Value::Null), DeliveryAction::Ignore);
        assert_eq!(
            action(
                "installation",
                &json!({"action": "deleted", "installation": {"id": 9}})
            ),
            DeliveryAction::InstallationDeleted { installation_id: 9 }
        );
        assert_eq!(
            action(
                "installation",
                &json!({"action": "suspend", "installation": {"id": 9}})
            ),
            DeliveryAction::Ignore
        );
        assert_eq!(
            action(
                "installation_repositories",
                &json!({"action": "removed", "installation": {"id": 9},
                        "repositories_removed": [{"id": 1, "full_name": "a/b"}, {"id": 2}]})
            ),
            DeliveryAction::ReposRemoved {
                installation_id: 9,
                repo_ids: vec![1, 2]
            }
        );
        assert_eq!(
            action(
                "installation_repositories",
                &json!({"action": "added", "installation": {"id": 9}, "repositories_added": []})
            ),
            DeliveryAction::Ignore
        );
        assert_eq!(
            action(
                "pull_request",
                &json!({"action": "closed", "number": 4, "repository": {"full_name": "acme/web"}})
            ),
            DeliveryAction::PullRequestClosed {
                repo_full_name: "acme/web".to_owned(),
                number: 4
            }
        );
    }
}
