//! The local socket's methods that the core answers (`socket.rs`): git's
//! credentials, pull requests, notes, new threads and set-up steps.

use std::path::PathBuf;

use chrono::Utc;
use nanode_proto::daemon::{
    ApprovalRequest, DaemonCall, GIT_USERNAME, MAX_THREAD_START_PROMPT_BYTES, MAX_THREAD_START_TITLE_CHARS,
    PrOpen,
};
use nanode_proto::text::cut_to_chars;
use nanode_proto::{ErrorInfo, codes};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use url::Url;

use super::approvals::Waiter;
use super::pushes::default_branch;
use super::requests::Purpose;
use super::{Core, Internal};
use crate::gitsetup::{self, GitContext};
use crate::socket::{self, LocalReply};

impl Core {
    pub(super) fn on_local(&mut self, incoming: socket::Incoming) {
        let socket::Incoming { request, reply } = incoming;
        match request.method.as_str() {
            "git.credential" => {
                let _ = reply.send(Ok(self.git_credential(&request.params)));
            }
            "approval.request" => match serde_json::from_value::<ApprovalRequest>(request.params) {
                Ok(_) if self.turn.is_none() => {
                    let _ = reply.send(Err(ErrorInfo::new(codes::INVALID_REQUEST, "no run is open")));
                }
                Ok(params) => self.request_approval(params, Waiter::Socket(reply)),
                Err(e) => {
                    let _ = reply.send(Err(ErrorInfo::new(codes::INVALID_REQUEST, e.to_string())));
                }
            },
            "pr.open" => self.prepare_pr(request.params, reply),
            "bash.check" => self.check_bash(request.params, reply),
            "record_setup_step" => {
                let _ = reply.send(self.record_setup_step(&request.params));
            }
            "notes.take" => self.take_notes(&request.params, reply),
            // The socket checked it names the main agent's running
            // `start_thread` call.
            "thread.start" => self.start_thread(&request.params, reply),
            method if crate::tools::serves(method) => {
                // A browser step or a recording takes seconds: off the loop.
                let tools = self.tools.clone();
                tokio::spawn(async move {
                    let answer = tools.call(&request.method, &request.params).await;
                    let _ = reply.send(answer);
                });
            }
            other => {
                let _ = reply.send(Err(ErrorInfo::new(
                    codes::UNKNOWN_METHOD,
                    format!("unknown method {other}"),
                )));
            }
        }
    }

    /// `notes.take` (`at`: `tool` or `start`, `record?`): what the agent is
    /// to be told with a tool's result, or at the start of a run. The notes
    /// of a recording (`record?`, for a tool that is not the daemon's) and
    /// the background tasks' notices, in one answer: `text`, empty for
    /// nothing.
    pub(super) fn take_notes(&mut self, params: &Value, reply: oneshot::Sender<LocalReply>) {
        let at_start = params["at"].as_str() == Some("start");
        let record = !at_start && params["record"].as_bool().unwrap_or(true);
        let tools = self.tools.clone();
        let tasks = self.tasks.clone();
        tokio::spawn(async move {
            let mut parts = Vec::new();
            if record
                && let Ok(note) = tools.call("record.note", &json!({})).await
                && let Some(text) = note["text"].as_str().filter(|t| !t.is_empty())
            {
                parts.push(format!("Note: {text}"));
            }
            let notices = tasks.take_notes(at_start);
            if !notices.is_empty() {
                parts.push(notices);
            }
            let _ = reply.send(Ok(json!({"text": parts.join("\n\n")})));
        });
    }

    /// The git token for the git proxy's host; nothing for any other.
    fn git_credential(&self, params: &Value) -> Value {
        let (Some(config), Some(token)) = (&self.config, &self.git_token) else {
            return json!({});
        };
        let Ok(proxy) = Url::parse(&config.git_proxy_url) else {
            return json!({});
        };
        let host = match (proxy.host_str(), proxy.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_owned(),
            _ => return json!({}),
        };
        if params["protocol"].as_str() != Some(proxy.scheme())
            || params["host"].as_str() != Some(host.as_str())
        {
            return json!({});
        }
        let until = self.git_token_until.unwrap_or_else(Utc::now);
        json!({
            "username": GIT_USERNAME,
            "password": token.expose(),
            "expires_at": nanode_proto::time::format_ts(&until),
            "expires_at_unix": until.timestamp(),
        })
    }

    pub(super) fn repo_dir(&self) -> Option<PathBuf> {
        let repo = self.config.as_ref()?.repo.as_ref()?;
        Some(gitsetup::repo_dir(&self.settings.workspace, repo))
    }

    pub(super) fn git_context(&self) -> GitContext {
        let mut env = self.base_env();
        env.extend(gitsetup::git_env(&self.settings.git_config()));
        GitContext {
            runner: self.runner.clone(),
            env,
        }
    }

