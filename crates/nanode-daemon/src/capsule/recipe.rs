//! The environment recipe (capsule.md, What is in it; Restoring step 6):
//! the base image's name, what was installed since it (apt, global npm and
//! pip packages, found by comparing with the lists the image keeps under
//! `/opt/nanode/base/`), and the steps the agent recorded with
//! `record_setup_step`. On restore it is run again, as the agent user, in
//! the background.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nanode_proto::capsule::Installed;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::ChildStderr;

use crate::process::{self, Capture, Running};
use crate::sync::lock;
use crate::users::Runner;

/// Where the image keeps its lists.
pub const BASE_DIR: &str = "/opt/nanode/base";

/// How long one recipe step may take.
pub const STEP_TIMEOUT: Duration = Duration::from_secs(600);

/// How long listing what is installed may take.
const LIST_TIMEOUT: Duration = Duration::from_secs(60);

/// The most such a listing prints.
const MAX_LIST: usize = 64 * 1024 * 1024;

/// How long a step that failed may take to close its standard error. It
/// may have left something running that holds it open.
const LAST_ERRORS_WAIT: Duration = Duration::from_secs(2);

/// How much of the end of a step's standard error is kept.
const MAX_STEP_ERRORS: usize = 64 * 1024;

/// The base image's name, from `image` in the base directory.
pub fn base_image(base: &Path) -> String {
    std::fs::read_to_string(base.join("image"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

/// Runs one command as the agent user and returns its output, or nothing
/// when it fails.
async fn listing(
    runner: &Runner,
    env: &[(String, String)],
    cwd: &Path,
    program: &str,
    args: &[&str],
) -> Option<String> {
    let mut cmd = runner.command(program, cwd);
    cmd.envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .args(args);
    let out = process::capture(&mut cmd, Capture::reading(MAX_LIST, LIST_TIMEOUT))
        .await
        .ok()?;
    out.ok().then(|| out.text())
}

fn lines(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Global npm packages as `name@version`, from `npm ls -g --json`.
pub fn npm_packages(json: &str) -> BTreeSet<String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return BTreeSet::new();
    };
    v["dependencies"]
        .as_object()
        .map(|deps| {
            deps.iter()
                .map(|(name, d)| match d["version"].as_str() {
                    Some(version) => format!("{name}@{version}"),
                    None => name.clone(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Reads the packages out of what a package manager printed.
type Read = fn(&str) -> BTreeSet<String>;

/// What was installed since the base image, with `steps`. Without the
/// base lists (the local provider) the three lists are empty.
pub async fn installed(
    runner: &Runner,
    env: &[(String, String)],
    base: &Path,
    steps: Vec<String>,
) -> Installed {
    let known = |name: &str| std::fs::read_to_string(base.join(name)).ok();
    // What was added to the list `known` holds, as `read` reads what
    // `program` prints now.
    let added = async |known: Option<String>, program: &str, args: &[&str], read: Read| {
        let known = known?;
        let now = listing(runner, env, Path::new("/"), program, args).await?;
        Some(read(&now).difference(&lines(&known)).cloned().collect())
    };
    let (apt, npm_global, pip) = tokio::join!(
        added(
            known("apt.txt"),
            "dpkg-query",
            &["-W", "-f=${binary:Package}\\n"],
            lines
        ),
        added(
            known("npm-global.txt"),
            "npm",
            &["ls", "-g", "--depth=0", "--json"],
            npm_packages
        ),
        added(
            known("pip.txt"),
            "python3",
            &[
                "-m",
                "pip",
                "list",
                "--format=freeze",
                "--disable-pip-version-check"
            ],
            lines,
        ),
    );
    Installed {
        apt: apt.unwrap_or_default(),
        npm_global: npm_global.unwrap_or_default(),
        pip: pip.unwrap_or_default(),
        steps,
    }
}

/// One step of a recipe as it is run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// How it is named in a notice.
    pub what: String,
    pub program: String,
    pub args: Vec<String>,
    /// Standard input (the setup script).
    pub stdin: Option<Vec<u8>>,
}

/// The steps of a recipe, in the contract's order: the setup script, then
/// apt, global npm, pip, then the recorded steps. A package name that
/// would read as an option is left out, with the reason.
pub fn steps(setup_script: Option<Vec<u8>>, installed: &Installed) -> (Vec<Step>, Vec<String>) {
    let mut steps = Vec::new();
    let mut problems = Vec::new();
    if let Some(script) = setup_script {
        steps.push(Step {
            what: "the setup script".to_owned(),
            program: "bash".to_owned(),
            args: vec!["-s".to_owned()],
            stdin: Some(script),
        });
    }
    let mut packages = |what: &str, list: &[String], program: &str, args: &[&str]| {
        let (good, bad): (Vec<&String>, Vec<&String>) = list
            .iter()
            .partition(|p| !p.starts_with('-') && !p.trim().is_empty());
        for p in bad {
            problems.push(format!("{what}: {p:?} is not a package name; not installed"));
        }
        if good.is_empty() {
            return;
        }
        let mut all: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        all.extend(good.into_iter().cloned());
        steps.push(Step {
            what: format!("{what} {}", all[args.len()..].join(" ")),
            program: program.to_owned(),
            args: all,
            stdin: None,
        });
    };
    packages(
        "apt-get install",
        &installed.apt,
        "apt-get",
        &["install", "-y", "--no-install-recommends", "--"],
    );
    packages(
        "npm install -g",
        &installed.npm_global,
        "npm",
        &["install", "-g", "--"],
    );
    packages(
        "pip install",
        &installed.pip,
        "python3",
        &["-m", "pip", "install", "--user", "--break-system-packages", "--"],
    );
    for command in &installed.steps {
        steps.push(Step {
            what: command.clone(),
            program: "bash".to_owned(),
            args: vec!["-c".to_owned(), command.clone()],
            stdin: None,
        });
    }
    (steps, problems)
}

/// Runs one step as the agent user in `cwd`, killing its process group
/// after `timeout`. `Err` says why it failed.
pub async fn run_step(
    runner: &Runner,
    env: &[(String, String)],
    cwd: &Path,
    step: &Step,
    timeout: Duration,
) -> Result<(), String> {
    let mut cmd = runner.command(&step.program, cwd);
    cmd.envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .env("DEBIAN_FRONTEND", "noninteractive")
        .args(&step.args)
        .stdin(if step.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut running = Running::start(&mut cmd).map_err(|e| format!("could not start: {e}"))?;
    if let (Some(input), Some(mut stdin)) = (&step.stdin, running.child.stdin.take()) {
        let input = input.clone();
        tokio::spawn(async move {
            let _ = stdin.write_all(&input).await;
        });
    }
    let errors = Arc::new(Mutex::new(Vec::new()));
    let reading = tokio::spawn(keep_end(running.child.stderr.take(), Arc::clone(&errors)));
    // The step's own end counts, not that of what it left running (a
    // service it started): that keeps running.
    match tokio::time::timeout(timeout, running.wait()).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Ok(status)) => {
            let _ = tokio::time::timeout(LAST_ERRORS_WAIT, reading).await;
            let errors = lock(&errors);
            let text = String::from_utf8_lossy(&errors);
            let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
            Err(format!(
                "{status}: {}",
                nanode_proto::text::cut_to_chars(last, 300)
            ))
        }
        Ok(Err(e)) => Err(format!("waiting for it: {e}")),
        // Dropped, it is killed with its group.
        Err(_) => Err(format!("did not finish in {} minutes", timeout.as_secs() / 60)),
    }
}

/// Reads a step's standard error to its end, keeping in `kept` at least
/// its last [`MAX_STEP_ERRORS`] bytes.
async fn keep_end(from: Option<ChildStderr>, kept: Arc<Mutex<Vec<u8>>>) {
    let Some(mut from) = from else { return };
    let mut chunk = Vec::with_capacity(8 * 1024);
    while from.read_buf(&mut chunk).await.is_ok_and(|n| n > 0) {
        let mut kept = lock(&kept);
        kept.append(&mut chunk);
        if kept.len() > 2 * MAX_STEP_ERRORS {
            let extra = kept.len() - MAX_STEP_ERRORS;
            kept.drain(..extra);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_come_in_the_contracts_order_and_options_are_not_packages() {
        let installed = Installed {
            apt: vec!["ripgrep".into(), "-oDpkg::evil".into()],
            npm_global: vec!["pnpm@9.0.0".into()],
            pip: vec![],
            steps: vec!["echo one".into(), "echo two".into()],
        };
        let (steps, problems) = steps(Some(b"echo setup".to_vec()), &installed);
        let whats: Vec<&str> = steps.iter().map(|s| s.what.as_str()).collect();
        assert_eq!(
            whats,
            [
                "the setup script",
                "apt-get install ripgrep",
                "npm install -g pnpm@9.0.0",
                "echo one",
                "echo two"
            ]
        );
        assert_eq!(
            steps[1].args,
            ["install", "-y", "--no-install-recommends", "--", "ripgrep"]
        );
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn npm_lists_read_as_name_at_version() {
        let json = r#"{"dependencies":{"npm":{"version":"10.9.0"},"pnpm":{"version":"9.1.0"}}}"#;
        assert_eq!(
            npm_packages(json).into_iter().collect::<Vec<_>>(),
            ["npm@10.9.0", "pnpm@9.1.0"]
        );
    }

    #[tokio::test]
    async fn a_step_that_fails_or_hangs_is_reported() {
        let dir = tempfile::tempdir().expect("tmp");
        let runner = Runner::new(None);
        let env = vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())];
        let cwd = dir.path().to_path_buf();
        let step = |cmd: &str| Step {
            what: cmd.to_owned(),
            program: "bash".to_owned(),
            args: vec!["-c".to_owned(), cmd.to_owned()],
            stdin: None,
        };
        run_step(&runner, &env, &cwd, &step("touch made"), STEP_TIMEOUT)
            .await
            .expect("runs");
        assert!(dir.path().join("made").exists());
        let err = run_step(
            &runner,
            &env,
            &cwd,
            &step("echo broken >&2; exit 3"),
            STEP_TIMEOUT,
        )
        .await
        .expect_err("fails");
        assert!(err.contains("broken"), "{err}");
        let started = std::time::Instant::now();
        let err = run_step(
            &runner,
            &env,
            &cwd,
            &step("sleep 30 & sleep 30"),
            Duration::from_millis(300),
        )
        .await
        .expect_err("times out");
        assert!(err.contains("did not finish"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(10));
        let script = Step {
            what: "script".into(),
            program: "bash".into(),
            args: vec!["-s".into()],
            stdin: Some(b"touch from-script\n".to_vec()),
        };
        run_step(&runner, &env, &cwd, &script, STEP_TIMEOUT)
            .await
            .expect("script");
        assert!(dir.path().join("from-script").exists());
    }
}
