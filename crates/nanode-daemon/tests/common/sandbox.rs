//! A sandbox in a temporary directory, the daemon that runs in it, and the
//! daemon's local socket.

use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use serde_json::{Value, json};
use tokio::process::{Child, Command};
use tokio::time::Instant;
use uuid::Uuid;

use super::control_plane::Cp;
use super::harness::repo_root;
use super::processes::{agent_groups, kill_sessions, pi_pids, task_groups, terminal_sessions};
use super::wait::DEADLINE;

/// Writes a boot file, whole at once and for its owner alone, as a provider
/// does.
pub fn write_boot_file(path: &Path, control_url: &str, token: &str, thread: Uuid) {
    let body = json!({
        "control_url": control_url,
        "boot_token": token,
        "thread_id": thread,
    });
    let tmp = path.with_extension("tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .expect("boot file");
    std::io::Write::write_all(&mut file, body.to_string().as_bytes()).expect("write");
    std::fs::rename(&tmp, path).expect("rename");
}

/// A temporary sandbox: `NANODE_HOME`, a workspace, a boot file path and a
/// `HOME`, with the daemon's logs printed when a test fails.
pub struct Sandbox {
    pub tmp: tempfile::TempDir,
    pub home: PathBuf,
    pub workspace: PathBuf,
    pub boot: PathBuf,
    pub user_home: PathBuf,
    pub git_root: PathBuf,
    pub pi_bin: PathBuf,
    spawned: usize,
}

impl Sandbox {
    pub fn new(pi_bin: PathBuf) -> Self {
        let tmp = tempfile::tempdir().expect("temporary directory");
        // Reachable by an unprivileged agent user.
        std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o755)).expect("mode");
        let user_home = tmp.path().join("user-home");
        let git_root = tmp.path().join("git");
        std::fs::create_dir_all(&user_home).expect("home");
        std::fs::create_dir_all(&git_root).expect("git root");
        std::fs::create_dir_all(tmp.path().join("boot")).expect("boot dir");
        Self {
            home: tmp.path().join("nanode-home"),
            workspace: tmp.path().join("workspace"),
            boot: tmp.path().join("boot/boot.json"),
            user_home,
            git_root,
            pi_bin,
            tmp,
            spawned: 0,
        }
    }

    pub fn write_boot(&self, cp: &Cp, token: &str) {
        write_boot_file(&self.boot, &cp.url(), token, cp.thread_id());
    }

    /// Makes the workspace, open to every user, before the daemon does.
    pub fn make_open_workspace(&self) {
        std::fs::create_dir_all(&self.workspace).expect("workspace");
        std::fs::set_permissions(&self.workspace, std::fs::Permissions::from_mode(0o777)).expect("mode");
    }

    pub fn socket(&self) -> PathBuf {
        self.home.join("run/daemon.sock")
    }

    pub fn spawn(&mut self, extra_env: &[(&str, &str)]) -> Daemon {
        self.spawn_with(None, extra_env)
    }

    /// [`Sandbox::spawn`], with descriptor 9 open on `leak` (not
    /// close-on-exec) when the daemon starts.
    pub fn spawn_with(&mut self, leak: Option<&Path>, extra_env: &[(&str, &str)]) -> Daemon {
        self.spawned += 1;
        let log_path = self.tmp.path().join(format!("daemon-{}.log", self.spawned));
        let log = std::fs::File::create(&log_path).expect("log file");
        let log_err = log.try_clone().expect("log file");
        let mut cmd = match leak {
            None => Command::new(env!("CARGO_BIN_EXE_nanoded")),
            Some(path) => {
                let mut cmd = Command::new("/bin/sh");
                cmd.args(["-c", "exec 9<\"$1\"; shift; exec \"$@\"", "sh"])
                    .arg(path)
                    .arg(env!("CARGO_BIN_EXE_nanoded"));
                cmd
            }
        };
        let child = cmd
            .arg("--boot-file")
            .arg(&self.boot)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.user_home)
            .env("NANODE_HOME", &self.home)
            .env("NANODE_WORKSPACE", &self.workspace)
            .env("NANODE_PI_BIN", &self.pi_bin)
            .env("NANODE_EXTENSION_DIR", repo_root().join("extensions/nanode"))
            .env("RUST_LOG", "debug,hyper=info,reqwest=info,h2=info")
            .envs(extra_env.iter().copied())
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(log_err)
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .expect("spawn nanoded");
        let pid = i32::try_from(child.id().expect("pid")).expect("pid fits");
        Daemon { child, pid }
    }

    /// Waits until the first daemon's log has `needle` `n` times.
    pub async fn wait_log(&self, needle: &str, n: usize) {
        let until = Instant::now() + DEADLINE;
        while self.log(1).matches(needle).count() < n {
            assert!(
                Instant::now() < until,
                "the daemon never logged {needle:?} {n} times"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    pub fn log(&self, n: usize) -> String {
        std::fs::read_to_string(self.tmp.path().join(format!("daemon-{n}.log"))).unwrap_or_default()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if std::thread::panicking() {
            for n in 1..=self.spawned {
                eprintln!("---- daemon {n} log ----\n{}", self.log(n));
            }
        }
    }
}

/// A running `nanoded`. Dropping it kills it and everything it started.
pub struct Daemon {
    pub child: Child,
    pub pid: i32,
}

impl Daemon {
    /// Kills the daemon alone, as the kernel would: what it started is left.
    pub async fn kill_alone(&mut self) {
        nix::sys::signal::kill(Pid::from_raw(self.pid), Signal::SIGKILL).expect("kill");
        let _ = self.child.wait().await;
    }

    /// Kills the daemon and its whole process tree (Pi runs in a group of
    /// its own).
    pub async fn kill(&mut self) {
        for group in agent_groups(self.pid) {
            let _ = killpg(Pid::from_raw(group), Signal::SIGKILL);
        }
        let pis = pi_pids(self.pid);
        let terminals = terminal_sessions(self.pid);
        let _ = killpg(Pid::from_raw(self.pid), Signal::SIGKILL);
        for pi in pis {
            let _ = killpg(Pid::from_raw(pi), Signal::SIGKILL);
        }
        kill_sessions(&terminals);
        let _ = tokio::time::timeout(DEADLINE, self.child.wait()).await;
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        for group in task_groups(self.pid).into_iter().chain(agent_groups(self.pid)) {
            let _ = killpg(Pid::from_raw(group), Signal::SIGKILL);
        }
        let terminals = terminal_sessions(self.pid);
        for pi in pi_pids(self.pid) {
            let _ = killpg(Pid::from_raw(pi), Signal::SIGKILL);
        }
        let _ = killpg(Pid::from_raw(self.pid), Signal::SIGKILL);
        kill_sessions(&terminals);
    }
}

/// One request on the daemon's local socket, as the extension sends it.
pub async fn local_call(socket: &Path, method: &str, params: Value) -> Value {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let mut stream = tokio::net::UnixStream::connect(socket).await.expect("connect");
    let request = json!({"method": method, "params": params});
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .expect("write");
    let mut line = String::new();
    tokio::io::BufReader::new(stream)
        .read_line(&mut line)
        .await
        .expect("read");
    serde_json::from_str(line.trim()).expect("a JSON answer")
}
