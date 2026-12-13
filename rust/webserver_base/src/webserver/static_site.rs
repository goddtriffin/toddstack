//! A built static site (a Vite or esbuild `dist/`), served from memory.
//!
//! Read once at boot, so the filesystem is never touched while serving and a production image can run read-only.
//! Every file is a `GET` route at its own path, `/` is `index.html`, and anything else is the server's 404.
//!
//! Not for streaming media: there is no `Range` support, so Safari will not play a `<video>` or `<audio>` served from
//! here. Short sound effects that are fetched whole (Web Audio, `decodeAudioData`) are fine.
//!
//! Loading rules: a file name must be plain URL-safe ASCII (`A-Z a-z 0-9 - . _ ~`), or the load fails naming the file;
//! anything under a dot-directory (`.vite/`) is never served; symlinks are skipped, never followed.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::get;

use super::state::WebServerState;

/// A content-hashed file never changes under its name, so it is cached for a year.
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

/// Everything else is revalidated on every load (a cheap `304` through the `ETag`), so a deploy reaches visitors at
/// once.
const REVALIDATE: &str = "no-cache";

/// Why a static site could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum StaticSiteError {
    /// A file or directory could not be read.
    #[error("failed to read `{}`", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    /// A file name that cannot be a route or is not plain URL-safe ASCII.
    #[error(
        "`{name}` cannot be served: file names must be URL-safe ASCII (letters, digits, `-`, `.`, `_`, `~`); rename it"
    )]
    InvalidName { name: String },

    /// `.vite/manifest.json` exists but is not a Vite manifest.
    #[error("`{}` is not a valid Vite manifest", path.display())]
    Manifest {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    /// There is no `index.html`: the site has not been built.
    #[error("`{}/index.html` is missing: build the site first", dist.display())]
    MissingIndex { dist: PathBuf },
}

/// One file, ready to send.
#[derive(Debug)]
struct File {
    body: Bytes,
    content_type: &'static str,
    cache_control: &'static str,
    etag: HeaderValue,
}

impl File {
    fn new(name: &str, body: Vec<u8>, hashed: bool) -> Self {
        let etag: String = format!("\"{:016x}\"", fnv1a(&body));
        Self {
            content_type: content_type(name),
            cache_control: if hashed { IMMUTABLE } else { REVALIDATE },
            etag: HeaderValue::from_str(&etag).unwrap_or_else(|_| HeaderValue::from_static("\"\"")),
            body: Bytes::from(body),
        }
    }

    /// `304` when the visitor already holds exactly this file, else the file.
    fn respond(&self, request_headers: &HeaderMap) -> Response {
        let fresh: bool = request_headers
            .get(header::IF_NONE_MATCH)
            .and_then(|value: &HeaderValue| value.to_str().ok())
            .is_some_and(|value: &str| {
                value
                    .split(',')
                    .map(|candidate: &str| candidate.trim().trim_start_matches("W/"))
                    .any(|candidate: &str| {
                        candidate == "*" || candidate.as_bytes() == self.etag.as_bytes()
                    })
            });

        let mut response: Response = if fresh {
            let mut response: Response = Response::new(Body::empty());
            *response.status_mut() = StatusCode::NOT_MODIFIED;
            response
        } else {
            let mut response: Response = Response::new(Body::from(self.body.clone()));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static(self.content_type),
            );
            response
        };
        let headers: &mut HeaderMap = response.headers_mut();
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(self.cache_control),
        );
        headers.insert(header::ETAG, self.etag.clone());
        response
    }
}

/// The whole of a built site, by URL path.
#[derive(Debug)]
pub struct StaticSite {
    files: BTreeMap<String, Arc<File>>,
}

