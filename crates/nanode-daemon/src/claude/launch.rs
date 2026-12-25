//! How a `claude` process is started (harness-claude-code.md, Launch): its
//! command line, its environment, and what it reads on its descriptors.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use nanode_proto::Secret;
use uuid::Uuid;

use crate::harness::Launch;

/// The descriptor on which `claude` reads the plan's token
/// (`CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR`): a pipe, so that the token
/// is in no environment (`/proc/<pid>/environ` is readable by the agent's
/// own commands, which run as the same user), no argument and no file.
/// Claude Code reads it to the end at its start and gives its commands
/// neither the variable nor the token.
pub const TOKEN_FD: i32 = 3;

/// The descriptor on which `claude` reads its MCP configuration
/// (`--mcp-config /dev/fd/4`): it holds the bearer token of Nanode's MCP
/// server, which must reach no other process (`mcp.rs`).
pub const MCP_FD: i32 = 4;

/// What `claude` is given in place of its settings files: no hooks, no
/// way into `bypassPermissions` (harness-claude-code.md, Settings).
const SETTINGS: &str = r#"{"disableAllHooks":true,"permissions":{"disableBypassPermissionsMode":"disable"}}"#;

/// The credential `claude` sends to the forwarder in key mode. The
/// forwarder replaces it with the proxy token; it is not a key.
pub const DUMMY_KEY: &str = "nanode-dummy-claude-code-key";

/// Claude Code's tools that are taken away (`--disallowedTools`): they ask
/// someone at a terminal (questions, plan mode), outlive the run
/// (schedules, wake-ups) or move the agent out of the repository the
/// daemon captures (worktrees).
pub const DISALLOWED_TOOLS: &[&str] = &[
    "AskUserQuestion",
    "EnterPlanMode",
    "ExitPlanMode",
    "CronCreate",
    "CronDelete",
    "CronList",
    "ScheduleWakeup",
    "EnterWorktree",
    "ExitWorktree",
];

/// Taken away too on the user's key: WebSearch is a server-side tool the
/// API bills per search, which the model proxy's meter cannot see. (On the
/// plan it is the plan's. WebFetch stays: it fetches from the machine and
/// its summary is a model call on the thread's model, through the proxy.)
pub const DISALLOWED_ON_KEY: &[&str] = &["WebSearch"];

/// Which credential a `claude` process runs on.
#[derive(Clone, PartialEq, Eq)]
pub enum Credential {
    /// The user's Claude plan: its OAuth token, on [`TOKEN_FD`], straight
    /// to Anthropic.
    Plan(Secret),
    /// The user's own API key, through the forwarder and the model proxy:
    /// `ANTHROPIC_BASE_URL` at the forwarder, [`DUMMY_KEY`] as the bearer.
    Key { forwarder: SocketAddr },
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Plan(_) => f.write_str("Plan"),
            Self::Key { forwarder } => write!(f, "Key({forwarder})"),
        }
    }
}

/// Everything a `claude` process is started from.
pub struct Start<'a> {
    pub program: &'a Path,
    pub cwd: PathBuf,
    /// The machine's environment for the agent, the user's secrets
    /// included. Anything named `ANTHROPIC_*` or `CLAUDE_*` is dropped from
    /// it: the daemon alone says where `claude` sends its calls and on
    /// which credential.
    pub env: Vec<(String, String)>,
    /// `CLAUDE_CONFIG_DIR`, in the agent's home.
    pub config_dir: &'a Path,
    /// The MCP configuration (`mcp.rs`, [`crate::mcp::Server::config`]).
    pub mcp_config: &'a Secret,
    pub model: &'a str,
    /// The session: the thread's id.
    pub session: Uuid,
    /// The transcript to resume, when the session has one.
    pub resume: Option<PathBuf>,
    pub credential: &'a Credential,
}

