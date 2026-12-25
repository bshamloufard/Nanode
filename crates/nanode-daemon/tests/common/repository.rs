//! The repository a thread works on, and `git` to look into it.

use std::path::Path;
use std::process::Output;

/// Runs `git <args>` in `dir` as the test process, with no configuration but
/// the repository's own and a made-up author.
pub fn git_output(dir: &Path, args: &[&str]) -> Output {
    std::process::Command::new("git")
        .args(["-c", "safe.directory=*"])
        .args(["-c", "user.name=t", "-c", "user.email=t@nanode.test"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git")
}

/// [`git_output`] of a command that must succeed: what it printed.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_output(dir, args);
    assert!(
        out.status.success(),
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A bare repository `<root>/<owner>/<name>.git` with one commit on `main`
/// holding `README.md`.
pub fn make_repo(root: &Path, owner: &str, name: &str) {
    let bare = root.join(owner).join(format!("{name}.git"));
    let work = root.join(format!("{owner}-{name}-work"));
    std::fs::create_dir_all(&work).expect("work dir");
    git(&work, &["init", "--quiet", "--initial-branch=main"]);
    std::fs::write(work.join("README.md"), "hello from the test repository\n").expect("readme");
    git(&work, &["add", "README.md"]);
    git(&work, &["commit", "--quiet", "-m", "first"]);
    std::fs::create_dir_all(root.join(owner)).expect("owner dir");
    git(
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
