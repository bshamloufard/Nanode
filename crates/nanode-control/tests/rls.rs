//! Row-level security as Supabase's data API applies it (data-model.md):
//! a request runs as the `authenticated` role with the user's JWT claims
//! set for the transaction, or as `anon` without a sign-in. A signed-in
//! user reads their own rows of the tables that grant `select` and nothing
//! else, writes nothing, and `anon` reads nothing.
//!
//! The database first gets Supabase's default privileges (every new table
//! and function in `public` granted to `anon` and `authenticated`), so a
//! migration that forgets its `revoke` fails here as it would on Supabase.

mod common;

use common::TestDb;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

/// The grants Supabase gives every table, sequence and function the
/// migrations create in `public`.
const SUPABASE_DEFAULTS: &str = "
alter default privileges in schema public grant all on tables to anon, authenticated, service_role;
alter default privileges in schema public grant all on sequences to anon, authenticated, service_role;
alter default privileges in schema public grant all on functions to anon, authenticated, service_role;
";

/// The tables a signed-in user may read their own rows of (data-model.md).
const READABLE: [&str; 7] = [
    "approvals",
    "artifacts",
    "devices",
    "events",
    "threads",
    "usage_ledger",
    "user_settings",
];

const WRITES: [&str; 4] = ["INSERT", "UPDATE", "DELETE", "TRUNCATE"];

/// Who the request runs as.
#[derive(Clone, Copy, Debug)]
enum As {
    Anon,
    User(Uuid),
    /// The `authenticated` role with no `sub` claim.
    NoSub,
}

/// A transaction that runs as `who`, set up the way PostgREST sets it up.
async fn begin_as(pool: &PgPool, who: As) -> Transaction<'static, Postgres> {
    let mut tx = pool.begin().await.unwrap();
    let (role, claims) = match who {
        As::Anon => ("anon", serde_json::json!({ "role": "anon" })),
        As::User(id) => (
            "authenticated",
            serde_json::json!({ "sub": id, "role": "authenticated", "aud": "authenticated" }),
        ),
        As::NoSub => ("authenticated", serde_json::json!({ "role": "authenticated" })),
    };
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("set local role {role}")))
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("select set_config('request.jwt.claims', $1, true)")
        .bind(claims.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

/// Run `sql` as `who` in a transaction of its own, rolled back.
async fn run_as(pool: &PgPool, who: As, sql: &str) -> Result<Vec<sqlx::postgres::PgRow>, sqlx::Error> {
    let mut tx = begin_as(pool, who).await;
    let out = sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_all(&mut *tx)
        .await;
    drop(tx);
    out
}

fn is_denied(r: &Result<Vec<sqlx::postgres::PgRow>, sqlx::Error>) -> bool {
    matches!(r, Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("42501"))
}

/// The tables in `public`.
async fn tables(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "select c.relname::text from pg_class c join pg_namespace n on n.oid = c.relnamespace \
         where n.nspname = 'public' and c.relkind in ('r', 'p', 'v', 'm', 'f') order by 1",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// One row for `user` in each readable table, with a thread of its own.
async fn seed(pool: &PgPool, user: Uuid) {
    let thread = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "insert into auth.users (id) values ('{user}');
         insert into public.user_settings (user_id) values ('{user}');
         insert into public.threads (id, user_id, title, model) values ('{thread}', '{user}', 't', 'm');
         insert into public.events (thread_id, seq, user_id, ts, type) values ('{thread}', 1, '{user}', now(), 'x');
         insert into public.artifacts (id, thread_id, user_id, kind, title)
           values ('{a}', '{thread}', '{user}', 'link', 'a');
         insert into public.approvals (id, thread_id, user_id, kind, summary)
           values ('{b}', '{thread}', '{user}', 'push_default_branch', 's');
         insert into public.usage_ledger (user_id, thread_id, kind) values ('{user}', '{thread}', 'model');
         insert into public.devices (user_id, device_id) values ('{user}', '{d}');",
        a = Uuid::new_v4(),
        b = Uuid::new_v4(),
        d = Uuid::new_v4(),
    )))
    .execute(pool)
    .await
    .expect("seed a user's rows");
}

async fn db() -> Option<TestDb> {
    TestDb::new_after(SUPABASE_DEFAULTS).await
}

