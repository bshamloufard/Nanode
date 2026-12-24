//! What the control plane asks of the daemon (daemon-protocol.md, Requests):
//! `shutdown`, `capsule.write`, `desktop.*`, `task.*`, files and diffs. What
//! takes time runs off the core's loop and answers on the connection the
//! request came on.

use std::time::Duration;

use nanode_proto::daemon::{
    CapsuleWriteReason, ControlCall, ControlRequest, DaemonToControl, DesktopStartResult, Response,
};
use nanode_proto::{ErrorInfo, codes};

use super::{Core, Internal};
use crate::secrets;

/// How long `desktop.start` waits for the browser a bare screen gets
/// before it answers; well inside the control plane's request timeout,
/// with the desktop's own start before it.
const SHOW_WAIT: Duration = Duration::from_secs(15);

impl Core {
    pub(super) fn on_control_request(&mut self, req: ControlRequest) {
        let res = match &req.call {
            ControlCall::Shutdown(s) => {
                tracing::info!(reason = %s.reason, "shutdown requested by the control plane");
                // A write in progress is finished first; the harness is
                // stopped on the way out, and starts no new work meanwhile.
                self.shutdown_requested = true;
                // The answer is queued before the stop: the connection
                // sends what is queued once it sees the stop, then closes.
                self.send(DaemonToControl::Res(Response::done(req.id)));
                if !self.capsules.is_running() {
                    let _ = self.stop.send(true);
                }
                return;
            }
            ControlCall::CapsuleWrite(w) => {
                tracing::info!(reason = ?w.reason, "capsule.write");
                let repair = w.reason == CapsuleWriteReason::Repair;
                if matches!(w.reason, CapsuleWriteReason::Pause | CapsuleWriteReason::Repair) {
                    // The machine may be frozen the moment this is answered,
                    // and the desktop runs outside its process group: the
                    // write is asked only once nothing of the desktop runs
                    // and its stop is reported.
                    // The browser and a recording end first, briefly, so
                    // that neither is left half-stopped by the kill. From
                    // here no desktop starts until the machine runs again
                    // (a hello, an input, or a write that fails).
                    self.desktop.hold();
                    let tools = self.tools.clone();
                    let desktop = self.desktop.clone();
                    let internal = self.internal_tx.clone();
                    let request = (self.conn_gen, req.id);
                    tokio::spawn(async move {
                        let _ = tokio::time::timeout(Duration::from_secs(2), tools.stop()).await;
                        desktop.kill_now();
                        desktop.stop("pause").await;
                        let _ = internal.send(Internal::ScreenStopped { request, repair });
                    });
                    return;
                }
                match self.refuse_write(req.id) {
                    Some(res) => res,
                    None => {
                        self.ask_write(Some(req.id), repair);
                        return;
                    }
                }
            }
            ControlCall::DesktopStart(_) | ControlCall::DesktopStop(_) | ControlCall::DesktopControl(_) => {
                self.on_desktop_request(req);
                return;
            }
            // Phase 6: files and diffs, as the agent user, off the loop.
            ControlCall::FsRead(_) | ControlCall::GitDiff(_) => {
                crate::workspace::serve(self.capsule_ctx(), req, self.link.clone());
                return;
            }
            ControlCall::TaskList(_) | ControlCall::TaskRead(_) | ControlCall::TaskStop(_) => {
                self.on_task_request(req);
                return;
            }
            other => Response::failure(
                req.id,
                ErrorInfo::new(
                    codes::UNKNOWN_METHOD,
                    format!("{} is not served by this daemon version", other.tag()),
                ),
            ),
        };
        self.send(DaemonToControl::Res(res));
    }

