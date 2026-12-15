//! `WebKit` signals and commands, confined to the `GLib` thread.
use super::{
    Api, GCallback, HostValue, NULL, Object, PageCommand, Ptr, api, emit, ffi, page_events,
    urls_match, web_string,
};
use std::ffi::{CStr, CString, c_char};
use std::rc::Rc;

pub(super) fn connect(api: &Api, object: Ptr, signal: &CStr, callback: GCallback) -> libc::c_ulong {
    // SAFETY: each caller pairs the signal with its GObject callback signature.
    unsafe { (api.g_signal_connect_data)(object, signal.as_ptr(), callback, NULL, None, 0) }
}

pub(super) fn install(api: &Api, web: Ptr) -> (Vec<libc::c_ulong>, Vec<libc::c_ulong>) {
    let mut web_signals = Vec::with_capacity(4);
    for (signal, callback) in [
        (c"load-failed", failed as GCallback),
        (c"context-menu", context as GCallback),
        (c"create", create as GCallback),
        (c"notify::page-icons", super::icons::changed as GCallback),
    ] {
        let id = connect(api, web, signal, callback);
        if id != 0 {
            web_signals.push(id);
        }
    }
    let mut find_signals = Vec::with_capacity(2);
    // SAFETY: `web` is a live WebKitWebView on the WPE thread.
    let find = unsafe { (api.webkit_web_view_get_find_controller)(web) };
    if !find.is_null() {
        for (signal, callback) in [
            (c"found-text", found as GCallback),
            (c"failed-to-find-text", no_matches as GCallback),
        ] {
            let id = connect(api, find, signal, callback);
            if id != 0 {
                find_signals.push(id);
            }
        }
    }
    (web_signals, find_signals)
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
    // SAFETY: `controller` is a live WebKitFindController on the WPE thread.
    let web = unsafe { (api.webkit_find_controller_get_web_view)(controller) };
    emit(web, "found", |_| Some(HostValue::Int(count.into())));
}

unsafe extern "C" fn no_matches(controller: Ptr, data: Ptr) {
    // SAFETY: `controller` is a live WebKitFindController on the WPE thread.
    unsafe { found(controller, 0, data) }
}

pub(super) fn emit_security(web: Ptr) {
    emit(web, "security", |api| {
        let mut errors = 0;
        let mut cert = NULL;
        // SAFETY: `web` is a live WebKitWebView; out pointers are stack-allocated.
        let tls =
            unsafe { (api.webkit_web_view_get_tls_info)(web, &raw mut cert, &raw mut errors) };
        Some(HostValue::Bool(tls != 0 && !cert.is_null() && errors == 0))
    });
}

