//! The toolbox API (`/toolbox/{sandboxId}/…`). It answers only while the
//! sandbox is `started`, as Daytona's does not while a sandbox is paused.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{FromRequest, Multipart, Path, RawQuery, Request, State};
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use super::Shared;
use super::model::{CommandRec, SessionRec, iso, toolbox_error};
use super::perms::{self, Acting};
use super::procs::{self, Launch};

type St = State<Arc<Shared>>;

/// What a toolbox call needs from a running sandbox.
struct Running {
    id: String,
    dir: PathBuf,
    user: String,
    pgid: i32,
}

fn query(raw: Option<&str>) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(raw.unwrap_or("").as_bytes())
        .into_owned()
        .collect()
}

fn running(s: &Shared, sid: &str, path: &str, method: &str) -> Result<Running, Response> {
    let w = s.world();
    let Some(sb) = w.resolve(sid).and_then(|k| w.sandboxes.get(&k)) else {
        return Err(toolbox_error(404, path, method, "sandbox not found"));
    };
    if sb.state != "started" {
        return Err(toolbox_error(
            s.cfg.toolbox_unavailable_status,
            path,
            method,
            &format!("sandbox is {}", sb.state),
        ));
    }
    match (&sb.dir, sb.pgid) {
        (Some(dir), Some(pgid)) => Ok(Running {
            id: sb.id.clone(),
            // Canonical, so the permission checks compare like with like.
            dir: std::fs::canonicalize(dir).unwrap_or_else(|_| dir.clone()),
            user: sb.user.clone(),
            pgid,
        }),
        _ => Err(toolbox_error(
            502,
            path,
            method,
            "sandbox has no machine behind it",
        )),
    }
}

impl Running {
    fn launch(&self, s: &Shared, cwd: Option<PathBuf>, envs: &BTreeMap<String, String>) -> Launch {
        let mut env = Launch::base_env(&self.dir, &self.user, &s.cfg.extra_env);
        env.extend(envs.iter().map(|(k, v)| (k.clone(), v.clone())));
        Launch {
            pgid: self.pgid,
            cwd: cwd.unwrap_or_else(|| procs::home(&self.dir, &self.user)),
            env,
        }
    }

    fn map_command(&self, s: &Shared, command: &str) -> String {
        // The sandboxes are processes on this computer: the daemon the
        // adapter starts with NANODE_FIREWALL=metadata and
        // NANODE_FIREWALL_CLOSED_PORTS must not change this computer's
        // firewall.
        let command = command
            .split(' ')
            .map(|word| match word {
                "NANODE_FIREWALL=metadata" => "NANODE_FIREWALL=off",
                w if w.starts_with("NANODE_FIREWALL_CLOSED_PORTS=") => "NANODE_FIREWALL_CLOSED_PORTS=",
                w => w,
            })
            .collect::<Vec<_>>()
            .join(" ");
        let command = &command;
        let daemon = s
            .cfg
            .daemon_bin
            .as_deref()
            .map(|b| (s.cfg.daemon_path.as_str(), b));
        procs::map_command(command, &self.dir, daemon, &s.cfg.mapped_prefixes)
    }

    fn out_file(&self, name: &str) -> PathBuf {
        procs::fake_dir(&self.dir).join("out").join(name)
    }

    fn file(&self, path: &str) -> Option<PathBuf> {
        procs::map_file_path(&self.dir, &self.user, path)
    }

    /// The file API acts as the sandbox's user (`perms.rs`).
    fn acting(&self) -> Acting<'_> {
        Acting {
            dir: &self.dir,
            user: &self.user,
        }
    }
}

/// Daytona's 400 for a file call the sandbox's user may not make, as a
/// real container answered it (2026-12-04): `bad request: <op> <path>:
/// permission denied`.
fn denied(path: &str, method: &str, op: &str, shown: &str) -> Response {
    toolbox_error(
        400,
        path,
        method,
        &format!("bad request: {op} {shown}: permission denied"),
    )
}

/// Every directory `MkdirAll` would make for `host`, outermost first.
fn missing_dirs(host: &FsPath) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut at = Some(host);
    while let Some(p) = at {
        if p.exists() {
            break;
        }
        out.push(p.to_path_buf());
        at = p.parent();
    }
    out.reverse();
    out
}

