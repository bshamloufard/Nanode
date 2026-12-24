//! Running the real `nanode` binary and reading its `--json` output.

use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;

use crate::system::{System, TestUser};

/// One install of the client: its own state directory, so its own session
/// and `device_id`.
#[derive(Debug, Clone)]
pub struct Device {
    /// `NANODE_CONFIG_DIR`.
    pub dir: PathBuf,
}

impl Device {
    /// A device whose state lives in `dir` (created on first use).
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The `device_id` the client generated, once it has run.
    pub fn device_id(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.join("device_id"))
            .ok()
            .map(|s| s.trim().to_owned())
    }
}

/// What a finished `nanode` run gave.
#[derive(Debug, Clone)]
pub struct Output {
    /// Its exit status.
    pub status: ExitStatus,
    /// Every stdout line.
    pub lines: Vec<String>,
    /// Its stderr.
    pub stderr: String,
}

impl Output {
    /// The exit code (`-1` when killed by a signal).
    pub fn code(&self) -> i32 {
        self.status.code().unwrap_or(-1)
    }

    /// Panics unless the run of `what` succeeded, showing what it printed.
    #[track_caller]
    pub fn assert_success(&self, what: &str) {
        assert_eq!(
            self.code(),
            0,
            "{what}: {}\nstdout:\n{}",
            self.stderr,
            self.stdout()
        );
    }

    /// Stdout lines parsed as JSON (lines that are not are skipped).
    pub fn records(&self) -> Records {
        Records::parse(&self.lines)
    }

    /// All of stdout.
    pub fn stdout(&self) -> String {
        self.lines.join("\n")
    }
}

/// The `--json` records a client printed.
#[derive(Debug, Clone, Default)]
pub struct Records(pub Vec<Value>);

impl Records {
    /// Parses lines; non-JSON lines are skipped.
    pub fn parse(lines: &[String]) -> Self {
        Self(
            lines
                .iter()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect(),
        )
    }

    /// The event envelopes of `op: event` records for `thread`, in the
    /// order received (duplicates included).
    pub fn events_received(&self, thread: &str) -> Vec<Value> {
        self.0
            .iter()
            .filter(|r| r["op"] == "event" && r["event"]["thread_id"] == thread)
            .map(|r| r["event"].clone())
            .collect()
    }

    /// The events a client following the seq rules applies: each `seq`
    /// once, in the order first received.
    pub fn events(&self, thread: &str) -> Vec<Value> {
        let mut seen = std::collections::BTreeSet::new();
        self.events_received(thread)
            .into_iter()
            .filter(|e| seen.insert(e["seq"].as_i64().unwrap_or(-1)))
            .collect()
    }

    /// The `delta` records for `thread`.
    pub fn deltas(&self, thread: &str) -> Vec<Value> {
        self.0
            .iter()
            .filter(|r| r["op"] == "delta" && r["thread_id"] == thread)
            .cloned()
            .collect()
    }

    /// The client's own records (`{"client": …}`).
    pub fn client(&self, kind: &str) -> Vec<Value> {
        self.0.iter().filter(|r| r["client"] == kind).cloned().collect()
    }

    /// Records with this `op`.
    pub fn ops(&self, op: &str) -> Vec<Value> {
        self.0.iter().filter(|r| r["op"] == op).cloned().collect()
    }
}

/// A `nanode` process still running, its stdout read as it comes.
#[derive(Debug)]
pub struct Running {
    child: Child,
    lines_rx: mpsc::UnboundedReceiver<String>,
    lines: Vec<String>,
    stderr: tokio::task::JoinHandle<String>,
}

impl Running {
    /// Reads a started child's stdout line by line and its stderr whole.
    fn follow(mut child: Child) -> Self {
        let stdout = child.stdout.take().expect("stdout");
        let mut stderr = child.stderr.take().expect("stderr");
        let (tx, lines_rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stderr = tokio::spawn(async move {
            let mut s = String::new();
            let _ = stderr.read_to_string(&mut s).await;
            s
        });
        Self {
            child,
            lines_rx,
            lines: Vec::new(),
            stderr,
        }
    }

    /// Lines read so far.
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// Waits until a line parses as JSON and `pick` accepts it; returns it.
    /// Panics after `limit`, showing what arrived.
    pub async fn wait_for(&mut self, limit: Duration, what: &str, pick: impl Fn(&Value) -> bool) -> Value {
        let already = self
            .lines
            .iter()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|v| pick(v));
        if let Some(v) = already {
            return v;
        }
        let found = tokio::time::timeout(limit, async {
            while let Some(line) = self.lines_rx.recv().await {
                self.lines.push(line.clone());
                if let Ok(v) = serde_json::from_str::<Value>(&line)
                    && pick(&v)
                {
                    return Some(v);
                }
            }
            None
        })
        .await;
        match found {
            Ok(Some(v)) => v,
            Ok(None) => panic!("nanode exited before {what}; output:\n{}", self.lines.join("\n")),
            Err(_) => panic!(
                "no {what} within {limit:?}; output so far:\n{}",
                self.lines.join("\n")
            ),
        }
    }