pub(super) fn record<const N: usize>(fields: [(&str, HostValue); N]) -> HostValue {
    HostValue::Record(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
}

/// Set on a page whose app draws its own page for a failed load.
const OWN_ERROR_PAGE: &CStr = c"byard-own-error-page";

/// Whether `WebKit` draws its page when a load on `web` fails.
pub(super) fn webkit_error_page(api: &Api, web: Ptr) -> bool {
    // SAFETY: `web` is a live view on the WPE thread.
    unsafe { (api.g_object_get_data)(web, OWN_ERROR_PAGE.as_ptr()) }.is_null()
}

unsafe extern "C" fn failed(
    web: Ptr,
    _state: i32,
    url: *const c_char,
    error: *const ffi::Error,
    _data: Ptr,
) -> i32 {
    let Ok(api) = api() else { return 0 };
    // SAFETY: WebKit passes a valid GError pointer for the `load-failed` callback.
    if let Some(error) = unsafe { error.as_ref() } {
        // Stopping a load and switching to a download are normal navigation.
        // SAFETY: quark getters are thread-safe GLib accessors.
        let (net_quark, policy_quark) = unsafe {
            (
                (api.webkit_network_error_quark)(),
                (api.webkit_policy_error_quark)(),
            )
        };
        let cancelled = error.code == 302 && error.domain == net_quark;
        let policy = error.code == 102 && error.domain == policy_quark;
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
    emit(web, "context", |api| {
        // SAFETY: `menu` and `hit` are live for the duration of the signal.
        unsafe {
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
        }
    });
    1
}

struct PopupSignals {
    api: &'static Api,
    child: Ptr,
    ready: libc::c_ulong,
    close: libc::c_ulong,
    timeout: u32,
}

impl Drop for PopupSignals {
    fn drop(&mut self) {
        // SAFETY: `self.child` is kept alive by `Popup::child` until after
        // `self` drops, and all handlers and sources belong to the WPE thread.
        unsafe {
            if self.ready != 0 {
                (self.api.g_signal_handler_disconnect)(self.child, self.ready);
            }
            if self.close != 0 {
                (self.api.g_signal_handler_disconnect)(self.child, self.close);
            }
            if self.timeout != 0 {
                (self.api.g_source_remove)(self.timeout);
            }
        }
    }
}

// WebKit needs its child synchronously. Hold a second reference only until
// the shell mounts or navigates to the requested URL, the child closes, or the
// offer expires.
struct Popup {
    url: String,
    offered: bool,
    // Declared before `child` so handlers and timeout detach while `child` is live.
    signals: PopupSignals,
    child: Object,
    opener: Object,
    context: Rc<Object>,
}

thread_local! {
    static POPUPS: std::cell::RefCell<Vec<Popup>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
static EXPIRY_MS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(10_000);

fn popup_expiry_ms() -> u32 {
    #[cfg(test)]
    {
        EXPIRY_MS.load(std::sync::atomic::Ordering::Relaxed)
    }
    #[cfg(not(test))]
    {
        10_000
    }
}

#[cfg(test)]
pub(super) fn set_expiry_ms_for_test(ms: u32) {
    EXPIRY_MS.store(ms, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
pub(super) fn pending_count() -> usize {
    POPUPS.with_borrow(Vec::len)
}

unsafe extern "C" fn create(web: Ptr, action: Ptr, _data: Ptr) -> Ptr {
    let Ok(api) = api() else { return NULL };
    let Some(events) = page_events(api, web) else {
        return NULL;
    };
    let Some(context) = events.context.upgrade() else {
        return NULL;
    };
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
        let ready_id = connect(api, child, c"ready-to-show", ready as GCallback);
        let close_id = connect(api, child, c"close", closed as GCallback);
        let timeout = (api.g_timeout_add)(popup_expiry_ms(), expire, child);
        POPUPS.with_borrow_mut(|pending| {
            pending.push(Popup {
                url,
                offered: false,
                signals: PopupSignals {
                    api,
                    child,
                    ready: ready_id,
                    close: close_id,
                    timeout,
                },
                child: owned,
                opener,
                context,
            });
        });

        // WebKit takes the reference `owned` already holds; one more kept
        // the child, and its web process, alive after it closed.
        child
    }
}

unsafe extern "C" fn ready(child: Ptr, _data: Ptr) {
    let Ok(api) = api() else { return };
    let offered = POPUPS.with_borrow_mut(|pending| {
        let p = pending
            .iter_mut()
            .find(|p| p.child.ptr() == child && !p.offered)?;
        if p.url == "about:blank"
            // SAFETY: `child` is kept alive by `p.child` on the WPE thread.
            && let Some(HostValue::Str(uri)) =
                web_string(unsafe { (api.webkit_web_view_get_uri)(child) })
            && !uri.is_empty()
        {
            p.url = uri;
        }
        p.offered = true;
        // SAFETY: `p.opener` is live on the WPE thread.
        let opener = unsafe { Object::retain(api, p.opener.ptr()) }?;
        Some((opener, p.url.clone()))
    });
    if let Some((opener, url)) = offered {
        emit(opener.ptr(), "open_tab", |_| Some(HostValue::Str(url)));
    }
}

unsafe extern "C" fn closed(child: Ptr, _data: Ptr) {
    let removed = POPUPS.with_borrow_mut(|pending| {
        let idx = pending.iter().position(|p| p.child.ptr() == child)?;
        Some(pending.remove(idx))
    });
    drop(removed);
}

unsafe extern "C" fn expire(child: Ptr) -> i32 {
    let mut removed = POPUPS.with_borrow_mut(|pending| {
        let idx = pending.iter().position(|p| p.child.ptr() == child)?;
        Some(pending.remove(idx))
    });
    if let Some(popup) = &mut removed {
        // Returning 0 removes this timeout source in GLib.
        popup.signals.timeout = 0;
    }
    drop(removed);
    0
}

pub(super) fn take_child(url: &str) -> Option<(Object, Rc<Object>)> {
    let popup = POPUPS.with_borrow_mut(|pending| {
        let index = pending
            .iter()
            .position(|p| p.offered && (p.url == url || urls_match(&p.url, url)))?;
        Some(pending.remove(index))
    })?;
    drop(popup.signals);
    Some((popup.child, popup.context))
}
