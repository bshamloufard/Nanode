//! What a page opens by itself: dialogs, tabs and popups. Each is closed and
//! noted for the next answer.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

use super::cdp::Cdp;
use super::outline;
use super::process::Running;
use crate::sync::lock;

/// The most notes kept for the next answer; older ones are counted.
const MAX_NOTES: usize = 10;

/// How long a new tab is given to name the address it is opening.
const NEW_TAB_WAIT: Duration = Duration::from_millis(1000);

/// How long closed tabs are given to be gone before the answer.
const TAB_CLOSE_WAIT: Duration = Duration::from_secs(5);

/// The notes for the next answer: the last [`MAX_NOTES`], and a count of
/// the ones before them. A page that loops `alert()` costs the daemon no
/// more than that.
#[derive(Default)]
pub(super) struct Notes {
    pub(super) kept: std::collections::VecDeque<String>,
    pub(super) dropped: u64,
}

impl Notes {
    pub(super) fn push(&mut self, note: String) {
        if self.kept.len() == MAX_NOTES {
            self.kept.pop_front();
            self.dropped += 1;
        }
        self.kept.push_back(note);
    }

    pub(super) fn take(&mut self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.kept.len() + 1);
        if self.dropped > 0 {
            out.push(format!(
                "the page opened {} more dialogs before these; each was closed the same way.",
                self.dropped
            ));
            self.dropped = 0;
        }
        out.extend(self.kept.drain(..));
        out
    }
}

/// Closes every page but the agent's (a link or script that opened a new
/// tab or a popup), noting each with the address it was opening.
pub(super) async fn close_new_tabs(running: &Running) {
    let others = || async {
        let targets = running
            .cdp
            .call(None, "Target.getTargets", json!({}))
            .await
            .unwrap_or_default();
        targets["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["type"] == "page" && t["targetId"].as_str() != Some(running.page.as_str()))
            .filter_map(|t| {
                let id = t["targetId"].as_str()?.to_owned();
                Some((id, t["url"].as_str().unwrap_or("").to_owned()))
            })
            .collect::<Vec<_>>()
    };
    let unnamed =
        |tabs: &[(String, String)]| tabs.iter().any(|(_, url)| url.is_empty() || url == "about:blank");
    let mut tabs = others().await;
    if tabs.is_empty() {
        return;
    }
    // A tab opened by a script has no address until it starts loading.
    let deadline = tokio::time::Instant::now() + NEW_TAB_WAIT;
    while unnamed(&tabs) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
        tabs = others().await;
    }
    let mut closing = Vec::with_capacity(tabs.len());
    for (id, url) in tabs {
        let _ = running
            .cdp
            .call(None, "Target.closeTarget", json!({ "targetId": id }))
            .await;
        closing.push(id);
        let note = if url.is_empty() || url == "about:blank" {
            "the page opened a new tab or window; it was closed.".to_owned()
        } else {
            format!(
                "the page opened a new tab or window at {}; it was closed. Call browser_open with that address to \
                 see it.",
                outline::quoted(&url)
            )
        };
        lock(&running.notes).push(note);
    }
    // `Target.closeTarget` answers when the close has begun; the page goes
    // a little later (its unload runs first). Until then the next call
    // would find it again and report it twice.
    let deadline = tokio::time::Instant::now() + TAB_CLOSE_WAIT;
    loop {
        let left = others().await;
        if !left.iter().any(|(id, _)| closing.contains(id)) {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            tracing::warn!(tabs = left.len(), "a closed tab is still open");
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let _ = running
        .cdp
        .call(None, "Target.activateTarget", json!({ "targetId": running.page }))
        .await;
}

/// Closes the page's dialogs as they open, noting what each said.
pub(super) async fn watch_dialogs(cdp: Cdp, session: String, notes: Arc<Mutex<Notes>>) {
    let mut events = cdp.subscribe();
    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        };
        if event.session.as_deref() != Some(session.as_str()) {
            continue;
        }
        let note = match event.method.as_str() {
            "Page.javascriptDialogOpening" => {
                let kind = event.params["type"].as_str().unwrap_or("alert").to_owned();
                let accept = kind == "beforeunload";
                let _ = cdp
                    .call(
                        Some(&session),
                        "Page.handleJavaScriptDialog",
                        json!({ "accept": accept }),
                    )
                    .await;
                format!(
                    "the page opened a {kind} dialog saying {}; it was {}.",
                    outline::quoted(event.params["message"].as_str().unwrap_or("")),
                    if accept { "accepted" } else { "dismissed" }
                )
            }
            "Inspector.targetCrashed" => "the page crashed; call browser_open to load it again.".to_owned(),
            _ => continue,
        };
        lock(&notes).push(note);
    }
}
