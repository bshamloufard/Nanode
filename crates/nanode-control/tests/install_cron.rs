//! `scripts/install-cron.sh`: refuses where pg_cron, pg_net or Vault is
//! absent, and otherwise schedules jobs that call the cron routes with the
//! secret read from Vault. pg_cron, pg_net and Vault are not in the test
//! Postgres, so their functions are stood in for by small SQL ones with the
//! same names and parameters that record what they are given.
//!
//! Needs Postgres at `NANODE_TEST_DATABASE_URL` and `psql`; skips without.

use std::path::PathBuf;
use std::process::{Command, Output};

/// A database of its own, dropped at the end.
struct Db {
    admin: String,
    name: String,
    url: String,
}

impl Db {
    fn new() -> Option<Self> {
        let admin = std::env::var("NANODE_TEST_DATABASE_URL").ok()?;
        if Command::new("psql").arg("--version").output().is_err() {
            return None;
        }
        let name = format!("nanode_cron_{}", uuid::Uuid::new_v4().simple());
        psql(&admin, &format!("create database {name}"));
        let mut url = url::Url::parse(&admin).expect("database URL");
        url.set_path(&format!("/{name}"));
        Some(Self {
            admin,
            name,
            url: url.to_string(),
        })
    }

    fn query(&self, sql: &str) -> String {
        psql(&self.url, sql)
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        let _ = Command::new("psql")
            .args(["-X", "-q", &self.admin, "-c"])
            .arg(format!("drop database if exists {} with (force)", self.name))
            .output();
    }
}

fn psql(url: &str, sql: &str) -> String {
    let out = Command::new("psql")
        .args(["-X", "-q", "-At", "-v", "ON_ERROR_STOP=1", url, "-c", sql])
        .output()
        .expect("psql");
    assert!(
        out.status.success(),
        "{sql}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("text").trim().to_owned()
}

fn script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install-cron.sh")
}

/// Runs the script with exactly these variables (and PATH).
fn run(args: &[&str], vars: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new("bash");
    cmd.arg(script()).args(args).env_clear();
    cmd.env("PATH", std::env::var_os("PATH").unwrap_or_default());
    for (k, v) in vars {
        cmd.env(k, v);
    }
    cmd.output().expect("bash")
}

fn refs<'a>(vars: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    vars.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The functions the script calls, with the parameter names the real
/// extensions use, recording their arguments.
const STAND_INS: &str = r#"
create schema cron;
create table cron.job (jobid bigserial primary key, jobname text unique, schedule text not null, command text not null);
create table cron.job_run_details (jobid bigint, end_time timestamptz);
create function cron.schedule(job_name text, schedule text, command text) returns bigint language sql as $$
  insert into cron.job (jobname, schedule, command) values (job_name, schedule, command)
  on conflict (jobname) do update set schedule = excluded.schedule, command = excluded.command
  returning jobid $$;
create function cron.unschedule(job_name text) returns boolean language sql as $$
  with gone as (delete from cron.job where jobname = job_name returning 1) select exists (select 1 from gone) $$;
create schema net;
create table net.calls (url text, body jsonb, headers jsonb, timeout_milliseconds int);
create function net.http_post(url text, body jsonb default '{}', params jsonb default '{}',
    headers jsonb default '{}', timeout_milliseconds int default 2000) returns bigint language sql as $$
  insert into net.calls values (url, body, headers, timeout_milliseconds); select 1::bigint $$;
create schema vault;
create table vault.secrets (id uuid primary key default gen_random_uuid(), name text unique, secret text not null, description text);
-- The text of each statement that stored a value, as the server received
-- it: what pg_stat_activity.query shows and the log would hold.
create table vault.statements (query text not null);
create function vault.create_secret(new_secret text, new_name text default null, new_description text default '')
  returns uuid language sql as $$
  insert into vault.statements values (current_query());
  insert into vault.secrets (secret, name, description) values (new_secret, new_name, new_description) returning id $$;
create function vault.update_secret(secret_id uuid, new_secret text default null) returns void language sql as $$
  insert into vault.statements values (current_query());
  update vault.secrets set secret = coalesce(new_secret, secret) where id = secret_id $$;
create view vault.decrypted_secrets as select id, name, secret as decrypted_secret from vault.secrets;
"#;

