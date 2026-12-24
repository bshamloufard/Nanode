//! Children run to their end: one way to start a program, bound what it
//! prints and how long it takes, and leave nothing of it behind.
//!
//! Every child here leads a process group of its own. A child that is given
//! up (its time is over, or whoever waited stopped waiting) is killed with
//! its whole group, so that what it started (a git filter, a credential
//! helper) goes with it. A child that ended by itself may have left
//! something running on purpose (a set-up step that starts a service), and
//! that is left alone.
//!
//! A child of the agent user dies with the thread that started it
//! (`setpriv --pdeathsig`, see `users`), so these functions must be called
//! on one of the runtime's worker threads, never from `spawn_blocking`.

pub mod table;

use std::io;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};

/// How much of a child's standard error is kept. The rest is read and
/// dropped, so that the child never waits on a full pipe.
const MAX_STDERR: usize = 64 * 1024;

/// The most a command prints that answers a small question (a commit id, a
/// property of the screen): far more than any answer.
pub const SMALL_OUTPUT: usize = 1024 * 1024;

/// A running child that leads its own process group. Dropped before
/// [`Running::wait`] has seen it end, it is killed with its group.
pub struct Running {
    pub child: Child,
    /// The group, until the child has ended.
    group: Option<Pid>,
}

impl Running {
    /// Starts `command` as the leader of a new process group.
    pub fn start(command: &mut Command) -> io::Result<Self> {
        let child = command.process_group(0).kill_on_drop(true).spawn()?;
        let group = child
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .map(Pid::from_raw);
        Ok(Self { child, group })
    }

    /// Waits for the child's own end.
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.child.wait().await?;
        self.group = None;
        Ok(status)
    }

    /// Kills the child and everything in its group.
    pub fn kill(&mut self) {
        if let Some(group) = self.group.take() {
            let _ = killpg(group, Signal::SIGKILL);
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Where a child's standard output goes.
pub enum Stdout {
    /// Kept, up to this many bytes; a child that prints more is stopped
    /// there and its output marked [`Output::cut`].
    Keep(usize),
    /// Straight into a file.
    File(std::fs::File),
    /// Nowhere.
    Discard,
}

/// What a child is given and how long it has.
pub struct Capture<'a> {
    /// The time the child has, from its start to the end of its output.
    pub limit: Duration,
    /// Its standard input; `None` for an empty one.
    pub input: Option<&'a [u8]>,
    pub stdout: Stdout,
}

/// What a child printed and how it ended.
#[derive(Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    /// The start of its standard error, as text without surrounding space.
    pub stderr: String,
    /// It printed more than [`Stdout::Keep`] allows, and was stopped.
    pub cut: bool,
}

impl Output {
    /// Whether the child succeeded and all of its output is here.
    pub fn ok(&self) -> bool {
        self.status.success() && !self.cut
    }

    /// Its standard output as text, without surrounding space.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_owned()
    }
}

/// Why there is no [`Output`].
#[derive(Debug)]
pub enum Failure {
    /// The program could not be started.
    Start(io::Error),
    /// It took longer than this, and was killed.
    TimedOut(Duration),
    /// Its output or its end could not be read.
    Io(io::Error),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Start(e) => write!(f, "could not start: {e}"),
            Self::TimedOut(limit) => write!(f, "took longer than {} s", limit.as_secs_f32()),
            Self::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Failure {}

impl Capture<'_> {
    /// No input, and at most `max` bytes of output, within `limit`.
    pub fn reading(max: usize, limit: Duration) -> Self {
        Self {
            limit,
            input: None,
            stdout: Stdout::Keep(max),
        }
    }
}

/// Runs `command` to its end. Its standard streams are set here.
pub async fn capture(command: &mut Command, how: Capture<'_>) -> Result<Output, Failure> {
    let (stdout, keep) = match how.stdout {
        Stdout::Keep(max) => (Stdio::piped(), max),
        Stdout::File(file) => (Stdio::from(file), 0),
        Stdout::Discard => (Stdio::null(), 0),
    };
    let stdin = match how.input {
        Some(_) => Stdio::piped(),
        None => Stdio::null(),
    };
    command.stdin(stdin).stdout(stdout).stderr(Stdio::piped());
    let mut running = Running::start(command).map_err(Failure::Start)?;
    let stdin = running.child.stdin.take();
    let stdout = running.child.stdout.take();
    let stderr = running.child.stderr.take();

    let whole = async {
        // Fed and read side by side: a child may print before it has read
        // everything, and must not wait on a full pipe either way.
        let ((), printed, stderr) = tokio::join!(
            feed(stdin, how.input),
            read_kept(stdout, keep),
            read_start(stderr)
        );
        let (stdout, cut) = printed?;
        if cut {
            running.kill();
        }
        let status = running.wait().await?;
        Ok(Output {
            status,
            stdout,
            stderr: String::from_utf8_lossy(&stderr).trim().to_owned(),
            cut,
        })
    };
    match tokio::time::timeout(how.limit, whole).await {
        Ok(output) => output.map_err(Failure::Io),
        Err(_) => Err(Failure::TimedOut(how.limit)),
    }
}

