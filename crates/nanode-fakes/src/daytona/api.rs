//! The main API (`/api/…`).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use chrono::Utc;
use nix::sys::signal::Signal;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::Shared;
use super::model::{Preview, Sandbox, World, api_error, class_can_pause};
use super::procs;

type St = State<Arc<Shared>>;

const BUSY: &str = "Sandbox state change in progress";

fn not_found(path: &str, id: &str) -> Response {
    api_error(404, path, &format!("Sandbox with ID or name {id} not found"))
}

fn query_pairs(raw: Option<&str>) -> Vec<(String, String)> {
    url::form_urlencoded::parse(raw.unwrap_or("").as_bytes())
        .into_owned()
        .collect()
}

fn first<'a>(q: &'a [(String, String)], key: &str) -> Option<&'a str> {
    q.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// The fields of a create body the fake understands.
fn int_field(body: &Value, key: &str) -> Result<Option<i64>, String> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_i64()
            .or_else(|| v.as_f64().map(|f| f as i64))
            .map(Some)
            .ok_or_else(|| format!("{key} must be a number")),
    }
}

fn string_map(body: &Value, key: &str) -> Result<BTreeMap<String, String>, String> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(BTreeMap::new()),
        Some(Value::Object(m)) => m
            .iter()
            .map(|(k, v)| {
                v.as_str()
                    .map(|s| (k.clone(), s.to_owned()))
                    .ok_or_else(|| format!("{key} values must be strings"))
            })
            .collect(),
        Some(_) => Err(format!("{key} must be an object")),
    }
}

/// Inserts a bare `started` record (no directory, no processes).
pub fn insert_record(w: &mut World, name: &str, labels: BTreeMap<String, String>) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    w.next_seq += 1;
    let now = Utc::now();
    let sb = Sandbox {
        id: id.clone(),
        name: name.to_owned(),
        seq: w.next_seq,
        snapshot: "nanode-vm".into(),
        class: "linux-vm".into(),
        labels,
        env: BTreeMap::new(),
        user: "daytona".into(),
        public: false,
        target: "us".into(),
        cpu: 2,
        memory: 4,
        disk: 8,
        state: "started".into(),
        desired: "started".into(),
        error_reason: None,
        recoverable: false,
        auto_stop: 0,
        auto_pause: 0,
        auto_archive: 10080,
        auto_delete: -1,
        created_at: now,
        updated_at: now,
        last_activity: now,
        transition: None,
        gone_at: None,
        dir: None,
        pgid: None,
        anchor: None,
        sessions: BTreeMap::new(),
        owners: BTreeMap::new(),
        preview_token: uuid::Uuid::new_v4().simple().to_string(),
        create_fields: Default::default(),
    };
    w.sandboxes.insert(id.clone(), sb);
    id
}

