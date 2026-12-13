//! The web server builder.

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::traces::UpstreamFailure;
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use tokio::net::TcpListener;
use tower_http::CompressionLevel;
use tower_http::LatencyUnit;
use tower_http::classify::{
    ClassifiedResponse, ClassifyResponse, MakeClassifier, NeverClassifyEos, ServerErrorsAsFailures,
    ServerErrorsFailureClass,
};
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
use tower_http::trace::{DefaultOnResponse, TraceLayer};
use tracing::{Level, error, info, instrument, warn};

use crate::env;
use crate::environment::Environment;

use super::connections::{self, ConnectionLimits};
use super::error::WebServerError;
use super::shutdown::{AppShutdown, DEFAULT_DRAIN_TIMEOUT, Shutdown};
use super::state::{StateParts, WebServerState};
use super::static_site::StaticSite;
use super::telemetry;

/// The environment variable holding the bind host.
pub const ENV_HOST: &str = "WSB_HOST";

/// The environment variable holding the bind port.
pub const ENV_PORT: &str = "WSB_PORT";

/// The port used when [`ENV_PORT`] is unset.
pub const DEFAULT_PORT: u16 = 8080;

/// The request body ceiling used when none is set.
///
/// 256 KiB comfortably covers a form post or a JSON payload while still
/// bounding abuse. A project that accepts uploads raises it explicitly.
pub const DEFAULT_BODY_LIMIT: usize = 256 * 1024;

/// The prefix every built-in endpoint is nested under.
///
/// Fixed rather than configurable: every route in every project is then
/// predictable from the outside, and the derived analytics endpoint can be
/// stated in the documentation without qualification.
pub const API_PREFIX: &str = "/api/v1";

/// An HTTP server.
///
/// Requires only an address, a port and an [`Environment`]. A sidecar that
/// serves nothing but its health check is a valid server; a full site adds
/// [`frontend`](WebServer::frontend). A single binary can run several of these
/// and drain them from one [`Shutdown`].
pub struct WebServer<S = ()> {
    host: String,
    port: u16,
    environment: Environment,
    app: S,

    body_limit: usize,
    compression: bool,
    security: Option<super::security::SecurityHeaders>,
    limits: ConnectionLimits,
    root_dir: PathBuf,
    router: Router<WebServerState<S>>,
    /// Prefixes of the project's own [`Self::nest_service`] services, never traced.
    nested: Vec<String>,

    #[cfg(feature = "pages")]
    frontend: Option<super::frontend::FrontendParams<S>>,

    /// Gated on `pages` rather than `feed`: a feed without a frontend is a
    /// boot failure, so the two always travel together.
    #[cfg(feature = "pages")]
    feed: Option<crate::feed::Feed>,
}

impl WebServer<()> {
    /// A server with no application state.
    #[must_use]
    pub fn new(host: impl Into<String>, port: u16, environment: Environment) -> Self {
        Self::with_state(host, port, environment, ())
    }

    /// A server with no application state, read entirely from the environment.
    ///
    /// `WSB_ENVIRONMENT` is required. `WSB_HOST` defaults to `127.0.0.1`
    /// locally and `0.0.0.0` in production; `WSB_PORT` defaults to
    /// [`DEFAULT_PORT`].
    ///
    /// # Errors
    ///
    /// [`WebServerError::Env`] if a variable is missing or malformed.
    pub fn from_env() -> Result<Self, WebServerError> {
        Self::from_env_with_state(())
    }
}

