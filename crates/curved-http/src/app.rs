//! The Curved HTTP application: a manual dispatcher on axum's fallback, with
//! Node's route tree reproduced by branch rather than by a typed router.
//!
//! `handleApi` splits the raw pathname after `/api/` and matches segments in
//! order. Authentication is resolved lazily inside a matched branch, so an
//! unknown path or method is the constant 404 rather than a 401 or a 405.
//! Read routes live in [`crate::routes`]; the remaining Node branches keep
//! falling through to the same 404 until their slices land.

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::Method;
use axum::http::request::Parts;
use axum::middleware::{self, Next};
use axum::response::Response;
use curved_application::AppResult;
use curved_application::ports::{Ports, WebAuthnConfig};
use std::convert::Infallible;
use std::future::{Future, Ready};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::net::TcpListener;
use tower::{Service, ServiceExt};

use crate::error::{error_response, route_not_found};
use crate::routes::{self, RequestContext};

const API_PREFIX: &str = "/api/";

/// The exact webhook path; a trailing slash is a different, unknown route.
const WEBHOOK_PATH: &str = "/webhooks/github";

/// Process-wide HTTP state. Ports are trait objects so the adapter layer never
/// names PostgreSQL; the UI token and the resolved WebAuthn configuration come
/// from composition.
#[derive(Clone)]
pub struct AppState {
    pub ports: Arc<dyn Ports>,
    pub ui_token: String,
    /// `GITHUB_WEBHOOK_SECRET` exactly as configured; a blank value leaves the
    /// webhook route unavailable.
    pub webhook_secret: String,
    /// Lowercase RP ID and the exact origins a ceremony may come from; legacy
    /// and other-domain passkeys are counted, not treated as usable.
    pub webauthn: WebAuthnConfig,
    /// `COOKIE_SECURE`: whether session cookies carry the `Secure` attribute.
    pub cookie_secure: bool,
    /// Static SPA source: the `CURVED_WEB_DIST` override, the debug `web/dist`
    /// directory, or the release embedded assets.
    pub spa: crate::spa::Spa,
}

/// Builds the router. `log_requests` mirrors `CURVED_REQUEST_LOG=1`.
pub fn create_app(state: AppState, log_requests: bool) -> Router {
    build_app(state, log_requests, None::<McpAuthService<NoMcp>>)
}

/// Builds the router with the MCP service mounted at exact `/mcp`.
///
/// Every method and request to `/mcp` is authenticated with the human UI
/// bearer or agent bearer before reaching the service; the route is matched
/// before the SPA fallback. The caller supplies an already-constructed MCP
/// service so the HTTP adapter never imports the MCP adapter.
pub fn create_app_with_mcp<S>(state: AppState, log_requests: bool, mcp: S) -> Router
where
    S: Service<Request, Response = Response, Error = Infallible> + Clone + Send + Sync + 'static,
    S::Future: Send + 'static,
{
    let guarded = McpAuthService {
        state: state.clone(),
        inner: mcp,
    };
    build_app(state, log_requests, Some(guarded))
}

fn build_app<S>(state: AppState, log_requests: bool, mcp: Option<McpAuthService<S>>) -> Router
where
    S: Service<Request, Response = Response, Error = Infallible> + Clone + Send + Sync + 'static,
    S::Future: Send + 'static,
{
    let mut router = Router::new();
    if let Some(mcp) = mcp {
        router = router.route_service("/mcp", mcp);
    }
    let router = router.fallback(fallback).with_state(state);
    if log_requests {
        router.layer(middleware::from_fn(log_request))
    } else {
        router
    }
}

/// Authenticates `/mcp` with the human UI bearer or agent bearer, attaches the
/// resolved [`AuthContext`] to the request extensions, then forwards the
/// request unchanged so rmcp can read the same Authorization header from the
/// injected request parts.
#[derive(Clone)]
struct McpAuthService<S> {
    state: AppState,
    inner: S,
}

