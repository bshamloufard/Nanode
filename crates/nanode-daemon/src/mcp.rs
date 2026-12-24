//! Nanode's tools for Claude Code: an MCP server over HTTP on `127.0.0.1`,
//! served by the daemon itself (harness-claude-code.md, Nanode's tools).
//! Like Pi's extension (`extensions/nanode/index.ts`) it declares the tools
//! and forwards each call to the daemon's socket; the logic lives there.
//!
//! Only the running main `claude` may call it. Each `claude` process gets a
//! new random bearer token in its MCP configuration, which reaches it on a
//! pipe (`--mcp-config /dev/fd/4`) that it reads to the end: the token is
//! in no file, argument or environment, only in the memory of the daemon
//! and of that process. A request without it is refused (401). Calls that
//! carry it are the main agent's: the server asks the socket as root, which
//! the socket takes from anyone who is not the agent user. A call that
//! names its tool call (`task.start`, `thread.start`, `approval.request`)
//! uses the id Claude Code passes in `_meta` (`claudecode/toolUseId`): the
//! same id as the `tool_use` the core read, so the socket's `item_id` rule
//! holds.
//!
//! The protocol is MCP's streamable HTTP, without sessions or server
//! streams: each `POST /mcp` holds one JSON-RPC message and is answered
//! with one JSON body (202 and no body for a notification). `initialize`,
//! `ping`, `tools/list` and `tools/call` are served; any other request gets
//! "method not found"; `GET` (a server stream) is 405. Calls run
//! concurrently: an approval waits for the user while other tools run.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use nanode_proto::Secret;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use crate::sync::lock;
use tools::tools;

mod tools;

/// The path Claude Code posts to.
pub const PATH: &str = "/mcp";

/// The longest job a new thread takes, in bytes (as in Pi's extension).
const MAX_PROMPT: usize = 32 * 1024;

/// What a refused tool says when the daemon cannot be asked.
const UNREACHABLE: &str = "the Nanode daemon cannot be reached";

/// Where Claude Code passes the tool call's id.
const TOOL_USE_ID: &str = "claudecode/toolUseId";

/// A tool's answer: MCP content, and whether it is an error.
#[derive(Debug, PartialEq)]
struct ToolResult {
    content: Vec<Value>,
    is_error: bool,
}

impl ToolResult {
    fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![json!({"type": "text", "text": text.into()})],
            is_error: false,
        }
    }

    fn error(text: impl Into<String>) -> Self {
        Self {
            is_error: true,
            ..Self::text(text)
        }
    }

    fn to_json(&self) -> Value {
        json!({"content": self.content, "isError": self.is_error})
    }
}

/// One request to the daemon's socket: its result, or its error as text.
async fn ask(socket: &Path, method: &str, params: Value) -> Result<Value, String> {
    let mut stream = UnixStream::connect(socket)
        .await
        .map_err(|e| format!("{UNREACHABLE}: {e}"))?;
    let request = json!({"method": method, "params": params});
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .map_err(|e| format!("{UNREACHABLE}: {e}"))?;
    let mut line = String::new();
    BufReader::new(stream)
        .read_line(&mut line)
        .await
        .map_err(|e| format!("{UNREACHABLE}: {e}"))?;
    let reply: Value =
        serde_json::from_str(line.trim()).map_err(|_| "the Nanode daemon gave no answer".to_owned())?;
    if reply["ok"] == true {
        Ok(reply.get("result").cloned().unwrap_or_else(|| json!({})))
    } else {
        Err(format!(
            "{}: {}",
            reply["error"]["code"].as_str().unwrap_or("error"),
            reply["error"]["message"].as_str().unwrap_or("refused")
        ))
    }
}

/// Why a new thread's prompt is refused, as Pi's extension says it.
fn invalid_prompt(prompt: &str) -> Option<String> {
    if prompt.trim().is_empty() {
        return Some("prompt is empty: say what the thread is to do".to_owned());
    }
    (prompt.len() > MAX_PROMPT).then(|| {
        format!(
            "prompt is {} bytes, more than the {} KiB a thread takes: shorten it, and point to files instead of \
             pasting them",
            prompt.len(),
            MAX_PROMPT / 1024
        )
    })
}