impl<S> WebServer<S>
where
    S: Clone + Send + Sync + 'static,
{
    /// A server carrying application state.
    #[must_use]
    pub fn with_state(
        host: impl Into<String>,
        port: u16,
        environment: Environment,
        app: S,
    ) -> Self {
        Self {
            host: host.into(),
            port,
            environment,
            app,
            body_limit: DEFAULT_BODY_LIMIT,
            compression: true,
            security: Some(super::security::SecurityHeaders::new()),
            limits: ConnectionLimits::new(),
            // Empty joins to the bare relative path: the working directory.
            root_dir: PathBuf::new(),
            router: Router::new(),
            nested: Vec::new(),
            #[cfg(feature = "pages")]
            frontend: None,
            #[cfg(feature = "pages")]
            feed: None,
        }
    }

    /// A server carrying application state, read entirely from the
    /// environment.
    ///
    /// # Errors
    ///
    /// [`WebServerError::Env`] if a variable is missing or malformed.
    pub fn from_env_with_state(app: S) -> Result<Self, WebServerError> {
        let environment: Environment = Environment::from_env()?;
        let host: String = env::optional(ENV_HOST).unwrap_or_else(|| {
            if environment.is_production() {
                String::from("0.0.0.0")
            } else {
                String::from("127.0.0.1")
            }
        });
        let port: u16 =
            env::parse_or(ENV_PORT, "port number", DEFAULT_PORT).map_err(WebServerError::Env)?;

        Ok(Self::with_state(host, port, environment, app))
    }

    /// Caps request bodies. Defaults to [`DEFAULT_BODY_LIMIT`].
    ///
    /// The one size that genuinely varies: an image-upload endpoint and a
    /// landing page have nothing in common here.
    #[must_use]
    pub const fn body_limit(mut self, body_limit: usize) -> Self {
        self.body_limit = body_limit;
        self
    }

    /// Replaces the browser security headers every server sends by default
    /// ([`SecurityHeaders::new`](super::SecurityHeaders::new)): `nosniff`, a referrer policy, a
    /// permissions policy, no framing, and optionally a Content-Security-Policy with a
    /// per-response script nonce. The whole set is replaced, so start from
    /// `SecurityHeaders::new()` and change what the site needs. See
    /// [`SecurityHeaders`](super::SecurityHeaders).
    #[must_use]
    pub fn security_headers(mut self, headers: super::security::SecurityHeaders) -> Self {
        self.security = Some(headers);
        self
    }

    /// Sends no browser security headers at all. Rarely right: every server sends them by
    /// default, and a site that needs framing or a device permission should loosen only that
    /// through [`security_headers`](Self::security_headers) instead.
    #[must_use]
    pub fn without_security_headers(mut self) -> Self {
        self.security = None;
        self
    }

    /// Turns response compression off. On by default.
    ///
    /// Every response a client accepts compressed (zstd, brotli or gzip) is,
    /// unless it is small, already compressed, an image, a range, or an event
    /// or NDJSON stream. A route that streams any other type must set an exempt
    /// `Content-Type` or the encoder buffers it; or use this to opt out.
    /// Turn it off when a proxy in front already compresses and the origin's
    /// CPU matters more than its bandwidth.
    #[must_use]
    pub const fn without_compression(mut self) -> Self {
        self.compression = false;
        self
    }

    /// The header read (and keep-alive idle) timeout and the connection cap.
    /// Defaults to [`ConnectionLimits::new`]: 30 seconds and 4096 connections.
    ///
    /// Without them a slow or silent client holds its socket forever, and a
    /// burst of slow requests runs the process out of file descriptors.
    #[must_use]
    pub const fn connection_limits(mut self, limits: ConnectionLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Where `html/`, `static/` and `cache-buster.json` are read from.
    /// Defaults to the working directory.
    ///
    /// Covers every file the server reads, at boot and per request. It does
    /// not move the build-time asset pipeline, which always runs in the working
    /// directory. Set it when the process cannot run from the built site: a
    /// `cargo test` runs from its crate's directory, not from `bin/`.
    #[must_use]
    pub fn root_dir(mut self, root_dir: impl Into<PathBuf>) -> Self {
        self.root_dir = root_dir.into();
        self
    }

    /// Nests a router under `path`.
    #[must_use]
    pub fn nest(mut self, path: &str, router: Router<WebServerState<S>>) -> Self {
        self.router = self.router.nest(path, router);
        self
    }

    /// Merges a router at the root.
    #[must_use]
    pub fn merge(mut self, router: Router<WebServerState<S>>) -> Self {
        self.router = self.router.merge(router);
        self
    }

    /// Serves a built static site (a Vite or esbuild `dist/`) from memory: every file at its own path, `/` as
    /// `index.html`. Media types come from the extension, files whose names carry a bundler hash are cached for a
    /// year, and everything else (`index.html`, fixed-name scripts, data files) is `no-cache` with an `ETag`.
    ///
    /// Read once, here, so the filesystem is never touched while serving and the image can run read-only.
    ///
    /// # Errors
    ///
    /// [`WebServerError::StaticSite`] if `dist` cannot be read or has no `index.html`.
    pub fn static_site(self, dist: impl AsRef<Path>) -> Result<Self, WebServerError> {
        let site: StaticSite = StaticSite::load(dist.as_ref())?;
        Ok(self.merge(site.routes()))
    }

    /// Nests a service under `path`.
    #[must_use]
    pub fn nest_service<T>(mut self, path: &str, service: T) -> Self
    where
        T: tower::Service<axum::extract::Request, Error = std::convert::Infallible>
            + Clone
            + Send
            + Sync
            + 'static,
        T::Response: axum::response::IntoResponse,
        T::Future: Send + 'static,
    {
        self.router = self.router.nest_service(path, service);
        self.nested.push(path.trim_end_matches('/').to_owned());
        self
    }

    /// Declares this server a frontend: it serves HTML to humans.
    ///
    /// This is the line between a site and a service, and everything downstream
    /// hangs off it — the embedded layout, the icon set, the web manifest,
    /// `robots.txt`, the sitemaps, analytics and browser error monitoring. A
    /// server that never calls it needs none of them and boots clean.
    #[cfg(feature = "pages")]
    #[must_use]
    pub fn frontend(mut self, params: super::frontend::FrontendParams<S>) -> Self {
        self.frontend = Some(params);
        self
    }

    /// Gives this site a feed, served as RSS 2.0, Atom 1.0 and JSON Feed.
    ///
    /// Omittable, because most sites publish no stream: a site that never calls
    /// this serves no feed documents and emits no autodiscovery links. Requires
    /// [`frontend`](WebServer::frontend) — calling this without it fails the
    /// boot rather than silently serving nothing.
    ///
    /// Entries are supplied rather than derived: a blog is a
    /// [`dynamic_page_group`](Pages::dynamic_page_group), and a dynamic page
    /// builds its template data per request, so there is nothing to read at
    /// boot. They may be in any order and may exceed
    /// [`MAX_FEED_ENTRIES`](crate::feed::MAX_FEED_ENTRIES); the newest survive.
    #[cfg(feature = "pages")]
    #[must_use]
    pub fn feed(mut self, feed: crate::feed::Feed) -> Self {
        self.feed = Some(feed);
        self
    }

    /// The finished application, without binding a socket.
    ///
    /// Exactly the router [`run`](WebServer::run) serves — pages, the 404, the
    /// well-known documents, the cache policy, tracing and the body limit — so
    /// driving it with `tower::ServiceExt::oneshot` tests what ships. Boot
    /// validation runs here too: `Ok` is a server `run` would have started.
    ///
    /// It never runs the drain window or [`AppShutdown::on_shutdown`];
    /// triggering `shutdown` reaches only handlers that listen for it. A
    /// `.layer()` added on top of the result is outside what this library
    /// guarantees.
    ///
    /// # Errors
    ///
    /// [`WebServerError`] if the frontend cannot be assembled.
    pub fn into_router(self, shutdown: Shutdown) -> Result<Router, WebServerError> {
        Ok(self.assemble(shutdown)?.router)
    }

    /// Binds, serves, and drains.
    ///
    /// # Errors
    ///
    /// [`WebServerError`] if the host is unparseable, the port cannot be bound,
    /// the frontend cannot be assembled, or serving fails.
    #[instrument(skip_all)]
    pub async fn run(self, shutdown: Shutdown) -> Result<(), WebServerError>
    where
        S: AppShutdown,
    {
        let Assembled {
            router,
            state,
            host,
            port,
            environment,
            limits,
        } = self.assemble(shutdown.clone())?;

        if environment.is_production() {
            tokio::spawn(telemetry::serve_metrics(shutdown.clone()));
        }

        serve_on(router, &host, port, limits, shutdown, async move {
            state.app().on_shutdown().await;
        })
        .await
    }

    /// Everything [`run`](WebServer::run) does before it binds.
    ///
    /// The one assembly path, so the router [`into_router`](WebServer::into_router)
    /// hands a test cannot drift from the one production serves.
    #[instrument(skip_all)]
    #[cfg_attr(
        not(feature = "pages"),
        expect(unused_mut, reason = "only a frontend merges routes into the router")
    )]
    #[expect(
        clippy::too_many_lines,
        reason = "one linear assembly path, so a test router cannot drift from the served one"
    )]
    fn assemble(self, shutdown: Shutdown) -> Result<Assembled<S>, WebServerError> {
        let Self {
            host,
            port,
            environment,
            app,
            body_limit,
            compression,
            security,
            limits,
            root_dir,
            router,
            nested,
            #[cfg(feature = "pages")]
            frontend,
            #[cfg(feature = "pages")]
            feed,
        } = self;

        // A feed on a server that is not a frontend is never served, and
        // nothing at runtime would say so.
        #[cfg(feature = "pages")]
        if feed.is_some() && frontend.is_none() {
            return Err(WebServerError::FeedWithoutFrontend);
        }

        // Hashing is a build step, so this only ever reads what the build
        // produced. A project with no `static/` gets an empty map.
        let cache_buster: crate::assets::CacheBuster =
            crate::assets::CacheBuster::load_in(&root_dir)?;

        let mut no_cache: Router<WebServerState<S>> = router;
        let mut built_in: Router<WebServerState<S>> = Router::new().route("/health", get(health));
        let mut untraced: Vec<String> =
            vec![format!("{API_PREFIX}/health"), String::from("/static")];
        untraced.extend(nested);
        #[cfg_attr(
            not(feature = "pages"),
            expect(unused_mut, reason = "only a frontend adds redirects")
        )]
        let mut untraced_exact: Vec<String> = Vec::new();

        // Gated on `templates`, the gate of the `StateParts` fields that read
        // them; only `pages` ever assigns them.
        #[cfg(feature = "templates")]
        #[cfg_attr(
            not(feature = "pages"),
            expect(unused_mut, reason = "only a frontend assigns them")
        )]
        let mut slots: FrontendSlots = FrontendSlots::default();
        #[cfg(feature = "pages")]
        let mut not_found: Option<super::not_found::NotFound<S>> = None;
        #[cfg(feature = "pages")]
        let mut proxy_scripts: Option<Router<WebServerState<S>>> = None;
        #[cfg(feature = "pages")]
        let mut feed_router: Option<Router<WebServerState<S>>> = None;

        log_immutable_assets(&cache_buster);

        #[cfg(feature = "pages")]
        if let Some(params) = frontend {
            let assembled: AssembledFrontend<S> =
                assemble_frontend(params, feed, &cache_buster, environment)?;

            untraced.extend(assembled.untraced);
            untraced_exact.extend(assembled.redirects);
            no_cache = no_cache.merge(assembled.routes);
            built_in = built_in.merge(assembled.api);
            proxy_scripts = Some(assembled.proxy_scripts);
            feed_router = assembled.feeds;
            not_found = Some(assembled.not_found);
            slots = assembled.slots;
        }

        let no_cache: Router<WebServerState<S>> = no_cache.nest(API_PREFIX, built_in);

        let mut app_router: Router<WebServerState<S>> = apply_cache_policy(no_cache, &cache_buster);

        // Merged after the never-cache layer so the upstream's own headers
        // survive: the vendor scripts carry their own policy, and stamping
        // `no-store` over it would re-download them on every page view.
        #[cfg(feature = "pages")]
        if let Some(scripts) = proxy_scripts {
            app_router = app_router.merge(scripts);
        }

        #[cfg(feature = "pages")]
        if let Some(feeds) = feed_router {
            app_router = app_router.merge(feeds);
        }

        #[cfg(feature = "pages")]
        let app_router: Router<WebServerState<S>> = attach_not_found(app_router, not_found);
        #[cfg(not(feature = "pages"))]
        let app_router: Router<WebServerState<S>> = app_router.fallback(plain_not_found);

        let state: WebServerState<S> = WebServerState::new(StateParts {
            host: host.clone(),
            port,
            environment,
            shutdown,
            #[cfg(feature = "templates")]
            base: slots.base,
            #[cfg(feature = "templates")]
            templates: slots.templates,
            cache_buster: Some(cache_buster),
            #[cfg(feature = "templates")]
            frontend: slots.runtime,
            app,
        });

        // The router takes the state by value; `run`'s cleanup needs it after
        // serving ends, and `WebServerState` is an `Arc` so this is a refcount.
        let app_router: Router = with_middleware(
            super::security::apply(app_router.with_state(state.clone()), security),
            body_limit,
            compression,
            telemetry::TraceRoutes::new(untraced).with_untraced_exact(untraced_exact),
        );

        Ok(Assembled {
            router: app_router,
            state,
            host,
            port,
            environment,
            limits,
        })
    }
}

