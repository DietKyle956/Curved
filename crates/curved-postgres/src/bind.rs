//! Bindings between the Postgres store and the application port aggregates.
//!
//! [`PgStore`] already implements every repository trait, so the [`Store`]
//! implementation here is a thin aggregate over those impls. [`PgTransaction`]
//! adds commit and rollback on top of a transaction-bound store, and
//! [`PgPorts`] is the process-wide [`Ports`] the composition root hands to use
//! cases: a pooled reader, transaction begin, the LISTEN hub, and the WebAuthn
//! engine.
//!
//! A transaction is opened with a bare `BEGIN` on a checked-out pooled
//! connection and finished with `COMMIT` or `ROLLBACK` on that same connection.
//! Keeping the connection itself, rather than a borrowed `sqlx::Transaction`,
//! is what lets [`PgStore`] hold it in its mutex and serve queries through the
//! usual helpers.

use std::sync::Arc;

use async_trait::async_trait;
use curved_application::ports::{
    AgentRepository, AuthSessionRepository, EventHub, FeatureRepository, IssueEventRepository,
    IssueMetaRepository, IssueRepository, LabelRepository, PasskeyRepository, PortError, Ports,
    ProjectRepository, RelationRepository, Store, TokenCodec, TransactionStore,
    WebAuthnChallengeRepository, WebAuthnEngine,
};
use sqlx::PgPool;

use crate::db::{self, PgStore};

/// Every repository bound to the connection source of a [`PgStore`].
///
/// Repositories are implemented directly on [`PgStore`], so each accessor is
/// just the store itself viewed through one port trait.
impl Store for PgStore {
    fn projects(&self) -> &dyn ProjectRepository {
        self
    }

    fn issues(&self) -> &dyn IssueRepository {
        self
    }

    fn features(&self) -> &dyn FeatureRepository {
        self
    }

    fn events(&self) -> &dyn IssueEventRepository {
        self
    }

    fn meta(&self) -> &dyn IssueMetaRepository {
        self
    }

    fn agents(&self) -> &dyn AgentRepository {
        self
    }

    fn labels(&self) -> &dyn LabelRepository {
        self
    }

    fn relations(&self) -> &dyn RelationRepository {
        self
    }

    fn tokens(&self) -> &dyn TokenCodec {
        PgStore::tokens(self)
    }

    fn passkeys(&self) -> &dyn PasskeyRepository {
        self
    }

    fn sessions(&self) -> &dyn AuthSessionRepository {
        self
    }

    fn challenges(&self) -> &dyn WebAuthnChallengeRepository {
        self
    }
}

/// A store bound to one open transaction.
///
/// Use cases drive it through [`TransactionStore`]: every repository accessor
/// delegates to the inner store, and finishing the box commits or rolls back
/// the connection it owns.
pub struct PgTransaction {
    store: PgStore,
}

impl Store for PgTransaction {
    fn projects(&self) -> &dyn ProjectRepository {
        Store::projects(&self.store)
    }

    fn issues(&self) -> &dyn IssueRepository {
        Store::issues(&self.store)
    }

    fn features(&self) -> &dyn FeatureRepository {
        Store::features(&self.store)
    }

    fn events(&self) -> &dyn IssueEventRepository {
        Store::events(&self.store)
    }

    fn meta(&self) -> &dyn IssueMetaRepository {
        Store::meta(&self.store)
    }

    fn agents(&self) -> &dyn AgentRepository {
        Store::agents(&self.store)
    }

    fn labels(&self) -> &dyn LabelRepository {
        Store::labels(&self.store)
    }

    fn relations(&self) -> &dyn RelationRepository {
        Store::relations(&self.store)
    }

    fn tokens(&self) -> &dyn TokenCodec {
        Store::tokens(&self.store)
    }

    fn passkeys(&self) -> &dyn PasskeyRepository {
        Store::passkeys(&self.store)
    }

    fn sessions(&self) -> &dyn AuthSessionRepository {
        Store::sessions(&self.store)
    }

