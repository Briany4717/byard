//! Serialised `WebKitWebViewSessionState` and live scroll/form snapshot,
//! packed into a base64 string.

use std::ffi::{CStr, CString};
use std::fmt::Write as _;

use super::ffi::{Api, GCallback, NULL, Ptr, api};

const MAGIC: &[u8; 8] = b"BYARDS01";
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Captures scroll position and non-sensitive form field values for the live
/// document as JSON.
pub(super) const CAPTURE_JS: &str = r"(() => {
  const fields = [];
  const list = document.querySelectorAll('input, textarea, select');
  for (let i = 0; i < list.length; i++) {
    const el = list[i];
    const tag = el.tagName;
    const type = (el.type || '').toLowerCase();
    if (tag === 'INPUT' && (type === 'password' || type === 'file' || type === 'hidden' || type === 'submit' || type === 'button' || type === 'reset' || type === 'image')) {
      continue;
    }
    const entry = { i: i, t: tag, y: type, id: el.id || '', n: el.name || '' };
    if (tag === 'INPUT' && (type === 'checkbox' || type === 'radio')) {
      entry.c = !!el.checked;
    } else if (tag === 'SELECT') {
      entry.s = el.selectedIndex;
    } else {
      entry.v = el.value;
    }
    fields.push(entry);
  }
  return JSON.stringify({
    u: location.href,
    x: window.scrollX || 0,
    y: window.scrollY || 0,
    f: fields
  });
})()";

/// Builds a JS snippet that restores scroll position and form fields from
/// `snapshot_json` when the loaded document URL matches.
pub(super) fn restore_js(snapshot_json: &str) -> String {
    let mut escaped = String::with_capacity(snapshot_json.len() + 16);
    for ch in snapshot_json.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\u{2028}' => escaped.push_str("\\u2028"),
            '\u{2029}' => escaped.push_str("\\u2029"),
            other => escaped.push(other),
        }
    }
    let mut script = String::new();
    let _ = write!(
        script,
        r#"(() => {{
  const snap = JSON.parse("{escaped}");
  if (!snap || snap.u !== location.href) return;
  const list = document.querySelectorAll('input, textarea, select');
  if (Array.isArray(snap.f)) {{
    for (const entry of snap.f) {{
      let el = null;
      if (entry.id) el = document.getElementById(entry.id);
      if (!el && Number.isInteger(entry.i) && entry.i >= 0 && entry.i < list.length) {{
        const cand = list[entry.i];
        if (cand && cand.tagName === entry.t) el = cand;
      }}
      if (!el) continue;
      const type = (el.type || '').toLowerCase();
      if (el.tagName === 'INPUT' && (type === 'checkbox' || type === 'radio')) {{
        if (typeof entry.c === 'boolean') el.checked = entry.c;
      }} else if (el.tagName === 'SELECT') {{
        if (typeof entry.s === 'number') el.selectedIndex = entry.s;
      }} else if (typeof entry.v === 'string') {{
        el.value = entry.v;
      }}
    }}
  }}
  window.scrollTo(snap.x || 0, snap.y || 0);
}})()"#
    );
    script
}

/// Evaluates `script` asynchronously in `web`'s main frame and passes any
/// stringified result to `on_done` on the WPE thread.
pub(super) unsafe fn eval_js(
    api_ref: &'static Api,
    web: Ptr,
    script: &str,
    on_done: impl FnOnce(Option<String>) + 'static,
) {
    struct EvalCallback {
        on_done: Box<dyn FnOnce(Option<String>)>,
    }

    unsafe extern "C" fn finished(source: Ptr, res: Ptr, data: Ptr) {
        // SAFETY: `data` was boxed by `eval_js` and belongs to this single invocation.
        let callback = unsafe { Box::from_raw(data.cast::<EvalCallback>()) };
        let Ok(api_ref) = api() else {
            (callback.on_done)(None);
            return;
        };
        let mut err: Ptr = NULL;
        // SAFETY: `source` is the WebKitWebView and `res` is a live GAsyncResult.
        let val = unsafe {
            (api_ref.webkit_web_view_evaluate_javascript_finish)(source, res, &raw mut err)
        };
        if val.is_null() {
            (callback.on_done)(None);
            return;
        }
        // SAFETY: `val` is a live JSCValue owned by this callback until unref.
        let out = unsafe {
            let str_ptr = (api_ref.jsc_value_to_string)(val);
            let text = if str_ptr.is_null() {
                None
            } else {
                let s = CStr::from_ptr(str_ptr).to_string_lossy().into_owned();
                (api_ref.g_free)(str_ptr.cast());
                Some(s)
            };
            (api_ref.g_object_unref)(val);
            text
        };
        (callback.on_done)(out);
    }

    let Ok(c_script) = CString::new(script) else {
        on_done(None);
        return;
    };
    let data = Box::into_raw(Box::new(EvalCallback {
        on_done: Box::new(on_done),
    }));
    // SAFETY: `web` is live on the WPE thread; `finished` runs once and frees `data`.
    unsafe {
        (api_ref.webkit_web_view_evaluate_javascript)(
            web,
            c_script.as_ptr(),
            -1,
            std::ptr::null(),
            std::ptr::null(),
            NULL,
            finished as GCallback,
            data.cast(),
        );
    }
}

