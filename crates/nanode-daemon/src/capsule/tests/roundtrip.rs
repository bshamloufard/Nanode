//! What was in the workspace is there again after a restore.

use nanode_proto::capsule::RepoPart;

use super::*;

/// A repository in the states the spec lists, with a remote, beside a
/// second repository with no remote and a detached HEAD, and loose files.
fn build_main_world(world: &World) {
    world.sh(".", "git init -q --bare remote.git");
    world.sh(".", "git clone -q remote.git seed");
    world.sh(
        "seed",
        "printf 'a\\n' > a.txt; printf 'b\\n' > b.txt; printf 'c\\n' > c.txt; printf '\\001\\002\\003' > img.bin; \
         printf '#!/bin/sh\\n' > run.sh; printf 'd\\n' > d.txt; printf 'e\\n' > e.txt; printf 'f\\n' > f.txt; \
         printf '*.log\\n' > .gitignore; ln -s a.txt link; git add -A; git commit -qm base; git push -q origin main",
    );
    // By its absolute path, which is then the URL `origin` records.
    let remote = world.root.join("remote.git");
    world.sh("ws", &format!("git clone -q {} web", remote.display()));
    world.sh(
        "ws/web",
        "git checkout -q -b feature; printf 'more\\n' >> a.txt; git commit -qam 'feature work'; \
         printf 'stashed\\n' >> b.txt; git stash -q; git branch other; \
         printf 'staged\\n' >> a.txt; git add a.txt; \
         printf 'unstaged\\n' >> b.txt; \
         printf 'staged\\n' >> c.txt; git add c.txt; printf 'unstaged\\n' >> c.txt; \
         printf '\\000\\377\\001' > img.bin; \
         chmod +x run.sh; \
         rm d.txt; \
         git rm -q e.txt; \
         git mv f.txt g.txt; \
         mkdir -p new/deep; printf 'n\\n' > new/deep/x.txt; \
         printf 'log\\n' > debug.log; \
         printf 'K=1\\n' > .env; printf 'pem\\n' > key.pem; \
         head -c 1001 /dev/zero > big.bin; \
         for t in t1 t2 t3 t4; do head -c 990 /dev/zero > $t.bin; done",
    );
    world.sh("ws", "mkdir -p tools/api");
    world.sh(
        "ws/tools/api",
        "git init -q; printf 'one\\n' > m.txt; git add m.txt; git commit -qm one; \
         printf 'two\\n' >> m.txt; git commit -qam two; git checkout -q --detach HEAD~1; printf 'dirty\\n' >> m.txt",
    );
    world.sh(
        "ws",
        "printf 'plan' > plan.txt; mkdir -p notes/deep; printf 'todo' > notes/deep/todo.txt; \
         mkdir -p node_modules/x; printf 'cache' > node_modules/x/i.js",
    );
}

/// The index, HEAD, refs, stashes, and every working-tree file with its
/// mode.
type RepoBytes = (Vec<u8>, String, String, String, BTreeMap<String, (u32, Vec<u8>)>);

/// Every byte git keeps of a repository's state that the writer must not
/// change.
fn untouched(world: &World, repo: &str) -> RepoBytes {
    let dir = format!("ws/{repo}");
    let mut files = BTreeMap::new();
    walk(&world.root.join(&dir), Path::new(""), &mut files);
    (
        std::fs::read(world.root.join(&dir).join(".git/index")).unwrap_or_default(),
        world.sh(&dir, "cat .git/HEAD"),
        world.sh(&dir, "git for-each-ref --format='%(refname) %(objectname)'"),
        world.sh(&dir, "git stash list --format='%H %gs'"),
        files,
    )
}

