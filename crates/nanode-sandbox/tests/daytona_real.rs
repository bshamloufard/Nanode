//! The Daytona adapter against the real service: one container sandbox,
//! created, given a boot file and a daemon, stopped, started and deleted
//! through `DaytonaProvider` itself. Ignored by default; it costs money and
//! needs an account. It prints what it sees (the daemon's own log
//! included) rather than judging the daemon, which cannot get past the
//! control plane with the dummy token it is given.
//!
//! ```sh
//! DAYTONA_API_KEY=… \
//! NANODE_PROBE_SNAPSHOT=<a container snapshot of Nanode's image> \
//! NANODE_PROBE_NAME=nanode-probe-1 \
//! NANODE_PROBE_CONTROL_URL=https://<control plane> \
//! cargo test -p nanode-sandbox --test daytona_real -- --ignored --nocapture
//! ```
//!
//! The sandbox is named `NANODE_PROBE_NAME`, labelled `nanode=1` and
//! `nanode-env=probe`, and its auto-stop is set to 30 minutes right after
//! the create (the adapter itself turns it off), so one left behind by a
//! crash stops by itself. It is deleted at the end, whatever happens.
//! The boot token is an obvious dummy (`nanode-dummy-…`).

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::FutureExt;
use nanode_sandbox::daytona::{DaytonaConfig, DaytonaProvider, SandboxClass};
use nanode_sandbox::{
    BOOT_FILE_PATH, BootFile, ExecSpec, PauseKind, ProviderError, ResumeOutcome, SandboxProvider, SandboxRef,
    SandboxSpec, SandboxState,
};
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} must be set for this test"))
}

struct Probe {
    p: DaytonaProvider,
    http: reqwest::Client,
    key: String,
    api: Url,
    control: Url,
}

impl Probe {
    fn boot(&self) -> BootFile {
        BootFile {
            control_url: self.control.clone(),
            boot_token: format!("nanode-dummy-{}", Uuid::new_v4().simple()),
            thread_id: Uuid::new_v4(),
        }
    }

    async fn call(&self, method: reqwest::Method, url: &str, body: Option<Value>) -> (u16, String) {
        let mut rb = self.http.request(method, url).bearer_auth(&self.key);
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let r = rb.send().await.expect("request");
        (r.status().as_u16(), r.text().await.unwrap_or_default())
    }

    async fn toolbox(&self, sb: &SandboxRef) -> String {
        let (status, body) = self
            .call(
                reqwest::Method::GET,
                &format!("{}/sandbox/{}", self.api, sb.id),
                None,
            )
            .await;
        assert_eq!(status, 200, "{body}");
        let v: Value = serde_json::from_str(&body).expect("json");
        format!("{}/{}", v["toolboxProxyUrl"].as_str().expect("toolbox"), sb.id)
    }

    /// Runs `script` with `sh -c` through the adapter's `exec`, as `user`
    /// (`None`: the sandbox's own user), and prints what came back.
    async fn sh(&self, sb: &SandboxRef, user: Option<&str>, script: &str) -> (i32, String) {
        self.sh_for(sb, user, script, 60).await
    }

    async fn sh_for(&self, sb: &SandboxRef, user: Option<&str>, script: &str, secs: u64) -> (i32, String) {
        let spec = ExecSpec {
            argv: vec!["sh".into(), "-c".into(), script.into()],
            user: user.map(str::to_owned),
            timeout: Duration::from_secs(secs),
        };
        let out = self.p.exec(sb, &spec).await.expect("exec");
        let text = String::from_utf8_lossy(&out.output).into_owned();
        println!(
            "--- exec as {} (exit {}): {script}\n{}",
            user.unwrap_or("<sandbox user>"),
            out.exit_code,
            text.trim_end()
        );
        (out.exit_code, text)
    }

