//! Round trips with real git, an in-test object server and an in-test
//! control plane answering `capsule.begin` and `capsule.commit`.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use nanode_proto::Secret;
use nanode_proto::capsule::{Manifest, OmittedReason, RepoWarning};
use nanode_proto::daemon::{CapsuleBeginResult, DaemonCall, MissingBlob};
use serde_json::json;

use super::*;
use crate::users::Runner;

#[derive(Default)]
pub(super) struct Store {
    blobs: BTreeMap<String, Vec<u8>>,
    puts: Vec<String>,
    fail_puts: bool,
    /// Served with a byte changed.
    corrupt: Option<String>,
    /// Served cut in half.
    truncate: Option<String>,
    /// Waited before each answer.
    pub(super) wait: Duration,
}

pub(super) type Shared = Arc<Mutex<Store>>;

async fn put_blob(State(s): State<Shared>, UrlPath(key): UrlPath<String>, body: Bytes) -> StatusCode {
    let wait = s.lock().expect("lock").wait;
    tokio::time::sleep(wait).await;
    let mut s = s.lock().expect("lock");
    if s.fail_puts {
        return StatusCode::INTERNAL_SERVER_ERROR;
    }
    s.puts.push(key.clone());
    s.blobs.insert(key, body.to_vec());
    StatusCode::OK
}

async fn get_blob(State(s): State<Shared>, UrlPath(key): UrlPath<String>) -> Result<Vec<u8>, StatusCode> {
    let wait = s.lock().expect("lock").wait;
    tokio::time::sleep(wait).await;
    let s = s.lock().expect("lock");
    let mut bytes = s.blobs.get(&key).cloned().ok_or(StatusCode::NOT_FOUND)?;
    if s.corrupt.as_deref() == Some(key.as_str()) {
        bytes[0] ^= 0xff;
    }
    if s.truncate.as_deref() == Some(key.as_str()) {
        bytes.truncate(bytes.len() / 2);
    }
    Ok(bytes)
}

/// The object server and a control plane that hands out its URLs.
pub(super) struct Cloud {
    pub(super) store: Shared,
    addr: SocketAddr,
    manifests: Arc<Mutex<Vec<Manifest>>>,
    caller: Caller,
}

