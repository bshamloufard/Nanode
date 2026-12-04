//! `fs.read` and `git.diff` against the real daemon, as the agent user
//! `nobody`. Root-only (the test switches users); skipped, with a message,
//! when not root, without a user `nobody`, or when `harness/node_modules`
//! is absent.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use common::Setup;
use nanode_proto::Empty;
use nanode_proto::daemon::{ControlCall, FsRead};
use serde_json::{Value, json};

const AGENT: (&str, &str) = ("NANODE_AGENT_USER", "nobody");

/// The Pi binary, when the test can run as root with `nobody`.
fn ready(name: &str) -> Option<std::path::PathBuf> {
    let pi = common::pi(name)?;
    if !nix::unistd::Uid::effective().is_root() {
        eprintln!("SKIPPED {name}: the test process is not root");
        return None;
    }
    if !matches!(nix::unistd::User::from_name("nobody"), Ok(Some(_))) {
        eprintln!("SKIPPED {name}: there is no user nobody");
        return None;
    }
    Some(pi)
}

/// `fs.read` of `path`: the result, or the error code.
async fn fs_read(s: &Setup, path: &str, max_bytes: Option<u64>) -> Result<Value, String> {
    let id = s.cp.request(ControlCall::FsRead(FsRead {
        path: path.to_owned(),
        max_bytes,
    }));
    let res = s.cp.wait_response(id).await;
    if res.ok {
        Ok(res.result.unwrap_or(Value::Null))
    } else {
        Err(res.error.map(|e| e.code.to_string()).unwrap_or_default())
    }
}

async fn git_diff(s: &Setup) -> Value {
    let id = s.cp.request(ControlCall::GitDiff(Empty {}));
    let res = s.cp.wait_response(id).await;
    assert!(res.ok, "git.diff failed: {:?}", res.error);
    res.result.expect("a result")
}

