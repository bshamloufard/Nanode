//! What a capsule cannot carry is listed in it, and never stops the rest.

use nanode_proto::capsule::Omitted;

use super::*;

#[tokio::test]
async fn repositories_inside_repositories_are_captured_or_listed() {
    let cloud = Cloud::start().await;
    let world = World::new();
    world.sh("ws", "mkdir top");
    world.sh(
        "ws/top",
        "git init -q; printf 'a\\n' > a.txt; printf 'vendor/\\n' > .gitignore; mkdir tr; \
         printf 't\\n' > tr/t.txt; git add -A; git commit -qm top; printf 'more\\n' >> a.txt",
    );
    // A sub-project: its own commits, staged and unstaged work, an
    // untracked file.
    world.sh(
        "ws/top",
        "mkdir inner; cd inner; git init -q; printf 'x\\n' > x.txt; git add x.txt; git commit -qm x; \
         printf 'staged\\n' >> x.txt; git add x.txt; printf 'unstaged\\n' >> x.txt; printf 'u\\n' > u.txt",
    );
    // A cloned dependency in a directory the outer one ignores.
    world.sh(
        "ws/top",
        "mkdir -p vendor/lib; cd vendor/lib; git init -q; printf 'y\\n' > y.txt; git add y.txt; \
         git commit -qm y; printf 'local\\n' >> y.txt",
    );
    // The outer one tracks files in this one: git itself mixes the two.
    world.sh("ws/top/tr", "git init -q; printf 'u\\n' > u.txt");
    // In a cache directory, never searched, and not ignored.
    world.sh(
        "ws/top",
        "mkdir -p node_modules/dep; cd node_modules/dep; git init -q; printf 'd\\n' > d.js; \
         git add d.js; git commit -qm d",
    );

    let (written, _) = world.write(Last::default(), &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let manifest = cloud.last_manifest();
    let paths: Vec<&str> = manifest.repos.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, ["top", "top/inner", "top/vendor/lib"]);
    let nested: BTreeSet<&str> = manifest
        .omitted
        .iter()
        .filter(|o| o.reason == OmittedReason::NestedRepo)
        .map(|o| o.path.as_str())
        .collect();
    assert_eq!(
        nested,
        BTreeSet::from(["top/tr", "top/node_modules/dep"]),
        "{:?}",
        manifest.omitted
    );
    // The outer repository's untracked files hold nothing of the inner ones.
    let top_untracked = manifest.repos[0].untracked.as_ref().expect("untracked");
    assert_eq!(top_untracked.files, 1, "tr/u.txt only");

    let there = World::new();
    there.restore_from(&cloud).await.expect("restore");
    for repo in ["top/inner", "top/vendor/lib"] {
        assert_eq!(snap(&there, repo, &[]), snap(&world, repo, &[]), "{repo}");
    }
    let (a, b) = (snap(&there, "top", &[]), snap(&world, "top", &[]));
    assert_eq!(
        (&a.head, &a.branch, &a.diff, &a.cached),
        (&b.head, &b.branch, &b.diff, &b.cached)
    );
    assert_eq!(
        std::fs::read_to_string(there.ws().join("top/tr/u.txt")).expect("read"),
        "u\n"
    );
    assert!(!there.ws().join("top/node_modules").exists());
}

