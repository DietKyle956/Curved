//! `GET /api/events`: the server-sent event stream, ported from
//! `src/adapters/sse/stream.ts`.
//!
//! Only the cookie lane authenticates this route: a valid bearer is not a
//! credential here, so a bearer-only request is the same
//! `not_authenticated` 401 as no credentials at all. The subscription is
//! created lazily by the response body, before the first `ready` frame, and
//! dropped with the body so a disconnect releases it exactly once. Frames are
//! exactly `ready`, periodic `ping`, and one `issues_changed` per notification;
//! the first ping arrives one full interval after `ready`, never immediately.

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use axum::response::Response;
use curved_application::AppResult;
use curved_application::ports::{EventListener, Ports, Unsubscribe};
use futures_util::stream;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::{Instant, Interval, interval_at};

use crate::error::route_not_found;
use crate::routes::RequestContext;

/// How often an idle stream emits a `ping` frame (`SSE_PING_INTERVAL_MS`).
/// The first ping is one full interval after `ready`.
pub const SSE_PING_INTERVAL: Duration = Duration::from_secs(25);

const EVENT_STREAM_CONTENT_TYPE: &str = "text/event-stream; charset=utf-8";
const EVENT_STREAM_CACHE_CONTROL: &str = "no-cache, no-transform";

/// The future returned by the subscription factory. Kept behind a box so the
/// stream state does not name the concrete `EventHub` adapter.
type SubscribeFuture = Pin<Box<dyn Future<Output = Result<Unsubscribe, String>> + Send>>;

/// One subscription attempt, owned by the lazy stream start. `FnOnce` because a
/// stream subscribes once.
type Subscribe = Box<dyn FnOnce(EventListener) -> SubscribeFuture + Send>;

/// Returns `None` when this branch is not the events route; a matched branch
/// returns its response, including the constant 404 for a key or non-GET.
pub async fn handle(ctx: &RequestContext<'_>) -> Option<AppResult<Response>> {
    if ctx.resource() != "events" {
        return None;
    }
    // Exactly one segment: `/api/events/` has a present empty key and any
    // other method is the route 404, both before the cookie check.
    if ctx.key().is_some() || ctx.method() != Method::GET {
        return Some(Ok(route_not_found()));
    }

    let ports = ctx.state().ports.as_ref();
    if let Err(error) = crate::auth::resolve_session_actor(ports, ctx.headers()).await {
        return Some(Err(error));
    }

    let ports = Arc::clone(&ctx.state().ports);
    Some(Ok(stream_response(ports, SSE_PING_INTERVAL)))
}

/// The 200 SSE response. The body subscribes before its first frame, so a
/// subscription failure still has the already-fixed 200 status: it is logged
/// and the stream ends, exactly as Node's `start` callback does.
fn stream_response(ports: Arc<dyn Ports>, ping_period: Duration) -> Response {
    let subscribe: Subscribe = Box::new(move |listener| {
        let ports = Arc::clone(&ports);
        Box::pin(async move {
            match ports.hub() {
                Some(hub) => hub
                    .subscribe(listener)
                    .await
                    .map_err(|error| error.to_string()),
                None => Err("event hub is not configured".to_owned()),
            }
        })
    });
    let body = event_stream_body(subscribe, ping_period);

    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static(EVENT_STREAM_CONTENT_TYPE),
    );
    headers.insert(
        CACHE_CONTROL,
        HeaderValue::from_static(EVENT_STREAM_CACHE_CONTROL),
    );
    headers.insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    response
}

/// The frame bytes shared with the TypeScript adapter.
fn ready_frame() -> Bytes {
    Bytes::from_static(b"event: ready\ndata: {}\n\n")
}

fn ping_frame() -> Bytes {
    Bytes::from_static(b"event: ping\ndata: {}\n\n")
}

fn issues_changed_frame(project_id: i32) -> Bytes {
    Bytes::from(format!("event: issues_changed\ndata: {project_id}\n\n"))
}

