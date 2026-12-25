//! The browser's process: finding it, starting it with its pipes and its
//! temporary directory, and ending it with everything it started.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nanode_proto::text;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

use super::Browser;
use super::cdp::Cdp;
use super::page::attach_page;
use super::popups::Notes;
use crate::desktop::Screen;
use crate::sync::lock;
use crate::users::AGENT_PATH;

/// The names looked up on `PATH` when no binary is configured.
pub const BROWSER_NAMES: &[&str] = &["chromium", "chromium-browser", "google-chrome"];

/// Runs the browser with its stdin as fd 3 and its stdout as fd 4, where
/// `--remote-debugging-pipe` reads and writes. A shell does it because
/// mapping descriptors in the child directly needs `unsafe`. It first
/// empties the browser's temporary directory (`$NANODE_BROWSER_TMP`, in the
/// agent's home), as the agent user, of what a killed browser left; when
/// `TMPDIR` is another path, it makes it a link to that directory.
const PIPE_SHIM: &str = r#"d=$NANODE_BROWSER_TMP
unset NANODE_BROWSER_TMP
rm -rf -- "$d" && mkdir -m 700 -- "$d" || exit 1
if [ "$TMPDIR" != "$d" ]; then
  rm -f -- "$TMPDIR"
  ln -s -- "$d" "$TMPDIR" 2>/dev/null
  [ "$(readlink -- "$TMPDIR")" = "$d" ] && [ "$(stat -c %u -- "$TMPDIR")" = "$(id -u)" ] ||
    { echo "cannot link $TMPDIR to $d" >&2; exit 1; }
fi
exec "$0" "$@" 3<&0 4>&1 0</dev/null 1>/dev/null"#;

/// The profile directory, under the agent's home. The browser creates it;
/// the daemon never reads it.
const PROFILE_DIR: &str = ".nanode-browser";

/// The browser's temporary directory, under the agent's home: Chromium
/// makes a directory there for its profile's socket, which a killed browser
/// leaves.
const TMP_DIR: &str = ".nanode-browser-tmp";

/// The longest `TMPDIR` the browser is given: its socket,
/// `TMPDIR/org.chromium.Chromium.XXXXXX/SingletonSocket` (45 bytes more),
/// must fit in a Unix socket's 107, with a margin for other builds' names.
const MAX_TMPDIR: usize = 107 - 45 - 7;

/// Where a short `TMPDIR` is linked to [`TMP_DIR`] when the home is too
/// deep for the socket: `/tmp/nanode-b-` and a hash of the home.
const LINK_PREFIX: &str = "/tmp/nanode-b-";

/// How long a starting browser has to answer its first command.
const START_WAIT: Duration = Duration::from_secs(20);

/// How much of the end of the browser's standard error is kept.
const KEPT_STDERR: usize = 4096;

pub(super) struct Running {
    pub(super) child: tokio::process::Child,
    pub(super) pgid: Option<i32>,
    /// Where `pgid` is recorded.
    pub(super) pid_file: PathBuf,
    /// The agent's home, which names the browser's temporary link.
    pub(super) home: PathBuf,
    pub(super) cdp: Cdp,
    /// The flat session with the page.
    pub(super) session: String,
    /// The page's target id, which is also its main frame's id.
    pub(super) page: String,
    /// What the daemon did by itself since the last answer (dialogs
    /// closed), for the next answer.
    pub(super) notes: Arc<Mutex<Notes>>,
    pub(super) watcher: tokio::task::JoinHandle<()>,
    /// The end of the browser's standard error, for a failed start.
    pub(super) stderr: Arc<Mutex<String>>,
}

impl Running {
    /// Sends a command to the page and waits for its result.
    pub(super) async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.cdp.call(Some(&self.session), method, params).await
    }

    pub(super) fn take_notes(&self) -> Vec<String> {
        lock(&self.notes).take()
    }

    fn stderr_tail(&self) -> String {
        lock(&self.stderr).clone()
    }

    /// Asks the browser to close, then ends its process group. A stop
    /// dropped part-way ends it all the same ([`Drop`]).
    pub(super) async fn stop(mut self) {
        self.watcher.abort();
        let _ = self
            .cdp
            .call_within(None, "Browser.close", json!({}), Duration::from_secs(3))
            .await;
        if tokio::time::timeout(Duration::from_secs(5), self.child.wait())
            .await
            .is_err()
        {
            tracing::warn!(pgid = ?self.pgid, "the browser did not close; killing it");
        }
        self.end();
        let _ = self.child.kill().await;
    }

    /// Kills the process group, forgets its record and removes the
    /// browser's temporary link, without waiting; once.
    fn end(&mut self) {
        self.watcher.abort();
        if let Some(pgid) = self.pgid.take() {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(pgid),
                nix::sys::signal::Signal::SIGKILL,
            );
            crate::process::table::forget_group(&self.pid_file, pgid);
            remove_temp_link(&self.home);
        }
    }
}