async fn read_lossy(path: &FsPath) -> String {
    tokio::fs::read(path)
        .await
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

#[derive(Deserialize)]
pub struct ExecuteBody {
    command: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    envs: Option<BTreeMap<String, String>>,
    #[serde(default)]
    timeout: Option<u64>,
}

pub async fn execute(State(s): St, uri: Uri, Path(sid): Path<String>, body: Bytes) -> Response {
    let path = uri.path();
    let rb = match running(&s, &sid, path, "POST") {
        Ok(r) => r,
        Err(e) => return e,
    };
    let Ok(req) = serde_json::from_slice::<ExecuteBody>(&body) else {
        return toolbox_error(400, path, "POST", "invalid request body");
    };
    s.world().count("execute");
    let cwd = match req.cwd.as_deref() {
        None => None,
        Some(c) => match rb.file(c) {
            Some(p) => Some(p),
            None => return toolbox_error(400, path, "POST", "invalid cwd"),
        },
    };
    let launch = rb.launch(&s, cwd, &req.envs.unwrap_or_default());
    let command = rb.map_command(&s, &req.command);
    let out = rb.out_file(&format!("exec-{}.log", uuid::Uuid::new_v4().simple()));
    let mut child = match launch.spawn(&command, &out, &out) {
        Ok(c) => c,
        Err(e) => return toolbox_error(500, path, "POST", &format!("cannot start command: {e}")),
    };
    // Daytona's default is 10 seconds.
    let limit = Duration::from_secs(req.timeout.filter(|t| *t > 0).unwrap_or(10));
    let code = match tokio::time::timeout(limit, child.wait()).await {
        Ok(Ok(status)) => procs::exit_code(status),
        Ok(Err(e)) => return toolbox_error(500, path, "POST", &format!("command failed: {e}")),
        Err(_) => {
            // Guess: Daytona kills the command on timeout; the fake kills
            // the shell (its own children stay in the sandbox's group).
            let _ = child.start_kill();
            let _ = child.wait().await;
            let _ = tokio::fs::remove_file(&out).await;
            return toolbox_error(408, path, "POST", "command execution timeout");
        }
    };
    let result = read_lossy(&out).await;
    let _ = tokio::fs::remove_file(&out).await;
    Json(json!({ "exitCode": code, "result": result })).into_response()
}

fn session_json(id: &str, s: &SessionRec) -> Value {
    json!({
        "sessionId": id,
        "commands": s.commands.iter().map(|c| json!({"id": c.id, "command": c.command, "exitCode": c.exit_code})).collect::<Vec<_>>(),
    })
}

pub async fn list_sessions(State(s): St, uri: Uri, Path(sid): Path<String>) -> Response {
    let rb = match running(&s, &sid, uri.path(), "GET") {
        Ok(r) => r,
        Err(e) => return e,
    };
    let w = s.world();
    let list: Vec<Value> = w
        .sandboxes
        .get(&rb.id)
        .map(|sb| sb.sessions.iter().map(|(k, v)| session_json(k, v)).collect())
        .unwrap_or_default();
    Json(list).into_response()
}

pub async fn create_session(State(s): St, uri: Uri, Path(sid): Path<String>, body: Bytes) -> Response {
    let path = uri.path();
    let rb = match running(&s, &sid, path, "POST") {
        Ok(r) => r,
        Err(e) => return e,
    };
    let session = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v.get("sessionId").and_then(Value::as_str).map(str::to_owned))
        .filter(|s| !s.is_empty() && !s.contains('/'));
    let Some(session) = session else {
        return toolbox_error(400, path, "POST", "sessionId is required");
    };
    let mut w = s.world();
    let Some(sb) = w.sandboxes.get_mut(&rb.id) else {
        return toolbox_error(404, path, "POST", "sandbox not found");
    };
    if sb.sessions.contains_key(&session) {
        return toolbox_error(409, path, "POST", "session already exists");
    }
    sb.sessions.insert(session, SessionRec::default());
    StatusCode::CREATED.into_response()
}

pub async fn get_session(State(s): St, uri: Uri, Path((sid, session)): Path<(String, String)>) -> Response {
    let path = uri.path();
    let rb = match running(&s, &sid, path, "GET") {
        Ok(r) => r,
        Err(e) => return e,
    };
    let w = s.world();
    match w.sandboxes.get(&rb.id).and_then(|sb| sb.sessions.get(&session)) {
        Some(sess) => Json(session_json(&session, sess)).into_response(),
        None => toolbox_error(404, path, "GET", "session not found"),
    }
}