/// The stream state. `Running` owns the subscription guard, so dropping the
/// response body (a client disconnect or a cancelled request) calls the
/// unsubscribe exactly once.
enum Phase {
    Start {
        subscribe: Subscribe,
        sender: UnboundedSender<i32>,
        receiver: UnboundedReceiver<i32>,
    },
    Running {
        receiver: UnboundedReceiver<i32>,
        ping: Interval,
        subscription: Subscription,
    },
}

/// RAII unsubscribe: the hub returns a boxed closure, and only a `Drop` impl
/// makes the teardown happen when the body disappears.
struct Subscription(Option<Unsubscribe>);

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(unsubscribe) = self.0.take() {
            unsubscribe();
        }
    }
}

/// Builds the response body: subscribe, emit `ready`, then one frame per
/// notification or ping. `subscribe` runs on the first poll, after the headers
/// have gone out, mirroring the Node readable stream's `start`.
fn event_stream_body(subscribe: Subscribe, ping_period: Duration) -> Body {
    let (sender, receiver) = unbounded_channel::<i32>();
    let phases = stream::unfold(
        Phase::Start {
            subscribe,
            sender,
            receiver,
        },
        move |phase| async move {
            match phase {
                Phase::Start {
                    subscribe,
                    sender,
                    receiver,
                } => {
                    // The hub already drops non-decimal and out-of-range
                    // payloads; this listener only forwards the parsed id.
                    let listener: EventListener = Box::new(move |project_id: i32| {
                        let _ = sender.send(project_id);
                    });
                    match subscribe(listener).await {
                        Ok(unsubscribe) => {
                            // One full interval after ready, never immediate.
                            let ping = interval_at(Instant::now() + ping_period, ping_period);
                            Some((
                                Ok::<Bytes, Infallible>(ready_frame()),
                                Phase::Running {
                                    receiver,
                                    ping,
                                    subscription: Subscription(Some(unsubscribe)),
                                },
                            ))
                        }
                        Err(message) => {
                            eprintln!("curved SSE: subscribing to issue events failed: {message}");
                            None
                        }
                    }
                }
                Phase::Running {
                    mut receiver,
                    mut ping,
                    subscription,
                } => {
                    let frame = tokio::select! {
                        event = receiver.recv() => event.map(issues_changed_frame),
                        _ = ping.tick() => Some(ping_frame()),
                    };
                    // A `None` frame means the hub went away; ending drops the
                    // subscription.
                    frame.map(|frame| {
                        (
                            Ok::<Bytes, Infallible>(frame),
                            Phase::Running {
                                receiver,
                                ping,
                                subscription,
                            },
                        )
                    })
                }
            }
        },
    );
    Body::from_stream(phases)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use async_trait::async_trait;
    use curved_application::ports::{EventHub, EventHubStats, PortError};
    use futures_util::FutureExt;
    use http_body_util::BodyExt;
    use tokio::sync::oneshot;

    use super::*;

    /// A stored listener, shared with `emit` so a test can fire it directly.
    type StoredListener = Arc<dyn Fn(i32) + Send + Sync>;

    /// A hub whose listeners are callable from the test and whose unsubscribes
    /// are counted. `gate` delays subscription resolution; `fail` makes it
    /// fail, both to pin the stream's start ordering.
    #[derive(Default)]
    struct FakeHub {
        listeners: Mutex<Vec<StoredListener>>,
        unsubscribes: Arc<AtomicUsize>,
        gate: Mutex<Option<oneshot::Receiver<()>>>,
        fail: AtomicBool,
    }

    impl FakeHub {
        fn gated() -> (Arc<Self>, oneshot::Sender<()>) {
            let (sender, receiver) = oneshot::channel();
            let hub = Arc::new(Self::default());
            *hub.gate.lock().expect("gate") = Some(receiver);
            (hub, sender)
        }

        fn emit(&self, project_id: i32) {
            let listeners: Vec<StoredListener> = self
                .listeners
                .lock()
                .expect("listeners")
                .iter()
                .map(Arc::clone)
                .collect();
            for listener in listeners {
                listener(project_id);
            }
        }
    }

    #[async_trait]
    impl EventHub for FakeHub {
        async fn subscribe(&self, listener: EventListener) -> Result<Unsubscribe, PortError> {
            let gate = self.gate.lock().expect("gate").take();
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            if self.fail.load(Ordering::SeqCst) {
                return Err(PortError::Backend(Box::new(std::io::Error::other(
                    "fake hub failure",
                ))));
            }
            self.listeners
                .lock()
                .expect("listeners")
                .push(Arc::from(listener));
            let unsubscribes = Arc::clone(&self.unsubscribes);
            Ok(Box::new(move || {
                unsubscribes.fetch_add(1, Ordering::SeqCst);
            }))
        }

        fn stats(&self) -> EventHubStats {
            EventHubStats {
                subscribers: self.listeners.lock().expect("listeners").len(),
                clients: 0,
            }
        }

        async fn close(&self) {}
    }

    fn subscribed_body(hub: Arc<FakeHub>, ping_period: Duration) -> Body {
        event_stream_body(
            Box::new(move |listener| {
                let hub = Arc::clone(&hub);
                Box::pin(async move { hub.subscribe(listener).await.map_err(|e| e.to_string()) })
            }),
            ping_period,
        )
    }

    async fn next_frame(body: &mut Body) -> Option<String> {
        let frame = body.frame().await?;
        let frame = frame.expect("a body frame");
        let data = frame.into_data().expect("a data frame");
        Some(String::from_utf8(data.to_vec()).expect("UTF-8 frame"))
    }

    #[tokio::test(start_paused = true)]
    async fn ready_is_sent_only_after_the_subscription_resolves() {
        let (hub, gate) = FakeHub::gated();
        let mut body = subscribed_body(hub, Duration::from_secs(25));

        assert!(
            body.frame().now_or_never().is_none(),
            "no frame before the hub subscription resolves"
        );
        gate.send(()).expect("release the subscription");
        assert_eq!(
            next_frame(&mut body).await.as_deref(),
            Some("event: ready\ndata: {}\n\n")
        );
    }

    #[test]
    fn the_production_ping_interval_is_twenty_five_seconds() {
        assert_eq!(SSE_PING_INTERVAL, Duration::from_secs(25));
    }

    #[tokio::test(start_paused = true)]
    async fn pings_start_one_interval_after_ready() {
        let hub = Arc::new(FakeHub::default());
        let period = Duration::from_secs(25);
        let mut body = subscribed_body(Arc::clone(&hub), period);

        assert_eq!(
            next_frame(&mut body).await.as_deref(),
            Some("event: ready\ndata: {}\n\n")
        );

        tokio::time::advance(period - Duration::from_millis(1)).await;
        assert!(
            body.frame().now_or_never().is_none(),
            "no ping before a full interval has elapsed"
        );

        tokio::time::advance(Duration::from_millis(1)).await;
        assert_eq!(
            next_frame(&mut body).await.as_deref(),
            Some("event: ping\ndata: {}\n\n")
        );
    }

    #[tokio::test]
    async fn notifications_become_issues_changed_frames() {
        let hub = Arc::new(FakeHub::default());
        let mut body = subscribed_body(Arc::clone(&hub), Duration::from_secs(25));

        assert_eq!(
            next_frame(&mut body).await.as_deref(),
            Some("event: ready\ndata: {}\n\n")
        );
        hub.emit(42);
        assert_eq!(
            next_frame(&mut body).await.as_deref(),
            Some("event: issues_changed\ndata: 42\n\n")
        );
    }

    #[tokio::test]
    async fn dropping_the_body_unsubscribes_exactly_once() {
        let hub = Arc::new(FakeHub::default());
        let mut body = subscribed_body(Arc::clone(&hub), Duration::from_secs(25));
        assert_eq!(
            next_frame(&mut body).await.as_deref(),
            Some("event: ready\ndata: {}\n\n")
        );
        assert_eq!(hub.unsubscribes.load(Ordering::SeqCst), 0);

        drop(body);

        assert_eq!(hub.unsubscribes.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_failed_subscription_closes_the_stream_without_ready() {
        let hub = Arc::new(FakeHub::default());
        hub.fail.store(true, Ordering::SeqCst);
        let mut body = subscribed_body(hub, Duration::from_secs(25));

        assert_eq!(next_frame(&mut body).await, None);
    }
}
