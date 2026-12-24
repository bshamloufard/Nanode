//! The daemon in a Daytona machine: its boot file, written so that only
//! root and the sandbox's own user can ever read it, and its process, in a
//! toolbox session.

use std::time::Duration;

use reqwest::Method;
use tokio::time::Instant;

use super::http::Failure;
use super::quote::{quote_arg, quote_argv};
use super::wire::{ExecuteRequest, ExecuteResponse, Session, SessionExecuteRequest, WireSandbox};
use super::{AGENT_CLOSED_PORTS, DAEMON_SESSION, DaytonaProvider};
use crate::{BOOT_FILE_PATH, BootFile, EXEC_TIMEOUT_EXIT_CODE, ProviderError};

/// Where [`DaytonaProvider::write_boot_file`] stages the boot file, in
/// order of preference: `/dev/shm` is a tmpfs in a Daytona container (and
/// on any systemd machine); `/tmp` is there when it is not.
pub(super) const STAGING_BASES: [&str; 2] = ["/dev/shm", "/tmp"];

/// The boot file's name in its directory and in the staging directory.
const BOOT_FILE_NAME: &str = "boot.json";

/// The toolbox timeout of each boot-file command.
const BOOT_STEP_TIMEOUT_SECS: u64 = 60;

/// What [`boot_install_script`] prints when it has installed the file.
const BOOT_INSTALLED: &str = "nanode-boot-installed";

/// What it prints when root could not mount a tmpfs at `/run/nanode`.
const BOOT_NOT_TMPFS: &str = "nanode-boot-not-on-tmpfs";

impl DaytonaProvider {
    /// Writes the boot file, then starts the daemon in the `nanode` session
    /// unless a daemon command there is still running. Returns whether it
    /// started one.
    pub(super) async fn ensure_daemon(
        &self,
        sb: &WireSandbox,
        boot: &BootFile,
        deadline: Instant,
    ) -> Result<bool, ProviderError> {
        self.write_boot_file(sb, boot, deadline).await?;
        let command = self.daemon_command(sb)?;
        let session_url = self.toolbox(sb, &["process", "session", DAEMON_SESSION])?;
        match self
            .http
            .send_json::<Session>(self.http.request(Method::GET, session_url), deadline)
            .await
        {
            Ok(session) => {
                let alive =
                    session.commands.unwrap_or_default().iter().any(|c| {
                        c.command.contains(self.config.daemon_path.as_str()) && c.exit_code.is_none()
                    });
                if alive {
                    tracing::info!(sandbox = %sb.id, "daemon already running; boot file refreshed");
                    return Ok(false);
                }
            }
            Err(f) if f.code() == Some(404) => {
                let url = self.toolbox(sb, &["process", "session"])?;
                let body = serde_json::json!({ "sessionId": DAEMON_SESSION });
                match self
                    .http
                    .send(self.http.request(Method::POST, url).json(&body), deadline)
                    .await
                {
                    Ok(_) => {}
                    // Made meanwhile by a concurrent call.
                    Err(f) if f.code() == Some(409) => {}
                    Err(f) => return Err(self.toolbox_error(sb, f, deadline).await),
                }
            }
            Err(f) => return Err(f.to_error()),
        }
        let url = self.toolbox(sb, &["process", "session", DAEMON_SESSION, "exec"])?;
        let body = SessionExecuteRequest {
            command: &command,
            run_async: true,
        };
        if let Err(f) = self
            .http
            .send(self.http.request(Method::POST, url).json(&body), deadline)
            .await
        {
            return Err(self.toolbox_error(sb, f, deadline).await);
        }
        tracing::info!(sandbox = %sb.id, "daemon started");
        Ok(true)
    }

