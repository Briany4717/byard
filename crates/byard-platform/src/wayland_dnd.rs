//! Pure Wayland drag-and-drop payload helpers (RFC-0073 §2).
//!
//! Kept outside `shell/` so the URI-list parsing, MIME selection and offer
//! preview logic are compiled and unit-tested on every platform, while the
//! `wl_data_device` protocol wiring lives in `shell/dnd.rs` on Linux.

use byard_core::{DragOutKind, DropData};

/// MIME types accepted for incoming `wl_data_offer`s, in preference order.
pub(crate) const URI_LIST_MIME: &str = "text/uri-list";
pub(crate) const TEXT_UTF8_MIME: &str = "text/plain;charset=utf-8";
pub(crate) const TEXT_PLAIN_MIME: &str = "text/plain";
pub(crate) const IMAGE_PNG_MIME: &str = "image/png";

/// Picks the best MIME type from a `wl_data_offer`'s advertised list.
#[must_use]
pub(crate) fn pick_dnd_mime(mimes: &[String]) -> Option<&'static str> {
    [
        URI_LIST_MIME,
        TEXT_UTF8_MIME,
        TEXT_PLAIN_MIME,
        IMAGE_PNG_MIME,
    ]
    .into_iter()
    .find(|&candidate| mimes.iter().any(|m| m == candidate))
}

/// Builds a lightweight [`DropData`] from advertised MIME types for
/// `drag_over` hovering before the drop is released (Wayland sources may defer
/// writing to the pipe until `drop`).
#[must_use]
pub(crate) fn offer_preview_data(mimes: &[String], at: (f32, f32)) -> DropData {
    let mut data = DropData {
        at,
        ..DropData::default()
    };
    if mimes.iter().any(|m| m == URI_LIST_MIME) {
        data.files.push(String::new());
        data.urls.push(String::new());
    }
    if mimes
        .iter()
        .any(|m| m == TEXT_UTF8_MIME || m == TEXT_PLAIN_MIME)
    {
        data.text = Some(String::new());
    }
    if mimes.iter().any(|m| m == IMAGE_PNG_MIME) {
        data.image = Some(Vec::new());
    }
    data
}

/// Parses a `text/uri-list` payload (RFC 2483) into `(files, urls)`.
///
/// Comment lines starting with `#` and blank lines are skipped. `file://`
/// URIs are percent-decoded into local paths; all other URIs are kept as URLs.
#[must_use]
pub(crate) fn parse_uri_list(raw: &str) -> (Vec<String>, Vec<String>) {
    let mut files = Vec::new();
    let mut urls = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("file://") {
            let path = rest.strip_prefix("localhost").unwrap_or(rest);
            files.push(percent_decode(path));
        } else {
            urls.push(trimmed.to_string());
        }
    }
    (files, urls)
}

/// Decodes `%XX` escapes in a `file://` URI path as UTF-8.
#[must_use]
pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// MIME types offered by a `drag_out` source on Wayland.
#[must_use]
pub(crate) fn source_mimes(kind: DragOutKind) -> &'static [&'static str] {
    match kind {
        DragOutKind::File | DragOutKind::Url => &[URI_LIST_MIME, TEXT_UTF8_MIME],
        DragOutKind::Text => &[TEXT_UTF8_MIME, TEXT_PLAIN_MIME],
    }
}

/// Formats the bytes written to a `wl_data_source.send` pipe for `kind`,
/// `value` and `mime`.
#[must_use]
pub(crate) fn format_source_payload(kind: DragOutKind, value: &str, mime: &str) -> Vec<u8> {
    if mime == URI_LIST_MIME && kind == DragOutKind::File && !value.starts_with("file://") {
        return format!("file://{value}\r\n").into_bytes();
    }
    if mime == URI_LIST_MIME {
        return format!("{value}\r\n").into_bytes();
    }
    value.as_bytes().to_vec()
}

/// Builds a [`DropData`] from raw bytes read out of a `wl_data_offer` pipe.
#[must_use]
pub(crate) fn drop_data_from_bytes(mime: &str, bytes: Vec<u8>, at: (f32, f32)) -> DropData {
    let mut data = DropData {
        at,
        ..DropData::default()
    };
    if mime == URI_LIST_MIME {
        let text = String::from_utf8_lossy(&bytes);
        let (files, urls) = parse_uri_list(&text);
        data.files = files;
        data.urls = urls;
    } else if mime == TEXT_UTF8_MIME || mime == TEXT_PLAIN_MIME {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if !text.is_empty() {
            data.text = Some(text);
        }
    } else if mime == IMAGE_PNG_MIME && !bytes.is_empty() {
        data.image = Some(bytes);
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_uri_list_separates_files_and_urls_and_decodes_paths() {
        let raw = "# comment\r\nfile:///tmp/my%20file.txt\r\nfile://localhost/tmp/b.png\r\nhttps://byard.dev/docs\r\n\r\n";
        let (files, urls) = parse_uri_list(raw);
        assert_eq!(files, vec!["/tmp/my file.txt", "/tmp/b.png"]);
        assert_eq!(urls, vec!["https://byard.dev/docs"]);
    }

    #[test]
    fn pick_dnd_mime_prefers_uri_list_then_text_then_image() {
        assert_eq!(
            pick_dnd_mime(&[TEXT_PLAIN_MIME.into(), URI_LIST_MIME.into()]),
            Some(URI_LIST_MIME)
        );
        assert_eq!(
            pick_dnd_mime(&[TEXT_PLAIN_MIME.into(), TEXT_UTF8_MIME.into()]),
            Some(TEXT_UTF8_MIME)
        );
        assert_eq!(
            pick_dnd_mime(&[IMAGE_PNG_MIME.into()]),
            Some(IMAGE_PNG_MIME)
        );
        assert_eq!(pick_dnd_mime(&["application/octet-stream".into()]), None);
    }

    #[test]
    fn format_source_payload_prefixes_file_paths_for_uri_list() {
        assert_eq!(
            format_source_payload(DragOutKind::File, "/tmp/a.txt", URI_LIST_MIME),
            b"file:///tmp/a.txt\r\n"
        );
        assert_eq!(
            format_source_payload(DragOutKind::Url, "https://byard.dev", URI_LIST_MIME),
            b"https://byard.dev\r\n"
        );
        assert_eq!(
            format_source_payload(DragOutKind::Text, "hello", TEXT_UTF8_MIME),
            b"hello"
        );
    }

    #[test]
    fn drop_data_from_bytes_populates_the_matching_field() {
        let files = drop_data_from_bytes(
            URI_LIST_MIME,
            b"file:///tmp/a.txt\r\n".to_vec(),
            (12.0, 34.0),
        );
        assert_eq!(files.files, vec!["/tmp/a.txt"]);
        assert_eq!(files.at, (12.0, 34.0));

        let text = drop_data_from_bytes(TEXT_UTF8_MIME, b"hello".to_vec(), (5.0, 6.0));
        assert_eq!(text.text.as_deref(), Some("hello"));

        let img = drop_data_from_bytes(IMAGE_PNG_MIME, vec![1, 2, 3], (7.0, 8.0));
        assert_eq!(img.image.as_deref(), Some(&[1, 2, 3][..]));
    }
}
