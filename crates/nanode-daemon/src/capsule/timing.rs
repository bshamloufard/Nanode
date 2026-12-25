//! How long a capsule takes: of a workspace nothing changed in, of one
//! where a few files changed, and its restore; and how long the git commands
//! of one repository take. An ignored test that prints its numbers:
//!
//! `cargo test --release -p nanode-daemon capsule::timing -- --ignored --nocapture`
//!
//! Git, the archives and the transfers are real. What a sandbox waits for
//! elsewhere is stood in for by a fixed wait, so that runs compare: the
//! remote's first answer, the object store's, and the package listings.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use super::tests::{Cloud, World};
use super::{Last, capture};

/// How long the git remote takes to answer.
const REMOTE_WAIT: &str = "0.3";

/// How long the object store takes to answer.
const STORE_WAIT: Duration = Duration::from_millis(50);

/// How long each package listing takes, about what it does in a sandbox.
const LISTINGS: [(&str, &str); 3] = [("dpkg-query", "0.05"), ("npm", "0.4"), ("python3", "0.6")];

/// Each kind is timed this many times; the median is printed.
const ROUNDS: usize = 5;

fn script(path: &Path, text: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{text}\n")).expect("script");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("mode");
}

/// A thread's workspace: a clone of 2,000 files with work in it, 40 MB of
/// untracked files that do not compress, and a session of 20 MB.
pub fn workspace() -> World {
    let mut world = World::new();
    world.ctx.file_cap = super::DEFAULT_FILE_CAP;
    world.ctx.total_cap = super::DEFAULT_TOTAL_CAP;

    let bin = world.root.join("bin");
    std::fs::create_dir(&bin).expect("bin");
    for (name, wait) in LISTINGS {
        script(&bin.join(name), &format!("sleep {wait}; echo something"));
    }
    for list in ["apt.txt", "npm-global.txt", "pip.txt"] {
        std::fs::write(world.root.join("base").join(list), "something\n").expect("base list");
    }
    script(
        &bin.join("slow-upload-pack"),
        &format!("sleep {REMOTE_WAIT}; exec git-upload-pack \"$@\""),
    );
    let path = world.ctx.git.env.iter_mut().find(|(name, _)| name == "PATH");
    let (_, path) = path.expect("PATH");
    *path = format!("{}:{path}", bin.display());

    world.sh(".", "git init -q --bare remote.git; git clone -q remote.git seed");
    world.sh(
        "seed",
        "for i in $(seq 2000); do mkdir -p d$((i % 50)); seq $i $((i + 400)) > d$((i % 50))/f$i.txt; done; \
         git add -A; git commit -qm base; git push -q origin main",
    );
    let remote = world.root.join("remote.git");
    world.sh("ws", &format!("git clone -q {} web", remote.display()));
    world.sh(
        "ws/web",
        &format!(
            "git config remote.origin.uploadpack {}/slow-upload-pack; \
             git checkout -q -b feature; echo more >> d1/f1.txt; git commit -qam work; echo wip >> d2/f2.txt; \
             for i in $(seq 10); do head -c 4000000 /dev/urandom > data$i.bin; done",
            bin.display()
        ),
    );
    let mut session = format!(
        "{{\"type\":\"session\",\"version\":3,\"id\":\"{}\",\"cwd\":\"/w\"}}\n",
        world.ctx.thread_id
    );
    while session.len() < 20_000_000 {
        session.push_str(&format!(
            "{{\"type\":\"message\",\"n\":{},\"text\":\"some words of a thread\"}}\n",
            session.len()
        ));
    }
    let name = format!("2026-01-01_{}.jsonl", world.ctx.thread_id);
    std::fs::write(world.ctx.sessions_dir.join(name), session).expect("session");
    world
}

fn median(mut times: Vec<Duration>) -> f64 {
    times.sort_unstable();
    times[times.len() / 2].as_secs_f64() * 1e3
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "prints timings; run it by name, in release"]
async fn a_capsule_unchanged_changed_and_restored() {
    let world = workspace();
    let cloud = Cloud::start().await;
    cloud.store.lock().expect("lock").wait = STORE_WAIT;

    let started = Instant::now();
    let (written, mut last) = world.write(Last::default(), &cloud).await;
    written.expect("the first capsule");
    println!(
        "capsule: the first takes {:.0} ms",
        started.elapsed().as_secs_f64() * 1e3
    );

    let mut unchanged = Vec::new();
    for _ in 0..ROUNDS {
        let started = Instant::now();
        let (written, now) = world.write(last, &cloud).await;
        unchanged.push(started.elapsed());
        assert!(
            matches!(written, Ok(super::Written::Skipped { .. })),
            "{written:?}"
        );
        last = now;
    }
    println!("capsule: unchanged takes {:.0} ms", median(unchanged));

    // What of that is the repository's: its git commands, with no remote to
    // wait for.
    let mut captured = Vec::new();
    for _ in 0..ROUNDS {
        let started = Instant::now();
        let web = capture::capture(&world.ctx.git, &world.ctx.workspace, "web", None, None).await;
        captured.push(started.elapsed());
        web.expect("captured");
    }
    println!(
        "capsule: one repository's commands take {:.0} ms",
        median(captured)
    );

    let mut changed = Vec::new();
    for round in 0..ROUNDS {
        world.sh(
            "ws/web",
            &format!("echo {round} >> d3/f3.txt; head -c 1000000 /dev/urandom > new{round}.bin; echo {round} > ../loose.txt"),
        );
        let started = Instant::now();
        let (written, now) = world.write(last, &cloud).await;
        changed.push(started.elapsed());
        written.expect("a capsule");
        last = now;
    }
    println!("capsule: changed takes {:.0} ms", median(changed));

    // The remote answers late to a restore's clone as well, for which git has
    // no setting.
    let late =
        format!("case \" $* \" in *\" clone \"*) sleep {REMOTE_WAIT};; esac\nexec /usr/bin/git \"$@\"");
    script(&world.root.join("bin/git"), &late);
    let mut restored = Vec::new();
    for _ in 0..ROUNDS {
        world.sh(".", "rm -rf ws; mkdir ws; rm -f home/pi-sessions/*");
        let started = Instant::now();
        world.restore_from(&cloud).await.expect("restored");
        restored.push(started.elapsed());
    }
    println!("capsule: restored in {:.0} ms", median(restored));
}