    /// The command line that starts the daemon, as root: the session runs
    /// as the sandbox's user, so through `sudo -n` unless that is root.
    /// The argv is fixed; nothing in it comes from a caller. `env` sets the
    /// firewall's settings after sudo has reset the environment:
    /// `NANODE_FIREWALL=metadata` because Daytona does not block the cloud
    /// metadata addresses (`blocks_metadata` is false), and
    /// `NANODE_FIREWALL_CLOSED_PORTS` with [`AGENT_CLOSED_PORTS`], so the
    /// agent cannot reach Daytona's own daemon inside the machine.
    pub(super) fn daemon_command(&self, sb: &WireSandbox) -> Result<String, ProviderError> {
        let closed = AGENT_CLOSED_PORTS
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let closed = format!("NANODE_FIREWALL_CLOSED_PORTS={closed}");
        let mut argv: Vec<&str> = self.as_root(sb);
        argv.extend(["/usr/bin/env", "NANODE_FIREWALL=metadata", closed.as_str()]);
        argv.extend([self.config.daemon_path.as_str(), "--boot-file", BOOT_FILE_PATH]);
        quote_argv(&argv)
    }

    /// Writes [`BOOT_FILE_PATH`]: mode 0600, owned by root, in root's 0700
    /// `/run/nanode`, on a tmpfs where root can mount one.
    ///
    /// The toolbox's file API acts as the sandbox's user, not as root (a
    /// real container answered "mkdir /run/nanode: permission denied"), and
    /// that user is the only one besides root that the adapter can act as.
    /// So the token takes three steps, and at no step can any other user
    /// read it ([`boot_install_script`] has the argument):
    ///
    /// 1. `process/execute`, as the sandbox's user: make a fresh directory
    ///    of its own, mode 0700 from the start (`mkdir -m 0700`, which
    ///    fails on anything already there), in `/dev/shm` (a tmpfs), or in
    ///    `/tmp` when there is none.
    /// 2. `files/upload-v2` of the boot file into it.
    /// 3. `process/execute` of [`boot_install_script`] as root (through
    ///    `sudo -n` unless the sandbox's user is root): root makes
    ///    `/run/nanode` and mounts the tmpfs, copies the file in under a
    ///    temporary name (0600, root), renames it onto `boot.json`, and
    ///    removes the staging directory whatever happens.
    ///
    /// The token is never on a command line or in an environment: only
    /// the upload carries it. One path for every user: when the sandbox's
    /// user is root the same steps run without `sudo`.
    async fn write_boot_file(
        &self,
        sb: &WireSandbox,
        boot: &BootFile,
        deadline: Instant,
    ) -> Result<(), ProviderError> {
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let stage = self.make_staging_dir(sb, &nonce, deadline).await?;
        let installed = self.stage_and_install(sb, boot, &stage, &nonce, deadline).await;
        if installed.is_err() {
            // Best effort, as the user that owns it (the install script
            // removes it itself once it runs). Holds the token at most.
            if let Ok(rm) = quote_argv(&["rm", "-rf", "--", stage.as_str()]) {
                let _ = self.run_command(sb, &rm, BOOT_STEP_TIMEOUT_SECS, deadline).await;
            }
        }
        installed?;
        tracing::info!(sandbox = %sb.id, "boot file written");
        Ok(())
    }

    /// Step 1: a fresh 0700 directory of the sandbox's user. Returns its
    /// path. Nothing of the caller's is in the command.
    async fn make_staging_dir(
        &self,
        sb: &WireSandbox,
        nonce: &str,
        deadline: Instant,
    ) -> Result<String, ProviderError> {
        let candidates: Vec<String> = STAGING_BASES
            .iter()
            .map(|base| format!("{base}/nanode-boot.{nonce}"))
            .collect();
        // `if mkdir …; then echo 0; elif mkdir …; then echo 1; …; fi`: the
        // index says which was made (the path itself is not echoed).
        let mut command = String::new();
        for (i, path) in candidates.iter().enumerate() {
            let kw = if i == 0 { "if" } else { "elif" };
            let mkdir = quote_argv(&["mkdir", "-m", "0700", "--", path.as_str()])?;
            command.push_str(&format!("{kw} {mkdir} 2>/dev/null; then echo {i}; "));
        }
        command.push_str("else echo 'nanode: cannot make a staging directory' >&2; exit 1; fi");
        let (code, output) = self
            .run_command(sb, &command, BOOT_STEP_TIMEOUT_SECS, deadline)
            .await?;
        let chosen = output.trim().parse::<usize>().ok().filter(|_| code == 0);
        chosen.and_then(|i| candidates.get(i).cloned()).ok_or_else(|| {
            ProviderError::fatal(format!(
                "cannot stage the boot file (exit {code}): {}",
                output.trim()
            ))
        })
    }

