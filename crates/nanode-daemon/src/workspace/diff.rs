//! `git.diff`: each repository's changes since the base branch, untracked files
//! included.

use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use nanode_proto::ErrorInfo;
use nanode_proto::client::{DiffResult, RepoDiff};
use nanode_proto::codes;

use super::AT_ONCE;
use crate::capsule::agentop::Op;
use crate::capsule::git::{self, Git};
use crate::capsule::{self, Ctx};
use crate::process::{Capture, Stdout};

/// The most bytes of one repository's diff.
pub const MAX_DIFF_BYTES: usize = 1024 * 1024;

/// The most bytes of all diffs together, as written in the answer: the
/// control plane takes frames of up to 16 MiB.
const MAX_ANSWER_BYTES: usize = 12 * 1024 * 1024;

/// The most repositories diffed.
const MAX_REPOS: usize = 64;

/// The most untracked files added to a diff.
const MAX_UNTRACKED: usize = 10_000;

pub(super) async fn git_diff(ctx: &Ctx) -> Result<DiffResult, ErrorInfo> {
    let found = ctx
        .git
        .ask(Op::FindRepos {
            root: ctx.workspace.clone(),
            skip_abs: vec![ctx.home.clone()],
        })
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
pub(super) fn cut_at_char(s: &str, max: usize) -> &str {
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
pub(super) const INDEX_COPY_PREFIX: &str = "nanode-diff-index-";

/// A diff's copy of the index (and git's lock of it), removed however the
/// diff ends: when the diff is dropped at its deadline, by a task of its
/// own.
struct IndexCopy {
    git: Git,
    path: Option<PathBuf>,
}

impl IndexCopy {
    fn paths(path: &Path) -> [PathBuf; 2] {
        let mut lock = path.as_os_str().to_owned();
        lock.push(".lock");
        [path.to_path_buf(), PathBuf::from(lock)]
    }

    async fn remove_now(git: &Git, path: &Path) {
        for path in Self::paths(path) {
            let _ = git.ask(Op::Remove { path }).await;
        }
    }

    /// Removes it and waits.
    async fn remove(mut self) {
        if let Some(path) = self.path.take() {
            Self::remove_now(&self.git, &path).await;
        }
    }
}

impl Drop for IndexCopy {
    fn drop(&mut self) {
        let Some(path) = self.path.take() else {
            return;
        };
        let git = self.git.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move { Self::remove_now(&git, &path).await });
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
    let found = git
        .ask(Op::FindRepos {
            root: workspace.clone(),
            skip_abs: vec![home],
        })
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
                let _ = git.ask(Op::Remove { path }).await;
            }
        }
    }
}

/// One repository's diff against its base: `(base, diff, truncated)`.
/// `own` is the thread's base branch when this is the thread's repository.
pub(super) async fn diff_repo(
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
        git: git.clone(),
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
        git.ask(Op::Copy {
            from: PathBuf::from(index.text()),
            to: copy.clone(),
        })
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
    let ran = git
        .run(dir, &["hash-object", "-t", "tree", "--stdin"], env, None)
        .await;
    if ran.ok && git::is_commit_id(&ran.text()) {
        Ok(ran.text())
    } else {
        Err("no base to diff against".to_owned())
    }
}

/// `git add -N` of the NUL-separated paths, into the index `env` names.
async fn add_intent(git: &Git, dir: &Path, env: &[(&str, &str)], paths: Vec<u8>) -> Result<(), String> {
    let args = [
        "add",
        "--intent-to-add",
        "--ignore-errors",
        "--pathspec-from-file=-",
        "--pathspec-file-nul",
    ];
    let how = Capture {
        limit: git.limit,
        input: Some(&paths),
        stdout: Stdout::Discard,
    };
    let ran = git.capture(dir, &args, env, how).await;
    if ran.ok {
        Ok(())
    } else {
        Err(format!("adding untracked files: {}", first_line(&ran.stderr)))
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
    let args = [
        "--no-pager",
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--ignore-submodules=dirty",
        "--submodule=short",
        base,
        "--",
    ];
    // One byte more shows whether a character ends at the limit.
    let how = Capture::reading(MAX_DIFF_BYTES + 1, git.limit);
    let ran = git.capture(dir, &args, env, how).await;
    let truncated = ran.cut || ran.stdout.len() > MAX_DIFF_BYTES;
    if !ran.ok && !truncated {
        return Err(format!("git diff: {}", first_line(&ran.stderr)));
    }
    let text = String::from_utf8_lossy(&ran.stdout);
    let text = cut_at_char(&text, MAX_DIFF_BYTES).to_owned();
    Ok((text, truncated))
}

fn first_line(s: &str) -> String {
    nanode_proto::text::cut_to_chars(s.lines().find(|l| !l.trim().is_empty()).unwrap_or(""), 300).to_owned()
}