/// Every server's middleware, innermost first: route metrics (they need the
/// matched route), tracing (which also names and samples the Sentry
/// transaction, so it needs it too), the request id (outside tracing, so the span sees
/// it), then the body cap (outermost, so tracing never sees a request it may
/// never finish reading). Compression sits just inside the cap, outside
/// tracing, so it sees every response (404s included). It adds `Vary` only to
/// a response it considers for compression: not 304s, tiny bodies or streams.
fn with_middleware(
    router: Router,
    body_limit: usize,
    compression: bool,
    trace_routes: telemetry::TraceRoutes,
) -> Router {
    let router: Router = router
        .layer(axum::middleware::from_fn(telemetry::http_metrics))
        .layer(
            TraceLayer::new(RelayAwareClassifier)
                .make_span_with(move |request: &axum::http::Request<axum::body::Body>| {
                    trace_routes.span(request)
                })
                .on_response(
                    DefaultOnResponse::new()
                        .level(Level::INFO)
                        .latency_unit(LatencyUnit::Millis),
                ),
        )
        .layer(axum::middleware::from_fn(telemetry::request_id));
    let router: Router = if compression {
        router.layer(compression_layer())
    } else {
        router
    };
    router.layer(DefaultBodyLimit::max(body_limit))
}

/// Tower-http's 5xx-is-failure rule, except a response marked
/// [`UpstreamFailure`] (an analytics or Sentry proxy relaying its upstream's
/// 5xx) is not a failure here: the relay already logged it at `warn`. Nor is
/// one marked [`DeliberateOverload`], an app's own load shedding.
#[derive(Clone, Copy)]
struct RelayAwareClassifier;

impl MakeClassifier for RelayAwareClassifier {
    type Classifier = RelayAwareClassifier;
    type FailureClass = ServerErrorsFailureClass;
    type ClassifyEos = NeverClassifyEos<ServerErrorsFailureClass>;

    fn make_classifier<B>(&self, _request: &axum::http::Request<B>) -> Self::Classifier {
        *self
    }
}

impl ClassifyResponse for RelayAwareClassifier {
    type FailureClass = ServerErrorsFailureClass;
    type ClassifyEos = NeverClassifyEos<ServerErrorsFailureClass>;

    fn classify_response<B>(
        self,
        response: &axum::http::Response<B>,
    ) -> ClassifiedResponse<Self::FailureClass, Self::ClassifyEos> {
        if response.extensions().get::<UpstreamFailure>().is_some()
            || response
                .extensions()
                .get::<super::DeliberateOverload>()
                .is_some()
        {
            return ClassifiedResponse::Ready(Ok(()));
        }
        ServerErrorsAsFailures::new().classify_response(response)
    }

    fn classify_error<E>(self, error: &E) -> Self::FailureClass
    where
        E: std::fmt::Display + 'static,
    {
        ServerErrorsAsFailures::new().classify_error(error)
    }
}

/// Level 3 of every algorithm, chosen by measurement (see the README): about
/// 25% of the original on JSON at roughly 20-150 microseconds per 10-100 KB
/// body. The library defaults are far costlier (brotli's is 11, tens of
/// milliseconds a response). `deflate` is off: no client that sends it lacks gzip.
///
/// The default predicate skips bodies under 32 bytes, images (but not SVG),
/// gRPC and `text/event-stream`; newline-delimited JSON is added, so those
/// streams keep flushing. Any other streamed body would sit in the encoder.
fn compression_layer() -> CompressionLayer<impl Predicate> {
    CompressionLayer::new()
        .no_deflate()
        .quality(CompressionLevel::Precise(3))
        .compress_when(
            DefaultPredicate::new()
                .and(NotForContentType::const_new("application/x-ndjson"))
                .and(NotForContentType::const_new("application/jsonl")),
        )
}

/// The frontend-only state parts, empty until a frontend assigns them.
#[cfg(feature = "templates")]
#[derive(Default)]
struct FrontendSlots {
    runtime: Option<crate::templates::FrontendRuntime>,
    base: Option<crate::templates::BaseTemplateData>,
    templates: Option<crate::templates::TemplateRegistry<'static>>,
}

/// A server ready to bind: what [`WebServer::run`] serves and what it cleans
/// up afterwards.
struct Assembled<S> {
    router: Router,
    /// Kept beside the router because `with_state` consumes it, and the
    /// shutdown hook runs after serving ends.
    state: WebServerState<S>,
    host: String,
    port: u16,
    environment: Environment,
    limits: ConnectionLimits,
}

/// Attaches the 404 fallback.
///
/// A frontend renders its own page at the requested URL with a real 404 status;
/// a service with no pages answers with a bare body. Split out of `run` because
/// it is the one branch there that is about a single route rather than about
/// assembling the router.
#[cfg(feature = "pages")]
fn attach_not_found<S>(
    router: Router<WebServerState<S>>,
    not_found: Option<super::not_found::NotFound<S>>,
) -> Router<WebServerState<S>>
where
    S: Clone + Send + Sync + 'static,
{
    match not_found {
        Some(not_found) => router.fallback(
            move |axum::extract::State(state): axum::extract::State<WebServerState<S>>,
                  uri: axum::http::Uri| {
                let not_found: super::not_found::NotFound<S> = not_found.clone();
                async move {
                    let data: serde_json::Value = not_found.data(state.clone(), uri).await;
                    state.not_found(data)
                }
            },
        ),
        None => router.fallback(plain_not_found),
    }
}

