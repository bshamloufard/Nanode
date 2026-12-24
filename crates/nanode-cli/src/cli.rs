//! The commands of `nanode`.

mod account;
mod args;
mod artifacts;
mod github;
mod run;
mod secrets;
mod threads;
mod workspace;

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use nanode_proto::client::{EventsQuery, PatchThread};
use nanode_proto::common::{ApprovalDecision, MessageMode};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use uuid::Uuid;

pub use self::args::{Args, Command};

use self::account::{delete_account, prompt_password, settings_command, whoami};
use self::args::{AccountAction, SecretsAction};
use self::artifacts::{artifacts, download_artifact};
use self::github::github_command;
use self::run::{create, run};
use self::secrets::secrets_command;
use self::threads::threads;
use self::workspace::{diff, files, task_command, tasks};
use crate::api::Api;
use crate::client::Connection;
use crate::config::Settings;
use crate::output::{self, Printer, json_line, line};
use crate::session::Sessions;
use crate::term::TermOptions;

/// Exit status of `run` when the turn failed.
pub const EXIT_FAILED: u8 = 2;
/// Exit status of `run` when the turn was aborted, or the message was
/// cancelled before it reached the agent.
pub const EXIT_ABORTED: u8 = 3;

/// Runs the command line and returns the exit status.
pub async fn main(args: Args) -> ExitCode {
    match dispatch(args).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("nanode: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn http_client() -> anyhow::Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(concat!("nanode-cli/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .build()
        .context("building the HTTP client")
}

struct Ctx {
    settings: Settings,
    api: Api,
    json: bool,
}

impl Ctx {
    fn print(&self, value: &Value, human: impl FnOnce(&Value) -> String) {
        if self.json {
            json_line(value);
        } else {
            line(&human(value));
        }
    }
}

async fn dispatch(args: Args) -> anyhow::Result<ExitCode> {
    let settings = Settings::from_env()?;
    let http = http_client()?;
    let sessions = Arc::new(Mutex::new(Sessions::load(&settings, http.clone())?));
    let json = args.json;

    // Commands that need only Supabase.
    match &args.command {
        Command::Login { email, password } => {
            let password = match password {
                Some(p) => p.clone(),
                None => match std::env::var("NANODE_PASSWORD") {
                    Ok(p) if !p.is_empty() => p,
                    _ => prompt_password().await?,
                },
            };
            let mut s = sessions.lock().await;
            let session = s.login(email, &password).await?;
            let device = settings.device_id()?;
            if json {
                json_line(
                    &json!({ "user_id": session.user_id, "email": session.email, "device_id": device }),
                );
            } else {
                line(&format!("Signed in as {} ({})", session.email, session.user_id));
            }
            return Ok(ExitCode::SUCCESS);
        }
        Command::Logout => {
            sessions.lock().await.logout().await?;
            if !json {
                line("Signed out.");
            }
            return Ok(ExitCode::SUCCESS);
        }
        _ => {}
    }

    let api = Api::new(http, settings.nanode_url()?.clone(), sessions);
    let ctx = Ctx { settings, api, json };
    match args.command {
        Command::Login { .. } | Command::Logout => unreachable!("handled above"),
        Command::Whoami => whoami(&ctx).await,
        Command::Account {
            action: AccountAction::Delete { yes },
        } => delete_account(&ctx, yes).await,
        Command::Threads { all } => threads(&ctx, all).await,
        Command::New(a) => {
            let thread = create(&ctx, &a).await?;
            ctx.print(&serde_json::to_value(&thread.0)?, |t| {
                format!(
                    "{} {}",
                    t["id"].as_str().unwrap_or(""),
                    t["title"].as_str().unwrap_or("")
                )
            });
            Ok(ExitCode::SUCCESS)
        }
        Command::Send { thread, text, steer } => {
            let mode = steer.then_some(MessageMode::Steer);
            let accepted = ctx
                .api
                .send(thread, &Uuid::new_v4().to_string(), &text, mode)
                .await?;
            ctx.print(&json!({ "seq": accepted.seq }), |v| {
                format!("sent as seq {}", v["seq"])
            });
            Ok(ExitCode::SUCCESS)
        }
        Command::Watch {
            thread,
            from_start,
            after,
        } => {
            let after = if from_start { Some(0) } else { after };
            let mut printer = Printer::new(ctx.json);
            let mut conn = Connection::new(ctx.api.clone(), ctx.settings.device_id()?);
            conn.follow(thread, after);
            conn.run(&mut printer).await?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Run(a) => run(&ctx, &a).await,
        Command::Delete { thread } => {
            ctx.api.delete_thread(thread).await?;
            ctx.print(&json!({ "thread_id": thread, "deleting": true }), |v| {
                format!("Deleting thread {}.", v["thread_id"].as_str().unwrap_or(""))
            });
            Ok(ExitCode::SUCCESS)
        }
        Command::Model {
            thread,
            model,
            effort,
        } => {
            if model.is_none() && effort.is_none() {
                anyhow::bail!("name a model, an --effort, or both");
            }
            let patch = PatchThread {
                model,
                effort,
                ..PatchThread::default()
            };
            let t = ctx.api.patch_thread(thread, &patch).await?;
            ctx.print(&serde_json::to_value(&t)?, |t| {
                let effort = t["effort"]
                    .as_str()
                    .map(|e| format!(" at {e}"))
                    .unwrap_or_default();
                format!(
                    "From the next turn: {}{effort}.",
                    t["model"].as_str().unwrap_or("")
                )
            });
            Ok(ExitCode::SUCCESS)
        }
        Command::Abort { thread } => {
            ctx.api.abort(thread).await?;
            if !ctx.json {
                line("Abort sent.");
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Approve {
            thread,
            approval,
            deny,
        } => {
            let decision = if deny {
                ApprovalDecision::Denied
            } else {
                ApprovalDecision::Approved
            };
            ctx.api.decide(thread, approval, decision.clone()).await?;
            if !ctx.json {
                line(&format!("Approval {approval}: {}.", decision.as_str()));
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Events {
            thread,
            after,
            before,
            limit,
        } => {
            let page = ctx
                .api
                .events(
                    thread,
                    &EventsQuery {
                        after_seq: after,
                        before_seq: before,
                        limit,
                    },
                )
                .await?;
            let mut printer = Printer::new(ctx.json);
            for event in &page.events {
                if ctx.json {
                    json_line(&json!({ "op": "event", "event": event }));
                } else {
                    printer.event(event);
                }
            }
            if !ctx.json {
                line(&format!(
                    "({} events; the thread is at seq {})",
                    page.events.len(),
                    page.last_seq
                ));
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Usage { thread, from, to } => {
            let value = match thread {
                Some(t) => ctx.api.get_value(&format!("/v1/threads/{t}/usage"), &[]).await?,
                None => {
                    let query: Vec<(&str, String)> = [("from", from), ("to", to)]
                        .into_iter()
                        .filter_map(|(k, v)| v.map(|v| (k, v)))
                        .collect();
                    ctx.api.get_value("/v1/usage", &query).await?
                }
            };
            ctx.print(&value, output::usage_report);
            Ok(ExitCode::SUCCESS)
        }
        Command::Settings { action, key, value } => settings_command(&ctx, action, key, value).await,
        Command::Artifacts { thread } => artifacts(&ctx, thread).await,
        Command::Artifact {
            thread,
            artifact,
            output,
        } => download_artifact(&ctx, thread, artifact, output).await,
        Command::LiveView { thread } => {
            let view = ctx.api.live_view(thread).await?;
            ctx.print(&serde_json::to_value(&view)?, |v| {
                v["url"].as_str().unwrap_or("").to_owned()
            });
            Ok(ExitCode::SUCCESS)
        }
        Command::Control { thread, holder } => {
            ctx.api.desktop_control(thread, holder.clone()).await?;
            ctx.print(&json!({ "thread_id": thread, "holder": holder }), |v| {
                format!(
                    "The {} has the desktop's keyboard and mouse.",
                    v["holder"].as_str().unwrap_or("")
                )
            });
            Ok(ExitCode::SUCCESS)
        }
        Command::Term {
            thread,
            terminal,
            exec,
            quiet_ms,
        } => {
            let options = TermOptions {
                thread,
                terminal,
                exec,
                quiet: Duration::from_millis(quiet_ms),
                json: ctx.json,
            };
            crate::term::run(ctx.api.clone(), options).await
        }
        Command::Secrets { action } => secrets_command(&ctx, action.unwrap_or(SecretsAction::List)).await,
        Command::Github { action } => github_command(&ctx, action).await,
        Command::Files { thread, path } => files(&ctx, thread, path.as_deref()).await,
        Command::Diff { thread } => diff(&ctx, thread).await,
        Command::Tasks { thread } => tasks(&ctx, thread).await,
        Command::Task { action } => task_command(&ctx, action).await,
    }
}
