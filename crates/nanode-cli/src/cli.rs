//! The commands of `nanode`: [`Args`] says what they are, [`main`] runs one.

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
use nanode_proto::client::EventsQuery;
use serde::Serialize;
use tokio::sync::Mutex;

pub use self::args::{Args, Command};

use self::args::{AccountAction, SecretsAction};
use crate::api::Api;
use crate::config::Settings;
use crate::output::{self, line};
use crate::session::Sessions;
use crate::term::{self, TermOptions};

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

/// What every command works with.
struct Ctx {
    settings: Settings,
    api: Api,
    json: bool,
}

impl Ctx {
    /// Prints a command's result: `value` with `--json`, else what `human`
    /// says of it.
    fn print(&self, value: &impl Serialize, human: impl FnOnce() -> String) -> anyhow::Result<()> {
        if self.json {
            return output::json(value);
        }
        line(&human());
        Ok(())
    }

    /// A line for people only.
    fn say(&self, text: &str) {
        if !self.json {
            line(text);
        }
    }
}

async fn dispatch(args: Args) -> anyhow::Result<ExitCode> {
    let settings = Settings::from_env()?;
    let http = http_client()?;
    let mut sessions = Sessions::load(&settings, http.clone())?;
    let json = args.json;

    // Commands that need only Supabase, so no `NANODE_URL`.
    match &args.command {
        Command::Login { email, password } => {
            account::login(&settings, &mut sessions, email, password.as_deref(), json).await?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::Logout => {
            sessions.logout().await?;
            if !json {
                line("Signed out.");
            }
            return Ok(ExitCode::SUCCESS);
        }
        _ => {}
    }

    let api = Api::new(
        http,
        settings.nanode_url()?.clone(),
        Arc::new(Mutex::new(sessions)),
    );
    let ctx = &Ctx { settings, api, json };
    match args.command {
        Command::Login { .. } | Command::Logout => unreachable!("handled above"),
        Command::Whoami => account::whoami(ctx).await?,
        Command::Account {
            action: AccountAction::Delete { yes },
        } => account::delete_account(ctx, yes).await?,
        Command::Settings { action, key, value } => {
            account::settings(ctx, action.as_deref(), key, value).await?;
        }
        Command::Usage { thread, from, to } => account::usage(ctx, thread, from, to).await?,
        Command::Secrets { action } => {
            secrets::secrets(ctx, action.unwrap_or(SecretsAction::List)).await?;
        }
        Command::Github { action } => github::github(ctx, action).await?,

        Command::Threads { all } => threads::threads(ctx, all).await?,
        Command::New(new) => run::new(ctx, &new).await?,
        Command::Run(new) => return run::run(ctx, &new).await,
        Command::Send { thread, text, steer } => threads::send(ctx, thread, &text, steer).await?,
        Command::Watch {
            thread,
            from_start,
            after,
        } => threads::watch(ctx, thread, if from_start { Some(0) } else { after }).await?,
        Command::Delete { thread } => threads::delete(ctx, thread).await?,
        Command::Model {
            thread,
            model,
            effort,
        } => threads::set_model(ctx, thread, model, effort).await?,
        Command::Abort { thread } => threads::abort(ctx, thread).await?,
        Command::Approve {
            thread,
            approval,
            deny,
        } => threads::approve(ctx, thread, approval, deny).await?,
        Command::Events {
            thread,
            after,
            before,
            limit,
        } => {
            let query = EventsQuery {
                after_seq: after,
                before_seq: before,
                limit,
            };
            threads::events(ctx, thread, &query).await?;
        }
        Command::LiveView { thread } => threads::live_view(ctx, thread).await?,
        Command::Control { thread, holder } => threads::control(ctx, thread, holder).await?,

        Command::Artifacts { thread } => artifacts::artifacts(ctx, thread).await?,
        Command::Artifact {
            thread,
            artifact,
            output,
        } => artifacts::download_artifact(ctx, thread, artifact, output).await?,
        Command::Files { thread, path } => workspace::files(ctx, thread, path.as_deref()).await?,
        Command::Diff { thread } => workspace::diff(ctx, thread).await?,
        Command::Tasks { thread } => workspace::tasks(ctx, thread).await?,
        Command::Task { action } => workspace::task(ctx, action).await?,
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
                json,
            };
            return term::run(ctx.api.clone(), options).await;
        }
    }
    Ok(ExitCode::SUCCESS)
}
