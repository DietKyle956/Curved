//! Integration tests for the `xtask arch` workspace checker.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn xtask_binary() -> &'static str {
    env!("CARGO_BIN_EXE_xtask")
}

fn manifest_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the xtask crate lives inside the workspace")
        .to_path_buf()
}

fn run_arch(manifest: &Path) -> Output {
    Command::new(xtask_binary())
        .arg("arch")
        .arg("--manifest-path")
        .arg(manifest)
        .output()
        .expect("failed to run xtask")
}

#[test]
fn accepts_the_real_workspace() {
    let manifest = manifest_root().join("Cargo.toml");
    let output = run_arch(&manifest);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert!(stdout.contains("architecture: ok"), "stdout was: {stdout}");
}

#[test]
fn rejects_a_workspace_missing_required_members() {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let manifest = fixtures.join("incomplete-workspace").join("Cargo.toml");
    let output = run_arch(&manifest);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(
        stderr.contains("missing required crate"),
        "stderr was: {stderr}"
    );
}

#[test]
fn rejects_forbidden_edges() {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let cases: &[(&str, &[&str])] = &[
        (
            "domain-depends-application",
            &["curved-domain", "curved-application"],
        ),
        (
            "application-depends-postgres",
            &["curved-application", "curved-postgres"],
        ),
        ("postgres-depends-http", &["curved-postgres", "curved-http"]),
        ("http-depends-postgres", &["curved-http", "curved-postgres"]),
        ("mcp-depends-cli", &["curved-mcp", "curved-cli"]),
        ("domain-depends-tokio", &["curved-domain", "tokio"]),
    ];

    for &(fixture, needles) in cases {
        let manifest = fixtures.join(fixture).join("Cargo.toml");
        let output = run_arch(&manifest);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert_eq!(
            output.status.code(),
            Some(1),
            "fixture {fixture} should be rejected, stderr: {stderr}"
        );
        for needle in needles {
            assert!(
                stderr.contains(needle),
                "fixture {fixture} stderr should mention `{needle}`, got: {stderr}"
            );
        }
    }
}
