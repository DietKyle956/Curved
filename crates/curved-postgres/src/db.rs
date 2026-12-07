//! Postgres connection seam: one store type that runs on either the shared
//! pool or an open transaction, the pool construction the composition root
//! uses, and the driver-error helpers repositories need.
//!
//! Repositories never know which arm they are on: every statement goes through
//! [`PgStore::acquire`] or one of the fetch helpers, which select the pool or
//! the mutex-held transaction connection and return rows the caller decodes.
//! SQLSTATE strings and constraint names stay private to this module; only
//! [`PortError`] leaves the crate.

use std::borrow::Cow;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::time::Duration;

use curved_application::ports::{PortError, TokenCodec};
use sqlx::pool::PoolConnection;
use sqlx::postgres::{PgConnection, PgPool, PgPoolOptions, PgQueryResult, PgRow, Postgres};
use sqlx::query::{Query, QueryAs};
use sqlx::{FromRow, IntoArguments};
use tokio::sync::{Mutex, MutexGuard};

/// SQLSTATE for a unique violation.
const UNIQUE_VIOLATION: &str = "23505";

/// Partial unique index fencing one active claim per agent per project.
const ACTIVE_CLAIM_CONSTRAINT: &str = "issues_one_active_claim_per_agent_project";

/// The TypeScript pool uses `max: 10`.
const MAX_CONNECTIONS: u32 = 10;

/// JS `pg` waits indefinitely for a connection; bound the wait instead.
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(30);

/// Idle connections are retired after 10 seconds.
const IDLE_TIMEOUT: Duration = Duration::from_secs(10);

/// The connection a [`PgStore`] holds: either the shared pool or the single
/// connection owned by an open transaction.
pub enum DbConn {
    /// Statements check a connection out of the pool and return it on drop.
    Pool(PgPool),
    /// Statements serialize on the transaction connection the store owns.
    Tx(Mutex<PoolConnection<Postgres>>),
}

/// A store over one connection source plus the token codec every caller needs.
///
/// The same type backs a request-scoped pool store and a transaction-scoped
/// store; only [`DbConn`] differs.
pub struct PgStore {
    conn: DbConn,
    tokens: Arc<dyn TokenCodec>,
}

/// Borrowed access to the connection one statement runs on.
///
/// Dropping the guard returns a pooled connection or releases the transaction
/// mutex, so repositories hold it only for the duration of a query.
pub enum Connection<'a> {
    /// A connection checked out of the pool.
    Pool(PoolConnection<Postgres>),
    /// The lock over the transaction connection.
    Tx(MutexGuard<'a, PoolConnection<Postgres>>),
}

impl Deref for Connection<'_> {
    type Target = PgConnection;

    fn deref(&self) -> &PgConnection {
        match self {
            Connection::Pool(connection) => connection.deref(),
            Connection::Tx(guard) => guard.deref().deref(),
        }
    }
}

impl DerefMut for Connection<'_> {
    fn deref_mut(&mut self) -> &mut PgConnection {
        match self {
            Connection::Pool(connection) => connection.deref_mut(),
            Connection::Tx(guard) => guard.deref_mut().deref_mut(),
        }
    }
}

impl PgStore {
    /// Binds the store to the shared pool.
    pub fn pool(pool: PgPool, tokens: Arc<dyn TokenCodec>) -> Self {
        Self {
            conn: DbConn::Pool(pool),
            tokens,
        }
    }

    /// Binds the store to one open transaction connection.
    pub fn tx(connection: PoolConnection<Postgres>, tokens: Arc<dyn TokenCodec>) -> Self {
        Self {
            conn: DbConn::Tx(Mutex::new(connection)),
            tokens,
        }
    }

    /// The token codec shared with every caller.
    pub fn tokens(&self) -> &dyn TokenCodec {
        self.tokens.as_ref()
    }

