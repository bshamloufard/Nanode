//! The page the agent works in: attaching to it, waiting for it, and acting on
//! its elements.

use std::time::Duration;

use nanode_proto::ErrorInfo;
use serde_json::{Value, json};

use super::cdp::{Cdp, Event};
use super::outline::Target;
use super::popups::watch_dialogs;
use super::process::Running;
use super::{code, error, failed, keys};

/// How long after a click or key press a navigation is waited for to begin,
/// and then to finish.
const NAVIGATION_START_WAIT: Duration = Duration::from_millis(400);
const NAVIGATION_WAIT: Duration = Duration::from_secs(10);

/// Selects what an editable element holds, so that typing replaces it.
pub(super) const SELECT_CONTENTS: &str = "function () {
  if (typeof this.select === 'function') { this.select(); return; }
  if (this.isContentEditable) {
    const range = document.createRange();
    range.selectNodeContents(this);
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
  }
}";

/// Finds a page target, attaches to it, enables its events, and watches it
/// for dialogs.
pub(super) async fn attach_page(running: &mut Running) -> Result<(), String> {
    let cdp = &running.cdp;
    let page = match pages(cdp).await?.into_iter().next() {
        Some((page, _)) => page,
        None => cdp
            .call(None, "Target.createTarget", json!({"url": "about:blank"}))
            .await?["targetId"]
            .as_str()
            .ok_or("Target.createTarget gave no target")?
            .to_owned(),
    };
    let session = cdp
        .call(
            None,
            "Target.attachToTarget",
            json!({"targetId": page, "flatten": true}),
        )
        .await?["sessionId"]
        .as_str()
        .ok_or("Target.attachToTarget gave no session")?
        .to_owned();
    running.watcher.abort();
    running.watcher = tokio::spawn(watch_dialogs(cdp.clone(), session.clone(), running.notes.clone()));
    cdp.call(Some(&session), "Page.enable", json!({})).await?;
    let _ = cdp
        .call(None, "Target.activateTarget", json!({"targetId": page}))
        .await;
    running.session = session;
    running.page = page;
    Ok(())
}

/// The browser's pages (tabs and popups): each one's target and address.
pub(super) async fn pages(cdp: &Cdp) -> Result<Vec<(String, String)>, String> {
    let targets = cdp.call(None, "Target.getTargets", json!({})).await?;
    let targets = targets["targetInfos"].as_array().into_iter().flatten();
    let pages = targets.filter(|t| t["type"] == "page").filter_map(|t| {
        let url = t["url"].as_str().unwrap_or("");
        Some((t["targetId"].as_str()?.to_owned(), url.to_owned()))
    });
    Ok(pages.collect())
}

/// Waits up to `limit` for an event of `session` that `pred` accepts.
pub(super) async fn wait_for(
    events: &mut tokio::sync::broadcast::Receiver<Event>,
    session: &str,
    limit: Duration,
    pred: impl Fn(&Event) -> bool,
) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        let event = match tokio::time::timeout_at(deadline, events.recv()).await {
            Err(_) => return false,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => return false,
            Ok(Ok(event)) => event,
        };
        if event.session.as_deref() == Some(session) && pred(&event) {
            return true;
        }
    }
}

/// After an input: when the page's main frame starts loading soon after,
/// waits for it to stop. Returns whether it did start.
pub(super) async fn settle(running: &Running, events: &mut tokio::sync::broadcast::Receiver<Event>) -> bool {
    let page = running.page.clone();
    let main_frame = |e: &Event| e.params["frameId"].as_str() == Some(page.as_str());
    let started = wait_for(events, &running.session, NAVIGATION_START_WAIT, |e| {
        e.method == "Page.frameStartedLoading" && main_frame(e)
    })
    .await;
    if started {
        wait_for(events, &running.session, NAVIGATION_WAIT, |e| {
            e.method == "Page.frameStoppedLoading" && main_frame(e)
        })
        .await;
    }
    started
}

fn gone(target: &Target, e: &str) -> ErrorInfo {
    error(
        code::STALE_REFERENCE,
        format!(
            "e{} ({}) is no longer on the page ({e}); take a new browser_snapshot",
            target.number, target.label
        ),
    )
}

