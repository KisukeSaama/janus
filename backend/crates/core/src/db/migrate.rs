//! A Flyway-compatible migration runner.
//!
//! The SQL files are the ones Flyway applied (`backend/migrations/V<n>__<words>.sql`, moved
//! byte for byte from the Java tree so their checksums still match), embedded at build time, and the history is Flyway's own `flyway_schema_history` table, so a
//! database migrated by the Java application is picked up as it is: nothing already recorded is run
//! again, and a database migrated here can still be handed back to Flyway.
//!
//! What is reproduced: the table and its columns, `installed_rank`, `version`, `description`
//! (underscores to spaces), `type = 'SQL'`, `script`, `installed_by = current_user`,
//! `execution_time` in milliseconds, `success`, and the checksum — Flyway's CRC32 over every line
//! without its terminator, BOM stripped, stored as a signed int — so `flyway validate` agrees.
//! Each migration runs in its own transaction, and an advisory lock keeps two instances from
//! migrating at once.
//!
//! What is deliberately different: a checksum mismatch on an already-applied row is logged, never
//! fatal (Flyway's validate would refuse to start). A failed row (`success = false`) or a schema
//! with tables but no history table still stops startup, as Flyway does.

use std::time::Instant;

use anyhow::{Context, bail};
use include_dir::{Dir, include_dir};
use sqlx::{Connection, PgConnection, PgPool, Row};

static MIGRATIONS: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../../migrations");

/// Arbitrary but fixed: the advisory lock every Janus instance takes while migrating.
const LOCK_KEY: i64 = 0x4a61_6e75_734d_6967;

/// One versioned migration.
#[derive(Debug, Clone)]
pub struct Migration {
    pub version: i64,
    pub version_text: String,
    pub description: String,
    pub script: String,
    pub sql: String,
    pub checksum: i32,
}

/// The embedded migrations, in version order.
pub fn embedded() -> anyhow::Result<Vec<Migration>> {
    let mut out = Vec::new();
    for file in MIGRATIONS.files() {
        let name = file.path().file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        if !name.ends_with(".sql") {
            continue;
        }
        let sql = file.contents_utf8().with_context(|| format!("{name} is not UTF-8"))?.to_string();
        out.push(parse(&name, sql)?);
    }
    out.sort_by_key(|m| m.version);
    for pair in out.windows(2) {
        if pair[0].version == pair[1].version {
            bail!("two migrations share version {}", pair[0].version);
        }
    }
    Ok(out)
}

fn parse(script: &str, sql: String) -> anyhow::Result<Migration> {
    let stem = script.strip_suffix(".sql").unwrap_or(script);
    let rest = stem.strip_prefix('V').with_context(|| format!("{script} is not a versioned migration"))?;
    let (version, words) = rest.split_once("__").with_context(|| format!("{script} has no description"))?;
    let number: i64 = version.parse().with_context(|| format!("{script}: version {version:?} is not a number"))?;
    Ok(Migration {
        version: number,
        version_text: version.to_string(),
        description: words.replace('_', " "),
        script: script.to_string(),
        checksum: flyway_checksum(&sql),
        sql,
    })
}

/// `org.flywaydb.core.internal.resolver.ChecksumCalculator`: CRC32 over each line's UTF-8 bytes,
/// line terminators (`\n`, `\r`, `\r\n`) excluded, a leading BOM removed.
pub fn flyway_checksum(sql: &str) -> i32 {
    let text = sql.strip_prefix('\u{feff}').unwrap_or(sql);
    let mut crc = crc32fast::Hasher::new();
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                crc.update(&bytes[start..i]);
                i += 1;
                start = i;
            }
            b'\r' => {
                crc.update(&bytes[start..i]);
                i += if bytes.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
                start = i;
            }
            _ => i += 1,
        }
    }
    crc.update(&bytes[start..]);
    crc.finalize() as i32
}

/// What a run did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub applied: Vec<i64>,
    pub already_applied: usize,
}

/// Applies the embedded migrations above the highest one recorded.
pub async fn run(pool: &PgPool) -> anyhow::Result<Report> {
    run_migrations(pool, &embedded()?).await
}