/// Binds and serves until the last connection closes, or the drain window
/// shuts, whichever comes first.
///
/// `on_shutdown` is the application's own cleanup. It is only ever awaited if a
/// shutdown signal actually arrives — a server that dies on a bind error drops
/// it unrun, rather than hanging on cleanup nobody asked for.
async fn serve_on<F>(
    router: Router,
    host: &str,
    port: u16,
    limits: ConnectionLimits,
    shutdown: Shutdown,
    on_shutdown: F,
) -> Result<(), WebServerError>
where
    F: Future<Output = ()> + Send,
{
    let ip: IpAddr = IpAddr::from_str(host).map_err(|source| WebServerError::Bind {
        addr: SocketAddr::from(([0, 0, 0, 0], port)),
        source: std::io::Error::new(std::io::ErrorKind::InvalidInput, source),
    })?;
    let address: SocketAddr = SocketAddr::new(ip, port);
    let listener: TcpListener =
        TcpListener::bind(address)
            .await
            .map_err(|source| WebServerError::Bind {
                addr: address,
                source,
            })?;

    info!("{}", listening_message(address));

    let serving = connections::serve("app", listener, router, limits, shutdown.clone().recv());
    tokio::pin!(serving);

    // The drain window is a ceiling on the wait, not the wait itself, so the
    // clock cannot start until the drain does — and `serving` resolves the
    // moment the last connection closes, which for an idle server is at once.
    // `serving` ends only once the signal has arrived, so the signal is polled
    // first: otherwise both are ready and a random pick could skip the cleanup.
    tokio::select! {
        biased;
        () = shutdown.recv() => {}
        () = &mut serving => return Ok(()),
    }

    // Two ceilings started at one instant, not one after the other: the drain
    // and the cleanup are independent, so the process leaves in the longer of
    // the two rather than their sum — which is what keeps the whole shutdown
    // inside a single orchestrator kill window.
    let (served, cleaned) = tokio::join!(
        tokio::time::timeout(DEFAULT_DRAIN_TIMEOUT, &mut serving),
        tokio::time::timeout(DEFAULT_DRAIN_TIMEOUT, on_shutdown),
    );

    // The hook's own reporting never runs when it is cancelled from out here,
    // so the overrun has to be reported from out here too, or the work it
    // failed to finish is lost silently.
    if cleaned.is_err() {
        error!(
            "app shutdown hook exceeded {DEFAULT_DRAIN_TIMEOUT:?}; cleanup was cancelled part-way"
        );
    }

    match served {
        Ok(()) => Ok(()),
        // Expected of anything holding a socket open, not a misconfiguration:
        // the ceiling exists precisely because such a connection never ends.
        Err(_elapsed) => {
            warn!("drain window elapsed after {DEFAULT_DRAIN_TIMEOUT:?}; closing what remained");
            Ok(())
        }
    }
}

/// The two cache policies: nothing outside `/static` is cached unless its
/// handler set `Cache-Control` itself, and everything inside it is immutable
/// because its URL carries a content hash.
fn apply_cache_policy<S>(
    router: Router<WebServerState<S>>,
    cache_buster: &crate::assets::CacheBuster,
) -> Router<WebServerState<S>>
where
    S: Clone + Send + Sync + 'static,
{
    let router: Router<WebServerState<S>> = router.layer(axum::middleware::from_fn(
        crate::assets::CacheBuster::never_cache_middleware,
    ));

    if cache_buster.is_empty() {
        return router;
    }

    router.merge(
        Router::new()
            .nest_service(
                "/static",
                // A `.br`, `.zst` or `.gz` sibling beside a file is served as-is to
                // clients that accept it; no sibling falls back to the file,
                // which the compression layer then handles.
                tower_http::services::ServeDir::new(
                    cache_buster.root().join(crate::assets::STATIC_DIRECTORY),
                )
                .precompressed_br()
                .precompressed_zstd()
                .precompressed_gzip(),
            )
            .layer(axum::middleware::from_fn(reject_unservable_static_path))
            .layer(axum::middleware::from_fn(
                crate::assets::CacheBuster::forever_cache_middleware,
            )),
    )
}

/// Linux's longest file name (`NAME_MAX`), in bytes.
const MAX_FILE_NAME_BYTES: usize = 255;

/// True when a segment of the (still percent-encoded) path is longer than any
/// file name can be. Decoding only shortens a segment, so a raw segment within
/// the limit always decodes within it too.
fn has_overlong_segment(path: &str) -> bool {
    path.split('/')
        .any(|segment: &str| segment.len() > MAX_FILE_NAME_BYTES)
}

/// A plain 404 for a `/static` path no file can have, before `ServeDir` tries
/// it: the file system answers such a name with ENAMETOOLONG, which `ServeDir`
/// logs as an error and turns into a 500. Only scanners send these.
async fn reject_unservable_static_path(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if has_overlong_segment(request.uri().path()) {
        return plain_not_found_response();
    }
    next.run(request).await
}

/// `GET /api/v1/health`. Always routed: every deployment target expects one,
/// and a bool to switch it off was surface for nothing.
async fn health() -> StatusCode {
    StatusCode::OK
}

/// The fallback for a server with no 404 page of its own.
async fn plain_not_found() -> Response {
    plain_not_found_response()
}

/// A bare 404, for a server that has no page to render one with.
pub(super) fn plain_not_found_response() -> Response {
    let mut response: Response = (StatusCode::NOT_FOUND, "404").into_response();
    crate::assets::mark_never_cached(response.headers_mut());
    response
}

/// Serves the generated and embedded documents from memory.
///
/// None of these is a file. Sitemaps need the route table, so they are built at
/// boot; `robots.txt` and the manifest are derived from site data; humans.txt is
/// compiled in. All are served at fixed never-cached routes where a content hash
/// would mean nothing — which is also why the server needs no writable disk.
#[cfg(feature = "pages")]
fn well_known_routes<S>(well_known: &super::frontend::WellKnown) -> Router<WebServerState<S>>
where
    S: Clone + Send + Sync + 'static,
{
    use axum::http::header;

    fn text<S>(
        router: Router<WebServerState<S>>,
        path: &str,
        content_type: &'static str,
        body: String,
    ) -> Router<WebServerState<S>>
    where
        S: Clone + Send + Sync + 'static,
    {
        router.route(
            path,
            get(move || {
                let body: String = body.clone();
                async move { ([(header::CONTENT_TYPE, content_type)], body) }
            }),
        )
    }

    let mut router: Router<WebServerState<S>> = Router::new();
    router = text(
        router,
        "/robots.txt",
        "text/plain; charset=utf-8",
        well_known.robots_txt.clone(),
    );
    router = text(
        router,
        "/humans.txt",
        "text/plain; charset=utf-8",
        well_known.humans_txt.clone(),
    );
    router = text(
        router,
        "/site.webmanifest",
        "application/manifest+json",
        well_known.webmanifest.clone(),
    );
    router = text(
        router,
        crate::sitemap::SITEMAP_INDEX_PATH,
        "application/xml",
        well_known.sitemaps.index().to_string(),
    );
    for (index, chunk) in well_known.sitemaps.chunks().iter().enumerate() {
        router = text(
            router,
            &format!("/sitemap-{}.xml", index + 1),
            "application/xml",
            chunk.clone(),
        );
    }
    router
}

