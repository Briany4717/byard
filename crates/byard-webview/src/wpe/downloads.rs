//! The shared network session reports downloads for every page.
use super::{
    Api, HostValue, Object, Ptr, api,
    browser::{connect, record},
    emit, ffi, web_string,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::{CString, c_char},
    path::{Path, PathBuf},
};

struct Transfer {
    id: i64,
    download: Object,
}

thread_local! {
    static ACTIVE: RefCell<HashMap<Ptr, Transfer>> = RefCell::default();
}

pub(super) fn install(api: &Api, session: Ptr) {
    let _ = connect(api, session, c"download-started", started as _);
}

unsafe extern "C" fn started(_session: Ptr, download: Ptr, _data: Ptr) {
    let Ok(api) = api() else { return };
    let _ = connect(api, download, c"decide-destination", destination as _);
    let _ = connect(api, download, c"notify::estimated-progress", progress as _);
    let _ = connect(api, download, c"failed", failed as _);
    let _ = connect(api, download, c"finished", finished as _);
}

fn directory(api: &Api) -> Option<PathBuf> {
    // G_USER_DIRECTORY_DOWNLOAD is entry 2 in GUserDirectory.
    // SAFETY: GLib returns a static or cached nul-terminated directory string.
    match web_string(unsafe { (api.g_get_user_special_dir)(2) }) {
        Some(HostValue::Str(dir)) if !dir.is_empty() => Some(dir.into()),
        _ => Some(PathBuf::from(std::env::var_os("HOME")?).join("Downloads")),
    }
}

unsafe extern "C" fn destination(download: Ptr, suggested: *const c_char, _data: Ptr) -> i32 {
    use std::sync::atomic::{AtomicI64, Ordering};
    static NEXT: AtomicI64 = AtomicI64::new(1);
    let Ok(api) = api() else { return 0 };
    // SAFETY: WebKit keeps the download and its request live for this signal.
    unsafe {
        let Some(owned) = Object::retain(api, download) else {
            return 0;
        };
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        ACTIVE.with_borrow_mut(|map| {
            map.insert(
                download,
                Transfer {
                    id,
                    download: owned,
                },
            );
        });
        let name = match web_string(suggested) {
            Some(HostValue::Str(s)) => s,
            _ => String::new(),
        };
        let name = Path::new(&name)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("download");
        let web = (api.webkit_download_get_web_view)(download);
        let request = (api.webkit_download_get_request)(download);
        let url = if request.is_null() {
            String::new()
        } else {
            match web_string((api.webkit_uri_request_get_uri)(request)) {
                Some(HostValue::Str(u)) => u,
                _ => String::new(),
            }
        };
        emit(web, "download_started", |_| {
            Some(record([
                ("id", HostValue::Int(id)),
                ("url", HostValue::Str(url)),
                ("suggested_name", HostValue::Str(name.into())),
            ]))
        });
        let path = directory(api).and_then(|dir| {
            std::fs::create_dir_all(&dir).ok()?;
            let mut path = dir.join(name);
            for n in 1_u64.. {
                if !path.exists() {
                    break;
                }
                path = dir.join(format!("{n}-{name}"));
            }
            CString::new(path.as_os_str().as_encoded_bytes()).ok()
        });
        if let Some(path) = path {
            (api.webkit_download_set_destination)(download, path.as_ptr());
        } else {
            (api.webkit_download_cancel)(download);
        }
    }
    1
}

pub(super) fn cancel(api: &'static Api, id: i64) {
    // Retain a reference and drop the map borrow before cancellation can
    // synchronously emit `failed` and mutate ACTIVE.
    let download = ACTIVE.with_borrow(|map| {
        map.values()
            .find(|t| t.id == id)
            // SAFETY: `t.download` is retained in `ACTIVE` on the WPE thread.
            .and_then(|t| unsafe { Object::retain(api, t.download.ptr()) })
    });
    if let Some(download) = download {
        // SAFETY: `download` is retained for this call on the WPE thread.
        unsafe { (api.webkit_download_cancel)(download.ptr()) };
    }
}

unsafe extern "C" fn progress(download: Ptr, _spec: Ptr, _data: Ptr) {
    let Ok(api) = api() else { return };
    if let Some(id) = ACTIVE.with_borrow(|map| map.get(&download).map(|t| t.id)) {
        // SAFETY: `download` is live for the duration of the signal callback.
        unsafe {
            let fraction = (api.webkit_download_get_estimated_progress)(download);
            emit(
                (api.webkit_download_get_web_view)(download),
                "download_progress",
                |_| {
                    Some(record([
                        ("id", HostValue::Int(id)),
                        ("fraction", HostValue::Float(fraction)),
                    ]))
                },
            );
        }
    }
}

fn complete(download: Ptr, event: &str, field: &str, value: HostValue) {
    let Ok(api) = api() else { return };
    // WebKit emits finished after failed as well.
    if let Some(t) = ACTIVE.with_borrow_mut(|map| map.remove(&download)) {
        // SAFETY: `t.download` (alias `download`) stays live until end of scope.
        let web = unsafe { (api.webkit_download_get_web_view)(download) };
        emit(web, event, |_| {
            Some(record([("id", HostValue::Int(t.id)), (field, value)]))
        });
    }
}

unsafe extern "C" fn failed(download: Ptr, error: *const ffi::Error, _data: Ptr) {
    // SAFETY: WebKit passes a valid GError pointer for the `failed` callback.
    let reason = unsafe { error.as_ref() }
        .and_then(|e| web_string(e.message))
        .unwrap_or_else(|| HostValue::Str("Download failed".into()));
    complete(download, "download_failed", "reason", reason);
}

unsafe extern "C" fn finished(download: Ptr, _data: Ptr) {
    let Ok(api) = api() else { return };
    // SAFETY: `download` is live for the duration of the `finished` callback.
    let path = web_string(unsafe { (api.webkit_download_get_destination)(download) })
        .unwrap_or_else(|| HostValue::Str(String::new()));
    complete(download, "download_finished", "path", path);
}
