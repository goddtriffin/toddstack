//! Metrics for every HTTP attempt this crate makes to the accounts service.
//!
//! They use webserver-base's names and labels (`http_client_request_duration_seconds`,
//! `http_client_request_body_size_bytes`, `http_client_response_body_size_bytes`; `target`, `route`, `status`), so
//! an app that runs webserver-base's `/metrics` listener exports them with no setup. Without a recorder they cost
//! nothing. `target` is always `accounts`; `route` is a fixed template such as `GET /api/v1/players/{id}/friends`,
//! never an id, name, token or query.

use std::time::Instant;

use reqwest::{Client, Method, Request, Response};

/// The `target` label of every call.
const TARGET: &str = "accounts";

/// The `route` of a call that matches no template below (a new endpoint not listed yet).
const UNKNOWN: &str = "OTHER";

/// A route under the Server API that may or may not sit below `/players/{id}`:
/// `(method, path, bare route, route under /players/{id})`.
type Scoped = (&'static str, &'static str, &'static str, &'static str);

macro_rules! scoped {
    ($($method:literal $path:literal),* $(,)?) => {
        &[$((
            $method,
            $path,
            concat!($method, " /api/v1", $path),
            concat!($method, " /api/v1/players/{id}", $path),
        )),*]
    };
}

/// Player routes: `/players/{id}<path>` for `Accounts::player`, bare `<path>` for the deprecated `Friends`.
const SCOPED: &[Scoped] = scoped![
    "GET" "/friends",
    "GET" "/friends/relationships",
    "GET" "/friends/requests",
    "POST" "/friends/requests",
    "POST" "/friends/requests/{id}/accept",
    "POST" "/friends/requests/{id}/decline",
    "DELETE" "/friends/requests/{id}",
    "DELETE" "/friends/{id}",
    "GET" "/blocks",
    "POST" "/blocks",
    "PUT" "/blocks/{id}",
    "DELETE" "/blocks/{id}",
    "POST" "/events",
    "GET" "/inbox",
    "POST" "/inbox/{id}/read",
    "GET" "/mutes",
    "PUT" "/mutes/{id}",
    "DELETE" "/mutes/{id}",
    "PUT" "/time-zone",
    "PUT" "/me/time-zone",
];

/// Every other route: `(method, full path, route)`.
const FIXED: &[(&str, &str, &str)] = &[
    ("GET", "/api/v1/players/{id}", "GET /api/v1/players/{id}"),
    ("GET", "/api/v1/profiles/{id}", "GET /api/v1/profiles/{id}"),
    (
        "GET",
        "/api/v1/profiles/by-username/{name}",
        "GET /api/v1/profiles/by-username/{name}",
    ),
    ("POST", "/api/v1/reports", "POST /api/v1/reports"),
    ("POST", "/api/v1/devices", "POST /api/v1/devices"),
    ("DELETE", "/api/v1/devices", "DELETE /api/v1/devices"),
    (
        "POST",
        "/api/v1/notifications",
        "POST /api/v1/notifications",
    ),
    (
        "POST",
        "/api/v1/notifications/cancel",
        "POST /api/v1/notifications/cancel",
    ),
    (
        "GET",
        "/api/v1/notifications/{id}",
        "GET /api/v1/notifications/{id}",
    ),
    ("POST", "/api/v1/friends-of", "POST /api/v1/friends-of"),
    (
        "GET",
        "/api/v1/revoked-tokens",
        "GET /api/v1/revoked-tokens",
    ),
    ("POST", "/oidc/token", "POST /oidc/token"),
    (
        "POST",
        "/oidc/token/revocation",
        "POST /oidc/token/revocation",
    ),
    ("GET", "/oidc/jwks", "GET /oidc/jwks"),
    ("GET", "/oidc/me", "GET /oidc/me"),
];

/// Whether `path` fits `template`, where a `{..}` segment matches any one segment.
fn fits(template: &str, path: &str) -> bool {
    let mut want = template.split('/');
    let mut have = path.split('/');
    loop {
        match (want.next(), have.next()) {
            (None, None) => return true,
            (Some(w), Some(h)) if (w.starts_with('{') && !h.is_empty()) || w == h => {}
            _ => return false,
        }
    }
}

