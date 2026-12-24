//! `Http` over sockets of its own: reqwest and rustls.

use std::sync::OnceLock;

use super::{Answer, DEFAULT_TIMEOUT, Request};
use crate::bridge::HostValue;
use crate::cap::json;

/// Maximum redirects followed before the request fails.
const MAX_REDIRECTS: usize = 10;

/// Idle connections kept alive per host, so a view that polls one endpoint
/// reuses its connection instead of re-handshaking TLS every refresh.
const POOL_IDLE_PER_HOST: usize = 4;

/// The process-wide client.
///
/// It is built **once** and shared: it owns the connection pool and the TLS
/// session cache, so constructing one per request would re-handshake every
/// time and quietly turn a 40 ms refresh into a 300 ms one. A `OnceLock`
/// rather than a field of `Http` because it is stateless from the app's point
/// of view, and because two `Http` values, the default one and an app's
/// `with_base_url`, should share one connection pool rather than competing
/// for sockets.
fn client() -> Option<&'static reqwest::Client> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(DEFAULT_TIMEOUT)
                .redirect(reqwest::redirect::Policy::limited(MAX_REDIRECTS))
                .pool_max_idle_per_host(POOL_IDLE_PER_HOST)
                .build()
                .ok()
        })
        .as_ref()
}

/// Performs `request` and reads the whole answer.
pub(super) async fn exchange(request: Request) -> Result<Answer, HostValue> {
    let Some(client) = client() else {
        return Err(json::error(
            "client_unavailable",
            "the HTTP client could not be initialised (TLS roots unavailable)",
        ));
    };
    let method = reqwest::Method::from_bytes(request.method.as_bytes()).map_err(|_| {
        json::error(
            "bad_request",
            &format!("`{}` is not an HTTP method", request.method),
        )
    })?;

    let mut builder = client
        .request(method, &request.url)
        .timeout(request.timeout);
    for (name, value) in &request.headers {
        builder = builder.header(name, value);
    }
    if let Some(body) = request.body {
        builder = builder.body(body);
    }

    let response = builder.send().await.map_err(|e| transport_error(&e))?;
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let body = response.text().await.map_err(|e| transport_error(&e))?;
    Ok(Answer {
        status,
        content_type,
        body,
    })
}

/// Maps a transport failure onto the standard error record, naming *which*
/// kind of failure so a view can tell "you are offline" from "that host does
/// not exist" from "it took too long".
fn transport_error(error: &reqwest::Error) -> HostValue {
    let kind = if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connect"
    } else if error.is_decode() {
        "decode"
    } else if error.is_builder() {
        "bad_request"
    } else {
        "transport"
    };
    json::error(kind, &error.to_string())
}
