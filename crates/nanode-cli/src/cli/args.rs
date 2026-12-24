//! The command line: every command with its arguments, and the values that
//! are read from text here.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use nanode_proto::common::ControlHolder;
use uuid::Uuid;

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
    pub(super) repo: Option<String>,
    /// The branch to start from (default: the repository's default branch).
    #[arg(long, requires = "repo")]
    pub(super) base: Option<String>,
    /// The model.
    #[arg(long)]
    pub(super) model: Option<String>,
    /// The title (default: the start of the message).
    #[arg(long)]
    pub(super) title: Option<String>,
    /// Record the thread as started from this one, which must be one of
    /// yours that was not itself started from another.
    #[arg(long)]
    pub(super) parent: Option<Uuid>,
    /// Send the message as `steer` (it starts the turn either way).
    #[arg(long)]
    pub(super) steer: bool,
    /// The first message.
    pub(super) message: Option<String>,
}

fn parse_holder(raw: &str) -> Result<ControlHolder, String> {
    match raw {
        "user" => Ok(ControlHolder::User),
        "agent" => Ok(ControlHolder::Agent),
        other => Err(format!("{other:?} is neither user nor agent")),
    }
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

#[cfg(test)]
mod tests {
    use super::super::workspace::check_task_id;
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
}
