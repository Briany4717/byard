//! `Store` in a page: the same JSON document, as one `localStorage` item.
//!
//! `localStorage` belongs to the origin and is shared by every tab open on it,
//! so the document is read again for each operation. A read, a change and a
//! write happen in one turn of the event loop, and the browser does not let
//! another tab in between them: two tabs that each set a key keep both. The
//! document is the size of a settings file, so the read is a parse of a few
//! kilobytes and not worth remembering.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wasm_bindgen::JsValue;

use crate::bridge::HostValue;

use super::{document, read_document};

/// Another tab may have written since the last look.
pub(super) const SHARED: bool = true;

/// The prefix of the names the app `app_id` keeps things under. A page has no
/// directories; two apps on one origin (two projects of one GitHub Pages
/// user, say) must still not share a store.
#[must_use]
pub fn data_dir(app_id: &str) -> PathBuf {
    PathBuf::from(app_id)
}

/// The origin's storage. A browser set to refuse it throws here or answers
/// with nothing.
fn storage() -> Result<web_sys::Storage, String> {
    web_sys::window()
        .and_then(|window| window.local_storage().ok().flatten())
        .ok_or_else(|| "this browser does not let the page keep data".to_string())
}

fn said(error: &JsValue) -> String {
    crate::fetch::text_of(error)
}

/// Reads the document, or an empty map if there is none.
#[allow(clippy::unused_async, reason = "the disk's side waits for its thread")]
pub(super) async fn load(path: &Path) -> (BTreeMap<String, HostValue>, Option<String>) {
    let key = path.display().to_string();
    let text = storage().and_then(|s| s.get_item(&key).map_err(|e| said(&e)));
    match text {
        Ok(Some(text)) => {
            let (map, note) = read_document(&text, path);
            if note.is_some() {
                // Put aside, so that it is reported once and the store goes on
                // empty, as one on a disk does.
                let _ = storage().and_then(|s| {
                    let aside = s.set_item(&format!("{key}.broken"), &text);
                    aside
                        .and_then(|()| s.remove_item(&key))
                        .map_err(|e| said(&e))
                });
            }
            (map, note)
        }
        Ok(None) => (BTreeMap::new(), None),
        Err(e) => (
            BTreeMap::new(),
            Some(format!("could not read the store: {e}")),
        ),
    }
}

/// Writes `map` over the document. The browser replaces an item whole or not
/// at all.
#[allow(clippy::unused_async, reason = "the disk's side waits for its thread")]
pub(super) async fn save(path: &Path, map: &BTreeMap<String, HostValue>) -> Result<(), String> {
    storage()?
        .set_item(&path.display().to_string(), &document(map))
        .map_err(|e| format!("could not write the store: {}", said(&e)))
}