/// The command line and environment of `claude` (harness-claude-code.md,
/// Launch).
pub fn launch(s: &Start<'_>) -> Launch {
    let mut env: Vec<(String, String)> = s
        .env
        .iter()
        .filter(|(name, _)| !name.starts_with("ANTHROPIC_") && !name.starts_with("CLAUDE_"))
        .cloned()
        .collect();
    let mut set = |name: &str, value: &str| env.push((name.to_owned(), value.to_owned()));
    set("CLAUDE_CONFIG_DIR", &s.config_dir.to_string_lossy());
    set("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
    set("DISABLE_UPDATES", "1");
    set("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS", "1");
    // The model proxy allows the thread's model only: every alias and
    // every subagent uses it.
    for name in [
        "ANTHROPIC_MODEL",
        "ANTHROPIC_DEFAULT_OPUS_MODEL",
        "ANTHROPIC_DEFAULT_SONNET_MODEL",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        "CLAUDE_CODE_SUBAGENT_MODEL",
    ] {
        set(name, s.model);
    }
    match s.credential {
        Credential::Plan(_) => set("CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR", &TOKEN_FD.to_string()),
        Credential::Key { forwarder } => {
            set("ANTHROPIC_BASE_URL", &format!("http://{forwarder}"));
            set("ANTHROPIC_AUTH_TOKEN", DUMMY_KEY);
        }
    }
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--input-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--replay-user-messages",
        "--permission-prompt-tool",
        "stdio",
        "--strict-mcp-config",
        // No settings file is read: the repository's and the config
        // directory's are the agent's to write, and could allow tools
        // without asking, add hooks, or send the plan's token elsewhere
        // through an `env` block. The daemon's own take their place.
        "--setting-sources=",
        "--settings",
        SETTINGS,
    ]
    .iter()
    .map(|a| (*a).to_owned())
    .collect();
    args.push("--mcp-config".into());
    args.push(format!("/dev/fd/{MCP_FD}"));
    args.push("--model".into());
    args.push(s.model.to_owned());
    let mut disallowed = DISALLOWED_TOOLS.to_vec();
    if matches!(s.credential, Credential::Key { .. }) {
        disallowed.extend_from_slice(DISALLOWED_ON_KEY);
    }
    args.push("--disallowedTools".into());
    args.push(disallowed.join(","));
    match &s.resume {
        Some(transcript) => {
            args.push("--resume".into());
            args.push(transcript.to_string_lossy().into_owned());
            // The session may have been started on the other credential.
            args.push("--allow-account-switch".into());
        }
        None => {
            args.push("--session-id".into());
            args.push(s.session.to_string());
        }
    }
    let mut fds = vec![(MCP_FD, s.mcp_config.clone())];
    if let Credential::Plan(token) = s.credential {
        fds.push((TOKEN_FD, token.clone()));
    }
    Launch {
        program: s.program.to_path_buf(),
        args,
        cwd: s.cwd.clone(),
        env,
        fds,
    }
}