    /// Prints every command of the `nanode` session and its log.
    async fn daemon_logs(&self, sb: &SandboxRef) {
        let tb = self.toolbox(sb).await;
        let (status, body) = self
            .call(
                reqwest::Method::GET,
                &format!("{tb}/process/session/nanode"),
                None,
            )
            .await;
        println!("--- session nanode: HTTP {status}");
        let Ok(session) = serde_json::from_str::<Value>(&body) else {
            println!("{body}");
            return;
        };
        for c in session["commands"].as_array().cloned().unwrap_or_default() {
            let id = c["id"].as_str().unwrap_or_default();
            println!("--- command {id} exit {}: {}", c["exitCode"], c["command"]);
            let (status, log) = self
                .call(
                    reqwest::Method::GET,
                    &format!("{tb}/process/session/nanode/command/{id}/logs"),
                    None,
                )
                .await;
            println!("--- its log (HTTP {status}):\n{log}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a real Daytona account; see the module docs"]
async fn boot_file_and_daemon_on_a_real_container() {
    let key = env("DAYTONA_API_KEY");
    let snapshot = env("NANODE_PROBE_SNAPSHOT");
    let name = env("NANODE_PROBE_NAME");
    let control = Url::parse(&env("NANODE_PROBE_CONTROL_URL")).expect("control url");
    let api = std::env::var("DAYTONA_API_URL")
        .ok()
        .map(|u| Url::parse(&u).expect("api url"))
        .unwrap_or_else(|| Url::parse(nanode_sandbox::daytona::DEFAULT_API_URL).expect("default"));
    let mut config = DaytonaConfig::new(api.clone(), key.clone());
    config.sandbox_class = SandboxClass::Container;
    config.agent_user = "daytona".into();
    config.snapshots = BTreeMap::from([(
        "default".to_owned(),
        BTreeMap::from([("medium".to_owned(), snapshot.clone())]),
    )]);
    let probe = Probe {
        p: DaytonaProvider::new(config).expect("adapter"),
        http: reqwest::Client::new(),
        key,
        api: Url::parse(api.as_str().trim_end_matches('/')).expect("api"),
        control,
    };
    probe
        .p
        .verify()
        .await
        .expect("the snapshot is a container snapshot");

    let spec = SandboxSpec {
        key: name.clone(),
        image: "default".into(),
        size: "medium".into(),
        region: None,
        labels: BTreeMap::from([
            ("nanode".to_owned(), "1".to_owned()),
            ("nanode-env".to_owned(), "probe".to_owned()),
        ]),
    };
    let sb = probe.p.create(&spec).await.expect("create");
    println!("=== created {} ({name})", sb.id);
    let (status, body) = probe
        .call(
            reqwest::Method::POST,
            &format!("{}/sandbox/{}/autostop/30", probe.api, sb.id),
            None,
        )
        .await;
    println!("=== auto-stop set to 30 minutes: HTTP {status} {body}");

    let run = std::panic::AssertUnwindSafe(steps(&probe, &sb))
        .catch_unwind()
        .await;
    println!("=== destroying {}", sb.id);
    let destroyed = probe.p.destroy(&sb).await;
    println!("=== destroy: {destroyed:?}; get: {:?}", probe.p.get(&sb).await);
    if let Err(panic) = run {
        std::panic::resume_unwind(panic);
    }
    destroyed.expect("destroy");
}

async fn steps(probe: &Probe, sb: &SandboxRef) {
    // 1. The boot file alone. A command in the `nanode` session that names
    // the daemon's path makes `start_daemon` take the daemon for running,
    // so it writes the file and starts nothing: the file can be looked at
    // before a daemon reads and deletes it.
    let tb = probe.toolbox(sb).await;
    let (status, body) = probe
        .call(
            reqwest::Method::POST,
            &format!("{tb}/process/session"),
            Some(json!({ "sessionId": "nanode" })),
        )
        .await;
    println!("=== placeholder session: HTTP {status} {body}");
    let (status, body) = probe
        .call(
            reqwest::Method::POST,
            &format!("{tb}/process/session/nanode/exec"),
            Some(json!({ "command": "sh -c 'sleep 900' /opt/nanode/bin/nanoded", "runAsync": true })),
        )
        .await;
    println!("=== placeholder command: HTTP {status} {body}");

    let boot = probe.boot();
    probe
        .p
        .start_daemon(sb, &boot)
        .await
        .expect("start_daemon (boot file only)");
    println!("=== start_daemon wrote the boot file");
    let (code, out) = probe
        .sh(
            sb,
            Some("root"),
            "stat -c '%U:%G %a %F %n' /run/nanode /run/nanode/boot.json; ls -la /run/nanode; \
             findmnt -n -o FSTYPE,OPTIONS /run/nanode; ls -la /dev/shm /tmp; \
             grep -c nanode-dummy- /run/nanode/boot.json",
        )
        .await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("root:root 700 directory /run/nanode\n"), "{out}");
    assert!(
        out.contains("root:root 600 regular file /run/nanode/boot.json\n"),
        "{out}"
    );
    assert!(
        !out.contains("nanode-boot."),
        "a staging directory is left: {out}"
    );
    assert!(!out.contains(".boot.json."), "a temporary copy is left: {out}");
    let (code, _) = probe.sh(sb, Some("agent"), "cat /run/nanode/boot.json").await;
    assert_ne!(code, 0, "the agent's user read the boot file");
    let (code, _) = probe.sh(sb, Some("agent"), "ls /run/nanode").await;
    assert_ne!(code, 0, "the agent's user listed /run/nanode");
    let (code, _) = probe.sh(sb, None, &format!("cat {BOOT_FILE_PATH}")).await;
    assert_ne!(code, 0, "the sandbox's user read the boot file");
    // Nowhere else on the machine holds the token (Daytona's own log in
    // /tmp, the toolbox's session files, a leftover copy), as root sees it;
    // and the agent's user finds it nowhere. The pattern is split so the
    // grep's own command line does not match it.
    let token = &boot.boot_token;
    let (head, tail) = token.split_at(8);
    let find = format!(
        "p={head}; grep -rIl --exclude-dir=proc --exclude-dir=sys -- \"$p\"{tail} / 2>/dev/null; echo grep-exit=$?"
    );
    let (_, out) = probe.sh_for(sb, Some("root"), &find, 600).await;
    assert_eq!(
        out.lines().filter(|l| l.starts_with('/')).collect::<Vec<_>>(),
        [BOOT_FILE_PATH],
        "the token is somewhere else: {out}"
    );
    let (_, out) = probe.sh_for(sb, Some("agent"), &find, 600).await;
    assert!(
        !out.lines().any(|l| l.starts_with('/')),
        "the agent's user found the token: {out}"
    );

    // 2. The daemon itself, from a fresh file.
    let (status, _) = probe
        .call(
            reqwest::Method::DELETE,
            &format!("{tb}/process/session/nanode"),
            None,
        )
        .await;
    println!("=== placeholder session deleted: HTTP {status}");
    probe
        .sh(sb, Some("root"), "pkill -x -f 'sleep 900' || true")
        .await;
    probe
        .p
        .start_daemon(sb, &probe.boot())
        .await
        .expect("start_daemon");
    println!("=== start_daemon started the daemon; waiting 30 s");
    tokio::time::sleep(Duration::from_secs(30)).await;
    probe.daemon_logs(sb).await;
    probe
        .sh(
            sb,
            Some("root"),
            "ps -eo user,pid,ppid,args; ls -la /run/nanode /var/lib/nanode /var/lib/nanode/run; \
             findmnt -n -o FSTYPE,OPTIONS /run/nanode; nft list ruleset",
        )
        .await;
    probe
        .sh(
            sb,
            Some("agent"),
            "id; if nc -z -w 3 127.0.0.1 2280; then echo agent-reached-2280; else echo agent-refused-2280; fi",
        )
        .await;
    // Where the toolbox keeps the daemon's output, and whether the agent's
    // user can read it (the daemon scrubs its log, but it is its log).
    probe
        .sh(
            sb,
            Some("root"),
            "grep -rIl --exclude-dir=proc --exclude-dir=sys 'forwarder listening' / 2>/dev/null | \
             while read -r f; do ls -la \"$f\"; done; ls -la /tmp/daytona-daemon.log",
        )
        .await;
    probe
        .sh(
            sb,
            Some("agent"),
            "grep -rIl --exclude-dir=proc --exclude-dir=sys 'forwarder listening' / 2>/dev/null; \
             grep -c . /tmp/daytona-daemon.log; grep -iE 'upload|boot' /tmp/daytona-daemon.log | head -5",
        )
        .await;

    // 3. Pause (a container is stopped), resume (started, daemon again).
    let kind = probe.p.pause(sb).await.expect("pause");
    println!(
        "=== pause: {kind:?}; get: {:?}",
        probe.p.get(sb).await.map(|i| i.state)
    );
    assert_eq!(kind, PauseKind::Disk);
    assert_eq!(probe.p.get(sb).await.expect("get").state, SandboxState::Stopped);
    let outcome = probe.p.resume(sb, &probe.boot()).await.expect("resume");
    println!("=== resume: {outcome:?}; waiting 30 s");
    assert_eq!(outcome, ResumeOutcome::Restarted);
    tokio::time::sleep(Duration::from_secs(30)).await;
    probe.daemon_logs(sb).await;
    probe
        .sh(
            sb,
            Some("root"),
            "ps -eo user,pid,args | grep -v ' \\[' ; ls -la /run/nanode; findmnt -n -o FSTYPE,OPTIONS /run/nanode; \
             ls -la /dev/shm",
        )
        .await;
    match probe
        .p
        .exec(
            sb,
            &ExecSpec {
                argv: vec!["true".into()],
                user: None,
                timeout: Duration::from_secs(10),
            },
        )
        .await
    {
        Ok(_) => {}
        Err(ProviderError::Fatal { message }) => panic!("exec after resume: {message}"),
        Err(e) => panic!("exec after resume: {e:?}"),
    }
}
