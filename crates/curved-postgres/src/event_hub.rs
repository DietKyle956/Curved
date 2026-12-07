//! LISTEN/NOTIFY event hub, ported from
//! `src/adapters/postgres/event-hub.ts`.
//!
//! One lazily opened dedicated `PgListener` subscribes to `issues_changed`.
//! Postgres sends the decimal project id as the notification payload; every
//! numeric payload fans out to every registered listener. Delivery is a hint
//! only: clients refetch, so duplicates and rare losses are acceptable.
//!
//! A broken connection is retried after exactly one second while subscribers
//! remain, and [`PgEventHub::close`] is idempotent and stops later
//! subscriptions.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use curved_application::ports::{EventHub, EventHubStats, EventListener, PortError, Unsubscribe};
use sqlx::postgres::PgListener;
use tokio::sync::{Mutex as AsyncMutex, watch};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

use crate::db::backend;

/// The Postgres channel carrying a project id whenever its issues change.
pub const ISSUES_CHANGED_CHANNEL: &str = "issues_changed";

/// How long a broken LISTEN connection waits before it is retried.
const RECONNECT_DELAY: Duration = Duration::from_secs(1);

/// Upper bound on how long closing waits for the listener to stop.
const CLIENT_END_TIMEOUT: Duration = Duration::from_secs(1);

/// A registered callback and the id used to remove it.
struct Subscriber {
    id: u64,
    listener: Arc<dyn Fn(i32) + Send + Sync>,
}

/// State shared by the hub handle, the listener task, and unsubscribe
/// closures.
struct HubInner {
    database_url: String,
    closed: AtomicBool,
    subscribers: Mutex<Vec<Subscriber>>,
    next_subscriber_id: AtomicU64,
    /// 1 while a LISTEN connection is owned by the worker, 0 otherwise.
    clients: AtomicUsize,
    worker: Mutex<Option<JoinHandle<()>>>,
    reconnecting: AtomicBool,
    /// Serializes connects; also fences `closed` against a connect in flight.
    connect: AsyncMutex<()>,
    shutdown_tx: watch::Sender<bool>,
    closing: AsyncMutex<()>,
}

impl HubInner {
    fn lock_subscribers(&self) -> MutexGuard<'_, Vec<Subscriber>> {
        self.subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn remove_subscriber(&self, id: u64) {
        self.lock_subscribers().retain(|entry| entry.id != id);
    }

    /// Fans one numeric payload out to every registered listener. Non-numeric
    /// payloads and values outside `int4` are ignored, and a panicking listener
    /// never prevents the others from running.
    fn publish(&self, payload: &str) {
        if payload.is_empty() || !payload.bytes().all(|byte| byte.is_ascii_digit()) {
            return;
        }
        let Ok(project_id) = payload.parse::<i32>() else {
            return;
        };
        let listeners: Vec<Arc<dyn Fn(i32) + Send + Sync>> = self
            .lock_subscribers()
            .iter()
            .map(|entry| Arc::clone(&entry.listener))
            .collect();
        for listener in listeners {
            if catch_unwind(AssertUnwindSafe(|| listener(project_id))).is_err() {
                eprintln!(
                    "curved event hub: subscriber panicked while handling project {project_id}"
                );
            }
        }
    }

