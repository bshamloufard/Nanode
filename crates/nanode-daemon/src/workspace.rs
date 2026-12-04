//! `fs.read` and `git.diff` (daemon-protocol.md, Files and diffs).
//!
//! Both are carried out as the agent user, the way the capsule reads the
//! workspace: the agent controls every path in it, so a reader running as
//! root could be pointed anywhere. A file is read by `nanoded agent-op`
//! ([`read`]); git runs through [`Git`], as the agent user.
//!
//! git's configuration in a repository is the agent's. A diff turns off
//! what would make git start another program: external diff drivers and
//! text conversion (`--no-ext-diff`, `--no-textconv`), the pager, hooks,
//! the file-system monitor, every filter driver the configuration names
//! (their `clean`, `smudge` and `process` are set empty), and every
//! transport (`protocol.allow=never`, so a partial clone cannot fetch).
//! What still runs is git itself, as the agent user.

use std::collections::BinaryHeap;
use std::ffi::OsStr;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use nanode_proto::ErrorInfo;
use nanode_proto::client::{DiffResult, FileContents, FileKind, RepoDiff};
use nanode_proto::codes;
use nanode_proto::daemon::{ControlCall, ControlRequest, DaemonToControl, RequestId, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Semaphore, mpsc};

use crate::capsule::agentop::{self, Input, Op, Output};
use crate::capsule::git::{self, Git};
use crate::capsule::{self, Ctx};

/// `max_bytes` when none is given, and the most it may be.
pub const DEFAULT_MAX_BYTES: u64 = 256 * 1024;
pub const MAX_MAX_BYTES: u64 = 1024 * 1024;
/// The most entries in a listing.
pub const MAX_ENTRIES: usize = 2000;
/// The most bytes of one repository's diff.
pub const MAX_DIFF_BYTES: usize = 1024 * 1024;
/// The most bytes of all diffs together, as written in the answer: the
/// control plane takes frames of up to 16 MiB.
const MAX_ANSWER_BYTES: usize = 12 * 1024 * 1024;
/// The most repositories diffed.
const MAX_REPOS: usize = 64;
/// The most untracked files added to a diff.
const MAX_UNTRACKED: usize = 10_000;

/// How long a read or a whole diff may take.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const DIFF_TIMEOUT: Duration = Duration::from_secs(60);

/// Reads and diffs at a time; more wait their turn.
static AT_ONCE: Semaphore = Semaphore::const_new(4);

/// Answers `fs.read` or `git.diff` in a task of its own, on the connection
/// it came on. Results are scrubbed of every secret before they leave.
pub fn serve(ctx: Option<Ctx>, req: ControlRequest, link: Option<mpsc::UnboundedSender<DaemonToControl>>) {
    let id = req.id;
    tokio::spawn(async move {
        let res = match ctx {
            None => Response::failure(
                id,
                ErrorInfo::new(codes::UNAVAILABLE, "the machine is not set up yet"),
            ),
            Some(ctx) => answer(&ctx, id, req.call).await,
        };
        if let Some(link) = link {
            let _ = link.send(DaemonToControl::Res(res));
        }
    });
}

async fn answer(ctx: &Ctx, id: RequestId, call: ControlCall) -> Response {
    let (limit, work) = match call {
        ControlCall::FsRead(params) => (READ_TIMEOUT, Work::Read(params.path, params.max_bytes)),
        ControlCall::GitDiff(_) => (DIFF_TIMEOUT, Work::Diff),
        other => {
            return Response::failure(
                id,
                ErrorInfo::new(
                    codes::UNKNOWN_METHOD,
                    format!("{} is not served here", other.tag()),
                ),
            );
        }
    };
    // Children are killed when the work is dropped at its deadline.
    let outcome = tokio::time::timeout(limit, async {
        let _turn = AT_ONCE.acquire().await.map_err(|_| busy())?;
        match work {
            Work::Read(path, max_bytes) => fs_read(ctx, &path, max_bytes).await,
            Work::Diff => git_diff(ctx)
                .await
                .map(|d| serde_json::to_value(d).unwrap_or(Value::Null)),
        }
    })
    .await
    .unwrap_or_else(|_| {
        Err(ErrorInfo::new(
            codes::UNAVAILABLE,
            format!("took longer than {}s", limit.as_secs()),
        ))
    });
    match outcome {
        Ok(result) => Response {
            id,
            ok: true,
            result: Some(ctx.redactor.json(&result)),
            error: None,
        },
        Err(mut e) => {
            e.message = ctx.redactor.text(&e.message);
            Response::failure(id, e)
        }
    }
}

