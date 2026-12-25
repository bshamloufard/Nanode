//! The agent's harness as a child process: Pi (harness-pi.md, Launch) or
//! Claude Code (harness-claude-code.md, Launch). Its own process group, a
//! scrubbed environment, JSON lines on stdin and stdout split on LF only
//! with no length limit, stderr to the log and never parsed.
//!
//! [`Running`] is the seam the core drives: it speaks Pi's RPC records and
//! commands, as Pi does natively, and for Claude Code translates through
//! [`crate::claude::Translator`].

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use command_fds::{CommandFdExt, FdMapping};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::items::Streamed;
use crate::process::table;
use crate::users::Runner;

/// How to start the harness.
#[derive(Clone)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    /// What the child reads on its own descriptors, `(descriptor,
    /// content)`: each is a pipe holding the content, its write end closed
    /// before the child starts, given to the agent user so that the child
    /// may also open it by path (`/dev/fd/N`). A credential given so is in no
    /// environment, argument or file, and once read, in no descriptor
    /// either.
    pub fds: Vec<(i32, nanode_proto::Secret)>,
}

/// The environment's names only: it holds the user's secrets.
impl std::fmt::Debug for Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Launch")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("cwd", &self.cwd)
            .field("env", &self.env.iter().map(|(k, _)| k).collect::<Vec<_>>())
            .field("fds", &self.fds.iter().map(|(fd, _)| fd).collect::<Vec<_>>())
            .finish()
    }
}

/// What a running harness says, tagged with the generation of the process.
#[derive(Debug)]
pub enum Output {
    /// One JSON record from stdout.
    Record(Value),
    /// Pi's `message_update`, which most of its records are.
    Text(Streamed),
    /// The process exited; how.
    Exited(String),
}

/// How a `message_update` of Pi's begins. Its few bytes of text come with some
/// 300 of usage and cost that nobody looks at, so it is read without them.
const UPDATE_START: &[u8] = br#"{"type":"message_update""#;

#[derive(Deserialize)]
struct Update {
    #[serde(rename = "assistantMessageEvent")]
    event: Streamed,
}

impl Output {
    /// Reads one line of a harness's stdout.
    pub fn read(line: &[u8]) -> serde_json::Result<Self> {
        if line.starts_with(UPDATE_START)
            && let Ok(update) = serde_json::from_slice::<Update>(line)
        {
            return Ok(Self::Text(update.event));
        }
        serde_json::from_slice(line).map(Self::Record)
    }

    /// Whether this only adds streamed text to items: nothing but the items
    /// changes with it. Most records are of this kind.
    pub fn only_adds_text(&self) -> bool {
        let record = match self {
            Self::Text(_) => return true,
            Self::Exited(_) => return false,
            Self::Record(record) => record,
        };
        match record["type"].as_str() {
            Some("message_update" | "tool_execution_update") => true,
            // Claude Code's own records.
            Some("stream_event") => record["event"]["type"] == "content_block_delta",
            _ => false,
        }
    }
}

/// A running harness process.
pub struct Process {
    stdin: mpsc::UnboundedSender<String>,
    pgid: Option<i32>,
    exited: tokio::sync::watch::Receiver<bool>,
}

