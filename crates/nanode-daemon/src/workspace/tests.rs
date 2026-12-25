//! What is read, what is refused, and what a diff leaves behind.

use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::json;

use super::diff::{INDEX_COPY_PREFIX, diff_repo};
use super::read::clean_path;
use super::*;
use crate::capsule::git::{self, Git};

#[test]
fn paths_that_leave_the_workspace_are_refused() {
    assert_eq!(clean_path("").as_deref(), Some(""));
    assert_eq!(clean_path(".").as_deref(), Some(""));
    assert_eq!(clean_path("a/./b/").as_deref(), Some("a/b"));
    for bad in ["..", "a/../b", "/etc", "a\0b", "../x"] {
        assert_eq!(clean_path(bad), None, "{bad:?}");
    }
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
        limit: git::COMMAND_LIMIT,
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

/// Without a base branch of the thread's, a diff is against the remote's
/// default branch. A tag may have the name git shortens that branch to.
#[tokio::test(flavor = "multi_thread")]
async fn a_diff_finds_the_default_branch_beside_a_tag_of_the_same_name() {
    let dir = tempfile::tempdir().expect("tmp");
    let repo = dir.path().join("r");
    init_repo(&repo);
    let git = test_git();
    let git = async |args: &[&str]| {
        let id = ["-c", "user.name=t", "-c", "user.email=t@nanode.test"];
        let ran = git.run(&repo, &[&id, args].concat(), &[], None).await;
        assert!(ran.ok, "git {args:?}: {}", ran.error());
        ran.text()
    };
    git(&["commit", "--quiet", "--allow-empty", "-m", "base"]).await;
    let base = git(&["rev-parse", "HEAD"]).await;
    git(&["update-ref", "refs/remotes/origin/main", &base]).await;
    git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ])
    .await;
    git(&["tag", "origin/main"]).await;
    std::fs::write(repo.join("new.txt"), "new\n").expect("write");
    git(&["add", "new.txt"]).await;
    git(&["commit", "--quiet", "-m", "work"]).await;

    let (against, diff, _) = diff_repo(&test_git(), &repo, None).await.expect("a diff");
    assert_eq!(against, base);
    assert!(diff.contains("+new"), "{diff}");
}