impl Cloud {
    pub(super) async fn start() -> Self {
        let store: Shared = Arc::default();
        let app = axum::Router::new()
            .route("/blob/{key}", axum::routing::put(put_blob).get(get_blob))
            .layer(axum::extract::DefaultBodyLimit::disable())
            .with_state(store.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let manifests: Arc<Mutex<Vec<Manifest>>> = Arc::default();
        let (tx, mut rx) =
            mpsc::unbounded_channel::<(DaemonCall, oneshot::Sender<Result<serde_json::Value, ErrorInfo>>)>();
        let (s, m) = (store.clone(), manifests.clone());
        tokio::spawn(async move {
            while let Some((call, reply)) = rx.recv().await {
                let answer = match call {
                    DaemonCall::CapsuleBegin(begin) => {
                        let s = s.lock().expect("lock");
                        let missing: Vec<MissingBlob> = begin
                            .blobs
                            .into_iter()
                            .filter(|b| !s.blobs.contains_key(b.sha256.as_str()))
                            .map(|b| MissingBlob {
                                put_url: Secret::new(format!("http://{addr}/blob/{}?sig=cap-1", b.sha256)),
                                sha256: b.sha256,
                            })
                            .collect();
                        Ok(serde_json::to_value(CapsuleBeginResult { missing }).expect("json"))
                    }
                    DaemonCall::CapsuleCommit(commit) => {
                        let s = s.lock().expect("lock");
                        let lacking = commit
                            .manifest
                            .blob_refs()
                            .into_iter()
                            .any(|b| !s.blobs.contains_key(b.digest().as_str()));
                        if lacking {
                            Err(ErrorInfo::new("blob_missing", "a blob is missing"))
                        } else {
                            let mut m = m.lock().expect("lock");
                            let mut manifest = commit.manifest;
                            manifest.n = Some(m.len() as i64 + 1);
                            m.push(manifest);
                            Ok(json!({"capsule_n": m.len()}))
                        }
                    }
                    other => Err(ErrorInfo::new("unknown_method", other.tag())),
                };
                let _ = reply.send(answer);
            }
        });
        Self {
            store,
            addr,
            manifests,
            caller: Caller { tx },
        }
    }

    fn urls(&self) -> BTreeMap<BlobRef, Secret> {
        let s = self.store.lock().expect("lock");
        s.blobs
            .keys()
            .map(|k| {
                (
                    BlobRef::parse(&format!("sha256:{k}")).expect("ref"),
                    Secret::new(format!("http://{}/blob/{k}?sig=get-1", self.addr)),
                )
            })
            .collect()
    }

    fn last_manifest(&self) -> Manifest {
        self.manifests
            .lock()
            .expect("lock")
            .last()
            .cloned()
            .expect("a manifest")
    }

    fn puts(&self) -> usize {
        self.store.lock().expect("lock").puts.len()
    }
}

/// A workspace, a daemon home and an agent git environment, all under one
/// temporary directory.
pub(super) struct World {
    _tmp: tempfile::TempDir,
    pub(super) root: PathBuf,
    pub(super) ctx: Ctx,
}

const THREAD: &str = "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01";

impl World {
    pub(super) fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = std::fs::canonicalize(tmp.path()).expect("canonical");
        for d in ["ws", "home/pi-sessions", "agent-home", "base"] {
            std::fs::create_dir_all(root.join(d)).expect("dirs");
        }
        std::fs::write(root.join("home/notes.md"), "").expect("notes");
        std::fs::write(
            root.join("gitconfig"),
            "[user]\n\tname = t\n\temail = t@t\n[init]\n\tdefaultBranch = main\n[protocol \"file\"]\n\tallow = always\n",
        )
        .expect("gitconfig");
        let env = vec![
            ("PATH".to_owned(), "/usr/local/bin:/usr/bin:/bin".to_owned()),
            (
                "HOME".to_owned(),
                root.join("agent-home").to_string_lossy().into_owned(),
            ),
            ("LANG".to_owned(), "C.UTF-8".to_owned()),
            (
                "GIT_CONFIG_GLOBAL".to_owned(),
                root.join("gitconfig").to_string_lossy().into_owned(),
            ),
            ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
        ];
        let ctx = Ctx {
            home: root.join("home"),
            workspace: root.join("ws"),
            sessions_dir: root.join("home/pi-sessions"),
            harness: nanode_proto::Harness::Pi,
            notes: root.join("home/notes.md"),
            git: git::Git {
                runner: Runner::new(None),
                env,
                exe: PathBuf::from("/nonexistent/nanoded"),
                limit: git::COMMAND_LIMIT,
            },
            thread_id: THREAD.parse().expect("uuid"),
            harness_version: "1.7.0".into(),
            redactor: Redactor::default(),
            file_cap: 1000,
            total_cap: 3000,
            blob_cap: super::DEFAULT_BLOB_CAP,
            capsule_cap: super::DEFAULT_CAPSULE_CAP,
            // `web`, cloned from `remote.git` (an absolute path), stands
            // for the thread's own repository.
            thread_repo: Some(ThreadRepo {
                path: "web".into(),
                base_branch: Some("main".into()),
                remote: root.join("remote.git").to_string_lossy().into_owned(),
            }),
            base_dir: root.join("base"),
        };
        Self { _tmp: tmp, root, ctx }
    }

    fn ws(&self) -> PathBuf {
        self.ctx.workspace.clone()
    }

