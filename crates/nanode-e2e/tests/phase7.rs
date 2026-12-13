//! Phase 7's exit tests for deleting an account (client-protocol.md,
//! "Deleting the account"; data-model.md, "Deleting an account").
//! Fake-only: every vendor is a fake (the model, Supabase Auth, GitHub, S3,
//! APNs); Postgres, the control plane, `nanoded`, Pi and git are real, the
//! sandbox provider is the local one, and the client is the real `nanode`
//! binary.

use std::time::Duration;

use nanode_e2e::{Device, Options, System, TestUser, system_or_skip};
use nanode_fakes::anthropic::script;
use serde_json::Value;
use uuid::Uuid;

/// The longest a whole scripted turn may take, start-up included.
const TURN_LIMIT: Duration = Duration::from_secs(120);
/// The longest a thread may take to reach a state once it is due.
const STATE_LIMIT: Duration = Duration::from_secs(60);
/// The longest a deletion may take once asked for: the reaper ticks every
/// 200 ms and each running machine is stopped and removed.
const DELETE_LIMIT: Duration = Duration::from_secs(90);

const REPO: &str = "acme/web";
/// Intervals long enough that nothing sleeps while a test looks.
const AWAKE: (u64, u64) = (600, 3600);

fn options(delete_sign_in: bool) -> Options {
    Options {
        delete_sign_in,
        ..Options::sleepy()
    }
}

/// `nanode run` on `device`, on `acme/web` when `repo`; returns the thread.
async fn run_turn(sys: &System, device: &Device, repo: bool, prompt: &str) -> Uuid {
    let mut args = vec!["run", "--json"];
    if repo {
        args.extend(["--repo", REPO]);
    }
    args.push(prompt);
    let out = sys.run_nanode(device, &args, TURN_LIMIT).await;
    assert_eq!(
        out.code(),
        0,
        "nanode run: {}\nstdout:\n{}",
        out.stderr,
        out.stdout()
    );
    let first = out.records().ops("event").first().cloned().expect("an event");
    first["event"]["thread_id"]
        .as_str()
        .and_then(|t| Uuid::parse_str(t).ok())
        .expect("an event names its thread")
}

fn prompt(tag: &str) -> String {
    format!("Say hello.\n\n{}", script(&[&format!("say: hello {tag}")]))
}

/// Every row of `user` in a table with a `user_id` column, by table, but
/// for `account_deletions` (kept 7 days after the deletion completes).
async fn rows_of_user(sys: &System, user: Uuid) -> Vec<(String, i64)> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND column_name = 'user_id' \
           AND table_name <> 'account_deletions' ORDER BY table_name",
    )
    .fetch_all(&sys.db.pool)
    .await
    .expect("listing the tables");
    let mut rows = Vec::new();
    for table in tables {
        let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM public.{table} WHERE user_id = $1"
        )))
        .bind(user)
        .fetch_one(&sys.db.pool)
        .await
        .expect("counting rows");
        if n > 0 {
            rows.push((table, n));
        }
    }
    rows
}

/// The stored objects under the user's prefixes.
fn objects_of(sys: &System, user: Uuid) -> Vec<String> {
    let mine = [format!("capsules/{user}/"), format!("artifacts/{user}/")];
    sys.s3
        .keys()
        .into_iter()
        .filter(|k| mine.iter().any(|p| k.starts_with(p.as_str())))
        .collect()
}