/// Writes `input` and closes the pipe. A child that exits without reading
/// all of it breaks the pipe: its own status says more than that error.
async fn feed(stdin: Option<ChildStdin>, input: Option<&[u8]>) {
    if let (Some(mut stdin), Some(input)) = (stdin, input) {
        let _ = stdin.write_all(input).await;
    }
}

/// Reads `from` to its end or one byte past `max`: what fits, and whether
/// there was more.
async fn read_kept(from: Option<impl AsyncRead + Unpin>, max: usize) -> io::Result<(Vec<u8>, bool)> {
    let mut kept = Vec::new();
    if let Some(from) = from {
        from.take(max as u64 + 1).read_to_end(&mut kept).await?;
    }
    let cut = kept.len() > max;
    kept.truncate(max);
    Ok((kept, cut))
}

/// Reads `from` to its end and returns its first [`MAX_STDERR`] bytes.
async fn read_start(from: Option<impl AsyncRead + Unpin>) -> Vec<u8> {
    let mut kept = Vec::new();
    if let Some(mut from) = from {
        let mut start = (&mut from).take(MAX_STDERR as u64);
        let _ = start.read_to_end(&mut kept).await;
        let _ = tokio::io::copy(&mut from, &mut tokio::io::sink()).await;
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[tokio::test]
    async fn a_childs_output_and_status_are_returned() {
        let out = capture(
            &mut sh("echo out; echo err >&2; exit 3"),
            Capture::reading(100, LONG),
        )
        .await
        .expect("it ran");
        assert_eq!((out.text().as_str(), out.stderr.as_str()), ("out", "err"));
        assert_eq!(out.status.code(), Some(3));
        assert!(!out.ok());
    }

    #[tokio::test]
    async fn input_and_output_larger_than_a_pipe_go_side_by_side() {
        let input = vec![b'x'; 1024 * 1024];
        let how = Capture {
            limit: LONG,
            input: Some(&input),
            stdout: Stdout::Keep(input.len()),
        };
        let out = capture(&mut sh("cat; head -c 300000 /dev/zero >&2"), how)
            .await
            .expect("it ran");
        assert!(out.ok(), "{:?}", out.status);
        assert_eq!(out.stdout, input);
        assert_eq!(out.stderr.len(), MAX_STDERR);
    }

    #[tokio::test]
    async fn a_child_that_prints_too_much_is_stopped() {
        let out = capture(&mut sh("yes"), Capture::reading(1000, LONG))
            .await
            .expect("it ran");
        assert!(out.cut && !out.ok());
        assert_eq!(out.stdout.len(), 1000);
    }

    #[tokio::test]
    async fn a_child_that_takes_too_long_is_killed_with_what_it_started() {
        let dir = tempfile::tempdir().expect("tmp");
        let pid_file = dir.path().join("pid");
        let script = format!("sleep 4170201 & echo $! > {}; wait", pid_file.display());
        let failed = capture(
            &mut sh(&script),
            Capture::reading(100, Duration::from_millis(500)),
        )
        .await;
        assert!(matches!(failed, Err(Failure::TimedOut(_))), "{failed:?}");
        let pid = std::fs::read_to_string(&pid_file).expect("the pid");
        let stat = format!("/proc/{}/stat", pid.trim());
        tokio::time::timeout(LONG, async {
            // Gone, or a zombie nobody has reaped yet.
            while std::fs::read_to_string(&stat).is_ok_and(|s| !s.contains(") Z")) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the grandchild was killed too");
    }

    #[tokio::test]
    async fn a_program_that_is_not_there_says_so() {
        let failed = capture(
            &mut Command::new("/nonexistent/program"),
            Capture::reading(1, LONG),
        )
        .await;
        assert!(matches!(failed, Err(Failure::Start(_))), "{failed:?}");
    }
}