    /// Opens the LISTEN connection if no worker owns one yet. Concurrent
    /// subscribers share a single connect.
    async fn ensure_client(self: &Arc<Self>) -> Result<(), PortError> {
        let _gate = self.connect.lock().await;
        if self.is_closed() {
            return Err(closed_error());
        }
        if self.clients.load(Ordering::SeqCst) == 1 {
            return Ok(());
        }
        let mut listener = PgListener::connect(&self.database_url)
            .await
            .map_err(backend)?;
        listener
            .listen(ISSUES_CHANGED_CHANNEL)
            .await
            .map_err(backend)?;
        if self.is_closed() {
            return Err(closed_error());
        }
        self.clients.store(1, Ordering::SeqCst);
        let shutdown = self.shutdown_tx.subscribe();
        let inner = Arc::clone(self);
        let handle = tokio::spawn(async move { inner.run(listener, shutdown).await });
        *self
            .worker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle);
        Ok(())
    }

    /// Retries a failed connect after one second while subscribers remain.
    fn schedule_reconnect(self: &Arc<Self>) {
        if self.is_closed()
            || self.clients.load(Ordering::SeqCst) == 1
            || self.lock_subscribers().is_empty()
            || self.reconnecting.swap(true, Ordering::SeqCst)
        {
            return;
        }
        let inner = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                if inner.is_closed() || inner.lock_subscribers().is_empty() {
                    break;
                }
                sleep(RECONNECT_DELAY).await;
                if inner.is_closed() || inner.lock_subscribers().is_empty() {
                    break;
                }
                match inner.ensure_client().await {
                    Ok(()) => break,
                    Err(error) => eprintln!("curved event hub: reconnect failed: {error}"),
                }
            }
            inner.reconnecting.store(false, Ordering::SeqCst);
        });
    }

    /// Owns the LISTEN connection until it fails or the hub closes.
    async fn run(self: Arc<Self>, mut listener: PgListener, mut shutdown: watch::Receiver<bool>) {
        loop {
            if *shutdown.borrow() {
                break;
            }
            tokio::select! {
                _ = shutdown.changed() => break,
                received = listener.recv() => match received {
                    Ok(notification) => self.publish(notification.payload()),
                    Err(error) => {
                        eprintln!("curved event hub: listener error: {error}");
                        break;
                    }
                },
            }
        }
        self.clients.store(0, Ordering::SeqCst);
        if !self.is_closed() && !self.lock_subscribers().is_empty() {
            self.schedule_reconnect();
        }
    }

    /// Idempotent teardown: mark closed, clear subscribers, stop and join the
    /// worker, and release the LISTEN connection.
    async fn shutdown(&self) {
        let _gate = self.closing.lock().await;
        let connect_gate = self.connect.lock().await;
        self.closed.store(true, Ordering::SeqCst);
        self.shutdown_tx.send_replace(true);
        let worker = self
            .worker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        self.lock_subscribers().clear();
        self.clients.store(0, Ordering::SeqCst);
        drop(connect_gate);
        if let Some(worker) = worker {
            let _ = timeout(CLIENT_END_TIMEOUT, worker).await;
        }
    }
}

/// A closed hub rejects new subscriptions with the TypeScript message.
#[derive(Debug, thiserror::Error)]
#[error("event hub is closed")]
struct ClosedError;

fn closed_error() -> PortError {
    PortError::Backend(Box::new(ClosedError))
}

/// The process-wide fan-out over one dedicated LISTEN connection.
///
/// Construction is cheap and opens no socket; the connection starts on the
/// first successful [`EventHub::subscribe`].
pub struct PgEventHub {
    inner: Arc<HubInner>,
}

impl PgEventHub {
    /// Creates a hub for the given database URL without connecting.
    pub fn new(database_url: impl Into<String>) -> Self {
        let (shutdown_tx, _receiver) = watch::channel(false);
        Self {
            inner: Arc::new(HubInner {
                database_url: database_url.into(),
                closed: AtomicBool::new(false),
                subscribers: Mutex::new(Vec::new()),
                next_subscriber_id: AtomicU64::new(0),
                clients: AtomicUsize::new(0),
                worker: Mutex::new(None),
                reconnecting: AtomicBool::new(false),
                connect: AsyncMutex::new(()),
                shutdown_tx,
                closing: AsyncMutex::new(()),
            }),
        }
    }
}

#[async_trait]
impl EventHub for PgEventHub {
    async fn subscribe(&self, listener: EventListener) -> Result<Unsubscribe, PortError> {
        if self.inner.is_closed() {
            return Err(closed_error());
        }
        let id = self.inner.next_subscriber_id.fetch_add(1, Ordering::SeqCst);
        self.inner.lock_subscribers().push(Subscriber {
            id,
            listener: Arc::from(listener),
        });
        if let Err(error) = self.inner.ensure_client().await {
            self.inner.remove_subscriber(id);
            // Other subscribers stay registered across a failed connect, so
            // retry while anyone is still listening.
            self.inner.schedule_reconnect();
            return Err(error);
        }
        let inner = Arc::clone(&self.inner);
        Ok(Box::new(move || inner.remove_subscriber(id)))
    }

    fn stats(&self) -> EventHubStats {
        EventHubStats {
            subscribers: self.inner.lock_subscribers().len(),
            clients: self.inner.clients.load(Ordering::SeqCst),
        }
    }

    async fn close(&self) {
        self.inner.shutdown().await;
    }
}