impl StaticSite {
    /// Reads every file under `dist`.
    ///
    /// # Errors
    ///
    /// [`StaticSiteError`] if `dist` cannot be read, has no `index.html`, holds a file whose name is not URL-safe
    /// ASCII, or has an unparsable `.vite/manifest.json`.
    ///
    /// Files listed as outputs in `.vite/manifest.json` are the only ones cached as immutable; without a manifest a
    /// strict name check decides (see `is_content_hashed`). Symlinks are skipped and dot-directories are never served.
    pub fn load(dist: &Path) -> Result<Self, StaticSiteError> {
        let manifest: Option<BTreeSet<String>> = read_manifest(dist)?;
        let mut files: BTreeMap<String, Arc<File>> = BTreeMap::new();
        let mut directories: Vec<PathBuf> = vec![dist.to_path_buf()];

        while let Some(directory) = directories.pop() {
            let entries: std::fs::ReadDir =
                std::fs::read_dir(&directory).map_err(|source: io::Error| {
                    StaticSiteError::Read {
                        path: directory.clone(),
                        source,
                    }
                })?;
            for entry in entries {
                let entry: std::fs::DirEntry =
                    entry.map_err(|source: io::Error| StaticSiteError::Read {
                        path: directory.clone(),
                        source,
                    })?;
                let path: PathBuf = entry.path();
                let file_type: std::fs::FileType =
                    entry
                        .file_type()
                        .map_err(|source: io::Error| StaticSiteError::Read {
                            path: path.clone(),
                            source,
                        })?;
                if file_type.is_symlink() {
                    continue;
                }
                if file_type.is_dir() {
                    if !entry.file_name().to_string_lossy().starts_with('.') {
                        directories.push(path);
                    }
                    continue;
                }
                let Ok(relative) = path.strip_prefix(dist) else {
                    continue;
                };
                let name: String = relative.to_string_lossy().replace('\\', "/");
                if !is_valid_name(&name) {
                    return Err(StaticSiteError::InvalidName { name });
                }
                let body: Vec<u8> =
                    std::fs::read(&path).map_err(|source: io::Error| StaticSiteError::Read {
                        path: path.clone(),
                        source,
                    })?;
                files.insert(
                    format!("/{name}"),
                    Arc::new(File::new(
                        &name,
                        body,
                        is_content_hashed(&name, manifest.as_ref()),
                    )),
                );
            }
        }

        let index: Arc<File> =
            files
                .get("/index.html")
                .cloned()
                .ok_or_else(|| StaticSiteError::MissingIndex {
                    dist: dist.to_path_buf(),
                })?;
        files.insert(String::from("/"), index);

        Ok(Self { files })
    }

    /// The URL paths this site serves, sorted.
    #[must_use]
    pub fn paths(&self) -> Vec<&str> {
        self.files.keys().map(String::as_str).collect()
    }

    /// One `GET` route per file.
    pub(super) fn routes<S>(&self) -> Router<WebServerState<S>>
    where
        S: Clone + Send + Sync + 'static,
    {
        let mut router: Router<WebServerState<S>> = Router::new();
        for (path, file) in &self.files {
            let file: Arc<File> = Arc::clone(file);
            router = router.route(
                path,
                get(move |headers: HeaderMap| {
                    let file: Arc<File> = Arc::clone(&file);
                    async move { file.respond(&headers) }
                }),
            );
        }
        router
    }
}

/// The media type for `name`, by extension. A browser refuses a module script or worker that is not JavaScript, and
/// `.wasm` must be `application/wasm` to compile while streaming.
fn content_type(name: &str) -> &'static str {
    let extension: String = name
        .rsplit_once('.')
        .map_or_default(|(_, extension): (&str, &str)| extension.to_ascii_lowercase());
    match extension.as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "wasm" => "application/wasm",
        "webmanifest" => "application/manifest+json",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "mp3" => "audio/mpeg",
        "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "m4a" => "audio/mp4",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        _ => "application/octet-stream",
    }
}

/// Every output file a Vite manifest lists (`file`, `css`, `assets`), or `None` when there is no manifest.
fn read_manifest(dist: &Path) -> Result<Option<BTreeSet<String>>, StaticSiteError> {
    let path: PathBuf = dist.join(".vite").join("manifest.json");
    let bytes: Vec<u8> = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(StaticSiteError::Read { path, source }),
    };
    let manifest: BTreeMap<String, ManifestEntry> =
        serde_json::from_slice(&bytes).map_err(|source: serde_json::Error| {
            StaticSiteError::Manifest {
                path: path.clone(),
                source,
            }
        })?;
    let mut outputs: BTreeSet<String> = BTreeSet::new();
    for entry in manifest.into_values() {
        outputs.extend(entry.file);
        outputs.extend(entry.css);
        outputs.extend(entry.assets);
    }
    Ok(Some(outputs))
}

