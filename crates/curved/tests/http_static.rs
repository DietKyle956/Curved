//! Binary-level contract for the static SPA adapter.
//!
//! Every case starts the real `curved serve` binary against a freshly migrated
//! throwaway database and a temporary dist directory injected through
//! `CURVED_WEB_DIST`, so the assertions pin what a browser or Caddy sees:
//! status, headers, and exact bytes. The expected behavior mirrors
//! `src/adapters/static/spa.ts` and `docs/rust-rewrite/02-http-parity.md`
//! section 7.

mod http_support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use curved_testing::TestDb;
use http_support::*;

const INDEX: &str = concat!(
    "<!doctype html><html><body><div id=\"root\">curved spa shell</div>",
    "</body></html>"
);
const ASSET: &str = "console.log('app');";
const INDEX_CONTENT_TYPE: &str = "text/html; charset=utf-8";
const IMMUTABLE: &str = "public, max-age=31536000, immutable";
const NO_CACHE: &str = "no-cache";
const NOT_FOUND: &str = "Not found\n";
const TEXT_PLAIN: &str = "text/plain; charset=utf-8";
const BUILD_INSTRUCTION: &str = "The web UI is not built: web/dist/index.html is missing. \
Run `npm run build` to build the web UI into web/dist.\n";

/// One fixture file served from the dist root.
struct Fixture {
    path: &'static str,
    body: &'static str,
    content_type: &'static str,
}

const FIXTURES: &[Fixture] = &[
    Fixture {
        path: "style.css",
        body: "body{color:red}",
        content_type: "text/css; charset=utf-8",
    },
    Fixture {
        path: "icon.svg",
        body: "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
        content_type: "image/svg+xml",
    },
    Fixture {
        path: "data.json",
        body: "{\"ok\":true}",
        content_type: "application/json; charset=utf-8",
    },
    Fixture {
        path: "pixel.png",
        body: "png-bytes",
        content_type: "image/png",
    },
    Fixture {
        path: "favicon.ico",
        body: "ico-bytes",
        content_type: "image/x-icon",
    },
    Fixture {
        path: "font.woff2",
        body: "woff2-bytes",
        content_type: "font/woff2",
    },
    Fixture {
        path: "app.js.map",
        body: "{\"version\":3}",
        content_type: "application/json; charset=utf-8",
    },
    Fixture {
        path: "blob.xyz",
        body: "opaque-bytes",
        content_type: "application/octet-stream",
    },
];

/// A temporary dist directory removed when the test ends.
struct Dist {
    dir: PathBuf,
}

impl Dist {
    /// Builds a fixture with an index, one asset, and one file per extension.
    fn created(label: &str) -> Self {
        let dir = unique_path(label);
        fs::create_dir_all(dir.join("assets")).expect("create the dist fixture");
        write_file(&dir.join("index.html"), INDEX);
        write_file(&dir.join("assets/app-abc123.js"), ASSET);
        for fixture in FIXTURES {
            write_file(&dir.join(fixture.path), fixture.body);
        }
        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Dist {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn unique_path(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after the epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "curved-http-static-{label}-{}-{nanos}",
        std::process::id()
    ))
}

fn write_file(path: &Path, body: &str) {
    fs::write(path, body).unwrap_or_else(|error| panic!("write {}: {error}", path.display()));
}

fn header<'a>(response: &'a HttpResponse, name: &str) -> Option<&'a str> {
    response.header(name)
}

fn assert_header(response: &HttpResponse, name: &str, expected: &str) {
    assert_eq!(
        header(response, name),
        Some(expected),
        "{name} mismatch on {:?}; headers: {:?}",
        response.status,
        response.headers
    );
}

/// Asserts a 200 file response: content type, cache policy, explicit length,
/// and exact body bytes.
fn assert_file(response: &HttpResponse, content_type: &str, cache_control: &str, body: &str) {
    assert_eq!(response.status, 200, "body: {:?}", response.body);
    assert_header(response, "content-type", content_type);
    assert_header(response, "cache-control", cache_control);
    assert_eq!(
        header(response, "content-length"),
        Some(body.len().to_string().as_str()),
        "content-length mismatch for a {} byte body",
        body.len()
    );
    assert_eq!(response.body, body);
}

/// Asserts the served index: HTML, `no-cache`, and the shell bytes.
fn assert_index(response: &HttpResponse) {
    assert_file(response, INDEX_CONTENT_TYPE, NO_CACHE, INDEX);
}

fn serve(db: &TestDb, dist: &Dist) -> Server {
    Server::start_with(
        db,
        ServerOptions {
            web_dist: Some(dist.path().to_path_buf()),
            ..ServerOptions::default()
        },
    )
}

#[tokio::test]
async fn serves_index_and_assets() {
    let db = fresh_db("static_files").await;
    let dist = Dist::created("files");
    let server = serve(&db, &dist);

    let index = server.request("GET", "/", &[], None);
    assert_index(&index);

    let head = server.request("HEAD", "/", &[], None);
    assert_eq!(head.status, 200);
    assert_header(&head, "content-type", INDEX_CONTENT_TYPE);
    assert_header(&head, "cache-control", NO_CACHE);
    assert_header(&head, "content-length", INDEX.len().to_string().as_str());
    assert_eq!(head.body, "", "HEAD must not send a body");

    let asset = server.request("GET", "/assets/app-abc123.js", &[], None);
    assert_file(&asset, "text/javascript; charset=utf-8", IMMUTABLE, ASSET);

    let asset_head = server.request("HEAD", "/assets/app-abc123.js", &[], None);
    assert_eq!(asset_head.status, 200);
    assert_header(
        &asset_head,
        "content-type",
        "text/javascript; charset=utf-8",
    );
    assert_header(&asset_head, "cache-control", IMMUTABLE);
    assert_header(
        &asset_head,
        "content-length",
        ASSET.len().to_string().as_str(),
    );
    assert_eq!(asset_head.body, "", "HEAD must not send a body");
}

