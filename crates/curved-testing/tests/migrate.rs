//! Migration runner parity tests against the local Postgres on 55432.
//!
//! `TEST_DATABASE_URL` selects the server (default
//! `postgres://curved:curved@127.0.0.1:55432/curved_test`); every test creates
//! and drops its own `curved_test_*` database.

use std::time::Duration;

use curved_postgres::migrate::{MIGRATION_LOCK_KEY, MIGRATIONS, run_dir, run_embedded};
use curved_testing::TestDb;
use sqlx::Connection;

/// Deterministic schema catalog: tables, columns, constraints, indexes,
/// triggers, and sequences, one prefixed line per object.
const CATALOG_SQL: &str = r#"
with catalog as (
  select 1 as section, format('table %s', table_name) as line
    from information_schema.tables
    where table_schema = 'public' and table_type = 'BASE TABLE'
  union all
  select 2, format('column %s.%s type=%s udt=%s nullable=%s default=%s',
    table_name, column_name, data_type, udt_name, is_nullable, coalesce(column_default, '-'))
    from information_schema.columns where table_schema = 'public'
  union all
  select 3, format('constraint %s %s type=%s %s',
    conrelid::regclass, conname, contype, pg_get_constraintdef(oid))
    from pg_constraint where connamespace = 'public'::regnamespace
  union all
  select 4, format('index %s', indexdef)
    from pg_indexes where schemaname = 'public'
  union all
  select 5, format('trigger %s %s timing=%s event=%s %s',
    event_object_table, trigger_name, action_timing, event_manipulation, action_statement)
    from information_schema.triggers where trigger_schema = 'public'
  union all
  select 6, format('sequence %s', c.relname)
    from pg_class c join pg_namespace n on n.oid = c.relnamespace
    where n.nspname = 'public' and c.relkind = 'S'
)
select line from catalog order by section, line
"#;

fn expected_versions() -> Vec<String> {
    MIGRATIONS
        .iter()
        .map(|(version, _)| (*version).to_owned())
        .collect()
}

async fn ledger_versions(db: &TestDb) -> Vec<String> {
    let mut connection = db.connect().await.expect("connect");
    let versions = sqlx::query_scalar("select version from schema_migrations order by version")
        .fetch_all(&mut connection)
        .await
        .expect("read ledger");
    connection.close().await.expect("close");
    versions
}

async fn applied_count(db: &TestDb) -> i64 {
    let mut connection = db.connect().await.expect("connect");
    let count = sqlx::query_scalar("select count(*) from schema_migrations")
        .fetch_one(&mut connection)
        .await
        .expect("count ledger");
    connection.close().await.expect("close");
    count
}