pub async fn create(State(s): St, uri: Uri, body: Bytes) -> Response {
    let path = uri.path();
    let body: Value = match serde_json::from_slice(&body) {
        Ok(v @ Value::Object(_)) => v,
        _ => return api_error(400, path, "Request body must be a JSON object"),
    };
    let parsed = (|| -> Result<_, String> {
        let name = body.get("name").and_then(Value::as_str).map(str::to_owned);
        let snapshot = body
            .get("snapshot")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or("Guess: the fake requires a snapshot")?;
        let user = body
            .get("user")
            .and_then(Value::as_str)
            .unwrap_or("daytona")
            .to_owned();
        let labels = string_map(&body, "labels")?;
        let env = string_map(&body, "env")?;
        let target = body
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or("us")
            .to_owned();
        let public = body.get("public").and_then(Value::as_bool).unwrap_or(false);
        for k in ["cpu", "memory", "disk", "gpu"] {
            if body.get(k).is_some_and(|v| !v.is_null()) {
                return Err("Cannot specify Sandbox resources when using a snapshot".into());
            }
        }
        let nets = ["networkBlockAll", "networkAllowList", "domainAllowList"]
            .iter()
            .filter(|k| {
                body.get(**k)
                    .is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
            })
            .count();
        if nets > 1 {
            return Err(
                "networkBlockAll, networkAllowList and domainAllowList are mutually exclusive".into(),
            );
        }
        let stop = int_field(&body, "autoStopInterval")?;
        let pause = int_field(&body, "autoPauseInterval")?;
        let archive = int_field(&body, "autoArchiveInterval")?
            .map(super::model::auto_archive)
            .transpose()?;
        let delete = int_field(&body, "autoDeleteInterval")?;
        Ok((
            name, snapshot, user, labels, env, target, public, stop, pause, archive, delete,
        ))
    })();
    let (name, snapshot, user, labels, env, target, public, stop, pause, archive, delete) = match parsed {
        Ok(p) => p,
        Err(m) => return api_error(400, path, &m),
    };
    let id = uuid::Uuid::new_v4().to_string();
    let name = name.unwrap_or_else(|| id.clone());

    // Checks first, without touching the disk.
    let class = {
        let mut w = s.world();
        w.count("create");
        let Some(snap) = w.snapshot(&snapshot).cloned() else {
            return api_error(400, path, &format!("Snapshot {snapshot} not found"));
        };
        if snap.state == "inactive" {
            return api_error(400, path, &format!("Snapshot {snapshot} is inactive"));
        }
        if snap.state != "active" {
            return api_error(400, path, &format!("Snapshot {snapshot} is {}", snap.state));
        }
        if pause.unwrap_or(0) > 0 && stop.unwrap_or(0) > 0 {
            return api_error(
                400,
                path,
                "At most one of autoStopInterval and autoPauseInterval may be non-zero",
            );
        }
        // A container accepts `autoPauseInterval: 0` (seen on a real
        // account, 2026-12-04); a non-zero one is refused here by guess.
        // `Sandbox::create_fields` records whether the field was sent.
        if pause.unwrap_or(0) > 0 && !class_can_pause(&snap.class) {
            return api_error(400, path, "Auto-pause is not supported for this sandbox class");
        }
        if w.quota_exhausted {
            return api_error(
                400,
                path,
                "Total CPU limit exceeded. Maximum allowed: 10.\nTo increase concurrency limits, upgrade your organization's Tier.",
            );
        }
        snap.class
    };

    let dir = s.root.join(&id);
    if let Err(e) = procs::make_sandbox_dir(&dir, &user).await {
        return api_error(500, path, &format!("cannot make sandbox directory: {e}"));
    }

    let inserted = insert_created(
        &s,
        path,
        Created {
            id,
            name,
            snapshot,
            class,
            user,
            labels,
            env,
            target,
            public,
            stop,
            pause,
            archive,
            delete,
            dir: dir.clone(),
            create_fields: body
                .as_object()
                .map(|o| o.keys().cloned().collect())
                .unwrap_or_default(),
        },
    );
    match inserted {
        Ok(resp) => resp,
        Err(resp) => {
            let _ = tokio::fs::remove_dir_all(&dir).await;
            resp
        }
    }
}

/// A validated create.
struct Created {
    id: String,
    name: String,
    snapshot: String,
    class: String,
    user: String,
    labels: BTreeMap<String, String>,
    env: BTreeMap<String, String>,
    target: String,
    public: bool,
    stop: Option<i64>,
    pause: Option<i64>,
    archive: Option<i64>,
    delete: Option<i64>,
    dir: std::path::PathBuf,
    /// The body's top-level field names.
    create_fields: std::collections::BTreeSet<String>,
}

