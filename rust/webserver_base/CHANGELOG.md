# Changelog

Earlier releases are described in the git history and the README.

## 0.7.2

- New: outbound TLS offers hybrid post-quantum key exchange (X25519MLKEM768) first, with a key share. webserver-base now
  depends on `rustls` >= 0.23.49 with the `aws-lc-rs` provider (behind `analytics`, `telegram` and `observability`);
  that version floor makes the hybrid group the first one for every rustls 0.23 in your build (reqwest, sentry, AWS SDK).
  Upgrading is enough.
- The `ring` provider has no post-quantum key exchange at all (only X25519, SECP256R1, SECP384R1). If you call
  `rustls::crypto::ring::default_provider().install_default()` (or build a `ClientConfig` with the ring provider),
  switch to `rustls::crypto::aws_lc_rs::default_provider()`.

## 0.7.1

- Fix: the browser Sentry init ignores errors that mention `__firefox__` (`ignoreErrors: [/__firefox__/]`). Firefox for
  iOS injects `window.__firefox__` (its reader script) and its errors are the browser's, not the site's.

## 0.7.0

- Breaking: removed `WebServer::static_site`, `StaticSite`, `StaticSiteError` and `WebServerError::StaticSite`, and the media-type table that only they used (one canonical way: templates + bundled scripts); `cross_origin_isolation` stays.

## 0.6.0

- Breaking: new `WebServerError::StaticSite` variant (the enum is deliberately not `#[non_exhaustive]`, so an exhaustive
  `match` needs an arm).
- New: `WebServer::static_site(dist)` serves a built static site (a Vite or esbuild `dist/`) from memory: every file at
  its own path, `/` as `index.html`, an `ETag` with `304`s, media types by extension (`.js`/`.mjs`, `.css`, `.wasm`,
  `.json`, images, audio, fonts; anything unknown, such as `.bin`, is `application/octet-stream`). Files whose names
  carry a bundler hash (`assets/index-D2PMriYY.css`, `chunk-AIPD2Z4A.js`) are `public, max-age=31536000, immutable`;
  everything else (`index.html`, fixed-name scripts, data files) is `no-cache`. A missing `index.html` fails the boot
  (`WebServerError::StaticSite`). Only files listed as outputs in `.vite/manifest.json` are immutable; with no
  manifest, a name ending in a dash and exactly eight base64url characters holding a digit and a letter is. A file
  name that is not URL-safe ASCII (or holds `{`, `}`, a leading `:` or `*`) fails the boot naming the file;
  dot-directories (`.vite/`) are never served; symlinks are skipped. No `Range` requests, so not for `<video>` or
  `<audio>` streaming in Safari. Also `.ttf`, `.otf`, `.opus`, `.m4a`, `.glb`, `.gltf` media types. Needs only the `webserver` feature; the new `StaticSite` type is public.
- New: `SecurityHeaders::cross_origin_isolation()` (off by default) sends `Cross-Origin-Opener-Policy: same-origin` and
  `Cross-Origin-Embedder-Policy: require-corp` on every response, which `SharedArrayBuffer` and WebAssembly threads
  need.

## 0.5.3

- Fix: the `/script` relay's `http_client_*` duration now covers the whole call, including reading the body, not just
  the time to the response headers. A retried attempt still ends with its own response.

## 0.5.2

