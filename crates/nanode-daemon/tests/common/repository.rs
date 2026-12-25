//! The repository a thread works on.

use std::path::Path;

/// A bare repository `<root>/<owner>/<name>.git` with one commit on `main`
/// holding `README.md`.
pub fn make_repo(root: &Path, owner: &str, name: &str) {
    let bare = root.join(owner).join(format!("{name}.git"));
    let work = root.join(format!("{owner}-{name}-work"));
    std::fs::create_dir_all(&work).expect("work dir");
    let run = |dir: &Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@nanode.test")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@nanode.test")
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&work, &["init", "--quiet", "--initial-branch=main"]);
    std::fs::write(work.join("README.md"), "hello from the test repository\n").expect("readme");
    run(&work, &["add", "README.md"]);
    run(&work, &["commit", "--quiet", "-m", "first"]);
    std::fs::create_dir_all(root.join(owner)).expect("owner dir");
    run(
        root,
        &[
            "clone",
            "--quiet",
            "--bare",
            work.to_str().expect("utf-8"),
            bare.to_str().expect("utf-8"),
        ],
    );
}
