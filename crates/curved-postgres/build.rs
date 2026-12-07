//! Embeds `migrations/*.sql` into the binary.
//!
//! The generated module defines `MIGRATIONS: &[(&str, &str)]` sorted
//! lexicographically by version (the filename without its `.sql` suffix), so
//! the runner never depends on the filesystem or on directory listing order.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let migrations_dir = manifest_dir.join("..").join("..").join("migrations");
    println!("cargo:rerun-if-changed={}", migrations_dir.display());

    let mut migrations = read_migrations(&migrations_dir);
    migrations.sort_by(|left, right| left.0.cmp(&right.0));

    let mut generated = String::from(
        "/// Every migration on disk, version (filename minus `.sql`) and SQL text,\n\
         /// sorted lexicographically by version.\n\
         pub static MIGRATIONS: &[(&str, &str)] = &[\n",
    );
    for (version, path) in &migrations {
        generated.push_str(&format!("    ({:?}, include_str!({:?})),\n", version, path));
    }
    generated.push_str("];\n");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("out dir"));
    fs::write(out_dir.join("migrations.rs"), generated).expect("write embedded migrations");
}

/// Returns `(version, absolute path)` for every regular `*.sql` file.
fn read_migrations(directory: &Path) -> Vec<(String, String)> {
    let entries = fs::read_dir(directory)
        .unwrap_or_else(|error| panic!("read {}: {error}", directory.display()));

    let mut migrations = Vec::new();
    for entry in entries {
        let entry = entry.expect("read migration entry");
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        let Some(version) = file_name.strip_suffix(".sql") else {
            continue;
        };
        if !entry.file_type().expect("migration file type").is_file() {
            continue;
        }
        let path = entry.path();
        println!("cargo:rerun-if-changed={}", path.display());
        migrations.push((version.to_owned(), path.to_string_lossy().into_owned()));
    }
    migrations
}