    /// Runs a shell command in `dir` (relative to the root) with the git
    /// environment; its stdout.
    pub(super) fn sh(&self, dir: &str, cmd: &str) -> String {
        let out = std::process::Command::new("bash")
            .arg("-c")
            .arg(cmd)
            .current_dir(self.root.join(dir))
            .env_clear()
            .envs(self.ctx.git.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .output()
            .expect("bash");
        assert!(
            out.status.success(),
            "{cmd}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    pub(super) async fn write(&self, last: Last, cloud: &Cloud) -> (Result<Written, String>, Last) {
        self.write_as(last, cloud, false).await
    }

    async fn write_as(&self, last: Last, cloud: &Cloud, repair: bool) -> (Result<Written, String>, Last) {
        let marks = Marks {
            at_seq: 40,
            last_input_seq: 12,
            consumed_input_seqs: vec![14],
            steps: vec!["echo step".into()],
            running_tasks: vec![nanode_proto::capsule::RunningTask {
                task_id: "t-abcdef".into(),
                title: "Dev server".into(),
                command: "npm run dev".into(),
                notify: false,
                started_at: chrono::DateTime::UNIX_EPOCH,
            }],
        };
        write(
            &self.ctx,
            &marks,
            last,
            repair,
            &cloud.caller,
            &transfer::client(),
        )
        .await
    }

    pub(super) async fn restore_from(&self, cloud: &Cloud) -> Result<restore::Restored, String> {
        self.restore_cleared(cloud, false).await
    }

    /// A restore; with `clear`, over an earlier one that did not finish.
    async fn restore_cleared(&self, cloud: &Cloud, clear: bool) -> Result<restore::Restored, String> {
        let manifest = cloud.last_manifest();
        let ws = self.ws();
        restore::restore(
            &self.ctx,
            &manifest,
            &cloud.urls(),
            move || ws.clone(),
            &transfer::client(),
            clear,
        )
        .await
    }
}

/// What is compared between a repository and its restored copy.
#[derive(Debug, PartialEq, Eq)]
struct Snap {
    head: String,
    branch: String,
    tracked_status: String,
    untracked: BTreeSet<String>,
    diff: String,
    cached: String,
    files: BTreeMap<String, (u32, Vec<u8>)>,
}

fn snap(world: &World, repo: &str, leave_out: &[&str]) -> Snap {
    let dir = format!("ws/{repo}");
    let status = world.sh(&dir, "git status --porcelain=v2 -uall");
    let (untracked, tracked): (Vec<&str>, Vec<&str>) = status.lines().partition(|l| l.starts_with("? "));
    let mut files = BTreeMap::new();
    let base = world.root.join(&dir);
    walk(&base, Path::new(""), &mut files);
    for gone in leave_out {
        files.remove(*gone);
    }
    Snap {
        head: world.sh(&dir, "git rev-parse -q --verify HEAD || true"),
        branch: world.sh(&dir, "git symbolic-ref -q HEAD || true"),
        tracked_status: tracked.join("\n"),
        untracked: untracked
            .into_iter()
            .map(|l| l[2..].to_owned())
            .filter(|p| !leave_out.contains(&p.as_str()))
            .collect(),
        diff: world.sh(&dir, "git diff"),
        cached: world.sh(&dir, "git diff --cached"),
        files,
    }
}

fn walk(base: &Path, rel: &Path, out: &mut BTreeMap<String, (u32, Vec<u8>)>) {
    for e in std::fs::read_dir(base.join(rel)).expect("dir").flatten() {
        let name = e.file_name();
        if name == ".git" {
            continue;
        }
        let p = rel.join(&name);
        let meta = std::fs::symlink_metadata(base.join(&p)).expect("meta");
        if meta.is_dir() {
            walk(base, &p, out);
        } else if meta.file_type().is_symlink() {
            let target = std::fs::read_link(base.join(&p)).expect("link");
            out.insert(
                p.to_string_lossy().into_owned(),
                (0o120000, target.to_string_lossy().as_bytes().to_vec()),
            );
        } else {
            out.insert(
                p.to_string_lossy().into_owned(),
                (meta.mode() & 0o777, std::fs::read(base.join(&p)).expect("read")),
            );
        }
    }
}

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
async fn the_session_is_cut_to_its_last_line_and_redacted() {
    let cloud = Cloud::start().await;
    let world = World::new();
    let secret = "nanode-dummy-proxy-77";
    world.ctx.redactor.add("proxy_token", secret);
    let log = format!(
        "{{\"type\":\"session\",\"version\":3,\"id\":\"{THREAD}\",\"cwd\":\"/old\"}}\n\
         {{\"type\":\"message\",\"text\":\"token {secret}\"}}\n{{\"type\":\"partial"
    );
    std::fs::write(
        world.ctx.sessions_dir.join(format!("2026-12-03_{THREAD}.jsonl")),
        log,
    )
    .expect("write");
    std::fs::write(&world.ctx.notes, "what I was doing").expect("notes");
    let (written, _) = world.write(Last::default(), &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let manifest = cloud.last_manifest();
    let blob =
        cloud.store.lock().expect("lock").blobs[manifest.harness.session.blob.digest().as_str()].clone();
    let dir = tempfile::tempdir().expect("tmp");
    std::fs::write(dir.path().join("s"), &blob).expect("write");
    let (name, bytes) = restore::session_from(&dir.path().join("s")).expect("session");
    let text = String::from_utf8(bytes).expect("utf-8");
    assert_eq!(name, format!("2026-12-03_{THREAD}.jsonl"));
    assert!(!text.contains(secret), "{text}");
    assert!(text.contains("[redacted:proxy_token]"), "{text}");
    assert!(text.ends_with("}\n") && !text.contains("partial"), "{text}");

    let there = World::new();
    there.restore_from(&cloud).await.expect("restore");
    assert_eq!(
        std::fs::read_to_string(&there.ctx.notes).expect("notes"),
        "what I was doing"
    );
    let restored = std::fs::read_to_string(there.ctx.sessions_dir.join(format!("2026-12-03_{THREAD}.jsonl")))
        .expect("session");
    let header: serde_json::Value =
        serde_json::from_str(restored.lines().next().expect("line")).expect("json");
    assert_eq!(header["cwd"], there.ws().to_string_lossy().as_ref());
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
async fn a_repair_write_never_skips_and_uploads_what_storage_lacks() {
    let cloud = Cloud::start().await;
    let world = World::new();
    world.sh(
        "ws",
        "mkdir web; cd web; git init -q; printf 'a\\n' > a.txt; git add a.txt; git commit -qm a; \
         printf 'b\\n' >> a.txt; cd ..; printf 'loose' > l.txt",
    );
    let (written, last) = world.write(Last::default(), &cloud).await;
    assert!(
        matches!(written, Ok(Written::Committed { n: 1, .. })),
        "{written:?}"
    );
    let first = cloud.last_manifest();
    let loose = first.loose_files.as_ref().expect("loose").blob.clone();
    let bundle = first.repos[0].bundle.blob.clone();
    // Verification found both blobs bad: storage forgot them, and the
    // bundle kept for reuse was damaged on disk meanwhile.
    {
        let mut s = cloud.store.lock().expect("lock");
        s.blobs.remove(loose.digest().as_str());
        s.blobs.remove(bundle.digest().as_str());
    }
    let kept = world.ctx.keep_dir().join(bundle.digest().as_str());
    std::fs::write(&kept, b"not a bundle").expect("write");

    // Nothing changed: an ordinary write skips.
    let (skipped, last) = world.write(last, &cloud).await;
    assert_eq!(skipped, Ok(Written::Skipped { n: Some(1) }));
    // A repair does not.
    let (repaired, last) = world.write_as(last, &cloud, true).await;
    assert!(
        matches!(repaired, Ok(Written::Committed { n: 2, uploaded }) if uploaded >= 2),
        "{repaired:?}"
    );
    let second = cloud.last_manifest();
    assert_eq!(second.loose_files, first.loose_files);
    assert!(
        cloud
            .store
            .lock()
            .expect("lock")
            .blobs
            .contains_key(second.repos[0].bundle.blob.digest().as_str())
    );
    let there = World::new();
    there
        .restore_from(&cloud)
        .await
        .expect("the repaired capsule restores");
    assert_eq!(snap(&there, "web", &[]), snap(&world, "web", &[]));
    // And the next ordinary write skips again.
    let (again, _) = world.write(last, &cloud).await;
    assert_eq!(again, Ok(Written::Skipped { n: Some(2) }));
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

#[test]
fn remotes_compare_by_repository() {
    for (a, b) in [
        ("https://github.com/acme/web.git", "https://github.com/acme/web"),
        ("git@github.com:Acme/Web.git", "https://github.com/acme/web.git"),
        (
            "ssh://git@github.com/acme/web.git",
            "https://github.com/acme/web/",
        ),
    ] {
        assert!(git::same_remote(a, b), "{a} {b}");
    }
    for (a, b) in [
        (
            "https://github.com/acme/web.git",
            "https://github.com/acme/api.git",
        ),
        (
            "https://github.com/acme/web.git",
            "https://gitlab.com/acme/web.git",
        ),
        ("/srv/web.git", "https://github.com/acme/web.git"),
    ] {
        assert!(!git::same_remote(a, b), "{a} {b}");
    }
}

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
