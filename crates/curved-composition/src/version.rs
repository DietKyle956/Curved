//! `curved version`: the package version plus the revision baked at build time.

/// Formats the `curved version` line, without the trailing newline.
pub fn version_line() -> String {
    format!("{}+{}", env!("CARGO_PKG_VERSION"), env!("CURVED_GIT_SHA"))
}
