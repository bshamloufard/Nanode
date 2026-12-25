//! A database per test, dropped with it. Tests skip, with a message, when
//! `NANODE_TEST_DATABASE_URL` is not set.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use nanode_control::store::Store;
use serde_json::Value;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tokio::sync::Mutex;
use url::Url;
use uuid::Uuid;

use super::TestApp;

/// Skip the test when no database is configured.
#[macro_export]
macro_rules! need_db {
    () => {
        match common::TestDb::new().await {
            Some(db) => db,
            None => {
                eprintln!("skipped: NANODE_TEST_DATABASE_URL is not set");
                return;
            }
        }
    };
}

/// A fresh database with the local auth schema and the migrations,
/// dropped when the value is dropped.
pub struct TestDb {
    pub pool: PgPool,
    database: Database,
    /// Kept for the tests that start while this one runs.
    _template: Option<Arc<Database>>,
}

impl TestDb {
    /// A copy of this test program's template.
    pub async fn new() -> Option<Self> {
        let server = std::env::var("NANODE_TEST_DATABASE_URL").ok()?;
        let template = template(&server).await;
        let database = Database::create(&server, Some(&template)).await;
        Some(Self {
            pool: database.pool().await,
            database,
            _template: Some(template),
        })
    }

    /// Like [`TestDb::new`], but made from nothing, with `prelude` run after
    /// the local auth schema (so its roles exist) and before the migrations.
    pub async fn new_after(prelude: &str) -> Option<Self> {
        let server = std::env::var("NANODE_TEST_DATABASE_URL").ok()?;
        let database = Database::create(&server, None).await;
        Some(Self {
            pool: database.migrated(prelude).await,
            database,
            _template: None,
        })
    }

    /// The test database's URL, for a second pool.
    pub fn url(&self) -> String {
        self.database.url()
    }

    /// A pool on the test database that counts every connection handed
    /// out (new or reused) in `count`.
    pub async fn counting_pool(&self, count: Arc<AtomicU64>) -> PgPool {
        let (a, b) = (count.clone(), count);
        PgPoolOptions::new()
            .max_connections(5)
            .after_connect(move |_conn, _meta| {
                let a = a.clone();
                Box::pin(async move {
                    a.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
            })
            .before_acquire(move |_conn, _meta| {
                let b = b.clone();
                Box::pin(async move {
                    b.fetch_add(1, Ordering::SeqCst);
                    Ok(true)
                })
            })
            .connect(&self.url())
            .await
            .expect("connect to test database")
    }
}

/// The database that this program's test databases are copies of: copying
/// one takes less time than running the migrations. It lives as long as a
/// test database does, and is never shared with another program, which may
/// be of a checkout with other migrations.
async fn template(server: &str) -> Arc<Database> {
    static TEMPLATE: Mutex<Weak<Database>> = Mutex::const_new(Weak::new());
    let mut held = TEMPLATE.lock().await;
    if let Some(template) = held.upgrade() {
        return template;
    }
    let database = Database::create(server, None).await;
    // Postgres copies no database that has a connection.
    database.migrated("").await.close().await;
    let template = Arc::new(database);
    *held = Arc::downgrade(&template);
    template
}

/// A database on the test server, dropped with the value.
struct Database {
    server: String,
    name: String,
}

impl Database {
    /// Empty, or a copy of `template`.
    async fn create(server: &str, template: Option<&Database>) -> Self {
        let name = format!("nanode_t_{}", Uuid::new_v4().simple());
        let from = template.map_or_else(String::new, |t| format!(" TEMPLATE {}", t.name));
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(server)
            .await
            .expect("connect to NANODE_TEST_DATABASE_URL");
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}{from}")))
            .execute(&admin)
            .await
            .expect("create test database");
        admin.close().await;
        Self {
            server: server.to_owned(),
            name,
        }
    }

    fn url(&self) -> String {
        let mut url = Url::parse(&self.server).expect("database URL");
        url.set_path(&format!("/{}", self.name));
        url.to_string()
    }

    async fn pool(&self) -> PgPool {
        PgPoolOptions::new()
            .max_connections(20)
            .connect(&self.url())
            .await
            .expect("connect to test database")
    }

    /// Give it the local auth schema, then `prelude`, then the migrations.
    async fn migrated(&self, prelude: &str) -> PgPool {
        let pool = self.pool().await;
        let store = Store::new(pool.clone());
        store.apply_local_auth().await.expect("local auth schema");
        if !prelude.is_empty() {
            sqlx::raw_sql(sqlx::AssertSqlSafe(prelude.to_owned()))
                .execute(&pool)
                .await
                .expect("prelude");
        }
        store.migrate().await.expect("migrations");
        pool
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        let (url, name) = (self.server.clone(), self.name.clone());
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?;
            rt.block_on(async {
                let admin = PgPoolOptions::new().max_connections(1).connect(&url).await.ok()?;
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
                )))
                .execute(&admin)
                .await
                .ok()?;
                admin.close().await;
                Some(())
            })
        })
        .join();
    }
}

/// Tables in `public` with a row whose text holds `needle`, with how many.
pub async fn rows_holding(pool: &PgPool, needle: &str) -> Vec<(String, i64)> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables
         WHERE table_schema = 'public' AND table_type = 'BASE TABLE'",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let mut out = Vec::new();
    for table in tables {
        // The table names come from the catalogue, not from input.
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM public.\"{table}\" t WHERE t::text LIKE '%' || $1 || '%'"
        )))
        .bind(needle)
        .fetch_one(pool)
        .await
        .unwrap();
        if count > 0 {
            out.push((table, count));
        }
    }
    out
}

/// The messages of the thread's notices with `code`, in order.
pub async fn notices(pool: &PgPool, thread: Uuid, code: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT data->>'message' FROM events
         WHERE thread_id = $1 AND type = 'notice' AND data->>'code' = $2 ORDER BY seq",
    )
    .bind(thread)
    .bind(code)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The thread's events of one type, `(turn_id, data)` in seq order.
pub async fn events_of(app: &TestApp, thread: Uuid, ty: &str) -> Vec<(Option<Uuid>, Value)> {
    sqlx::query_as("SELECT turn_id, data FROM events WHERE thread_id = $1 AND type = $2 ORDER BY seq")
        .bind(thread)
        .bind(ty)
        .fetch_all(&app.db.pool)
        .await
        .unwrap()
}
