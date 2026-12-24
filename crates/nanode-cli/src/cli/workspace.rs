//! What is in an awake thread's machine: its files, its changes and its
//! background tasks.

use std::io::Write as _;
use std::process::ExitCode;

use anyhow::bail;
use nanode_proto::client::{FileKind, FilesResult};
use uuid::Uuid;

use super::Ctx;
use super::args::TaskAction;
use crate::output::{self, json_line, line};

pub(super) async fn files(ctx: &Ctx, thread: Uuid, path: Option<&str>) -> anyhow::Result<ExitCode> {
    let result = ctx.api.files(thread, path).await?;
    if ctx.json {
        json_line(&serde_json::to_value(&result)?);
        return Ok(ExitCode::SUCCESS);
    }
    match result {
        FilesResult::Directory(listing) => {
            for entry in &listing.entries {
                let size = entry.bytes.map(|b| b.to_string()).unwrap_or_default();
                let slash = if entry.kind == FileKind::Directory {
                    "/"
                } else {
                    ""
                };
                line(&format!(
                    "{:<9} {size:>10}  {}{slash}",
                    entry.kind.as_str(),
                    entry.name
                ));
            }
            if listing.truncated {
                eprintln!("(more entries than were listed)");
            }
        }
        FilesResult::File(file) => match &file.text {
            Some(text) => {
                let mut out = std::io::stdout().lock();
                out.write_all(text.as_bytes())?;
                out.flush()?;
                if file.truncated {
                    eprintln!("\n(cut: the file has {} bytes)", file.bytes);
                }
            }
            None => line(&format!("{}: not text, {} bytes", file.path, file.bytes)),
        },
    }
    Ok(ExitCode::SUCCESS)
}

pub(super) async fn diff(ctx: &Ctx, thread: Uuid) -> anyhow::Result<ExitCode> {
    let result = ctx.api.diff(thread).await?;
    if ctx.json {
        json_line(&serde_json::to_value(&result)?);
        return Ok(ExitCode::SUCCESS);
    }
    if result.repos.is_empty() {
        line("No repository in the workspace.");
    }
    for repo in &result.repos {
        line(&format!("== {} (against {})", repo.path, repo.base));
        let mut out = std::io::stdout().lock();
        out.write_all(repo.diff.as_bytes())?;
        out.flush()?;
        if repo.truncated {
            eprintln!("(the diff of {} was cut)", repo.path);
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub(super) async fn tasks(ctx: &Ctx, thread: Uuid) -> anyhow::Result<ExitCode> {
    let list = ctx.api.tasks(thread).await?;
    if ctx.json {
        json_line(&serde_json::to_value(&list)?);
        return Ok(ExitCode::SUCCESS);
    }
    if list.tasks.is_empty() {
        line("No background task.");
    }
    let now = chrono::Utc::now();
    for task in &list.tasks {
        line(&output::task_row(task, now));
    }
    Ok(ExitCode::SUCCESS)
}

pub(super) async fn task_command(ctx: &Ctx, action: TaskAction) -> anyhow::Result<ExitCode> {
    match action {
        TaskAction::Output {
            thread,
            task,
            offset,
            limit,
        } => {
            check_task_id(&task)?;
            let out = ctx.api.task_output(thread, &task, offset, limit).await?;
            if ctx.json {
                json_line(&serde_json::to_value(&out)?);
                return Ok(ExitCode::SUCCESS);
            }
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(out.text.as_bytes())?;
            stdout.flush()?;
            if out.next_offset < out.total_bytes {
                eprintln!(
                    "(more: {} of {} bytes read; --offset {} reads on)",
                    out.next_offset, out.total_bytes, out.next_offset
                );
            }
        }
        TaskAction::Stop { thread, task } => {
            check_task_id(&task)?;
            let stopped = ctx.api.task_stop(thread, &task).await?;
            if ctx.json {
                json_line(&serde_json::to_value(&stopped)?);
            } else {
                line(&output::task_row(&stopped.task, chrono::Utc::now()));
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The server checks task ids too; checking here gives a plain message for
/// one that cannot be a task's. `.` and `..` would be taken as steps of the
/// URL's path, not as a segment, and change the route.
pub(super) fn check_task_id(task: &str) -> anyhow::Result<()> {
    if !nanode_proto::common::is_valid_opaque_id(task)
        || task.chars().any(|c| c.is_ascii_control())
        || task == "."
        || task == ".."
    {
        bail!("{task:?} is not a task id: `nanode tasks <thread>` lists them");
    }
    Ok(())
}