/// Inserts the sandbox and starts its process group; `Err` carries the
/// answer when it could not, and the caller removes the directory.
fn insert_created(s: &Shared, path: &str, c: Created) -> Result<Response, Response> {
    let Created {
        id,
        name,
        snapshot,
        class,
        user,
        labels,
        env,
        target,
        public,
        stop,
        pause,
        archive,
        delete,
        dir,
        create_fields,
    } = c;
    let mut w = s.world();
    // Guess: Daytona answers a duplicate name with 409; the code is unconfirmed.
    if w.resolve(&name).is_some() {
        return Err(api_error(
            409,
            path,
            &format!("Sandbox with name {name} already exists"),
        ));
    }
    let (anchor, pgid) = procs::spawn_anchor(&dir)
        .map_err(|e| api_error(500, path, &format!("cannot start sandbox processes: {e}")))?;
    let pausable = class_can_pause(&class);
    // Daytona's defaults when an interval is not given.
    let (auto_stop, auto_pause) = match (stop, pause) {
        (None, None) if pausable => (0, 60),
        (s, p) => (
            s.unwrap_or(if p.unwrap_or(0) > 0 { 0 } else { 15 }),
            p.unwrap_or(0),
        ),
    };
    let error_reason = w.error_next_create.take();
    w.next_seq += 1;
    let now = Utc::now();
    let mut sb = Sandbox {
        id: id.clone(),
        name,
        seq: w.next_seq,
        snapshot,
        class,
        labels,
        env,
        user,
        public,
        target,
        cpu: 2,
        memory: 4,
        disk: 8,
        state: "creating".into(),
        desired: "started".into(),
        error_reason: None,
        recoverable: false,
        auto_stop,
        auto_pause,
        // Daytona's default is 7 days.
        auto_archive: archive.unwrap_or(10080),
        auto_delete: delete.unwrap_or(-1),
        created_at: now,
        updated_at: now,
        last_activity: now,
        transition: None,
        gone_at: None,
        dir: Some(dir),
        pgid: Some(pgid),
        anchor: Some(anchor),
        sessions: BTreeMap::new(),
        owners: BTreeMap::new(),
        preview_token: uuid::Uuid::new_v4().simple().to_string(),
        create_fields,
    };
    if let Some(reason) = error_reason {
        sb.transit("creating", "error", "started", s.cfg.transition);
        sb.error_reason = Some(reason);
    } else {
        sb.transit("creating", "started", "started", s.cfg.transition);
    }
    let out = sb.json(&s.base);
    w.sandboxes.insert(id, sb);
    Ok(Json(out).into_response())
}

pub async fn get_one(State(s): St, uri: Uri, Path(id): Path<String>) -> Response {
    let w = s.world();
    match w.resolve(&id).and_then(|i| w.sandboxes.get(&i)) {
        Some(sb) => Json(sb.json(&s.base)).into_response(),
        None => not_found(uri.path(), &id),
    }
}

pub async fn list(State(s): St, uri: Uri, RawQuery(raw): RawQuery) -> Response {
    let path = uri.path();
    let q = query_pairs(raw.as_deref());
    let labels: BTreeMap<String, String> = match first(&q, "labels") {
        None => BTreeMap::new(),
        Some(j) => match serde_json::from_str(j) {
            Ok(m) => m,
            Err(_) => return api_error(400, path, "labels must be a JSON object of strings"),
        },
    };
    let limit = match first(&q, "limit").map(str::parse::<usize>) {
        None => 100,
        Some(Ok(n)) if (1..=200).contains(&n) => n,
        Some(_) => return api_error(400, path, "limit must be between 1 and 200"),
    };
    let after: u64 = match first(&q, "cursor") {
        None => 0,
        Some(c) => match base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(c)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|s| s.parse().ok())
        {
            Some(n) => n,
            None => return api_error(400, path, "Invalid cursor"),
        },
    };
    let include_errored = first(&q, "includeErroredDeleted") == Some("true");
    let states: Vec<&str> = q
        .iter()
        .filter(|(k, _)| k == "states" || k == "states[]")
        .map(|(_, v)| v.as_str())
        .collect();
    let mut w = s.world();
    w.count("list");
    let mut matching: Vec<&Sandbox> = w
        .sandboxes
        .values()
        .filter(|sb| sb.seq > after)
        .filter(|sb| labels.iter().all(|(k, v)| sb.labels.get(k) == Some(v)))
        // Guess: errored and destroyed sandboxes are hidden unless asked for.
        .filter(|sb| include_errored || !matches!(sb.state.as_str(), "destroyed" | "error" | "build_failed"))
        .filter(|sb| states.is_empty() || states.contains(&sb.state.as_str()))
        .collect();
    matching.sort_by_key(|sb| sb.seq);
    let more = matching.len() > limit;
    matching.truncate(limit);
    let next = more
        .then(|| {
            matching
                .last()
                .map(|sb| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sb.seq.to_string()))
        })
        .flatten();
    let items: Vec<Value> = matching.iter().map(|sb| sb.json(&s.base)).collect();
    Json(json!({ "items": items, "nextCursor": next })).into_response()
}