/// A screen tool's answer: its text and, for a screenshot, its image.
fn screen_result(result: &Value) -> ToolResult {
    let mut out = ToolResult::text(result["text"].as_str().unwrap_or(""));
    let image = &result["image"];
    if let (Some(data), Some(mime)) = (image["data"].as_str(), image["mime_type"].as_str()) {
        out.content
            .push(json!({"type": "image", "data": data, "mimeType": mime}));
    }
    out
}

/// Runs tool `name` with `args`; `item_id` is Claude Code's id of the call.
async fn call_tool(socket: &Path, name: &str, args: Value, item_id: Option<&str>) -> ToolResult {
    let args = if args.is_object() { args } else { json!({}) };
    let with_item = |mut params: Value| {
        if let Some(id) = item_id {
            params["item_id"] = Value::String(id.to_owned());
        }
        params
    };
    let outcome = match name {
        "open_pull_request" => ask(socket, "pr.open", args).await.map(|r| {
            ToolResult::text(format!(
                "Opened pull request #{}: {}",
                r["number"],
                r["url"].as_str().unwrap_or("")
            ))
        }),
        "request_approval" => {
            let params = with_item(json!({
                "kind": args["kind"],
                "summary": args["summary"],
                "details": args.get("details").filter(|d| d.is_object()).cloned().unwrap_or_else(|| json!({})),
            }));
            ask(socket, "approval.request", params).await.map(|r| {
                ToolResult::text(if r["decision"] == "approved" {
                    "Approved."
                } else {
                    "Not approved. Do not go ahead with it."
                })
            })
        }
        "record_setup_step" => {
            let command = args["command"].as_str().unwrap_or("").to_owned();
            ask(socket, "record_setup_step", json!({"command": command}))
                .await
                .map(|_| ToolResult::text(format!("Recorded: {command}")))
        }
        "task_start" => ask(socket, "task.start", with_item(args)).await.map(|r| {
            ToolResult::text(r["text"].as_str().map_or_else(
                || format!("Started background task {}", r["task_id"]),
                str::to_owned,
            ))
        }),
        "task_output" | "task_stop" => {
            let method = if name == "task_output" {
                "task.output"
            } else {
                "task.stop"
            };
            let params = match args.get("task_id") {
                Some(id) => json!({"task_id": id}),
                None => json!({}),
            };
            ask(socket, method, params)
                .await
                .map(|r| ToolResult::text(r["text"].as_str().unwrap_or("")))
        }
        "start_thread" => {
            let prompt = args["prompt"].as_str().unwrap_or("");
            if let Some(why) = invalid_prompt(prompt) {
                return ToolResult::error(why);
            }
            let title = args["title"].as_str().unwrap_or("").trim().to_owned();
            let base = args["base_branch"].as_str().unwrap_or("").trim().to_owned();
            let mut params = json!({"title": title, "prompt": prompt});
            if !base.is_empty() {
                params["base_branch"] = Value::String(base.clone());
            }
            ask(socket, "thread.start", with_item(params)).await.map(|r| {
                let from = if base.is_empty() {
                    "this thread's base branch".to_owned()
                } else {
                    format!("branch {base}")
                };
                ToolResult::text(format!(
                    "Started thread {} (\"{title}\"). It is a separate agent on a separate machine. It starts from \
                     {from} of the repository, not from your uncommitted or unpushed files. It reports to the \
                     user; you will hear nothing back from it.",
                    r["thread_id"].as_str().unwrap_or("")
                ))
            })
        }
        "record_screen" => {
            let method = if args["action"] == "stop" {
                "record.stop"
            } else {
                "record.start"
            };
            let params = match args.get("title") {
                Some(title) => json!({"title": title}),
                None => json!({}),
            };
            ask(socket, method, params).await.map(|r| screen_result(&r))
        }
        tool if tool.starts_with("browser_") || tool.starts_with("screen_") => {
            let method = tool.replacen('_', ".", 1);
            ask(socket, &method, args).await.map(|r| screen_result(&r))
        }
        other => return ToolResult::error(format!("no tool {other}")),
    };
    outcome.unwrap_or_else(ToolResult::error)
}