impl<S> Service<Request> for McpAuthService<S>
where
    S: Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = Response;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Response, Infallible>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut request: Request) -> Self::Future {
        let state = self.state.clone();
        let inner = self.inner.clone();
        Box::pin(async move {
            let auth = match crate::auth::resolve_mcp_bearer(
                state.ports.as_ref(),
                &state.ui_token,
                request.headers(),
            )
            .await
            {
                Ok(auth) => auth,
                Err(error) => return Ok(error_response(&error)),
            };
            request.extensions_mut().insert(auth);
            match inner.oneshot(request).await {
                Ok(response) => Ok(response),
                Err(never) => match never {},
            }
        })
    }
}

/// A placeholder service type for the no-MCP `create_app` builder; it is never
/// mounted on a route.
#[derive(Clone)]
struct NoMcp;

impl Service<Request> for NoMcp {
    type Response = Response;
    type Error = Infallible;
    type Future = Ready<Result<Response, Infallible>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, _request: Request) -> Self::Future {
        std::future::ready(Ok(route_not_found()))
    }
}

/// Serves `app` on `listener` until `shutdown` resolves, then drains it.
///
/// Signal handling belongs to the composition root: it must close the event
/// hub first, so open streams end before the server drains.
pub async fn serve<F>(listener: TcpListener, app: Router, shutdown: F) -> std::io::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
}

/// Entrypoint for every request: the exact `/webhooks/github` path uses the
/// webhook handler, `/api` and `/api/...` use the API dispatcher, top-level
/// GET/HEAD serves the built SPA, and every other method is the constant route
/// 404.
async fn fallback(State(state): State<AppState>, request: Request) -> Response {
    // `Request<Body>` is not `Sync`, so a shared reference cannot be held
    // across an await. `Parts` is; the body moves into the request context,
    // where only a route that parses JSON takes it.
    let (parts, body) = request.into_parts();
    let path = parts.uri.path();
    if path == WEBHOOK_PATH {
        return finish(crate::webhook::handle(&state, &parts, body).await);
    }
    if path == "/api" || path.starts_with(API_PREFIX) {
        return handle_api(state, &parts, body).await;
    }
    // `/apiX` is not `/api`; it is a client-side route and falls through here,
    // exactly like `app.ts`'s GET/HEAD branch.
    if parts.method == Method::GET || parts.method == Method::HEAD {
        return state.spa.serve(&parts.method, path);
    }
    route_not_found()
}

/// Reproduces `handleApi`'s path split and module order.
async fn handle_api(state: AppState, parts: &Parts, body: Body) -> Response {
    let path = parts.uri.path();
    // JavaScript clamps an out-of-range slice start, so `/api` yields the same
    // single empty segment as `/api/`.
    let tail = path.strip_prefix(API_PREFIX).unwrap_or("");
    let segments: Vec<&str> = tail.split('/').collect();
    let context = RequestContext::new(
        &state,
        &parts.method,
        path,
        &segments,
        parts.uri.query().unwrap_or(""),
        &parts.headers,
        body,
    );

    // Node checks events, session, passkeys, me, projects (features nested),
    // issues, ready, then claims. Modules not in this slice return `None`, so
    // their paths keep the constant 404 without an auth lookup.
    if let Some(result) = crate::sse::handle(&context).await {
        return finish(result);
    }
    if let Some(result) = routes::session::handle(&context).await {
        return finish(result);
    }
    if let Some(result) = routes::passkeys::handle(&context).await {
        return finish(result);
    }
    if let Some(result) = routes::me::handle(&context).await {
        return finish(result);
    }
    if let Some(result) = routes::projects::handle(&context).await {
        return finish(result);
    }
    if let Some(result) = routes::features::handle(&context).await {
        return finish(result);
    }
    if let Some(result) = routes::issues::handle(&context).await {
        return finish(result);
    }
    if let Some(result) = routes::ready::handle(&context).await {
        return finish(result);
    }
    if let Some(result) = routes::claims::handle(&context).await {
        return finish(result);
    }

    route_not_found()
}

fn finish(result: AppResult<Response>) -> Response {
    match result {
        Ok(response) => response,
        Err(error) => error_response(&error),
    }
}

/// Logs `<METHOD> <path-without-query> <status>` after the response is built.
async fn log_request(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let response = next.run(request).await;
    println!("{method} {path} {}", response.status().as_u16());
    response
}