/// Each icon's root route and the file it resolves to.
///
/// Only a project whose art is vector has an SVG one to serve.
#[cfg(feature = "pages")]
fn icon_sources(has_svg_icon: bool) -> Vec<(&'static str, &'static str)> {
    let mut icons: Vec<(&str, &str)> = vec![
        ("/favicon.ico", "static/image/favicon/favicon.ico"),
        (
            "/apple-touch-icon.png",
            "static/image/favicon/apple-touch-icon.png",
        ),
        ("/icon-192.png", "static/image/favicon/icon-192.png"),
        ("/icon-512.png", "static/image/favicon/icon-512.png"),
    ];
    if has_svg_icon {
        icons.push(("/favicon.svg", "static/image/favicon/favicon.svg"));
    }
    icons
}

/// Serves the icon set at the well-known root paths browsers actually request.
///
/// Each one resolves through the manifest to its hashed file under `/static`,
/// so the same bytes are reachable both ways: immutable at the hashed URL, and
/// never-cached here where the URL cannot change.
#[cfg(feature = "pages")]
fn icon_routes<S>(
    cache_buster: &crate::assets::CacheBuster,
    has_svg_icon: bool,
) -> Router<WebServerState<S>>
where
    S: Clone + Send + Sync + 'static,
{
    use tower_http::services::ServeFile;

    let mut router: Router<WebServerState<S>> = Router::new();
    for (route, original) in icon_sources(has_svg_icon) {
        // Existence was proved at boot, so this is a resolution, not a check.
        router = router.nest_service(route, ServeFile::new(cache_buster.file(original)));
    }
    router
}