    /// Waits until `pick` accepts every line read so far (a check over
    /// output that arrives in pieces). Panics after `limit`, showing what
    /// arrived.
    pub async fn wait_lines(&mut self, limit: Duration, what: &str, pick: impl Fn(&[String]) -> bool) {
        if pick(&self.lines) {
            return;
        }
        let found = tokio::time::timeout(limit, async {
            while let Some(line) = self.lines_rx.recv().await {
                self.lines.push(line);
                if pick(&self.lines) {
                    return true;
                }
            }
            false
        })
        .await;
        match found {
            Ok(true) => {}
            Ok(false) => panic!("nanode exited before {what}; output:\n{}", self.lines.join("\n")),
            Err(_) => panic!(
                "no {what} within {limit:?}; output so far:\n{}",
                self.lines.join("\n")
            ),
        }
    }

    /// Waits for the process to exit, at most `limit` (then it is killed and
    /// the test fails).
    pub async fn finish(mut self, limit: Duration) -> Output {
        let status = match tokio::time::timeout(limit, self.child.wait()).await {
            Ok(status) => status.expect("waiting for nanode"),
            Err(_) => {
                let _ = self.child.kill().await;
                let out = self.collect(None).await;
                panic!(
                    "nanode did not finish within {limit:?}; output:\n{}\nstderr:\n{}",
                    out.lines.join("\n"),
                    out.stderr
                );
            }
        };
        self.collect(Some(status)).await
    }

    /// Kills the process and returns what it printed.
    pub async fn kill(mut self) -> Output {
        let _ = self.child.kill().await;
        let status = self.child.wait().await.ok();
        self.collect(status).await
    }

    async fn collect(mut self, status: Option<ExitStatus>) -> Output {
        while let Some(line) = self.lines_rx.recv().await {
            self.lines.push(line);
        }
        let stderr = self.stderr.await.unwrap_or_default();
        let status = match status {
            Some(s) => s,
            None => self.child.wait().await.expect("waiting for nanode"),
        };
        Output {
            status,
            lines: self.lines,
            stderr,
        }
    }
}

impl System {
    /// A `nanode` command for `device`, pointed at this system.
    pub fn nanode(&self, device: &Device) -> Command {
        let mut cmd = Command::new(&self.bins.nanode);
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &device.dir)
            .env("NANODE_URL", self.url())
            .env("SUPABASE_URL", self.auth.url().as_str())
            .env("SUPABASE_PUBLISHABLE_KEY", self.auth.publishable_key())
            .env("NANODE_CONFIG_DIR", &device.dir)
            .env("NO_PROXY", "127.0.0.1,localhost")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(log) = std::env::var_os("RUST_LOG") {
            cmd.env("RUST_LOG", log);
        }
        cmd
    }

    /// Starts `nanode <args>` on `device`.
    pub fn spawn_nanode(&self, device: &Device, args: &[&str]) -> Running {
        let child = self.nanode(device).args(args).spawn().expect("starting nanode");
        Running::follow(child)
    }

    /// Starts `nanode <args>` on `device` with a pipe for its standard
    /// input, which is returned: what the test writes, the command reads
    /// (for `nanode term`, as typed).
    pub fn spawn_nanode_piped(&self, device: &Device, args: &[&str]) -> (Running, ChildStdin) {
        let mut child = self
            .nanode(device)
            .args(args)
            .stdin(Stdio::piped())
            .spawn()
            .expect("starting nanode");
        let stdin = child.stdin.take().expect("stdin");
        (Running::follow(child), stdin)
    }

    /// Runs `nanode <args>` on `device` with `input` as its whole standard
    /// input, to the end (at most `limit`).
    pub async fn run_nanode_with_input(
        &self,
        device: &Device,
        args: &[&str],
        input: &[u8],
        limit: Duration,
    ) -> Output {
        let (running, mut stdin) = self.spawn_nanode_piped(device, args);
        stdin.write_all(input).await.expect("writing nanode's input");
        drop(stdin);
        running.finish(limit).await
    }

    /// Runs `nanode <args>` on `device` to the end (at most `limit`).
    pub async fn run_nanode(&self, device: &Device, args: &[&str], limit: Duration) -> Output {
        self.spawn_nanode(device, args).finish(limit).await
    }

    /// `nanode login` for `user` on `device`, the password in the
    /// environment.
    pub async fn login(&self, device: &Device, user: &TestUser) -> Output {
        let mut cmd = self.nanode(device);
        cmd.env("NANODE_PASSWORD", &user.password)
            .args(["login", "--email", &user.email]);
        let child = cmd.spawn().expect("starting nanode login");
        let out = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
            .await
            .expect("nanode login finished")
            .expect("nanode login output");
        Output {
            status: out.status,
            lines: String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::to_owned)
                .collect(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }
}

/// Every file under `dir` whose bytes contain any of `needles`, with the
/// index of the needle found (not the needle: it may be a secret).
/// Symbolic links are not followed.
pub fn files_containing(dir: &Path, needles: &[&str]) -> Vec<(PathBuf, usize)> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file()
                && let Ok(bytes) = std::fs::read(&path)
            {
                for (i, needle) in needles.iter().enumerate() {
                    if !needle.is_empty() && contains(&bytes, needle.as_bytes()) {
                        found.push((path.clone(), i));
                    }
                }
            }
        }
    }
    found
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}