pub async fn delete(State(s): St, uri: Uri, Path(id): Path<String>) -> Response {
    let path = uri.path();
    let (resp, dir) = {
        let mut w = s.world();
        w.count("delete");
        let Some(key) = w.resolve(&id) else {
            return not_found(path, &id);
        };
        let Some(sb) = w.sandboxes.get_mut(&key) else {
            return not_found(path, &id);
        };
        if sb.is_transitional() {
            return api_error(409, path, BUSY);
        }
        if sb.state == "destroyed" {
            return Json(sb.json(&s.base)).into_response();
        }
        sb.kill_processes();
        sb.transit("destroying", "destroyed", "destroyed", s.cfg.transition);
        let dir = sb.dir.take();
        (Json(sb.json(&s.base)).into_response(), dir)
    };
    if let Some(dir) = dir {
        let _ = tokio::fs::remove_dir_all(dir).await;
    }
    resp
}

pub async fn start(State(s): St, uri: Uri, Path(id): Path<String>) -> Response {
    let path = uri.path();
    let mut w = s.world();
    w.count("start");
    let Some(key) = w.resolve(&id) else {
        return not_found(path, &id);
    };
    let Some(sb) = w.sandboxes.get_mut(&key) else {
        return not_found(path, &id);
    };
    if sb.is_transitional() {
        return api_error(409, path, BUSY);
    }
    match sb.state.as_str() {
        "started" => {}
        "paused" => {
            if let Some(pgid) = sb.pgid {
                procs::signal_group(pgid, Signal::SIGCONT);
            }
            sb.transit("resuming", "started", "started", s.cfg.transition);
        }
        "stopped" | "archived" => {
            let Some(dir) = sb.dir.clone() else {
                return api_error(500, path, "sandbox has no directory");
            };
            match procs::spawn_anchor(&dir) {
                Ok((anchor, pgid)) => {
                    sb.anchor = Some(anchor);
                    sb.pgid = Some(pgid);
                }
                Err(e) => return api_error(500, path, &format!("cannot start sandbox processes: {e}")),
            }
            sb.transit("starting", "started", "started", s.cfg.transition);
        }
        _ => return api_error(400, path, "Sandbox is not in valid state"),
    }
    Json(sb.json(&s.base)).into_response()
}

pub async fn stop(State(s): St, uri: Uri, Path(id): Path<String>) -> Response {
    let path = uri.path();
    let mut w = s.world();
    w.count("stop");
    let Some(key) = w.resolve(&id) else {
        return not_found(path, &id);
    };
    let Some(sb) = w.sandboxes.get_mut(&key) else {
        return not_found(path, &id);
    };
    if sb.is_transitional() {
        return api_error(409, path, BUSY);
    }
    if !matches!(sb.state.as_str(), "started" | "paused") {
        // The words of a real container's answer when already stopped.
        return api_error(400, path, "Sandbox is not in a stoppable state");
    }
    // Memory is lost; the disk stays. A stop changes the preview token.
    sb.kill_processes();
    sb.preview_token = uuid::Uuid::new_v4().simple().to_string();
    if sb.auto_delete == 0 {
        sb.transit("destroying", "destroyed", "destroyed", s.cfg.transition);
    } else {
        sb.transit("stopping", "stopped", "stopped", s.cfg.transition);
    }
    Json(sb.json(&s.base)).into_response()
}

