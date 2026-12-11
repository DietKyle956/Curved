//! Newline-delimited UTF-8 JSON-RPC over stdin/stdout.
//!
//! The framing is not rmcp's stock stdio transport: a line whose JSON does not
//! parse is skipped silently, a line that parses but is not a JSON-RPC message
//! writes one `curved mcp: <message>` stderr line and is dropped, a line over
//! 10 MiB closes the transport, and every response is compact JSON plus one
//! newline. Reading happens on a dedicated OS thread so a stdin read can never
//! be cancelled mid-line by the service loop, and so a signal can exit the
//! process while that thread is still parked on stdin.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use rmcp::RoleServer;
use rmcp::service::{RxJsonRpcMessage, TxJsonRpcMessage};
use rmcp::transport::Transport;
use serde_json::error::Category;

/// Framing limit for one buffered burst, matching the TypeScript `ReadBuffer`.
const MAX_BUFFER_BYTES: usize = 10 * 1024 * 1024;

pub struct StdioTransport {
    incoming: tokio::sync::mpsc::Receiver<RxJsonRpcMessage<RoleServer>>,
    stdout: Arc<Mutex<std::io::Stdout>>,
}

impl StdioTransport {
    pub fn new() -> Self {
        let (sender, incoming) = tokio::sync::mpsc::channel(16);
        std::thread::spawn(move || read_lines(sender));
        Self {
            incoming,
            stdout: Arc::new(Mutex::new(std::io::stdout())),
        }
    }
}

impl Default for StdioTransport {
    fn default() -> Self {
        Self::new()
    }
}

/// One parsed line. Invalid JSON is ignored; valid JSON that is not a JSON-RPC
/// message is reported and ignored.
enum Parsed {
    Message(Box<RxJsonRpcMessage<RoleServer>>),
    Skip,
    Diagnostic(String),
}

fn parse_line(line: &[u8]) -> Parsed {
    match serde_json::from_slice::<RxJsonRpcMessage<RoleServer>>(line) {
        Ok(message) => Parsed::Message(Box::new(message)),
        Err(error) => match error.classify() {
            // A line that is not JSON at all: no `id` to correlate, so ignore
            // it the way `JSON.parse` throws a `SyntaxError` and the TS
            // transport drops the line.
            Category::Syntax | Category::Eof | Category::Io => Parsed::Skip,
            // Valid JSON, wrong shape: the TS transport reports this through
            // `onerror` and keeps reading.
            Category::Data => Parsed::Diagnostic(error.to_string()),
        },
    }
}

/// Reads stdin to EOF, feeding whole messages to the service. Runs on its own
/// OS thread: the process can exit without joining it.
fn read_lines(sender: tokio::sync::mpsc::Sender<RxJsonRpcMessage<RoleServer>>) {
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0_u8; 8192];

    loop {
        while let Some(index) = buffer.iter().position(|byte| *byte == b'\n') {
            let mut line: Vec<u8> = buffer.drain(..=index).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            match parse_line(&line) {
                Parsed::Message(message) => {
                    if sender.blocking_send(*message).is_err() {
                        return;
                    }
                }
                Parsed::Skip => {}
                Parsed::Diagnostic(message) => eprintln!("curved mcp: {message}"),
            }
        }

        match input.read(&mut chunk) {
            Ok(0) => {
                // A trailing line without a newline is an incomplete message;
                // dropping it is what the TS read buffer does at EOF.
                return;
            }
            Ok(count) => {
                buffer.extend_from_slice(&chunk[..count]);
                if buffer.len() > MAX_BUFFER_BYTES {
                    eprintln!(
                        "curved mcp: ReadBuffer exceeded maximum size of {MAX_BUFFER_BYTES} bytes"
                    );
                    return;
                }
            }
            Err(error) => {
                eprintln!("curved mcp: {error}");
                return;
            }
        }
    }
}

impl Transport<RoleServer> for StdioTransport {
    type Error = std::io::Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleServer>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        let stdout = Arc::clone(&self.stdout);
        async move {
            let serialized = serde_json::to_string(&item).map_err(std::io::Error::other)?;
            let mut stdout = stdout
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            stdout.write_all(serialized.as_bytes())?;
            stdout.write_all(b"\n")?;
            stdout.flush()?;
            Ok(())
        }
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleServer>> {
        self.incoming.recv().await
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        let stdout = Arc::clone(&self.stdout);
        let mut stdout = stdout
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stdout.flush()
    }
}
