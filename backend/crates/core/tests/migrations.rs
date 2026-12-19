//! The migration runner against a real PostgreSQL (skipped without `JANUS_TEST_DATABASE_URL`).

use janus_core::db::migrate::{self, embedded};
use janus_core::testing::TestDb;
use sqlx::Row;

#[tokio::test]
async fn a_fresh_database_gets_every_migration_once() {
    let Some(db) = TestDb::create_empty().await else { return };
    let report = migrate::run(&db.pool).await.unwrap();
    assert_eq!(report.applied, (1..=30).collect::<Vec<i64>>());

    let rows = sqlx::query(
        "SELECT installed_rank, version, description, type, script, checksum, installed_by, success \
         FROM flyway_schema_history ORDER BY installed_rank",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 30);
    let first = &rows[0];
    assert_eq!(first.get::<i32, _>("installed_rank"), 1);
    assert_eq!(first.get::<String, _>("version"), "1");
    assert_eq!(first.get::<String, _>("description"), "initial schema");
    assert_eq!(first.get::<String, _>("type"), "SQL");
    assert_eq!(first.get::<String, _>("script"), "V1__initial_schema.sql");
    assert_eq!(first.get::<String, _>("installed_by"), "janus");
    assert!(first.get::<bool, _>("success"));
    assert_eq!(first.get::<Option<i32>, _>("checksum"), Some(embedded().unwrap()[0].checksum));
    assert_eq!(rows[29].get::<String, _>("version"), "30");

    // The bootstrap row V7 inserts, renamed by V24's successors only at startup.
    let hash: String =
        sqlx::query_scalar("SELECT password_hash FROM accounts WHERE id = '00000000-0000-0000-0000-000000000001'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(hash, "!");

    let again = migrate::run(&db.pool).await.unwrap();
    assert!(again.applied.is_empty());
    assert_eq!(again.already_applied, 30);
    db.drop().await;
}

/// A database Flyway migrated: the schema exists and the history names every version, with
/// checksums this runner did not compute. Nothing is re-applied, and nothing fails.
#[tokio::test]
async fn a_database_flyway_migrated_is_left_alone() {
    let Some(db) = TestDb::create_empty().await else { return };
    let all = embedded().unwrap();
    simulate_flyway(&db.pool, &all).await;

    let report = migrate::run(&db.pool).await.unwrap();
    assert!(report.applied.is_empty());
    assert_eq!(report.already_applied, 30);
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flyway_schema_history").fetch_one(&db.pool).await.unwrap();
    assert_eq!(count, 30);
    db.drop().await;
}

/// A database Flyway took to V20: the rest is applied, continuing its ranks.
#[tokio::test]
async fn a_partly_migrated_database_is_brought_up_to_date() {
    let Some(db) = TestDb::create_empty().await else { return };
    let all = embedded().unwrap();
    simulate_flyway(&db.pool, &all[..20]).await;

    let report = migrate::run(&db.pool).await.unwrap();
    assert_eq!(report.applied, (21..=30).collect::<Vec<i64>>());
    let ranks: Vec<i32> =
        sqlx::query_scalar("SELECT installed_rank FROM flyway_schema_history ORDER BY installed_rank")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(ranks, (1..=30).collect::<Vec<i32>>());
    db.drop().await;
}

#[tokio::test]
async fn a_schema_without_history_is_refused() {
    let Some(db) = TestDb::create_empty().await else { return };
    sqlx::raw_sql("CREATE TABLE stray (id int)").execute(&db.pool).await.unwrap();
    let err = migrate::run(&db.pool).await.unwrap_err().to_string();
    assert!(err.contains("without schema history table"), "{err}");
    db.drop().await;
}

#[tokio::test]
async fn a_failed_migration_stops_startup() {
    let Some(db) = TestDb::create_empty().await else { return };
    let all = embedded().unwrap();
    simulate_flyway(&db.pool, &all[..3]).await;
    sqlx::query("UPDATE flyway_schema_history SET success = FALSE WHERE version = '3'")
        .execute(&db.pool)
        .await
        .unwrap();
    let err = migrate::run(&db.pool).await.unwrap_err().to_string();
    assert!(err.contains("failed migration"), "{err}");
    db.drop().await;
}

async fn simulate_flyway(pool: &sqlx::PgPool, migrations: &[migrate::Migration]) {
    sqlx::raw_sql(
        r#"CREATE TABLE "flyway_schema_history" (
            "installed_rank" INT NOT NULL PRIMARY KEY, "version" VARCHAR(50), "description" VARCHAR(200) NOT NULL,
            "type" VARCHAR(20) NOT NULL, "script" VARCHAR(1000) NOT NULL, "checksum" INT,
            "installed_by" VARCHAR(100) NOT NULL, "installed_on" TIMESTAMP NOT NULL DEFAULT now(),
            "execution_time" INT NOT NULL, "success" BOOLEAN NOT NULL)"#,
    )
    .execute(pool)
    .await
    .unwrap();
    for (rank, m) in migrations.iter().enumerate() {
        sqlx::raw_sql(&m.sql).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO flyway_schema_history VALUES ($1, $2, $3, 'SQL', $4, $5, 'janus', now(), 12, TRUE)")
            .bind(rank as i32 + 1)
            .bind(&m.version_text)
            .bind(&m.description)
            .bind(&m.script)
            .bind(-123_456_i32)
            .execute(pool)
            .await
            .unwrap();
    }
}