/// Plainly fake, with a quote and a backslash to test the quoting.
const SECRET_A: &str = r"nanode-dummy-cron-'first'-\-0123456789abcdef";
const SECRET_B: &str = "nanode-dummy-cron-second-0123456789abcdef";

#[test]
fn install_cron_refuses_politely_without_the_extensions() {
    let Some(db) = Db::new() else {
        eprintln!("skipped: NANODE_TEST_DATABASE_URL is not set or psql is missing");
        return;
    };
    let vars = [
        ("DATABASE_URL", db.url.as_str()),
        ("PUBLIC_BASE_URL", "http://127.0.0.1:9"),
        ("CRON_SHARED_SECRET", SECRET_B),
    ];
    for args in [&[][..], &["--remove"][..]] {
        let out = run(args, &vars);
        let said = text(&out);
        assert!(!out.status.success(), "{said}");
        assert!(said.contains("pg_cron (cron.schedule)"), "{said}");
        assert!(said.contains("pg_net (net.http_post)"), "{said}");
        assert!(said.contains("Nothing was changed"), "{said}");
    }
    assert_eq!(
        db.query("select count(*) from pg_namespace where nspname in ('cron', 'vault')"),
        "0"
    );
}

#[test]
fn install_cron_schedules_the_routes_with_the_secret_in_vault() {
    let Some(db) = Db::new() else {
        eprintln!("skipped: NANODE_TEST_DATABASE_URL is not set or psql is missing");
        return;
    };
    db.query(STAND_INS);
    let vars = |secret: &'static str| {
        [
            ("DATABASE_URL", db.url.clone()),
            ("PUBLIC_BASE_URL", "http://127.0.0.1:9/".to_owned()),
            ("CRON_SHARED_SECRET", secret.to_owned()),
        ]
    };

    // Refused before anything is written: a short secret, no address.
    let short = run(&[], &refs(&vars("nanode-dummy-short")));
    assert!(!short.status.success());
    assert!(text(&short).contains("at least 32 bytes"), "{}", text(&short));
    let no_url = run(
        &[],
        &[
            ("DATABASE_URL", db.url.as_str()),
            ("CRON_SHARED_SECRET", SECRET_B),
        ],
    );
    assert!(!no_url.status.success());
    assert!(text(&no_url).contains("PUBLIC_BASE_URL is not set"));
    assert_eq!(db.query("select count(*) from vault.secrets"), "0");

    // Installed twice, the second time with a new secret.
    for secret in [SECRET_A, SECRET_B] {
        let out = run(&[], &refs(&vars(secret)));
        let said = text(&out);
        assert!(out.status.success(), "{said}");
        assert!(!said.contains("nanode-dummy-cron"), "the secret is shown: {said}");
        assert!(said.contains("nanode-reaper-tick|* * * * *"), "{said}");
    }
    assert_eq!(
        db.query("select string_agg(jobname || ' ' || schedule, ', ' order by jobname) from cron.job"),
        "nanode-cron-history 41 3 * * *, nanode-reaper-sweep 17 * * * *, nanode-reaper-tick * * * * *"
    );
    assert_eq!(
        db.query("select string_agg(name || '=' || decrypted_secret, ', ' order by name) from vault.decrypted_secrets"),
        format!("nanode_cron_secret={SECRET_B}, nanode_cron_url=http://127.0.0.1:9")
    );
    // The values reached the server as bind parameters: no statement that
    // stored one (two creates, then two updates) held it in its text.
    assert_eq!(db.query("select count(*) from vault.statements"), "4");
    assert_eq!(
        db.query(
            "select count(*) from vault.statements where query like '%nanode-dummy%' or query like '%127.0.0.1%'"
        ),
        "0",
        "{}",
        db.query("select string_agg(query, ' | ') from vault.statements")
    );
    // The jobs' text holds neither the secret nor the address.
    assert_eq!(
        db.query(
            "select count(*) from cron.job where command like '%nanode-dummy%' or command like '%127.0.0.1%'"
        ),
        "0"
    );

    // Each job, run as pg_cron would, posts to its route with the bearer.
    db.query(
        "do $$ declare c text; begin \
           for c in select command from cron.job order by jobname loop execute c; end loop; end $$",
    );
    assert_eq!(
        db.query(
            "select string_agg(url || ' ' || (headers->>'Authorization') || ' ' || timeout_milliseconds, ', ' \
             order by url) from net.calls"
        ),
        format!(
            "http://127.0.0.1:9/internal/cron/sweep Bearer {SECRET_B} 30000, \
             http://127.0.0.1:9/internal/cron/tick Bearer {SECRET_B} 30000"
        )
    );

    // Removed, twice.
    for _ in 0..2 {
        let out = run(&["--remove"], &[("DATABASE_URL", db.url.as_str())]);
        assert!(out.status.success(), "{}", text(&out));
    }
    assert_eq!(db.query("select count(*) from cron.job"), "0");
    assert_eq!(db.query("select count(*) from vault.secrets"), "0");
}