pub async fn pause(State(s): St, uri: Uri, Path(id): Path<String>) -> Response {
    let path = uri.path();
    let mut w = s.world();
    w.count("pause");
    let rollback = w.rollback_next_pause;
    let Some(key) = w.resolve(&id) else {
        return not_found(path, &id);
    };
    let Some(sb) = w.sandboxes.get_mut(&key) else {
        return not_found(path, &id);
    };
    if sb.is_transitional() {
        return api_error(409, path, BUSY);
    }
    // Seen on a real container (2026-12-04): stopped, it is refused with
    // this 400; started, with the 422 below. So the state check comes first.
    if sb.state != "started" {
        return api_error(400, path, "Sandbox must be in started state to pause");
    }
    if !class_can_pause(&sb.class) {
        return api_error(422, path, "Pausing is not supported for this sandbox");
    }
    if let Some(pgid) = sb.pgid {
        procs::signal_group(pgid, Signal::SIGSTOP);
    }
    if rollback {
        sb.transit("pausing", "started", "paused", s.cfg.transition);
        if let Some(t) = sb.transition.as_mut() {
            t.rollback = true;
        }
    } else {
        sb.transit("pausing", "paused", "paused", s.cfg.transition);
    }
    let out = Json(sb.json(&s.base)).into_response();
    if rollback {
        w.rollback_next_pause = false;
    }
    out
}

pub async fn labels(State(s): St, uri: Uri, Path(id): Path<String>, body: Bytes) -> Response {
    let path = uri.path();
    let parsed: Result<BTreeMap<String, String>, String> = serde_json::from_slice::<Value>(&body)
        .map_err(|_| "Request body must be JSON".to_owned())
        .and_then(|v| string_map(&v, "labels"));
    let labels = match parsed {
        Ok(l) => l,
        Err(m) => return api_error(400, path, &m),
    };
    let mut w = s.world();
    let Some(key) = w.resolve(&id) else {
        return not_found(path, &id);
    };
    let Some(sb) = w.sandboxes.get_mut(&key) else {
        return not_found(path, &id);
    };
    sb.labels = labels.clone();
    sb.touch();
    Json(json!({ "labels": labels })).into_response()
}

#[derive(Clone, Copy)]
enum Timer {
    Stop,
    Pause,
    Archive,
    Delete,
}

fn set_timer(s: &Shared, path: &str, id: &str, minutes: &str, which: Timer) -> Response {
    let Ok(minutes) = minutes.parse::<f64>().map(|m| m as i64) else {
        return api_error(400, path, "interval must be a number");
    };
    let mut w = s.world();
    let Some(key) = w.resolve(id) else {
        return not_found(path, id);
    };
    let Some(sb) = w.sandboxes.get_mut(&key) else {
        return not_found(path, id);
    };
    match which {
        Timer::Stop => sb.auto_stop = minutes,
        Timer::Pause => {
            // Guess: the code for a non-pausable class is unconfirmed.
            if minutes > 0 && !class_can_pause(&sb.class) {
                return api_error(400, path, "Auto-pause is not supported for this sandbox class");
            }
            sb.auto_pause = minutes;
        }
        Timer::Archive => match super::model::auto_archive(minutes) {
            Ok(m) => sb.auto_archive = m,
            Err(message) => return api_error(400, path, message),
        },
        Timer::Delete => sb.auto_delete = minutes,
    }
    sb.touch();
    let status = StatusCode::from_u16(s.cfg.setter_status).unwrap_or(StatusCode::OK);
    (status, Json(sb.json(&s.base))).into_response()
}

pub async fn autostop(State(s): St, uri: Uri, Path((id, m)): Path<(String, String)>) -> Response {
    set_timer(&s, uri.path(), &id, &m, Timer::Stop)
}

pub async fn autopause(State(s): St, uri: Uri, Path((id, m)): Path<(String, String)>) -> Response {
    set_timer(&s, uri.path(), &id, &m, Timer::Pause)
}

pub async fn autoarchive(State(s): St, uri: Uri, Path((id, m)): Path<(String, String)>) -> Response {
    set_timer(&s, uri.path(), &id, &m, Timer::Archive)
}

pub async fn autodelete(State(s): St, uri: Uri, Path((id, m)): Path<(String, String)>) -> Response {
    set_timer(&s, uri.path(), &id, &m, Timer::Delete)
}

pub async fn last_activity(State(s): St, uri: Uri, Path(id): Path<String>) -> Response {
    let mut w = s.world();
    let Some(key) = w.resolve(&id) else {
        return not_found(uri.path(), &id);
    };
    if let Some(sb) = w.sandboxes.get_mut(&key) {
        sb.last_activity = Utc::now();
    }
    StatusCode::CREATED.into_response()
}

