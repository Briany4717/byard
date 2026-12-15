//! `WebKit` signals and commands, confined to the `GLib` thread.
use super::{Api, HostValue, NULL, Object, PageCommand, Ptr, api, emit, ffi, web_string};
use std::ffi::{CStr, CString, c_char};

pub(super) fn connect(api: &Api, object: Ptr, signal: &CStr, callback: *const libc::c_void) {
    // SAFETY: each caller pairs the signal with its GObject callback signature.
    unsafe {
        (api.g_signal_connect_data)(object, signal.as_ptr(), callback, NULL, NULL, 0);
    }
}

pub(super) fn install(api: &Api, web: Ptr) {
    connect(api, web, c"load-changed", loaded as _);
    connect(api, web, c"load-failed", failed as _);
    connect(api, web, c"context-menu", context as _);
    connect(api, web, c"create", create as _);
    connect(api, web, c"notify::page-icons", super::icons::changed as _);
    let find = unsafe { (api.webkit_web_view_get_find_controller)(web) };
    connect(api, find, c"found-text", found as _);
    connect(api, find, c"failed-to-find-text", no_matches as _);
}

pub(super) fn command(api: &'static Api, web: Ptr, command: PageCommand) {
    // SAFETY: the page owns both the view and its find controller.
    unsafe {
        let edit = |name: &CStr| (api.webkit_web_view_execute_editing_command)(web, name.as_ptr());
        let controller = || (api.webkit_web_view_get_find_controller)(web);
        match command {
            PageCommand::Back => (api.webkit_web_view_go_back)(web),
            PageCommand::Forward => (api.webkit_web_view_go_forward)(web),
            PageCommand::Reload => (api.webkit_web_view_reload)(web),
            PageCommand::Stop => (api.webkit_web_view_stop_loading)(web),
            PageCommand::Copy => edit(c"Copy"),
            PageCommand::Paste => edit(c"Paste"),
            PageCommand::SelectAll => edit(c"SelectAll"),
            PageCommand::Zoom(level) => {
                if level.is_finite() && level > 0.0 {
                    (api.webkit_web_view_set_zoom_level)(web, level);
                }
            }
            PageCommand::Find(text, backwards) => {
                let ctrl = controller();
                if text.is_empty() {
                    (api.webkit_find_controller_search_finish)(ctrl);
                    found(ctrl, 0, NULL);
                } else if let Ok(query) = CString::new(text) {
                    let current = (api.webkit_find_controller_get_search_text)(ctrl);
                    if !current.is_null() && CStr::from_ptr(current) == query.as_c_str() {
                        if backwards {
                            (api.webkit_find_controller_search_previous)(ctrl);
                        } else {
                            (api.webkit_find_controller_search_next)(ctrl);
                        }
                    } else {
                        // Case insensitive, wrap at either end, optionally search backwards.
                        let options = 1 | 16 | if backwards { 8 } else { 0 };
                        (api.webkit_find_controller_search)(
                            ctrl,
                            query.as_ptr(),
                            options,
                            u32::MAX,
                        );
                    }
                }
            }
            PageCommand::FindClear => {
                (api.webkit_find_controller_search_finish)(controller());
                found(controller(), 0, NULL);
            }
            PageCommand::CancelDownload(id) => super::downloads::cancel(api, id),
            PageCommand::Download(url) => {
                if let Ok(url) = CString::new(url) {
                    // The session reports it like any other download; WebKit
                    // keeps it while it runs, so this reference goes now.
                    drop(Object::from_full(
                        api,
                        (api.webkit_web_view_download_uri)(web, url.as_ptr()),
                    ));
                }
            }
            PageCommand::ErrorPage(webkit) => (api.g_object_set_data_full)(
                web,
                OWN_ERROR_PAGE.as_ptr(),
                if webkit { NULL } else { web },
                None,
            ),
        }
    }
}

unsafe extern "C" fn found(controller: Ptr, count: u32, _data: Ptr) {
    let Ok(api) = api() else { return };
    let web = unsafe { (api.webkit_find_controller_get_web_view)(controller) };
    emit(web, "found", |_| Some(HostValue::Int(count.into())));
}
unsafe extern "C" fn no_matches(controller: Ptr, data: Ptr) {
    unsafe { found(controller, 0, data) }
}

pub(super) fn emit_security(web: Ptr) {
    emit(web, "security", |api| {
        let mut errors = 0;
        let mut cert = NULL;
        let tls =
            unsafe { (api.webkit_web_view_get_tls_info)(web, &raw mut cert, &raw mut errors) };
        Some(HostValue::Bool(tls != 0 && !cert.is_null() && errors == 0))
    });
}

unsafe extern "C" fn loaded(web: Ptr, state: i32, _data: Ptr) {
    if state == 2 {
        // WEBKIT_LOAD_COMMITTED
        emit_security(web);
    }
}