/// Makes everything under `path` the agent's, as if it had written it.
fn give_to_agent(path: &Path) {
    let out = std::process::Command::new("chown")
        .args(["-R", "nobody"])
        .arg(path)
        .output()
        .expect("chown");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

/// `git <args>` in `dir` as the test process, ignoring every configuration
/// but the repository's own.
fn git(dir: &Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new("git")
        .args([
            "-c",
            "safe.directory=*",
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@nanode.test",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git")
}

fn git_ok(dir: &Path, args: &[&str]) {
    let out = git(dir, args);
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn files_are_read_as_the_agent_inside_the_workspace_only() {
    let name = "files_are_read_as_the_agent_inside_the_workspace_only";
    let Some(pi) = ready(name) else { return };
    let s = Setup::start(pi, true, &[AGENT]).await;
    let ws = &s.sb.workspace;
    let outside = s.sb.tmp.path().join("outside");
    std::fs::create_dir_all(&outside).expect("dir");
    std::fs::write(outside.join("secret.txt"), "outside the workspace").expect("write");
    std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o755)).expect("mode");

    std::fs::create_dir_all(ws.join("docs/many")).expect("dirs");
    std::fs::write(ws.join("docs/a.txt"), "héllo wörld\n").expect("write");
    std::fs::write(ws.join("docs/bin.dat"), [0u8, 0xff, 0xfe, 1, 2]).expect("write");
    for i in 0..2100 {
        std::fs::write(ws.join(format!("docs/many/f{i:04}")), "").expect("write");
    }
    std::os::unix::fs::symlink(outside.join("secret.txt"), ws.join("docs/out")).expect("link");
    std::os::unix::fs::symlink(&outside, ws.join("docs/updir")).expect("link");
    std::os::unix::fs::symlink("a.txt", ws.join("docs/in")).expect("link");
    nix::unistd::mkfifo(
        &ws.join("docs/fifo"),
        nix::sys::stat::Mode::from_bits_truncate(0o644),
    )
    .expect("fifo");
    give_to_agent(&ws.join("docs"));
    // A file only root can read.
    std::fs::write(ws.join("docs/root-only"), "for root").expect("write");
    std::fs::set_permissions(ws.join("docs/root-only"), std::fs::Permissions::from_mode(0o600))
        .expect("mode");

    // The workspace itself.
    let top = fs_read(&s, "", None).await.expect("listing");
    let names: Vec<&str> = top["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|e| e["name"].as_str().expect("name"))
        .collect();
    assert!(names.contains(&"docs") && names.contains(&"r"), "{top}");

    let docs = fs_read(&s, "docs", None).await.expect("listing");
    let entries: Vec<(String, String, Value)> = docs["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|e| {
            (
                e["name"].as_str().expect("name").to_owned(),
                e["kind"].as_str().expect("kind").to_owned(),
                e["bytes"].clone(),
            )
        })
        .collect();
    let kinds: Vec<(&str, &str)> = entries.iter().map(|(n, k, _)| (n.as_str(), k.as_str())).collect();
    assert_eq!(
        kinds,
        [
            ("a.txt", "file"),
            ("bin.dat", "file"),
            ("fifo", "other"),
            ("in", "symlink"),
            ("many", "directory"),
            ("out", "symlink"),
            ("root-only", "file"),
            ("updir", "symlink"),
        ]
    );
    assert_eq!(entries[0].2, json!(14));
    assert_eq!(entries[4].2, Value::Null, "a directory has no size");

    // A text file, whole and cut inside `é` (bytes 1 and 2).
    let text = fs_read(&s, "docs/a.txt", None).await.expect("file");
    assert_eq!(
        text,
        json!({"path": "docs/a.txt", "bytes": 14, "text": "héllo wörld\n", "truncated": false})
    );
    let cut = fs_read(&s, "docs/a.txt", Some(2)).await.expect("file");
    assert_eq!(
        (&cut["text"], &cut["truncated"], &cut["bytes"]),
        (&json!("h"), &json!(true), &json!(14))
    );
    // A binary file has no text.
    let binary = fs_read(&s, "docs/bin.dat", None).await.expect("file");
    assert_eq!(
        binary,
        json!({"path": "docs/bin.dat", "bytes": 5, "truncated": false})
    );
    // A link inside the workspace is followed.
    assert_eq!(
        fs_read(&s, "docs/in", None).await.expect("file")["text"],
        "héllo wörld\n"
    );

    // Nothing outside, by `..` or through a link, nor what the agent
    // cannot read, nor what is not there.
    for path in [
        "docs/../../outside/secret.txt",
        "..",
        "/etc/hostname",
        "docs/out",
        "docs/updir",
        "docs/updir/secret.txt",
        "docs/root-only",
        "docs/none",
    ] {
        assert_eq!(
            fs_read(&s, path, None).await,
            Err("path_not_found".to_owned()),
            "{path}"
        );
    }

    // A FIFO is answered at once, and not read.
    let started = std::time::Instant::now();
    let fifo = fs_read(&s, "docs/fifo", None).await.expect("fifo");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(fifo, json!({"path": "docs/fifo", "bytes": 0, "truncated": false}));

    // 2,000 entries at most, the first by name.
    let many = fs_read(&s, "docs/many", None).await.expect("listing");
    let names: Vec<&str> = many["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|e| e["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names.len(), 2000);
    assert_eq!((names[0], names[1999]), ("f0000", "f1999"));
    // (`truncated` is in the daemon's answer; nanode-proto's listing does
    // not carry it yet.)
    assert_eq!(many["truncated"], true);
    assert_eq!(docs["truncated"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_diff_holds_edits_and_new_files_of_each_repository_and_runs_no_program() {
    let name = "the_diff_holds_edits_and_new_files_of_each_repository_and_runs_no_program";
    let Some(pi) = ready(name) else { return };
    let s = Setup::start(pi, true, &[AGENT]).await;
    let ws = &s.sb.workspace;
    let repo = ws.join("r");
    let base = String::from_utf8_lossy(&git(&repo, &["rev-parse", "HEAD"]).stdout)
        .trim()
        .to_owned();

    // The thread's repository: an edit and a new file.
    std::fs::write(
        repo.join("README.md"),
        "hello from the test repository\nan edit\n",
    )
    .expect("write");
    std::fs::write(repo.join("new.txt"), "a new file\n").expect("write");
    // A second repository with a commit, and a third with none.
    let other = ws.join("tools/other");
    std::fs::create_dir_all(&other).expect("dir");
    git_ok(&other, &["init", "--quiet", "--initial-branch=main"]);
    std::fs::write(other.join("lib.rs"), "fn a() {}\n").expect("write");
    git_ok(&other, &["add", "lib.rs"]);
    git_ok(&other, &["commit", "--quiet", "-m", "one"]);
    let other_head = String::from_utf8_lossy(&git(&other, &["rev-parse", "HEAD"]).stdout)
        .trim()
        .to_owned();
    std::fs::write(other.join("lib.rs"), "fn b() {}\n").expect("write");
    let fresh = ws.join("fresh");
    std::fs::create_dir_all(&fresh).expect("dir");
    git_ok(&fresh, &["init", "--quiet"]);
    std::fs::write(fresh.join("first.txt"), "first\n").expect("write");

    // The agent's configuration names programs: a diff driver, a text
    // conversion, a filter, a pager. Each leaves a mark if it runs.
    let marks = s.sb.tmp.path().join("marks");
    std::fs::create_dir_all(&marks).expect("dir");
    std::fs::set_permissions(&marks, std::fs::Permissions::from_mode(0o777)).expect("mode");
    let prog = s.sb.tmp.path().join("prog.sh");
    // Written by another process: one that could not run would leave no
    // mark either, and the checks below would pass for the wrong reason.
    nanode_fakes::executable::write(
        &prog,
        &format!("#!/bin/sh\necho \"$0 $*\" >> {}/ran\ncat\n", marks.display()),
    )
    .expect("write");
    let prog = prog.to_string_lossy().into_owned();
    for (key, value) in [
        ("diff.external", prog.as_str()),
        ("diff.evil.command", prog.as_str()),
        ("diff.evil.textconv", prog.as_str()),
        ("filter.evil.clean", prog.as_str()),
        ("filter.evil.smudge", prog.as_str()),
        ("filter.evil.process", prog.as_str()),
        ("filter.evil.required", "true"),
        ("core.pager", prog.as_str()),
        ("core.fsmonitor", prog.as_str()),
    ] {
        git_ok(&repo, &["config", key, value]);
    }
    std::fs::write(repo.join(".git/info/attributes"), "* diff=evil filter=evil\n").expect("write");
    give_to_agent(ws);
    // The test's own git does run them: the configuration is live.
    let _ = git(&repo, &["diff", "HEAD"]);
    assert!(marks.join("ran").exists(), "the programs are not reachable");
    std::fs::remove_file(marks.join("ran")).expect("remove");

    let diff = git_diff(&s).await;
    assert!(
        !marks.join("ran").exists(),
        "a program ran: {}",
        std::fs::read_to_string(marks.join("ran")).unwrap_or_default()
    );
    let repos = diff["repos"].as_array().expect("repos");
    let paths: Vec<&str> = repos.iter().map(|r| r["path"].as_str().expect("path")).collect();
    assert_eq!(paths, ["fresh", "r", "tools/other"]);
    let by = |p: &str| repos.iter().find(|r| r["path"] == p).expect("repo").clone();

    let r = by("r");
    assert_eq!(r["base"], base.as_str());
    assert_eq!(r["truncated"], false);
    let text = r["diff"].as_str().expect("diff");
    assert!(text.contains("+an edit"), "{text}");
    assert!(
        text.contains("+++ b/new.txt") && text.contains("+a new file"),
        "{text}"
    );
    assert!(!text.contains("lib.rs"), "{text}");

    let o = by("tools/other");
    assert_eq!(o["base"], other_head.as_str());
    let text = o["diff"].as_str().expect("diff");
    assert!(
        text.contains("-fn a() {}") && text.contains("+fn b() {}"),
        "{text}"
    );
    assert!(!text.contains("new.txt"), "{text}");

    let f = by("fresh");
    assert_eq!(
        f["base"], "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
        "the empty tree"
    );
    assert!(f["diff"].as_str().expect("diff").contains("+first"), "{f}");

    // The user's index is not touched: the new file is still untracked.
    // (The test's own git runs the programs again.)
    let status = String::from_utf8_lossy(&git(&repo, &["status", "--porcelain"]).stdout).into_owned();
    assert!(status.contains("?? new.txt"), "{status}");
    let _ = std::fs::remove_file(marks.join("ran"));
    let leftovers: Vec<_> = std::fs::read_dir(repo.join(".git"))
        .expect("git dir")
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("nanode-diff-index"))
        .collect();
    assert!(leftovers.is_empty());

    // A diff over 1 MiB is cut.
    let line = "x".repeat(99) + "\n";
    std::fs::write(repo.join("big.txt"), line.repeat(15_000)).expect("write");
    give_to_agent(&repo.join("big.txt"));
    let diff = git_diff(&s).await;
    let r = diff["repos"]
        .as_array()
        .expect("repos")
        .iter()
        .find(|r| r["path"] == "r")
        .expect("r")
        .clone();
    assert_eq!(r["truncated"], true);
    let len = r["diff"].as_str().expect("diff").len();
    assert!(len <= 1024 * 1024 && len > 1000 * 1024, "{len}");
    assert!(!marks.join("ran").exists());
}