    /// `desktop.start`, `desktop.stop` and `desktop.control`. Starting takes
    /// seconds, so each runs in a task of its own and answers on the
    /// connection it came on (none, if that one is gone by then).
    fn on_desktop_request(&mut self, req: ControlRequest) {
        let desktop = self.desktop.clone();
        let tools = self.tools.clone();
        let link = self.link.clone();
        let id = req.id;
        let unavailable = |why: String| ErrorInfo::new(codes::DESKTOP_UNAVAILABLE, why);
        // `desktop_unavailable` only for what has no desktop to offer; a
        // desktop that failed (to start, or held for a pause) is `internal`.
        let failure = move |e: crate::desktop::DesktopError| match e {
            crate::desktop::DesktopError::Unavailable(_) => unavailable(e.to_string()),
            _ => ErrorInfo::new(codes::INTERNAL, e.to_string()),
        };
        tokio::spawn(async move {
            let res = match req.call {
                ControlCall::DesktopStart(params) => {
                    match crate::desktop::check_size(params.width, params.height) {
                        Err(why) => Response::failure(id, ErrorInfo::new(codes::INVALID_REQUEST, why)),
                        Ok(size) => match desktop.start(size).await {
                            Ok(started) => {
                                // A bare screen gets the browser before the
                                // answer, so that a window opened once the
                                // viewer is told (by the agent, say) is not
                                // covered by it a moment later. A slow start
                                // goes on after the answer.
                                let tools = tools.clone();
                                let mut show = tokio::spawn(async move { tools.show_screen().await });
                                let _ = tokio::time::timeout(SHOW_WAIT, &mut show).await;
                                let result = DesktopStartResult {
                                    display: started.screen.display,
                                    web_port: started.web_port,
                                    web_path: started.web_path.expose().to_owned(),
                                };
                                Response::success(id, &result).unwrap_or_else(|e| {
                                    Response::failure(id, ErrorInfo::new(codes::INTERNAL, e.to_string()))
                                })
                            }
                            Err(e) => Response::failure(id, failure(e)),
                        },
                    }
                }
                ControlCall::DesktopStop(_) => match desktop.unavailable() {
                    Some(why) => Response::failure(id, unavailable(why.to_owned())),
                    None => {
                        // What draws on the desktop ends before it does.
                        let _ = tokio::time::timeout(Duration::from_secs(5), tools.stop()).await;
                        desktop.stop("stopped").await;
                        Response::done(id)
                    }
                },
                ControlCall::DesktopControl(params) => match desktop.unavailable() {
                    Some(why) => Response::failure(id, unavailable(why.to_owned())),
                    None => match desktop.control(params.holder).await {
                        Ok(()) => Response::done(id),
                        Err(e) => Response::failure(id, failure(e)),
                    },
                },
                other => Response::failure(
                    id,
                    ErrorInfo::new(
                        codes::UNKNOWN_METHOD,
                        format!("{} is not a desktop request", other.tag()),
                    ),
                ),
            };
            if let Some(link) = link {
                let _ = link.send(DaemonToControl::Res(res));
            }
        });
    }

    /// `task.list`, `task.read` and `task.stop`: off the loop (a stop waits
    /// for the task's processes to end), answered on the connection the
    /// request came on. A log's text is scrubbed as it is read.
    fn on_task_request(&mut self, req: ControlRequest) {
        let tasks = self.tasks.clone();
        let redactor = self.redactor.clone();
        let link = self.link.clone();
        let id = req.id;
        tokio::spawn(async move {
            fn answer<T: serde::Serialize>(id: u64, result: Result<T, ErrorInfo>) -> Response {
                match result {
                    Ok(value) => Response::success(id, &value).unwrap_or_else(|e| {
                        Response::failure(id, ErrorInfo::new(codes::INTERNAL, e.to_string()))
                    }),
                    Err(e) => Response::failure(id, e),
                }
            }
            let res = match req.call {
                ControlCall::TaskList(_) => {
                    answer(id, Ok(nanode_proto::client::TaskList { tasks: tasks.list() }))
                }
                ControlCall::TaskRead(p) => answer(id, tasks.read(&p, &redactor).await),
                ControlCall::TaskStop(p) => answer(
                    id,
                    tasks
                        .stop(&p.task_id, Some(nanode_proto::events::TaskStoppedBy::User))
                        .await
                        .map(|task| nanode_proto::client::TaskStopped { task }),
                ),
                other => Response::failure(
                    id,
                    ErrorInfo::new(
                        codes::UNKNOWN_METHOD,
                        format!("{} is not a task request", other.tag()),
                    ),
                ),
            };
            // Commands and titles are the agent's, as the log is.
            let res = secrets::scrub_message(&redactor, DaemonToControl::Res(res));
            if let Some(link) = link {
                let _ = link.send(res);
            }
        });
    }
}