#[tokio::test]
async fn a_workspace_round_trips_exactly() {
    let cloud = Cloud::start().await;
    let world = World::new();
    build_main_world(&world);
    let web_before = untouched(&world, "web");
    let api_before = untouched(&world, "tools/api");

    let (written, last) = world.write(Last::default(), &cloud).await;
    assert_eq!(
        written,
        Ok(Written::Committed {
            n: 1,
            uploaded: cloud.puts()
        })
    );
    let manifest = cloud.last_manifest();

    // Writing changed nothing, and left no refs behind.
    assert_eq!(untouched(&world, "web"), web_before);
    assert_eq!(untouched(&world, "tools/api"), api_before);
    assert_eq!(world.sh("ws/web", "git for-each-ref refs/nanode"), "");
    assert_eq!(world.sh("ws/tools/api", "git for-each-ref refs/nanode"), "");

    // The manifest.
    assert_eq!(manifest.last_input_seq, 12);
    assert_eq!(manifest.running_tasks.len(), 1, "the running tasks travel");
    assert_eq!(manifest.running_tasks[0].task_id, "t-abcdef");
    assert_eq!(manifest.consumed_input_seqs, [14]);
    assert_eq!(manifest.at_seq, 40);
    assert_eq!(manifest.env.installed.steps, ["echo step"]);
    assert_eq!(manifest.env.installed.apt, Vec::<String>::new());
    let paths: Vec<&str> = manifest.repos.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, ["tools/api", "web"]);
    let web = &manifest.repos[1];
    assert_eq!(web.branch.as_deref(), Some("feature"));
    assert_eq!(web.base_branch.as_deref(), Some("main"));
    assert_eq!(
        web.base_commit,
        Some(world.sh("ws/web", "git rev-parse main").trim().to_owned())
    );
    assert!(web.remote.as_deref().is_some_and(|r| r.ends_with("remote.git")));
    assert!(!web.pushed);
    let api = &manifest.repos[0];
    assert_eq!(api.branch, None);
    assert_eq!(api.remote, None);
    assert_eq!(api.base_commit, None);
    let omitted: Vec<(String, OmittedReason)> = manifest
        .omitted
        .iter()
        .map(|o| (o.path.clone(), o.reason.clone()))
        .collect();
    for (path, reason) in [
        ("web/debug.log", OmittedReason::Ignored),
        ("web/.env", OmittedReason::SecretFile),
        ("web/key.pem", OmittedReason::SecretFile),
        ("web/big.bin", OmittedReason::OverFileCap),
        ("web/t4.bin", OmittedReason::OverTotalCap),
        ("web", OmittedReason::Stash),
        ("web", OmittedReason::Branch),
        ("node_modules", OmittedReason::Cache),
    ] {
        assert!(
            omitted.contains(&(path.to_owned(), reason.clone())),
            "{path} {reason:?}: {omitted:?}"
        );
    }
    let branches: BTreeSet<_> = manifest
        .omitted
        .iter()
        .filter(|o| o.reason == OmittedReason::Branch)
        .filter_map(|o| o.detail.clone())
        .collect();
    assert_eq!(branches, BTreeSet::from(["main".to_owned(), "other".to_owned()]));
    assert_eq!(manifest.loose_files.as_ref().map(|l| l.files), Some(2));

    // Into another place.
    // The remote is reached at the same (absolute) path.
    let there = World::new();
    let restored = there.restore_from(&cloud).await.expect("restore");
    assert_eq!(restored.secret_files, ["web/.env", "web/key.pem"]);
    assert!(restored.warnings.is_empty(), "{:?}", restored.warnings);
    let left_out = [".env", "key.pem", "big.bin", "t4.bin", "debug.log"];
    assert_eq!(snap(&there, "web", &[]), snap(&world, "web", &left_out));
    assert_eq!(snap(&there, "tools/api", &[]), snap(&world, "tools/api", &[]));
    assert_eq!(
        std::fs::read_to_string(there.ws().join("notes/deep/todo.txt")).expect("loose"),
        "todo"
    );
    assert!(there.ws().join("plan.txt").is_file());
    assert!(!there.ws().join("node_modules").exists());
    assert_eq!(there.sh("ws/web", "git for-each-ref refs/nanode"), "");
    assert_eq!(there.sh("ws/web", "git stash list"), "");

    // Nothing changed: the same commits, nothing uploaded.
    let puts = cloud.puts();
    let (again, last) = world.write(last, &cloud).await;
    assert_eq!(again, Ok(Written::Skipped { n: Some(1) }));
    assert_eq!(cloud.puts(), puts);
    // One untracked file changed: only its archive goes up; the bundle is
    // reused.
    std::fs::write(world.ws().join("web/new/deep/x.txt"), "N\n").expect("write");
    let (changed, last) = world.write(last, &cloud).await;
    assert_eq!(changed, Ok(Written::Committed { n: 2, uploaded: 1 }));
    let second = cloud.last_manifest();
    assert_eq!(second.repos[1].wip_worktree_commit, web.wip_worktree_commit);
    assert_eq!(second.repos[1].bundle, web.bundle);

    // A failed upload leaves the previous capsule in force.
    cloud.store.lock().expect("lock").fail_puts = true;
    std::fs::write(world.ws().join("plan.txt"), "plan 2").expect("write");
    let (failed, kept) = world.write(last.clone(), &cloud).await;
    assert!(failed.as_ref().is_err_and(|e| e.contains("500")), "{failed:?}");
    assert_eq!(kept, last);
    assert_eq!(cloud.manifests.lock().expect("lock").len(), 2);
}

