//! Resolves the git revision baked into `curved version`.
//!
//! `CURVED_GIT_SHA` wins when it looks like a revision, so release builds can
//! pin the value without a checkout. Otherwise the nearest repository is asked
//! for `HEAD`, and a missing or unusable repository falls back to `unknown`.

use std::env;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=CURVED_GIT_SHA");
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-changed=../../.git/logs/HEAD");

    let sha = match resolve_sha() {
        Some(sha) => sha,
        None => String::from("unknown"),
    };
    println!("cargo:rustc-env=CURVED_GIT_SHA={sha}");
}

fn resolve_sha() -> Option<String> {
    if let Some(sha) = env::var("CURVED_GIT_SHA")
        .ok()
        .and_then(|value| normalize(&value))
    {
        return Some(sha);
    }

    let manifest_dir = env::var("CARGO_MANIFEST_DIR").ok()?;
    let output = Command::new("git")
        .arg("-C")
        .arg(manifest_dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    normalize(stdout.trim())
}

/// Accepts a 7 to 40 character hexadecimal revision and lowercases it so the
/// output always matches `[0-9a-f]`.
fn normalize(value: &str) -> Option<String> {
    if (7..=40).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Some(value.to_ascii_lowercase())
    } else {
        None
    }
}