pub(super) async fn scroll_into_view(running: &Running, target: &Target) -> Result<(), ErrorInfo> {
    running
        .call(
            "DOM.scrollIntoViewIfNeeded",
            json!({"backendNodeId": target.backend_node}),
        )
        .await
        .map(drop)
        .map_err(|e| gone(target, &e))
}

/// The centre of the element's first box, in CSS pixels of the viewport.
pub(super) async fn centre(running: &Running, target: &Target) -> Result<(f64, f64), ErrorInfo> {
    let quads = running
        .call(
            "DOM.getContentQuads",
            json!({"backendNodeId": target.backend_node}),
        )
        .await
        .map_err(|e| gone(target, &e))?;
    let quad: Vec<f64> = quads["quads"]
        .as_array()
        .and_then(|q| q.first())
        .and_then(Value::as_array)
        .map(|q| q.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    if quad.len() != 8 {
        return Err(error(
            code::BROWSER_ERROR,
            format!(
                "e{} ({}) has no box on the page: it is hidden or has no size",
                target.number, target.label
            ),
        ));
    }
    let x = (quad[0] + quad[2] + quad[4] + quad[6]) / 4.0;
    let y = (quad[1] + quad[3] + quad[5] + quad[7]) / 4.0;
    Ok((x, y))
}

/// A remote object for a node of the page.
async fn object(running: &Running, node: i64) -> Result<Option<String>, String> {
    let found = running
        .call("DOM.resolveNode", json!({"backendNodeId": node}))
        .await?;
    Ok(found["object"]["objectId"].as_str().map(str::to_owned))
}

/// A remote object for the element.
pub(super) async fn resolve(running: &Running, target: &Target) -> Result<String, ErrorInfo> {
    object(running, target.backend_node)
        .await
        .map_err(|e| gone(target, &e))?
        .ok_or_else(|| gone(target, "no object"))
}

/// Whether the element under `(x, y)` is `node` or inside it. Unknown counts
/// as a hit.
pub(super) async fn hits(running: &Running, node: i64, x: f64, y: f64) -> bool {
    let point = json!({"x": x.round() as i64, "y": y.round() as i64, "includeUserAgentShadowDOM": true});
    let Ok(hit) = running.call("DOM.getNodeForLocation", point).await else {
        return true;
    };
    let Some(hit) = hit["backendNodeId"].as_i64() else {
        return true;
    };
    if hit == node {
        return true;
    }
    let (Ok(Some(outer)), Ok(Some(inner))) = (object(running, node).await, object(running, hit).await) else {
        return true;
    };
    running
        .call(
            "Runtime.callFunctionOn",
            json!({
                "objectId": outer,
                "functionDeclaration": "function (other) { return this === other || this.contains(other); }",
                "arguments": [{"objectId": inner}],
                "returnByValue": true,
            }),
        )
        .await
        .map_or(true, |r| r["result"]["value"] != Value::Bool(false))
}

/// One key press with its release.
pub(super) async fn press(running: &Running, key: &keys::Press) -> Result<(), ErrorInfo> {
    let down = if key.text.is_empty() {
        "rawKeyDown"
    } else {
        "keyDown"
    };
    for kind in [down, "keyUp"] {
        let mut params = json!({
            "type": kind,
            "key": key.key,
            "code": key.code,
            "windowsVirtualKeyCode": key.key_code,
            "modifiers": key.modifiers,
        });
        if kind == "keyDown" {
            params["text"] = json!(key.text);
            params["unmodifiedText"] = json!(key.text);
        }
        running
            .call("Input.dispatchKeyEvent", params)
            .await
            .map_err(failed)?;
    }
    Ok(())
}

/// The page's URL and title, from its history (no script runs); both empty
/// when it does not say within `limit`.
pub(super) async fn page_location(running: &Running, limit: Duration) -> (String, String) {
    let session = Some(running.session.as_str());
    let history = running
        .cdp
        .call_within(session, "Page.getNavigationHistory", json!({}), limit);
    let Ok(history) = history.await else {
        return (String::new(), String::new());
    };
    let index = history["currentIndex"].as_u64().unwrap_or(0) as usize;
    let entry = &history["entries"][index];
    (
        entry["url"].as_str().unwrap_or("").to_owned(),
        entry["title"].as_str().unwrap_or("").to_owned(),
    )
}