#[tokio::test]
async fn empty_repositories_conflicts_and_submodules_round_trip() {
    let cloud = Cloud::start().await;
    let world = World::new();
    world.sh("ws", "mkdir empty merge sup");
    world.sh(
        "ws/empty",
        "git init -q; printf 'a\\n' > a.txt; git add a.txt; printf 'b\\n' > b.txt",
    );
    world.sh(
        "ws/merge",
        "git init -q; printf 'base\\n' > x.txt; git add x.txt; git commit -qm base; \
         git checkout -q -b other; printf 'other\\n' > x.txt; git commit -qam other; \
         git checkout -q main; printf 'main\\n' > x.txt; git commit -qam main; \
         git merge -q other >/dev/null 2>&1 || true; test -f .git/MERGE_HEAD",
    );
    world.sh(".", "mkdir subsrc");
    world.sh(
        "subsrc",
        "git init -q; printf 's\\n' > s.txt; git add s.txt; git commit -qm s",
    );
    world.sh(
        "ws/sup",
        "git init -q; printf 'top\\n' > top.txt; git add top.txt; git commit -qm top; \
         git submodule add -q ../../subsrc lib >/dev/null; git commit -qm sub",
    );
    let merge_file = std::fs::read(world.ws().join("merge/x.txt")).expect("read");

    let (written, _) = world.write(Last::default(), &cloud).await;
    assert!(
        matches!(written, Ok(Written::Committed { n: 1, .. })),
        "{written:?}"
    );
    let manifest = cloud.last_manifest();
    let by_path: BTreeMap<&str, &RepoPart> = manifest.repos.iter().map(|r| (r.path.as_str(), r)).collect();
    assert_eq!(by_path["empty"].head_commit, None);
    assert_eq!(by_path["empty"].branch.as_deref(), Some("main"));
    assert_eq!(by_path["merge"].warnings, [RepoWarning::MergeStateDropped]);
    assert!(
        manifest
            .omitted
            .iter()
            .any(|o| o.path == "sup/lib" && o.reason == OmittedReason::Submodule),
        "{:?}",
        manifest.omitted
    );
    // A submodule's checkout is not a repository of its own in the capsule.
    let paths: Vec<&str> = manifest.repos.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, ["empty", "merge", "sup"]);
    assert!(
        !manifest
            .omitted
            .iter()
            .any(|o| o.reason == OmittedReason::NestedRepo),
        "{:?}",
        manifest.omitted
    );

    let there = World::new();
    let restored = there.restore_from(&cloud).await.expect("restore");
    assert_eq!(restored.warnings, ["merge: merge_state_dropped"]);
    assert_eq!(snap(&there, "empty", &[]), snap(&world, "empty", &[]));
    assert_eq!(
        std::fs::read(there.ws().join("merge/x.txt")).expect("read"),
        merge_file
    );
    assert!(!there.ws().join("merge/.git/MERGE_HEAD").exists());
    let sup_there = snap(&there, "sup", &[]);
    let sup_here = snap(&world, "sup", &[]);
    assert_eq!(
        (
            &sup_there.head,
            &sup_there.branch,
            &sup_there.tracked_status,
            &sup_there.diff
        ),
        (
            &sup_here.head,
            &sup_here.branch,
            &sup_here.tracked_status,
            &sup_here.diff
        )
    );
    assert_eq!(
        there.sh("ws/sup", "git ls-files -s lib"),
        world.sh("ws/sup", "git ls-files -s lib")
    );
}

