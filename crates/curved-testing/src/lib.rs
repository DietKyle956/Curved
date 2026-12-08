//! Shared test support for Curved: `TestDb` with its `curved_test` guard,
//! migrations, and fixtures. Published as a workspace-internal crate only.

use std::env;
use std::fmt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use sqlx::Connection;
use sqlx::PgConnection;

use curved_application::AppError;
use curved_application::ports::TokenCodec;
use curved_application::use_cases::agents::create_agent;
use curved_crypto::Sha256TokenCodec;
use curved_postgres::db::PgStore;
use curved_postgres::migrate::{self, MigrationError};

pub mod support;

/// Base connection used to create and drop throwaway databases.
pub const DEFAULT_TEST_DATABASE_URL: &str = "postgres://curved:curved@127.0.0.1:55432/curved_test";
/// Admin database that exists on every server; never touched by migrations.
pub const ADMIN_DATABASE: &str = "postgres";
/// Every throwaway database name must start with this prefix.
pub const TEST_DATABASE_PREFIX: &str = "curved_test";

/// Tables truncated by [`TestDb::reset`], matching `test/helpers/db.ts`.
const RESET_SQL: &str = "TRUNCATE projects, agents, auth_sessions, passkey_credentials, \
    webauthn_challenges RESTART IDENTITY CASCADE";

/// A throwaway Postgres database whose name is guaranteed to start with
/// `curved_test`, so a misconfiguration can never target real data.
#[derive(Debug, Clone)]
pub struct TestDb {
    name: String,
    url: String,
}

/// Failure to create, migrate, reset, or drop a [`TestDb`].
#[derive(Debug)]
pub enum TestDbError {
    /// The requested database name lacks the `curved_test` prefix.
    Name(String),
    /// An admin or test-database statement failed.
    Sql(sqlx::Error),
    /// The embedded migration runner failed.
    Migration(MigrationError),
    /// Seeding an agent through the application layer failed.
    Agent(AppError),
}

impl fmt::Display for TestDbError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(name) => write!(
                formatter,
                "Refusing to use database \"{name}\": the name must start with \
                 \"{TEST_DATABASE_PREFIX}\""
            ),
            Self::Sql(error) => write!(formatter, "{error}"),
            Self::Migration(error) => write!(formatter, "{error}"),
            Self::Agent(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for TestDbError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Name(_) => None,
            Self::Sql(error) => Some(error),
            Self::Migration(error) => Some(error),
            Self::Agent(error) => Some(error),
        }
    }
}

impl From<sqlx::Error> for TestDbError {
    fn from(error: sqlx::Error) -> Self {
        Self::Sql(error)
    }
}

impl From<MigrationError> for TestDbError {
    fn from(error: MigrationError) -> Self {
        Self::Migration(error)
    }
}

impl TestDb {
    /// `TEST_DATABASE_URL`, defaulting to the local development server.
    pub fn configured_url() -> String {
        env::var("TEST_DATABASE_URL").unwrap_or_else(|_| DEFAULT_TEST_DATABASE_URL.to_owned())
    }

    /// Creates a unique `curved_test_<prefix>_<pid>_<epoch>` database, applies
    /// the embedded migrations, and returns it.
    pub async fn create(prefix: &str) -> Result<Self, TestDbError> {
        Self::open(&unique_name(prefix)).await
    }

    /// Creates `name` when absent and applies the embedded migrations.
    pub async fn open(name: &str) -> Result<Self, TestDbError> {
        let database = Self::open_unmigrated(name).await?;
        migrate::run_embedded(database.url()).await?;
        Ok(database)
    }

    /// Creates a unique empty database without migrating. Migration tests use
    /// this to observe a fresh server state.
    pub async fn create_unmigrated(prefix: &str) -> Result<Self, TestDbError> {
        Self::open_unmigrated(&unique_name(prefix)).await
    }

    /// Creates `name` when absent without applying any migration.
    pub async fn open_unmigrated(name: &str) -> Result<Self, TestDbError> {
        assert_test_database_name(name)?;
        let url = database_url_for(name);

        let mut admin = PgConnection::connect(&admin_url()).await?;
        let existing = sqlx::query("select 1 from pg_database where datname = $1")
            .bind(name)
            .fetch_optional(&mut admin)
            .await?
            .is_some();
        if !existing {
            sqlx::raw_sql(&format!("create database {}", quote_identifier(name)))
                .execute(&mut admin)
                .await?;
        }
        let _ = admin.close().await;

        Ok(Self {
            name: name.to_owned(),
            url,
        })
    }