pub async fn delete_session(
    State(s): St,
    uri: Uri,
    Path((sid, session)): Path<(String, String)>,
) -> Response {
    let path = uri.path();
    let rb = match running(&s, &sid, path, "DELETE") {
        Ok(r) => r,
        Err(e) => return e,
    };
    let mut w = s.world();
    let Some(sess) = w
        .sandboxes
        .get_mut(&rb.id)
        .and_then(|sb| sb.sessions.remove(&session))
    else {
        return toolbox_error(404, path, "DELETE", "session not found");
    };
    for c in sess.commands.iter().filter(|c| c.exit_code.is_none()) {
        if let Some(pid) = c.pid.and_then(|p| i32::try_from(p).ok()) {
            let _ =
                nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGKILL);
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionExecBody {
    command: String,
    #[serde(default)]
    run_async: Option<bool>,
    #[serde(default, rename = "async")]
    is_async: Option<bool>,
}

fn record_exit(s: &Shared, sid: &str, session: &str, cmd: &str, code: i32) {
    let mut w = s.world();
    if let Some(c) = w
        .sandboxes
        .get_mut(sid)
        .and_then(|sb| sb.sessions.get_mut(session))
        .and_then(|sess| sess.commands.iter_mut().find(|c| c.id == cmd))
    {
        c.exit_code = Some(code);
        c.pid = None;
    }
}

pub async fn session_exec(
    State(s): St,
    uri: Uri,
    Path((sid, session)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let path = uri.path();
    let rb = match running(&s, &sid, path, "POST") {
        Ok(r) => r,
        Err(e) => return e,
    };
    let Ok(req) = serde_json::from_slice::<SessionExecBody>(&body) else {
        return toolbox_error(400, path, "POST", "invalid request body");
    };
    let is_async = req.run_async.or(req.is_async).unwrap_or(false);
    let cmd_id = uuid::Uuid::new_v4().to_string();
    let stdout = rb.out_file(&format!("{cmd_id}.out"));
    let stderr = rb.out_file(&format!("{cmd_id}.err"));
    let launch = rb.launch(&s, None, &BTreeMap::new());
    let command = rb.map_command(&s, &req.command);
    // Guess: each command runs in a shell of its own; Daytona's sessions
    // keep one shell (and its working directory and variables) across
    // commands.
    let mut child = {
        let mut w = s.world();
        w.count("session_exec");
        let Some(sess) = w
            .sandboxes
            .get_mut(&rb.id)
            .and_then(|sb| sb.sessions.get_mut(&session))
        else {
            return toolbox_error(404, path, "POST", "session not found");
        };
        let child = match launch.spawn(&command, &stdout, &stderr) {
            Ok(c) => c,
            Err(e) => return toolbox_error(500, path, "POST", &format!("cannot start command: {e}")),
        };
        sess.commands.push(CommandRec {
            id: cmd_id.clone(),
            command: req.command.clone(),
            exit_code: None,
            pid: child.id(),
            stdout: stdout.clone(),
            stderr: stderr.clone(),
        });
        child
    };
    if is_async {
        let s2 = s.clone();
        let (sid2, sess2, cmd2) = (rb.id.clone(), session.clone(), cmd_id.clone());
        tokio::spawn(async move {
            if let Ok(status) = child.wait().await {
                record_exit(&s2, &sid2, &sess2, &cmd2, procs::exit_code(status));
            }
        });
        return (StatusCode::ACCEPTED, Json(json!({ "cmdId": cmd_id }))).into_response();
    }
    let code = match child.wait().await {
        Ok(status) => procs::exit_code(status),
        Err(e) => return toolbox_error(500, path, "POST", &format!("command failed: {e}")),
    };
    record_exit(&s, &rb.id, &session, &cmd_id, code);
    let out = read_lossy(&stdout).await;
    let err = read_lossy(&stderr).await;
    Json(json!({
        "cmdId": cmd_id, "exitCode": code, "output": format!("{out}{err}"), "stdout": out, "stderr": err,
    }))
    .into_response()
}

fn find_command(
    s: &Shared,
    rb: &Running,
    session: &str,
    cmd: &str,
) -> Option<(String, Option<i32>, PathBuf, PathBuf)> {
    let w = s.world();
    let c = w
        .sandboxes
        .get(&rb.id)?
        .sessions
        .get(session)?
        .commands
        .iter()
        .find(|c| c.id == cmd)?;
    Some((c.command.clone(), c.exit_code, c.stdout.clone(), c.stderr.clone()))
}

pub async fn get_command(
    State(s): St,
    uri: Uri,
    Path((sid, session, cmd)): Path<(String, String, String)>,
) -> Response {
    let path = uri.path();
    let rb = match running(&s, &sid, path, "GET") {
        Ok(r) => r,
        Err(e) => return e,
    };
    match find_command(&s, &rb, &session, &cmd) {
        Some((command, exit, _, _)) => {
            Json(json!({ "id": cmd, "command": command, "exitCode": exit })).into_response()
        }
        None => toolbox_error(404, path, "GET", "command not found"),
    }
}

pub async fn command_logs(
    State(s): St,
    uri: Uri,
    Path((sid, session, cmd)): Path<(String, String, String)>,
) -> Response {
    let path = uri.path();
    let rb = match running(&s, &sid, path, "GET") {
        Ok(r) => r,
        Err(e) => return e,
    };
    let Some((_, _, stdout, stderr)) = find_command(&s, &rb, &session, &cmd) else {
        return toolbox_error(404, path, "GET", "command not found");
    };
    let out = read_lossy(&stdout).await;
    let err = read_lossy(&stderr).await;
    Json(json!({ "output": format!("{out}{err}"), "stdout": out, "stderr": err })).into_response()
}

fn file_path(
    rb: &Running,
    q: &BTreeMap<String, String>,
    path: &str,
    method: &str,
) -> Result<(String, PathBuf), Response> {
    let Some(p) = q.get("path") else {
        return Err(toolbox_error(400, path, method, "path is required"));
    };
    match rb.file(p) {
        Some(host) => Ok((p.clone(), host)),
        None => Err(toolbox_error(400, path, method, "invalid path")),
    }
}

pub async fn upload(
    State(s): St,
    Path(sid): Path<String>,
    RawQuery(raw): RawQuery,
    req: Request,
) -> Response {
    let path = req.uri().path().to_owned();
    let rb = match running(&s, &sid, &path, "POST") {
        Ok(r) => r,
        Err(e) => return e,
    };
    let q = query(raw.as_deref());
    let (shown, host) = match file_path(&rb, &q, &path, "POST") {
        Ok(p) => p,
        Err(e) => return e,
    };
    let is_multipart = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("multipart/form-data"));
    let data: Bytes = if is_multipart {
        let mut mp = match Multipart::from_request(req, &()).await {
            Ok(m) => m,
            Err(_) => return toolbox_error(400, &path, "POST", "invalid multipart body"),
        };
        let mut found = None;
        while let Ok(Some(field)) = mp.next_field().await {
            if field.name() == Some("file") {
                match field.bytes().await {
                    Ok(b) => found = Some(b),
                    Err(_) => return toolbox_error(400, &path, "POST", "invalid multipart body"),
                }
                break;
            }
        }
        match found {
            Some(b) => b,
            None => return toolbox_error(400, &path, "POST", "field file is required"),
        }
    } else {
        match axum::body::to_bytes(req.into_body(), 64 * 1024 * 1024).await {
            Ok(b) => b,
            Err(_) => return toolbox_error(400, &path, "POST", "body too large"),
        }
    };
    // As the sandbox's user: into a directory it may write, or over a file
    // it may write.
    let me = rb.acting();
    let exists = tokio::fs::symlink_metadata(&host).await.is_ok();
    let allowed = if exists {
        me.may_write(&host)
    } else {
        me.may_create(&host)
    };
    if !allowed {
        return denied(&path, "POST", "open", &shown);
    }
    let made = host.parent().map(missing_dirs).unwrap_or_default();
    if let Some(parent) = host.parent()
        && let Err(e) = tokio::fs::create_dir_all(parent).await
    {
        return toolbox_error(
            400,
            &path,
            "POST",
            &format!("cannot create parent directory: {e}"),
        );
    }
    if let Err(e) = tokio::fs::write(&host, &data).await {
        return toolbox_error(400, &path, "POST", &format!("cannot write file: {e}"));
    }
    for d in &made {
        me.made(d);
    }
    if !exists {
        me.made(&host);
    }
    let name = host
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Json(json!({ "name": name, "path": shown, "type": "file" })).into_response()
}

pub async fn download(State(s): St, uri: Uri, Path(sid): Path<String>, RawQuery(raw): RawQuery) -> Response {
    let path = uri.path();
    let rb = match running(&s, &sid, path, "GET") {
        Ok(r) => r,
        Err(e) => return e,
    };
    let (shown, host) = match file_path(&rb, &query(raw.as_deref()), path, "GET") {
        Ok(p) => p,
        Err(e) => return e,
    };
    if host.exists() && !rb.acting().may_read(&host) {
        // As a real container answered a read of /etc/shadow.
        return toolbox_error(403, path, "GET", &format!("open {shown}: permission denied"));
    }
    match tokio::fs::read(&host).await {
        Ok(b) => ([(header::CONTENT_TYPE, "application/octet-stream")], b).into_response(),
        Err(_) => toolbox_error(404, path, "GET", "file not found"),
    }
}

pub async fn info(State(s): St, uri: Uri, Path(sid): Path<String>, RawQuery(raw): RawQuery) -> Response {
    let path = uri.path();
    let rb = match running(&s, &sid, path, "GET") {
        Ok(r) => r,
        Err(e) => return e,
    };
    let (shown, host) = match file_path(&rb, &query(raw.as_deref()), path, "GET") {
        Ok(p) => p,
        Err(e) => return e,
    };
    if !rb.acting().may_reach(&host) {
        return toolbox_error(403, path, "GET", &format!("stat {shown}: permission denied"));
    }
    let Ok(meta) = tokio::fs::metadata(&host).await else {
        return toolbox_error(404, path, "GET", "file not found");
    };
    let owner = rb.acting().owner(&host);
    let perm = meta.permissions().mode() & 0o7777;
    let modified: DateTime<Utc> = meta.modified().map(DateTime::from).unwrap_or_else(|_| Utc::now());
    Json(json!({
        "name": host.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        "isDir": meta.is_dir(), "size": meta.len(), "mode": format!("{perm:o}"),
        "permissions": format!("{perm:04o}"), "owner": owner, "group": owner,
        "modTime": modified.to_rfc2822(), "modifiedAt": iso(modified),
    }))
    .into_response()
}

fn parse_mode(m: &str) -> Option<u32> {
    u32::from_str_radix(m.trim_start_matches("0o"), 8)
        .ok()
        .filter(|m| *m <= 0o7777)
}

pub async fn folder(State(s): St, uri: Uri, Path(sid): Path<String>, RawQuery(raw): RawQuery) -> Response {
    let path = uri.path();
    let rb = match running(&s, &sid, path, "POST") {
        Ok(r) => r,
        Err(e) => return e,
    };
    let q = query(raw.as_deref());
    let (shown, host) = match file_path(&rb, &q, path, "POST") {
        Ok(p) => p,
        Err(e) => return e,
    };
    let Some(mode) = parse_mode(q.get("mode").map(String::as_str).unwrap_or("0755")) else {
        return toolbox_error(400, path, "POST", "invalid mode");
    };
    // `MkdirAll` as the sandbox's user: an existing directory is left as
    // it is; a missing one needs a writable parent.
    let me = rb.acting();
    let made = missing_dirs(&host);
    if made.is_empty() {
        return StatusCode::CREATED.into_response();
    }
    if !me.may_create(&host) {
        return denied(path, "POST", "mkdir", &shown);
    }
    if let Err(e) = tokio::fs::create_dir_all(&host).await {
        return toolbox_error(400, path, "POST", &format!("cannot create folder: {e}"));
    }
    for d in &made {
        me.made(d);
        if let Err(e) = tokio::fs::set_permissions(d, std::fs::Permissions::from_mode(mode)).await {
            return toolbox_error(400, path, "POST", &format!("cannot set mode: {e}"));
        }
    }
    StatusCode::CREATED.into_response()
}

/// `POST /files/move?source=&destination=`, as Daytona's daemon answers
/// it: 404 when the source or the destination's directory is missing, 409
/// when the destination exists (it never replaces), else a rename.
pub async fn move_file(State(s): St, uri: Uri, Path(sid): Path<String>, RawQuery(raw): RawQuery) -> Response {
    let path = uri.path();
    let rb = match running(&s, &sid, path, "POST") {
        Ok(r) => r,
        Err(e) => return e,
    };
    let q = query(raw.as_deref());
    let (Some(source), Some(dest)) = (q.get("source"), q.get("destination")) else {
        return toolbox_error(400, path, "POST", "source and destination paths are required");
    };
    let shown_dest = dest.clone();
    let (Some(source), Some(dest)) = (rb.file(source), rb.file(dest)) else {
        return toolbox_error(400, path, "POST", "invalid path");
    };
    let me = rb.acting();
    if !me.may_reach(&source) {
        return toolbox_error(404, path, "POST", "source not found");
    }
    if tokio::fs::symlink_metadata(&source).await.is_err() {
        return toolbox_error(404, path, "POST", "source not found");
    }
    if dest.parent().is_none_or(|p| !p.is_dir()) {
        return toolbox_error(404, path, "POST", "destination directory not found");
    }
    if tokio::fs::symlink_metadata(&dest).await.is_ok() {
        return toolbox_error(409, path, "POST", "destination already exists");
    }
    // As the sandbox's user: both directories must be writable (a real
    // container answered "failed to move file: open /run/x.json:
    // permission denied").
    let writable = |p: &PathBuf| p.parent().is_some_and(|d| me.may_write_in(d));
    if !writable(&source) || !writable(&dest) {
        return toolbox_error(
            400,
            path,
            "POST",
            &format!("bad request: failed to move file: open {shown_dest}: permission denied"),
        );
    }
    if let Err(e) = tokio::fs::rename(&source, &dest).await {
        return toolbox_error(400, path, "POST", &format!("failed to move file: {e}"));
    }
    perms::rename(&rb.dir, &source, &dest);
    let mut w = s.world();
    w.count("files.move");
    StatusCode::OK.into_response()
}

/// `DELETE /files?path=&recursive=`: 404 when missing, 400 for a directory
/// without `recursive=true`, else 204.
pub async fn delete_file(
    State(s): St,
    uri: Uri,
    Path(sid): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    let path = uri.path();
    let rb = match running(&s, &sid, path, "DELETE") {
        Ok(r) => r,
        Err(e) => return e,
    };
    let q = query(raw.as_deref());
    let (shown, host) = match file_path(&rb, &q, path, "DELETE") {
        Ok(p) => p,
        Err(e) => return e,
    };
    let me = rb.acting();
    if !me.may_reach(&host) {
        return toolbox_error(404, path, "DELETE", "file not found");
    }
    let Ok(meta) = tokio::fs::symlink_metadata(&host).await else {
        return toolbox_error(404, path, "DELETE", "file not found");
    };
    if host.parent().is_none_or(|d| !me.may_write_in(d)) {
        return denied(path, "DELETE", "remove", &shown);
    }
    let removed = if meta.is_dir() {
        if q.get("recursive").map(String::as_str) != Some("true") {
            return toolbox_error(
                400,
                path,
                "DELETE",
                "cannot delete directory without recursive flag",
            );
        }
        tokio::fs::remove_dir_all(&host).await
    } else {
        tokio::fs::remove_file(&host).await
    };
    if let Err(e) = removed {
        return toolbox_error(400, path, "DELETE", &e.to_string());
    }
    perms::forget(&rb.dir, &host);
    StatusCode::NO_CONTENT.into_response()
}

pub async fn permissions(
    State(s): St,
    uri: Uri,
    Path(sid): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    let path = uri.path();
    let rb = match running(&s, &sid, path, "POST") {
        Ok(r) => r,
        Err(e) => return e,
    };
    let q = query(raw.as_deref());
    let (shown, host) = match file_path(&rb, &q, path, "POST") {
        Ok(p) => p,
        Err(e) => return e,
    };
    let me = rb.acting();
    if !me.may_reach(&host) || tokio::fs::metadata(&host).await.is_err() {
        return toolbox_error(
            404,
            path,
            "POST",
            &format!("stat {shown}: no such file or directory"),
        );
    }
    // As a real container did it: the mode first, then the owner, each
    // as the sandbox's user, each a 403 when Linux would refuse it (so a
    // refused owner change can leave the new mode behind).
    if let Some(m) = q.get("mode") {
        let Some(mode) = parse_mode(m) else {
            return toolbox_error(400, path, "POST", "invalid mode");
        };
        if !me.may_chmod(&host) {
            return toolbox_error(
                403,
                path,
                "POST",
                &format!("failed to change mode for {shown}: chmod {shown}: operation not permitted"),
            );
        }
        if let Err(e) = tokio::fs::set_permissions(&host, std::fs::Permissions::from_mode(mode)).await {
            return toolbox_error(400, path, "POST", &format!("cannot set mode: {e}"));
        }
    }
    if let Some(owner) = q.get("owner").filter(|o| !o.is_empty()) {
        if !me.may_chown(&host, owner) {
            return toolbox_error(
                403,
                path,
                "POST",
                &format!("failed to change ownership for {shown}: chown {shown}: operation not permitted"),
            );
        }
        if let Err(e) = perms::record(&rb.dir, &host, owner) {
            return toolbox_error(500, path, "POST", &format!("cannot record the owner: {e}"));
        }
    }
    StatusCode::OK.into_response()
}