#[tokio::test]
async fn a_bad_or_truncated_blob_fails_the_restore() {
    let cloud = Cloud::start().await;
    let world = World::new();
    world.sh("ws", "printf 'loose' > l.txt");
    let (written, _) = world.write(Last::default(), &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let loose = cloud.last_manifest().loose_files.expect("loose").blob;
    let key = loose.digest().as_str().to_owned();
    cloud.store.lock().expect("lock").corrupt = Some(key.clone());
    let there = World::new();
    let err = there.restore_from(&cloud).await.expect_err("bad checksum");
    assert!(err.contains("checksum"), "{err}");
    assert!(!there.ws().join("l.txt").exists());
    {
        let mut s = cloud.store.lock().expect("lock");
        s.corrupt = None;
        s.truncate = Some(key);
    }
    let there = World::new();
    let err = there.restore_from(&cloud).await.expect_err("truncated");
    assert!(err.contains("bytes"), "{err}");
}

#[tokio::test]
async fn a_restore_after_an_unfinished_one_clears_what_it_left() {
    let cloud = Cloud::start().await;
    let world = World::new();
    build_main_world(&world);
    std::fs::write(&world.ctx.notes, "notes").expect("notes");
    let (written, _) = world.write(Last::default(), &cloud).await;
    assert!(written.is_ok(), "{written:?}");

    // An earlier restore got this far, and more was written meanwhile.
    let there = World::new();
    there.restore_from(&cloud).await.expect("restore");
    std::fs::write(there.ws().join("web/stray.txt"), "stray").expect("write");
    std::fs::write(there.ctx.sessions_dir.join("other.jsonl"), "{}\n").expect("write");
    std::fs::write(&there.ctx.notes, "half written").expect("write");
    ensure_dirs(&there.ctx).expect("dirs");
    let own = there.ctx.dir().join("kept");
    std::fs::write(&own, "the daemon's own").expect("write");

    // Restoring over it as it is fails.
    let err = there.restore_from(&cloud).await.expect_err("not empty");
    assert!(err.contains("already exists"), "{err}");
    // Cleared first, it works and matches a fresh restore.
    there.restore_cleared(&cloud, true).await.expect("restore");
    let fresh = World::new();
    fresh.restore_from(&cloud).await.expect("restore");
    for repo in ["web", "tools/api"] {
        assert_eq!(snap(&there, repo, &[]), snap(&fresh, repo, &[]), "{repo}");
    }
    assert!(!there.ws().join("web/stray.txt").exists());
    assert!(!there.ctx.sessions_dir.join("other.jsonl").exists());
    assert_eq!(std::fs::read_to_string(&there.ctx.notes).expect("notes"), "notes");
    assert!(own.is_file(), "the daemon's directory is not touched");
}

#[tokio::test]
async fn a_repository_whose_remote_is_out_of_reach_comes_back_from_its_bundle() {
    let cloud = Cloud::start().await;
    let world = World::new();
    build_main_world(&world);
    // A clone of another repository, which a fresh machine cannot reach.
    world.sh(".", "git clone -q --bare seed other.git");
    let other = world.root.join("other.git").to_string_lossy().into_owned();
    world.sh("ws", &format!("git clone -q {other} fork"));
    world.sh(
        "ws/fork",
        "git checkout -q -b work; printf 'x\\n' >> a.txt; git commit -qam x; printf 'y\\n' >> b.txt",
    );

    let (written, _) = world.write(Last::default(), &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let manifest = cloud.last_manifest();
    let by_path: BTreeMap<&str, &RepoPart> = manifest.repos.iter().map(|r| (r.path.as_str(), r)).collect();
    assert!(
        by_path["web"].base_commit.is_some(),
        "the thread's own remote is a base"
    );
    let fork = by_path["fork"];
    assert_eq!(fork.remote.as_deref(), Some(other.as_str()));
    assert_eq!((&fork.base_commit, &fork.base_branch), (&None, &None));

    // The other repository is gone by the time of the restore.
    std::fs::rename(world.root.join("other.git"), world.root.join("other-gone.git")).expect("rename");
    let there = World::new();
    there.restore_from(&cloud).await.expect("restore");
    assert_eq!(snap(&there, "fork", &[]), snap(&world, "fork", &[]));
    assert_eq!(there.sh("ws/fork", "git config remote.origin.url").trim(), other);

    // The thread's own remote out of reach at capture: no base, so the
    // restore does not depend on it; its clone then fails too, and the
    // bundle is enough.
    std::fs::rename(world.root.join("remote.git"), world.root.join("remote-gone.git")).expect("rename");
    std::fs::write(world.ws().join("web/a.txt"), "changed\n").expect("write");
    let (written, _) = world.write(Last::default(), &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let manifest = cloud.last_manifest();
    let web = manifest.repos.iter().find(|r| r.path == "web").expect("web");
    assert_eq!((&web.base_commit, &web.base_branch), (&None, &None));
    let mut there = World::new();
    // The same thread, so the restore tries the clone first.
    there.ctx.thread_repo = world.ctx.thread_repo.clone();
    there.restore_from(&cloud).await.expect("restore");
    let left_out = [".env", "key.pem", "big.bin", "t4.bin", "debug.log"];
    assert_eq!(snap(&there, "web", &[]), snap(&world, "web", &left_out));
    assert_eq!(
        there.sh("ws/web", "git config remote.origin.url"),
        world.sh("ws/web", "git config remote.origin.url")
    );
}

#[tokio::test]
async fn an_edit_git_is_told_to_overlook_is_still_captured() {
    let cloud = Cloud::start().await;
    let world = World::new();
    world.sh("ws", "mkdir solo");
    world.sh(
        "ws/solo",
        "git init -q; printf 'a\\n' > a.txt; printf 'b\\n' > b.txt; git add -A; git commit -qm one; \
         git update-index --assume-unchanged a.txt; printf 'edited\\n' > a.txt; \
         printf 'b2\\n' > b.txt; git add b.txt; git update-index --assume-unchanged b.txt; \
         printf 'b3\\n' > b.txt",
    );
    assert_eq!(
        world.sh("ws/solo", "git diff --name-only"),
        "",
        "git overlooks both"
    );

    let (written, _) = world.write(Last::default(), &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let there = World::new();
    there.restore_from(&cloud).await.expect("restore");
    let read = |f: &str| std::fs::read_to_string(there.ws().join("solo").join(f)).expect("read");
    assert_eq!(read("a.txt"), "edited\n");
    assert_eq!(read("b.txt"), "b3\n");
    assert_eq!(there.sh("ws/solo", "git show :b.txt"), "b2\n");
}

#[tokio::test]
async fn an_edit_in_the_same_instant_as_the_index_is_captured() {
    let cloud = Cloud::start().await;
    let world = World::new();
    world.sh("ws", "mkdir racy");
    // The staging, the index and the next edit all carry one time, as
    // when they fall in one clock tick. With ctime not trusted, only the
    // index's own time tells git to look at the content.
    world.sh(
        "ws/racy",
        "git init -q; git config core.trustctime false; printf 'b1\\n' > b.txt; git add b.txt; \
         git commit -qm one; printf 'b2\\n' > b.txt; touch -d '2026-01-01 00:00:00' b.txt; \
         git add b.txt; touch -d '2026-01-01 00:00:00' .git/index; printf 'b3\\n' > b.txt; \
         touch -d '2026-01-01 00:00:00' b.txt",
    );
    assert_eq!(
        world.sh("ws/racy", "git diff --name-only"),
        "b.txt\n",
        "git sees it"
    );

    let (written, _) = world.write(Last::default(), &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let there = World::new();
    there.restore_from(&cloud).await.expect("restore");
    assert_eq!(
        std::fs::read_to_string(there.ws().join("racy/b.txt")).expect("read"),
        "b3\n"
    );
    assert_eq!(there.sh("ws/racy", "git show :b.txt"), "b2\n");
}

/// Git's short name of a branch is `heads/<name>` where a tag has the same
/// name: that is another branch when it is checked out again.
#[tokio::test]
async fn a_branch_named_as_a_tag_comes_back_under_its_own_name() {
    let world = World::new();
    let cloud = Cloud::start().await;
    world.sh(".", "git init -q --bare remote.git; git clone -q remote.git seed");
    world.sh(
        "seed",
        "echo a > a.txt; git add a.txt; git commit -qm base; git push -q origin main",
    );
    let remote = world.root.join("remote.git");
    world.sh("ws", &format!("git clone -q {} web", remote.display()));
    world.sh(
        "ws/web",
        "git checkout -q -b v1; git push -q origin v1; git tag v1",
    );

    let (written, _) = world.write(Last::default(), &cloud).await;
    written.expect("written");
    let repo = &cloud.last_manifest().repos[0];
    assert_eq!(repo.branch.as_deref(), Some("v1"));
    assert!(repo.pushed, "the remote has the branch's commit");

    let there = World::new();
    there.restore_from(&cloud).await.expect("restored");
    assert_eq!(
        there.sh("ws/web", "git symbolic-ref HEAD").trim(),
        "refs/heads/v1"
    );
}