    fn challenges(&self) -> &dyn WebAuthnChallengeRepository {
        Store::challenges(&self.store)
    }
}

#[async_trait]
impl TransactionStore for PgTransaction {
    /// Takes the transaction connection out of the store and commits it.
    ///
    /// A failed commit rolls the connection back before returning, so it never
    /// returns to the pool mid-transaction.
    async fn commit(self: Box<Self>) -> Result<(), PortError> {
        let Some(mut connection) = self.store.into_transaction() else {
            return Err(db::invariant(
                "transaction store is not bound to a connection",
            ));
        };

        match sqlx::query("COMMIT").execute(&mut *connection).await {
            Ok(_) => Ok(()),
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(db::backend(error))
            }
        }
    }

    /// Rolls the transaction back, ignoring a rollback failure as the contract
    /// requires: the connection is about to be discarded either way.
    async fn rollback(self: Box<Self>) {
        if let Some(mut connection) = self.store.into_transaction() {
            let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
        }
    }
}

/// The process-wide [`Ports`] implementation: one pool for readers, one
/// transaction per `begin`, and the shared hub and WebAuthn engine.
pub struct PgPorts {
    pool: PgPool,
    tokens: Arc<dyn TokenCodec>,
    hub: Option<Arc<dyn EventHub>>,
    webauthn: Arc<dyn WebAuthnEngine>,
}

impl PgPorts {
    /// Binds already-constructed collaborators.
    pub fn new(
        pool: PgPool,
        tokens: Arc<dyn TokenCodec>,
        hub: Option<Arc<dyn EventHub>>,
        webauthn: Arc<dyn WebAuthnEngine>,
    ) -> Self {
        Self {
            pool,
            tokens,
            hub,
            webauthn,
        }
    }

    /// Builds the ports from a database URL, opening connections lazily.
    pub fn connect(
        database_url: &str,
        tokens: Arc<dyn TokenCodec>,
        hub: Option<Arc<dyn EventHub>>,
        webauthn: Arc<dyn WebAuthnEngine>,
    ) -> Result<Self, sqlx::Error> {
        let pool = db::connect_lazy(database_url)?;
        Ok(Self::new(pool, tokens, hub, webauthn))
    }

    /// Proves the database is reachable with a trivial query, keeping the
    /// driver error inside this crate.
    pub async fn ping(&self) -> Result<(), PortError> {
        sqlx::query("SELECT 1")
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(db::backend)
    }

    /// Closes the event hub (when one is configured) and then every pooled
    /// connection, refusing new ones.
    ///
    /// Both steps tolerate a repeated call, so a composition root that already
    /// closed the hub during shutdown can still use this as its final teardown.
    pub async fn close(&self) {
        if let Some(hub) = &self.hub {
            hub.close().await;
        }
        self.pool.close().await;
    }
}

#[async_trait]
impl Ports for PgPorts {
    /// A fresh pooled store; reads never own a transaction.
    fn reader(&self) -> Box<dyn Store> {
        Box::new(PgStore::pool(self.pool.clone(), Arc::clone(&self.tokens)))
    }

    /// Checks out one pooled connection and opens a flat transaction on it.
    async fn begin(&self) -> Result<Box<dyn TransactionStore>, PortError> {
        let mut connection = self.pool.acquire().await.map_err(db::backend)?;
        sqlx::query("BEGIN")
            .execute(&mut *connection)
            .await
            .map_err(db::backend)?;

        Ok(Box::new(PgTransaction {
            store: PgStore::tx(connection, Arc::clone(&self.tokens)),
        }))
    }

    fn hub(&self) -> Option<&dyn EventHub> {
        self.hub.as_deref()
    }

    fn webauthn(&self) -> &dyn WebAuthnEngine {
        self.webauthn.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compile-time proof that use cases can move a transaction across await
    /// points, as `Ports::begin` returns it.
    fn _boxed_transaction_is_send(transaction: Box<dyn TransactionStore>) {
        fn requires_send<T: Send>(_: &T) {}
        requires_send(&transaction);
    }
}
