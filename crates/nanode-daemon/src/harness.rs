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
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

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
    /// The process exited; how.
    Exited(String),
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
                match serde_json::from_slice::<Value>(line) {
                    Ok(record) => {
                        if out.send((generation, Output::Record(record))).await.is_err() {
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
    if let Err(e) = record_group(&pid_file(home), pgid) {
        tracing::warn!(error = %e, "cannot record the harness's process group");
    }
}

/// Records a process group and its leader's start time in `path`, a file
/// in root's `run/`, for [`end_recorded_group`].
pub fn record_group(path: &Path, pgid: i32) -> std::io::Result<()> {
    let Some(start) = start_time(pgid) else {
        return Ok(());
    };
    crate::files::write_atomic(path, format!("{pgid} {start}\n").as_bytes(), 0o600)
}

/// Ends the process group a previous daemon recorded, if it is still that
/// group: its leader runs with the recorded start time, or the leader is
/// gone and members are left (a group id is not reused while it has
/// members). A leader with another start time is someone else's process.
/// The leader's descendants go too: Pi starts its tools in sessions of
/// their own.
pub fn end_leftover(home: &Path) {
    if end_recorded_group(&pid_file(home)) {
        tracing::warn!("ended the harness a previous daemon left running");
    }
}

/// Ends the process group recorded in `path` by [`record_group`], by the
/// rules of [`end_leftover`], and deletes the record. `true` when something
/// was ended.
pub fn end_recorded_group(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let _ = std::fs::remove_file(path);
    let mut parts = text.split_whitespace().map(str::parse::<u64>);
    let (Some(Ok(pgid)), Some(Ok(start))) = (parts.next(), parts.next()) else {
        return false;
    };
    let Ok(pgid) = i32::try_from(pgid) else {
        return false;
    };
    if pgid <= 1 {
        return false;
    }
    let leader_runs = match start_time(pgid) {
        Some(now) if now != start => return false,
        Some(_) => true,
        None => false,
    };
    // Found before anything is killed, while they are still the leader's.
    let below = if leader_runs {
        descendants(pgid)
    } else {
        Vec::new()
    };
    let mut ended = killpg(Pid::from_raw(pgid), Signal::SIGKILL).is_ok();
    for pid in below {
        ended |= killpg(Pid::from_raw(pid), Signal::SIGKILL).is_ok();
        ended |= nix::sys::signal::kill(Pid::from_raw(pid), Signal::SIGKILL).is_ok();
    }
    ended
}

/// The fields of `/proc/<pid>/stat` from field 3 (the state) on, or `None`
/// when there is no such process.
fn stat_fields(pid: i32) -> Option<Vec<String>> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name may hold spaces and parentheses; fields resume after
    // the last `)`.
    let rest = &stat[stat.rfind(')')? + 1..];
    Some(rest.split_whitespace().map(str::to_owned).collect())
}

/// A process's start time in clock ticks since boot (field 22), or `None`
/// when it does not exist or is a zombie.
fn start_time(pid: i32) -> Option<u64> {
    let fields = stat_fields(pid)?;
    if fields.first().map(String::as_str) == Some("Z") {
        return None;
    }
    fields.get(22 - 3)?.parse().ok()
}

/// Every process below `root`, by parent pid.
fn descendants(root: i32) -> Vec<i32> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut children: std::collections::HashMap<i32, Vec<i32>> = std::collections::HashMap::new();
    for pid in dir
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
    {
        // Field 4: the parent.
        if let Some(ppid) = stat_fields(pid).and_then(|f| f.get(1)?.parse::<i32>().ok()) {
            children.entry(ppid).or_default().push(pid);
        }
    }
    let mut out = Vec::new();
    let mut todo = vec![root];
    while let Some(pid) = todo.pop() {
        for &child in children.get(&pid).into_iter().flatten() {
            if !out.contains(&child) {
                out.push(child);
                todo.push(child);
            }
        }
    }
    out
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
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::os::unix::process::ExitStatusExt;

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
        assert_eq!(
            records,
            vec![serde_json::json!({"fd": 3}), serde_json::json!({"fd": 4})]
        );
    }
}