/// Waits until the user's deletion has completed.
async fn wait_deleted(sys: &System, user: Uuid) {
    let done = tokio::time::timeout(DELETE_LIMIT, async {
        loop {
            let completed: Option<Option<chrono::DateTime<chrono::Utc>>> =
                sqlx::query_scalar("SELECT completed_at FROM account_deletions WHERE user_id = $1")
                    .bind(user)
                    .fetch_optional(&sys.db.pool)
                    .await
                    .expect("reading the deletion");
            if matches!(completed, Some(Some(_))) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    assert!(
        done.is_ok(),
        "the deletion did not complete; left: {:?}",
        rows_of_user(sys, user).await
    );
}

async fn get(sys: &System, token: &str, path: &str) -> (u16, Value) {
    let http = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("an HTTP client");
    let r = http
        .get(format!("{}{path}", sys.url()))
        .bearer_auth(token)
        .send()
        .await
        .expect("request");
    let status = r.status().as_u16();
    (status, r.json().await.unwrap_or(Value::Null))
}

/// A second user, signed in on their own device, with a running thread and
/// a secret.
struct Bystander {
    user: TestUser,
    device: Device,
    thread: Uuid,
}

impl Bystander {
    async fn new(sys: &System) -> Self {
        let user = sys.create_user();
        sys.connect_model_key(&user).await.expect("the bystander's key");
        let device = sys.new_device("bystander");
        let login = sys.login(&device, &user).await;
        assert!(login.status.success(), "login: {}", login.stderr);
        let thread = run_turn(sys, &device, false, &prompt("bystander")).await;
        let set = sys
            .run_nanode_with_input(
                &device,
                &["secrets", "set", "OTHER_TOKEN"],
                format!("nanode-dummy-{}\n", Uuid::new_v4().simple()).as_bytes(),
                TURN_LIMIT,
            )
            .await;
        assert_eq!(set.code(), 0, "secrets set: {}", set.stderr);
        Self { user, device, thread }
    }

    /// What should not change: their rows, objects and machines.
    async fn snapshot(&self, sys: &System) -> (Vec<(String, i64)>, Vec<String>, usize) {
        (
            rows_of_user(sys, self.user.id).await,
            objects_of(sys, self.user.id),
            sys.machines_of(self.thread).await.len(),
        )
    }
}

/// With the admin key: a user with a running thread, a cold thread, a
/// secret, a GitHub link and a device deletes the account with `nanode
/// account delete --yes`. Nothing of theirs is left but spend rows without
/// their id; the sign-in user is gone and their token is refused; another
/// user is untouched throughout.
#[tokio::test(flavor = "multi_thread")]
async fn deleting_an_account_leaves_nothing_of_it() {
    let sys = system_or_skip!("deleting_an_account_leaves_nothing_of_it", options(true));
    let user = sys.user.id;
    let other = Bystander::new(&sys).await;

    // A cold thread, with a capsule in the bucket.
    let cold = run_turn(&sys, &sys.device, true, &prompt("cold")).await;
    sys.set_sleep_intervals(1, 1).await;
    sys.wait_state(cold, "cold", STATE_LIMIT).await;
    sys.set_sleep_intervals(AWAKE.0, AWAKE.1).await;
    // A running thread, with a machine.
    let running = run_turn(&sys, &sys.device, true, &prompt("running")).await;
    assert!(!sys.machines_of(running).await.is_empty(), "a running machine");
    let set = sys
        .run_nanode_with_input(
            &sys.device,
            &["secrets", "set", "DEMO_TOKEN"],
            format!("nanode-dummy-{}\n", Uuid::new_v4().simple()).as_bytes(),
            TURN_LIMIT,
        )
        .await;
    assert_eq!(set.code(), 0, "secrets set: {}", set.stderr);
    sys.register_device(Uuid::new_v4(), &"ab".repeat(32), "sandbox")
        .await;

    let before = rows_of_user(&sys, user).await;
    for table in [
        "threads",
        "user_secrets",
        "github_links",
        "devices",
        "user_settings",
        "usage_ledger",
    ] {
        assert!(before.iter().any(|(t, _)| t == table), "{table}: {before:?}");
    }
    assert!(!objects_of(&sys, user).is_empty(), "the cold thread's capsule");
    let spend: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM usage_ledger WHERE user_id = $1")
        .bind(user)
        .fetch_all(&sys.db.pool)
        .await
        .expect("reading spend");
    let bystander = other.snapshot(&sys).await;
    assert!(bystander.2 > 0, "the bystander's thread runs");
    // Taken now: the fake mints no token once the user is gone.
    let old_token = sys.access_token(&sys.user);

    let out = sys
        .run_nanode(&sys.device, &["account", "delete", "--yes", "--json"], TURN_LIMIT)
        .await;
    assert_eq!(out.code(), 0, "account delete: {}", out.stderr);
    assert!(
        out.stderr.contains("Your sign-in is deleted too."),
        "{}",
        out.stderr
    );
    let record = out.records().0.first().cloned().expect("a record");
    assert_eq!(record["deleting"], true, "{record}");
    assert_eq!(record["deletes_sign_in"], true, "{record}");
    // Signed out on the device.
    let after = sys.run_nanode(&sys.device, &["threads"], TURN_LIMIT).await;
    assert_ne!(after.code(), 0, "signed out: {}", after.stdout());

    wait_deleted(&sys, user).await;
    assert_eq!(rows_of_user(&sys, user).await, vec![], "no row of theirs");
    assert_eq!(
        objects_of(&sys, user),
        Vec::<String>::new(),
        "no object of theirs"
    );
    for thread in [cold, running] {
        assert!(sys.thread_row(thread).await.is_none());
        assert!(sys.machines_of(thread).await.is_empty(), "no machine of theirs");
    }
    let kept: Vec<(Uuid, Option<Uuid>)> =
        sqlx::query_as("SELECT id, user_id FROM usage_ledger WHERE id = ANY($1) ORDER BY id")
            .bind(&spend)
            .fetch_all(&sys.db.pool)
            .await
            .expect("reading spend");
    assert_eq!(kept.len(), spend.len(), "spend rows are kept");
    assert!(kept.iter().all(|(_, u)| u.is_none()), "without the user's id");

    // The sign-in user is gone, and their token is refused.
    assert!(sys.auth.user_by_id(&user.to_string()).is_none());
    let (s, body) = get(&sys, &old_token, "/v1/me").await;
    assert_eq!(s, 409, "{body}");
    assert_eq!(body["error"]["code"], "account_deleting");
    let login = sys.login(&sys.device, &sys.user).await;
    assert!(!login.status.success(), "no sign-in left");

    // The other user was not touched.
    assert_eq!(other.snapshot(&sys).await, bystander);
    let threads = sys
        .run_nanode(&other.device, &["threads", "--json"], TURN_LIMIT)
        .await;
    assert_eq!(threads.code(), 0, "threads: {}", threads.stderr);
    assert!(threads.stdout().contains(&other.thread.to_string()));
    sys.stop().await;
}

/// Without the admin key: the account is emptied, the sign-in user stays,
/// and signing in again finds an empty account. Anything but `delete` at
/// the prompt deletes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn without_the_admin_key_signing_in_again_finds_an_empty_account() {
    let sys = system_or_skip!(
        "without_the_admin_key_signing_in_again_finds_an_empty_account",
        options(false)
    );
    let user = sys.user.id;
    let other = Bystander::new(&sys).await;
    let thread = run_turn(&sys, &sys.device, true, &prompt("mine")).await;
    let bystander = other.snapshot(&sys).await;

    let no = sys
        .run_nanode_with_input(&sys.device, &["account", "delete"], b"yes\n", TURN_LIMIT)
        .await;
    assert_ne!(no.code(), 0);
    assert!(no.stderr.contains("nothing was deleted"), "{}", no.stderr);
    assert!(sys.thread_row(thread).await.is_some());

    let out = sys
        .run_nanode_with_input(&sys.device, &["account", "delete"], b"delete\n", TURN_LIMIT)
        .await;
    assert_eq!(out.code(), 0, "account delete: {}", out.stderr);
    assert!(out.stderr.contains("Your sign-in stays"), "{}", out.stderr);
    wait_deleted(&sys, user).await;
    assert_eq!(rows_of_user(&sys, user).await, vec![]);
    assert!(sys.machines_of(thread).await.is_empty());
    assert!(
        sys.auth.user_by_id(&user.to_string()).is_some(),
        "the sign-in stays"
    );

    // A token is refused when issued no later than the deletion finished;
    // tokens carry whole seconds.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let login = sys.login(&sys.device, &sys.user).await;
    assert!(login.status.success(), "login: {}", login.stderr);
    let list = sys
        .run_nanode(&sys.device, &["threads", "--json"], TURN_LIMIT)
        .await;
    assert_eq!(list.code(), 0, "threads: {}", list.stderr);
    let listed = list.records().0.first().cloned().expect("a record");
    assert_eq!(listed["threads"], serde_json::json!([]), "{listed}");
    // The deletion took the user's model key with the rest: connected
    // again, as a person would in Settings, on the provider's page.
    sys.connect_model_key(&sys.user)
        .await
        .expect("connecting the key again");
    let fresh = run_turn(&sys, &sys.device, false, &prompt("again")).await;
    assert!(sys.thread_row(fresh).await.is_some());
    assert_eq!(other.snapshot(&sys).await, bystander);
    sys.stop().await;
}