#[tokio::test]
async fn falls_back_to_index_for_missing_files_and_client_routes() {
    let db = fresh_db("static_fallback").await;
    let dist = Dist::created("fallback");
    let server = serve(&db, &dist);

    for path in ["/assets/missing.js", "/projects/TAC", "/apiX"] {
        let response = server.request("GET", path, &[], None);
        assert_index(&response);
        assert_header(
            &response,
            "content-length",
            INDEX.len().to_string().as_str(),
        );
    }
}

#[tokio::test]
async fn rejects_unsafe_paths_with_plain_text_404() {
    let db = fresh_db("static_unsafe").await;
    let dist = Dist::created("unsafe");
    let server = serve(&db, &dist);

    for path in [
        "/%2e%2e%2fpackage.json",
        "/a/../package.json",
        "/./index.html",
        "/assets/app%00.js",
        "/assets/app%5C.js",
    ] {
        let response = server.request("GET", path, &[], None);
        assert_eq!(response.status, 404, "path {path}: {:?}", response.body);
        assert_header(&response, "content-type", TEXT_PLAIN);
        assert_eq!(header(&response, "cache-control"), None, "path {path}");
        assert_eq!(response.body, NOT_FOUND, "path {path}");

        let head = server.request("HEAD", path, &[], None);
        assert_eq!(head.status, 404, "HEAD path {path}");
        assert_header(&head, "content-type", TEXT_PLAIN);
        assert_eq!(header(&head, "cache-control"), None, "HEAD path {path}");
        assert_eq!(head.body, "", "HEAD path {path} must not send a body");
    }
}

#[tokio::test]
async fn top_level_post_is_the_route_not_found_json() {
    let db = fresh_db("static_post").await;
    let dist = Dist::created("post");
    let server = serve(&db, &dist);

    let response = server.request("POST", "/", &[], None);
    assert_json(&response, 404, &route_not_found());
}

#[tokio::test]
async fn extension_map_drives_content_type() {
    let db = fresh_db("static_ext").await;
    let dist = Dist::created("extensions");
    let server = serve(&db, &dist);

    for fixture in FIXTURES {
        let response = server.request("GET", &format!("/{}", fixture.path), &[], None);
        assert_file(&response, fixture.content_type, NO_CACHE, fixture.body);
    }
}

#[tokio::test]
async fn missing_build_returns_the_build_instruction() {
    let db = fresh_db("static_nobuild").await;
    // Never created: the server must not find a dist directory there.
    let missing = unique_path("missing-build");

    let server = Server::start_with(
        &db,
        ServerOptions {
            web_dist: Some(missing),
            ..ServerOptions::default()
        },
    );

    let response = server.request("GET", "/", &[], None);
    assert_eq!(response.status, 503);
    assert_header(&response, "content-type", TEXT_PLAIN);
    assert_header(&response, "cache-control", "no-store");
    assert_eq!(response.body, BUILD_INSTRUCTION);

    let head = server.request("HEAD", "/", &[], None);
    assert_eq!(head.status, 503);
    assert_header(&head, "content-type", TEXT_PLAIN);
    assert_header(&head, "cache-control", "no-store");
    assert_eq!(head.body, "", "HEAD must not send a body");
}

#[tokio::test]
async fn serves_the_real_web_dist_byte_for_byte() {
    let web_dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/dist");
    let Ok(expected) = fs::read(web_dist.join("index.html")) else {
        return; // No local build to compare against.
    };

    let db = fresh_db("static_real").await;
    let server = Server::start_with(
        &db,
        ServerOptions {
            web_dist: Some(web_dist),
            ..ServerOptions::default()
        },
    );

    let response = server.request("GET", "/", &[], None);
    assert_eq!(response.status, 200);
    assert_header(&response, "content-type", INDEX_CONTENT_TYPE);
    assert_header(&response, "cache-control", NO_CACHE);
    assert_eq!(
        header(&response, "content-length"),
        Some(expected.len().to_string().as_str())
    );
    assert_eq!(
        response.body.as_bytes(),
        expected.as_slice(),
        "the served index must be the built file verbatim"
    );
}

/// A release binary embeds `web/dist` at compile time, so it serves the shell
/// from an empty working directory with no `CURVED_WEB_DIST` set.
#[cfg(not(debug_assertions))]
#[tokio::test]
async fn embedded_dist_serves_without_a_directory() {
    let web_dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/dist");
    if !web_dist.join("index.html").exists() {
        return; // The embedded snapshot is checked against the local build.
    }

    let db = fresh_db("static_embed").await;
    let server = Server::start(&db);

    let response = server.request("GET", "/", &[], None);
    assert_eq!(response.status, 200);
    assert_header(&response, "content-type", INDEX_CONTENT_TYPE);
    assert!(
        response.body.contains("id=\"root\""),
        "embedded index missing the app shell: {:?}",
        response.body
    );
}