#[tokio::test]
async fn what_would_pass_a_cap_is_left_out_and_listed() {
    let cloud = Cloud::start().await;
    let mut world = World::new();
    world.ctx.blob_cap = 256 * 1024;
    world.ctx.capsule_cap = 260 * 1024;
    // Content that does not compress, so each bundle is about its size.
    for (repo, kib) in [("big", 400), ("mid", 150), ("lil", 120)] {
        world.sh("ws", &format!("mkdir {repo}"));
        world.sh(
            &format!("ws/{repo}"),
            &format!("git init -q; head -c {kib}K /dev/urandom > data.bin; git add -A; git commit -qm data"),
        );
    }
    // More ignored files than a manifest lists.
    world.sh(
        "ws/lil",
        "printf '*.log\\n' > .gitignore; for i in $(seq 1200); do : > f$i.log; done",
    );
    // A repository git cannot read.
    world.sh(
        "ws",
        "mkdir broken; cd broken; git init -q; printf 'x\\n' > x; git add x; git commit -qm x; \
         printf 'not an index' > .git/index",
    );
    // A session log over the blob cap.
    let name = format!("2026-12-03_{THREAD}.jsonl");
    let mut log = format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{THREAD}\",\"cwd\":\"/old\"}}\n");
    for i in 0..20_000 {
        log.push_str(&format!("{{\"type\":\"message\",\"n\":{i}}}\n"));
    }
    assert!(log.len() > 300 * 1024);
    std::fs::write(world.ctx.sessions_dir.join(&name), &log).expect("write");

    let (written, _) = world.write(Last::default(), &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let manifest = cloud.last_manifest();
    let paths: Vec<&str> = manifest.repos.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, ["lil"]);
    assert!(manifest.total_bytes <= world.ctx.capsule_cap);
    let not_captured: BTreeMap<&str, &Omitted> = manifest
        .omitted
        .iter()
        .filter(|o| o.reason == OmittedReason::NotCaptured)
        .map(|o| (o.path.as_str(), o))
        .collect();
    assert_eq!(
        not_captured.keys().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from(["big", "broken", "mid", name.as_str()]),
        "{:?}",
        manifest.omitted
    );
    assert!(
        not_captured["big"]
            .detail
            .as_deref()
            .unwrap_or("")
            .contains("blob cap")
    );
    assert!(
        not_captured["mid"]
            .detail
            .as_deref()
            .unwrap_or("")
            .contains("capsule")
    );
    assert_eq!(not_captured[name.as_str()].bytes, Some(log.len() as u64));
    let last = manifest.omitted.last().expect("omitted");
    assert_eq!(last.reason, OmittedReason::NotListed);
    assert!(manifest.omitted.len() <= 1001);
    let listed = manifest.omitted.len() - 1;
    let rest: usize = last
        .detail
        .as_deref()
        .and_then(|d| d.split(' ').next())
        .and_then(|n| n.parse().ok())
        .expect("a count");
    assert!(listed + rest >= 1200, "{listed} + {rest}");

    let there = World::new();
    let restored = there.restore_from(&cloud).await.expect("restore");
    for repo in ["big", "mid", "broken"] {
        assert!(
            restored
                .warnings
                .iter()
                .any(|w| w.starts_with(&format!("{repo}: not in the capsule"))),
            "{:?}",
            restored.warnings
        );
    }
    let session = std::fs::read_to_string(there.ctx.sessions_dir.join(&name)).expect("session");
    assert!(session.len() < 256 * 1024 && session.ends_with('\n'));
    assert_eq!(session.lines().nth(1), Some("{\"type\":\"message\",\"n\":0}"));
}

#[tokio::test]
async fn a_file_whose_name_is_not_utf8_is_listed() {
    let cloud = Cloud::start().await;
    let world = World::new();
    world.sh(
        "ws",
        "mkdir r; cd r; git init -q; : > ok.txt; : > $'bad\\xffin-repo'",
    );
    world.sh("ws", ": > $'bad\\xffloose'; : > fine.txt");
    let (written, _) = world.write(Last::default(), &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let manifest = cloud.last_manifest();
    let listed: BTreeSet<&str> = manifest
        .omitted
        .iter()
        .filter(|o| o.reason == OmittedReason::NotCaptured)
        .map(|o| o.path.as_str())
        .collect();
    assert_eq!(
        listed,
        BTreeSet::from(["r/bad\u{fffd}in-repo", "bad\u{fffd}loose"]),
        "{:?}",
        manifest.omitted
    );
    assert_eq!(manifest.repos[0].untracked.as_ref().map(|u| u.files), Some(1));
    assert_eq!(manifest.loose_files.as_ref().map(|l| l.files), Some(1));
}

/// The entry of `omitted` for something left out whole at `path`.
fn left_out<'a>(manifest: &'a Manifest, path: &str) -> &'a Omitted {
    manifest
        .omitted
        .iter()
        .find(|o| o.path == path && o.reason == OmittedReason::NotCaptured)
        .unwrap_or_else(|| panic!("{path} is not listed: {:?}", manifest.omitted))
}

