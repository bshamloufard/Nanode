//! The daemon's WebSocket: `hello` and `welcome`, what is recorded of what
//! the daemon sends, and the answers to its requests.

use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use nanode_proto::daemon::{
    ApprovalRequestResult, CapsuleBeginResult, CapsuleCommitResult, ControlToDaemon, DaemonCall,
    DaemonConfig, DaemonToControl, EventAck, GitUser, MissingBlob, PrOpenResult, Response as Res,
    SecretValue, SecretsListResult, Welcome,
};
use nanode_proto::{ErrorInfo, Secret};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{Cp, lock};
use crate::common::model::{MODEL, OTHER_MODEL};

pub(super) enum Out {
    Msg(Box<ControlToDaemon>),
    /// A binary frame (terminal input).
    Binary(Vec<u8>),
    Close(u16),
}

pub(super) async fn upgrade(State(cp): State<Cp>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    {
        let mut inner = lock(&cp.inner);
        if inner.refuse {
            inner.refused += 1;
            return (StatusCode::SERVICE_UNAVAILABLE, "away").into_response();
        }
    }
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("")
        .to_owned();
    ws.on_upgrade(move |socket| serve(cp, socket, bearer))
}

async fn serve(cp: Cp, socket: WebSocket, bearer: String) {
    let (mut sink, mut stream) = socket.split();
    // `hello` first.
    let hello = loop {
        match stream.next().await {
            Some(Ok(Message::Text(text))) => match serde_json::from_str::<DaemonToControl>(&text) {
                Ok(DaemonToControl::Hello(h)) => break h,
                _ => {
                    lock(&cp.inner).unparsed.push(text.to_string());
                    return;
                }
            },
            Some(Ok(_)) => {}
            _ => return,
        }
    };
    let (tx, mut rx) = mpsc::unbounded_channel::<Out>();
    let (welcome, conn) = {
        let mut inner = lock(&cp.inner);
        inner.connections += 1;
        let conn = inner.connections;
        inner.bearers.push(bearer);
        if inner.boot_id != Some(hello.boot_id) {
            inner.boot_id = Some(hello.boot_id);
            inner.acked = 0;
        }
        inner.token_n += 1;
        let n = inner.token_n;
        inner.proxy_token = format!("tok-proxy-{n}");
        inner.git_token = format!("tok-git-{n}");
        let next = std::mem::take(&mut inner.next_welcome);
        if let Some(acked) = next.acked_event_n {
            inner.acked = acked;
        }
        let welcome = Welcome {
            protocol: 1,
            thread_id: inner.thread_id,
            session_token: Secret::new(format!("tok-session-{n}")),
            proxy_token: Secret::new(inner.proxy_token.clone()),
            git_token: Secret::new(inner.git_token.clone()),
            acked_event_n: inner.acked,
            closed_turn_id: next.closed_turn_id,
            resolved_approvals: Vec::new(),
            abort: next.abort,
            config: DaemonConfig {
                model: MODEL.into(),
                models: vec![MODEL.into(), OTHER_MODEL.into()],
                model_providers: Default::default(),
                repo: inner.repo.clone(),
                limits: inner.limits.clone(),
                git_user: GitUser {
                    name: "Nanode Test".into(),
                    email: "agent@nanode.test".into(),
                },
                git_proxy_url: format!("http://{}/v1/git/github/", cp.addr),
                harness: inner.harness.clone(),
            },
            restore: next.restore,
        };
        inner.hellos.push(hello);
        inner.link = Some(tx.clone());
        (welcome, conn)
    };
    let text = serde_json::to_string(&ControlToDaemon::Welcome(welcome)).expect("welcome");
    if sink.send(Message::text(text)).await.is_err() {
        return;
    }
    let writer = tokio::spawn(async move {
        while let Some(out) = rx.recv().await {
            match out {
                Out::Msg(msg) => {
                    let text = serde_json::to_string(&msg).expect("json");
                    if sink.send(Message::text(text)).await.is_err() {
                        return;
                    }
                }
                Out::Binary(bytes) => {
                    if sink.send(Message::Binary(bytes.into())).await.is_err() {
                        return;
                    }
                }
                Out::Close(code) => {
                    let _ = sink
                        .send(Message::Close(Some(CloseFrame {
                            code,
                            reason: "test".into(),
                        })))
                        .await;
                    return;
                }
            }
        }
    });
    let mut reading = cp.reading.subscribe();
    loop {
        if reading.wait_for(|on| *on).await.is_err() {
            break;
        }
        let Some(Ok(msg)) = stream.next().await else {
            break;
        };
        let text = match msg {
            Message::Text(text) => text,
            Message::Binary(bytes) => {
                if let Ok(frame) = nanode_proto::daemon::DaemonFrame::decode(&bytes) {
                    lock(&cp.inner).frames.push((conn, frame.number, frame.data));
                }
                continue;
            }
            _ => continue,
        };
        let parsed = match serde_json::from_str::<DaemonToControl>(&text) {
            Ok(p) => p,
            Err(_) => {
                lock(&cp.inner).unparsed.push(text.to_string());
                continue;
            }
        };
        let mut inner = lock(&cp.inner);
        match parsed {
            DaemonToControl::Event(event) => {
                if event.parse().is_err() {
                    inner.unparsed.push(text.to_string());
                }
                let n = event.n;
                inner.events.push((conn, event.clone()));
                if inner.auto_ack {
                    if n > inner.acked {
                        inner.taken.push(event);
                    }
                    inner.acked = inner.acked.max(n);
                    let _ = tx.send(Out::Msg(Box::new(ControlToDaemon::EventAck(EventAck {
                        n,
                        seq: Some(n),
                    }))));
                }
            }
            DaemonToControl::Delta(d) => inner.deltas.push((conn, d)),
            DaemonToControl::Status(s) => inner.statuses.push((conn, s)),
            DaemonToControl::Res(r) => inner.responses.push(r),
            DaemonToControl::Req(req) => {
                let answer = match &req.call {
                    DaemonCall::PrOpen(_) => Res::success(
                        req.id,
                        &PrOpenResult {
                            url: "https://github.com/o/r/pull/7".into(),
                            number: 7,
                        },
                    )
                    .expect("json"),
                    DaemonCall::ApprovalRequest(_) => {
                        // The same key always gets the same approval.
                        let id = *inner
                            .approval_ids
                            .entry(req.key.clone())
                            .or_insert_with(Uuid::new_v4);
                        Res::success(req.id, &ApprovalRequestResult { approval_id: id }).expect("json")
                    }
                    DaemonCall::CapsuleBegin(begin) => {
                        let missing = begin
                            .blobs
                            .iter()
                            .filter(|b| !inner.store.blobs.contains_key(b.sha256.as_str()))
                            .map(|b| MissingBlob {
                                sha256: b.sha256.clone(),
                                put_url: Secret::new(format!(
                                    "http://{}/store/{}",
                                    cp.addr,
                                    b.sha256.as_str()
                                )),
                            })
                            .collect();
                        Res::success(req.id, &CapsuleBeginResult { missing }).expect("json")
                    }
                    DaemonCall::CapsuleCommit(commit) => {
                        let absent = commit
                            .manifest
                            .blob_refs()
                            .into_iter()
                            .find(|r| !inner.store.blobs.contains_key(r.digest().as_str()));
                        match absent {
                            Some(r) => Res::failure(
                                req.id,
                                ErrorInfo::new(
                                    "blob_missing",
                                    format!("{} was not uploaded", r.digest().as_str()),
                                ),
                            ),
                            None => {
                                let n = i64::try_from(inner.store.manifests.len()).expect("fits") + 1;
                                let mut manifest = commit.manifest.clone();
                                manifest.n = Some(n);
                                inner.store.manifests.push(manifest);
                                Res::success(req.id, &CapsuleCommitResult { capsule_n: n }).expect("json")
                            }
                        }
                    }
                    DaemonCall::SecretsList(_) => match &inner.secrets {
                        Some(secrets) => Res::success(
                            req.id,
                            &SecretsListResult {
                                secrets: secrets
                                    .iter()
                                    .map(|(name, value)| SecretValue {
                                        name: name.clone(),
                                        value: Secret::new(value.clone()),
                                    })
                                    .collect(),
                            },
                        )
                        .expect("json"),
                        None => Res::failure(req.id, ErrorInfo::new("internal", "the store is away")),
                    },
                    DaemonCall::ClaudePlanGet(_) => Res::success(req.id, &inner.claude_plan).expect("json"),
                    // Never sent (below).
                    DaemonCall::ThreadStart(_) if inner.hold_threads => Res::done(req.id),
                    DaemonCall::ThreadStart(_) => match inner.thread_refusal.clone() {
                        Some(e) => Res::failure(req.id, e),
                        None => {
                            let thread_id = Uuid::new_v4();
                            inner.started_threads.push(thread_id);
                            Res::success(req.id, &nanode_proto::daemon::ThreadStartResult { thread_id })
                                .expect("json")
                        }
                    },
                    _ => Res::done(req.id),
                };
                let held = matches!(req.call, DaemonCall::SecretsList(_)) && inner.held_secrets.is_some();
                let unanswered = matches!(req.call, DaemonCall::ThreadStart(_)) && inner.hold_threads;
                inner.requests.push(req);
                if unanswered {
                    continue;
                }
                match inner.held_secrets.as_mut().filter(|_| held) {
                    Some(kept) => kept.push(answer),
                    None => {
                        let _ = tx.send(Out::Msg(Box::new(ControlToDaemon::Res(answer))));
                    }
                }
            }
            DaemonToControl::RestoreDone(done) => inner.restore_dones.push(done),
            DaemonToControl::Hello(_) | DaemonToControl::Unknown { .. } => {
                inner.unparsed.push(text.to_string());
            }
        }
    }
    writer.abort();
    let mut inner = lock(&cp.inner);
    if inner.connections == conn {
        inner.link = None;
    }
}