- New: `BaseTemplateData::with_smart_app_banner(SmartAppBanner)` emits `<meta name="apple-itunes-app">` (`app-id`,
  optional `app-clip-bundle-id`, `app-clip-display=card` via `with_app_clip_card()`, and `app-argument` defaulting to
  each page's canonical URL, commas as `%2C`) on every page. Off by default.

## 0.5.1

- The analytics relays now record outbound-call metrics through `OutboundCall`: `http_client_request_duration_seconds`,
  `http_client_request_body_size_bytes` and `http_client_response_body_size_bytes` with `target`/`route` of
  `analytics_script` `/script` (each fetch attempt, retries included), `plausible` `/api/event` and `sentry`
  `/envelope`, and `status` (`error` when the upstream never answered). Response size is the upstream's
  `Content-Length`, absent when streamed. Recorded only with the `webserver` feature (the metrics recorder).

## 0.5.0

- Change: every `WebServer` now sends `SecurityHeaders::new()` by default: `X-Content-Type-Options: nosniff`,
  `Referrer-Policy: strict-origin-when-cross-origin`, a `Permissions-Policy` denying camera, microphone, geolocation,
  payment and USB, and on HTML `frame-ancestors 'none'` plus `X-Frame-Options: DENY`. `security_headers(h)` still
  replaces the whole set. New `WebServer::without_security_headers()` sends none (rarely right).

### Upgrading

Override before upgrading if your site:
- is embedded by another site (itch.io, an iframe): it would stop loading in the frame. Set `frame_ancestors`.
- uses the camera, microphone, geolocation, payment or USB: the browser would now deny them. Set `permissions_policy`
  (for example `geolocation=(self)` for a site that asks for the visitor's location).
- already sets `Referrer-Policy`, `Permissions-Policy` or a `Content-Security-Policy` in its own layer: webserver-base's
  layer wraps the whole router, so its `Referrer-Policy` and `Permissions-Policy` replace yours, and a second
  `Content-Security-Policy` header (`frame-ancestors 'none'`) is added. Move your values into `SecurityHeaders`
  (`referrer_policy`, `permissions_policy`, `content_security_policy`) and delete your layer.

```rust
// Embedded by itch.io, and uses the microphone. Start from the defaults, change only what the site needs.
let server = server.security_headers(
    SecurityHeaders::new()
        .frame_ancestors("https://itch.io https://*.itch.zone")
        .permissions_policy("microphone=(self), camera=(), geolocation=(), payment=(), usb=()"),
);

// Opt out entirely (rarely right):
let server = server.without_security_headers();
```

Local development needs no change: `shakedown devices serve` and `sweep` proxy the site and rewrite its framing
headers.

## 0.4.8

- Change: an HTML page with an enforced `ContentSecurityPolicy` now gets ONE `Content-Security-Policy` header, with
  `frame-ancestors` merged in, instead of two. A site's own `frame-ancestors` is never loosened: ours wins when it is
  `'none'`, the site's stays when it is `'none'` or lists the same sources, and any other pair keeps two enforced
  headers (the browser intersects them, as before). A report-only policy still gets `frame-ancestors` in its own
  enforced header. Merging is skipped when the policy holds `;`, `,` or control characters (two headers then, as
  before). Non-HTML responses are unchanged.

## 0.4.7

- Fix: since 0.4.6 every line of a rendered page was indented by two spaces, because the layout included the page
  body as an indented partial and Handlebars indents every line of an indented partial. That corrupted multi-line
  text in `<textarea>` and `<pre>`. The include now sits at column 0, and a test pins the bytes.

## 0.4.6

- New `WebServer::security_headers(SecurityHeaders)`: `nosniff`, `Referrer-Policy`, `Permissions-Policy`, and on HTML
  `frame-ancestors` plus `X-Frame-Options`; optional `ContentSecurityPolicy` (report-only or enforced) with a
  per-request nonce, exposed to every template as `{{nonce}}` and written on the layout's own scripts. The layer
  sets headers only. Off unless called. See the README.
- `TemplateData` gains a `nonce` field (`{{nonce}}`, empty without a policy that uses it).
- New dependency `uuid` (already in the tree), under the `webserver` feature.

## 0.4.5

- `http_request_duration_seconds` uses the OpenTelemetry default buckets (0.005, 0.01, 0.025, 0.05, 0.075, 0.1,
  0.25, 0.5, 0.75, 1, 2.5, 5, 7.5, 10 s): 0.075, 0.75 and 7.5 are new. Metric names are unchanged.
- New `http_request_body_size_bytes` and `http_response_body_size_bytes` (`method`, `route`; buckets 256 B to 4 MiB),
  counted as bodies stream, never buffered. Response size is before compression.
- New outbound-call metrics `http_client_request_duration_seconds`, `http_client_request_body_size_bytes` and
  `http_client_response_body_size_bytes` (`target`, `route`, `status`), recorded with `OutboundCall` or
  `record_outbound`. See the README.
- `text/event-stream` responses record no response size (they never end on their own). An `OutboundCall` dropped
  without `finish` records `status="error"`.
- New dependency `http-body` (already in the tree through axum), under the `webserver` feature.

## 0.4.4

- `http_accept_errors_total{listener="app"}` and `{listener="metrics"}` are registered at 0 when the metrics
  recorder starts, so the series exist before the first accept error.
- The startup line `listening on http://{address}` now ends with `(webserver-base {version})`.

## 0.4.3

- The server's own accept loop replaces `axum::serve`, which ran hyper with no timer and so with no timeout. A
  connection that sends no request headers for 30 s (`DEFAULT_HEADER_READ_TIMEOUT`), idle keep-alive time included,
  is closed. At most 4096 connections (`DEFAULT_MAX_CONNECTIONS`) are served at once; past that the server stops
  accepting until one closes. Both are set with `WebServer::connection_limits(ConnectionLimits)`.
- A failed accept (out of file descriptors) backs off from 10 ms to 1 s and logs `accept error: {e}; backing off`
  once per minute, instead of `accept error: {e}` at `error` every second. New metrics: `http_accept_errors_total`
  and `http_open_connections`, both with a `listener` label (`app` or `metrics`). An upgraded connection (a
  `WebSocket`) keeps its cap slot and gauge count until its socket closes.
- `DeliberateOverload` and `overloaded(retry_after)`: mark a deliberate `503` so the trace layer does not log it
  as an error (and so Sentry gets no event for it).
- `WebServerError::Serve` is no longer returned (serving cannot fail once bound); the variant stays.

## 0.4.2

- `FrontendParams::with_browser_release(release)`: an optional Sentry `release` in the browser init, JSON-escaped (`<`
  becomes `\u003c`, so `</script>` cannot end the inline script; U+2028 and U+2029 become `\u2028` and `\u2029`). Without it the page is byte-identical to 0.4.1.
- `SentryBrowser` gains `release_js: Option<String>`; code that builds one by struct literal must set it.
