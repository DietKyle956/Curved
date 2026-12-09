//! The `rmcp` server handler and the stdio lifecycle.

use std::borrow::Cow;
use std::sync::{Arc, LazyLock};

use curved_application::ports::Ports;
use rmcp::ErrorData;
use rmcp::RoleServer;
use rmcp::ServerHandler;
use rmcp::ServiceExt;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, Implementation, InitializeResult, ListToolsResult,
    PaginatedRequestParams, ProtocolVersion, ServerCapabilities, Tool,
};
use rmcp::service::{RequestContext, ServerInitializeError};

use crate::handlers;
use crate::specs;
use crate::transport::StdioTransport;

/// The Curved MCP server: the tool table plus the port bundle and the agent
/// token captured once at startup.
pub struct McpServer {
    ports: Arc<dyn Ports>,
    agent_token: String,
    tools: Arc<Vec<Tool>>,
}

impl McpServer {
    pub fn new(ports: Arc<dyn Ports>, agent_token: String) -> Self {
        Self {
            ports,
            agent_token,
            tools: specs::build_tools(),
        }
    }
}

/// The legacy handshake versions the TypeScript server accepts, newest first is
/// irrelevant: `initialize` echoes the client's request when present, and an
/// unsupported request falls back to `2025-11-25`.
fn supported_versions() -> &'static [ProtocolVersion] {
    static VERSIONS: LazyLock<Vec<ProtocolVersion>> = LazyLock::new(|| {
        // rmcp has no constant for the pre-2025 `2024-10-07` revision; build it
        // through the string form the wire uses.
        let legacy = serde_json::from_str::<ProtocolVersion>("\"2024-10-07\"")
            .expect("2024-10-07 is a valid protocol version string");
        vec![
            ProtocolVersion::V_2024_11_05,
            legacy,
            ProtocolVersion::V_2025_03_26,
            ProtocolVersion::V_2025_06_18,
            ProtocolVersion::V_2025_11_25,
        ]
    });
    VERSIONS.as_slice()
}

impl ServerHandler for McpServer {
    fn get_info(&self) -> InitializeResult {
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_tool_list_changed()
            .build();
        let mut info = InitializeResult::new(capabilities);
        // The fallback for an unsupported `initialize.protocolVersion` is the
        // newest version that still has the handshake.
        info.protocol_version = ProtocolVersion::V_2025_11_25;
        info.server_info = Implementation::new("curved", "0.0.0");
        info
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(supported_versions())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(
            self.tools.as_slice().to_vec(),
        ))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools
            .iter()
            .find(|tool| tool.name.as_ref() == name)
            .cloned()
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let args = request.arguments.unwrap_or_default();
        let result = handlers::dispatch(
            request.name.as_ref(),
            &args,
            self.ports.as_ref(),
            &self.agent_token,
        )
        .await?;
        Ok(result.into())
    }
}

/// Serves MCP over stdio until stdin ends or the process is asked to stop.
///
/// A clean stdin EOF before any handshake (the `curved mcp < /dev/null` case)
/// is a normal shutdown, not a startup failure.
pub async fn serve(server: McpServer) -> Result<(), String> {
    let transport = StdioTransport::new();
    // Keep one shutdown future for both phases so a signal during the
    // handshake is a clean exit instead of the default disposition.
    let mut shutdown = Box::pin(shutdown_signal());

    let running = tokio::select! {
        result = server.serve(transport) => match result {
            Ok(running) => running,
            Err(ServerInitializeError::ConnectionClosed(_) | ServerInitializeError::Cancelled) => {
                return Ok(());
            }
            Err(error) => return Err(error.to_string()),
        },
        _ = &mut shutdown => return Ok(()),
    };

    let cancellation = running.cancellation_token();
    let outcome = tokio::select! {
        outcome = running.waiting() => outcome,
        _ = &mut shutdown => {
            // Dropping the running service cancels its loop; the pool is the
            // caller's to close.
            cancellation.cancel();
            return Ok(());
        }
    };

    match outcome {
        Ok(_) => Ok(()),
        Err(error) => Err(format!("the MCP service failed: {error}")),
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut interrupt = signal(SignalKind::interrupt()).expect("install the SIGINT handler");
        let mut terminate = signal(SignalKind::terminate()).expect("install the SIGTERM handler");
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
