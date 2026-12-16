//! Streamable HTTP mounting for the Curved MCP server.
//!
//! This adapter constructs rmcp's `StreamableHttpService` with a factory that
//! creates an HTTP-mode `McpServer`. Authentication itself is the HTTP
//! adapter's job: the `/mcp` guard resolves either the UI token (human) or an
//! agent bearer token, then inserts the resolved `AuthContext` into request
//! extensions before requests reach rmcp, which moves those extensions into
//! the request context read by the server.

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::Body;
use axum::extract::Request;
use axum::response::Response;
use curved_application::ports::Ports;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use tokio_util::sync::CancellationToken;
use tower::Service;

use crate::server::McpServer;

/// Builds the streamable HTTP MCP service over the shared ports.
pub fn http_service(
    ports: Arc<dyn Ports>,
    allowed_hosts: Vec<String>,
    cancellation_token: CancellationToken,
) -> McpHttpService {
    let service_ports = Arc::clone(&ports);
    let inner = StreamableHttpService::new(
        move || Ok(McpServer::new_http(Arc::clone(&service_ports))),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default()
            .with_allowed_hosts(allowed_hosts)
            .with_cancellation_token(cancellation_token),
    );
    McpHttpService { inner }
}

/// rmcp's service returns its own boxed HTTP body; this wrapper converts it to
/// axum's response type so the router can mount it as an ordinary route.
#[derive(Clone)]
pub struct McpHttpService {
    inner: StreamableHttpService<McpServer, LocalSessionManager>,
}

impl Service<Request> for McpHttpService {
    type Response = Response;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Response, Infallible>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: Request) -> Self::Future {
        let inner = self.inner.clone();
        Box::pin(async move {
            let response = inner.handle(request).await;
            let (parts, body) = response.into_parts();
            let mut out = Response::new(Body::new(body));
            *out.status_mut() = parts.status;
            *out.headers_mut() = parts.headers;
            *out.extensions_mut() = parts.extensions;
            Ok(out)
        })
    }
}