pub async fn run_migrations(pool: &PgPool, migrations: &[Migration]) -> anyhow::Result<Report> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SELECT pg_advisory_lock($1)").bind(LOCK_KEY).execute(&mut *conn).await?;
    let result = migrate_locked(&mut conn, migrations).await;
    let unlock = sqlx::query("SELECT pg_advisory_unlock($1)").bind(LOCK_KEY).execute(&mut *conn).await;
    let report = result?;
    unlock?;
    Ok(report)
}

async fn migrate_locked(conn: &mut PgConnection, migrations: &[Migration]) -> anyhow::Result<Report> {
    let schema: String = sqlx::query_scalar("SELECT current_schema()").fetch_one(&mut *conn).await?;
    let history_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.tables WHERE table_schema = $1 AND table_name = 'flyway_schema_history')",
    )
    .bind(&schema)
    .fetch_one(&mut *conn)
    .await?;

    if !history_exists {
        let tables: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM information_schema.tables WHERE table_schema = $1 AND table_type = 'BASE TABLE'",
        )
        .bind(&schema)
        .fetch_one(&mut *conn)
        .await?;
        if tables > 0 {
            bail!(
                "Found non-empty schema \"{schema}\" without schema history table; refusing to migrate a database \
                 Flyway did not create"
            );
        }
        create_history_table(conn, &schema).await?;
    }

    let rows = sqlx::query(
        "SELECT version, checksum, success, script FROM flyway_schema_history WHERE version IS NOT NULL ORDER BY installed_rank",
    )
    .fetch_all(&mut *conn)
    .await?;

    let mut highest: Option<i64> = None;
    let mut already = 0usize;
    for row in &rows {
        let version: String = row.try_get("version")?;
        let success: bool = row.try_get("success")?;
        let checksum: Option<i32> = row.try_get("checksum")?;
        let script: String = row.try_get("script")?;
        if !success {
            bail!("Detected failed migration to version {version} ({script}); repair the history before starting");
        }
        let Ok(number) = version.parse::<i64>() else {
            bail!("flyway_schema_history holds version {version:?}, which this runner cannot order");
        };
        highest = Some(highest.map_or(number, |h| h.max(number)));
        already += 1;
        match migrations.iter().find(|m| m.version == number) {
            Some(m) if checksum.is_some_and(|c| c != m.checksum) => tracing::warn!(
                "Migration {} ({}) was applied with checksum {:?}, the embedded file now has {}; it is not re-applied",
                version,
                script,
                checksum,
                m.checksum
            ),
            None => tracing::warn!("Migration {version} ({script}) is recorded but no longer shipped"),
            _ => {}
        }
    }

    let mut report = Report { applied: Vec::new(), already_applied: already };
    for migration in migrations.iter().filter(|m| highest.is_none_or(|h| m.version > h)) {
        apply(conn, migration).await.with_context(|| format!("migration {} failed", migration.script))?;
        tracing::info!(
            "Migrating schema \"{schema}\" to version \"{} - {}\"",
            migration.version_text,
            migration.description
        );
        report.applied.push(migration.version);
    }
    if report.applied.is_empty() {
        tracing::info!("Schema \"{schema}\" is up to date; no migration necessary");
    } else {
        tracing::info!("Successfully applied {} migrations to schema \"{schema}\"", report.applied.len());
    }
    Ok(report)
}

async fn create_history_table(conn: &mut PgConnection, schema: &str) -> anyhow::Result<()> {
    let quoted = schema.replace('"', "\"\"");
    let ddl = format!(
        r#"CREATE TABLE IF NOT EXISTS "{quoted}"."flyway_schema_history" (
    "installed_rank" INT NOT NULL,
    "version" VARCHAR(50),
    "description" VARCHAR(200) NOT NULL,
    "type" VARCHAR(20) NOT NULL,
    "script" VARCHAR(1000) NOT NULL,
    "checksum" INT,
    "installed_by" VARCHAR(100) NOT NULL,
    "installed_on" TIMESTAMP NOT NULL DEFAULT now(),
    "execution_time" INT NOT NULL,
    "success" BOOLEAN NOT NULL
);
ALTER TABLE "{quoted}"."flyway_schema_history" ADD CONSTRAINT "flyway_schema_history_pk" PRIMARY KEY ("installed_rank");
CREATE INDEX "flyway_schema_history_s_idx" ON "{quoted}"."flyway_schema_history" ("success");"#
    );
    let mut tx = conn.begin().await?;
    sqlx::raw_sql(&ddl).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