impl Process {
    /// Starts the harness. Its records and its exit arrive on `out` as
    /// `(generation, Output)`.
    pub fn spawn(
        runner: &Runner,
        launch: &Launch,
        generation: u64,
        out: mpsc::Sender<(u64, Output)>,
    ) -> anyhow::Result<Self> {
        let mut cmd = runner.command(&launch.program, &launch.cwd);
        cmd.args(&launch.args)
            .envs(launch.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(false);
        let mut mappings = Vec::new();
        for (fd, content) in &launch.fds {
            // Small: the pipe's buffer holds it, so the write does not wait.
            let (read, mut write) = std::io::pipe()?;
            write.write_all(content.expose().as_bytes())?;
            drop(write);
            // The child may open it by path (`/dev/fd/N`), which Linux
            // allows only to the pipe's owner.
            runner.give_fd(&read)?;
            mappings.push(FdMapping {
                parent_fd: read.into(),
                child_fd: *fd,
            });
        }
        cmd.fd_mappings(mappings)?;
        let mut child = cmd
            .spawn()
            .map_err(|e| anyhow::anyhow!("starting {}: {e}", launch.program.display()))?;
        let pgid = child.id().and_then(|id| i32::try_from(id).ok());
        let mut stdin = child.stdin.take().ok_or_else(|| anyhow::anyhow!("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow::anyhow!("no stdout"))?;
        let stderr = child.stderr.take().ok_or_else(|| anyhow::anyhow!("no stderr"))?;
        tracing::info!(generation, ?pgid, "harness started");

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(line) = stdin_rx.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err() || stdin.write_all(b"\n").await.is_err() {
                    break;
                }
                let _ = stdin.flush().await;
            }
            // Dropping stdin starts Pi's orderly shutdown.
        });

        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::info!(target: "harness", generation, "{line}");
            }
        });

        let (exited_tx, exited) = tokio::sync::watch::channel(false);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            // `out` is bounded: while the core does not take records (its
            // outbox is full), this waits and Pi stalls on its output. Once
            // the core is gone, the rest is read and dropped.
            let mut discard = false;
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let mut line: &[u8] = &buf;
                if let Some(rest) = line.strip_suffix(b"\n") {
                    line = rest;
                }
                if let Some(rest) = line.strip_suffix(b"\r") {
                    line = rest;
                }
                if line.is_empty() || discard {
                    continue;
                }
                match Output::read(line) {
                    Ok(output) => {
                        if out.send((generation, output)).await.is_err() {
                            discard = true;
                        }
                    }
                    // serde_json's message names a position, never content.
                    Err(e) => tracing::warn!(generation, error = %e, "a line from the harness is not JSON"),
                }
            }
            let how = match child.wait().await {
                Ok(status) => status.to_string(),
                Err(e) => format!("unknown ({e})"),
            };
            // Whatever Pi left running in its group (a tool's processes)
            // goes with it.
            if let Some(pgid) = pgid {
                let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
            }
            let _ = exited_tx.send(true);
            let _ = out.send((generation, Output::Exited(how))).await;
        });

        Ok(Self {
            stdin: stdin_tx,
            pgid,
            exited,
        })
    }

    /// Its process group (the harness's own pid).
    pub fn pgid(&self) -> Option<i32> {
        self.pgid
    }

    /// Writes one command.
    pub fn send(&self, command: &Value) {
        let _ = self.stdin.send(command.to_string());
    }

    /// Stops it: closes stdin, then `SIGTERM` and `SIGKILL` to its process
    /// group if it has not gone within `grace`.
    pub async fn stop(self, grace: Duration) {
        let Self {
            stdin,
            pgid,
            mut exited,
            ..
        } = self;
        drop(stdin);
        if tokio::time::timeout(grace, exited.wait_for(|e| *e)).await.is_ok() {
            return;
        }
        if let Some(pgid) = pgid {
            let _ = killpg(Pid::from_raw(pgid), Signal::SIGTERM);
            if tokio::time::timeout(grace, exited.wait_for(|e| *e)).await.is_ok() {
                return;
            }
            let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
            let _ = tokio::time::timeout(grace, exited.wait_for(|e| *e)).await;
        }
    }
}

/// The harness the core drives: Pi as it is, or Claude Code behind its
/// translator. Commands and records are Pi's (harness-pi.md).
pub struct Running {
    process: Process,
    claude: Option<crate::claude::Translator>,
}

impl Running {
    /// Pi, which speaks the core's vocabulary itself.
    pub fn pi(process: Process) -> Self {
        Self {
            process,
            claude: None,
        }
    }

    /// Claude Code, translated.
    pub fn claude(process: Process, translator: crate::claude::Translator) -> Self {
        Self {
            process,
            claude: Some(translator),
        }
    }

    /// Whether Claude Code has a run open (always false for Pi).
    pub fn claude_busy(&self) -> bool {
        self.claude.as_ref().is_some_and(crate::claude::Translator::busy)
    }

    /// Its process group.
    pub fn pgid(&self) -> Option<i32> {
        self.process.pgid()
    }

    /// Writes one of the core's commands. Returns the records the harness
    /// answers with at once (Claude Code's translator answers some
    /// commands itself); Pi's answers come on its stdout.
    pub fn send(&mut self, command: &Value) -> Vec<Value> {
        match self.claude.as_mut() {
            None => {
                self.process.send(command);
                Vec::new()
            }
            Some(translator) => {
                let out = translator.command(command);
                for line in &out.lines {
                    self.process.send(line);
                }
                out.records
            }
        }
    }