/// Only the readable tables grant anything to a request's roles, and only
/// `select` to `authenticated`; no function in `public` is theirs to call.
#[tokio::test]
async fn only_the_readable_tables_grant_select_and_nothing_grants_more() {
    let Some(db) = db().await else {
        eprintln!("skipped: NANODE_TEST_DATABASE_URL is not set");
        return;
    };
    let granted: Vec<(String, String, String)> = sqlx::query_as(
        "select c.relname::text, r.role, p.privilege
         from pg_class c join pg_namespace n on n.oid = c.relnamespace
         cross join (values ('anon'), ('authenticated')) r(role)
         cross join (values ('SELECT'), ('INSERT'), ('UPDATE'), ('DELETE'), ('TRUNCATE'),
                            ('REFERENCES'), ('TRIGGER')) p(privilege)
         where n.nspname = 'public' and c.relkind in ('r', 'p', 'v', 'm', 'f')
           and has_table_privilege(r.role, c.oid, p.privilege)
         order by 1, 2, 3",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    let want: Vec<(String, String, String)> = READABLE
        .iter()
        .map(|t| (t.to_string(), "authenticated".to_owned(), "SELECT".to_owned()))
        .collect();
    assert_eq!(granted, want);

    for table in tables(&db.pool).await {
        let rls: bool =
            sqlx::query_scalar("select relrowsecurity from pg_class where oid = ('public.' || $1)::regclass")
                .bind(&table)
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert!(rls, "{table}: row-level security is off");
    }

    let callable: Vec<String> = sqlx::query_scalar(
        "select p.proname::text from pg_proc p join pg_namespace n on n.oid = p.pronamespace
         where n.nspname = 'public'
           and (has_function_privilege('anon', p.oid, 'EXECUTE')
             or has_function_privilege('authenticated', p.oid, 'EXECUTE'))",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert!(callable.is_empty(), "callable by a request: {callable:?}");

    let sequences: Vec<String> = sqlx::query_scalar(
        "select c.relname::text from pg_class c join pg_namespace n on n.oid = c.relnamespace
         where n.nspname = 'public' and c.relkind = 'S'
           and (has_sequence_privilege('anon', c.oid, 'USAGE')
             or has_sequence_privilege('authenticated', c.oid, 'USAGE'))",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert!(sequences.is_empty(), "usable by a request: {sequences:?}");
}

/// A signed-in user reads their own rows of each readable table and none
/// of another user's; with no `sub` claim, none at all.
#[tokio::test]
async fn a_user_reads_their_own_rows_and_no_one_elses() {
    let Some(db) = db().await else {
        eprintln!("skipped: NANODE_TEST_DATABASE_URL is not set");
        return;
    };
    let (me, other) = (Uuid::new_v4(), Uuid::new_v4());
    seed(&db.pool, me).await;
    seed(&db.pool, other).await;

    for table in READABLE {
        let sql = format!("select user_id from public.{table}");
        for (who, user) in [(me, other), (other, me)] {
            let rows = run_as(&db.pool, As::User(who), &sql)
                .await
                .unwrap_or_else(|e| panic!("{table}: {e}"));
            let seen: Vec<Uuid> = rows
                .iter()
                .map(|r| sqlx::Row::get::<Uuid, _>(r, "user_id"))
                .collect();
            assert_eq!(seen, vec![who], "{table}: {who} sees {seen:?}, not {user}'s rows");
        }
        let rows = run_as(&db.pool, As::NoSub, &sql)
            .await
            .unwrap_or_else(|e| panic!("{table}: {e}"));
        assert!(
            rows.is_empty(),
            "{table}: a request with no user sees {} rows",
            rows.len()
        );
    }
}

/// Neither a signed-in user nor `anon` may write any table, their own rows
/// included, and `anon` may read none.
#[tokio::test]
async fn no_request_writes_and_anon_reads_nothing() {
    let Some(db) = db().await else {
        eprintln!("skipped: NANODE_TEST_DATABASE_URL is not set");
        return;
    };
    let me = Uuid::new_v4();
    seed(&db.pool, me).await;

    for table in tables(&db.pool).await {
        let column: String = sqlx::query_scalar(
            "select column_name::text from information_schema.columns
             where table_schema = 'public' and table_name = $1 order by ordinal_position limit 1",
        )
        .bind(&table)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let own = if READABLE.contains(&table.as_str()) {
            format!(" where user_id = '{me}'")
        } else {
            String::new()
        };
        let writes = [
            format!("insert into public.{table} default values returning 1"),
            format!("update public.{table} set {column} = {column}{own} returning 1"),
            format!("delete from public.{table}{own} returning 1"),
            format!("truncate public.{table}"),
        ];
        for who in [As::User(me), As::Anon] {
            for (sql, what) in writes.iter().zip(WRITES) {
                let r = run_as(&db.pool, who, sql).await;
                assert!(is_denied(&r), "{table}: {what} as {who:?} was not refused: {r:?}");
            }
        }
        let r = run_as(&db.pool, As::Anon, &format!("select * from public.{table}")).await;
        assert!(is_denied(&r), "{table}: anon may read it: {r:?}");
    }

    // Nothing changed.
    for table in READABLE {
        let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "select count(*) from public.{table}"
        )))
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(n, 1, "{table}");
    }
}