    /// The database name, always starting with `curved_test`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// A connection string for this database, reusing the configured host,
    /// credentials, and parameters.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// A lazy pool to this database, using the adapter's pool settings.
    ///
    /// Nothing connects until the first query, mirroring
    /// [`curved_postgres::db::connect_lazy`].
    pub fn pool(&self) -> Result<sqlx::PgPool, TestDbError> {
        Ok(curved_postgres::db::connect_lazy(self.url())?)
    }

    /// Opens one connection to the throwaway database.
    pub async fn connect(&self) -> Result<PgConnection, TestDbError> {
        Ok(PgConnection::connect(&self.url).await?)
    }

    /// Runs one or more raw SQL statements against the throwaway database.
    ///
    /// For fixtures whose shape no seed helper covers; callers own the SQL and
    /// should keep it inside `curved_test_*` like any other test data.
    pub async fn execute(&self, sql: &str) -> Result<(), TestDbError> {
        let mut connection = self.connect().await?;
        sqlx::raw_sql(sql).execute(&mut connection).await?;
        let _ = connection.close().await;
        Ok(())
    }

    /// Creates an agent through the application layer and returns its raw
    /// token, for CLI cases that must act as an agent.
    pub async fn seed_agent(&self, name: &str) -> Result<String, TestDbError> {
        let pool = self.pool()?;
        let tokens: Arc<dyn TokenCodec> = Arc::new(Sha256TokenCodec::new());
        let store = PgStore::pool(pool.clone(), tokens);
        let created = create_agent(&store, name)
            .await
            .map_err(TestDbError::Agent)?;
        pool.close().await;
        Ok(created.token)
    }

    /// Inserts one project row, for tests that need a claim target.
    pub async fn seed_project(&self, key: &str, name: &str) -> Result<(), TestDbError> {
        let pool = self.pool()?;
        sqlx::query("insert into projects (key, name) values ($1, $2)")
            .bind(key)
            .bind(name)
            .execute(&pool)
            .await?;
        pool.close().await;
        Ok(())
    }

    /// Inserts one ready (`todo`) issue at `number` under the project with
    /// `project_key` and returns its id. The priority is the golden seed's 3.
    pub async fn seed_issue(
        &self,
        project_key: &str,
        number: i32,
        title: &str,
    ) -> Result<i32, TestDbError> {
        let pool = self.pool()?;
        let key = format!("{project_key}-{number}");
        let id = sqlx::query_scalar(
            "insert into issues (project_id, number, key, title, status, priority) \
             select id, $2, $3, $4, 'todo', 3 from projects where key = $1 returning id",
        )
        .bind(project_key)
        .bind(number)
        .bind(key.as_str())
        .bind(title)
        .fetch_one(&pool)
        .await?;
        pool.close().await;
        Ok(id)
    }

    /// Returns every issue to `todo` with its claim cleared.
    pub async fn reset_issues_to_todo(&self) -> Result<(), TestDbError> {
        let pool = self.pool()?;
        sqlx::query("update issues set status = 'todo', claimed_by = null")
            .execute(&pool)
            .await?;
        pool.close().await;
        Ok(())
    }

    /// The stored `status` and `claimed_by` of the issue with `key`, read
    /// straight from the database so invariants do not depend on the read
    /// model.
    pub async fn issue_state(&self, key: &str) -> Result<(String, Option<String>), TestDbError> {
        let pool = self.pool()?;
        let state = sqlx::query_as("select status, claimed_by from issues where key = $1")
            .bind(key)
            .fetch_one(&pool)
            .await?;
        pool.close().await;
        Ok(state)
    }