    /// Writes a line as it is (Claude Code's control answers).
    pub fn write(&self, line: &Value) {
        self.process.send(line);
    }

    /// What one record of the harness's output means for the core.
    pub fn output(&mut self, record: Value) -> Vec<crate::claude::Heard> {
        match self.claude.as_mut() {
            None => vec![crate::claude::Heard::Record(record)],
            Some(translator) => translator.output(&record),
        }
    }

    /// Stops it. Claude Code is interrupted first: closing its stdin alone
    /// may lose the end of a run.
    pub async fn stop(self, grace: Duration) {
        if self.claude.is_some() {
            self.process.send(&crate::claude::interrupt("nanode-stop"));
        }
        self.process.stop(grace).await;
    }
}

/// `run/harness.pid`: the running Pi's process group and its start time, so
/// that a daemon starting after a `SIGKILL` of the last one can end what
/// that one left running. In root's `run/`, which the agent cannot write.
pub fn pid_file(home: &Path) -> PathBuf {
    crate::files::run_dir(home).join("harness.pid")
}

/// Records Pi's process group in [`pid_file`].
pub fn record(home: &Path, pgid: i32) {
    if let Err(e) = table::record_group(&pid_file(home), pgid) {
        tracing::warn!(error = %e, "cannot record the harness's process group");
    }
}

/// Ends the harness a previous daemon left running; see
/// [`table::end_recorded_group`].
pub fn end_leftover(home: &Path) {
    if table::end_recorded_group(&pid_file(home)) {
        tracing::warn!("ended the harness a previous daemon left running");
    }
}