    fn prepare_pr(&mut self, params: Value, reply: oneshot::Sender<LocalReply>) {
        let (Some(repo), Some(dir)) = (self.config.as_ref().and_then(|c| c.repo.clone()), self.repo_dir())
        else {
            let _ = reply.send(Err(ErrorInfo::new(
                codes::REPO_NOT_ATTACHED,
                "this thread has no repository",
            )));
            return;
        };
        let text = |name: &str| params[name].as_str().map(str::to_owned);
        let (Some(title), body) = (text("title"), text("body").unwrap_or_default()) else {
            let _ = reply.send(Err(ErrorInfo::new(codes::INVALID_REQUEST, "title is required")));
            return;
        };
        let head = text("head").filter(|h| !h.is_empty());
        let base = text("base")
            .filter(|b| !b.is_empty())
            .or_else(|| repo.base_branch.clone());
        let draft = params["draft"].as_bool();
        let git = self.git_context();
        let internal = self.internal_tx.clone();
        tokio::spawn(async move {
            let head = match head {
                Some(head) => head,
                None => match git.output(&dir, &["symbolic-ref", "--short", "HEAD"]).await {
                    Ok(branch) => branch,
                    Err(e) => {
                        let _ = reply.send(Err(ErrorInfo::new(
                            codes::INVALID_REQUEST,
                            format!("no head branch given and none checked out: {e}"),
                        )));
                        return;
                    }
                },
            };
            let base = match base {
                Some(base) => base,
                None => default_branch(&git, &dir)
                    .await
                    .unwrap_or_else(|| "main".to_owned()),
            };
            let call = PrOpen {
                repo: repo.full_name(),
                head,
                base,
                title,
                body,
                draft,
            };
            let _ = internal.send(Internal::PrReady { call, reply });
        });
    }

    /// `thread.start` (`title`, `prompt`, `base_branch?`, `item_id`): asks
    /// the control plane for a new thread (daemon-protocol.md, Starting a
    /// thread) and answers with its id, or with the control plane's
    /// refusal, so that the agent sees why.
    fn start_thread(&mut self, params: &Value, reply: oneshot::Sender<LocalReply>) {
        let invalid = |m: String| Err(ErrorInfo::new(codes::INVALID_REQUEST, m));
        let text = |name: &str| params.get(name).and_then(Value::as_str).map(str::to_owned);
        let title = text("title").unwrap_or_default();
        let prompt = text("prompt").unwrap_or_default();
        let base_branch = text("base_branch").filter(|b| !b.trim().is_empty());
        let item_id = text("item_id").unwrap_or_default();
        let answer = if self.turn.is_none() {
            invalid("no turn is open".to_owned())
        } else if prompt.trim().is_empty() {
            invalid("prompt is empty: say what the new thread is to do".to_owned())
        } else if prompt.len() > MAX_THREAD_START_PROMPT_BYTES {
            invalid(format!(
                "prompt is {} bytes, more than the {} KiB a thread's first message takes",
                prompt.len(),
                MAX_THREAD_START_PROMPT_BYTES / 1024
            ))
        } else {
            Ok(())
        };
        if let Err(e) = answer {
            let _ = reply.send(Err(e));
            return;
        }
        tracing::info!(item_id = %item_id, "the agent starts a thread");
        let key = self.new_key("thread");
        self.add_request(
            key,
            DaemonCall::ThreadStart(nanode_proto::daemon::ThreadStart {
                title: cut_to_chars(title.trim(), MAX_THREAD_START_TITLE_CHARS).to_owned(),
                prompt,
                base_branch,
                item_id: Some(crate::items::item_id(&item_id)),
            }),
            Purpose::ThreadStart(reply),
        );
    }

    /// `record_setup_step`: a command for the environment recipe.
    fn record_setup_step(&mut self, params: &Value) -> LocalReply {
        let command = params["command"].as_str().unwrap_or("").trim();
        if command.is_empty() || command.len() > 4096 {
            return Err(ErrorInfo::new(
                codes::INVALID_REQUEST,
                "command must be a non-empty string of at most 4096 bytes",
            ));
        }
        // Steps are kept in `state.json` and the capsule: no secret's value.
        if let Some(name) = self.redactor.find(command) {
            return Err(ErrorInfo::new(
                codes::INVALID_REQUEST,
                format!("the command holds the value of {name}; write ${name} instead"),
            ));
        }
        match self.mark.record_step(command) {
            Ok(Some(added)) => {
                self.changes += 1;
                Ok(json!({ "recorded": true, "new": added }))
            }
            Ok(None) => Err(ErrorInfo::new(
                codes::QUOTA_EXCEEDED,
                format!(
                    "at most {} set-up steps ({} KiB in all) are kept; put several commands in one step",
                    crate::state::MAX_STEPS,
                    crate::state::MAX_STEP_BYTES / 1024
                ),
            )),
            Err(e) => Err(ErrorInfo::new(
                codes::INTERNAL,
                format!("cannot save the step: {e}"),
            )),
        }
    }
}