/// `http://` is refused unless the host is this computer: the bearer would
/// otherwise cross the network in clear.
#[test]
fn install_cron_takes_http_only_for_this_computer() {
    let Some(db) = Db::new() else {
        eprintln!("skipped: NANODE_TEST_DATABASE_URL is not set or psql is missing");
        return;
    };
    db.query(STAND_INS);
    let with_url = |url: &str| {
        run(
            &[],
            &[
                ("DATABASE_URL", db.url.as_str()),
                ("PUBLIC_BASE_URL", url),
                ("CRON_SHARED_SECRET", SECRET_B),
            ],
        )
    };
    for url in [
        "http://example.com",
        "http://localhost.example.com",
        "http://127.0.0.1.example.com:9",
        "http://127.0.0.1@example.com",
        "http://localhost:9@example.com/",
        "http://127.0.0.1:9?@example.com",
        "http://127.0.0.1:9#@example.com",
        "http://127.0.0.1:9\\@example.com",
        "http://[::1].example.com",
        "http://[::1]x:9",
        "http://127.0.0.2",
        "ftp://127.0.0.1",
    ] {
        let out = with_url(url);
        assert!(!out.status.success(), "{url} accepted: {}", text(&out));
        assert!(text(&out).contains("PUBLIC_BASE_URL"), "{url}: {}", text(&out));
        assert_eq!(db.query("select count(*) from vault.secrets"), "0", "{url}");
    }
    for (url, stored) in [
        ("http://localhost:9/", "http://localhost:9"),
        ("http://LOCALHOST", "http://LOCALHOST"),
        ("http://[::1]:9", "http://[::1]:9"),
        ("http://127.0.0.1", "http://127.0.0.1"),
        ("https://nanode.example.com", "https://nanode.example.com"),
    ] {
        let out = with_url(url);
        assert!(out.status.success(), "{url}: {}", text(&out));
        assert_eq!(
            db.query("select decrypted_secret from vault.decrypted_secrets where name = 'nanode_cron_url'"),
            stored
        );
    }
}

/// A psql without `\bind` (before 16) could send the values only inside
/// the statement text: the script says so and stops before it connects.
#[test]
fn install_cron_refuses_a_psql_without_bind() {
    let dir = std::env::temp_dir().join(format!("nanode-cron-psql-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir(&dir).expect("temp dir");
    // Not written by this process: the other tests here start `psql` while
    // it would be open, and running it then fails with "Text file busy".
    nanode_fakes::executable::write(
        &dir.join("psql"),
        "#!/bin/sh\n[ \"$1\" = --version ] && { echo 'psql (PostgreSQL) 15.8'; exit 0; }\n\
         echo 'psql was asked to connect' >&2; exit 3\n",
    )
    .expect("stub");
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap_or_default());
    let out = Command::new("bash")
        .arg(script())
        .env_clear()
        .env("PATH", path)
        .env("DATABASE_URL", "postgres://nobody@127.0.0.1:9/none")
        .env("PUBLIC_BASE_URL", "https://nanode.example.com")
        .env("CRON_SHARED_SECRET", SECRET_B)
        .output()
        .expect("bash");
    let _ = std::fs::remove_dir_all(&dir);
    let said = text(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("psql 16 or newer"), "{said}");
    assert!(said.contains("15.8"), "{said}");
    assert!(!said.contains("asked to connect"), "{said}");
}