    /// Borrows the connection a statement runs on, whichever arm this store
    /// uses.
    pub async fn acquire(&self) -> Result<Connection<'_>, sqlx::Error> {
        match &self.conn {
            DbConn::Pool(pool) => Ok(Connection::Pool(pool.acquire().await?)),
            DbConn::Tx(connection) => Ok(Connection::Tx(connection.lock().await)),
        }
    }

    /// Runs a typed query and collects every row.
    pub async fn fetch_all<'q, O, A>(
        &self,
        query: QueryAs<'q, Postgres, O, A>,
    ) -> Result<Vec<O>, sqlx::Error>
    where
        O: Send + Unpin + for<'r> FromRow<'r, PgRow> + 'q,
        A: Send + IntoArguments<'q, Postgres> + 'q,
    {
        let mut connection = self.acquire().await?;
        query.fetch_all(&mut *connection).await
    }

    /// Runs a typed query and returns the first row, if any.
    pub async fn fetch_optional<'q, O, A>(
        &self,
        query: QueryAs<'q, Postgres, O, A>,
    ) -> Result<Option<O>, sqlx::Error>
    where
        O: Send + Unpin + for<'r> FromRow<'r, PgRow> + 'q,
        A: Send + IntoArguments<'q, Postgres> + 'q,
    {
        let mut connection = self.acquire().await?;
        query.fetch_optional(&mut *connection).await
    }

    /// Runs a typed query that must return exactly one row.
    pub async fn fetch_one<'q, O, A>(
        &self,
        query: QueryAs<'q, Postgres, O, A>,
    ) -> Result<O, sqlx::Error>
    where
        O: Send + Unpin + for<'r> FromRow<'r, PgRow> + 'q,
        A: Send + IntoArguments<'q, Postgres> + 'q,
    {
        let mut connection = self.acquire().await?;
        query.fetch_one(&mut *connection).await
    }

    /// Runs an untyped query and collects every row.
    pub async fn fetch_rows<'q, A>(
        &self,
        query: Query<'q, Postgres, A>,
    ) -> Result<Vec<PgRow>, sqlx::Error>
    where
        A: Send + IntoArguments<'q, Postgres> + 'q,
    {
        let mut connection = self.acquire().await?;
        query.fetch_all(&mut *connection).await
    }

    /// Runs an untyped query and returns the first row, if any.
    pub async fn fetch_row<'q, A>(
        &self,
        query: Query<'q, Postgres, A>,
    ) -> Result<Option<PgRow>, sqlx::Error>
    where
        A: Send + IntoArguments<'q, Postgres> + 'q,
    {
        let mut connection = self.acquire().await?;
        query.fetch_optional(&mut *connection).await
    }

    /// Executes an untyped statement and returns its result counters.
    pub async fn execute<'q, A>(
        &self,
        query: Query<'q, Postgres, A>,
    ) -> Result<PgQueryResult, sqlx::Error>
    where
        A: Send + IntoArguments<'q, Postgres> + 'q,
    {
        let mut connection = self.acquire().await?;
        query.execute(&mut *connection).await
    }

    /// Takes the transaction connection out of a transaction-bound store so
    /// a transaction factory can commit it. Pool stores have no connection to
    /// hand back.
    pub fn into_transaction(self) -> Option<PoolConnection<Postgres>> {
        match self.conn {
            DbConn::Pool(_) => None,
            DbConn::Tx(connection) => Some(connection.into_inner()),
        }
    }
}

/// Builds a lazy pool with the process-wide limits.
///
/// Connections are opened on demand, matching the TypeScript pool constructor.
pub fn connect_lazy(database_url: &str) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(MAX_CONNECTIONS)
        .acquire_timeout(ACQUIRE_TIMEOUT)
        .idle_timeout(IDLE_TIMEOUT)
        .connect_lazy(database_url)
}

/// A SQLx driver failure, kept inside this crate so SQLSTATE strings and
/// constraint names never cross the adapter boundary.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct DbError(#[from] pub sqlx::Error);

impl DbError {
    /// The Postgres SQLSTATE, when the failure came from the database.
    pub(crate) fn sqlstate(&self) -> Option<Cow<'_, str>> {
        match &self.0 {
            sqlx::Error::Database(error) => error.code(),
            _ => None,
        }
    }

    /// The violated constraint name, when Postgres reported one.
    pub(crate) fn constraint(&self) -> Option<&str> {
        match &self.0 {
            sqlx::Error::Database(error) => error.constraint(),
            _ => None,
        }
    }
}

/// Maps a unique violation to `PortError::Duplicate` carrying the service
/// message, and any other failure to `PortError::Backend`.
pub fn duplicate(error: sqlx::Error, message: impl Into<String>) -> PortError {
    let error = DbError(error);
    if matches!(error.sqlstate().as_deref(), Some(UNIQUE_VIOLATION)) {
        PortError::Duplicate(message.into())
    } else {
        PortError::Backend(Box::new(error))
    }
}

/// Maps the active-claim unique index to `PortError::ActiveClaimConflict`; any
/// other failure becomes `PortError::Backend`.
pub fn active_claim_conflict(error: sqlx::Error) -> PortError {
    let error = DbError(error);
    if error.constraint() == Some(ACTIVE_CLAIM_CONSTRAINT) {
        PortError::ActiveClaimConflict
    } else {
        PortError::Backend(Box::new(error))
    }
}

/// Maps any driver failure to `PortError::Backend`.
pub fn backend(error: sqlx::Error) -> PortError {
    PortError::Backend(Box::new(DbError(error)))
}

/// Wraps a repository invariant failure ("insert returned no row") as an
/// internal `PortError::Backend` without inventing a driver error.
pub fn invariant(message: impl Into<String>) -> PortError {
    PortError::Backend(Box::new(RepositoryError::new(message)))
}

/// A repository invariant violation: the statement ran but returned a shape
/// the TypeScript source also treats as an internal error.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct RepositoryError {
    message: String,
}

impl RepositoryError {
    /// Creates the internal error with the given message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}
