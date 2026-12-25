//! The daemon's local socket, `$NANODE_HOME/run/daemon.sock`: JSON lines,
//! one request and one response per connection. Nanode's extension and the
//! git credential helper use it; the daemon answers.
//!
//! Request: `{"method": "...", "params": {...}}`. Response:
//! `{"ok": true, "result": {...}}` or
//! `{"ok": false, "error": {"code": "...", "message": "..."}}`.
//!
//! `bash.run` (`command`, `timeout_secs?`) is the one method answered with
//! more than one line, by the terminals (`term/agent.rs`): `{"delta": "…"}`
//! lines, then the response. Closing the connection before the last line
//! aborts the command.
//!
//! `task.start`, `task.output` and `task.stop` are answered by the
//! background tasks (`tasks.rs`), and so is `notes.settle`, which may wait
//! long before it answers; closing the connection gives up that wait.
//!
//! `agent.run` is answered by the subagents (`agents.rs`), once the child
//! has ended; closing the connection before that aborts it.
//!
//! Every method but [`OPEN_TO_ANY`] is taken only from the main Pi's own
//! process (its extension), by the connection's peer credentials: any
//! process of the agent user can connect (a subagent, a command the agent
//! runs), and none of them may use the user's shared terminal, take the
//! main agent's notices, stop its tasks, ask approvals or the screen. A
//! caller that is not the agent user (root's tools) is outside the agent's
//! reach and is taken, and so is the daemon's own process (its MCP server
//! for Claude Code, `mcp.rs`, which has checked its caller's token); when
//! the agent runs as the daemon's own user
//! (allowed in development only) nothing tells the callers apart, and every
//! one is taken.
//!
//! `agent.run`, `thread.start` and `task.start` are the main agent's alone
//! besides: their `item_id` must name a running tool call of the main Pi of
//! the right tool, not named before (`calls.rs`); anything else is refused.
//!
//! `thread.start` is held like `agent.run`: closing the connection before
//! the answer gives up the wait (an abort); the request to the control
//! plane goes on to its deadline, under its key.
//!
//! Methods (answered by the daemon's core):
//!
//! | `method` | `params` | `result` |
//! |---|---|---|
//! | `git.credential` | `protocol`, `host` | `username`, `password`, `expires_at`; `{}` for any host but the git proxy's |
//! | `pr.open` | `title`, `body`, `head?`, `base?`, `draft?` | `url`, `number` |
//! | `approval.request` | `kind`, `summary`, `details`, `item_id?` | `decision`, once decided |
//! | `bash.check` | `command` | `block` and, when it blocks, `reason` |
//! | `record_setup_step` | `command` | `recorded`, and `new`: false when it was recorded before |
//! | `notes.take` | `at` (`tool` or `start`), `record?` (default true) | `text`: a recording's note and the background tasks' notices, empty for none |
//! | `thread.start` | `title`, `prompt`, `base_branch?`, `item_id` | `thread_id` |
//! | `browser.*`, `screen.*`, `record.*` | see `tools.rs` | `text`, and `image` for a screenshot |

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nanode_proto::{ErrorInfo, codes};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};

use crate::agents::{self, Agents};
use crate::calls::{Calls, SEEN_WAIT};
use crate::tasks::{self, Tasks};
use crate::term::{self, Terminals};
use crate::users::Runner;

/// The longest request line accepted.
const MAX_REQUEST: u64 = 1024 * 1024;

/// The methods any process may ask, not only the main Pi's: git's
/// credential helper (any git the agent runs, a subagent's included, asks
/// it), and the push pre-check, which a subagent's extension asks too and
/// which only says whether a command would be refused.
pub const OPEN_TO_ANY: &[&str] = &["git.credential", "bash.check"];

/// A request read from the socket.
#[derive(Debug, Deserialize, Serialize)]
pub struct LocalRequest {
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// The answer to a [`LocalRequest`].
pub type LocalReply = Result<Value, ErrorInfo>;

/// A request on its way to the core, with where its answer goes.
pub struct Incoming {
    pub request: LocalRequest,
    pub reply: oneshot::Sender<LocalReply>,
}

/// Who answers what the socket is asked.
pub struct Services {
    pub core: mpsc::UnboundedSender<Incoming>,
    pub terms: Terminals,
    pub tasks: Tasks,
    pub agents: Agents,
    pub calls: Calls,
}

/// Path of the socket.
pub fn path(home: &Path) -> PathBuf {
    crate::files::run_dir(home).join("daemon.sock")
}

/// Starts serving the socket: mode 0600, owned by the user the agent's
/// processes run as.
pub fn serve(home: &Path, runner: &Runner, services: Services) -> anyhow::Result<()> {
    let path = path(home);
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(anyhow::anyhow!("removing an old {}: {e}", path.display())),
    }
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    runner.give(&path)?;
    let agent_uid = runner.user().map(|u| u.uid);
    if agent_uid.is_none() {
        tracing::warn!("the agent runs as the daemon's own user: the socket cannot tell its callers apart");
    }
    let services = Arc::new(services);
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let services = Arc::clone(&services);
                    tokio::spawn(async move {
                        if let Err(e) = serve_one(stream, agent_uid, &services).await {
                            tracing::debug!(error = %e, "a local socket connection failed");
                        }
                    });
                }
                Err(e) => {
                    tracing::warn!(error = %e, "accepting on the local socket");
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        }
    });
    Ok(())
}

