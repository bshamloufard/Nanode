//! The operations, run in this process.

use std::time::Duration;

use serde_json::json;

use super::child::{find_repos, find_session, find_transcript};
use super::*;

#[tokio::test]
async fn ops_run_in_process_and_split_answer_from_output() {
    let dir = tempfile::tempdir().expect("tmp");
    let git = Git {
        runner: Runner::new(None),
        env: Vec::new(),
        exe: PathBuf::from("/nonexistent"),
        limit: Duration::from_secs(60),
    };
    let file = dir.path().join("a.txt");
    run(
        &git,
        Op::Write {
            path: file.clone(),
            mode: 0o640,
            in_place: false,
        },
        Input::Bytes(b"hello\nworld".to_vec()),
        Output::Bytes(0),
    )
    .await
    .expect("write");
    let done = run(
        &git,
        Op::Read {
            path: file.clone(),
            max_bytes: 100,
            cut: false,
        },
        Input::None,
        Output::Bytes(100),
    )
    .await
    .expect("read");
    assert_eq!(done.answer["exists"], true);
    assert_eq!(done.answer["cut"], false);
    assert_eq!(done.bytes, b"hello\nworld");
    assert!(
        run(
            &git,
            Op::Read {
                path: file.clone(),
                max_bytes: 3,
                cut: false,
            },
            Input::None,
            Output::Bytes(100)
        )
        .await
        .is_err()
    );
    let cut = run(
        &git,
        Op::Read {
            path: file.clone(),
            max_bytes: 3,
            cut: true,
        },
        Input::None,
        Output::Bytes(100),
    )
    .await
    .expect("read");
    assert_eq!(
        (&cut.answer["cut"], &cut.answer["len"]),
        (&json!(true), &json!(11))
    );
    assert_eq!(cut.bytes, b"hel");
    let missing = run(
        &git,
        Op::Read {
            path: dir.path().join("none"),
            max_bytes: 3,
            cut: false,
        },
        Input::None,
        Output::Bytes(100),
    )
    .await
    .expect("read");
    assert_eq!(missing.answer["exists"], false);
    // In place, through no symbolic link.
    std::os::unix::fs::symlink(&file, dir.path().join("link")).expect("symlink");
    assert!(
        run(
            &git,
            Op::Write {
                path: dir.path().join("link"),
                mode: 0o600,
                in_place: true
            },
            Input::Bytes(b"x".to_vec()),
            Output::Bytes(0)
        )
        .await
        .is_err()
    );
    assert_eq!(std::fs::read(&file).expect("read"), b"hello\nworld");
}

#[test]
fn a_clear_removes_all_but_what_is_kept_and_follows_no_link() {
    let dir = tempfile::tempdir().expect("tmp");
    let ws = dir.path().join("ws");
    let outside = dir.path().join("outside");
    for d in ["ws/repo/.git", "ws/deep/home/run", "ws/deep/other", "outside"] {
        std::fs::create_dir_all(dir.path().join(d)).expect("dirs");
    }
    std::fs::write(outside.join("keep.txt"), "keep").expect("write");
    std::fs::write(ws.join("a.txt"), "a").expect("write");
    std::fs::write(ws.join("deep/home/run/token"), "t").expect("write");
    std::fs::write(ws.join("deep/other/b.txt"), "b").expect("write");
    std::os::unix::fs::symlink(&outside, ws.join("link")).expect("symlink");
    std::os::unix::fs::symlink(&outside, ws.join("repo/link")).expect("symlink");
    perform(
        &Op::Clear {
            dir: ws.clone(),
            keep: vec![ws.join("deep/home")],
        },
        &mut io::empty(),
        &mut Vec::new(),
    )
    .expect("clear");
    let mut left: Vec<String> = walk_all(&ws)
        .iter()
        .map(|p| {
            p.strip_prefix(&ws)
                .expect("inside")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    left.sort();
    assert_eq!(
        left,
        ["deep", "deep/home", "deep/home/run", "deep/home/run/token"]
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("keep.txt")).expect("kept"),
        "keep"
    );
    // An absent directory is nothing to clear.
    perform(
        &Op::Clear {
            dir: dir.path().join("none"),
            keep: vec![],
        },
        &mut io::empty(),
        &mut Vec::new(),
    )
    .expect("clear");
}

fn walk_all(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).expect("dir").flatten() {
        let p = e.path();
        out.push(p.clone());
        if std::fs::symlink_metadata(&p).expect("meta").is_dir() {
            out.extend(walk_all(&p));
        }
    }
    out
}

#[test]
fn repositories_and_sessions_are_found() {
    let dir = tempfile::tempdir().expect("tmp");
    for d in [
        "web/.git",
        "web/inner/.git",
        "tools/api/.git",
        "node_modules/x/.git",
        "home/r/.git",
    ] {
        std::fs::create_dir_all(dir.path().join(d)).expect("dirs");
    }
    let mut found = Vec::new();
    find_repos(dir.path(), "", &[dir.path().join("home")], &mut found);
    found.sort();
    assert_eq!(found, ["tools/api", "web", "web/inner"]);

    let sessions = dir.path().join("s");
    std::fs::create_dir(&sessions).expect("dir");
    std::fs::write(
        sessions.join("2026_x.jsonl"),
        "{\"type\":\"session\",\"id\":\"other\"}\n",
    )
    .expect("write");
    std::fs::write(
        sessions.join("2026_t.jsonl"),
        "{\"type\":\"session\",\"id\":\"t-1\",\"cwd\":\"/w\"}\n{}\n",
    )
    .expect("write");
    assert_eq!(find_session(&sessions, "t-1").as_deref(), Some("2026_t.jsonl"));
    assert_eq!(find_session(&sessions, "t-2"), None);
    // Claude Code's transcripts, by name, in a project directory.
    std::fs::create_dir_all(sessions.join("-workspace-repo")).expect("dir");
    std::fs::write(sessions.join("-workspace-repo/t-3.jsonl"), "{}\n").expect("write");
    assert_eq!(
        find_transcript(&sessions, "t-3").as_deref(),
        Some("-workspace-repo/t-3.jsonl")
    );
    assert_eq!(find_transcript(&sessions, "t-1"), None);
}