/// The answer to one JSON-RPC message; `None` for a notification.
async fn answer(socket: &Path, msg: &Value) -> Option<Value> {
    let id = msg.get("id").filter(|id| !id.is_null())?.clone();
    let method = msg["method"].as_str().unwrap_or("");
    let params = &msg["params"];
    let result = match method {
        "initialize" => Ok(json!({
            // The version the client asked for: this server's tools use
            // nothing that differs between them.
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "nanode", "version": env!("CARGO_PKG_VERSION")},
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            let item_id = params["_meta"][TOOL_USE_ID].as_str();
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            Ok(call_tool(socket, name, args, item_id).await.to_json())
        }
        other => Err(json!({"code": -32601, "message": format!("method not found: {other}")})),
    };
    Some(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
    })
}

/// The MCP server: where it listens, and the bearer token the running
/// `claude` presents.
#[derive(Clone)]
pub struct Server {
    addr: SocketAddr,
    token: Arc<Mutex<Option<Secret>>>,
}

impl Server {
    /// Starts serving on a loopback port the OS picks, not one of `avoid`
    /// (the ports the firewall closes to the agent). Calls go to the
    /// daemon's socket at `socket`.
    pub async fn start(socket: PathBuf, avoid: &[u16]) -> std::io::Result<Self> {
        let listener = crate::forwarder::bind_loopback(avoid).await?;
        let server = Self {
            addr: listener.local_addr()?,
            token: Arc::new(Mutex::new(None)),
        };
        let app = Router::new()
            .route(PATH, post(post_message).fallback(not_allowed))
            .fallback(not_found)
            .with_state((server.clone(), socket));
        tokio::spawn(async move {
            if let Err(e) = axum::serve(crate::forwarder::without_nagle(listener), app).await {
                tracing::error!(error = %e, "the MCP server stopped");
            }
        });
        tracing::info!(addr = %server.addr, "MCP server listening");
        Ok(server)
    }

    /// A new token for the `claude` about to start; the last one is no
    /// longer taken.
    pub fn new_token(&self) -> Secret {
        let bytes: [u8; 32] = rand::random();
        let token = Secret::new(format!("nanode-mcp-{}", hex::encode(bytes)));
        *lock(&self.token) = Some(token.clone());
        token
    }

    /// No token is taken: the `claude` that held the last one is gone.
    pub fn revoke(&self) {
        *lock(&self.token) = None;
    }

    /// The `--mcp-config` for a `claude` holding `token`.
    pub fn config(&self, token: &Secret) -> Value {
        json!({"mcpServers": {crate::claude::MCP_SERVER: {
            "type": "http",
            "url": format!("http://{}{PATH}", self.addr),
            "headers": {"Authorization": format!("Bearer {}", token.expose())},
        }}})
    }

    fn admits(&self, headers: &HeaderMap) -> bool {
        let given = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        let held = lock(&self.token);
        match (given, held.as_ref()) {
            (Some(given), Some(held)) => same(given.as_bytes(), held.expose().as_bytes()),
            _ => false,
        }
    }
}

/// Equal, in a time that does not depend on where they differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