/// The harness's version, from the `package.json` of the package its
/// binary belongs to (Pi's, or Claude Code's native package); empty when it
/// cannot be found.
pub fn version(program: &std::path::Path) -> String {
    let Ok(real) = std::fs::canonicalize(program) else {
        return String::new();
    };
    for dir in real.ancestors().skip(1) {
        let Ok(text) = std::fs::read_to_string(dir.join("package.json")) else {
            continue;
        };
        let Ok(pkg) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let name = pkg.get("name").and_then(Value::as_str).unwrap_or("");
        if name == "@earendil-works/pi-coding-agent" || name.starts_with("@anthropic-ai/claude-code") {
            return pkg
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::CommandExt;
    use std::os::unix::process::ExitStatusExt;

    use serde_json::json;

    use super::*;

    fn group_leader() -> std::process::Child {
        std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .expect("sleep")
    }

    #[test]
    fn a_recorded_group_is_ended_and_someone_elses_is_not() {
        let home = tempfile::tempdir().expect("tmp");
        crate::files::ensure_run_dir(home.path()).expect("run dir");

        let mut left = group_leader();
        record(home.path(), left.id() as i32);
        end_leftover(home.path());
        let status = left.wait().expect("wait");
        assert_eq!(status.signal(), Some(Signal::SIGKILL as i32));
        assert!(!pid_file(home.path()).exists());

        // The pid now belongs to a process that started at another time.
        let mut other = group_leader();
        std::fs::write(pid_file(home.path()), format!("{} 1\n", other.id())).expect("write");
        end_leftover(home.path());
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            other.try_wait().expect("try_wait").is_none(),
            "someone else's group was killed"
        );
        let _ = other.kill();
        let _ = other.wait();
    }

    /// A harness started as another user opens its descriptors by path, as
    /// Claude Code opens `--mcp-config /dev/fd/4`. The pipes are root's
    /// until given: without that, the child is refused (`EACCES`) and
    /// exits.
    #[tokio::test]
    async fn a_switched_child_can_open_its_descriptors_by_path() {
        let Ok(Some(nobody)) = nix::unistd::User::from_name("nobody") else {
            eprintln!("SKIPPED a_switched_child_can_open_its_descriptors_by_path: no user nobody");
            return;
        };
        if !crate::users::is_root() || !Path::new(crate::users::SETPRIV).is_file() {
            eprintln!(
                "SKIPPED a_switched_child_can_open_its_descriptors_by_path: needs root and {}",
                crate::users::SETPRIV
            );
            return;
        }
        let dir = tempfile::tempdir().expect("tmp");
        std::fs::set_permissions(
            dir.path(),
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
        )
        .expect("mode");
        let runner = Runner::new(Some(crate::users::AgentUser {
            name: "nobody".into(),
            uid: nobody.uid.as_raw(),
            gid: nobody.gid.as_raw(),
            home: None,
        }));
        let launch = Launch {
            program: "sh".into(),
            args: vec!["-c".into(), "cat /dev/fd/3; echo; cat /dev/fd/4".into()],
            cwd: dir.path().to_path_buf(),
            env: vec![("PATH".into(), "/usr/bin:/bin".into())],
            fds: vec![
                (3, nanode_proto::Secret::new(r#"{"fd":3}"#.to_owned())),
                (4, nanode_proto::Secret::new(r#"{"fd":4}"#.to_owned())),
            ],
        };
        let (tx, mut rx) = mpsc::channel(8);
        let _process = Process::spawn(&runner, &launch, 1, tx).expect("spawn");
        let mut records = Vec::new();
        let how = loop {
            match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
                Ok(Some((_, Output::Record(r)))) => records.push(r),
                Ok(Some((_, Output::Exited(how)))) => break how,
                other => panic!("no exit: {other:?}"),
            }
        };
        assert_eq!(how, "exit status: 0");
        assert_eq!(records, vec![json!({"fd": 3}), json!({"fd": 4})]);
    }

    #[test]
    fn a_line_is_read_as_text_only_when_it_fits() {
        let read = |line: &str| Output::read(line.as_bytes());
        let usage = r#""usage":{"input":1250,"cost":{"total":0.0068850000000000005}}"#;
        for event in [
            r#"{"type":"text_delta","contentIndex":0,"delta":"h\u00e9 \"there\""}"#,
            r#"{"type":"text_end","contentIndex":0,"content":"all"}"#,
            r#"{"type":"toolcall_delta","contentIndex":1,"delta":"{","partial":{"a":[1]}}"#,
            r#"{"type":"an event of a later Pi"}"#,
        ] {
            let line = format!(r#"{{"type":"message_update",{usage},"assistantMessageEvent":{event}}}"#);
            let Ok(Output::Text(streamed)) = read(&line) else {
                panic!("{line}");
            };
            // Both ways to read it say the same.
            let event: Value = serde_json::from_str(event).expect("json");
            assert_eq!(
                format!("{streamed:?}"),
                format!("{:?}", Streamed::from_value(&event))
            );
        }
        // What does not fit is a record as any other.
        for line in [
            r#"{"type":"message_update"}"#,
            r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":"0"}}"#,
            r#"{"type":"message_update","assistantMessageEvent":{"delta":"a"}}"#,
            r#"{"assistantMessageEvent":{"type":"text_start"},"type":"message_update"}"#,
            r#"{"type":"message_updated","assistantMessageEvent":{"type":"text_start"}}"#,
            r#"{"type":"agent_start"}"#,
        ] {
            let Ok(Output::Record(record)) = read(line) else {
                panic!("{line}");
            };
            assert_eq!(record, serde_json::from_str::<Value>(line).expect("json"));
        }
        for line in [
            r#"{"type":"message_update","assistantMessageEvent":{"#,
            "not JSON",
        ] {
            assert!(read(line).is_err(), "{line}");
        }
    }

    #[test]
    fn a_record_that_only_streams_text_is_told_from_the_others() {
        for (record, only_text) in [
            (
                json!({"type": "message_update", "assistantMessageEvent": {}}),
                true,
            ),
            (json!({"type": "tool_execution_update", "toolCallId": "t"}), true),
            (
                json!({"type": "stream_event", "event": {"type": "content_block_delta"}}),
                true,
            ),
            (
                json!({"type": "stream_event", "event": {"type": "message_stop"}}),
                false,
            ),
            (json!({"type": "agent_start"}), false),
            (json!({"type": "response", "id": "1"}), false),
        ] {
            assert_eq!(
                Output::Record(record.clone()).only_adds_text(),
                only_text,
                "{record}"
            );
        }
        assert!(!Output::Exited("exit status: 0".to_owned()).only_adds_text());
    }
}