/// The fixed template for a call, from its method and URL path.
pub(crate) fn route(method: &Method, path: &str) -> &'static str {
    let method: &str = method.as_str();
    let api: &str = path.strip_prefix("/api/v1").unwrap_or(path);
    let (scoped, rest): (bool, &str) = match api.strip_prefix("/players/") {
        Some(after) => (true, after.find('/').map_or("", |i| &after[i..])),
        None => (false, api),
    };
    for (m, template, bare, under_player) in SCOPED {
        if *m == method && fits(template, rest) {
            return if scoped { under_player } else { bare };
        }
    }
    FIXED
        .iter()
        .find(|(m, template, _)| *m == method && fits(template, path))
        .map_or(UNKNOWN, |(_, _, route)| route)
}

#[expect(
    clippy::cast_precision_loss,
    reason = "a size past 2^53 bytes only loses precision inside a histogram bucket"
)]
const fn sample(bytes: usize) -> f64 {
    bytes as f64
}

/// Records one attempt. `response_bytes` is `None` when no body came.
fn record(
    route: &'static str,
    status: Option<u16>,
    started: Instant,
    request_bytes: usize,
    response_bytes: Option<usize>,
) {
    let status: String = match status {
        Some(code @ 100..=599) => code.to_string(),
        Some(_) => String::from("other"),
        None => String::from("error"),
    };
    metrics::histogram!(
        "http_client_request_duration_seconds",
        "target" => TARGET, "route" => route, "status" => status.clone()
    )
    .record(started.elapsed().as_secs_f64());
    metrics::histogram!(
        "http_client_request_body_size_bytes",
        "target" => TARGET, "route" => route, "status" => status.clone()
    )
    .record(sample(request_bytes));
    if let Some(bytes) = response_bytes {
        metrics::histogram!(
            "http_client_response_body_size_bytes",
            "target" => TARGET, "route" => route, "status" => status
        )
        .record(sample(bytes));
    }
}