async fn post_message(
    State((server, socket)): State<(Server, PathBuf)>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !server.admits(&headers) {
        tracing::warn!("refused an MCP request without the running claude's token");
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Ok(msg) = serde_json::from_str::<Value>(&body) else {
        let error =
            json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}});
        return (StatusCode::BAD_REQUEST, axum::Json(error)).into_response();
    };
    match answer(&socket, &msg).await {
        Some(reply) => axum::Json(reply).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

async fn not_allowed() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

async fn not_found() -> StatusCode {
    StatusCode::NOT_FOUND
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    /// A daemon socket that answers each request with `reply(method,
    /// params)` and records what it was asked.
    fn fake_daemon(
        dir: &Path,
        reply: fn(&str, &Value) -> Value,
    ) -> (PathBuf, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
        let path = dir.join("daemon.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = seen.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let seen = kept.clone();
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut line = String::new();
                    let _ = BufReader::new(read).read_line(&mut line).await;
                    let req: Value = serde_json::from_str(&line).expect("request");
                    let answer = reply(req["method"].as_str().unwrap_or(""), &req["params"]);
                    seen.lock().expect("lock").push(req);
                    let _ = write.write_all(format!("{answer}\n").as_bytes()).await;
                });
            }
        });
        (path, seen)
    }

    /// Posts each message to a server on `socket` with the token it gave,
    /// all at once; the replies, by id (none for a notification).
    async fn exchange(socket: PathBuf, messages: &[Value]) -> Vec<Value> {
        let server = Server::start(socket, &[]).await.expect("server");
        let token = server.new_token();
        let config = server.config(&token);
        let url = config["mcpServers"]["nanode"]["url"]
            .as_str()
            .expect("url")
            .to_owned();
        let auth = config["mcpServers"]["nanode"]["headers"]["Authorization"]
            .as_str()
            .expect("auth")
            .to_owned();
        let client = reqwest::Client::new();
        let posts = messages.iter().map(|m| {
            client
                .post(&url)
                .header("authorization", &auth)
                .header("accept", "application/json, text/event-stream")
                .json(m)
                .send()
        });
        let mut replies = Vec::new();
        for response in futures_util::future::join_all(posts).await {
            let response = response.expect("post");
            if response.status() == reqwest::StatusCode::ACCEPTED {
                continue;
            }
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            replies.push(response.json::<Value>().await.expect("json"));
        }
        replies.sort_by_key(|r| r["id"].to_string());
        replies
    }

    fn reply(method: &str, params: &Value) -> Value {
        match method {
            "approval.request" => json!({"ok": true, "result": {"decision": "approved"}}),
            "task.start" => {
                json!({"ok": true, "result": {"task_id": "t-1", "text": format!("Started t-1 for {}", params["item_id"].as_str().unwrap_or(""))}})
            }
            "browser.screenshot" => {
                json!({"ok": true, "result": {"text": "1280x800", "image": {"data": "aGk=", "mime_type": "image/png"}}})
            }
            "pr.open" => {
                json!({"ok": false, "error": {"code": "invalid_request", "message": "no such branch"}})
            }
            _ => json!({"ok": true, "result": {}}),
        }
    }

    #[tokio::test]
    async fn it_speaks_mcp_and_forwards_tool_calls_to_the_socket() {
        let dir = tempfile::tempdir().expect("tmp");
        let (socket, seen) = fake_daemon(dir.path(), reply);
        let call = |id: u64, name: &str, args: Value| {
            json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                   "params": {"name": name, "arguments": args, "_meta": {TOOL_USE_ID: format!("toolu_{id}")}}})
        };
        let replies = exchange(
            socket,
            &[
                json!({"jsonrpc": "2.0", "id": "server-discover-probe-1", "method": "server/discover"}),
                json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}}}),
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
                json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
                call(2, "request_approval", json!({"kind": "deploy", "summary": "Ship it"})),
                call(3, "task_start", json!({"command": "make"})),
                call(4, "browser_screenshot", json!({})),
                call(5, "open_pull_request", json!({"title": "t", "body": "b"})),
                call(6, "start_thread", json!({"title": "t", "prompt": "  "})),
                call(7, "bash", json!({"command": "ls"})),
            ],
        )
        .await;
        let by_id = |id: Value| replies.iter().find(|r| r["id"] == id).cloned().expect("reply");
        assert_eq!(by_id(json!("server-discover-probe-1"))["error"]["code"], -32601);
        assert_eq!(by_id(json!(0))["result"]["protocolVersion"], "2025-11-25");
        let names: Vec<String> = by_id(json!(1))["result"]["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .map(|t| t["name"].as_str().unwrap_or("").to_owned())
            .collect();
        assert!(names.contains(&"task_start".to_owned()) && names.contains(&"screen_scroll".to_owned()));
        assert!(!names.iter().any(|n| n == "bash" || n == "run_subagent"));
        assert_eq!(by_id(json!(2))["result"]["content"][0]["text"], "Approved.");
        assert_eq!(
            by_id(json!(3))["result"]["content"][0]["text"],
            "Started t-1 for toolu_3"
        );
        let shot = by_id(json!(4));
        assert_eq!(
            shot["result"]["content"][1],
            json!({"type": "image", "data": "aGk=", "mimeType": "image/png"})
        );
        let pr = by_id(json!(5));
        assert_eq!(pr["result"]["isError"], true);
        assert_eq!(
            pr["result"]["content"][0]["text"],
            "invalid_request: no such branch"
        );
        assert_eq!(by_id(json!(6))["result"]["isError"], true);
        assert_eq!(by_id(json!(7))["result"]["isError"], true);
        assert_eq!(replies.len(), 9, "no answer to a notification");

        let seen = seen.lock().expect("lock").clone();
        let asked = |m: &str| seen.iter().find(|r| r["method"] == m).cloned().expect(m);
        assert_eq!(asked("approval.request")["params"]["item_id"], "toolu_2");
        assert_eq!(asked("approval.request")["params"]["details"], json!({}));
        assert_eq!(asked("task.start")["params"]["item_id"], "toolu_3");
        assert!(
            !seen.iter().any(|r| r["method"] == "thread.start"),
            "an empty prompt is refused here"
        );
    }

    #[tokio::test]
    async fn only_the_running_claudes_token_is_taken() {
        let dir = tempfile::tempdir().expect("tmp");
        let (socket, seen) = fake_daemon(dir.path(), reply);
        let server = Server::start(socket, &[]).await.expect("server");
        let url = format!("http://{}{PATH}", server.addr);
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                          "params": {"name": "request_approval", "arguments": {"kind": "k", "summary": "s"}}});
        let client = reqwest::Client::new();
        let post = |auth: Option<String>| {
            let mut request = client.post(&url).json(&call);
            if let Some(auth) = auth {
                request = request.header("authorization", auth);
            }
            request.send()
        };
        // Before any `claude` started, nothing is taken.
        assert_eq!(post(Some("Bearer ".into())).await.expect("post").status(), 401);
        let old = server.new_token();
        let new = server.new_token();
        assert_eq!(post(None).await.expect("post").status(), 401);
        assert_eq!(
            post(Some(format!("Bearer {}", old.expose())))
                .await
                .expect("post")
                .status(),
            401,
            "a token of a process before is no longer taken"
        );
        assert_eq!(
            post(Some(format!("Bearer {}x", new.expose())))
                .await
                .expect("post")
                .status(),
            401
        );
        assert!(seen.lock().expect("lock").is_empty());
        let ok = post(Some(format!("Bearer {}", new.expose())))
            .await
            .expect("post");
        assert_eq!(ok.status(), 200);
        assert_eq!(seen.lock().expect("lock").len(), 1);
        // A server stream is not offered; a revoked token is refused.
        let get = client
            .get(&url)
            .header("authorization", format!("Bearer {}", new.expose()))
            .send()
            .await
            .expect("get");
        assert_eq!(get.status(), 405);
        server.revoke();
        assert_eq!(
            post(Some(format!("Bearer {}", new.expose())))
                .await
                .expect("post")
                .status(),
            401
        );
        assert!(new.expose().len() > 64);
        assert!(!server.config(&new).to_string().is_empty());
    }

    #[tokio::test]
    async fn a_daemon_that_cannot_be_reached_is_an_error_result() {
        let dir = tempfile::tempdir().expect("tmp");
        let result = call_tool(&dir.path().join("none.sock"), "task_output", json!({}), None).await;
        assert!(result.is_error);
    }
}