impl Drop for Running {
    /// However the browser is let go (a stop whose caller gave up, a
    /// browser found dead), nothing of it is left. The leader is reaped by
    /// the runtime (`kill_on_drop`).
    fn drop(&mut self) {
        self.end();
    }
}

impl Browser {
    pub(super) async fn start(&self, screen: &Screen) -> Result<Running, String> {
        let bin = find_binary(self.config.bin.as_deref())?;
        // Chromium will not run as root with its sandbox; as the agent user
        // it uses it when the kernel allows, and is retried without it when
        // not (the sandbox VM is the boundary either way).
        use std::sync::atomic::Ordering::Relaxed;
        let as_root = self.config.runner.user().is_none() && crate::users::is_root();
        let without = as_root || self.unsandboxed.load(Relaxed);
        match self.spawn(&bin, screen, without).await {
            Ok(running) => Ok(running),
            Err((message, stderr)) if !without && stderr.contains("sandbox") => {
                tracing::warn!(%message, "the browser's sandbox is unavailable; starting it without");
                self.unsandboxed.store(true, Relaxed);
                self.spawn(&bin, screen, true).await.map_err(|(m, _)| m)
            }
            Err((message, _)) => Err(message),
        }
    }

    async fn spawn(
        &self,
        bin: &Path,
        screen: &Screen,
        no_sandbox: bool,
    ) -> Result<Running, (String, String)> {
        let config = &self.config;
        let mut args: Vec<String> = vec![
            "--remote-debugging-pipe".into(),
            format!("--user-data-dir={}", config.home.join(PROFILE_DIR).display()),
            "--no-first-run".into(),
            "--no-default-browser-check".into(),
            "--disable-background-networking".into(),
            "--disable-component-update".into(),
            "--disable-sync".into(),
            "--disable-dev-shm-usage".into(),
            "--password-store=basic".into(),
            "--use-mock-keychain".into(),
            "--hide-crash-restore-bubble".into(),
            "--window-position=0,0".into(),
            format!("--window-size={},{}", screen.width, screen.height),
            "--start-maximized".into(),
        ];
        if no_sandbox {
            args.push("--no-sandbox".into());
        }
        args.push("about:blank".into());
        let (tmp_real, tmp_dir) = temp_dirs(&config.home);
        // Anyone's link there goes; the shim makes the agent's own.
        remove_temp_link(&config.home);
        let mut cmd = config.runner.command("/bin/sh", &config.cwd);
        cmd.arg("-c")
            .arg(PIPE_SHIM)
            .arg(bin)
            .args(&args)
            .env("HOME", &config.home)
            .env("NANODE_BROWSER_TMP", &tmp_real)
            .env("TMPDIR", &tmp_dir)
            .env("DISPLAY", &screen.display)
            .env("PATH", AGENT_PATH)
            .env("LANG", "C.UTF-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        let mut child = cmd
            .spawn()
            .map_err(|e| (format!("starting {}: {e}", bin.display()), String::new()))?;
        let pgid = child.id().and_then(|id| i32::try_from(id).ok());
        if let Some(pgid) = pgid
            && let Err(e) = crate::process::table::record_group(&config.pid_file, pgid)
        {
            tracing::warn!(error = %e, "cannot record the browser's process group");
        }
        let (Some(to), Some(from), Some(err)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(("the browser's pipes are missing".into(), String::new()));
        };
        let stderr = Arc::new(Mutex::new(String::new()));
        tokio::spawn(keep_end(err, stderr.clone()));
        let cdp = Cdp::new(from, to);
        let mut running = Running {
            child,
            pgid,
            pid_file: config.pid_file.clone(),
            home: config.home.clone(),
            cdp,
            session: String::new(),
            page: String::new(),
            notes: Arc::default(),
            watcher: tokio::spawn(async {}),
            stderr,
        };
        let started = running
            .cdp
            .call_within(None, "Target.getTargets", json!({}), START_WAIT)
            .await;
        if let Err(e) = started {
            // Its standard error may still be arriving.
            let _ = tokio::time::timeout(Duration::from_secs(2), running.child.wait()).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            let tail = running.stderr_tail();
            running.stop().await;
            return Err((
                format!("the browser did not start ({e}): {}", last_lines(&tail, 6)),
                tail,
            ));
        }
        if let Err(e) = attach_page(&mut running).await {
            let tail = running.stderr_tail();
            running.stop().await;
            return Err((
                format!("the browser started but its page could not be reached: {e}"),
                tail,
            ));
        }
        tracing::info!(pgid = ?running.pgid, display = %screen.display, "browser started");
        Ok(running)
    }
}

/// The browser's binary: `configured`, else the first of [`BROWSER_NAMES`]
/// on the daemon's `PATH`.
pub fn find_binary(configured: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = configured {
        return if path.is_file() {
            Ok(path.to_owned())
        } else {
            Err(format!(
                "the browser {} (NANODE_CHROMIUM_BIN) does not exist",
                path.display()
            ))
        };
    }
    let path = std::env::var_os("PATH").unwrap_or_else(|| AGENT_PATH.into());
    for dir in std::env::split_paths(&path) {
        for name in BROWSER_NAMES {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(format!(
        "no browser is installed: none of {} is on PATH and NANODE_CHROMIUM_BIN is not set",
        BROWSER_NAMES.join(", ")
    ))
}

/// The browser's real temporary directory under `home`, and the `TMPDIR`
/// it is given: the same path when the socket fits under it, else a short
/// link in `/tmp` named after the home.
fn temp_dirs(home: &Path) -> (PathBuf, PathBuf) {
    let real = home.join(TMP_DIR);
    if real.as_os_str().len() <= MAX_TMPDIR {
        return (real.clone(), real);
    }
    (real, temp_link(home))
}

/// The short link for `home`'s browser.
fn temp_link(home: &Path) -> PathBuf {
    use sha2::Digest as _;
    let hash = sha2::Sha256::digest(home.as_os_str().as_encoded_bytes());
    PathBuf::from(format!("{LINK_PREFIX}{}", hex::encode(&hash[..6])))
}

/// Removes the link [`temp_link`] names, and nothing else: whatever is at
/// that path, the call never follows it, and leaves anything but a link.
pub(super) fn remove_temp_link(home: &Path) {
    let link = temp_link(home);
    if std::fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink()) {
        let _ = std::fs::remove_file(&link);
    }
}

/// Keeps the last [`KEPT_STDERR`] bytes a stream writes.
async fn keep_end(mut from: tokio::process::ChildStderr, tail: Arc<Mutex<String>>) {
    let mut buf = [0u8; KEPT_STDERR];
    loop {
        match from.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                let mut tail = lock(&tail);
                tail.push_str(&String::from_utf8_lossy(&buf[..n]));
                text::keep_tail(&mut tail, KEPT_STDERR);
            }
        }
    }
}

fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join(" | ")
}

#[cfg(test)]
mod temp_tests {
    use super::*;

    #[test]
    fn a_home_too_deep_for_the_socket_gets_a_short_link() {
        let short = Path::new("/home/agent");
        assert_eq!(temp_dirs(short), (short.join(TMP_DIR), short.join(TMP_DIR)));
        let deep = Path::new(
            "/tmp/ne-abcdef/sb/nanode-00000000-0000-0000-0000-000000000000-1/var/lib/nanode/agent-home",
        );
        let (real, tmpdir) = temp_dirs(deep);
        assert_eq!(real, deep.join(TMP_DIR));
        assert!(
            tmpdir.to_string_lossy().starts_with(LINK_PREFIX),
            "{}",
            tmpdir.display()
        );
        assert!(tmpdir.as_os_str().len() <= MAX_TMPDIR, "{}", tmpdir.display());
        // Each home has its own.
        assert_ne!(tmpdir, temp_link(&deep.join("other")));
    }

    #[test]
    fn only_a_link_is_removed_and_never_followed() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let link = temp_link(&home);
        let target = dir.path().join("target");
        std::fs::write(&target, b"kept").unwrap();

        // A link goes; what it names stays.
        std::os::unix::fs::symlink(&target, &link).unwrap();
        remove_temp_link(&home);
        assert!(std::fs::symlink_metadata(&link).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"kept");

        // Anything else put there is left alone.
        std::fs::create_dir(&link).unwrap();
        std::fs::write(link.join("inside"), b"kept").unwrap();
        remove_temp_link(&home);
        assert_eq!(std::fs::read(link.join("inside")).unwrap(), b"kept");
        std::fs::remove_dir_all(&link).unwrap();
        std::fs::write(&link, b"kept").unwrap();
        remove_temp_link(&home);
        assert_eq!(std::fs::read(&link).unwrap(), b"kept");
        std::fs::remove_file(&link).unwrap();
    }
}
