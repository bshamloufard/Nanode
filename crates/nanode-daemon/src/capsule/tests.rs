//! Round trips with real git, an in-test object server and an in-test
//! control plane answering `capsule.begin` and `capsule.commit`.

mod left_out;
mod roundtrip;
mod segments;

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

    /// The size of all that is stored.
    pub(super) fn stored_bytes(&self) -> usize {
        self.store
            .lock()
            .expect("lock")
            .blobs
            .values()
            .map(Vec::len)
            .sum()
    }

    fn puts(&self) -> usize {
        self.store.lock().expect("lock").puts.len()
    }
}

/// A workspace, a daemon home and an agent git environment, all under one
/// temporary directory.
pub struct World {
    _tmp: tempfile::TempDir,
    pub(super) root: PathBuf,
    pub ctx: Ctx,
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
            session_segment: None,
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
    let (name, bytes) = session::session_from(&dir.path().join("s")).expect("session");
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