pub async fn toolbox_proxy_url(State(s): St, uri: Uri, Path(id): Path<String>) -> Response {
    let w = s.world();
    if w.resolve(&id).is_none() {
        return not_found(uri.path(), &id);
    }
    Json(json!({ "url": super::model::toolbox_base(&s.base) })).into_response()
}

fn parse_port(p: &str) -> Option<u16> {
    p.parse().ok().filter(|p| *p > 0)
}

/// The standard preview URL. Only its shape: the fake does not proxy it,
/// because the adapter must never use it (its token reaches the toolbox).
pub async fn preview_url(State(s): St, uri: Uri, Path((id, port)): Path<(String, String)>) -> Response {
    let Some(port) = parse_port(&port) else {
        return api_error(400, uri.path(), "Invalid port");
    };
    let w = s.world();
    let Some(sb) = w.resolve(&id).and_then(|k| w.sandboxes.get(&k)) else {
        return not_found(uri.path(), &id);
    };
    Json(json!({
        "sandboxId": sb.id,
        "url": format!("https://{port}-{}.preview.fake", sb.id),
        "token": sb.preview_token,
    }))
    .into_response()
}

pub async fn signed_preview_url(
    State(s): St,
    uri: Uri,
    Path((id, port)): Path<(String, String)>,
    RawQuery(raw): RawQuery,
) -> Response {
    let path = uri.path();
    let Some(port) = parse_port(&port) else {
        return api_error(400, path, "Invalid port");
    };
    let q = query_pairs(raw.as_deref());
    let secs = match first(&q, "expiresInSeconds").map(str::parse::<u64>) {
        None => 60,
        Some(Ok(n)) if (1..=86_400).contains(&n) => n,
        Some(_) => return api_error(400, path, "expiresInSeconds must be between 1 and 86400"),
    };
    let mut w = s.world();
    let Some(sid) = w.resolve(&id) else {
        return not_found(path, &id);
    };
    let token = uuid::Uuid::new_v4().simple().to_string();
    w.previews.insert(
        token.clone(),
        Preview {
            sandbox_id: sid.clone(),
            port,
            expires: Instant::now() + Duration::from_secs(secs),
            revoked: false,
        },
    );
    // The real URL is https://{port}-{token}.{proxyDomain}; the fake serves
    // it under a path of its own because it has no wildcard DNS.
    let url = format!("{}preview/{port}-{token}/", s.base);
    Json(json!({ "sandboxId": sid, "port": port, "token": token, "url": url })).into_response()
}

pub async fn expire_signed_preview_url(
    State(s): St,
    uri: Uri,
    Path((id, port, token)): Path<(String, String, String)>,
) -> Response {
    let path = uri.path();
    let mut w = s.world();
    let Some(sid) = w.resolve(&id) else {
        return not_found(path, &id);
    };
    let port = parse_port(&port);
    match w.previews.get_mut(&token) {
        Some(p) if p.sandbox_id == sid && Some(p.port) == port => p.revoked = true,
        // Guess: an unknown token is 404.
        _ => return api_error(404, path, "Signed preview URL not found"),
    }
    StatusCode::from_u16(s.cfg.setter_status)
        .unwrap_or(StatusCode::OK)
        .into_response()
}

pub async fn snapshot(State(s): St, uri: Uri, Path(id): Path<String>) -> Response {
    let w = s.world();
    match w.snapshot(&id) {
        Some(snap) => Json(snap.json()).into_response(),
        None => api_error(404, uri.path(), &format!("Snapshot {id} not found")),
    }
}

pub async fn activate_snapshot(State(s): St, uri: Uri, Path(id): Path<String>) -> Response {
    let mut w = s.world();
    let Some(name) = w.snapshot(&id).map(|s| s.name.clone()) else {
        return api_error(404, uri.path(), &format!("Snapshot {id} not found"));
    };
    w.count(&format!("activate:{name}"));
    let Some(snap) = w.snapshots.get_mut(&name) else {
        return api_error(404, uri.path(), &format!("Snapshot {id} not found"));
    };
    // Guess: activating an active snapshot is 400.
    if snap.state == "active" {
        return api_error(400, uri.path(), "Snapshot is already active");
    }
    snap.state = "active".into();
    Json(snap.json()).into_response()
}
