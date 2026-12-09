//! The commands of `nanode`.

use std::io::{BufRead as _, IsTerminal as _, Write as _};
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, bail};
use clap::{Parser, Subcommand};
use nanode_proto::client::{CreateThread, EventsQuery, FileKind, FilesResult, NewMessage, PatchThread};
use nanode_proto::common::{
    ApprovalDecision, ControlHolder, MessageMode, RepoProvider, RepoRef, ThreadState, TurnStatus,
};
use nanode_proto::events::{Delta, Event, EventData};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::api::Api;
use crate::client::{Connection, Handler};
use crate::config::Settings;
use crate::log::{DeltaOutcome, ThreadLog};
use crate::output::{self, Printer, json_line, line};
use crate::session::Sessions;
use crate::term::TermOptions;

/// Exit status of `run` when the turn failed.
pub const EXIT_FAILED: u8 = 2;
/// Exit status of `run` when the turn was aborted, or the message was
/// cancelled before it reached the agent.
pub const EXIT_ABORTED: u8 = 3;

/// The Nanode command-line client.
#[derive(Debug, Parser)]
#[command(name = "nanode", version, about = "The Nanode command-line client")]
pub struct Args {
    /// One JSON object per line: every server message as received, plus the
    /// client's own records.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

/// A command.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Sign in with an email and password.
    Login {
        /// The account's email.
        #[arg(long)]
        email: String,
        /// The password; else `NANODE_PASSWORD`, else asked for.
        #[arg(long)]
        password: Option<String>,
    },
    /// Sign out on this device.
    Logout,
    /// Who is signed in.
    Whoami,
    /// List threads, newest activity first.
    Threads {
        /// Include archived threads.
        #[arg(long)]
        all: bool,
    },
    /// Start a thread.
    New(NewArgs),
    /// Send a message to a thread.
    Send {
        /// The thread.
        thread: Uuid,
        /// The message.
        text: String,
        /// Take it in at the next point the agent can, instead of after.
        #[arg(long)]
        steer: bool,
    },
    /// Follow a thread live, its state changes included, until interrupted
    /// or the thread is deleted.
    Watch {
        /// The thread.
        thread: Uuid,
        /// Replay the whole history first.
        #[arg(long, conflicts_with = "after")]
        from_start: bool,
        /// Replay the events after this `seq` first.
        #[arg(long)]
        after: Option<i64>,
    },
    /// Start a thread with a message and follow it until the turn that
    /// message started ends. Exit status: 0 completed, 2 failed (the turn,
    /// or the thread before the turn ended), 3 aborted.
    Run(NewArgs),
    /// Delete a thread: its machines, capsules and history go, in the
    /// background. Repeating it is harmless.
    Delete {
        /// The thread.
        thread: Uuid,
    },
    /// Change the model (and its effort) the thread runs on, from its next
    /// turn; a running turn keeps its own.
    Model {
        /// The thread.
        thread: Uuid,
        /// The model (default: the thread's own, to change only `--effort`).
        model: Option<String>,
        /// The effort, one the model takes (default: the model's own).
        #[arg(long)]
        effort: Option<String>,
    },
    /// Abort the thread's running turn.
    Abort {
        /// The thread.
        thread: Uuid,
    },
    /// Approve (or deny) an approval.
    Approve {
        /// The thread.
        thread: Uuid,
        /// The approval.
        approval: Uuid,
        /// Deny instead.
        #[arg(long)]
        deny: bool,
    },
    /// Read a thread's stored events.
    Events {
        /// The thread.
        thread: Uuid,
        /// Events after this `seq`.
        #[arg(long, conflicts_with = "before")]
        after: Option<i64>,
        /// The last events before this `seq`.
        #[arg(long)]
        before: Option<i64>,
        /// At most this many (the server's default is 500).
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Usage of the account, by thread, or of one thread. `--from` and
    /// `--to` bound the account's period: RFC 3339 times or dates (UTC
    /// midnight), `from` inclusive, `to` exclusive.
    Usage {
        /// Only this thread (its whole life; no period).
        #[arg(long, conflicts_with_all = ["from", "to"])]
        thread: Option<Uuid>,
        /// The start of the period.
        #[arg(long, value_parser = parse_time)]
        from: Option<String>,
        /// The end of the period.
        #[arg(long, value_parser = parse_time)]
        to: Option<String>,
    },
    /// List a thread's artifacts (videos, screenshots, files, pull
    /// requests), oldest first.
    Artifacts {
        /// The thread.
        thread: Uuid,
    },
    /// Download a stored artifact's bytes.
    Artifact {
        /// The thread.
        thread: Uuid,
        /// The artifact.
        artifact: Uuid,
        /// Where to write it (default: the artifact's id, with an extension
        /// for its type, in the current directory).
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
    },
    /// Start the thread's desktop if needed and print a URL that shows it
    /// live. The URL is a credential and expires within the hour.
    LiveView {
        /// The thread.
        thread: Uuid,
    },
    /// Give the desktop's keyboard and mouse to the user or back to the
    /// agent.
    Control {
        /// The thread.
        thread: Uuid,
        /// `user` or `agent`.
        #[arg(value_parser = parse_holder)]
        holder: ControlHolder,
    },
    /// Show or change settings: `settings`, `settings get`, `settings set
    /// <key> <value>` (`notify.turn_done false` for a notify flag).
    Settings {
        /// `get` or `set`.
        action: Option<String>,
        /// The setting.
        key: Option<String>,
        /// Its new value.
        value: Option<String>,
    },
    /// A terminal in the thread's machine, shared with the agent's
    /// (`--terminal agent`). Interactive when standard input is a
    /// terminal: Ctrl-] leaves it running. Opening one wakes the thread.
    Term {
        /// The thread.
        thread: Uuid,
        /// Attach to this terminal (`agent`, `u1`, …) instead of opening a
        /// new one.
        #[arg(long)]
        terminal: Option<String>,
        /// Type this line and Enter, print the output until none has come
        /// for `--quiet-ms`, then detach and exit.
        #[arg(long)]
        exec: Option<String>,
        /// How long without output ends `--exec`, in milliseconds.
        #[arg(long, default_value_t = 1000, requires = "exec")]
        quiet_ms: u64,
    },
    /// The secrets given to the agents of every thread: `secrets` lists
    /// their names, `secrets set NAME` reads the value from standard input
    /// (one final newline is dropped), `secrets delete NAME`.
    Secrets {
        /// `list`, `set` or `delete`.
        #[command(subcommand)]
        action: Option<SecretsAction>,
    },
    /// The linked GitHub account: `github link` prints the two linking
    /// URLs, `github repos` lists what is linked, `github unlink` forgets
    /// it.
    Github {
        /// `link`, `repos` or `unlink`.
        #[command(subcommand)]
        action: GithubAction,
    },
    /// List a directory of the thread's workspace, or print a file. The
    /// thread must be active.
    Files {
        /// The thread.
        thread: Uuid,
        /// The path in the workspace (default: the workspace itself).
        path: Option<String>,
    },
    /// The thread's changes against each repository's base. The thread
    /// must be active.
    Diff {
        /// The thread.
        thread: Uuid,
    },
    /// The background tasks of the thread's machine: running ones and the
    /// ended ones it still remembers. The thread must be active.
    Tasks {
        /// The thread.
        thread: Uuid,
    },
    /// One background task: `task output <thread> <task>` prints its
    /// output, `task stop <thread> <task>` stops it. The thread must be
    /// active.
    Task {
        /// `output` or `stop`.
        #[command(subcommand)]
        action: TaskAction,
    },
    /// The account: `account delete` deletes it, after asking.
    Account {
        /// `delete`.
        #[command(subcommand)]
        action: AccountAction,
    },
}

/// What `nanode account` does.
#[derive(Debug, Subcommand)]
pub enum AccountAction {
    /// Delete the account: every thread, its machines and stored files,
    /// secrets, the GitHub link, devices and settings. There is no undo.
    /// Asks for the word `delete` first, unless `--yes`; signs out after.
    Delete {
        /// Do not ask.
        #[arg(long)]
        yes: bool,
    },
}

/// What `nanode task` does.
#[derive(Debug, Subcommand)]
pub enum TaskAction {
    /// Print a task's output as it is, to standard output. Without
    /// `--offset`, the last `--limit` bytes; says on standard error where
    /// the next read starts when more is there.
    Output {
        /// The thread.
        thread: Uuid,
        /// The task (`nanode tasks` lists them).
        task: String,
        /// Where to start, in bytes of the task's log.
        #[arg(long)]
        offset: Option<u64>,
        /// The most bytes to print (the server's default is 64 KiB, its
        /// largest 256 KiB).
        #[arg(long)]
        limit: Option<u64>,
    },
    /// Stop a running task. Stopping an ended one changes nothing.
    Stop {
        /// The thread.
        thread: Uuid,
        /// The task.
        task: String,
    },
}

/// What `nanode secrets` does.
#[derive(Debug, Subcommand)]
pub enum SecretsAction {
    /// The secrets' names and when each was set.
    List,
    /// Set a secret; its value is read from standard input.
    Set {
        /// The name: capital letters, digits and `_`, not starting with a
        /// digit.
        name: String,
    },
    /// Delete a secret.
    Delete {
        /// The name.
        name: String,
    },
}

/// What `nanode github` does.
#[derive(Debug, Subcommand)]
pub enum GithubAction {
    /// Link a GitHub account: prints two URLs to open in a browser, then
    /// reads the link code the page shows at the end (a prompt on a
    /// terminal, else a line of standard input) and finishes the link. The
    /// code must come from a linking this same account started.
    Link {
        /// Finish a linking already started with the code its page showed,
        /// without asking for new URLs. (A code may start with `-`.)
        #[arg(long, allow_hyphen_values = true)]
        code: Option<String>,
    },
    /// The linked GitHub account and repositories.
    Repos,
    /// Forget the linked GitHub account and repositories.
    Unlink,
}

/// What `new` and `run` take.
#[derive(Debug, clap::Args)]
pub struct NewArgs {
    /// The repository, `owner/name` on GitHub.
    #[arg(long)]
    repo: Option<String>,
    /// The branch to start from (default: the repository's default branch).
    #[arg(long, requires = "repo")]
    base: Option<String>,
    /// The model.
    #[arg(long)]
    model: Option<String>,
    /// The title (default: the start of the message).
    #[arg(long)]
    title: Option<String>,
    /// Record the thread as started from this one, which must be one of
    /// yours that was not itself started from another.
    #[arg(long)]
    parent: Option<Uuid>,
    /// Send the message as `steer` (it starts the turn either way).
    #[arg(long)]
    steer: bool,
    /// The first message.
    message: Option<String>,
}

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
                    _ => prompt_password()?,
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

async fn secrets_command(ctx: &Ctx, action: SecretsAction) -> anyhow::Result<ExitCode> {
    match action {
        SecretsAction::List => {
            let list = ctx.api.secrets().await?;
            if ctx.json {
                json_line(&serde_json::to_value(&list)?);
            } else if list.secrets.is_empty() {
                line("No secrets.");
            } else {
                for s in &list.secrets {
                    line(&format!("{:<24} set {}", s.name, s.updated_at.to_rfc3339()));
                }
            }
        }
        SecretsAction::Set { name } => {
            check_secret_name(&name)?;
            let value = read_secret_value(&name)?;
            ctx.api.put_secret(&name, value).await?;
            ctx.print(&json!({ "name": name, "saved": true }), |v| {
                format!("Saved {}.", v["name"].as_str().unwrap_or(""))
            });
        }
        SecretsAction::Delete { name } => {
            check_secret_name(&name)?;
            ctx.api.delete_secret(&name).await?;
            ctx.print(&json!({ "name": name, "deleted": true }), |v| {
                format!("Deleted {}.", v["name"].as_str().unwrap_or(""))
            });
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The server checks names too; checking here keeps a name that is not one
/// out of the request's path.
fn check_secret_name(name: &str) -> anyhow::Result<()> {
    if !nanode_proto::client::is_valid_secret_name(name) {
        bail!("{name:?} is not a secret name: capital letters, digits and _, not starting with a digit");
    }
    Ok(())
}

/// A secret's value from standard input: typed without echo when it is a
/// terminal, else read to its end. One final newline is dropped, so
/// `echo value | nanode secrets set NAME` sets `value`.
fn read_secret_value(name: &str) -> anyhow::Result<nanode_proto::Secret> {
    let value = if std::io::stdin().is_terminal() {
        prompt_hidden(&format!("Value of {name}: "))?
    } else {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
            .context("reading the value from standard input (it must be UTF-8)")?;
        let trimmed = text
            .strip_suffix("\r\n")
            .or_else(|| text.strip_suffix('\n'))
            .unwrap_or(&text)
            .len();
        text.truncate(trimmed);
        text
    };
    if value.is_empty() {
        bail!("no value given");
    }
    Ok(nanode_proto::Secret::new(value))
}

/// Reads the link code: a prompt on a terminal, else the first line of
/// standard input.
fn read_link_code() -> anyhow::Result<nanode_proto::Secret> {
    let mut text = String::new();
    if std::io::stdin().is_terminal() {
        eprint!("Paste the link code shown on the page: ");
        let _ = std::io::stderr().flush();
    }
    std::io::stdin()
        .lock()
        .read_line(&mut text)
        .context("reading the link code from standard input")?;
    if text.trim().is_empty() {
        bail!(
            "no link code given, so nothing is linked. Open a URL above, then run \
             `nanode github link --code <code>` with the code the last page shows (ten minutes)"
        );
    }
    link_code(&text)
}

/// The link code in what the person gave: the code itself, or the page's
/// "open the app" address that carries it as `code`. Surrounding blanks
/// are dropped; anything that cannot be a code is refused here.
fn link_code(given: &str) -> anyhow::Result<nanode_proto::Secret> {
    let given = given.trim();
    let code = match url::Url::parse(given) {
        Ok(url) => url
            .query_pairs()
            .find(|(k, _)| k == "code")
            .map(|(_, v)| v.into_owned())
            .context("that address carries no link code")?,
        Err(_) => given.to_owned(),
    };
    if code.is_empty()
        || !code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!("that is not a link code: it is letters, digits, - and _ only, as the page shows it");
    }
    Ok(nanode_proto::Secret::new(code))
}

async fn github_command(ctx: &Ctx, action: GithubAction) -> anyhow::Result<ExitCode> {
    match action {
        GithubAction::Link { code } => {
            let code = match code {
                Some(code) => link_code(&code)?,
                None => {
                    let urls = ctx.api.github_install_url().await?;
                    if ctx.json {
                        json_line(&serde_json::to_value(&urls)?);
                    } else {
                        line(&format!(
                            "Open one of these in a browser before {} (each works once):\n\n\
                             To install Nanode's GitHub App, or add repositories to it:\n  {}\n\n\
                             If your repositories already have the App, to let Nanode see which you can reach:\n  {}\n\n\
                             The last page shows a link code.",
                            urls.expires_at.to_rfc3339(),
                            urls.url.expose(),
                            urls.authorize_url.expose()
                        ));
                    }
                    read_link_code()?
                }
            };
            match ctx.api.github_link(code).await {
                Ok(()) => {}
                Err(e) if e.code() == Some("invalid_request") => bail!(
                    "the link code did not work: it is used, older than ten minutes, mistyped, or from a \
                     linking another account started. Run `nanode github link` again"
                ),
                Err(e) => return Err(e.into()),
            }
            ctx.print(&json!({ "linked": true }), |_| {
                "Linked. `nanode github repos` lists the repositories.".to_owned()
            });
        }
        GithubAction::Repos => {
            let repos = ctx.api.github_repos().await?;
            if ctx.json {
                json_line(&serde_json::to_value(&repos)?);
            } else {
                match &repos.github_login {
                    None => line("No GitHub account is linked: run `nanode github link`."),
                    Some(login) => {
                        line(&format!("GitHub account: {login}"));
                        let mut any = false;
                        for installation in &repos.installations {
                            for r in &installation.repos {
                                any = true;
                                line(&format!("  {}/{} ({})", r.owner, r.name, r.default_branch));
                            }
                        }
                        if !any {
                            line("  No repository is linked.");
                        }
                    }
                }
            }
        }
        GithubAction::Unlink => {
            ctx.api.github_unlink().await?;
            ctx.print(&json!({ "unlinked": true }), |_| {
                "The GitHub account and its repositories are forgotten.".to_owned()
            });
        }
    }
    Ok(ExitCode::SUCCESS)
}

async fn files(ctx: &Ctx, thread: Uuid, path: Option<&str>) -> anyhow::Result<ExitCode> {
    let result = ctx.api.files(thread, path).await?;
    if ctx.json {
        json_line(&serde_json::to_value(&result)?);
        return Ok(ExitCode::SUCCESS);
    }
    match result {
        FilesResult::Directory(listing) => {
            for entry in &listing.entries {
                let size = entry.bytes.map(|b| b.to_string()).unwrap_or_default();
                let slash = if entry.kind == FileKind::Directory {
                    "/"
                } else {
                    ""
                };
                line(&format!(
                    "{:<9} {size:>10}  {}{slash}",
                    entry.kind.as_str(),
                    entry.name
                ));
            }
            if listing.truncated {
                eprintln!("(more entries than were listed)");
            }
        }
        FilesResult::File(file) => match &file.text {
            Some(text) => {
                let mut out = std::io::stdout().lock();
                out.write_all(text.as_bytes())?;
                out.flush()?;
                if file.truncated {
                    eprintln!("\n(cut: the file has {} bytes)", file.bytes);
                }
            }
            None => line(&format!("{}: not text, {} bytes", file.path, file.bytes)),
        },
    }
    Ok(ExitCode::SUCCESS)
}

async fn diff(ctx: &Ctx, thread: Uuid) -> anyhow::Result<ExitCode> {
    let result = ctx.api.diff(thread).await?;
    if ctx.json {
        json_line(&serde_json::to_value(&result)?);
        return Ok(ExitCode::SUCCESS);
    }
    if result.repos.is_empty() {
        line("No repository in the workspace.");
    }
    for repo in &result.repos {
        line(&format!("== {} (against {})", repo.path, repo.base));
        let mut out = std::io::stdout().lock();
        out.write_all(repo.diff.as_bytes())?;
        out.flush()?;
        if repo.truncated {
            eprintln!("(the diff of {} was cut)", repo.path);
        }
    }
    Ok(ExitCode::SUCCESS)
}

async fn tasks(ctx: &Ctx, thread: Uuid) -> anyhow::Result<ExitCode> {
    let list = ctx.api.tasks(thread).await?;
    if ctx.json {
        json_line(&serde_json::to_value(&list)?);
        return Ok(ExitCode::SUCCESS);
    }
    if list.tasks.is_empty() {
        line("No background task.");
    }
    let now = chrono::Utc::now();
    for task in &list.tasks {
        line(&output::task_row(task, now));
    }
    Ok(ExitCode::SUCCESS)
}

async fn task_command(ctx: &Ctx, action: TaskAction) -> anyhow::Result<ExitCode> {
    match action {
        TaskAction::Output {
            thread,
            task,
            offset,
            limit,
        } => {
            check_task_id(&task)?;
            let out = ctx.api.task_output(thread, &task, offset, limit).await?;
            if ctx.json {
                json_line(&serde_json::to_value(&out)?);
                return Ok(ExitCode::SUCCESS);
            }
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(out.text.as_bytes())?;
            stdout.flush()?;
            if out.next_offset < out.total_bytes {
                eprintln!(
                    "(more: {} of {} bytes read; --offset {} reads on)",
                    out.next_offset, out.total_bytes, out.next_offset
                );
            }
        }
        TaskAction::Stop { thread, task } => {
            check_task_id(&task)?;
            let stopped = ctx.api.task_stop(thread, &task).await?;
            if ctx.json {
                json_line(&serde_json::to_value(&stopped)?);
            } else {
                line(&output::task_row(&stopped.task, chrono::Utc::now()));
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The server checks task ids too; checking here gives a plain message for
/// one that cannot be a task's. `.` and `..` would be taken as steps of the
/// URL's path, not as a segment, and change the route.
fn check_task_id(task: &str) -> anyhow::Result<()> {
    if !nanode_proto::common::is_valid_opaque_id(task)
        || task.chars().any(|c| c.is_ascii_control())
        || task == "."
        || task == ".."
    {
        bail!("{task:?} is not a task id: `nanode tasks <thread>` lists them");
    }
    Ok(())
}

fn parse_holder(raw: &str) -> Result<ControlHolder, String> {
    match raw {
        "user" => Ok(ControlHolder::User),
        "agent" => Ok(ControlHolder::Agent),
        other => Err(format!("{other:?} is neither user nor agent")),
    }
}

/// The thread's `artifact.created` events, read page by page from the start.
async fn artifacts(ctx: &Ctx, thread: Uuid) -> anyhow::Result<ExitCode> {
    let mut after = 0;
    let mut found = Vec::new();
    loop {
        let page = ctx
            .api
            .events(
                thread,
                &EventsQuery {
                    after_seq: Some(after),
                    before_seq: None,
                    limit: Some(EVENTS_PAGE),
                },
            )
            .await?;
        for event in &page.events {
            if let Ok(EventData::ArtifactCreated(a)) = event.parse() {
                found.push((event.seq, a));
            }
        }
        match page.events.last() {
            Some(last) if last.seq < page.last_seq => after = last.seq,
            _ => break,
        }
    }
    for (seq, a) in &found {
        let mut value = serde_json::to_value(a)?;
        value["seq"] = json!(seq);
        ctx.print(&value, |v| {
            let size = v["bytes"]
                .as_u64()
                .map(|b| format!(" {b} bytes"))
                .unwrap_or_default();
            let place = if v["stored"] == true {
                String::new()
            } else {
                format!(" {}", v["url"].as_str().unwrap_or(""))
            };
            format!(
                "{} {:<12} {}{size}{place}",
                v["artifact_id"].as_str().unwrap_or(""),
                v["kind"].as_str().unwrap_or(""),
                v["title"].as_str().unwrap_or("")
            )
        });
    }
    if !ctx.json && found.is_empty() {
        line("No artifacts.");
    }
    Ok(ExitCode::SUCCESS)
}

/// How many events `artifacts` reads per request.
const EVENTS_PAGE: u32 = 1000;

async fn download_artifact(
    ctx: &Ctx,
    thread: Uuid,
    artifact: Uuid,
    output: Option<PathBuf>,
) -> anyhow::Result<ExitCode> {
    let url = ctx.api.artifact_url(thread, artifact).await?;
    let (bytes, mime) = ctx.api.download(&url).await?;
    let path = output.unwrap_or_else(|| {
        PathBuf::from(format!(
            "{artifact}{}",
            extension_for(mime.as_deref().unwrap_or(""))
        ))
    });
    std::fs::write(&path, &bytes).with_context(|| format!("writing {}", path.display()))?;
    ctx.print(
        &json!({ "artifact_id": artifact, "path": path.display().to_string(), "bytes": bytes.len(), "mime": mime }),
        |v| format!("Saved {} bytes to {}.", v["bytes"], v["path"].as_str().unwrap_or("")),
    );
    Ok(ExitCode::SUCCESS)
}

/// A file extension for a media type, with its dot; empty when unknown.
fn extension_for(mime: &str) -> &'static str {
    match mime.split(';').next().unwrap_or("").trim() {
        "video/mp4" => ".mp4",
        "video/webm" => ".webm",
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "text/plain" => ".txt",
        "application/json" => ".json",
        _ => "",
    }
}

fn prompt_password() -> anyhow::Result<String> {
    let password = prompt_hidden("Password: ")?;
    if password.is_empty() {
        bail!("no password given");
    }
    Ok(password)
}

/// Asks on standard error and reads one line, without echo when standard
/// input is a terminal.
fn prompt_hidden(prompt: &str) -> anyhow::Result<String> {
    let stdin = std::io::stdin();
    let tty = stdin.is_terminal();
    eprint!("{prompt}");
    let _ = std::io::stderr().flush();
    // Turn echo off while the password is typed.
    let stty = |arg: &str| {
        std::process::Command::new("stty")
            .arg(arg)
            .stdin(std::fs::File::open("/dev/tty").map_or_else(|_| std::process::Stdio::null(), Into::into))
            .status()
    };
    if tty {
        let _ = stty("-echo");
    }
    let mut answer = String::new();
    let read = stdin.lock().read_line(&mut answer);
    if tty {
        let _ = stty("echo");
        eprintln!();
    }
    read.context("reading standard input")?;
    Ok(answer.trim_end_matches(['\r', '\n']).to_owned())
}

/// What deleting the account does, for the user to read before they
/// confirm. `deletes_sign_in` is the server's `limits.deletes_sign_in`.
fn deletion_notice(deletes_sign_in: bool) -> String {
    let sign_in = if deletes_sign_in {
        "Your sign-in is deleted too."
    } else {
        "Your sign-in stays: signing in again finds an empty account."
    };
    format!(
        "This deletes your Nanode account: every thread with its machines and stored files, \
         your secrets, GitHub link, devices and settings. There is no undo.\n{sign_in}\n\
         Not deleted: commits, branches and pull requests on GitHub (remove Nanode's GitHub App \
         there yourself), what the model and sandbox providers keep under their own rules, \
         and the service's logs (ids, no content)."
    )
}

async fn delete_account(ctx: &Ctx, yes: bool) -> anyhow::Result<ExitCode> {
    let me = ctx.api.get_value("/v1/me", &[]).await?;
    let deletes_sign_in = me["limits"]["deletes_sign_in"].as_bool().unwrap_or(false);
    eprintln!("{}", deletion_notice(deletes_sign_in));
    if !yes {
        eprint!("Type delete to confirm: ");
        let _ = std::io::stderr().flush();
        let mut answer = String::new();
        std::io::stdin()
            .read_line(&mut answer)
            .context("reading the confirmation")?;
        if answer.trim() != "delete" {
            bail!("not confirmed; nothing was deleted");
        }
    }
    // The server wants a token issued in the last few minutes.
    ctx.api.sessions().lock().await.refresh().await?;
    ctx.api.delete_me().await?;
    ctx.api.sessions().lock().await.logout().await?;
    ctx.print(
        &json!({ "deleting": true, "deletes_sign_in": deletes_sign_in }),
        |_| "The account is being deleted. Signed out.".to_owned(),
    );
    Ok(ExitCode::SUCCESS)
}

async fn whoami(ctx: &Ctx) -> anyhow::Result<ExitCode> {
    let me = ctx.api.get_value("/v1/me", &[]).await?;
    let email = ctx
        .api
        .sessions()
        .lock()
        .await
        .current()
        .map(|s| s.email.clone())
        .unwrap_or_default();
    let device = ctx.settings.device_id()?;
    let value = json!({ "user_id": me["user_id"], "email": email, "device_id": device });
    ctx.print(&value, |v| {
        format!(
            "{} ({}) on device {}",
            v["email"].as_str().unwrap_or(""),
            v["user_id"].as_str().unwrap_or(""),
            v["device_id"].as_str().unwrap_or("")
        )
    });
    Ok(ExitCode::SUCCESS)
}

async fn threads(ctx: &Ctx, all: bool) -> anyhow::Result<ExitCode> {
    let list = ctx.api.threads(all).await?;
    if ctx.json {
        json_line(&serde_json::to_value(&list)?);
        return Ok(ExitCode::SUCCESS);
    }
    for t in &list.threads {
        let unread = if t.is_unread() { "*" } else { " " };
        let repo = t
            .repo
            .as_ref()
            .map(|r| format!(" {}/{}", r.owner, r.name))
            .unwrap_or_default();
        let parent = t
            .parent_thread_id
            .map(|p| format!(" (from {p})"))
            .unwrap_or_default();
        line(&format!(
            "{unread} {} {:<8} {}{repo}{parent}",
            t.id,
            output::state_label(t),
            t.title
        ));
    }
    Ok(ExitCode::SUCCESS)
}

/// A time for `--from` and `--to`: RFC 3339, or a date meaning its
/// midnight in UTC. Given to the server in RFC 3339.
fn parse_time(raw: &str) -> Result<String, String> {
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(raw) {
        return Ok(t.with_timezone(&chrono::Utc).to_rfc3339());
    }
    chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .map(|d| d.and_time(chrono::NaiveTime::MIN).and_utc().to_rfc3339())
        .map_err(|_| format!("{raw:?} is neither an RFC 3339 time nor a date (YYYY-MM-DD)"))
}

/// A created thread and the `client_msg_id` of its first message, if any.
struct Created(nanode_proto::client::Thread, Option<String>);

async fn create(ctx: &Ctx, a: &NewArgs) -> anyhow::Result<Created> {
    let repo = match &a.repo {
        None => None,
        Some(full) => {
            let (owner, name) = full
                .split_once('/')
                .filter(|(o, n)| !o.is_empty() && !n.is_empty() && !n.contains('/'))
                .context("--repo takes owner/name")?;
            Some(RepoRef {
                provider: RepoProvider::Github,
                owner: owner.to_owned(),
                name: name.to_owned(),
                base_branch: a.base.clone(),
            })
        }
    };
    let message = a.message.as_ref().map(|text| NewMessage {
        client_msg_id: Uuid::new_v4().to_string(),
        text: text.clone(),
        mode: a.steer.then_some(MessageMode::Steer),
    });
    let client_msg_id = message.as_ref().map(|m| m.client_msg_id.clone());
    let thread = ctx
        .api
        .create_thread(&CreateThread {
            id: Uuid::new_v4(),
            title: a.title.clone(),
            repo,
            model: a.model.clone(),
            effort: None,
            message,
            parent_thread_id: a.parent,
        })
        .await?;
    Ok(Created(thread, client_msg_id))
}

/// Follows a thread until the turn one message started ends.
struct RunWatch {
    printer: Printer,
    client_msg_id: String,
    input_seq: Option<i64>,
    turn: Option<Uuid>,
    outcome: Option<u8>,
}

impl Handler for RunWatch {
    fn record(&mut self, raw: &Value) {
        self.printer.record(raw);
    }

    fn delta(&mut self, log: &ThreadLog, delta: &Delta, outcome: &DeltaOutcome) {
        self.printer.delta(log, delta, outcome);
    }

    fn applied(&mut self, log: &ThreadLog, event: &Event) -> ControlFlow<()> {
        let _ = self.printer.applied(log, event);
        match event.parse() {
            Ok(EventData::MessageUser(m)) if m.client_msg_id == self.client_msg_id => {
                self.input_seq = Some(event.seq);
            }
            Ok(EventData::TurnStarted(t)) if self.input_seq.is_some_and(|s| t.input_seqs.contains(&s)) => {
                self.turn = event.turn_id;
            }
            Ok(EventData::InputConsumed(c)) if Some(c.input_seq) == self.input_seq => {
                match event.turn_id {
                    Some(turn) => self.turn = Some(turn),
                    // Handled without a turn: nothing more to wait for.
                    None => {
                        self.outcome = Some(0);
                        return ControlFlow::Break(());
                    }
                }
            }
            Ok(EventData::InputCancelled(c)) if self.input_seq.is_some_and(|s| c.input_seqs.contains(&s)) => {
                self.outcome = Some(EXIT_ABORTED);
                return ControlFlow::Break(());
            }
            Ok(EventData::TurnCompleted(t)) if event.turn_id.is_some() && event.turn_id == self.turn => {
                self.outcome = Some(match t.status {
                    TurnStatus::Completed => 0,
                    TurnStatus::Aborted => EXIT_ABORTED,
                    _ => EXIT_FAILED,
                });
                return ControlFlow::Break(());
            }
            // The thread gave up (it could not wake, say) before the turn
            // ended or began: no `turn.completed` is coming. Only a failure
            // after this run's own message counts, not one in the history.
            Ok(EventData::ThreadState(s))
                if s.state == ThreadState::Failed && self.input_seq.is_some_and(|i| event.seq > i) =>
            {
                if !self.printer.is_json() {
                    eprintln!("nanode: {}", failed_thread(s.detail.as_deref()));
                }
                self.outcome = Some(EXIT_FAILED);
                return ControlFlow::Break(());
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }
}

/// What `run` says when the thread fails under it.
fn failed_thread(detail: Option<&str>) -> String {
    match detail {
        Some(detail) if !detail.is_empty() => format!("the thread failed: {detail}"),
        _ => "the thread failed".to_owned(),
    }
}

async fn run(ctx: &Ctx, a: &NewArgs) -> anyhow::Result<ExitCode> {
    if a.message.is_none() {
        bail!("run needs a message");
    }
    let Created(thread, client_msg_id) = create(ctx, a).await?;
    if !ctx.json {
        line(&format!("thread {}", thread.id));
    }
    let mut watch = RunWatch {
        printer: Printer::new(ctx.json),
        client_msg_id: client_msg_id.unwrap_or_default(),
        input_seq: None,
        turn: None,
        outcome: None,
    };
    let mut conn = Connection::new(ctx.api.clone(), ctx.settings.device_id()?);
    conn.follow(thread.id, Some(0));
    conn.run(&mut watch).await?;
    Ok(ExitCode::from(watch.outcome.unwrap_or(1)))
}

async fn settings_command(
    ctx: &Ctx,
    action: Option<String>,
    key: Option<String>,
    value: Option<String>,
) -> anyhow::Result<ExitCode> {
    match action.as_deref() {
        None | Some("get") => {
            let me = ctx.api.get_value("/v1/me", &[]).await?;
            let settings = &me["settings"];
            let shown = match &key {
                Some(k) => setting_at(settings, k).with_context(|| format!("no setting {k}"))?,
                None => settings.clone(),
            };
            ctx.print(&shown, |v| match v {
                Value::Object(map) => map
                    .iter()
                    .map(|(k, v)| format!("{k} = {v}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                other => other.to_string(),
            });
        }
        Some("set") => {
            let (Some(key), Some(value)) = (key, value) else {
                bail!("usage: nanode settings set <key> <value>");
            };
            // Numbers and booleans as such; anything else as a string.
            let parsed: Value = serde_json::from_str(&value).unwrap_or(Value::String(value));
            let patch = match key.split_once('.') {
                Some((outer, inner)) => json!({ outer: { inner: parsed } }),
                None => json!({ key: parsed }),
            };
            let settings = ctx.api.patch_settings(&patch).await?;
            ctx.print(&settings, |_| "Saved.".to_owned());
        }
        Some(other) => bail!("unknown settings action {other:?}: use get or set"),
    }
    Ok(ExitCode::SUCCESS)
}

fn setting_at(settings: &Value, key: &str) -> Option<Value> {
    key.split('.').try_fold(settings, |v, part| v.get(part)).cloned()
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::*;

    #[test]
    fn usage_times_are_rfc_3339_or_dates() {
        assert_eq!(
            parse_time("2026-12-03T01:02:03.5+01:00").as_deref(),
            Ok("2026-12-03T00:02:03.500+00:00")
        );
        assert_eq!(
            parse_time("2026-12-01").as_deref(),
            Ok("2026-12-01T00:00:00+00:00")
        );
        assert!(parse_time("yesterday").is_err());
    }

    #[test]
    fn a_thread_s_usage_has_no_period() {
        let thread = "0193a3c2-1f6e-7a4b-9c1d-2e3f4a5b6c7d";
        assert!(Args::try_parse_from(["nanode", "usage", "--thread", thread]).is_ok());
        assert!(
            Args::try_parse_from(["nanode", "usage", "--from", "2026-12-01", "--to", "2026-12-02"]).is_ok()
        );
        assert!(
            Args::try_parse_from(["nanode", "usage", "--thread", thread, "--from", "2026-12-01"]).is_err()
        );
    }

    #[test]
    fn github_link_takes_a_code_or_asks_for_one() {
        let args = Args::try_parse_from(["nanode", "github", "link", "--code", "abc"]).expect("parses");
        assert!(matches!(
            args.command,
            Command::Github {
                action: GithubAction::Link { code: Some(c) }
            } if c == "abc"
        ));
        // Base64url: a code may start with `-`.
        let args = Args::try_parse_from(["nanode", "github", "link", "--code", "-sAbc_d"]).expect("parses");
        assert!(matches!(
            args.command,
            Command::Github {
                action: GithubAction::Link { code: Some(c) }
            } if c == "-sAbc_d"
        ));
        let args = Args::try_parse_from(["nanode", "github", "link"]).expect("parses");
        assert!(matches!(
            args.command,
            Command::Github {
                action: GithubAction::Link { code: None }
            }
        ));
    }

    #[test]
    fn a_link_code_is_read_from_the_code_or_the_app_address() {
        let code = "Zm9vYmFyLWJhel9xdXV4LTAxMjM0NTY3ODkwMTIzNDU";
        assert_eq!(link_code(&format!("  {code}\n")).unwrap().expose(), code);
        assert_eq!(
            link_code(&format!("nanode://link?code={code}")).unwrap().expose(),
            code
        );
        assert!(link_code("").is_err());
        assert!(link_code("two words").is_err());
        assert!(link_code("<code id=\"link-code\">").is_err());
        assert!(link_code("https://example.test/no-code").is_err());
    }

    #[test]
    fn tasks_take_a_thread_and_a_task() {
        let thread = "0193a3c2-1f6e-7a4b-9c1d-2e3f4a5b6c7d";
        let args = Args::try_parse_from(["nanode", "tasks", thread]).expect("parses");
        assert!(matches!(args.command, Command::Tasks { .. }));
        let args = Args::try_parse_from([
            "nanode", "--json", "task", "output", thread, "t-abc", "--offset", "10", "--limit", "20",
        ])
        .expect("parses");
        assert!(args.json);
        assert!(matches!(
            args.command,
            Command::Task {
                action: TaskAction::Output { task, offset: Some(10), limit: Some(20), .. }
            } if task == "t-abc"
        ));
        let args = Args::try_parse_from(["nanode", "task", "stop", thread, "t-abc"]).expect("parses");
        assert!(matches!(
            args.command,
            Command::Task { action: TaskAction::Stop { task, .. } } if task == "t-abc"
        ));
        assert!(Args::try_parse_from(["nanode", "task", "stop", "not-a-thread", "t-abc"]).is_err());
        assert!(check_task_id("t-abc").is_ok());
        assert!(check_task_id("").is_err());
        assert!(check_task_id(&"x".repeat(65)).is_err());
        assert!(check_task_id("t\nabc").is_err());
        assert!(check_task_id("t-é").is_err());
        assert!(check_task_id(".").is_err());
        assert!(check_task_id("..").is_err());
        assert!(check_task_id("...").is_ok());
    }

    #[test]
    fn new_takes_a_parent() {
        let parent = "0193a3c2-1f6e-7a4b-9c1d-2e3f4a5b6c7d";
        let args = Args::try_parse_from(["nanode", "new", "--parent", parent, "hello"]).expect("parses");
        let Command::New(a) = args.command else {
            panic!("not new");
        };
        assert_eq!(a.parent, Some(parent.parse().unwrap()));
        assert!(Args::try_parse_from(["nanode", "new", "--parent", "nope"]).is_err());
    }

    fn run_watch() -> RunWatch {
        RunWatch {
            printer: Printer::new(false),
            client_msg_id: "m-run".to_owned(),
            input_seq: None,
            turn: None,
            outcome: None,
        }
    }

    fn event(log: &ThreadLog, seq: i64, ty: &str, turn: Option<Uuid>, data: Value) -> Event {
        serde_json::from_value(json!({
            "thread_id": log.thread_id, "seq": seq, "ts": "2026-12-04T01:02:03.123Z",
            "type": ty, "turn_id": turn, "data": data,
        }))
        .expect("an event")
    }

    fn failed(log: &ThreadLog, seq: i64) -> Event {
        event(
            log,
            seq,
            "thread.state",
            None,
            json!({"state": "failed", "reason": "error", "detail": "start_daemon: provider error: no"}),
        )
    }

    fn message(log: &ThreadLog, seq: i64, client_msg_id: &str) -> Event {
        event(
            log,
            seq,
            "message.user",
            None,
            json!({"client_msg_id": client_msg_id, "text": "hi", "mode": "queue"}),
        )
    }

    #[test]
    fn run_ends_failed_when_the_thread_fails_after_its_message() {
        let log = ThreadLog::new(Uuid::now_v7(), None);
        let mut watch = run_watch();
        // A failure in the history, and another sender's message, before
        // this run's message: not this run's.
        assert!(watch.applied(&log, &failed(&log, 1)).is_continue());
        assert!(watch.applied(&log, &message(&log, 2, "m-other")).is_continue());
        assert!(watch.applied(&log, &failed(&log, 3)).is_continue());
        assert_eq!(watch.outcome, None);
        assert!(watch.applied(&log, &message(&log, 4, "m-run")).is_continue());
        let waking = event(
            &log,
            5,
            "thread.state",
            None,
            json!({"state": "waking", "reason": "user_message"}),
        );
        assert!(watch.applied(&log, &waking).is_continue());
        assert!(watch.applied(&log, &failed(&log, 6)).is_break());
        assert_eq!(watch.outcome, Some(EXIT_FAILED));
    }

    #[test]
    fn run_ends_failed_when_the_thread_fails_during_its_turn() {
        let log = ThreadLog::new(Uuid::now_v7(), None);
        let mut watch = run_watch();
        let turn = Uuid::now_v7();
        assert!(watch.applied(&log, &message(&log, 1, "m-run")).is_continue());
        let started = event(
            &log,
            2,
            "turn.started",
            Some(turn),
            json!({"trigger": "user", "input_seqs": [1]}),
        );
        assert!(watch.applied(&log, &started).is_continue());
        assert_eq!(watch.turn, Some(turn));
        assert!(watch.applied(&log, &failed(&log, 3)).is_break());
        assert_eq!(watch.outcome, Some(EXIT_FAILED));
    }

    #[test]
    fn a_failed_thread_says_why() {
        assert_eq!(
            failed_thread(Some("start_daemon: provider error: no")),
            "the thread failed: start_daemon: provider error: no"
        );
        assert_eq!(failed_thread(Some("")), "the thread failed");
        assert_eq!(failed_thread(None), "the thread failed");
    }
}
