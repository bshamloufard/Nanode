//! `nanode artifacts` and `nanode artifact`.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context as _;
use nanode_proto::client::EventsQuery;
use nanode_proto::events::EventData;
use serde_json::json;
use uuid::Uuid;

use super::Ctx;
use crate::output::line;

/// How many events `artifacts` reads per request.
const EVENTS_PAGE: u32 = 1000;

/// The thread's `artifact.created` events, read page by page from the start.
pub(super) async fn artifacts(ctx: &Ctx, thread: Uuid) -> anyhow::Result<ExitCode> {
    let mut after = 0;
    let mut found = Vec::new();
    loop {
        let page = ctx
            .api
            .events(
                thread,
                &EventsQuery {
                    after_seq: Some(after),
                    before_seq: None,
                    limit: Some(EVENTS_PAGE),
                },
            )
            .await?;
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
    for (seq, a) in &found {
        let mut value = serde_json::to_value(a)?;
        value["seq"] = json!(seq);
        ctx.print(&value, |v| {
            let size = v["bytes"]
                .as_u64()
                .map(|b| format!(" {b} bytes"))
                .unwrap_or_default();
            let place = if v["stored"] == true {
                String::new()
            } else {
                format!(" {}", v["url"].as_str().unwrap_or(""))
            };
            format!(
                "{} {:<12} {}{size}{place}",
                v["artifact_id"].as_str().unwrap_or(""),
                v["kind"].as_str().unwrap_or(""),
                v["title"].as_str().unwrap_or("")
            )
        });
    }
    if !ctx.json && found.is_empty() {
        line("No artifacts.");
    }
    Ok(ExitCode::SUCCESS)
}

pub(super) async fn download_artifact(
    ctx: &Ctx,
    thread: Uuid,
    artifact: Uuid,
    output: Option<PathBuf>,
) -> anyhow::Result<ExitCode> {
    let url = ctx.api.artifact_url(thread, artifact).await?;
    let (bytes, mime) = ctx.api.download(&url).await?;
    let path = output.unwrap_or_else(|| {
        PathBuf::from(format!(
            "{artifact}{}",
            extension_for(mime.as_deref().unwrap_or(""))
        ))
    });
    std::fs::write(&path, &bytes).with_context(|| format!("writing {}", path.display()))?;
    ctx.print(
        &json!({ "artifact_id": artifact, "path": path.display().to_string(), "bytes": bytes.len(), "mime": mime }),
        |v| format!("Saved {} bytes to {}.", v["bytes"], v["path"].as_str().unwrap_or("")),
    );
    Ok(ExitCode::SUCCESS)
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
