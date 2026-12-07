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

/// Async runtimes and database crates that must never reach the domain crate.
const FORBIDDEN_DOMAIN_CRATES: &[&str] = &[
    "tokio",
    "async-std",
    "smol",
    "futures",
    "async-trait",
    "sqlx",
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

            let forbidden_domain_dependency = package.name.as_str() == "curved-domain"
                && !is_member
                && is_forbidden_domain_crate(dependency_name);
            if forbidden_domain_dependency {
                eprintln!(
                    "error: curved-domain -> {} ({}) is an async runtime or database crate, and curved-domain must never depend on one",
                    dependency_name, kind
                );
            }
        }
    }

    valid
}

/// Returns the crate policy for `crate_name`, or `None` when unclassified.
#[rustfmt::skip]
fn rule_for(crate_name: &str) -> Option<Rule> {
    let rule = match crate_name {
        "curved-domain" => Rule { internal: &[], external: &["serde"], dev_external: &[] },
        "curved-application" => Rule { internal: &["curved-domain"], external: &[], dev_external: &[] },
        "curved-crypto" => Rule { internal: &["curved-application"], external: &[], dev_external: &[] },
        "curved-webauthn" => Rule { internal: &["curved-application"], external: &[], dev_external: &[] },
        "curved-github" => Rule {
            internal: &["curved-domain", "curved-crypto"],
            external: &["hmac", "sha2", "hex", "serde_json"],
            dev_external: &[],
        },
        "curved-postgres" => Rule { internal: &["curved-application", "curved-domain"], external: &[], dev_external: &[] },
        "curved-http" => Rule {
            internal: &["curved-application", "curved-domain", "curved-crypto", "curved-github"],
            external: &[],
            dev_external: &[],
        },
        "curved-mcp" => Rule { internal: &["curved-application", "curved-domain"], external: &[], dev_external: &[] },
        "curved-cli" => Rule { internal: &["curved-application", "curved-domain"], external: &[], dev_external: &[] },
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
            external: &[],
            dev_external: &[],
        },
        "curved-testing" => Rule {
            internal: &["curved-domain", "curved-application", "curved-crypto", "curved-postgres"],
            external: &["sqlx", "tokio", "tempfile", "serde_json"],
            dev_external: &[],
        },
        "curved" => Rule {
            internal: &["curved-composition"],
            external: &["anyhow", "tokio"],
            dev_external: &["assert_cmd", "predicates"],
        },
        "xtask" => Rule { internal: &[], external: &["cargo_metadata"], dev_external: &[] },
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

/// Returns true for runtime or database crates the domain crate must avoid.
fn is_forbidden_domain_crate(crate_name: &str) -> bool {
    FORBIDDEN_DOMAIN_CRATES.contains(&crate_name)
}
