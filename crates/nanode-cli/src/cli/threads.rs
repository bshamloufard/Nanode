//! Threads: listing them, talking to one, following it, and changing it.

use nanode_proto::client::{EventsQuery, PatchThread};
use nanode_proto::common::{ApprovalDecision, ControlHolder, MessageMode};
use serde_json::json;
use uuid::Uuid;

use super::Ctx;
use crate::client::Connection;
use crate::output::{self, Printer, json_line, line};

pub(super) async fn threads(ctx: &Ctx, all: bool) -> anyhow::Result<()> {
    let list = ctx.api.threads(all).await?;
    if ctx.json {
        return output::json(&list);
    }
    for t in &list.threads {
        let unread = if t.is_unread() { "*" } else { " " };
        let repo = t
            .repo
            .as_ref()
            .map(|r| format!(" {}/{}", r.owner, r.name))
            .unwrap_or_default();
        let parent = t
            .parent_thread_id
            .map(|p| format!(" (from {p})"))
            .unwrap_or_default();
        line(&format!(
            "{unread} {} {:<8} {}{repo}{parent}",
            t.id,
            output::state_label(t),
            t.title
        ));
    }
    Ok(())
}

pub(super) async fn send(ctx: &Ctx, thread: Uuid, text: &str, steer: bool) -> anyhow::Result<()> {
    let mode = steer.then_some(MessageMode::Steer);
    let accepted = ctx
        .api
        .send(thread, &Uuid::new_v4().to_string(), text, mode)
        .await?;
    ctx.print(&json!({ "seq": accepted.seq }), || {
        format!("sent as seq {}", accepted.seq)
    })
}

/// Follows a thread from after `after`, or from now on.
pub(super) async fn watch(ctx: &Ctx, thread: Uuid, after: Option<i64>) -> anyhow::Result<()> {
    let mut conn = Connection::new(ctx.api.clone(), ctx.settings.device_id()?);
    conn.follow(thread, after);
    conn.run(&mut Printer::new(ctx.json)).await
}

pub(super) async fn delete(ctx: &Ctx, thread: Uuid) -> anyhow::Result<()> {
    ctx.api.delete_thread(thread).await?;
    ctx.print(&json!({ "thread_id": thread, "deleting": true }), || {
        format!("Deleting thread {thread}.")
    })
}

pub(super) async fn set_model(
    ctx: &Ctx,
    thread: Uuid,
    model: Option<String>,
    effort: Option<String>,
) -> anyhow::Result<()> {
    if model.is_none() && effort.is_none() {
        anyhow::bail!("name a model, an --effort, or both");
    }
    let patch = PatchThread {
        model,
        effort,
        ..PatchThread::default()
    };
    let t = ctx.api.patch_thread(thread, &patch).await?;
    ctx.print(&t, || {
        let effort = t.effort.as_ref().map(|e| format!(" at {e}")).unwrap_or_default();
        format!("From the next turn: {}{effort}.", t.model)
    })
}

pub(super) async fn abort(ctx: &Ctx, thread: Uuid) -> anyhow::Result<()> {
    ctx.api.abort(thread).await?;
    ctx.say("Abort sent.");
    Ok(())
}

pub(super) async fn approve(ctx: &Ctx, thread: Uuid, approval: Uuid, deny: bool) -> anyhow::Result<()> {
    let decision = if deny {
        ApprovalDecision::Denied
    } else {
        ApprovalDecision::Approved
    };
    ctx.api.decide(thread, approval, decision.clone()).await?;
    ctx.say(&format!("Approval {approval}: {}.", decision.as_str()));
    Ok(())
}

pub(super) async fn events(ctx: &Ctx, thread: Uuid, query: &EventsQuery) -> anyhow::Result<()> {
    let page = ctx.api.events(thread, query).await?;
    let mut printer = Printer::new(ctx.json);
    for event in &page.events {
        if ctx.json {
            json_line(&json!({ "op": "event", "event": event }));
        } else {
            printer.event(event);
        }
    }
    ctx.say(&format!(
        "({} events; the thread is at seq {})",
        page.events.len(),
        page.last_seq
    ));
    Ok(())
}

pub(super) async fn live_view(ctx: &Ctx, thread: Uuid) -> anyhow::Result<()> {
    let view = ctx.api.live_view(thread).await?;
    ctx.print(&view, || view.url.expose().to_owned())
}

pub(super) async fn control(ctx: &Ctx, thread: Uuid, holder: ControlHolder) -> anyhow::Result<()> {
    ctx.api.desktop_control(thread, holder.clone()).await?;
    ctx.print(&json!({ "thread_id": thread, "holder": holder }), || {
        format!("The {} has the desktop's keyboard and mouse.", holder.as_str())
    })
}