/// A `Last-Modified` value: an HTTP date, always `GMT`.
#[cfg(feature = "pages")]
fn http_date(moment: jiff::Timestamp) -> String {
    moment.strftime("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// The feed routes, with the conditional-GET handling the rest of the site has
/// no use for.
///
/// A feed is polled relentlessly — a few hundred subscribers across Feedly,
/// Inoreader and `NetNewsWire` is tens of thousands of requests a day for a
/// document that changes twice a year. A strong validator computed at boot
/// turns all but the first of those into a bodiless `304`.
///
/// These routes never see [`CacheBuster::never_cache_middleware`], which
/// removes `ETag` and `If-None-Match` outright.
#[cfg(feature = "pages")]
fn feed_routes<S>(feeds: &crate::feed::FeedSet) -> Router<WebServerState<S>>
where
    S: Clone + Send + Sync + 'static,
{
    use axum::http::{HeaderMap, HeaderValue, StatusCode, header};

    // Parsed once, at boot: a header value that cannot be built is a
    // programming error, and discovering it per request would mean either a
    // panic in a handler or a feed served without its validators.
    let last_modified: HeaderValue = HeaderValue::from_str(&http_date(feeds.last_modified()))
        .unwrap_or_else(|_| HeaderValue::from_static(""));
    let cache_control: HeaderValue = HeaderValue::from_str(&format!(
        "public, max-age={}",
        crate::feed::FEED_MAX_AGE_SECONDS
    ))
    .unwrap_or_else(|_| HeaderValue::from_static("public"));

    let mut router: Router<WebServerState<S>> = Router::new();
    for document in feeds.documents() {
        let body: String = String::from(document.body());
        let etag_text: String = String::from(document.etag());
        let etag: HeaderValue =
            HeaderValue::from_str(&etag_text).unwrap_or_else(|_| HeaderValue::from_static(""));
        let content_type: HeaderValue = HeaderValue::from_static(document.content_type());
        let last_modified: HeaderValue = last_modified.clone();
        let cache_control: HeaderValue = cache_control.clone();

        router = router.route(
            document.path(),
            get(move |headers: HeaderMap| {
                let body: String = body.clone();
                let etag_text: String = etag_text.clone();
                let etag: HeaderValue = etag.clone();
                let content_type: HeaderValue = content_type.clone();
                let last_modified: HeaderValue = last_modified.clone();
                let cache_control: HeaderValue = cache_control.clone();
                async move {
                    let fresh: bool = if_none_match(&headers, &etag_text);

                    // Built rather than tupled so the headers are *inserted*:
                    // appending leaves axum's own `text/plain` for the string
                    // body in place ahead of ours, and a reader that reads the
                    // first `Content-Type` then treats the feed as plain text.
                    let mut response: Response = if fresh {
                        StatusCode::NOT_MODIFIED.into_response()
                    } else {
                        (StatusCode::OK, body).into_response()
                    };

                    let headers: &mut HeaderMap = response.headers_mut();
                    headers.insert(header::CACHE_CONTROL, cache_control);
                    headers.insert(header::ETAG, etag);
                    headers.insert(header::LAST_MODIFIED, last_modified);
                    if !fresh {
                        headers.insert(header::CONTENT_TYPE, content_type);
                    }

                    response
                }
            }),
        );
    }

    router
}

/// Whether the request already holds this exact document.
///
/// `If-None-Match` is a comma-separated list, entries may be weak (`W/"…"`),
/// and `*` matches anything that exists — so a bare string comparison against
/// the header would 200 on requests that should 304.
#[cfg(feature = "pages")]
fn if_none_match(headers: &axum::http::HeaderMap, etag: &str) -> bool {
    let Some(header) = headers
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };

    header.split(',').any(|candidate| {
        let candidate: &str = candidate.trim();
        candidate == "*" || candidate.trim_start_matches("W/") == etag
    })
}

/// Names every immutable asset and the URL it is actually served at, once per
/// boot.
///
/// Per-request logging cannot answer the question this exists for: a request
/// for an immutable asset reaching the origin is indistinguishable from a first
/// visit, a bot, a hard refresh or an evicted entry, and only one of those is a
/// fault. What *is* checkable is whether the tier was wired up at all, and that
/// is decided once, here. The hashed path is printed because it is the URL to
/// `curl` when verifying the edge.
fn log_immutable_assets(cache_buster: &crate::assets::CacheBuster) {
    for (original, hashed) in cache_buster.cache() {
        info!("immutable 1y  /{original} -> /{hashed}");
    }
}

/// Names the generated documents and the tier each is served under.
#[cfg(feature = "pages")]
fn log_served_documents(well_known: &super::frontend::WellKnown) {
    for path in ["/robots.txt", "/humans.txt", "/site.webmanifest"] {
        info!("uncached      {path}");
    }
    for path in well_known.sitemaps.paths() {
        info!("uncached      {path}");
    }

    if let Some(feeds) = well_known.feeds.as_ref() {
        for document in feeds.documents() {
            info!(
                "cached {}m    {} (etag {})",
                crate::feed::FEED_MAX_AGE_SECONDS / 60,
                document.path(),
                document.etag()
            );
        }
    }
}

/// Everything a frontend contributes to the router, assembled.
///
/// A struct rather than a tuple of eight: `run` merges these into differently
/// cached layers, and two routers transposed would put the analytics script
/// behind `no-store`.
#[cfg(feature = "pages")]
struct AssembledFrontend<S> {
    /// Pages, icons and the never-cached well-known documents.
    routes: Router<WebServerState<S>>,
    /// Endpoints to nest under the API prefix.
    api: Router<WebServerState<S>>,
    /// Vendor scripts, which carry their own cache policy.
    proxy_scripts: Router<WebServerState<S>>,
    /// Feed documents, which carry theirs.
    feeds: Option<Router<WebServerState<S>>>,
    slots: FrontendSlots,
    not_found: super::not_found::NotFound<S>,
    /// Every route the library itself serves, which is never traced.
    untraced: Vec<String>,
    /// The pages' trailing-slash redirect patterns, never traced.
    redirects: Vec<String>,
}

/// Builds the frontend and sorts its routes by the cache policy each needs.
#[cfg(feature = "pages")]
fn assemble_frontend<S>(
    mut params: super::frontend::FrontendParams<S>,
    feed: Option<crate::feed::Feed>,
    cache_buster: &crate::assets::CacheBuster,
    environment: Environment,
) -> Result<AssembledFrontend<S>, WebServerError>
where
    S: Clone + Send + Sync + 'static,
{
    let mut templates: crate::templates::TemplateRegistry<'static> =
        crate::templates::TemplateRegistry::from_dir(
            cache_buster.root().join(crate::templates::TEMPLATE_ROOT),
        )?;
    for (name, helper) in std::mem::take(&mut params.helpers) {
        templates.register_project_helper(&name, helper)?;
    }

    let built: super::frontend::Frontend<S> =
        super::frontend::Frontend::build(params, feed, cache_buster, environment)?;

    log_served_documents(&built.well_known);

    // Feeds are deliberately kept out of the never-cache layer: it strips
    // conditional headers and stamps `no-store`, which on the most-polled
    // document a site serves means re-sending every byte on every poll.
    let feeds: Option<Router<WebServerState<S>>> = built.well_known.feeds.as_ref().map(feed_routes);

    let mut routes: Router<WebServerState<S>> = well_known_routes(&built.well_known);
    routes = routes.merge(icon_routes(cache_buster, built.has_svg_icon));

    // The vendor scripts are likewise kept out: they carry the vendor's own
    // cache policy, and stamping `no-store` over it would re-download the
    // analytics script on every page view.
    let (proxy_scripts, api) = proxy_routes(&built);
    let untraced: Vec<String> = library_routes(&built);

    let redirects: Vec<String> = built.pages.redirect_routes();
    routes = routes.merge(built.pages.into_router()?);

    Ok(AssembledFrontend {
        routes,
        api,
        proxy_scripts,
        feeds,
        slots: FrontendSlots {
            runtime: Some(built.runtime),
            base: Some(built.base),
            templates: Some(templates),
        },
        not_found: built.not_found,
        untraced,
        redirects,
    })
}

/// The route patterns the library serves itself: the documents, icons, feeds
/// and proxies of [`assemble_frontend`]. None is traced.
#[cfg(feature = "pages")]
pub(super) fn library_routes<S>(frontend: &super::frontend::Frontend<S>) -> Vec<String>
where
    S: Clone + Send + Sync + 'static,
{
    let mut routes: Vec<String> = vec![
        String::from("/robots.txt"),
        String::from("/humans.txt"),
        String::from("/site.webmanifest"),
        frontend.runtime.sentry_browser.script_path.clone(),
        frontend.runtime.sentry_browser.tunnel_path.clone(),
    ];
    routes.extend(frontend.well_known.sitemaps.paths());
    routes.extend(
        icon_sources(frontend.has_svg_icon)
            .into_iter()
            .map(|(route, _original)| String::from(route)),
    );
    if let Some(feeds) = &frontend.well_known.feeds {
        routes.extend(
            feeds
                .documents()
                .iter()
                .map(|document| String::from(document.path())),
        );
    }
    if let Some(analytics) = frontend.runtime.analytics.as_ref() {
        routes.push(analytics.script_path.clone());
        routes.push(analytics.event_path.clone());
    }
    routes
}

/// The first-party proxy routes.
///
/// Split in two because the scripts sit at the root — where they read as
/// ordinary bundler output — while the endpoints they post to belong under the
/// API prefix.
#[cfg(feature = "pages")]
fn proxy_routes<S>(
    frontend: &super::frontend::Frontend<S>,
) -> (Router<WebServerState<S>>, Router<WebServerState<S>>)
where
    S: Clone + Send + Sync + 'static,
{
    use crate::analytics::{AnalyticsConfig, ScriptRelay, SentryDsn, relay_envelope, relay_event};
    use axum::body::Bytes;
    use axum::extract::ConnectInfo;
    use axum::http::HeaderMap;
    use axum::routing::post;

    let client: reqwest::Client = reqwest::Client::new();
    let paths: &crate::templates::FrontendRuntime = &frontend.runtime;

    let analytics_event_upstream: String = AnalyticsConfig::upstream_event_url();
    let sentry_envelope_upstream: String = frontend.sentry_dsn.upstream_envelope_url();

    let script_route = |relay: ScriptRelay| {
        get(move |headers: HeaderMap| {
            let relay: ScriptRelay = relay.clone();
            async move { relay.respond(&headers).await }
        })
    };
    let mut scripts: Router<WebServerState<S>> = Router::new();
    // Analytics disabled (local, or no id): the routes are not mounted, so they
    // 404 and nothing ever reaches Plausible.
    if let (Some(analytics_paths), Some(upstream)) = (
        paths.analytics.as_ref(),
        frontend.analytics.upstream_script_url_if_enabled(),
    ) {
        scripts = scripts.route(
            &analytics_paths.script_path,
            script_route(ScriptRelay::new(client.clone(), upstream)),
        );
    }
    let scripts: Router<WebServerState<S>> = scripts.route(
        &paths.sentry_browser.script_path,
        script_route(ScriptRelay::new(
            client.clone(),
            SentryDsn::upstream_bundle_url(frontend.browser_traces_sample_rate.is_on()),
        )),
    );

    // Nested under the API prefix, so the paths registered here are relative.
    let tunnel_path: String = strip_api_prefix(&paths.sentry_browser.tunnel_path);

    let mut endpoints: Router<WebServerState<S>> = Router::new();
    if let Some(analytics_paths) = paths
        .analytics
        .as_ref()
        .filter(|_| frontend.analytics.is_enabled())
    {
        let event_path: String = strip_api_prefix(&analytics_paths.event_path);
        endpoints = endpoints.route(
            &event_path,
            post({
                let client: reqwest::Client = client.clone();
                let upstream: std::sync::Arc<str> =
                    std::sync::Arc::from(analytics_event_upstream.as_str());
                move |ConnectInfo(peer): ConnectInfo<SocketAddr>,
                      headers: HeaderMap,
                      body: Bytes| {
                    let client: reqwest::Client = client.clone();
                    let upstream: std::sync::Arc<str> = std::sync::Arc::clone(&upstream);
                    async move { relay_event(&client, &upstream, &headers, peer, body).await }
                }
            }),
        );
    }
    let endpoints: Router<WebServerState<S>> = endpoints.route(
        &tunnel_path,
        post({
            let upstream: std::sync::Arc<str> =
                std::sync::Arc::from(sentry_envelope_upstream.as_str());
            move |body: Bytes| {
                let client: reqwest::Client = client.clone();
                let upstream: std::sync::Arc<str> = std::sync::Arc::clone(&upstream);
                async move { relay_envelope(&client, &upstream, body).await }
            }
        }),
    );

    (scripts, endpoints)
}

/// `/api/v1/thing` → `/thing`, for a router that will be nested under the
/// prefix.
#[cfg(feature = "pages")]
fn strip_api_prefix(path: &str) -> String {
    path.strip_prefix(API_PREFIX)
        .map_or_else(|| path.to_string(), String::from)
}

/// The startup log line: the crate version beside the listen address.
fn listening_message(address: SocketAddr) -> String {
    format!(
        "listening on http://{address} (webserver-base {})",
        env!("CARGO_PKG_VERSION")
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_startup_line_names_the_address_and_the_crate_version() {
        let message: String = super::listening_message(([127, 0, 0, 1], 8080).into());
        assert!(message.contains("http://127.0.0.1:8080"), "{message}");
        assert!(message.contains(env!("CARGO_PKG_VERSION")), "{message}");
    }

    #[cfg(feature = "pages")]
    #[test]
    fn the_last_modified_header_is_an_http_date_in_gmt() {
        let moment: jiff::Timestamp = "2026-01-02T03:04:05Z".parse().expect("a real instant");

        assert_eq!("Fri, 02 Jan 2026 03:04:05 GMT", super::http_date(moment));
    }

    mod static_paths {
        use crate::webserver::server::has_overlong_segment;

        #[test]
        fn a_hashed_asset_name_is_servable() {
            let expected: bool = false;
            let actual: bool = has_overlong_segment("/css/main.0123456789abcdef.css");
            assert_eq!(expected, actual);
        }

        #[test]
        fn a_segment_at_the_file_name_limit_is_still_tried() {
            let expected: bool = false;
            let actual: bool = has_overlong_segment(&format!("/js/{}", "a".repeat(255)));
            assert_eq!(expected, actual);
        }

        #[test]
        fn a_segment_past_the_file_name_limit_is_a_404() {
            let expected: bool = true;
            let actual: bool = has_overlong_segment(&format!("/js/{}", "a".repeat(256)));
            assert_eq!(expected, actual);
        }
    }

    #[test]
    fn a_deliberate_overload_is_not_a_failure_but_a_plain_503_is() {
        use axum::response::IntoResponse;
        use tower_http::classify::{ClassifiedResponse, ClassifyResponse};

        use super::RelayAwareClassifier;

        let failed = |response: &axum::response::Response| {
            matches!(
                RelayAwareClassifier.classify_response(response),
                ClassifiedResponse::Ready(Err(_))
            )
        };
        assert!(!failed(&crate::webserver::overloaded(
            std::time::Duration::from_secs(1)
        )));
        assert!(failed(
            &axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response()
        ));
    }

    #[cfg(all(feature = "analytics", feature = "observability"))]
    mod upstream_failures {
        use std::net::SocketAddr;
        use std::sync::Arc;

        use axum::Router;
        use axum::body::Bytes;
        use axum::http::{HeaderMap, StatusCode};
        use axum::routing::post;
        use sentry::protocol::EnvelopeItem;
        use sentry::test::TestTransport;
        use sentry::{Client, ClientOptions, Hub, HubSwitchGuard};
        use tower::ServiceExt;
        use tracing_subscriber::Layer;

        use crate::analytics::relay_event;
        use crate::webserver::server::with_middleware;
        use crate::webserver::telemetry::TraceRoutes;

        /// How many Sentry events a POST to each of `paths` files, through the
        /// real middleware, with a proxy that relays a 503 upstream and a
        /// handler of the site's own that fails with a 500.
        async fn events_filed(path: &str) -> (StatusCode, usize) {
            let upstream: tokio::net::TcpListener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("a free port");
            let url: String = format!("http://{}/", upstream.local_addr().expect("an address"));
            tokio::spawn(async move {
                let app: Router =
                    Router::new().fallback(|| async { StatusCode::SERVICE_UNAVAILABLE });
                axum::serve(upstream, app).await.expect("serves");
            });
            let client: reqwest::Client = reqwest::Client::new();
            let router: Router = with_middleware(
                Router::new()
                    .route(
                        "/proxy",
                        post(move |headers: HeaderMap, body: Bytes| {
                            let client: reqwest::Client = client.clone();
                            let url: String = url.clone();
                            async move {
                                let peer: SocketAddr = "203.0.113.7:1".parse().expect("an address");
                                relay_event(&client, &url, &headers, peer, body).await
                            }
                        }),
                    )
                    .route(
                        "/boom",
                        post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
                    ),
                1024,
                false,
                TraceRoutes::new(Vec::new()),
            );

            let transport: Arc<TestTransport> = TestTransport::new();
            let mut options: ClientOptions = ClientOptions::default();
            options.dsn = Some("https://public@sentry.invalid/1".parse().expect("a DSN"));
            options.transport = Some(Arc::new(transport.clone()));
            let hub: Arc<Hub> = Arc::new(Hub::new(
                Some(Arc::new(Client::from(options))),
                Arc::new(sentry::Scope::default()),
            ));
            let _hub: HubSwitchGuard = HubSwitchGuard::new(hub);
            let _subscriber: tracing::subscriber::DefaultGuard =
                tracing::subscriber::set_default(tracing_subscriber::layer::SubscriberExt::with(
                    tracing_subscriber::registry(),
                    // The production layer that turns `error!` into an event.
                    sentry::integrations::tracing::ErrorLayer::new()
                        .with_filter(tracing_subscriber::filter::LevelFilter::ERROR),
                ));

            let response = router
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri(path)
                        .body(axum::body::Body::empty())
                        .expect("a valid request"),
                )
                .await
                .expect("a router never fails");
            let status: StatusCode = response.status();
            let events: usize = transport
                .fetch_and_clear_envelopes()
                .iter()
                .flat_map(|envelope| envelope.items())
                .filter(|item| matches!(item, EnvelopeItem::Event(_)))
                .count();
            (status, events)
        }

        #[tokio::test(flavor = "current_thread")]
        async fn an_upstream_503_through_a_proxy_reaches_the_visitor_but_files_no_sentry_event() {
            let expected: (StatusCode, usize) = (StatusCode::SERVICE_UNAVAILABLE, 0);
            let actual: (StatusCode, usize) = events_filed("/proxy").await;
            assert_eq!(expected, actual);
        }

        #[tokio::test(flavor = "current_thread")]
        async fn a_500_from_a_sites_own_handler_still_files_a_sentry_event() {
            let expected: (StatusCode, usize) = (StatusCode::INTERNAL_SERVER_ERROR, 1);
            let actual: (StatusCode, usize) = events_filed("/boom").await;
            assert_eq!(expected, actual);
        }
    }

    #[cfg(feature = "pages")]
    mod conditional_get {
        use axum::http::{HeaderMap, HeaderValue, header};

        use crate::webserver::server::if_none_match;

        const ETAG: &str = "\"abc123\"";

        fn headers(value: &str) -> HeaderMap {
            let mut headers: HeaderMap = HeaderMap::new();
            headers.insert(
                header::IF_NONE_MATCH,
                HeaderValue::from_str(value).expect("a valid header"),
            );
            headers
        }

        #[test]
        fn a_request_without_the_header_always_gets_the_body() {
            let expected: bool = false;
            let actual: bool = if_none_match(&HeaderMap::new(), ETAG);
            assert_eq!(expected, actual);
        }

        #[test]
        fn the_same_validator_means_the_reader_already_has_this_feed() {
            let expected: bool = true;
            let actual: bool = if_none_match(&headers(ETAG), ETAG);
            assert_eq!(expected, actual);
        }

        #[test]
        fn a_weak_validator_still_matches_because_feeds_need_no_byte_equality() {
            let expected: bool = true;
            let actual: bool = if_none_match(&headers("W/\"abc123\""), ETAG);
            assert_eq!(expected, actual);
        }

        #[test]
        fn a_star_matches_anything_that_exists() {
            let expected: bool = true;
            let actual: bool = if_none_match(&headers("*"), ETAG);
            assert_eq!(expected, actual);
        }

        #[test]
        fn one_match_anywhere_in_the_list_is_enough() {
            // The header is a comma-separated list, so a naive string compare
            // against the whole value would re-send the body to a reader that
            // already holds it.
            let expected: bool = true;
            let actual: bool = if_none_match(&headers("\"other\", \"abc123\""), ETAG);
            assert_eq!(expected, actual);
        }

        #[test]
        fn a_stale_validator_gets_the_new_document() {
            let expected: bool = false;
            let actual: bool = if_none_match(&headers("\"stale\""), ETAG);
            assert_eq!(expected, actual);
        }
    }
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use axum::Router;
    use axum::routing::get;
    use tokio::time::timeout;

    use super::super::shutdown::Shutdown;
    use super::{
        API_PREFIX, AppShutdown, ConnectionLimits, DEFAULT_BODY_LIMIT, DEFAULT_DRAIN_TIMEOUT,
        WebServerError, health, serve_on,
    };

    /// Records whether cleanup ran, and can be made slow enough to overrun the
    /// drain window.
    #[derive(Clone)]
    struct RecordingState {
        ran: Arc<AtomicBool>,
        linger: Option<Duration>,
    }

    impl RecordingState {
        fn instant() -> Self {
            Self {
                ran: Arc::new(AtomicBool::new(false)),
                linger: None,
            }
        }
    }

    impl AppShutdown for RecordingState {
        async fn on_shutdown(&self) {
            if let Some(linger) = self.linger {
                tokio::time::sleep(linger).await;
            }
            self.ran.store(true, Ordering::SeqCst);
        }
    }

    /// Serves `state` on an ephemeral port and returns once serving has ended.
    async fn serve_until_shutdown(
        state: RecordingState,
        shutdown: Shutdown,
    ) -> Result<(), WebServerError> {
        let router: Router = Router::new().route("/health", get(health));
        let cleanup: RecordingState = state.clone();
        // Port 0 asks the OS for a free one; nothing here connects to it.
        serve_on(
            router,
            "127.0.0.1",
            0,
            ConnectionLimits::new(),
            shutdown,
            async move {
                cleanup.on_shutdown().await;
            },
        )
        .await
    }

    #[tokio::test]
    async fn app_cleanup_runs_when_the_shutdown_signal_arrives() {
        let shutdown: Shutdown = Shutdown::manual();
        let state: RecordingState = RecordingState::instant();
        let ran: Arc<AtomicBool> = Arc::clone(&state.ran);

        shutdown.trigger();
        timeout(
            Duration::from_secs(1),
            serve_until_shutdown(state, shutdown.clone()),
        )
        .await
        .expect("serving ended promptly")
        .expect("serving ended cleanly");

        let expected: bool = true;
        let actual: bool = ran.load(Ordering::SeqCst);
        assert_eq!(expected, actual);
    }

    #[tokio::test]
    async fn app_cleanup_never_runs_when_the_server_dies_before_any_signal() {
        // An unparseable host fails before the listener binds, so no signal is
        // ever sent — the hook must be dropped unrun rather than awaited, or a
        // failed boot would hang until the drain window closed.
        let shutdown: Shutdown = Shutdown::manual();
        let state: RecordingState = RecordingState::instant();
        let ran: Arc<AtomicBool> = Arc::clone(&state.ran);
        let cleanup: RecordingState = state.clone();

        let router: Router = Router::new().route("/health", get(health));
        let result: Result<(), WebServerError> = timeout(
            Duration::from_secs(1),
            serve_on(
                router,
                "not-an-ip",
                0,
                ConnectionLimits::new(),
                shutdown,
                async move {
                    cleanup.on_shutdown().await;
                },
            ),
        )
        .await
        .expect("a bind failure returns immediately, it does not wait for cleanup");

        assert!(result.is_err(), "an unparseable host is a bind error");

        let expected: bool = false;
        let actual: bool = ran.load(Ordering::SeqCst);
        assert_eq!(expected, actual);
    }

    #[tokio::test(start_paused = true)]
    async fn a_cleanup_that_overruns_the_window_is_cancelled_rather_than_awaited() {
        // Longer than the ceiling, so the hook cannot finish. With a paused
        // clock this costs no real time; the assertion is that serving still
        // returns, which it cannot do if the hook is awaited to completion.
        let shutdown: Shutdown = Shutdown::manual();
        let state: RecordingState = RecordingState {
            ran: Arc::new(AtomicBool::new(false)),
            linger: Some(DEFAULT_DRAIN_TIMEOUT * 2),
        };
        let ran: Arc<AtomicBool> = Arc::clone(&state.ran);

        shutdown.trigger();
        serve_until_shutdown(state, shutdown.clone())
            .await
            .expect("serving still ends cleanly when cleanup is cancelled");

        let expected: bool = false;
        let actual: bool = ran.load(Ordering::SeqCst);
        assert_eq!(
            expected, actual,
            "the hook was cancelled at its await, so it never reached its final store"
        );
    }

    #[tokio::test]
    async fn a_server_with_nothing_in_flight_stops_at_once_instead_of_waiting_out_the_window() {
        let shutdown: Shutdown = Shutdown::manual();
        let router: Router = Router::new().route("/health", get(health));

        // Port 0 asks the OS for a free one; nothing here connects to it.
        let serving: tokio::task::JoinHandle<Result<(), WebServerError>> = tokio::spawn({
            let shutdown: Shutdown = shutdown.clone();
            async move {
                serve_on(
                    router,
                    "127.0.0.1",
                    0,
                    ConnectionLimits::new(),
                    shutdown,
                    async {},
                )
                .await
            }
        });

        shutdown.trigger();

        // Far below the drain window: an unconditional wait fails here, which
        // is the bug — the window is a ceiling, not a delay.
        timeout(Duration::from_secs(1), serving)
            .await
            .expect("the server returned as soon as the drain began")
            .expect("the serving task did not panic")
            .expect("serving ended cleanly");
    }

    #[test]
    fn the_body_limit_accommodates_an_ordinary_form_post() {
        // 1 KiB — the previous default — rejected almost any real submission,
        // so every project had to override it.
        let expected: usize = 256 * 1024;
        let actual: usize = DEFAULT_BODY_LIMIT;
        assert_eq!(expected, actual);
    }

    #[cfg(feature = "pages")]
    #[test]
    fn stripping_the_prefix_leaves_a_nestable_path() {
        let expected: String = String::from("/boggledygook-a3f2c1d8");
        let actual: String = super::strip_api_prefix("/api/v1/boggledygook-a3f2c1d8");
        assert_eq!(expected, actual);
    }

    #[test]
    fn the_api_prefix_is_the_one_every_project_shares() {
        assert_eq!("/api/v1", API_PREFIX);
    }
}
