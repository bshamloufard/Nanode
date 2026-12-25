//! How long a capsule takes: of a workspace nothing changed in, of one
//! where a few files changed, and its restore; and how long the git commands
//! of one repository take; and what a turn costs by the length of the
//! session log. Ignored tests that print their numbers:
//!
//! `cargo test --release -p nanode-daemon capsule::timing -- --ignored --nocapture --test-threads 1`
//!
//! Git, the archives and the transfers are real. What a sandbox waits for
//! elsewhere is stood in for by a fixed wait, so that runs compare: the
//! remote's first answer, the object store's, and the package listings.

use std::num::NonZeroUsize;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use nanode_proto::capsule::DEFAULT_SESSION_SEGMENT_BYTES;

use super::agentop::{Input, Op, Output};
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

const MIB: usize = 1024 * 1024;

/// The lengths of session log timed, at the start: each round adds a
/// [`TURN`]. A thread whose agent takes screenshots reaches tens of MiB.
const SESSION_SIZES: [usize; 4] = [MIB, 5 * MIB, 20 * MIB, 60 * MIB];

/// What one turn adds to a session log: a modest one, with a few files read
/// and some screenshots.
const TURN: usize = MIB / 2;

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

/// Session log lines like a harness's: half of the bytes are screenshots in
/// base64, each there twice, as Claude Code writes them, and half are code
/// and what tools printed. They compress about four to one, as real ones do.
struct Lines {
    seed: u64,
    code: Vec<&'static str>,
}

impl Lines {
    fn new() -> Self {
        let code = [
            include_str!("build.rs"),
            include_str!("capture.rs"),
            include_str!("../redact.rs"),
        ];
        Self {
            seed: 0x9e37_79b9_7f4a_7c15,
            code: code.iter().flat_map(|file| file.lines()).collect(),
        }
    }

    /// Xorshift: the same log every run.
    fn random(&mut self) -> usize {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 8) as usize
    }

    fn image(&mut self) -> String {
        const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        (0..60_000)
            .map(|_| char::from(DIGITS[self.random() % 64]))
            .collect()
    }

    fn output(&mut self) -> String {
        let from = self.random() % (self.code.len() - 40);
        let lines: Vec<String> = self.code[from..from + 40]
            .iter()
            .map(|line| format!("{:6}\t{line}", self.seed % 1000))
            .collect();
        lines.join("\n")
    }

    /// Appends lines to `log` until it is `len` long or a little more.
    fn grow(&mut self, log: &mut String, len: usize) {
        let mut images = 0;
        let mut text = 0;
        while log.len() < len {
            let before = log.len();
            let id = self.random();
            if images <= text {
                let image = self.image();
                let line =
                    serde_json::json!({"type": "message", "id": id, "content": image, "result": image});
                log.push_str(&format!("{line}\n"));
                images += log.len() - before;
            } else {
                let line = serde_json::json!({"type": "message", "id": id, "content": self.output()});
                log.push_str(&format!("{line}\n"));
                text += log.len() - before;
            }
        }
    }
}

/// A turn's cost by the length of the log: the read; the scan for secrets
/// with a hash of the result, which every write does to all of it; and a whole
/// write of a workspace with nothing else in it, with what it uploads. Each is
/// timed with the log in one blob and in segments.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "prints timings; run it by name, in release"]
async fn a_turn_by_the_length_of_the_session() {
    let mut world = World::new();
    let bin = world.root.join("bin");
    std::fs::create_dir(&bin).expect("bin");
    for (name, _) in LISTINGS {
        script(&bin.join(name), "exit 1");
    }
    let path = world.ctx.git.env.iter_mut().find(|(name, _)| name == "PATH");
    let (_, path) = path.expect("PATH");
    *path = format!("{}:{path}", bin.display());
    let secrets: Vec<(String, String)> = (0..10)
        .map(|i| (format!("S{i}"), format!("nanode-dummy-{i}-value-of-a-secret")))
        .collect();
    let named = secrets
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()));
    world.ctx.redactor.add_secrets(named);

    println!("session   stored in   read ms   scan ms   write ms   uploaded KiB (median, most)");
    let segment = usize::try_from(DEFAULT_SESSION_SEGMENT_BYTES).expect("a length");
    for size in std::iter::once(0).chain(SESSION_SIZES) {
        for (stored_in, segment) in [("one blob", None), ("segments", NonZeroUsize::new(segment))] {
            world.ctx.session_segment = segment;
            let [read, scan, write, uploaded, most] = turns(&world, size).await;
            println!(
                "{:>3} MiB   {stored_in}   {read:>7.1}   {scan:>7.1}   {write:>8.1}   {uploaded:>12.0} {most:>7.0}",
                size / MIB,
            );
        }
    }
}

/// [`ROUNDS`] turns of a session that is `size` long: the medians of the read,
/// the scan and the write in milliseconds and of the upload in KiB, and the
/// largest upload.
async fn turns(world: &World, size: usize) -> [f64; 5] {
    let thread = world.ctx.thread_id;
    let file = world.ctx.sessions_dir.join(format!("2026-01-01_{thread}.jsonl"));
    let cloud = Cloud::start().await;
    cloud.store.lock().expect("lock").wait = STORE_WAIT;
    let mut lines = Lines::new();
    let mut log = format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{thread}\",\"cwd\":\"/w\"}}\n");
    lines.grow(&mut log, size);
    std::fs::write(&file, &log).expect("session");
    let (written, mut last) = world.write(Last::default(), &cloud).await;
    written.expect("the first capsule");

    let (mut reads, mut scans, mut writes) = (Vec::new(), Vec::new(), Vec::new());
    let mut uploads = Vec::new();
    for round in 0..ROUNDS {
        let longer = if size == 0 { 0 } else { log.len() + TURN };
        lines.grow(&mut log, longer);
        log.push_str(&format!("{{\"round\":{round}}}\n"));
        std::fs::write(&file, &log).expect("session");

        let started = Instant::now();
        let find = Op::ReadSession {
            dir: world.ctx.sessions_dir.clone(),
            id: thread.to_string(),
            max_bytes: u64::MAX - 1,
        };
        let all = Output::Bytes(u64::MAX - 1);
        let read = world.ctx.git.op(find, Input::None, all).await;
        let read = read.expect("read").bytes;
        reads.push(started.elapsed());

        let started = Instant::now();
        let text = world.ctx.redactor.text(&String::from_utf8_lossy(&read));
        std::hint::black_box(<sha2::Sha256 as sha2::Digest>::digest(text.as_bytes()));
        scans.push(started.elapsed());

        let stored = cloud.stored_bytes();
        let started = Instant::now();
        let (written, now) = world.write(last, &cloud).await;
        writes.push(started.elapsed());
        written.expect("a capsule");
        uploads.push((cloud.stored_bytes() - stored) as f64 / 1024.0);
        last = now;
    }
    uploads.sort_unstable_by(f64::total_cmp);
    let (uploaded, most) = (uploads[ROUNDS / 2], uploads[ROUNDS - 1]);
    [median(reads), median(scans), median(writes), uploaded, most]
}
