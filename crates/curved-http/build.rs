//! Embeds `web/dist` into release binaries.
//!
//! Release builds (`PROFILE == "release"`) walk the built SPA and emit
//! `OUT_DIR/embedded_spa.rs`, defining a lexicographically sorted
//! `EMBEDDED_FILES: &[(&str, &[u8])]` from `include_bytes!`. Debug builds emit
//! the same empty slice so the crate always compiles; they read `web/dist` from
//! disk at request time instead.
//!
//! A release build without `web/dist` is an error with the command needed to
//! build the SPA, rather than a binary that can only answer 503.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let dist_dir = manifest_dir.join("..").join("..").join("web").join("dist");
    println!("cargo:rerun-if-changed={}", dist_dir.display());

    let mut files = Vec::new();
    if env::var("PROFILE").as_deref() == Ok("release") {
        if dist_dir.is_dir() {
            collect(&dist_dir, &dist_dir, &mut files);
        } else {
            panic!(
                "crates/curved-http: release builds embed the web UI, but {} is missing. \
                 Run `npm run build:web` first to build the SPA into web/dist.",
                dist_dir.display()
            );
        }
    }
    files.sort_by(|left, right| left.0.cmp(&right.0));

    let mut generated = String::from(
        "/// The embedded web UI: relative path and bytes, sorted by path.\n\
         pub(crate) static EMBEDDED_FILES: &[(&str, &[u8])] = &[\n",
    );
    for (relative, path) in &files {
        generated.push_str(&format!("    ({relative:?}, include_bytes!({path:?})),\n"));
    }
    generated.push_str("];\n");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("out dir"));
    fs::write(out_dir.join("embedded_spa.rs"), generated).expect("write embedded spa");
}

/// Walks `directory`, pushing `(relative path, absolute path)` for every file.
fn collect(root: &Path, directory: &Path, files: &mut Vec<(String, String)>) {
    let entries = fs::read_dir(directory)
        .unwrap_or_else(|error| panic!("read {}: {error}", directory.display()));

    for entry in entries {
        let entry =
            entry.unwrap_or_else(|error| panic!("read entry in {}: {error}", directory.display()));
        let path = entry.path();
        println!("cargo:rerun-if-changed={}", path.display());
        let file_type = entry
            .file_type()
            .unwrap_or_else(|error| panic!("file type for {}: {error}", path.display()));
        if file_type.is_dir() {
            collect(root, &path, files);
        } else if path.is_file() {
            let relative = path
                .strip_prefix(root)
                .unwrap_or_else(|error| panic!("strip {}: {error}", path.display()))
                .to_string_lossy()
                .replace('\\', "/");
            files.push((relative, path.to_string_lossy().into_owned()));
        }
    }
}