pub(super) fn record<const N: usize>(fields: [(&str, HostValue); N]) -> HostValue {
    HostValue::Record(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
}

/// Set on a page whose app draws its own page for a failed load.
const OWN_ERROR_PAGE: &CStr = c"byard-own-error-page";

unsafe extern "C" fn failed(
    web: Ptr,
    _state: i32,
    url: *const c_char,
    error: *const ffi::Error,
    _data: Ptr,
) -> i32 {
    let Ok(api) = api() else { return 0 };
    if let Some(error) = unsafe { error.as_ref() } {
        // Stopping a load and switching to a download are normal navigation.
        let cancelled =
            error.code == 302 && error.domain == unsafe { (api.webkit_network_error_quark)() };
        let policy =
            error.code == 102 && error.domain == unsafe { (api.webkit_policy_error_quark)() };
        if !cancelled && !policy {
            emit(web, "load_failed", |_| {
                Some(record([
                    ("url", web_string(url)?),
                    ("reason", web_string(error.message)?),
                ]))
            });
        }
    }
    // Returning TRUE tells WebKit the failure is handled, so it draws no
    // page of its own; the app draws one from `load_failed`.
    // SAFETY: `web` is the live view this signal was emitted on.
    let own = unsafe { (api.g_object_get_data)(web, OWN_ERROR_PAGE.as_ptr()) };
    i32::from(!own.is_null())
}

unsafe extern "C" fn context(web: Ptr, menu: Ptr, hit: Ptr, _data: Ptr) -> i32 {
    emit(web, "context", |api| unsafe {
        let (mut x, mut y) = (0, 0);
        (api.webkit_context_menu_get_position)(menu, &raw mut x, &raw mut y);
        let uri = |s| web_string(s).unwrap_or_else(|| HostValue::Str(String::new()));
        Some(record([
            ("x", HostValue::Int(x.into())),
            ("y", HostValue::Int(y.into())),
            ("link", uri((api.webkit_hit_test_result_get_link_uri)(hit))),
            (
                "image",
                uri((api.webkit_hit_test_result_get_image_uri)(hit)),
            ),
            (
                "selection",
                HostValue::Bool((api.webkit_hit_test_result_context_is_selection)(hit) != 0),
            ),
        ]))
    });
    1
}

// WebKit needs its child synchronously. Hold a second reference only until
// the shell mounts the requested URL or the offer expires.
struct Popup {
    url: String,
    child: Object,
    opener: Object,
    timeout: u32,
    offered: bool,
}
thread_local! {
    static POPUPS:std::cell::RefCell<Vec<Popup>>=const { std::cell::RefCell::new(Vec::new()) };
}

unsafe extern "C" fn create(web: Ptr, action: Ptr, _data: Ptr) -> Ptr {
    let Ok(api) = api() else { return NULL };
    // SAFETY: the opener and navigation action are valid throughout create.
    unsafe {
        let request = (api.webkit_navigation_action_get_request)(action);
        let url = match web_string((api.webkit_uri_request_get_uri)(request)) {
            Some(HostValue::Str(url)) if !url.is_empty() => url,
            _ => "about:blank".into(),
        };
        let Some(opener) = Object::retain(api, web) else {
            return NULL;
        };
        let child = (api.g_object_new)(
            (api.webkit_web_view_get_type)(),
            c"related-view".as_ptr(),
            web,
            NULL,
        );
        let Some(owned) = Object::from_full(api, child) else {
            return NULL;
        };
        connect(api, child, c"ready-to-show", ready as _);
        POPUPS.with_borrow_mut(|pending| {
            pending.push(Popup {
                url,
                child: owned,
                opener,
                offered: false,
                timeout: (api.g_timeout_add)(10000, expire, child),
            });
        });

        // WebKit takes the reference `owned` already holds; one more kept
        // the child, and its web process, alive after it closed.
        child
    }
}

unsafe extern "C" fn ready(child: Ptr, _data: Ptr) {
    let Ok(api) = api() else { return };
    POPUPS.with_borrow_mut(|pending| {
        if let Some(p) = pending
            .iter_mut()
            .find(|p| p.child.ptr() == child && !p.offered)
        {
            if p.url == "about:blank"
                && let Some(HostValue::Str(uri)) =
                    web_string(unsafe { (api.webkit_web_view_get_uri)(child) })
                && !uri.is_empty()
            {
                p.url = uri;
            }
            p.offered = true;
            emit(p.opener.ptr(), "open_tab", |_| {
                Some(HostValue::Str(p.url.clone()))
            });
        }
    });
}
unsafe extern "C" fn expire(child: Ptr) -> i32 {
    POPUPS.with_borrow_mut(|pending| pending.retain(|p| p.child.ptr() != child));
    0
}
pub(super) fn take_child(api: &Api, url: &str) -> Option<(Object, Object)> {
    POPUPS.with_borrow_mut(|pending| {
        let index = pending.iter().position(|p| p.offered && p.url == url)?;
        let popup = pending.remove(index);
        unsafe {
            (api.g_source_remove)(popup.timeout);
        }
        Some((popup.child, popup.opener))
    })
}