async fn apply(conn: &mut PgConnection, migration: &Migration) -> anyhow::Result<()> {
    let started = Instant::now();
    let mut tx = conn.begin().await?;
    sqlx::raw_sql(&migration.sql).execute(&mut *tx).await?;
    let elapsed = started.elapsed().as_millis().min(i32::MAX as u128) as i32;
    sqlx::query(
        r#"INSERT INTO flyway_schema_history
             (installed_rank, version, description, type, script, checksum, installed_by, execution_time, success)
           VALUES ((SELECT COALESCE(MAX(installed_rank), 0) + 1 FROM flyway_schema_history),
                   $1, $2, 'SQL', $3, $4, current_user, $5, TRUE)"#,
    )
    .bind(&migration.version_text)
    .bind(&migration.description)
    .bind(&migration.script)
    .bind(migration.checksum)
    .bind(elapsed)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shipped_migration_is_embedded_in_order() {
        let all = embedded().unwrap();
        assert_eq!(all.len(), 31);
        assert_eq!(all.first().unwrap().script, "V1__initial_schema.sql");
        assert_eq!(all.last().unwrap().version, 31);
        assert!(all.windows(2).all(|w| w[0].version < w[1].version));
        assert_eq!(all[6].description, "accounts");
        assert_eq!(all[0].description, "initial schema");
    }

    #[test]
    fn checksum_ignores_line_terminators_and_bom() {
        let lf = flyway_checksum("CREATE TABLE a();\nSELECT 1;\n");
        assert_eq!(lf, flyway_checksum("CREATE TABLE a();\r\nSELECT 1;\r\n"));
        assert_eq!(lf, flyway_checksum("\u{feff}CREATE TABLE a();\nSELECT 1;"));
        // CRC32 of the concatenated lines, as a signed int.
        let mut h = crc32fast::Hasher::new();
        h.update(b"CREATE TABLE a();SELECT 1;");
        assert_eq!(lf, h.finalize() as i32);
    }

    /// The checksums Flyway recorded for these files on deployed databases (V1 to V28 read back from
    /// a `flyway_schema_history` that Flyway wrote; V29 and later, which Flyway never applied, as
    /// computed from the file). A file edited, re-encoded or given other line endings by accident fails here instead of logging a mismatch
    /// on every start of every deployment.
    #[test]
    fn applied_migrations_keep_their_checksums() {
        const RECORDED: &[(i64, i32)] = &[
            (1, 663192684),
            (2, 1536430709),
            (3, 359106706),
            (4, 964085309),
            (5, -1683486852),
            (6, -1476293545),
            (7, -1393157748),
            (8, 351443710),
            (9, -1319193457),
            (10, 1304514345),
            (11, 1179712904),
            (12, 1496556929),
            (13, -1663414381),
            (14, -1650002371),
            (15, 1051790337),
            (16, 1377434136),
            (17, -527155821),
            (18, 1732948851),
            (19, 1623521527),
            (20, 637751554),
            (21, -260192818),
            (22, 2077987510),
            (23, 1962751757),
            (24, 1225018183),
            (25, 871983865),
            (26, 1981078044),
            (27, -781770552),
            (28, 294150347),
            (29, -1048812612),
            (30, -1258749523),
            (31, 584023465),
        ];
        let all = embedded().unwrap();
        // A later migration extends the list; it never changes what is already here.
        let actual: Vec<(i64, i32)> = all.iter().take(RECORDED.len()).map(|m| (m.version, m.checksum)).collect();
        assert_eq!(actual, RECORDED);
    }
}