/// Sends one HTTP attempt and records it exactly once, whatever the outcome.
///
/// The body is read here (every answer from the accounts service is small JSON) so the response size is the real
/// byte count, and the caller gets an equivalent response to read. A failure to read the body counts as the
/// attempt's one record, with its status and no response size.
pub(crate) async fn attempt(client: &Client, request: Request) -> reqwest::Result<Response> {
    let route: &'static str = route(request.method(), request.url().path());
    let request_bytes: usize = request
        .body()
        .and_then(reqwest::Body::as_bytes)
        .map_or(0, <[u8]>::len);
    let started: Instant = Instant::now();
    let response: Response = match client.execute(request).await {
        Ok(response) => response,
        Err(error) => {
            record(route, None, started, request_bytes, None);
            return Err(error);
        }
    };
    let status: reqwest::StatusCode = response.status();
    let version: reqwest::Version = response.version();
    let headers: reqwest::header::HeaderMap = response.headers().clone();
    match response.bytes().await {
        Ok(body) => {
            record(
                route,
                Some(status.as_u16()),
                started,
                request_bytes,
                Some(body.len()),
            );
            let mut rebuilt: http::Response<reqwest::Body> = http::Response::new(body.into());
            *rebuilt.status_mut() = status;
            *rebuilt.version_mut() = version;
            *rebuilt.headers_mut() = headers;
            Ok(Response::from(rebuilt))
        }
        Err(error) => {
            record(route, Some(status.as_u16()), started, request_bytes, None);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::time::Duration;

    use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle, PrometheusRecorder};
    use reqwest::{Client, Method};
    use tokio::net::TcpListener;

    use super::{attempt, route};
    use crate::retry::tests::{FAST, Scripted};

    /// Runs `work` with a recorder of its own, so the counts are exact, and returns what it exported.
    fn exported<F: Future<Output = ()>>(work: F) -> String {
        let recorder: PrometheusRecorder = PrometheusBuilder::new().build_recorder();
        let handle: PrometheusHandle = recorder.handle();
        metrics::with_local_recorder(&recorder, || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(work);
        });
        handle.render()
    }

    fn line(series: &str, route: &str, status: &str, value: &str) -> String {
        format!(r#"{series}{{target="accounts",route="{route}",status="{status}"}} {value}"#)
    }

    #[test]
    fn routes_are_templates_never_ids_tokens_or_queries() {
        let cases: [(Method, &str, &str); 14] = [
            (
                Method::GET,
                "/api/v1/players/u_123/friends",
                "GET /api/v1/players/{id}/friends",
            ),
            (
                Method::GET,
                "/api/v1/players/u_123",
                "GET /api/v1/players/{id}",
            ),
            (
                Method::POST,
                "/api/v1/players/u_123/friends/requests/x9/accept",
                "POST /api/v1/players/{id}/friends/requests/{id}/accept",
            ),
            (
                Method::PUT,
                "/api/v1/players/u_123/mutes/kind-1",
                "PUT /api/v1/players/{id}/mutes/{id}",
            ),
            (Method::GET, "/api/v1/friends", "GET /api/v1/friends"),
            (
                Method::DELETE,
                "/api/v1/blocks/abc",
                "DELETE /api/v1/blocks/{id}",
            ),
            (
                Method::GET,
                "/api/v1/profiles/abc",
                "GET /api/v1/profiles/{id}",
            ),
            (
                Method::GET,
                "/api/v1/profiles/by-username/some%20name",
                "GET /api/v1/profiles/by-username/{name}",
            ),
            (
                Method::POST,
                "/api/v1/notifications",
                "POST /api/v1/notifications",
            ),
            (
                Method::GET,
                "/api/v1/notifications/n1",
                "GET /api/v1/notifications/{id}",
            ),
            (Method::POST, "/oidc/token", "POST /oidc/token"),
            (
                Method::POST,
                "/oidc/token/revocation",
                "POST /oidc/token/revocation",
            ),
            (Method::GET, "/oidc/jwks", "GET /oidc/jwks"),
            (Method::GET, "/api/v1/not-listed/secret-token", "OTHER"),
        ];
        for (method, path, expected) in cases {
            assert_eq!(expected, route(&method, path), "{method} {path}");
        }
    }

    #[test]
    fn every_retry_attempt_is_recorded_with_its_own_status_and_real_sizes() {
        let rendered: String = exported(async {
            let server: Scripted =
                Scripted::start(vec![(503, "", Duration::ZERO), (200, "", Duration::ZERO)]).await;
            let client: Client = Client::new();
            let request = client.get(&server.url).build().unwrap();
            let response = crate::retry::execute(&client, request, &FAST)
                .await
                .unwrap();
            assert_eq!(200, response.status().as_u16());
            assert_eq!(
                "{}",
                response.text().await.unwrap(),
                "the caller still reads the body"
            );
            assert_eq!(2, server.hits());
        });
        let route: &str = "GET /api/v1/friends";
        for status in ["503", "200"] {
            for series in [
                "http_client_request_duration_seconds_count",
                "http_client_request_body_size_bytes_count",
                "http_client_response_body_size_bytes_count",
            ] {
                let expected: String = line(series, route, status, "1");
                assert!(
                    rendered.contains(&expected),
                    "{expected} missing: {rendered}"
                );
            }
            let size: String = line(
                "http_client_response_body_size_bytes_sum",
                route,
                status,
                "2",
            );
            assert!(rendered.contains(&size), "{size} missing: {rendered}");
        }
    }

    #[test]
    fn a_request_body_is_counted_by_its_real_byte_length() {
        let body: &str = r#"{"idempotency_key":"k1"}"#;
        let rendered: String = exported(async {
            let server: Scripted = Scripted::start(vec![(200, "", Duration::ZERO)]).await;
            let client: Client = Client::new();
            let request = client
                .post(server.url.replace("/friends", "/events"))
                .body(body)
                .build()
                .unwrap();
            attempt(&client, request).await.unwrap();
        });
        let expected: String = line(
            "http_client_request_body_size_bytes_sum",
            "POST /api/v1/events",
            "200",
            &body.len().to_string(),
        );
        assert!(
            rendered.contains(&expected),
            "{expected} missing: {rendered}"
        );
    }

    #[test]
    fn a_failed_attempt_records_one_error_and_no_sizes() {
        let rendered: String = exported(async {
            let listener: TcpListener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url: String = format!("http://{}/oidc/jwks", listener.local_addr().unwrap());
            drop(listener);
            let client: Client = Client::new();
            let request = client.get(url).build().unwrap();
            assert!(attempt(&client, request).await.is_err());
        });
        let expected: String = line(
            "http_client_request_duration_seconds_count",
            "GET /oidc/jwks",
            "error",
            "1",
        );
        assert!(
            rendered.contains(&expected),
            "{expected} missing: {rendered}"
        );
        assert!(
            !rendered.contains("response_body_size_bytes_count"),
            "no response, no size: {rendered}"
        );
    }
}
