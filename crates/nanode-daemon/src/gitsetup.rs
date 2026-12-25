//! The agent's git: its private global configuration, the clone of the
//! thread's repository, and the reading of `git push` commands for the
//! extension's default-branch check (daemon-protocol.md, Git;
//! harness-pi.md, Extension and skill).

use std::path::{Path, PathBuf};
use std::time::Duration;

use nanode_proto::RepoRef;
use nanode_proto::daemon::GitUser;

use crate::process::{self, Capture, SMALL_OUTPUT};
use crate::users::Runner;

/// The environment every git the daemon starts for the agent gets, beside
/// `PATH`, `HOME` and `LANG`.
pub fn git_env(config: &Path) -> Vec<(String, String)> {
    vec![
        (
            "GIT_CONFIG_GLOBAL".to_owned(),
            config.to_string_lossy().into_owned(),
        ),
        ("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned()),
    ]
}

/// The agent's global git configuration: identity, the `insteadOf` rules
/// that send GitHub URLs through the git proxy, and the credential helper.
pub fn config_text(user: &GitUser, proxy_url: &str, helper: &str) -> String {
    let proxy = quote(proxy_url);
    format!(
        "[user]\n\tname = {}\n\temail = {}\n\
         [url {proxy}]\n\tinsteadOf = https://github.com/\n\tinsteadOf = git@github.com:\n\tinsteadOf = ssh://git@github.com/\n\
         [credential {proxy}]\n\thelper = {}\n",
        quote(&user.name),
        quote(&user.email),
        quote(helper),
    )
}

/// The credential helper as git runs it: the daemon's own binary with
/// `git-credential` and the socket it asks. Git runs an absolute path as
/// is; a path that needs quoting goes through the shell (`!`).
pub fn helper_command(exe: &Path, socket: &Path) -> String {
    let plain = |p: &Path| {
        p.to_str()
            .filter(|s| {
                s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c))
            })
            .map(str::to_owned)
    };
    match (plain(exe), plain(socket)) {
        (Some(exe), Some(socket)) => format!("{exe} git-credential --socket {socket}"),
        _ => format!(
            "!{} git-credential --socket {}",
            shell_quote(&exe.to_string_lossy()),
            shell_quote(&socket.to_string_lossy())
        ),
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// A value in git's configuration syntax.
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Where the repository is checked out: one directory per repository.
pub fn repo_dir(workspace: &Path, repo: &RepoRef) -> PathBuf {
    workspace.join(&repo.name)
}

/// The repository's canonical remote, which the git proxy serves.
pub fn remote_url(repo: &RepoRef) -> String {
    format!("https://github.com/{}/{}.git", repo.owner, repo.name)
}

/// How long the first clone of the thread's repository may take: the
/// largest repositories take many minutes, and the thread cannot start
/// without it.
const CLONE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// How long any other command may take; one of them asks the remote.
const QUESTION_TIMEOUT: Duration = Duration::from_secs(120);

/// The environment of a git command run for the agent.
pub struct GitContext {
    pub runner: Runner,
    pub env: Vec<(String, String)>,
}

impl GitContext {
    fn command(&self, cwd: &Path) -> tokio::process::Command {
        let mut cmd = self.runner.command("git", cwd);
        cmd.envs(self.env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        cmd
    }

    /// `git <args>` in `cwd`, a question answered in little text; its
    /// trimmed stdout on success.
    pub async fn output(&self, cwd: &Path, args: &[&str]) -> Result<String, String> {
        self.run(cwd, args, QUESTION_TIMEOUT).await
    }

    /// The branch checked out in `dir`.
    pub async fn current_branch(&self, dir: &Path) -> Result<String, String> {
        self.branch(dir, "HEAD", "refs/heads/").await
    }

    /// The remote's default branch, as the clone recorded it.
    pub async fn default_branch(&self, dir: &Path) -> Option<String> {
        self.branch(dir, "refs/remotes/origin/HEAD", "refs/remotes/origin/")
            .await
            .ok()
    }

    /// The branch that `pointer` names, one of those under `prefix`. Never
    /// git's short name: that is `heads/<name>` where a tag has the name too.
    async fn branch(&self, dir: &Path, pointer: &str, prefix: &str) -> Result<String, String> {
        let full = self.output(dir, &["symbolic-ref", pointer]).await?;
        full.strip_prefix(prefix)
            .map(str::to_owned)
            .ok_or_else(|| format!("{pointer} names {full}, which is no branch"))
    }

    async fn run(&self, cwd: &Path, args: &[&str], limit: Duration) -> Result<String, String> {
        let how = Capture::reading(SMALL_OUTPUT, limit);
        let out = process::capture(self.command(cwd).args(args), how)
            .await
            .map_err(|e| format!("running git: {e}"))?;
        if out.ok() { Ok(out.text()) } else { Err(out.stderr) }
    }

    /// Clones `repo` into `dir` with its base branch checked out, unless a
    /// repository is already there.
    pub async fn clone_repo(&self, repo: &RepoRef, workspace: &Path) -> Result<PathBuf, String> {
        self.clone_within(CLONE_TIMEOUT, repo, workspace).await
    }

    async fn clone_within(
        &self,
        limit: Duration,
        repo: &RepoRef,
        workspace: &Path,
    ) -> Result<PathBuf, String> {
        let dir = repo_dir(workspace, repo);
        if dir.join(".git").exists() {
            return Ok(dir);
        }
        let url = remote_url(repo);
        let mut args = vec!["clone", "--quiet"];
        if let Some(branch) = &repo.base_branch {
            args.extend(["--branch", branch.as_str()]);
        }
        let target = dir.to_string_lossy().into_owned();
        args.extend(["--", url.as_str(), target.as_str()]);
        let is_ours = !dir.exists();
        let cloned = self.run(workspace, &args, limit).await;
        if cloned.is_err() && is_ours {
            // Git clears up after itself unless the limit ended it, and what
            // is left would pass for a repository at the next start.
            self.remove(workspace, &target).await;
        }
        cloned.map(|_| dir)
    }

    /// Removes the directory `target` as the agent, whose it is.
    async fn remove(&self, workspace: &Path, target: &str) {
        let mut rm = self.runner.command("rm", workspace);
        rm.args(["-rf", "--", target]);
        let removed = process::capture(&mut rm, Capture::reading(SMALL_OUTPUT, QUESTION_TIMEOUT)).await;
        if !removed.is_ok_and(|out| out.ok()) {
            tracing::warn!("a clone that failed could not be removed");
        }
    }
}

/// One ref update a `git push` command asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushTarget {
    /// The local side, when named (`None`: the current branch).
    pub src: Option<String>,
    /// The branch pushed to (`None`: the current branch's name).
    pub dst: Option<String>,
}

/// The [`PushTarget`] of a push of tags (`--tags`, `--follow-tags`,
/// `--mirror`).
pub const TAGS: &str = "@tags";

/// The ref updates of every `git push` in a shell command, read the simple
/// way (the git proxy enforces the rule; this only gives the agent a clear
/// message early).
pub fn push_targets(command: &str) -> Vec<PushTarget> {
    let mut targets = Vec::new();
    for segment in command.split(['\n', ';', '&', '|']) {
        let words = shell_words(segment);
        let Some(git) = words.iter().position(|w| w == "git" || w.ends_with("/git")) else {
            continue;
        };
        let mut rest = words[git + 1..].iter();
        // Global options before the subcommand.
        let mut sub = None;
        while let Some(w) = rest.next() {
            match w.as_str() {
                "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" => {
                    rest.next();
                }
                w if w.starts_with('-') => {}
                w => {
                    sub = Some(w.to_owned());
                    break;
                }
            }
        }
        if sub.as_deref() != Some("push") {
            continue;
        }
        let mut positional = Vec::new();
        let mut all = false;
        let mut tags = false;
        while let Some(w) = rest.next() {
            match w.as_str() {
                "--all" | "--branches" => all = true,
                "--mirror" => {
                    all = true;
                    tags = true;
                }
                "--tags" | "--follow-tags" => tags = true,
                "-o" | "--push-option" | "--repo" | "--receive-pack" | "--exec" => {
                    rest.next();
                }
                w if w.starts_with('-') => {}
                w => positional.push(w.to_owned()),
            }
        }
        let refspecs = positional.get(1..).unwrap_or_default();
        if tags {
            targets.push(PushTarget {
                src: Some(TAGS.to_owned()),
                dst: Some(TAGS.to_owned()),
            });
        }
        if all {
            // Every branch, the default one included.
            targets.push(PushTarget {
                src: Some("@all".to_owned()),
                dst: Some("@all".to_owned()),
            });
        }
        if refspecs.is_empty() && !all && !tags {
            targets.push(PushTarget { src: None, dst: None });
        }
        for spec in refspecs {
            let spec = spec.trim_start_matches('+');
            let (src, dst) = match spec.split_once(':') {
                Some(("", _)) => continue, // a delete
                Some((src, dst)) => (src.to_owned(), Some(dst.to_owned())),
                None => (spec.to_owned(), None),
            };
            let src = Some(src).filter(|s| s != "HEAD" && s != "@");
            let dst = dst
                .or_else(|| src.clone())
                .map(|d| d.strip_prefix("refs/heads/").map(str::to_owned).unwrap_or(d));
            let dst = dst.filter(|d| d != "HEAD");
            targets.push(PushTarget { src, dst });
        }
    }
    targets
}

/// Words of a simple shell command: whitespace splits, quotes group.
fn shell_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                in_word = true;
            }
            (None, '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    in_word = true;
                }
            }
            (None, c) if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            (None, c) => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Git's short name of a branch is another one where a tag has the same
    /// name.
    #[tokio::test]
    async fn branches_are_named_in_full_beside_tags_of_the_same_name() {
        let git = GitContext {
            runner: Runner::new(None),
            env: vec![
                ("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned()),
                ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
            ],
        };
        let dir = tempfile::tempdir().expect("tmp");
        let dir = dir.path();
        let run = async |args: &[&str]| git.output(dir, args).await.expect("git");
        run(&["init", "--quiet", "--initial-branch", "v1"]).await;
        let id = ["-c", "user.name=t", "-c", "user.email=t@nanode.test"];
        let commit = ["commit", "--quiet", "--allow-empty", "-m", "one"];
        run(&[id.as_slice(), &commit].concat()).await;
        let main = "refs/remotes/origin/main";
        run(&["update-ref", main, "HEAD"]).await;
        run(&["symbolic-ref", "refs/remotes/origin/HEAD", main]).await;
        run(&["tag", "v1"]).await;
        run(&["tag", "origin/main"]).await;

        assert_eq!(git.current_branch(dir).await.as_deref(), Ok("v1"));
        assert_eq!(git.default_branch(dir).await.as_deref(), Some("main"));
        run(&["checkout", "--quiet", "--detach"]).await;
        assert!(git.current_branch(dir).await.is_err(), "none is checked out");
    }

    /// The next start must not take half a clone for the repository.
    #[tokio::test]
    async fn a_clone_ended_by_its_limit_leaves_nothing() {
        let dir = tempfile::tempdir().expect("tmp");
        let config = dir.path().join("gitconfig");
        // A remote that never answers.
        let silent = "[protocol \"ext\"]\nallow = always\n\
                      [url \"ext::tail -qf /dev/null \"]\ninsteadOf = https://github.com/\n";
        std::fs::write(&config, silent).expect("config");
        let git = GitContext {
            runner: Runner::new(None),
            env: vec![
                (
                    "GIT_CONFIG_GLOBAL".to_owned(),
                    config.to_string_lossy().into_owned(),
                ),
                ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
            ],
        };
        let repo = RepoRef {
            provider: nanode_proto::common::RepoProvider::Github,
            owner: "acme".to_owned(),
            name: "web".to_owned(),
            base_branch: None,
        };
        let cloned = git.clone_within(Duration::from_secs(1), &repo, dir.path()).await;
        let error = cloned.expect_err("the remote never answers");
        assert!(error.contains("took longer than"), "{error}");
        assert!(!dir.path().join("web").exists());
    }

    fn t(src: Option<&str>, dst: Option<&str>) -> PushTarget {
        PushTarget {
            src: src.map(str::to_owned),
            dst: dst.map(str::to_owned),
        }
    }

    #[test]
    fn push_commands_are_read() {
        assert_eq!(push_targets("git status && make"), vec![]);
        assert_eq!(push_targets("git push"), vec![t(None, None)]);
        assert_eq!(push_targets("git push -u origin HEAD"), vec![t(None, None)]);
        assert_eq!(
            push_targets("cd x && git push origin main"),
            vec![t(Some("main"), Some("main"))]
        );
        assert_eq!(
            push_targets("git -C repo push --force origin feature:refs/heads/main"),
            vec![t(Some("feature"), Some("main"))]
        );
        assert_eq!(
            push_targets("git push origin HEAD:main"),
            vec![t(None, Some("main"))]
        );
        assert_eq!(push_targets("git push origin :old"), vec![]);
        assert_eq!(
            push_targets("git commit -m 'a; b' && git push origin +topic"),
            vec![t(Some("topic"), Some("topic"))]
        );
        assert_eq!(
            push_targets("git push --all origin"),
            vec![t(Some("@all"), Some("@all"))]
        );
        assert_eq!(
            push_targets("echo git push"),
            vec![t(None, None)],
            "read the simple way"
        );
        assert_eq!(
            push_targets("git push --tags origin"),
            vec![t(Some(TAGS), Some(TAGS))]
        );
        assert_eq!(
            push_targets("git push --follow-tags origin main"),
            vec![t(Some(TAGS), Some(TAGS)), t(Some("main"), Some("main"))]
        );
        assert_eq!(
            push_targets("git push --mirror origin"),
            vec![t(Some(TAGS), Some(TAGS)), t(Some("@all"), Some("@all"))]
        );
        assert_eq!(
            push_targets("git push origin v1:refs/tags/v1"),
            vec![t(Some("v1"), Some("refs/tags/v1"))]
        );
    }

    #[test]
    fn the_config_rewrites_github_and_names_the_helper() {
        let text = config_text(
            &GitUser {
                name: "Nanode \"agent\"".into(),
                email: "a@b.c".into(),
            },
            "http://127.0.0.1:9/v1/git/github/",
            "/opt/nanode/bin/nanoded git-credential --socket /var/lib/nanode/run/daemon.sock",
        );
        assert!(
            text.contains("[url \"http://127.0.0.1:9/v1/git/github/\"]"),
            "{text}"
        );
        assert!(text.contains("\tinsteadOf = git@github.com:\n"), "{text}");
        assert!(text.contains("name = \"Nanode \\\"agent\\\"\""), "{text}");
        assert!(
            text.contains("[credential \"http://127.0.0.1:9/v1/git/github/\"]\n\thelper = \"/opt"),
            "{text}"
        );
        assert_eq!(
            helper_command(Path::new("/a b/nanoded"), Path::new("/s")),
            "!'/a b/nanoded' git-credential --socket '/s'"
        );
    }
}
