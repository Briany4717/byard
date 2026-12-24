//! `Http` in a page: the browser's `fetch`, and so the browser's rules.
//!
//! The browser holds the connections, the certificates, the cookies and the
//! cache, and it decides what a page may read: an answer from another origin
//! reaches the program only if that server allows it (CORS), and a page served
//! over HTTPS may not ask over HTTP. A URL that names no origin, `/api/items`,
//! is the page's own.

use super::{Answer, Request};
use crate::bridge::HostValue;
use crate::cap::json;
use crate::fetch::{self, Error, fetch};

/// Performs `request` and reads the whole answer.
pub(super) async fn exchange(request: Request) -> Result<Answer, HostValue> {
    // What `abandoned_on_exit` says on a native target: whatever may change
    // something on the server is let finish.
    let changes_something = !matches!(request.method.as_str(), "GET" | "HEAD");
    let answer = fetch(fetch::Request {
        method: request.method,
        url: request.url,
        headers: request.headers,
        body: request.body,
        timeout: Some(request.timeout),
        outlives_the_page: changes_something,
    })
    .await
    .map_err(|e| transport_error(&e))?;
    Ok(Answer {
        status: answer.status,
        body: answer.text(),
        content_type: answer.content_type,
    })
}

/// Maps a failure onto the standard error record, with the same kinds a
/// native build gives.
///
/// The browser reports a network that is down, a host that does not exist and
/// a server that does not allow the page as one and the same error, so that a
/// page cannot probe the network it runs in. All three are `connect`.
fn transport_error(error: &Error) -> HostValue {
    match error {
        Error::Refused(why) => json::error("bad_request", why),
        Error::TimedOut => json::error("timeout", &error.to_string()),
        Error::Failed(why) => json::error(
            "connect",
            &format!(
                "{why}: the network is down, there is no such host, or its server does not \
                 allow this page (CORS)"
            ),
        ),
    }
}