    /// The stored `status` and `claimed_by` of the issue with `id`, read
    /// straight from the database.
    pub async fn issue_state_by_id(
        &self,
        id: i32,
    ) -> Result<(String, Option<String>), TestDbError> {
        let pool = self.pool()?;
        let state = sqlx::query_as("select status, claimed_by from issues where id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await?;
        pool.close().await;
        Ok(state)
    }

    /// The newest stored event of the issue with `key`, as
    /// `(kind, actor_type, from_status, to_status, body)`.
    pub async fn last_event(
        &self,
        issue_key: &str,
    ) -> Result<
        (
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
        ),
        TestDbError,
    > {
        let pool = self.pool()?;
        let event = sqlx::query_as(
            "select e.kind, e.actor_type, e.from_status, e.to_status, e.body \
             from issue_events e join issues i on i.id = e.issue_id \
             where i.key = $1 order by e.id desc limit 1",
        )
        .bind(issue_key)
        .fetch_one(&pool)
        .await?;
        pool.close().await;
        Ok(event)
    }

    /// The number of `claim` events stored for the issue with `id`.
    pub async fn claim_event_count(&self, issue_id: i32) -> Result<i64, TestDbError> {
        let pool = self.pool()?;
        let count = sqlx::query_scalar(
            "select count(*) from issue_events where issue_id = $1 and kind = 'claim'",
        )
        .bind(issue_id)
        .fetch_one(&pool)
        .await?;
        pool.close().await;
        Ok(count)
    }

    /// The stored `token_hash` of the agent with `name`, if it exists.
    pub async fn agent_token_hash(&self, name: &str) -> Result<Option<String>, TestDbError> {
        let pool = self.pool()?;
        let hash = sqlx::query_scalar("select token_hash from agents where name = $1")
            .bind(name)
            .fetch_optional(&pool)
            .await?;
        pool.close().await;
        Ok(hash)
    }

    /// The number of stored agents.
    pub async fn agent_count(&self) -> Result<i64, TestDbError> {
        let pool = self.pool()?;
        let count = sqlx::query_scalar("select count(*) from agents")
            .fetch_one(&pool)
            .await?;
        pool.close().await;
        Ok(count)
    }

    /// The number of agents whose stored `token_hash` equals `token_hash`.
    pub async fn agents_with_token_hash(&self, token_hash: &str) -> Result<i64, TestDbError> {
        let pool = self.pool()?;
        let count = sqlx::query_scalar("select count(*) from agents where token_hash = $1")
            .bind(token_hash)
            .fetch_one(&pool)
            .await?;
        pool.close().await;
        Ok(count)
    }

    /// The lowercase SHA-256 hex digest Postgres computes for `value`, matching
    /// the token codec.
    pub async fn sha256_hex(&self, value: &str) -> Result<String, TestDbError> {
        let pool = self.pool()?;
        let digest = sqlx::query_scalar("select encode(sha256(convert_to($1, 'UTF8')), 'hex')")
            .bind(value)
            .fetch_one(&pool)
            .await?;
        pool.close().await;
        Ok(digest)
    }

    /// Truncates every mutable table and restarts identities.
    pub async fn reset(&self) -> Result<(), TestDbError> {
        let mut connection = self.connect().await?;
        let outcome = sqlx::raw_sql(RESET_SQL).execute(&mut connection).await?;
        let _ = connection.close().await;
        let _ = outcome;
        Ok(())
    }

    /// Terminates remaining backends and drops the database.
    #[allow(clippy::should_implement_trait)]
    pub async fn drop(self) -> Result<(), TestDbError> {
        let mut admin = PgConnection::connect(&admin_url()).await?;
        let outcome = async {
            sqlx::query(
                "select pg_terminate_backend(pid)
                 from pg_stat_activity
                 where datname = $1 and pid <> pg_backend_pid()",
            )
            .bind(&self.name)
            .execute(&mut admin)
            .await?;
            sqlx::raw_sql(&format!(
                "drop database if exists {}",
                quote_identifier(&self.name)
            ))
            .execute(&mut admin)
            .await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;
        let _ = admin.close().await;
        Ok(outcome?)
    }
}

/// A unique throwaway database name: `curved_test_<prefix>_<pid>_<epoch>`.
fn unique_name(prefix: &str) -> String {
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{TEST_DATABASE_PREFIX}_{prefix}_{}_{epoch}",
        std::process::id()
    )
}

/// Rejects any name that does not begin with `curved_test`.
pub fn assert_test_database_name(name: &str) -> Result<(), TestDbError> {
    if name.starts_with(TEST_DATABASE_PREFIX) {
        Ok(())
    } else {
        Err(TestDbError::Name(name.to_owned()))
    }
}

/// The connection string for `name` on the configured test server.
pub fn database_url_for(name: &str) -> String {
    replace_database(&TestDb::configured_url(), name)
}

/// The admin connection string for the configured test server.
pub fn admin_url() -> String {
    replace_database(&TestDb::configured_url(), ADMIN_DATABASE)
}

/// Replaces the path component of a URL, keeping scheme, authority, and query.
fn replace_database(url: &str, database: &str) -> String {
    let (scheme, rest) = match url.split_once("://") {
        Some((scheme, rest)) => (format!("{scheme}://"), rest),
        None => (String::new(), url),
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let tail = &rest[authority_end..];
    let suffix = tail
        .find(['?', '#'])
        .map(|index| &tail[index..])
        .unwrap_or("");
    format!("{scheme}{}/{database}{suffix}", &rest[..authority_end])
}

/// Double quotes a Postgres identifier.
fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
