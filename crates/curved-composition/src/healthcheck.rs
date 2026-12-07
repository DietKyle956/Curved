//! `curved healthcheck`: probes the local HTTP server by asking for the
//! project list with the UI token.
//!
//! The probe is synchronous on purpose: it runs before the async runtime is
//! built and must fail closed without performing any network I/O when the
//! token is missing or malformed.

use std::env;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::process::ExitCode;
use std::time::Duration;

const PORT_ENV: &str = "PORT";
const TOKEN_ENV: &str = "CURVED_UI_TOKEN";
const DEFAULT_PORT: u16 = 4747;
const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_RESPONSE_BYTES: u64 = 8192;

/// Probes the server and reports success only on a 2xx response.
pub fn run_healthcheck() -> ExitCode {
    match probe() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("curved healthcheck: {message}");
            ExitCode::FAILURE
        }
    }
}

fn probe() -> Result<(), String> {
    let port = read_port()?;
    let token = read_token()?;

    let address = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, TIMEOUT)
        .map_err(|error| format!("could not connect to {address}: {error}"))?;
    stream
        .set_read_timeout(Some(TIMEOUT))
        .map_err(|error| format!("could not configure the connection: {error}"))?;
    stream
        .set_write_timeout(Some(TIMEOUT))
        .map_err(|error| format!("could not configure the connection: {error}"))?;

    let request = format!(
        "GET /api/projects HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Authorization: Bearer {token}\r\n\
         Connection: close\r\n\
         \r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|error| format!("could not send the request: {error}"))?;

    let mut response = Vec::new();
    stream
        .take(MAX_RESPONSE_BYTES)
        .read_to_end(&mut response)
        .map_err(|error| format!("could not read the response: {error}"))?;

    let status = parse_status(&response)?;
    if (200..=299).contains(&status) {
        Ok(())
    } else {
        Err(format!("server returned HTTP {status}"))
    }
}

fn read_port() -> Result<u16, String> {
    match env::var(PORT_ENV) {
        Ok(value) => value
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or_else(|| String::from("PORT must be a number between 1 and 65535")),
        Err(env::VarError::NotPresent) => Ok(DEFAULT_PORT),
        Err(env::VarError::NotUnicode(_)) => {
            Err(String::from("PORT must be a number between 1 and 65535"))
        }
    }
}

fn read_token() -> Result<String, String> {
    match env::var(TOKEN_ENV) {
        Ok(token) if !token.trim().is_empty() => {
            if token.contains(['\r', '\n']) {
                Err(format!("{TOKEN_ENV} must not contain a newline"))
            } else {
                Ok(token)
            }
        }
        _ => Err(format!("{TOKEN_ENV} is not set")),
    }
}

fn parse_status(response: &[u8]) -> Result<u16, String> {
    let text = String::from_utf8_lossy(response);
    let mut parts = text.lines().next().unwrap_or_default().split_whitespace();
    let protocol = parts.next();
    let status = parts.next();
    match (protocol, status) {
        (Some(protocol), Some(status)) if protocol.starts_with("HTTP/") => status
            .parse::<u16>()
            .map_err(|_| String::from("received an invalid HTTP response")),
        _ => Err(String::from("received an invalid HTTP response")),
    }
}
