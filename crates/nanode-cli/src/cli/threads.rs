//! `nanode threads`.

use std::process::ExitCode;

use super::Ctx;
use crate::output::{self, json_line, line};

pub(super) async fn threads(ctx: &Ctx, all: bool) -> anyhow::Result<ExitCode> {
    let list = ctx.api.threads(all).await?;
    if ctx.json {
        json_line(&serde_json::to_value(&list)?);
        return Ok(ExitCode::SUCCESS);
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
    Ok(ExitCode::SUCCESS)
}
