//! The browser's `fetch`, for [`files`](crate::files) and the `Http`
//! capability.
//!
//! What `fetch` hands back lives on the page's one thread and is not `Send`,
//! while a controller's future is `Send` on every target. So the exchange runs
//! as a task of its own and only its answer, plain data, crosses to the caller.
//! A caller that stops waiting aborts the exchange, as dropping a request does
//! on a native target.

use std::time::Duration;

use bytes::Bytes;
use tokio::sync::oneshot;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{AbortController, Headers, RequestInit, Response, TextDecoder};

/// The largest body the browser finishes sending for a page that has gone.
/// The limit is the Fetch standard's and is shared by every such request.
const KEEPALIVE_BYTES: usize = 64 * 1024;

/// One request.
#[derive(Debug)]
pub struct Request {
    /// The method, upper case.
    pub method: String,
    /// Where to: absolute, or relative to the page.
    pub url: String,
    /// The headers to send.
    pub headers: Vec<(String, String)>,
    /// The body, if any.
    pub body: Option<String>,
    /// How long the whole exchange may take.
    pub timeout: Option<Duration>,
    /// Whether a page that is closed lets it finish.
    pub outlives_the_page: bool,
}

impl Request {
    /// Reads `url`, for as long as it takes.
    #[must_use]
    pub fn get(url: String) -> Self {
        Self {
            method: "GET".to_string(),
            url,
            headers: Vec::new(),
            body: None,
            timeout: None,
            outlives_the_page: false,
        }
    }
}

/// What a server answered.
#[derive(Debug)]
pub struct Answer {
    /// The status code.
    pub status: u16,
    /// The `content-type` header, or nothing.
    pub content_type: String,
    /// The body, whole.
    pub body: Bytes,
}

impl Answer {
    /// The body as text, in the character set the `content-type` names, or
    /// UTF-8. Bytes that are not text in it become U+FFFD.
    #[must_use]
    pub fn text(&self) -> String {
        let charset = self
            .content_type
            .split(';')
            .filter_map(|part| part.trim().split_once('='))
            .find(|(name, _)| name.trim().eq_ignore_ascii_case("charset"))
            .map(|(_, set)| set.trim().trim_matches('"'))
            .filter(|set| !set.eq_ignore_ascii_case("utf-8"));
        charset
            .and_then(|set| TextDecoder::new_with_label(set).ok())
            .and_then(|decoder| decoder.decode_with_u8_array(&self.body).ok())
            .unwrap_or_else(|| String::from_utf8_lossy(&self.body).into_owned())
    }
}

/// Why there is no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The request itself is wrong: a method or a header there is no such
    /// thing as.
    Refused(String),
    /// The time ran out.
    TimedOut,
    /// No answer, and the browser does not say more than that on purpose: the
    /// network is down, the host does not exist, or the server does not let
    /// this page read it (CORS).
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) | Self::Failed(why) => f.write_str(why),
            Self::TimedOut => f.write_str("the request timed out"),
        }
    }
}

impl std::error::Error for Error {}

/// Aborts the exchange when the caller is gone, and only then.
struct Aborter(AbortController);

impl Drop for Aborter {
    fn drop(&mut self) {
        // After the answer this does nothing.
        self.0.abort();
    }
}

/// Sends `request` and reads the whole answer.
///
/// # Errors
///
/// [`Error`], in which a server that answered with a failing status does not
/// count: that is an answer.
pub async fn fetch(request: Request) -> Result<Answer, Error> {
    let timeout = request.timeout;
    let (mut done, answer) = oneshot::channel();
    wasm_bindgen_futures::spawn_local(async move {
        let abort = match AbortController::new() {
            Ok(abort) => Aborter(abort),
            Err(e) => {
                let _ = done.send(Err(Error::Failed(text_of(&e))));
                return;
            }
        };
        let result = {
            let mut exchange = std::pin::pin!(exchange(request, &abort.0));
            let mut gone = std::pin::pin!(done.closed());
            std::future::poll_fn(|cx| {
                if gone.as_mut().poll(cx).is_ready() {
                    return std::task::Poll::Ready(None);
                }
                exchange.as_mut().poll(cx).map(Some)
            })
            .await
        };
        if let Some(result) = result {
            let _ = done.send(result);
        }
    });
    let gone = || Error::Failed("the page is closing".to_string());
    match timeout {
        None => answer.await.map_err(|_| gone())?,
        Some(at_most) => match crate::task::timeout(at_most, answer).await {
            Ok(answer) => answer.map_err(|_| gone())?,
            Err(_) => Err(Error::TimedOut),
        },
    }
}

async fn exchange(request: Request, abort: &AbortController) -> Result<Answer, Error> {
    let refused = |e: JsValue| Error::Refused(text_of(&e));
    let failed = |e: JsValue| Error::Failed(text_of(&e));

    let init = RequestInit::new();
    init.set_method(&request.method);
    init.set_signal(Some(&abort.signal()));
    if !request.headers.is_empty() {
        let headers = Headers::new().map_err(refused)?;
        for (name, value) in &request.headers {
            headers.append(name, value).map_err(refused)?;
        }
        init.set_headers(&headers);
    }
    let small = request
        .body
        .as_ref()
        .is_none_or(|b| b.len() < KEEPALIVE_BYTES);
    if request.outlives_the_page && small {
        // Not in `web-sys`'s typed surface.
        js_sys::Reflect::set(&init, &"keepalive".into(), &JsValue::TRUE).map_err(refused)?;
    }
    if let Some(body) = &request.body {
        init.set_body(&JsValue::from_str(body));
    }
    let to_send = web_sys::Request::new_with_str_and_init(&request.url, &init).map_err(refused)?;
    let window = web_sys::window().ok_or_else(|| Error::Failed("no window".to_string()))?;
    let response = JsFuture::from(window.fetch_with_request(&to_send))
        .await
        .map_err(failed)?;
    let response: Response = response.dyn_into().map_err(failed)?;
    let content_type = response
        .headers()
        .get("content-type")
        .ok()
        .flatten()
        .unwrap_or_default();
    let body = JsFuture::from(response.array_buffer().map_err(failed)?)
        .await
        .map_err(failed)?;
    Ok(Answer {
        status: response.status(),
        content_type,
        body: js_sys::Uint8Array::new(&body).to_vec().into(),
    })
}

/// What a JavaScript error says.
pub(crate) fn text_of(error: &JsValue) -> String {
    error
        .dyn_ref::<js_sys::Error>()
        .map_or_else(|| format!("{error:?}"), |e| String::from(e.message()))
}
