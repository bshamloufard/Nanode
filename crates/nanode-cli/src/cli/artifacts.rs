//! `nanode artifacts` and `nanode artifact`.

use std::path::PathBuf;

use anyhow::Context as _;
use nanode_proto::events::{ArtifactCreated, EventData};
use serde_json::json;
use uuid::Uuid;

use super::Ctx;

/// Lists the thread's artifacts from its `artifact.created` events, read
/// page by page from the start.
pub(super) async fn artifacts(ctx: &Ctx, thread: Uuid) -> anyhow::Result<()> {
    let mut after = 0;
    let mut found = Vec::new();
    loop {
        let page = ctx.api.events_after(thread, after).await?;
        for event in &page.events {
            if let Ok(EventData::ArtifactCreated(a)) = event.parse() {
                found.push((event.seq, a));
            }
        }
        match page.events.last() {
            Some(last) if last.seq < page.last_seq => after = last.seq,
            _ => break,
        }
    }
    for (seq, artifact) in &found {
        let mut value = serde_json::to_value(artifact)?;
        value["seq"] = json!(seq);
        ctx.print(&value, || artifact_row(artifact))?;
    }
    if found.is_empty() {
        ctx.say("No artifacts.");
    }
    Ok(())
}

/// One line of `nanode artifacts`: id, kind, title, size, and the address
/// of one that Nanode does not store.
fn artifact_row(a: &ArtifactCreated) -> String {
    let size = a.bytes.map(|b| format!(" {b} bytes")).unwrap_or_default();
    let place = if a.stored {
        String::new()
    } else {
        format!(" {}", a.url.as_deref().unwrap_or(""))
    };
    format!(
        "{} {:<12} {}{size}{place}",
        a.artifact_id,
        a.kind.as_str(),
        a.title
    )
}

pub(super) async fn download_artifact(
    ctx: &Ctx,
    thread: Uuid,
    artifact: Uuid,
    output: Option<PathBuf>,
) -> anyhow::Result<()> {
    let url = ctx.api.artifact_url(thread, artifact).await?;
    let (bytes, mime) = ctx.api.download(&url).await?;
    let path = output.unwrap_or_else(|| {
        PathBuf::from(format!(
            "{artifact}{}",
            extension_for(mime.as_deref().unwrap_or(""))
        ))
    });
    std::fs::write(&path, &bytes).with_context(|| format!("writing {}", path.display()))?;
    let saved = json!({
        "artifact_id": artifact, "path": path.display().to_string(), "bytes": bytes.len(), "mime": mime
    });
    ctx.print(&saved, || {
        format!("Saved {} bytes to {}.", bytes.len(), path.display())
    })
}

/// A file extension for a media type, with its dot; empty when unknown.
fn extension_for(mime: &str) -> &'static str {
    match mime.split(';').next().unwrap_or("").trim() {
        "video/mp4" => ".mp4",
        "video/webm" => ".webm",
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "text/plain" => ".txt",
        "application/json" => ".json",
        _ => "",
    }
}
