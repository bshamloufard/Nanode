//! `fs.read` and `git.diff` (daemon-protocol.md, Files and diffs).
//!
//! Both are carried out as the agent user, the way the capsule reads the
//! workspace: the agent controls every path in it, so a reader running as
//! root could be pointed anywhere. A file is read by `nanoded agent-op`
//! ([`read`]); git runs through [`Git`], as the agent user.
//!
//! git's configuration in a repository is the agent's. A diff turns off
//! what would make git start another program: external diff drivers and
//! text conversion (`--no-ext-diff`, `--no-textconv`), the pager, hooks,
//! the file-system monitor, every filter driver the configuration names
//! (their `clean`, `smudge` and `process` are set empty), and every
//! transport (`protocol.allow=never`, so a partial clone cannot fetch).
//! What still runs is git itself, as the agent user.

mod diff;
mod read;

use std::time::Duration;

use nanode_proto::ErrorInfo;
use nanode_proto::codes;
use nanode_proto::daemon::{ControlCall, ControlRequest, DaemonToControl, RequestId, Response};
use serde_json::Value;
use tokio::sync::Semaphore;

use crate::capsule::Ctx;
use crate::uplink::Uplink;

use diff::git_diff;
pub use diff::remove_index_copies;
use read::fs_read;
pub use read::{ReadRequest, read};

/// How long a read or a whole diff may take.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const DIFF_TIMEOUT: Duration = Duration::from_secs(60);

/// Reads and diffs at a time; more wait their turn.
static AT_ONCE: Semaphore = Semaphore::const_new(4);

/// Answers `fs.read` or `git.diff` in a task of its own, on the connection
/// it came on. Results are scrubbed of every secret before they leave.
pub fn serve(ctx: Option<Ctx>, req: ControlRequest, link: Option<Uplink>) {
    let id = req.id;
    tokio::spawn(async move {
        let res = match ctx {
            None => Response::failure(
                id,
                ErrorInfo::new(codes::UNAVAILABLE, "the machine is not set up yet"),
            ),
            Some(ctx) => answer(&ctx, id, req.call).await,
        };
        if let Some(link) = link {
            let _ = link.send(DaemonToControl::Res(res));
        }
    });
}

async fn answer(ctx: &Ctx, id: RequestId, call: ControlCall) -> Response {
    let (limit, work) = match call {
        ControlCall::FsRead(params) => (READ_TIMEOUT, Work::Read(params.path, params.max_bytes)),
        ControlCall::GitDiff(_) => (DIFF_TIMEOUT, Work::Diff),
        other => {
            return Response::failure(
                id,
                ErrorInfo::new(
                    codes::UNKNOWN_METHOD,
                    format!("{} is not served here", other.tag()),
                ),
            );
        }
    };
    // Children are killed when the work is dropped at its deadline.
    let outcome = tokio::time::timeout(limit, async {
        let _turn = AT_ONCE.acquire().await.map_err(|_| busy())?;
        match work {
            Work::Read(path, max_bytes) => fs_read(ctx, &path, max_bytes).await,
            Work::Diff => git_diff(ctx)
                .await
                .map(|d| serde_json::to_value(d).unwrap_or(Value::Null)),
        }
    })
    .await
    .unwrap_or_else(|_| {
        Err(ErrorInfo::new(
            codes::UNAVAILABLE,
            format!("took longer than {}s", limit.as_secs()),
        ))
    });
    match outcome {
        Ok(result) => Response {
            id,
            ok: true,
            result: Some(ctx.redactor.json(&result)),
            error: None,
        },
        Err(mut e) => {
            e.message = ctx.redactor.text(&e.message);
            Response::failure(id, e)
        }
    }
}

enum Work {
    Read(String, Option<u64>),
    Diff,
}

fn busy() -> ErrorInfo {
    ErrorInfo::new(codes::UNAVAILABLE, "the daemon is stopping")
}

fn not_found() -> ErrorInfo {
    ErrorInfo::new(codes::PATH_NOT_FOUND, "no such path in the workspace")
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod timing;
