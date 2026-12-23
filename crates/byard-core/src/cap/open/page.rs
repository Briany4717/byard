//! Opening a URL from a page, and saying what a page has no way to do.

use wasm_bindgen::JsCast;

use super::system::{SystemError, url_scheme};

/// Opens `url` in a tab of its own, or with the program the user has for it.
///
/// A link that is clicked, not `window.open`: `mailto:` and its like leave no
/// empty tab behind, and the page it opens gets no hold on this one.
pub(super) fn open(url: &str) -> Result<(), SystemError> {
    // It would run in this page, with everything this page may do. A manifest
    // that lists it was not written with a browser in mind.
    if url_scheme(url).as_deref() == Some("javascript") {
        return Err(SystemError::failed("a page opens no `javascript:` URL"));
    }
    let failed = || SystemError::failed("the browser did not take it");
    let link = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.create_element("a").ok())
        .and_then(|link| link.dyn_into::<web_sys::HtmlAnchorElement>().ok())
        .ok_or_else(failed)?;
    link.set_href(url);
    link.set_target("_blank");
    link.set_rel("noopener noreferrer");
    link.click();
    Ok(())
}

/// A page has no file manager to show `path` in.
#[allow(clippy::unused_async)] // The desktop asks the file manager and waits.
pub(super) async fn reveal(_path: String) -> Result<(), SystemError> {
    Err(SystemError::unsupported(
        "a page cannot show a file in the file manager",
    ))
}
