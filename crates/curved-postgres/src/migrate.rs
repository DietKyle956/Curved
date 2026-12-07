//! The migration runner, ported from `src/adapters/postgres/migrate.ts`.
//!
//! One dedicated connection, a session advisory lock shared by every runner,
//! the `schema_migrations` text ledger, and one transaction per file. Errors
//! stop the run and leave earlier files committed; the next run resumes at the
//! first pending version.

use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};

use sqlx::Connection;
use sqlx::PgConnection;

/// One migration: version (filename minus `.sql`) and its SQL text.
type Migration = (Cow<'static, str>, Cow<'static, str>);

/// Advisory lock key shared by every migration runner against one database.
pub const MIGRATION_LOCK_KEY: i64 = 727274;

/// Ledger owned by the runner; text versions keep `0001_projects` verbatim.
const LEDGER_SQL: &str = "\
    create table if not exists schema_migrations (\n\
      version text primary key,\n\
      applied_at timestamptz not null default now()\n\
    )";

include!(concat!(env!("OUT_DIR"), "/migrations.rs"));

/// A migration run failed. Earlier files remain committed.
#[derive(Debug, thiserror::Error)]
pub enum MigrationError {
    /// Reading the migrations directory or a file failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// Connecting to or talking to Postgres failed.
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Applies every embedded migration and returns the versions applied now.
pub async fn run_embedded(database_url: &str) -> Result<Vec<String>, MigrationError> {
    let migrations = MIGRATIONS
        .iter()
        .map(|(version, sql)| (Cow::Borrowed(*version), Cow::Borrowed(*sql)))
        .collect();
    run_with(database_url, migrations).await
}

/// Applies every `*.sql` file in `directory` and returns the versions applied
/// now. Used by failure tests; production always runs the embedded set.
pub async fn run_dir(database_url: &str, directory: &Path) -> Result<Vec<String>, MigrationError> {
    let migrations = read_directory(directory)?;
    run_with(database_url, migrations).await
}

/// Formats the applied versions the way `curved migrate` prints them.
pub fn format_applied(applied: &[String]) -> String {
    if applied.is_empty() {
        String::from("already up to date\n")
    } else {
        format!("{}\n", applied.join(", "))
    }
}

async fn run_with(
    database_url: &str,
    migrations: Vec<Migration>,
) -> Result<Vec<String>, MigrationError> {
    let mut connection = PgConnection::connect(database_url).await?;
    let mut locked = false;
    let outcome = apply_all(&mut connection, &migrations, &mut locked).await;
    if locked {
        let _ = sqlx::query("select pg_advisory_unlock($1)")
            .bind(MIGRATION_LOCK_KEY)
            .execute(&mut connection)
            .await;
    }
    let _ = connection.close().await;
    outcome
}

async fn apply_all<'a>(
    connection: &'a mut PgConnection,
    migrations: &'a [Migration],
    locked: &'a mut bool,
) -> Result<Vec<String>, MigrationError> {
    sqlx::query("select pg_advisory_lock($1)")
        .bind(MIGRATION_LOCK_KEY)
        .execute(&mut *connection)
        .await?;
    *locked = true;

    sqlx::raw_sql(LEDGER_SQL).execute(&mut *connection).await?;

    let applied_versions: Vec<String> = sqlx::query_scalar("select version from schema_migrations")
        .fetch_all(&mut *connection)
        .await?;
    let applied_set: std::collections::HashSet<&str> =
        applied_versions.iter().map(String::as_str).collect();

    let mut applied = Vec::new();
    for (version, sql) in migrations {
        if applied_set.contains(version.as_ref()) {
            continue;
        }
        apply_migration(&mut *connection, version.as_ref(), sql.as_ref()).await?;
        applied.push(version.to_string());
    }
    Ok(applied)
}

async fn apply_migration<'a>(
    connection: &'a mut PgConnection,
    version: &'a str,
    sql: &'a str,
) -> Result<(), MigrationError> {
    sqlx::raw_sql("BEGIN").execute(&mut *connection).await?;
    if let Err(error) = record(connection, version, sql).await {
        let _ = sqlx::raw_sql("ROLLBACK").execute(&mut *connection).await;
        return Err(MigrationError::Database(error));
    }
    Ok(())
}

/// Executes one file on the open transaction and records its ledger row.
async fn record<'a>(
    connection: &'a mut PgConnection,
    version: &'a str,
    sql: &'a str,
) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(sql).execute(&mut *connection).await?;
    sqlx::query("insert into schema_migrations (version) values ($1)")
        .bind(version)
        .execute(&mut *connection)
        .await?;
    sqlx::raw_sql("COMMIT").execute(&mut *connection).await?;
    Ok(())
}

/// Reads regular `*.sql` files, versions without the suffix, sorted by version.
fn read_directory(directory: &Path) -> Result<Vec<Migration>, MigrationError> {
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(version) = name.strip_suffix(".sql") else {
            continue;
        };
        files.push((version.to_owned(), path));
    }
    files.sort_by(|left, right| left.0.cmp(&right.0));

    files
        .into_iter()
        .map(|(version, path)| {
            let sql = fs::read_to_string(&path)?;
            Ok((Cow::Owned(version), Cow::Owned(sql)))
        })
        .collect()
}