    /// Steps 2 and 3: upload into `stage`, then install as root.
    async fn stage_and_install(
        &self,
        sb: &WireSandbox,
        boot: &BootFile,
        stage: &str,
        nonce: &str,
        deadline: Instant,
    ) -> Result<(), ProviderError> {
        let json =
            serde_json::to_vec(boot).map_err(|_| ProviderError::fatal("cannot serialise the boot file"))?;
        let mut url = self.toolbox(sb, &["files", "upload-v2"])?;
        url.query_pairs_mut()
            .append_pair("path", &format!("{stage}/{BOOT_FILE_NAME}"));
        let part = reqwest::multipart::Part::bytes(json)
            .file_name(BOOT_FILE_NAME)
            .mime_str("application/octet-stream")
            .map_err(|_| ProviderError::fatal("cannot build the upload"))?;
        let form = reqwest::multipart::Form::new().part("file", part);
        if let Err(f) = self
            .http
            .send(self.http.request(Method::POST, url).multipart(form), deadline)
            .await
        {
            return Err(self.toolbox_error(sb, f, deadline).await);
        }
        let script = boot_install_script(stage, nonce)?;
        let mut argv: Vec<&str> = self.as_root(sb);
        argv.extend(["sh", "-c", script.as_str()]);
        let command = quote_argv(&argv)?;
        let (code, output) = self
            .run_command(sb, &command, BOOT_STEP_TIMEOUT_SECS, deadline)
            .await?;
        if code != 0 || !output.contains(BOOT_INSTALLED) {
            return Err(ProviderError::fatal(format!(
                "installing the boot file failed (exit {code}): {}",
                output.trim()
            )));
        }
        if output.contains(BOOT_NOT_TMPFS) {
            // The file is still root's alone; it is only on the disk.
            tracing::warn!(
                sandbox = %sb.id,
                "could not mount a tmpfs at /run/nanode; the boot file is on the sandbox's disk"
            );
        }
        Ok(())
    }

    /// The prefix that runs a command as root: `sudo -n` unless the
    /// sandbox's user (the toolbox's) is root already.
    fn as_root(&self, sb: &WireSandbox) -> Vec<&'static str> {
        let user = sb.user.as_deref().unwrap_or(&self.config.agent_user);
        if user == "root" {
            Vec::new()
        } else {
            vec!["sudo", "-n"]
        }
    }

    /// One `process/execute` of a command line (already quoted), as the
    /// sandbox's user. Returns the exit code (124 for Daytona's timeout)
    /// and the output.
    async fn run_command(
        &self,
        sb: &WireSandbox,
        command: &str,
        timeout_secs: u64,
        deadline: Instant,
    ) -> Result<(i32, String), ProviderError> {
        let url = self.toolbox(sb, &["process", "execute"])?;
        let body = ExecuteRequest {
            command,
            timeout: timeout_secs,
        };
        let limit = Instant::now() + Duration::from_secs(timeout_secs) + self.config.deadlines.exec_margin;
        let deadline = deadline.min(limit);
        match self
            .http
            .send_json::<ExecuteResponse>(self.http.request(Method::POST, url).json(&body), deadline)
            .await
        {
            Ok(r) => Ok((r.exit_code.unwrap_or(-1), r.result)),
            Err(f) if f.code() == Some(408) => Ok((EXEC_TIMEOUT_EXIT_CODE, String::new())),
            Err(f) => Err(self.toolbox_error(sb, f, deadline).await),
        }
    }

    /// The contract's error for a failed toolbox call. A toolbox 404 says
    /// that a file, folder or session is missing, or that the sandbox is:
    /// only the second is `NotFound`, so the sandbox is read to tell.
    pub(super) async fn toolbox_error(
        &self,
        sb: &WireSandbox,
        f: Failure,
        deadline: Instant,
    ) -> ProviderError {
        if f.code() != Some(404) {
            return f.to_error();
        }
        match self.read(&sb.id, deadline).await {
            Ok(None) => ProviderError::NotFound,
            Ok(Some(_)) => ProviderError::fatal(format!("the toolbox answered 404: {}", f.message)),
            Err(e) => e,
        }
    }
}