async fn serve_one(stream: UnixStream, agent_uid: Option<u32>, services: &Services) -> std::io::Result<()> {
    let Services {
        terms,
        tasks,
        agents,
        calls,
        ..
    } = services;
    let peer = stream.peer_cred().ok().map(|c| (c.uid(), c.pid()));
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    let mut read = BufReader::new(read.take(MAX_REQUEST));
    read.read_line(&mut line).await?;
    let request = match read_request(&line, peer, agent_uid, calls) {
        Ok(request) => request,
        Err(e) => return write_reply(&mut write, Err(e)).await,
    };
    // These write their answers themselves, and watch for a client that
    // closes its side.
    match request.method.as_str() {
        term::BASH_RUN => return term::serve_bash_run(terms, request.params, read, write).await,
        tasks::SETTLE => return tasks::serve_settle(tasks, request.params, read, write).await,
        // Started from this worker thread: a child dies with the thread
        // that started it (`setpriv --pdeathsig`), and runtime workers live
        // as long as the daemon.
        agents::RUN => return agents::serve_run(agents, calls, request.params, read, write).await,
        _ => {}
    }
    let reply = match main_agents_only(calls, &request).await {
        Err(e) => Err(e),
        Ok(()) if tasks::serves(&request.method) => tasks.call(&request.method, &request.params).await,
        Ok(()) if request.method == "thread.start" => {
            let answer = ask_core(services, request);
            // Closed first: the tool call was aborted. The waiter goes; the
            // request goes on.
            tokio::select! {
                reply = answer => reply,
                () = closed(&mut read) => return Ok(()),
            }
        }
        Ok(()) => ask_core(services, request).await,
    };
    write_reply(&mut write, reply).await
}

/// The request in `line`, when this peer may ask it.
fn read_request(
    line: &str,
    peer: Option<(u32, Option<i32>)>,
    agent_uid: Option<u32>,
    calls: &Calls,
) -> Result<LocalRequest, ErrorInfo> {
    let request: LocalRequest = serde_json::from_str(line.trim())
        .map_err(|e| ErrorInfo::new(codes::INVALID_REQUEST, format!("not a request: {e}")))?;
    if may_ask(&request.method, peer, agent_uid, calls) {
        return Ok(request);
    }
    tracing::warn!(
        method = %request.method,
        uid = ?peer.map(|p| p.0),
        pid = ?peer.and_then(|p| p.1),
        "refused a socket request that is not from the main agent's harness"
    );
    Err(ErrorInfo::new(
        codes::INVALID_REQUEST,
        format!(
            "`{}` is the main agent's alone: this connection is not from its harness (a subagent or another \
             program cannot ask it)",
            request.method
        ),
    ))
}

/// Sends `request` to the core at once; the future is its answer.
fn ask_core(services: &Services, request: LocalRequest) -> impl Future<Output = LocalReply> + use<> {
    let (reply, answer) = oneshot::channel();
    let sent = services.core.send(Incoming { request, reply }).is_ok();
    async move {
        if !sent {
            return Err(ErrorInfo::new(codes::INTERNAL, "the daemon is stopping"));
        }
        answer
            .await
            .unwrap_or_else(|_| Err(ErrorInfo::new(codes::INTERNAL, "the daemon dropped the request")))
    }
}

/// Writes a request's one answer, and closes this side.
pub async fn write_reply<W: AsyncWrite + Unpin>(write: &mut W, reply: LocalReply) -> std::io::Result<()> {
    let body = match reply {
        Ok(result) => json!({"ok": true, "result": result}),
        Err(error) => json!({"ok": false, "error": error}),
    };
    write.write_all(format!("{body}\n").as_bytes()).await?;
    write.shutdown().await
}

/// Whether the connection's peer (`uid`, `pid`) may ask `method`: one of
/// [`OPEN_TO_ANY`], or the running main Pi, or a caller that is not the
/// agent user. With no agent user of its own (`agent_uid` `None`: the agent
/// runs as the daemon's user, in development) every caller may.
fn may_ask(method: &str, peer: Option<(u32, Option<i32>)>, agent_uid: Option<u32>, calls: &Calls) -> bool {
    if OPEN_TO_ANY.contains(&method) {
        return true;
    }
    let Some(agent_uid) = agent_uid else {
        return true;
    };
    match peer {
        Some((uid, _)) if uid != agent_uid => true,
        Some((_, Some(pid))) if u32::try_from(pid).is_ok_and(|p| p == std::process::id()) => true,
        Some((_, pid)) => calls.is_main(pid),
        None => false,
    }
}