/// Captures `web`'s current session state plus any live `snapshot` JSON as a
/// base64 envelope, if any history exists to restore.
pub(super) unsafe fn capture(api_ref: &Api, web: Ptr, snapshot: Option<&str>) -> Option<String> {
    // SAFETY: caller ensures `web` is a live WebKitWebView on the WPE thread.
    unsafe {
        let bfl = (api_ref.webkit_web_view_get_back_forward_list)(web);
        if bfl.is_null() || (api_ref.webkit_back_forward_list_get_length)(bfl) == 0 {
            return None;
        }
        let state = (api_ref.webkit_web_view_get_session_state)(web);
        if state.is_null() {
            return None;
        }
        let bytes = (api_ref.webkit_web_view_session_state_serialize)(state);
        (api_ref.webkit_web_view_session_state_unref)(state);
        if bytes.is_null() {
            return None;
        }
        let mut len = 0usize;
        let ptr = (api_ref.g_bytes_get_data)(bytes, &raw mut len);
        let encoded = if ptr.is_null() || len == 0 {
            None
        } else {
            let slice = std::slice::from_raw_parts(ptr, len);
            Some(pack(slice, snapshot))
        };
        (api_ref.g_bytes_unref)(bytes);
        encoded
    }
}

/// Restores `web` from a base64 session envelope before its first load and
/// starts navigating to the restored current history entry, returning
/// `(uri, snapshot_json)`.
pub(super) unsafe fn restore(
    api_ref: &Api,
    web: Ptr,
    encoded: &str,
) -> Option<(String, Option<String>)> {
    let (wk_bytes, snapshot) = unpack(encoded)?;
    if wk_bytes.is_empty() {
        return None;
    }
    // SAFETY: caller ensures `web` is a live WebKitWebView on the WPE thread.
    unsafe {
        let bytes = (api_ref.g_bytes_new)(wk_bytes.as_ptr().cast(), wk_bytes.len());
        if bytes.is_null() {
            return None;
        }
        let state = (api_ref.webkit_web_view_session_state_new)(bytes);
        (api_ref.g_bytes_unref)(bytes);
        if state.is_null() {
            return None;
        }
        (api_ref.webkit_web_view_restore_session_state)(web, state);
        (api_ref.webkit_web_view_session_state_unref)(state);

        let bfl = (api_ref.webkit_web_view_get_back_forward_list)(web);
        if bfl.is_null() {
            return None;
        }
        let item = (api_ref.webkit_back_forward_list_get_current_item)(bfl);
        if item.is_null() {
            return None;
        }
        let uri_ptr = (api_ref.webkit_back_forward_list_item_get_uri)(item);
        let uri = if uri_ptr.is_null() {
            String::new()
        } else {
            CStr::from_ptr(uri_ptr).to_string_lossy().into_owned()
        };
        (api_ref.webkit_web_view_go_to_back_forward_list_item)(web, item);
        Some((uri, snapshot))
    }
}

pub(super) fn pack(wk_bytes: &[u8], snapshot: Option<&str>) -> String {
    let snap = snapshot.map_or(&[][..], str::as_bytes);
    let Ok(wk_len) = u32::try_from(wk_bytes.len()) else {
        return encode_base64(wk_bytes);
    };
    let mut raw = Vec::with_capacity(MAGIC.len() + 4 + wk_bytes.len() + snap.len());
    raw.extend_from_slice(MAGIC);
    raw.extend_from_slice(&wk_len.to_le_bytes());
    raw.extend_from_slice(wk_bytes);
    raw.extend_from_slice(snap);
    encode_base64(&raw)
}

pub(super) fn unpack(encoded: &str) -> Option<(Vec<u8>, Option<String>)> {
    let raw = decode_base64(encoded)?;
    if raw.len() >= MAGIC.len() + 4 && &raw[..MAGIC.len()] == MAGIC {
        let len_bytes: [u8; 4] = raw[MAGIC.len()..MAGIC.len() + 4].try_into().ok()?;
        let wk_len = usize::try_from(u32::from_le_bytes(len_bytes)).ok()?;
        let start = MAGIC.len() + 4;
        let end = start.checked_add(wk_len)?;
        if end > raw.len() {
            return None;
        }
        let wk_bytes = raw[start..end].to_vec();
        let snapshot = if end < raw.len() {
            let text = String::from_utf8(raw[end..].to_vec()).ok()?;
            (!text.is_empty()).then_some(text)
        } else {
            None
        };
        Some((wk_bytes, snapshot))
    } else {
        Some((raw, None))
    }
}

pub(super) fn encode_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub(super) fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || bytes.len() % 4 != 0 {
        return None;
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let pad = if bytes.ends_with(b"==") {
        2
    } else {
        usize::from(bytes.ends_with(b"="))
    };
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3 - pad);
    for (idx, chunk) in bytes.chunks_exact(4).enumerate() {
        let is_last = idx + 1 == bytes.len() / 4;
        let s0 = u32::from(val(chunk[0])?);
        let s1 = u32::from(val(chunk[1])?);
        if is_last && chunk[2] == b'=' && chunk[3] == b'=' {
            let word = (s0 << 18) | (s1 << 12);
            out.push(((word >> 16) & 0xff) as u8);
        } else if is_last && chunk[3] == b'=' {
            let s2 = u32::from(val(chunk[2])?);
            let word = (s0 << 18) | (s1 << 12) | (s2 << 6);
            out.push(((word >> 16) & 0xff) as u8);
            out.push(((word >> 8) & 0xff) as u8);
        } else {
            let s2 = u32::from(val(chunk[2])?);
            let s3 = u32::from(val(chunk[3])?);
            let word = (s0 << 18) | (s1 << 12) | (s2 << 6) | s3;
            out.push(((word >> 16) & 0xff) as u8);
            out.push(((word >> 8) & 0xff) as u8);
            out.push((word & 0xff) as u8);
        }
    }
    Some(out)
}