enum Work {
    Read(String, Option<u64>),
    Diff,
}

fn busy() -> ErrorInfo {
    ErrorInfo::new(codes::UNAVAILABLE, "the daemon is stopping")
}

fn not_found() -> ErrorInfo {
    ErrorInfo::new(codes::PATH_NOT_FOUND, "no such path in the workspace")
}

// ---- fs.read ------------------------------------------------------------

/// What `agent-op` reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadRequest {
    /// The workspace.
    pub root: PathBuf,
    /// Checked by [`clean_path`].
    pub path: String,
    pub max_bytes: u64,
}

/// `path` as a plain relative path: no root, no `..`, no NUL. Empty for
/// the workspace itself.
pub fn clean_path(path: &str) -> Option<String> {
    if path.contains('\0') || path.starts_with('/') {
        return None;
    }
    let mut parts = Vec::new();
    for c in Path::new(path).components() {
        match c {
            Component::Normal(p) => parts.push(p.to_str()?),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

async fn fs_read(ctx: &Ctx, path: &str, max_bytes: Option<u64>) -> Result<Value, ErrorInfo> {
    let path = clean_path(path).ok_or_else(not_found)?;
    let max_bytes = max_bytes.unwrap_or(DEFAULT_MAX_BYTES).min(MAX_MAX_BYTES);
    let request = ReadRequest {
        root: ctx.workspace.clone(),
        path,
        max_bytes,
    };
    let done = agentop::run(
        &ctx.git.runner,
        &ctx.git.exe,
        Op::ReadWorkspace(request),
        Input::None,
        Output::Bytes(0),
    )
    .await
    .map_err(|e| {
        tracing::warn!(error = format!("{e:#}"), "fs.read failed");
        ErrorInfo::new(codes::INTERNAL, "the read failed")
    })?;
    if done.answer["not_found"] == true {
        return Err(not_found());
    }
    Ok(done.answer)
}

/// Does `fs.read` as this process's user (the agent user in `agent-op`):
/// a listing or a file's contents, or `{"not_found": true}` for anything
/// absent, unreadable, or outside the workspace once links are followed.
pub fn read(request: &ReadRequest) -> Value {
    let deadline = Instant::now() + READ_TIMEOUT;
    read_inner(request, deadline).unwrap_or_else(|| json!({"not_found": true}))
}

fn read_inner(request: &ReadRequest, deadline: Instant) -> Option<Value> {
    let path = clean_path(&request.path)?;
    let root = std::fs::canonicalize(&request.root).ok()?;
    // Opened without being read, so opening a FIFO or a device does
    // nothing; then the place it resolved to is checked.
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((nix::fcntl::OFlag::O_PATH | nix::fcntl::OFlag::O_NOCTTY).bits())
        .open(root.join(&path))
        .ok()?;
    let proc_path = PathBuf::from(format!("/proc/self/fd/{}", handle.as_raw_fd()));
    let real = std::fs::read_link(&proc_path).ok()?;
    if !real.starts_with(&root) {
        return None;
    }
    let meta = handle.metadata().ok()?;
    if meta.is_dir() {
        return list(&proc_path, deadline);
    }
    if !meta.is_file() {
        // A FIFO, a socket, a device: never opened for reading.
        return serde_json::to_value(FileContents {
            path,
            bytes: 0,
            text: None,
            truncated: false,
        })
        .ok();
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((nix::fcntl::OFlag::O_NONBLOCK | nix::fcntl::OFlag::O_NOCTTY).bits())
        .open(&proc_path)
        .ok()?;
    let size = file.metadata().ok()?.len();
    let mut bytes = Vec::new();
    file.take(request.max_bytes).read_to_end(&mut bytes).ok()?;
    let cut = size > bytes.len() as u64;
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => Some(text.to_owned()),
        // Only the last character was cut by `max_bytes`.
        Err(e) if cut && e.error_len().is_none() => {
            Some(String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned())
        }
        Err(_) => None,
    };
    let truncated = text.is_some() && cut;
    serde_json::to_value(FileContents {
        path,
        bytes: size,
        text,
        truncated,
    })
    .ok()
}

/// The first [`MAX_ENTRIES`] entries of a directory by name (byte order),
/// links not followed. `truncated` when there were more, or the time ran
/// out.
fn list(dir: &Path, deadline: Instant) -> Option<Value> {
    let mut smallest: BinaryHeap<Vec<u8>> = BinaryHeap::new();
    let mut truncated = false;
    for (i, entry) in std::fs::read_dir(dir).ok()?.enumerate() {
        if i % 1024 == 1023 && Instant::now() > deadline {
            truncated = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().into_vec();
        smallest.push(name);
        if smallest.len() > MAX_ENTRIES {
            smallest.pop();
            truncated = true;
        }
    }
    let entries: Vec<Value> = smallest
        .into_sorted_vec()
        .into_iter()
        .map(|name| {
            let meta = std::fs::symlink_metadata(dir.join(OsStr::from_bytes(&name))).ok();
            let kind = match meta.as_ref().map(std::fs::Metadata::file_type) {
                Some(t) if t.is_file() => FileKind::File,
                Some(t) if t.is_dir() => FileKind::Directory,
                Some(t) if t.is_symlink() => FileKind::Symlink,
                _ => FileKind::Other,
            };
            let bytes = meta.filter(std::fs::Metadata::is_file).map(|m| m.len());
            let mut entry = json!({
                "name": String::from_utf8_lossy(&name),
                "kind": kind,
            });
            if let Some(bytes) = bytes {
                entry["bytes"] = json!(bytes);
            }
            entry
        })
        .collect();
    // `truncated` is in the contract; nanode-proto's listing lacks it.
    Some(json!({"entries": entries, "truncated": truncated}))
}

// ---- git.diff -----------------------------------------------------------

async fn git_diff(ctx: &Ctx) -> Result<DiffResult, ErrorInfo> {
    let found = agentop::run(
        &ctx.git.runner,
        &ctx.git.exe,
        Op::FindRepos {
            root: ctx.workspace.clone(),
            skip_abs: vec![ctx.home.clone()],
        },
        Input::None,
        Output::Bytes(0),
    )
    .await
    .map_err(|e| {
        tracing::warn!(
            error = format!("{e:#}"),
            "git.diff: finding the repositories failed"
        );
        ErrorInfo::new(codes::INTERNAL, "finding the repositories failed")
    })?;
    let paths: Vec<String> = serde_json::from_value(found.answer["repos"].clone()).unwrap_or_default();
    let mut repos = Vec::new();
    // As the capsule decides: a submodule's checkout is its outer
    // repository's business, and so is a repository whose files the outer
    // one tracks.
    let mut taken: Vec<&str> = Vec::new();
    let mut submodules: Vec<&str> = Vec::new();
    let mut left = MAX_ANSWER_BYTES;
    for path in &paths {
        if submodules.iter().any(|s| capsule::is_under(path, s)) {
            continue;
        }
        if let Some(outer) = taken
            .iter()
            .filter(|t| capsule::is_under(path, t))
            .max_by_key(|t| t.len())
        {
            let rel = &path[outer.len() + 1..];
            match git::tracked_under(&ctx.git, &ctx.workspace, outer, rel).await {
                Ok(git::Tracked::Nothing) => {}
                Ok(git::Tracked::Submodule) => {
                    submodules.push(path);
                    continue;
                }
                Ok(git::Tracked::Files) | Err(_) => continue,
            }
        }
        if repos.len() >= MAX_REPOS {
            break;
        }
        taken.push(path);
        let own = ctx
            .thread_repo
            .as_ref()
            .filter(|t| t.path == *path)
            .map(|t| t.base_branch.as_deref());
        let mut repo = match diff_repo(&ctx.git, &ctx.workspace.join(path), own).await {
            Ok((base, diff, truncated)) => RepoDiff {
                path: path.clone(),
                base,
                diff,
                truncated,
            },
            Err(e) => {
                tracing::warn!(repo = %path, error = %e, "git.diff: a repository is not diffed");
                continue;
            }
        };
        // The answer as a whole stays under the frame size: what does not
        // fit is cut further.
        let written = serde_json::to_string(&repo.diff).map_or(0, |s| s.len());
        if written > left {
            // An escaped byte takes at most six.
            let keep = cut_at_char(&repo.diff, left / 6).len();
            repo.diff.truncate(keep);
            repo.truncated = true;
        }
        left = left.saturating_sub(serde_json::to_string(&repo.diff).map_or(0, |s| s.len()) + 512);
        repos.push(repo);
    }
    Ok(DiffResult { repos })
}

/// The longest start of `s` of at most `max` bytes that ends at a
/// character.
fn cut_at_char(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// What makes the diff's git start no other program. `GIT_CONFIG_*` is
/// passed on to every git git starts itself.
async fn safe_env(git: &Git, dir: &Path) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = vec![
        ("core.pager".into(), "cat".into()),
        ("core.fsmonitor".into(), "false".into()),
        ("core.hooksPath".into(), "/dev/null".into()),
        ("diff.external".into(), String::new()),
        ("protocol.allow".into(), "never".into()),
        ("gc.auto".into(), "0".into()),
        ("maintenance.auto".into(), "false".into()),
        ("submodule.recurse".into(), "false".into()),
        ("diff.submodule".into(), "short".into()),
    ];
    // Every filter driver any configuration file names.
    let ran = git
        .run(
            dir,
            &[
                "config",
                "-z",
                "--get-regexp",
                r"^filter\..*\.(clean|smudge|process|required)$",
            ],
            &[],
            Some(Duration::from_secs(10)),
        )
        .await;
    let mut drivers: Vec<String> = Vec::new();
    for item in ran.stdout.split(|b| *b == 0) {
        let key =
            String::from_utf8_lossy(item.split(|b| *b == b'\n').next().unwrap_or_default()).into_owned();
        if let Some(rest) = key.strip_prefix("filter.")
            && let Some((driver, _)) = rest.rsplit_once('.')
            && !drivers.iter().any(|d| d == driver)
        {
            drivers.push(driver.to_owned());
        }
    }
    for driver in drivers {
        for (var, value) in [
            ("clean", ""),
            ("smudge", ""),
            ("process", ""),
            ("required", "false"),
        ] {
            pairs.push((format!("filter.{driver}.{var}"), value.to_owned()));
        }
    }
    let mut env = vec![
        ("GIT_CONFIG_COUNT".to_owned(), pairs.len().to_string()),
        ("GIT_PAGER".to_owned(), "cat".to_owned()),
        ("GIT_EXTERNAL_DIFF".to_owned(), String::new()),
        ("GIT_LITERAL_PATHSPECS".to_owned(), "1".to_owned()),
        ("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned()),
        ("GIT_NO_REPLACE_OBJECTS".to_owned(), "1".to_owned()),
    ];
    for (i, (key, value)) in pairs.into_iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{i}"), key));
        env.push((format!("GIT_CONFIG_VALUE_{i}"), value));
    }
    env
}

/// The start of the name of a diff's copy of the index, in the git dir.
const INDEX_COPY_PREFIX: &str = "nanode-diff-index-";

/// A diff's copy of the index (and git's lock of it), removed however the
/// diff ends: when the diff is dropped at its deadline, by a task of its
/// own.
struct IndexCopy {
    runner: crate::users::Runner,
    exe: PathBuf,
    path: Option<PathBuf>,
}

impl IndexCopy {
    fn paths(path: &Path) -> [PathBuf; 2] {
        let mut lock = path.as_os_str().to_owned();
        lock.push(".lock");
        [path.to_path_buf(), PathBuf::from(lock)]
    }

    async fn remove_now(runner: &crate::users::Runner, exe: &Path, path: &Path) {
        for path in Self::paths(path) {
            let _ = agentop::run(runner, exe, Op::Remove { path }, Input::None, Output::Bytes(0)).await;
        }
    }

    /// Removes it and waits.
    async fn remove(mut self) {
        if let Some(path) = self.path.take() {
            Self::remove_now(&self.runner, &self.exe, &path).await;
        }
    }
}

impl Drop for IndexCopy {
    fn drop(&mut self) {
        let Some(path) = self.path.take() else {
            return;
        };
        let (runner, exe) = (self.runner.clone(), self.exe.clone());
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move { Self::remove_now(&runner, &exe, &path).await });
        }
    }
}

/// Removes the index copies diffs of an earlier daemon left in the
/// workspace's repositories (one that timed out before the copy was
/// removed on drop). No diff runs meanwhile.
pub async fn remove_index_copies(git: Git, workspace: PathBuf, home: PathBuf) {
    let Ok(_all) = AT_ONCE.acquire_many(4).await else {
        return;
    };
    let found = agentop::run(
        &git.runner,
        &git.exe,
        Op::FindRepos {
            root: workspace.clone(),
            skip_abs: vec![home],
        },
        Input::None,
        Output::Bytes(0),
    )
    .await;
    let Ok(found) = found else {
        return;
    };
    let paths: Vec<String> = serde_json::from_value(found.answer["repos"].clone()).unwrap_or_default();
    for path in paths {
        let dir = workspace.join(&path);
        let owned = safe_env(&git, &dir).await;
        let env: Vec<(&str, &str)> = owned.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let ran = git
            .run(
                &dir,
                &["rev-parse", "--absolute-git-dir"],
                &env,
                Some(Duration::from_secs(10)),
            )
            .await;
        if !ran.ok {
            continue;
        }
        let git_dir = PathBuf::from(ran.text());
        let Ok(entries) = std::fs::read_dir(&git_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry
                .file_name()
                .as_bytes()
                .starts_with(INDEX_COPY_PREFIX.as_bytes())
            {
                let path = entry.path();
                tracing::info!(path = %path.display(), "removing a diff's left-over index copy");
                let _ = agentop::run(
                    &git.runner,
                    &git.exe,
                    Op::Remove { path },
                    Input::None,
                    Output::Bytes(0),
                )
                .await;
            }
        }
    }
}

/// One repository's diff against its base: `(base, diff, truncated)`.
/// `own` is the thread's base branch when this is the thread's repository.
async fn diff_repo(
    git: &Git,
    dir: &Path,
    own: Option<Option<&str>>,
) -> Result<(String, String, bool), String> {
    let owned = safe_env(git, dir).await;
    let env: Vec<(&str, &str)> = owned.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let git_dir = git
        .run(dir, &["rev-parse", "--absolute-git-dir"], &env, None)
        .await;
    if !git_dir.ok {
        return Err(format!("not a repository: {}", first_line(&git_dir.stderr)));
    }
    let git_dir = PathBuf::from(git_dir.text());
    let base = base_commit(git, dir, &env, own).await?;

    // The untracked files are added, as intent-to-add, to a copy of the
    // index: the user's index is not touched.
    let copy = git_dir.join(format!("{INDEX_COPY_PREFIX}{}", uuid::Uuid::new_v4().simple()));
    let copy_str = copy.to_string_lossy().into_owned();
    let guard = IndexCopy {
        runner: git.runner.clone(),
        exe: git.exe.clone(),
        path: Some(copy.clone()),
    };
    let index = git
        .run(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
            &env,
            None,
        )
        .await;
    let result = async {
        // With no index yet, the copy is absent: git starts an empty one.
        agentop::run(
            &git.runner,
            &git.exe,
            Op::Copy {
                from: PathBuf::from(index.text()),
                to: copy.clone(),
            },
            Input::None,
            Output::Bytes(0),
        )
        .await
        .map_err(|e| format!("copying the index: {e:#}"))?;
        let mut env = env.clone();
        env.push(("GIT_INDEX_FILE", &copy_str));
        let listed = git
            .run(
                dir,
                &["ls-files", "--others", "--exclude-standard", "-z"],
                &env,
                None,
            )
            .await;
        if !listed.ok {
            return Err(format!("listing untracked files: {}", first_line(&listed.stderr)));
        }
        // A directory listed as `dir/` holds a repository of its own.
        let mut untracked: Vec<u8> = Vec::new();
        let mut count = 0;
        for name in listed.stdout.split(|b| *b == 0) {
            if name.is_empty() || name.ends_with(b"/") || count >= MAX_UNTRACKED {
                continue;
            }
            untracked.extend_from_slice(name);
            untracked.push(0);
            count += 1;
        }
        if count > 0 {
            add_intent(git, dir, &env, untracked).await?;
        }
        diff_limited(git, dir, &env, &base).await
    }
    .await;
    guard.remove().await;
    let (diff, truncated) = result?;
    Ok((base, diff, truncated))
}

/// The commit the diff is against: where `HEAD` left the base branch
/// (the thread's, else the remote's default), else `HEAD`, else the empty
/// tree.
async fn base_commit(
    git: &Git,
    dir: &Path,
    env: &[(&str, &str)],
    own: Option<Option<&str>>,
) -> Result<String, String> {
    let head = git
        .run(
            dir,
            &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
            env,
            None,
        )
        .await;
    let head = head.ok.then(|| head.text()).filter(|h| !h.is_empty());
    let branch = match own.flatten() {
        Some(branch) => Some(branch.to_owned()),
        None => {
            let ran = git
                .run(
                    dir,
                    &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"],
                    env,
                    None,
                )
                .await;
            ran.ok
                .then(|| ran.text())
                .and_then(|b| b.strip_prefix("origin/").map(str::to_owned))
        }
    };
    if let (Some(head), Some(branch)) = (&head, branch) {
        let tracking = format!("refs/remotes/origin/{branch}");
        // Neither can be read as an option: a commit id and a full ref.
        let ran = git.run(dir, &["merge-base", head, &tracking], env, None).await;
        if ran.ok && git::is_commit_id(&ran.text()) {
            return Ok(ran.text());
        }
    }
    if let Some(head) = head {
        return Ok(head);
    }
    // No commit yet: everything is new.
    let mut cmd = git.command(dir, env);
    cmd.args(["hash-object", "-t", "tree", "--stdin"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let out = cmd.output().await.map_err(|e| format!("running git: {e}"))?;
    let tree = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if out.status.success() && git::is_commit_id(&tree) {
        Ok(tree)
    } else {
        Err("no base to diff against".to_owned())
    }
}

/// `git add -N` of the NUL-separated paths, into the index `env` names.
async fn add_intent(git: &Git, dir: &Path, env: &[(&str, &str)], paths: Vec<u8>) -> Result<(), String> {
    let mut cmd = git.command(dir, env);
    cmd.args([
        "add",
        "--intent-to-add",
        "--ignore-errors",
        "--pathspec-from-file=-",
        "--pathspec-file-nul",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("running git: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let feed = async move {
        let _ = stdin.write_all(&paths).await;
        drop(stdin);
    };
    let (_, out) = tokio::join!(feed, child.wait_with_output());
    let out = out.map_err(|e| format!("running git: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "adding untracked files: {}",
            first_line(&String::from_utf8_lossy(&out.stderr))
        ))
    }
}

/// `git diff <base>`, read up to [`MAX_DIFF_BYTES`]; git is stopped
/// there.
async fn diff_limited(
    git: &Git,
    dir: &Path,
    env: &[(&str, &str)],
    base: &str,
) -> Result<(String, bool), String> {
    let mut cmd = git.command(dir, env);
    cmd.args([
        "--no-pager",
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--ignore-submodules=dirty",
        "--submodule=short",
        base,
        "--",
    ])
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("running git: {e}"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or("no stdout")?
        .take(MAX_DIFF_BYTES as u64 + 1);
    let mut stderr = child.stderr.take().ok_or("no stderr")?;
    // Read to its end apart, so git never waits on a full pipe; only its
    // start is kept.
    let errors = tokio::spawn(async move {
        let mut kept = Vec::new();
        let mut buf = [0u8; 8192];
        while let Ok(n) = stderr.read(&mut buf).await
            && n > 0
        {
            if kept.len() < 64 * 1024 {
                kept.extend_from_slice(&buf[..n]);
            }
        }
        kept
    });
    let mut bytes = Vec::new();
    stdout
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| format!("reading the diff: {e}"))?;
    let truncated = bytes.len() > MAX_DIFF_BYTES;
    if truncated {
        let _ = child.start_kill();
        let _ = child.wait().await;
    } else {
        let status = child.wait().await.map_err(|e| format!("running git: {e}"))?;
        if !status.success() {
            let errors = errors.await.unwrap_or_default();
            return Err(format!(
                "git diff: {}",
                first_line(&String::from_utf8_lossy(&errors))
            ));
        }
    }
    let text = String::from_utf8_lossy(&bytes);
    let text = cut_at_char(&text, MAX_DIFF_BYTES).to_owned();
    Ok((text, truncated))
}

fn first_line(s: &str) -> String {
    nanode_proto::text::cut_to_chars(s.lines().find(|l| !l.trim().is_empty()).unwrap_or(""), 300).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_that_leave_the_workspace_are_refused() {
        assert_eq!(clean_path("").as_deref(), Some(""));
        assert_eq!(clean_path(".").as_deref(), Some(""));
        assert_eq!(clean_path("a/./b/").as_deref(), Some("a/b"));
        for bad in ["..", "a/../b", "/etc", "a\0b", "../x"] {
            assert_eq!(clean_path(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_cut_ends_at_a_character() {
        assert_eq!(cut_at_char("aé", 2), "a");
        assert_eq!(cut_at_char("aé", 3), "aé");
    }

    fn request(root: &Path, path: &str, max_bytes: u64) -> Value {
        read(&ReadRequest {
            root: root.to_path_buf(),
            path: path.to_owned(),
            max_bytes,
        })
    }

    #[test]
    fn reads_stay_in_the_workspace() {
        let dir = tempfile::tempdir().expect("tmp");
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(ws.join("sub")).expect("dirs");
        std::fs::write(dir.path().join("outside.txt"), "outside").expect("write");
        std::fs::write(ws.join("sub/a.txt"), "héllo").expect("write");
        std::fs::write(ws.join("bin"), [0xff, 0xfe, 0]).expect("write");
        std::os::unix::fs::symlink(dir.path().join("outside.txt"), ws.join("out")).expect("link");
        std::os::unix::fs::symlink(dir.path(), ws.join("updir")).expect("link");
        std::os::unix::fs::symlink("sub/a.txt", ws.join("in")).expect("link");
        nix::unistd::mkfifo(&ws.join("fifo"), nix::sys::stat::Mode::from_bits_truncate(0o600)).expect("fifo");

        let listing = request(&ws, "", 100);
        let names: Vec<&str> = listing["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|e| e["name"].as_str().expect("name"))
            .collect();
        assert_eq!(names, ["bin", "fifo", "in", "out", "sub", "updir"]);
        assert_eq!(listing["entries"][2]["kind"], "symlink");
        assert_eq!(listing["entries"][4]["kind"], "directory");
        assert_eq!(listing["entries"][0]["bytes"], 3);
        assert_eq!(listing["truncated"], false);

        let text = request(&ws, "sub/a.txt", 100);
        assert_eq!(
            (&text["text"], &text["bytes"], &text["truncated"]),
            (&json!("héllo"), &json!(6), &json!(false))
        );
        // Cut inside `é`: the character goes.
        let cut = request(&ws, "sub/a.txt", 2);
        assert_eq!((&cut["text"], &cut["truncated"]), (&json!("h"), &json!(true)));
        let binary = request(&ws, "bin", 100);
        assert!(binary.get("text").is_none(), "{binary}");
        assert_eq!(binary["bytes"], 3);
        assert_eq!(request(&ws, "in", 100)["text"], "héllo");
        for gone in [
            "out",
            "updir/outside.txt",
            "updir",
            "sub/../../outside.txt",
            "none",
        ] {
            assert_eq!(request(&ws, gone, 100), json!({"not_found": true}), "{gone}");
        }
        let fifo = request(&ws, "fifo", 100);
        assert!(fifo.get("text").is_none(), "{fifo}");
    }

    /// git as the test process, in a repository of `dir`.
    fn test_git() -> Git {
        Git {
            runner: crate::users::Runner::new(None),
            env: vec![
                ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
                ("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned()),
                ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
            ],
            exe: PathBuf::from("/nonexistent"),
        }
    }

    fn init_repo(dir: &Path) {
        std::fs::create_dir_all(dir).expect("dir");
        let out = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .expect("git init");
        assert!(out.status.success());
    }

    fn index_copies(git_dir: &Path) -> Vec<String> {
        std::fs::read_dir(git_dir)
            .expect("git dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(INDEX_COPY_PREFIX))
            .collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_diff_dropped_at_its_deadline_leaves_no_index_copy() {
        let dir = tempfile::tempdir().expect("tmp");
        let repo = dir.path().join("r");
        init_repo(&repo);
        // Enough new files that the diff takes a while.
        for i in 0..3000 {
            std::fs::write(repo.join(format!("f{i}.txt")), format!("{i}\n")).expect("write");
        }
        let git = test_git();
        let git_dir = repo.join(".git");
        let mut dropped = false;
        for _ in 0..20 {
            let diff = diff_repo(&git, &repo, None);
            tokio::pin!(diff);
            // Dropped as soon as its copy of the index exists.
            let seen = async {
                while index_copies(&git_dir).is_empty() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            };
            tokio::select! {
                _ = &mut diff => continue,
                () = seen => {}
            }
            dropped = true;
            break;
        }
        assert!(dropped, "the diff always ended before its copy was seen");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !index_copies(&git_dir).is_empty() {
            assert!(Instant::now() < deadline, "left: {:?}", index_copies(&git_dir));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn index_copies_left_by_an_earlier_daemon_are_removed() {
        let dir = tempfile::tempdir().expect("tmp");
        let ws = dir.path().join("ws");
        for repo in ["r", "tools/other"] {
            init_repo(&ws.join(repo));
            let git_dir = ws.join(repo).join(".git");
            std::fs::write(git_dir.join(format!("{INDEX_COPY_PREFIX}0123")), "x").expect("write");
            std::fs::write(git_dir.join("nanode-other"), "kept").expect("write");
        }
        remove_index_copies(test_git(), ws.clone(), dir.path().join("home")).await;
        for repo in ["r", "tools/other"] {
            let git_dir = ws.join(repo).join(".git");
            assert_eq!(index_copies(&git_dir), Vec::<String>::new());
            assert!(git_dir.join("nanode-other").exists());
        }
    }
}
