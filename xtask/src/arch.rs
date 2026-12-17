//! Table driven workspace architecture checker.
//!
//! The checker loads the workspace manifest with `cargo metadata --no-deps` so
//! that `metadata.packages` is exactly the set of workspace members, then
//! validates every member's declared dependencies (normal, development, and
//! build) against the dependency matrix in `ARCH.md`.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::ExitCode;

use cargo_metadata::{DependencyKind, Metadata, MetadataCommand};

/// Dependency policy for one workspace member.
struct Rule {
    /// Workspace crates this member may depend on.
    internal: &'static [&'static str],
    /// Crates this member may depend on as normal or build dependencies.
    external: &'static [&'static str],
    /// Crates this member may depend on as development dependencies.
    dev_external: &'static [&'static str],
}

/// Crates every build of the workspace must contain.
const REQUIRED_MEMBERS: &[&str] = &[
    "curved-domain",
    "curved-application",
    "curved-crypto",
    "curved-webauthn",
    "curved-github",
    "curved-postgres",
    "curved-http",
    "curved-mcp",
    "curved-cli",
    "curved-composition",
    "curved-testing",
    "curved",
    "xtask",
];

/// Loads the workspace and reports the architecture verdict.
pub fn check(manifest_path: &Path) -> ExitCode {
    let metadata = match MetadataCommand::new()
        .no_deps()
        .manifest_path(manifest_path.to_path_buf())
        .exec()
    {
        Ok(metadata) => metadata,
        Err(error) => {
            eprintln!("error: failed to read cargo metadata: {error}");
            return ExitCode::FAILURE;
        }
    };

    if validate(&metadata) {
        println!("architecture: ok");
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Returns true when every workspace member respects the dependency matrix.
fn validate(metadata: &Metadata) -> bool {
    let members: BTreeSet<&str> = metadata
        .packages
        .iter()
        .map(|package| package.name.as_str())
        .collect();
    let mut valid = true;

    let mut missing: Vec<&str> = REQUIRED_MEMBERS
        .iter()
        .copied()
        .filter(|name| !members.contains(name))
        .collect();
    if !missing.is_empty() {
        missing.sort_unstable();
        eprintln!(
            "error: workspace is missing required crate(s): {}",
            missing.join(", ")
        );
        valid = false;
    }

    for package in &metadata.packages {
        let Some(rule) = rule_for(&package.name) else {
            eprintln!(
                "error: {} is a workspace member the architecture checker does not classify",
                package.name
            );
            valid = false;
            continue;
        };

        for dependency in &package.dependencies {
            let dependency_name = dependency.name.as_str();
            let is_member = members.contains(dependency_name);
            let allowed = if is_member {
                rule.internal.contains(&dependency_name)
            } else if dependency.kind == DependencyKind::Development {
                rule.dev_external.contains(&dependency_name)
            } else {
                rule.external.contains(&dependency_name)
            };

            if allowed {
                continue;
            }

            valid = false;
            let kind = kind_name(&dependency.kind);
            eprintln!(
                "error: {} -> {} ({}) is not an allowed dependency",
                package.name, dependency_name, kind
            );
        }
    }

    valid
}

/// Returns the crate policy for `crate_name`, or `None` when unclassified.
#[rustfmt::skip]
fn rule_for(crate_name: &str) -> Option<Rule> {
    let rule = match crate_name {
        "curved-domain" => Rule {
            internal: &[],
            external: &["serde"],
            dev_external: &["serde_json"],
        },
        "curved-application" => Rule {
            internal: &["curved-domain"],
            external: &["async-trait", "chrono", "serde_json"],
            dev_external: &[],
        },
        "curved-crypto" => Rule {
            internal: &["curved-application"],
            external: &["async-trait", "base64", "getrandom", "hex", "sha2", "subtle"],
            dev_external: &[],
        },
        "curved-webauthn" => Rule {
            internal: &["curved-application", "curved-domain"],
            external: &[
                "async-trait",
                "base64",
                "ciborium",
                "ed25519-dalek",
                "getrandom",
                "ml-dsa",
                "p256",
                "rsa",
                "serde_json",
                "sha2",
            ],
            dev_external: &["chrono", "tokio"],
        },
        "curved-github" => Rule {
            internal: &["curved-domain", "curved-crypto"],
            external: &["hmac", "sha2", "hex", "serde_json"],
            dev_external: &[],
        },
        "curved-postgres" => Rule {
            internal: &["curved-application", "curved-domain"],
            external: &["async-trait", "chrono", "sqlx", "tokio", "thiserror"],
            dev_external: &[],
        },
        "curved-http" => Rule {
            internal: &["curved-application", "curved-domain", "curved-crypto", "curved-github"],
            external: &[
                "axum",
                "futures-util",
                "http-body-util",
                "serde",
                "serde_json",
                "tokio",
                "tokio-util",
                "tower",
                "tower-http",
                "tracing",
                "percent-encoding",
            ],
            dev_external: &["async-trait", "tokio"],
        },
        "curved-mcp" => Rule {
            internal: &["curved-application", "curved-crypto", "curved-domain"],
            external: &["axum", "rmcp", "serde", "serde_json", "tokio", "tokio-util", "tower", "tracing"],
            dev_external: &[],
        },
        "curved-cli" => Rule {
            internal: &["curved-application", "curved-domain"],
            external: &["clap", "reqwest", "serde", "serde_json", "tokio"],
            dev_external: &[],
        },
        "curved-composition" => Rule {
            internal: &[
                "curved-domain",
                "curved-application",
                "curved-crypto",
                "curved-webauthn",
                "curved-github",
                "curved-postgres",
                "curved-http",
                "curved-mcp",
                "curved-cli",
            ],
            external: &["dotenvy", "tokio", "tokio-util", "tracing-subscriber", "thiserror"],
            dev_external: &[],
        },
        "curved-testing" => Rule {
            internal: &["curved-domain", "curved-application", "curved-crypto", "curved-postgres"],
            external: &["async-trait", "sqlx", "tokio", "tempfile", "serde_json"],
            dev_external: &[],
        },
        "curved" => Rule {
            internal: &["curved-composition", "curved-testing"],
            external: &["anyhow", "tokio"],
            dev_external: &[
                "assert_cmd",
                "base64",
                "ciborium",
                "ed25519-dalek",
                "predicates",
                "serde_json",
                "sha2",
                "tokio",
            ],
        },
        "xtask" => Rule {
            internal: &["curved-domain"],
            external: &["cargo_metadata"],
            dev_external: &[],
        },
        _ => return None,
    };
    Some(rule)
}

/// Human readable dependency kind for diagnostics.
fn kind_name(kind: &DependencyKind) -> &'static str {
    if *kind == DependencyKind::Normal {
        "normal"
    } else if *kind == DependencyKind::Development {
        "dev"
    } else if *kind == DependencyKind::Build {
        "build"
    } else {
        "unknown"
    }
}
