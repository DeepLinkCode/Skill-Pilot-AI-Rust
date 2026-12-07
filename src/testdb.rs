//! An isolated, fully migrated PostgreSQL database per test (and for the eval scorecard).
//!
//! Connects to TEST_DATABASE_URL (default: the docker-compose database). When the server is
//! unreachable, `provision` returns `None` and tests skip, unless REQUIRE_DB=1 makes them fail.

use std::sync::atomic::{AtomicU64, Ordering};

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, Connection, PgPool};

pub const DEFAULT_URL: &str =
    "postgres://skillpilot:skillpilot@localhost:5433/skillpilot?sslmode=disable";

static COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn url() -> String {
    std::env::var("TEST_DATABASE_URL").unwrap_or_else(|_| DEFAULT_URL.into())
}

/// A scratch database; call `drop_db` when done (tests may simply leak it in CI containers).
pub struct TestDb {
    pub pool: PgPool,
    name: String,
    admin: PgConnectOptions,
}

impl TestDb {
    pub async fn drop_db(self) {
        self.pool.close().await;
        if let Ok(mut c) = self.admin.connect().await {
            let _ = sqlx::query(&format!(
                "DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)",
                self.name
            ))
            .execute(&mut c)
            .await;
            let _ = c.close().await;
        }
    }
}

/// Creates a fresh database, applies all migrations and returns a pool to it.
pub async fn provision() -> Option<TestDb> {
    let admin: PgConnectOptions = match url().parse() {
        Ok(o) => o,
        Err(e) => return unavailable(&format!("bad TEST_DATABASE_URL: {e}")),
    };
    let mut conn =
        match tokio::time::timeout(std::time::Duration::from_secs(5), admin.connect()).await {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => return unavailable(&e.to_string()),
            Err(_) => return unavailable("connect timed out"),
        };
    let name = format!(
        "sp_test_{}_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst),
        rand::random::<u32>()
    );
    sqlx::query(&format!("CREATE DATABASE \"{name}\""))
        .execute(&mut conn)
        .await
        .expect("create test database");
    let _ = conn.close().await;
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect_with(admin.clone().database(&name))
        .await
        .expect("connect test database");
    crate::db::migrate(&pool).await.expect("migrations");
    Some(TestDb { pool, name, admin })
}

fn unavailable(why: &str) -> Option<TestDb> {
    if std::env::var("REQUIRE_DB").as_deref() == Ok("1") {
        panic!("test database unavailable: {why}");
    }
    eprintln!(
        "skipping: test database unavailable ({why}); start it with `docker compose up -d db`"
    );
    None
}
