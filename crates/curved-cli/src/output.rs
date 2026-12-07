//! Stdout writers shared by every command. Output is locked, written whole,
//! and flushed so callers never interleave.

use std::io::Write;

use crate::error::CliResult;

/// Writes `text` verbatim to stdout and flushes.
pub fn write_stdout(text: &str) -> CliResult<()> {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    lock.write_all(text.as_bytes())?;
    lock.flush()?;
    Ok(())
}

/// Writes `value` as two-space-indented JSON followed by a newline.
pub fn print_json<T: serde::Serialize>(value: &T) -> CliResult<()> {
    let mut text = serde_json::to_string_pretty(value)
        .map_err(|error| crate::error::CliError::Other(error.to_string()))?;
    text.push('\n');
    write_stdout(&text)
}