async fn catalog(db: &TestDb) -> String {
    let mut connection = db.connect().await.expect("connect");
    let lines: Vec<String> = sqlx::query_scalar(CATALOG_SQL)
        .fetch_all(&mut connection)
        .await
        .expect("dump catalog");
    connection.close().await.expect("close");
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

#[tokio::test]
async fn fresh_database_applies_every_migration_in_order() {
    let db = TestDb::create_unmigrated("migrate_fresh")
        .await
        .expect("create database");

    let applied = run_embedded(db.url()).await.expect("run migrations");
    let expected = expected_versions();
    assert_eq!(expected.len(), 13, "there are 13 migrations on disk");
    assert_eq!(applied, expected, "applied in lexicographic order");

    let ledger = ledger_versions(&db).await;
    assert_eq!(ledger, expected, "ledger holds text versions verbatim");
    assert_eq!(applied_count(&db).await, 13);

    db.drop().await.expect("drop database");
}

#[tokio::test]
async fn second_run_applies_nothing() {
    let db = TestDb::create_unmigrated("migrate_second")
        .await
        .expect("create database");

    assert_eq!(
        run_embedded(db.url()).await.expect("first run"),
        expected_versions()
    );
    assert_eq!(
        run_embedded(db.url()).await.expect("second run"),
        Vec::<String>::new()
    );

    db.drop().await.expect("drop database");
}

#[tokio::test]
async fn concurrent_runners_apply_each_migration_once() {
    let db = TestDb::create_unmigrated("migrate_concurrent")
        .await
        .expect("create database");

    let (left, right) = tokio::join!(run_embedded(db.url()), run_embedded(db.url()));
    let mut union: Vec<String> = left
        .expect("left runner")
        .into_iter()
        .chain(right.expect("right runner"))
        .collect();
    union.sort();

    assert_eq!(union, expected_versions(), "each file applied exactly once");
    assert_eq!(applied_count(&db).await, 13);

    db.drop().await.expect("drop database");
}

#[tokio::test]
async fn failed_file_stops_the_run_and_keeps_earlier_files_committed() {
    let directory = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        directory.path().join("0001_ok.sql"),
        "create table resume_ok (id integer);\n",
    )
    .expect("write 0001");
    std::fs::write(
        directory.path().join("0002_bad.sql"),
        "create table resume_bad (id integer);\nselect * from resume_missing_table;\n",
    )
    .expect("write 0002");

    let db = TestDb::create_unmigrated("migrate_resume")
        .await
        .expect("create database");

    let error = run_dir(db.url(), directory.path()).await;
    assert!(error.is_err(), "the failing file must surface the error");

    assert_eq!(ledger_versions(&db).await, vec!["0001_ok".to_owned()]);

    let mut connection = db.connect().await.expect("connect");
    let ok_table: Option<String> = sqlx::query_scalar("select to_regclass('resume_ok')::text")
        .fetch_one(&mut connection)
        .await
        .expect("lookup resume_ok");
    let bad_table: Option<String> = sqlx::query_scalar("select to_regclass('resume_bad')::text")
        .fetch_one(&mut connection)
        .await
        .expect("lookup resume_bad");
    connection.close().await.expect("close");

    assert_eq!(ok_table.as_deref(), Some("resume_ok"));
    assert_eq!(bad_table, None, "the failed file rolled back");

    db.drop().await.expect("drop database");
}

#[tokio::test]
async fn runners_wait_on_advisory_lock_727274() {
    assert_eq!(MIGRATION_LOCK_KEY, 727274);

    let db = TestDb::create_unmigrated("migrate_lock")
        .await
        .expect("create database");

    let mut holder = db.connect().await.expect("connect");
    sqlx::query("select pg_advisory_lock($1)")
        .bind(MIGRATION_LOCK_KEY)
        .execute(&mut holder)
        .await
        .expect("take the migration lock");

    let blocked = tokio::time::timeout(Duration::from_millis(300), run_embedded(db.url())).await;
    assert!(
        blocked.is_err(),
        "the runner must block while the shared advisory lock is held"
    );

    sqlx::query("select pg_advisory_unlock($1)")
        .bind(MIGRATION_LOCK_KEY)
        .execute(&mut holder)
        .await
        .expect("release the migration lock");
    holder.close().await.expect("close");

    let applied = tokio::time::timeout(Duration::from_secs(30), run_embedded(db.url()))
        .await
        .expect("runner finishes after unlock")
        .expect("migrations applied");
    assert_eq!(applied, expected_versions());

    db.drop().await.expect("drop database");
}

#[tokio::test]
async fn refuses_database_names_without_the_test_prefix() {
    let error = TestDb::open("curved").await.expect_err("guard");
    assert_eq!(
        error.to_string(),
        "Refusing to use database \"curved\": the name must start with \"curved_test\""
    );
}

/// Golden schema parity.
///
/// `tests/fixtures/schema-catalog.txt` was generated once by running the
/// TypeScript runner (`src/adapters/postgres/migrate.ts`) against a throwaway
/// `curved_test_*` database on this local Postgres 18 server, then dumping
/// [`CATALOG_SQL`] and writing the joined lines. The Rust runner must produce
/// the identical catalog; regenerate the fixture only when the schema or
/// Postgres major version changes.
#[tokio::test]
async fn rust_migrated_schema_matches_the_node_golden() {
    let gate = TestDb::create("migrate_catalog")
        .await
        .expect("create migrated database");
    let actual = catalog(&gate).await;
    gate.drop().await.expect("drop database");

    let expected = include_str!("fixtures/schema-catalog.txt");
    assert_eq!(
        actual, expected,
        "schema catalog differs from the Node golden"
    );
}