/// Two repositories with a commit each: `good` and `stuck`.
fn build_a_good_and_a_stuck_repository(world: &World) {
    world.sh(
        "ws",
        "for r in good stuck; do mkdir $r; (cd $r; git init -q; echo a > a.txt; git add -A; git commit -qm a); done",
    );
}

#[tokio::test]
async fn a_clean_filter_that_never_ends_costs_its_repository_and_not_the_capsule() {
    let cloud = Cloud::start().await;
    let mut world = World::new();
    world.ctx.git.limit = Duration::from_secs(3);
    build_a_good_and_a_stuck_repository(&world);
    world.sh(
        "ws/stuck",
        "git config filter.hang.clean 'sleep 4170101'; echo '*.txt filter=hang' > .gitattributes; echo b >> a.txt",
    );

    let write = tokio::time::timeout(Duration::from_secs(30), world.write(Last::default(), &cloud));
    let (written, _) = write.await.expect("the write ends");

    assert!(written.is_ok(), "{written:?}");
    let manifest = cloud.last_manifest();
    let paths: Vec<&str> = manifest.repos.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, ["good"]);
    let detail = left_out(&manifest, "stuck").detail.clone().unwrap_or_default();
    assert!(detail.contains("longer than"), "{detail}");
    // The filter went with the git that started it.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while runs("4170101") {
        assert!(
            std::time::Instant::now() < deadline,
            "the filter outlived its git"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Whether a process runs with `argument` in its command line. A process
/// that was killed and not yet reaped has none.
fn runs(argument: &str) -> bool {
    let processes = std::fs::read_dir("/proc").expect("/proc").flatten();
    processes
        .filter_map(|entry| std::fs::read(entry.path().join("cmdline")).ok())
        .any(|line| String::from_utf8_lossy(&line).contains(argument))
}

#[tokio::test]
async fn an_index_that_is_a_pipe_costs_its_repository_and_not_the_capsule() {
    let cloud = Cloud::start().await;
    let world = World::new();
    build_a_good_and_a_stuck_repository(&world);
    world.sh("ws/stuck", "rm .git/index; mkfifo .git/index");

    let write = tokio::time::timeout(Duration::from_secs(30), world.write(Last::default(), &cloud));
    let ended = write.await;
    // Lets a reader still blocked on the pipe go, so that a failure here
    // does not also hang the test's runtime.
    let _ = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(nix::fcntl::OFlag::O_NONBLOCK.bits())
        .open(world.ws().join("stuck/.git/index"));
    let (written, _) = ended.expect("the write ends");

    assert!(written.is_ok(), "{written:?}");
    let manifest = cloud.last_manifest();
    let paths: Vec<&str> = manifest.repos.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, ["good"]);
    left_out(&manifest, "stuck");
}

/// A bundle is kept for the next capsule to reuse. One that no capsule
/// names would stay on the disk for good.
#[tokio::test]
async fn a_write_that_fails_keeps_no_bundle_of_its_own() {
    let world = World::new();
    let cloud = Cloud::start().await;
    world.sh(
        "ws",
        "git init -q web; cd web; echo a > a.txt; git add a.txt; git commit -qm one",
    );
    // The session log is a link, which is never followed.
    world.sh(
        "home/pi-sessions",
        &format!("echo '{{}}' > ../elsewhere; ln -s ../elsewhere {THREAD}.jsonl"),
    );
    let (written, _) = world.write(Last::default(), &cloud).await;
    let e = written.expect_err("no session, no capsule");
    assert!(e.contains("the session"), "{e}");
    let kept = std::fs::read_dir(world.ctx.keep_dir()).expect("keep").count();
    assert_eq!(kept, 0, "bundles left behind");
}