/// The output fields of one Vite manifest entry.
#[derive(Debug, serde::Deserialize)]
struct ManifestEntry {
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    css: Vec<String>,
    #[serde(default)]
    assets: Vec<String>,
}

/// Whether every path segment is plain URL-safe ASCII, which also rules out anything axum would read as a route
/// (`{`, `}`, a leading `:` or `*`) or a percent-encoding question.
fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.split('/').all(|segment: &str| {
            !segment.is_empty()
                && segment.bytes().all(|byte: u8| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
                })
        })
}

/// Whether the file name carries a hash of its contents.
///
/// With a Vite manifest, exactly the files it lists. Without one, a deliberately narrow guess: the stem ends in a
/// dash and exactly eight base64url characters holding at least one digit and at least one letter
/// (`assets/index-D2PMriYY.css`, `chunk-AIPD2Z4A.js`). A hashed file wrongly treated as unhashed costs only a `304`;
/// the reverse would pin a stale file for a year, so `level-complete.mp3` and `tile-00000001.bin` are not matched.
fn is_content_hashed(name: &str, manifest: Option<&BTreeSet<String>>) -> bool {
    if let Some(outputs) = manifest {
        return outputs.contains(name);
    }
    let file: &str = name.rsplit('/').next().unwrap_or(name);
    let Some((stem, _extension)) = file.rsplit_once('.') else {
        return false;
    };
    // The last eight characters, after a dash: Vite's base64url hash can itself hold a dash.
    let split: usize = stem.len().saturating_sub(9);
    if stem.len() < 10
        || stem.as_bytes().get(split) != Some(&b'-')
        || !stem.is_char_boundary(split + 1)
    {
        return false;
    }
    let hash: &str = &stem[split + 1..];
    hash.bytes()
        .all(|byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        && hash.bytes().any(|byte: u8| byte.is_ascii_digit())
        && hash.bytes().any(|byte: u8| byte.is_ascii_alphabetic())
}

/// FNV-1a: fixed and dependency-free, so the same bytes give the same `ETag` in every build.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |hash: u64, byte: &u8| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundler_hashed_names_are_recognised() {
        assert!(is_content_hashed("assets/index-D2PMriYY.css", None));
        assert!(is_content_hashed("assets/earth-512-CY1m-qIS.png", None));
        assert!(is_content_hashed("script/chunk-AIPD2Z4A.js", None));
    }

    #[test]
    fn fixed_names_are_never_cached_for_a_year() {
        for name in [
            "assets/sim-worker.js",
            "game.js",
            "index.html",
            "maps/ho-chi-minh-city.bin",
            "script/main.js",
            "assets/level-complete.mp3",
            "assets/sfx-gameover.ogg",
            "maps/tile-00000001.bin",
            "assets/index-12345678.css",
            "assets/index-D2PMriY.css",
            "assets/index-D2PMriYYY.css",
        ] {
            assert!(!is_content_hashed(name, None), "{name}");
        }
    }

    #[test]
    fn with_a_manifest_only_its_outputs_are_hashed() {
        let manifest: BTreeSet<String> = ["assets/index-D2PMriYY.js", "assets/logo.svg"]
            .into_iter()
            .map(String::from)
            .collect();
        assert!(is_content_hashed(
            "assets/index-D2PMriYY.js",
            Some(&manifest)
        ));
        assert!(is_content_hashed("assets/logo.svg", Some(&manifest)));
        assert!(!is_content_hashed(
            "assets/other-D2PMriYY.js",
            Some(&manifest)
        ));
    }

    #[test]
    fn names_that_cannot_be_routes_are_invalid() {
        for name in [
            "a/{b}.js",
            "a{.js",
            "}.js",
            "x/:id",
            ":id",
            "*rest",
            "a/*b",
            "caf\u{e9}.png",
            "a b.png",
            "a%20b",
            "a//b",
            "a?.js",
        ] {
            assert!(!is_valid_name(name), "{name}");
        }
        for name in ["index.html", "assets/index-D2PMriYY.css", "a_b~c.d/e.f"] {
            assert!(is_valid_name(name), "{name}");
        }
    }

    #[test]
    fn new_media_types() {
        assert_eq!("font/ttf", content_type("a.ttf"));
        assert_eq!("font/otf", content_type("a.otf"));
        assert_eq!("audio/ogg", content_type("a.opus"));
        assert_eq!("audio/mp4", content_type("a.m4a"));
        assert_eq!("model/gltf-binary", content_type("a.glb"));
        assert_eq!("model/gltf+json", content_type("a.gltf"));
    }

    #[test]
    fn media_types_cover_scripts_workers_wasm_and_binary_data() {
        assert_eq!("text/javascript; charset=utf-8", content_type("game.js"));
        assert_eq!(
            "text/javascript; charset=utf-8",
            content_type("assets/sim-worker.js")
        );
        assert_eq!("application/wasm", content_type("x.wasm"));
        assert_eq!("application/octet-stream", content_type("maps/a.bin"));
        assert_eq!("application/json", content_type("maps/index.json"));
        assert_eq!("audio/mpeg", content_type("audio/coin.mp3"));
    }

    #[test]
    fn the_etag_hash_is_stable() {
        assert_eq!(0xaf63_dc4c_8601_ec8c, fnv1a(b"a"));
    }

    mod serving {
        use axum::body::Body;
        use axum::http::{Request, StatusCode, header};
        use tower::ServiceExt;

        use crate::Environment;
        use crate::webserver::{SecurityHeaders, Shutdown, WebServer};

        use super::*;

        fn dist(name: &str) -> PathBuf {
            let dir: PathBuf =
                std::env::temp_dir().join(format!("wsb-static-{name}-{}", std::process::id()));
            drop(std::fs::remove_dir_all(&dir));
            std::fs::create_dir_all(dir.join("assets")).expect("a directory");
            std::fs::create_dir_all(dir.join("maps")).expect("a directory");
            std::fs::write(dir.join("index.html"), "<!doctype html>").expect("a file");
            std::fs::write(dir.join("game.js"), "export {}").expect("a file");
            std::fs::write(dir.join("assets/sim-worker.js"), "self.onmessage=()=>{}")
                .expect("a file");
            std::fs::write(dir.join("assets/index-D2PMriYY.css"), "a{}").expect("a file");
            std::fs::write(dir.join("maps/a.bin"), [0_u8, 1, 2]).expect("a file");
            dir
        }

        fn router(dist: &Path) -> Router {
            WebServer::new("127.0.0.1", 0, Environment::Local)
                .security_headers(SecurityHeaders::new().cross_origin_isolation())
                .static_site(dist)
                .expect("a site")
                .into_router(Shutdown::manual())
                .expect("a router")
        }

        async fn get_path(router: &Router, path: &str, etag: Option<&str>) -> Response {
            let mut request = Request::get(path);
            if let Some(etag) = etag {
                request = request.header(header::IF_NONE_MATCH, etag);
            }
            router
                .clone()
                .oneshot(request.body(Body::empty()).expect("a request"))
                .await
                .expect("infallible")
        }

        fn header_of(response: &Response, name: &str) -> String {
            response
                .headers()
                .get(name)
                .expect("the header")
                .to_str()
                .expect("ascii")
                .to_owned()
        }

        #[tokio::test]
        async fn every_file_is_served_with_its_type_caching_and_isolation() {
            let router: Router = router(&dist("served"));
            let cases: [(&str, &str, &str); 5] = [
                ("/", "text/html; charset=utf-8", "no-cache"),
                ("/game.js", "text/javascript; charset=utf-8", "no-cache"),
                (
                    "/assets/sim-worker.js",
                    "text/javascript; charset=utf-8",
                    "no-cache",
                ),
                ("/maps/a.bin", "application/octet-stream", "no-cache"),
                (
                    "/assets/index-D2PMriYY.css",
                    "text/css; charset=utf-8",
                    IMMUTABLE,
                ),
            ];
            for (path, content_type, cache_control) in cases {
                let response: Response = get_path(&router, path, None).await;
                assert_eq!(StatusCode::OK, response.status(), "{path}");
                assert_eq!(content_type, header_of(&response, "content-type"), "{path}");
                assert_eq!(
                    cache_control,
                    header_of(&response, "cache-control"),
                    "{path}"
                );
                assert_eq!(
                    "same-origin",
                    header_of(&response, "cross-origin-opener-policy"),
                    "{path}"
                );
                assert_eq!(
                    "require-corp",
                    header_of(&response, "cross-origin-embedder-policy"),
                    "{path}"
                );
            }
        }

        #[tokio::test]
        async fn a_matching_etag_is_a_304_and_an_unknown_path_is_a_404() {
            let router: Router = router(&dist("etag"));
            let etag: String = header_of(&get_path(&router, "/game.js", None).await, "etag");
            assert_eq!(
                StatusCode::NOT_MODIFIED,
                get_path(&router, "/game.js", Some(&etag)).await.status()
            );
            assert_eq!(
                StatusCode::NOT_FOUND,
                get_path(&router, "/nope", None).await.status()
            );
        }

        #[test]
        fn an_unroutable_name_is_a_boot_error_naming_the_file() {
            for bad in ["a{b}.js", "caf\u{e9}.png"] {
                let dir: PathBuf = dist("badname");
                std::fs::write(dir.join(bad), "x").expect("a file");
                let error: StaticSiteError = StaticSite::load(&dir).expect_err("bad name");
                assert!(matches!(error, StaticSiteError::InvalidName { .. }));
                assert!(error.to_string().contains(bad), "{error}");
            }
        }

        #[test]
        fn a_manifest_decides_caching_and_dot_directories_are_not_served() {
            let dir: PathBuf = dist("manifest");
            std::fs::create_dir_all(dir.join(".vite")).expect("a directory");
            std::fs::write(
                dir.join(".vite/manifest.json"),
                r#"{"index.html":{"file":"assets/index-D2PMriYY.js","css":["assets/index-D2PMriYY.css"],"assets":["assets/logo.svg"]}}"#,
            )
            .expect("a file");
            std::fs::write(dir.join("assets/index-D2PMriYY.js"), "x").expect("a file");
            std::fs::write(dir.join("assets/logo.svg"), "<svg/>").expect("a file");
            std::fs::write(dir.join("assets/level-complete.mp3"), "x").expect("a file");
            let site: StaticSite = StaticSite::load(&dir).expect("a site");
            let cache = |path: &str| site.files[path].cache_control;
            assert_eq!(IMMUTABLE, cache("/assets/index-D2PMriYY.js"));
            assert_eq!(IMMUTABLE, cache("/assets/index-D2PMriYY.css"));
            assert_eq!(IMMUTABLE, cache("/assets/logo.svg"));
            assert_eq!(REVALIDATE, cache("/assets/level-complete.mp3"));
            assert!(
                !site
                    .paths()
                    .iter()
                    .any(|path: &&str| path.contains(".vite"))
            );
        }

        #[cfg(unix)]
        #[test]
        fn symlinks_are_skipped() {
            let dir: PathBuf = dist("symlink");
            std::os::unix::fs::symlink(dir.join("game.js"), dir.join("link.js")).expect("a link");
            let site: StaticSite = StaticSite::load(&dir).expect("a site");
            assert!(!site.paths().contains(&"/link.js"));
            assert!(site.paths().contains(&"/game.js"));
        }

        #[test]
        fn a_missing_index_is_a_boot_error_naming_the_directory() {
            let dir: PathBuf = dist("missing");
            std::fs::remove_file(dir.join("index.html")).expect("removed");
            let error: StaticSiteError = StaticSite::load(&dir).expect_err("no index");
            assert!(matches!(error, StaticSiteError::MissingIndex { .. }));
            assert!(error.to_string().contains("index.html"));
        }
    }
}