/// Resolves when the other side closes its end (or the connection fails);
/// what it sends meanwhile is dropped.
pub async fn closed<R: AsyncRead + Unpin>(read: &mut R) {
    let mut buf = [0u8; 256];
    while let Ok(n) = read.read(&mut buf).await {
        if n == 0 {
            return;
        }
    }
}

/// The tool call a method that only the main agent may ask must name.
fn owning_tool(method: &str) -> Option<&'static str> {
    match method {
        "task.start" => Some("task_start"),
        "thread.start" => Some("start_thread"),
        _ => None,
    }
}

/// Refuses `task.start` and `thread.start` unless their `item_id` names a
/// running tool call of the main agent's, of the method's tool, that no
/// such request named before (`calls.rs`): a subagent, or any process of
/// the agent user, cannot ask them.
async fn main_agents_only(calls: &Calls, request: &LocalRequest) -> Result<(), ErrorInfo> {
    let Some(tool) = owning_tool(&request.method) else {
        return Ok(());
    };
    let id = request
        .params
        .get("item_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    calls.claim(id, tool, SEEN_WAIT).await
}

/// Asks the daemon over its socket; its answer line, whatever it says. An
/// error of the kind `InvalidData`: the answer is not JSON.
pub async fn call(socket: &Path, method: &str, params: Value) -> std::io::Result<Value> {
    let mut stream = UnixStream::connect(socket).await?;
    let request = json!({"method": method, "params": params});
    stream.write_all(format!("{request}\n").as_bytes()).await?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).await?;
    serde_json::from_str(line.trim()).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// `nanoded git-credential --socket <path> <get|store|erase>`: git's
/// credential-helper protocol on stdin and stdout. `get` asks the daemon
/// and prints nothing when it has no answer; `store` and `erase` do nothing.
pub async fn git_credential(socket: &Path, action: &str) -> std::process::ExitCode {
    let mut input = String::new();
    let _ = tokio::io::stdin()
        .take(MAX_REQUEST)
        .read_to_string(&mut input)
        .await;
    if action != "get" {
        return std::process::ExitCode::SUCCESS;
    }
    let mut params = serde_json::Map::new();
    for line in input.lines() {
        if let Some((k, v)) = line.split_once('=') {
            params.insert(k.to_owned(), Value::String(v.to_owned()));
        }
    }
    let answer = match call(socket, "git.credential", Value::Object(params)).await {
        Ok(answer) => answer,
        Err(e) => {
            eprintln!("nanoded git-credential: cannot ask the daemon: {e}");
            return std::process::ExitCode::SUCCESS;
        }
    };
    let result = &answer["result"];
    if let (Some(user), Some(password)) = (result["username"].as_str(), result["password"].as_str()) {
        let mut out = format!("username={user}\npassword={password}\n");
        if let Some(expiry) = result["expires_at_unix"].as_i64() {
            out.push_str(&format!("password_expiry_utc={expiry}\n"));
        }
        let mut stdout = tokio::io::stdout();
        let _ = stdout.write_all(out.as_bytes()).await;
        let _ = stdout.flush().await;
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_main_pi_asks_the_agents_methods() {
        let calls = Calls::default();
        calls.set_main_pid(Some(100));
        let agent = Some(1000);
        // The main Pi: anything.
        for method in [
            "bash.run",
            "notes.take",
            "task.stop",
            "agent.run",
            "pr.open",
            "browser.open",
        ] {
            assert!(
                may_ask(method, Some((1000, Some(100))), agent, &calls),
                "{method}"
            );
        }
        // Another process of the agent user (a subagent, a command): only
        // the open methods.
        for method in [
            "bash.run",
            "notes.take",
            "notes.settle",
            "task.stop",
            "agent.run",
            "record.start",
        ] {
            assert!(
                !may_ask(method, Some((1000, Some(101))), agent, &calls),
                "{method}"
            );
            assert!(!may_ask(method, Some((1000, None)), agent, &calls), "{method}");
            assert!(!may_ask(method, None, agent, &calls), "{method}");
        }
        for method in OPEN_TO_ANY {
            assert!(
                may_ask(method, Some((1000, Some(101))), agent, &calls),
                "{method}"
            );
        }
        // Root's own tools, outside the agent's reach.
        assert!(may_ask("notes.take", Some((0, Some(5))), agent, &calls));
        // The daemon's own process (its MCP server), whatever its user.
        let own = Some(std::process::id() as i32);
        assert!(may_ask("approval.request", Some((1000, own)), agent, &calls));
        // No Pi runs: nobody of the agent user is the main agent.
        calls.set_main_pid(None);
        assert!(!may_ask("notes.take", Some((1000, Some(100))), agent, &calls));
        // The agent runs as the daemon's own user: nothing tells callers apart.
        assert!(may_ask("notes.take", Some((1000, Some(101))), None, &calls));
    }
}