/// The name of Claude Code's project directory for `cwd`, in
/// `<config>/projects`: the path with every character that is not an ASCII
/// letter or digit replaced by `-`. (Claude Code cuts and hashes names over
/// 200 characters; the daemon finds a transcript by its file name,
/// [`find_transcript`], so only a restore writes into this one.)
pub fn project_name(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// The transcript of `session`, `<config>/projects/*/<session>.jsonl`, if
/// there is one.
pub fn find_transcript(config_dir: &Path, session: Uuid) -> Option<PathBuf> {
    let name = format!("{session}.jsonl");
    std::fs::read_dir(config_dir.join("projects"))
        .ok()?
        .flatten()
        .map(|e| e.path().join(&name))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fwd() -> SocketAddr {
        "127.0.0.1:4100".parse().expect("addr")
    }

    #[test]
    fn launch_sets_the_credential_and_nothing_else_can() {
        let dir = Path::new("/home/agent/.claude");
        let env = vec![
            ("PATH".to_owned(), "/bin".to_owned()),
            (
                "ANTHROPIC_API_KEY".to_owned(),
                "sk-ant-fake-users-secret".to_owned(),
            ),
            ("CLAUDE_CODE_USE_BEDROCK".to_owned(), "1".to_owned()),
        ];
        let plan = Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy"));
        let mcp = Secret::new(
            r#"{"mcpServers":{"nanode":{"headers":{"Authorization":"Bearer nanode-mcp-dummy"}}}}"#,
        );
        let start = Start {
            program: Path::new("/opt/nanode/claude/claude"),
            cwd: PathBuf::from("/workspace/repo"),
            env: env.clone(),
            config_dir: dir,
            mcp_config: &mcp,
            model: "claude-x",
            session: Uuid::nil(),
            resume: None,
            credential: &plan,
        };
        let l = launch(&start);
        let get = |n: &str| l.env.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str());
        // The token and the MCP configuration are on descriptors only.
        let fd = |n: i32| l.fds.iter().find(|(f, _)| *f == n).map(|(_, c)| c.expose());
        assert_eq!(fd(TOKEN_FD), Some("sk-ant-oat01-fake-dummy"));
        assert!(fd(MCP_FD).is_some_and(|c| c.contains("nanode-mcp-dummy")));
        assert!(
            l.args
                .windows(2)
                .any(|w| w[0] == "--mcp-config" && w[1] == "/dev/fd/4")
        );
        // No settings file is read; the daemon's settings stand.
        assert!(l.args.iter().any(|a| a == "--setting-sources="));
        assert!(
            l.args
                .windows(2)
                .any(|w| w[0] == "--settings" && w[1].contains("disableBypassPermissionsMode"))
        );
        assert_eq!(get("CLAUDE_CODE_OAUTH_TOKEN"), None);
        assert_eq!(get("CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR"), Some("3"));
        assert!(!format!("{l:?}").contains("sk-ant"));
        assert!(!format!("{l:?}").contains("nanode-mcp-dummy"));
        assert!(
            !l.args
                .iter()
                .chain(l.env.iter().map(|(_, v)| v))
                .any(|a| a.contains("sk-ant") || a.contains("nanode-mcp-dummy"))
        );
        assert_eq!(l.program, PathBuf::from("/opt/nanode/claude/claude"));
        assert_eq!(get("ANTHROPIC_API_KEY"), None);
        assert_eq!(get("CLAUDE_CODE_USE_BEDROCK"), None);
        assert_eq!(get("ANTHROPIC_BASE_URL"), None);
        assert_eq!(get("CLAUDE_CODE_SUBAGENT_MODEL"), Some("claude-x"));
        assert_eq!(get("CLAUDE_CONFIG_DIR"), Some("/home/agent/.claude"));
        assert_eq!(get("PATH"), Some("/bin"));
        assert!(
            l.args
                .windows(2)
                .any(|w| w[0] == "--session-id" && w[1] == Uuid::nil().to_string())
        );
        assert!(!l.args.iter().any(|a| a == "--bare"));
        assert!(
            !l.args.iter().any(|a| a.contains("WebSearch")),
            "on the plan WebSearch is the plan's"
        );
        assert!(!format!("{plan:?}").contains("sk-ant"));

        let key = Credential::Key { forwarder: fwd() };
        let resumed = Start {
            resume: Some(PathBuf::from("/home/agent/.claude/projects/-w/x.jsonl")),
            credential: &key,
            env,
            ..start
        };
        let l = launch(&resumed);
        let get = |n: &str| l.env.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str());
        assert_eq!(l.fds.iter().map(|(fd, _)| *fd).collect::<Vec<_>>(), [MCP_FD]);
        assert_eq!(l.program, PathBuf::from("/opt/nanode/claude/claude"));
        assert_eq!(get("ANTHROPIC_BASE_URL"), Some("http://127.0.0.1:4100"));
        assert_eq!(get("ANTHROPIC_AUTH_TOKEN"), Some(DUMMY_KEY));
        assert_eq!(get("CLAUDE_CODE_OAUTH_TOKEN"), None);
        assert!(
            l.args
                .windows(2)
                .any(|w| w[0] == "--resume" && w[1].ends_with("x.jsonl"))
        );
        assert!(l.args.iter().any(|a| a == "--allow-account-switch"));
        assert!(
            l.args
                .windows(2)
                .any(|w| w[0] == "--disallowedTools" && w[1].ends_with(",WebSearch"))
        );
    }

    #[test]
    fn the_project_directory_is_the_path_with_dashes() {
        assert_eq!(project_name(Path::new("/tmp/work/repo-x")), "-tmp-work-repo-x");
        let dir = tempfile::tempdir().expect("tmp");
        let id = Uuid::new_v4();
        assert_eq!(find_transcript(dir.path(), id), None);
        let p = dir.path().join("projects").join(project_name(Path::new("/w/r")));
        std::fs::create_dir_all(&p).expect("mkdir");
        std::fs::write(p.join(format!("{id}.jsonl")), "{}\n").expect("write");
        assert_eq!(
            find_transcript(dir.path(), id),
            Some(p.join(format!("{id}.jsonl")))
        );
    }
}
