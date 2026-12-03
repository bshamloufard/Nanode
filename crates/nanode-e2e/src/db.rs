//! One fresh Postgres database per system, in the server named by
//! `NANODE_TEST_DATABASE_URL`, dropped at teardown.

use anyhow::Context as _;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use url::Url;
use uuid::Uuid;

/// The variable naming the Postgres server tests use.
pub const DATABASE_URL_VAR: &str = "NANODE_TEST_DATABASE_URL";

/// A database made for one system.
#[derive(Debug)]
pub struct TestDb {
    /// A pool on it, for the control plane and for assertions.
    pub pool: PgPool,
    /// Its URL.
    pub url: Url,
    admin_url: String,
    name: String,
}

impl TestDb {
    /// Creates the database. `Ok(None)` when no server is configured.
    pub async fn create() -> anyhow::Result<Option<Self>> {
        let Ok(admin_url) = std::env::var(DATABASE_URL_VAR) else {
            return Ok(None);
        };
        let name = format!("nanode_e2e_{}", Uuid::new_v4().simple());
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(&admin_url)
            .await
            .with_context(|| format!("connecting to {DATABASE_URL_VAR}"))?;
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(&admin)
            .await
            .context("creating the test database")?;
        admin.close().await;
        let mut url = Url::parse(&admin_url).context("parsing the database URL")?;
        url.set_path(&format!("/{name}"));
        let pool = PgPoolOptions::new()
            .max_connections(20)
            .connect(url.as_str())
            .await
            .context("connecting to the test database")?;
        Ok(Some(Self {
            pool,
            url,
            admin_url,
            name,
        }))
    }

    /// Drops the database, closing every connection to it. Blocking; runs
    /// on a thread of its own so it works from `Drop` inside a runtime.
    pub fn drop_now(&self) {
        let (url, name) = (self.admin_url.clone(), self.name.clone());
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