/// The script root runs to install a staged boot file (step 3 of
/// [`DaytonaProvider::write_boot_file`]). It holds paths only, never the
/// token: `stage` is the staging directory of step 1 and `nonce` the
/// hex that named it.
///
/// Who can read the token, step by step:
///
/// - In `stage` (made 0700 by the sandbox's user before the upload, in a
///   sticky directory, so no one else can enter it, rename it or put
///   anything in it): that user and root. The sandbox's user is the
///   adapter's alone (decision 0015); the agent's user cannot become it.
/// - `/run/nanode` is made, or found, root's and 0700 before anything goes
///   in (a symlink or a file there stops the script; only root can write
///   `/run`). When it is not on a tmpfs, it is emptied (so nothing stays
///   hidden under the mount) and a tmpfs of root's, mode 0700, `nosuid`,
///   `nodev` and `noexec`, is mounted on it. If root cannot mount, the
///   file goes on the disk, still root's alone, and the adapter warns.
/// - The copy is made under a temporary name with umask 077 (0600 from
///   its first byte), given to root and renamed onto `boot.json`, in the
///   same directory and filesystem, so the daemon never reads half a file.
/// - The staging directory is removed on every exit, success or not.
pub(super) fn boot_install_script(stage: &str, nonce: &str) -> Result<String, ProviderError> {
    let (dir, name) = BOOT_FILE_PATH
        .rsplit_once('/')
        .filter(|(d, n)| !d.is_empty() && *n == BOOT_FILE_NAME)
        .ok_or_else(|| ProviderError::fatal("unexpected boot file path"))?;
    // Every path goes into the script unquoted, so each must be a plain
    // word that no shell reads specially; this also refuses a staging
    // path the adapter did not make.
    let plain = |s: &str| !s.is_empty() && quote_arg(s) == s;
    let known_stage = STAGING_BASES
        .iter()
        .any(|base| stage == format!("{base}/nanode-boot.{nonce}"));
    let nonce_ok = !nonce.is_empty() && nonce.chars().all(|c| c.is_ascii_alphanumeric());
    if !nonce_ok || !known_stage || !plain(stage) || !plain(dir) {
        return Err(ProviderError::fatal("refusing an unexpected staging path"));
    }
    Ok(format!(
        r#"set -eu
umask 077
dir={dir}
stage={stage}
tmp={dir}/.{name}.{nonce}
cleanup() {{ rm -rf -- "$stage"; }}
trap cleanup EXIT
if [ -L "$dir" ] || {{ [ -e "$dir" ] && [ ! -d "$dir" ]; }}; then
  echo "nanode: $dir is not a directory" >&2
  exit 1
fi
mkdir -p -- "$dir"
chown -- root:root "$dir"
chmod 0700 -- "$dir"
if [ "$(stat -f -c %T -- "$dir")" != tmpfs ]; then
  find "$dir" -mindepth 1 -delete
  if ! mount -t tmpfs -o size=1m,mode=0700,uid=0,gid=0,nosuid,nodev,noexec nanode-boot "$dir"; then
    echo {BOOT_NOT_TMPFS}
  fi
fi
if [ -L "$stage" ] || [ ! -d "$stage" ] || [ -L "$stage/{name}" ] || [ ! -f "$stage/{name}" ]; then
  echo "nanode: the staged boot file is missing" >&2
  exit 1
fi
cp -- "$stage/{name}" "$tmp"
chown -- root:root "$tmp"
chmod 0600 -- "$tmp"
mv -f -- "$tmp" "$dir/{name}"
echo {BOOT_INSTALLED}
"#
    ))
}
