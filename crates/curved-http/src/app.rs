//! The B0 axum application: every request gets a plain 404, optionally after
//! one line of request logging on stdout.
//!
//! API routes, auth, webhooks, SSE, and static assets land in later slices, so
//! the router deliberately has no state and no routes beyond the fallback.

use axum::Router;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::Response;
use tokio::net::TcpListener;

/// Builds the router. `log_requests` mirrors `CURVED_REQUEST_LOG=1`.
pub fn create_app(log_requests: bool) -> Router {
    let router = Router::new().fallback(not_found);
    if log_requests {
        router.layer(middleware::from_fn(log_request))
    } else {
        router
    }
}

/// Serves `app` on `listener` until SIGINT or SIGTERM asks for shutdown.
pub async fn serve(listener: TcpListener, app: Router) -> std::io::Result<()> {
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
}

/// Answers every request with an empty 404.
async fn not_found() -> StatusCode {
    StatusCode::NOT_FOUND
}

/// Logs `<METHOD> <path-without-query> <status>` after the response is built.
async fn log_request(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let response = next.run(request).await;
    println!("{method} {path} {}", response.status().as_u16());
    response
}

/// Completes on either SIGINT or SIGTERM; other platforms fall back to Ctrl-C.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let interrupt = signal(SignalKind::interrupt());
        let terminate = signal(SignalKind::terminate());
        if let (Ok(mut interrupt), Ok(mut terminate)) = (interrupt, terminate) {
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }

    let _ = tokio::signal::ctrl_c().await;
}
