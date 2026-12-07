//! Notifications, taskbar overlay badge and taskbar progress on Windows
//! (RFC-0073 §5).
//!
//! A notification is a toast with the bundle's application id
//! (`byard bundle` registers it); a click comes back through the toast's
//! `Activated` event and goes to the host's sink. The badge is the taskbar's
//! overlay icon, drawn here with GDI as a red disc with the text, and progress
//! is `ITaskbarList3`'s progress indicator, the same interface.
//!
//! Under `byard dev` the application id is not registered with the Start menu,
//! so a toast has nothing to launch from: the notification is written to
//! standard error with a note instead, as RFC-0073 §5 says.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Once};

use byard_core::bridge::BoxFuture;
use byard_core::cap::system::{Notification, SystemBridge, SystemError};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{
    NotificationSetting, ToastNotification, ToastNotificationManager,
};
use windows::Win32::Foundation::{COLORREF, HWND, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush, DT_CENTER,
    DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, Ellipse, FillRect, GetDC,
    HGDIOBJ, ReleaseDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Shell::{ITaskbarList3, TBPF_NOPROGRESS, TBPF_NORMAL};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, GetSystemMetrics, HICON, ICONINFO, SM_CXSMICON,
};
use windows::core::{GUID, HSTRING, IInspectable, Ref};

use super::ClickSink;

/// The handle of the first window the app opened, where the taskbar indicator
/// belongs. Set by the host once winit made one.
static MAIN_WINDOW: AtomicIsize = AtomicIsize::new(0);

// The overlay icon shown now, so replacing it can free the old one.
thread_local! {
    static BADGE: Cell<isize> = const { Cell::new(0) };
}

// The toasts still shown, kept alive for their `Activated` handlers. The COM
// type is not `Send`, and this is the thread that made them.
thread_local! {
    static LIVE: RefCell<VecDeque<ToastNotification>> = const { RefCell::new(VecDeque::new()) };
}

/// The most toasts kept alive at once; older ones are no longer clickable in
/// practice and their handlers go with them.
const LIVE_TOASTS: usize = 64;

/// COM is initialized once per thread that uses it (the logic thread).
fn init_com() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    });
}

/// Remembers `window` as the taskbar's window, keeping the first one.
pub(crate) fn set_window(window: &winit::window::Window) {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let _ =
        MAIN_WINDOW.compare_exchange(0, handle.hwnd.get(), Ordering::Relaxed, Ordering::Relaxed);
}

/// The window handle, or an error saying the program has no window yet.
fn window() -> Result<HWND, SystemError> {
    let handle = MAIN_WINDOW.load(Ordering::Relaxed);
    if handle == 0 {
        return Err(SystemError::failed("the app has no window yet"));
    }
    Ok(HWND(handle as *mut core::ffi::c_void))
}

/// The taskbar's list, asked for each time (it is a singleton COM object and
/// cheap to ask for).
fn taskbar() -> Result<ITaskbarList3, SystemError> {
    init_com();
    let list: ITaskbarList3 = unsafe {
        CoCreateInstance(
            &GUID::from_u128(0x56fdf344_fd6d_11d0_958a_006097c9a090),
            None,
            CLSCTX_INPROC_SERVER,
        )
    }
    .map_err(|e| SystemError::failed(format!("the taskbar list: {e}")))?;
    unsafe { list.HrInit() }.map_err(|e| SystemError::failed(format!("the taskbar list: {e}")))?;
    Ok(list)
}

/// The bridge.
struct WindowsBridge {
    app_id: String,
    on_click: ClickSink,
}

impl SystemBridge for WindowsBridge {
    fn notify(&self, notification: Notification) -> BoxFuture<'static, Result<(), SystemError>> {
        let result = show_toast(&notification, &self.app_id, &self.on_click);
        Box::pin(async move { result })
    }

    fn set_badge(&self, text: Option<String>) -> BoxFuture<'static, Result<(), SystemError>> {
        let result = set_badge(text.as_deref());
        Box::pin(async move { result })
    }

    fn set_progress(&self, fraction: Option<f64>) -> BoxFuture<'static, Result<(), SystemError>> {
        let result = set_progress(fraction);
        Box::pin(async move { result })
    }
}

/// The bridge, `app_id` the application id `byard bundle` registered.
pub(crate) fn bridge(app_id: &str, on_click: ClickSink) -> Arc<dyn SystemBridge> {
    Arc::new(WindowsBridge {
        app_id: app_id.to_string(),
        on_click,
    })
}

/// Escapes the five characters XML text cannot hold as themselves.
fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Posts a toast, or says on standard error why it cannot.
fn show_toast(
    notification: &Notification,
    app_id: &str,
    on_click: &ClickSink,
) -> Result<(), SystemError> {
    init_com();
    let notifier = match ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id))
    {
        Ok(notifier) => notifier,
        Err(error) => {
            // Under `byard dev` the application id is not registered with the
            // Start menu, so there is nothing to show a toast as.
            eprintln!(
                "  notification {:?}: {} (not shown: {error}; a bundled app has an \
                 application id Windows knows)",
                notification.title,
                notification.body.as_deref().unwrap_or("")
            );
            return Ok(());
        }
    };
    let setting = notifier
        .Setting()
        .map_err(|e| SystemError::failed(format!("the notification area: {e}")))?;
    if setting != NotificationSetting::Enabled {
        return Err(SystemError::denied(
            "notifications are turned off for this app",
        ));
    }

    let id = notification.id.clone().unwrap_or_default();
    let xml = XmlDocument::new()
        .map_err(|e| SystemError::failed(format!("the notification's XML: {e}")))?;
    let body = notification.body.as_deref().unwrap_or("");
    // The launch text is what Windows starts the app with when the toast
    // relaunches it; `byard-notification:` is how `App` finds the id again.
    xml.LoadXml(&HSTRING::from(format!(
        "<toast launch=\"byard-notification:{}\"><visual><binding template=\"ToastGeneric\">\
         <text>{}</text><text>{}</text></binding></visual></toast>",
        escape_xml(&id),
        escape_xml(&notification.title),
        escape_xml(body),
    )))
    .map_err(|e| SystemError::failed(format!("the notification's XML: {e}")))?;
    let toast = ToastNotification::CreateToastNotification(&xml)
        .map_err(|e| SystemError::failed(format!("the notification: {e}")))?;
    let clicked = id;
    let sink = Arc::clone(on_click);
    let handler = TypedEventHandler::new(
        move |_sender: Ref<ToastNotification>, _args: Ref<IInspectable>| {
            sink(clicked.clone());
            Ok(())
        },
    );
    toast
        .Activated(&handler)
        .map_err(|e| SystemError::failed(format!("the notification's click handler: {e}")))?;
    notifier
        .Show(&toast)
        .map_err(|e| SystemError::failed(format!("the notification: {e}")))?;
    LIVE.with(|live| {
        let mut live = live.borrow_mut();
        if live.len() >= LIVE_TOASTS {
            live.pop_front();
        }
        live.push_back(toast);
    });
    Ok(())
}

/// Sets or clears the taskbar overlay badge.
fn set_badge(text: Option<&str>) -> Result<(), SystemError> {
    let hwnd = window()?;
    let list = taskbar()?;
    match text.filter(|text| !text.is_empty()) {
        Some(text) => {
            let icon = badge_icon(text)?;
            let old = BADGE.replace(icon.0 as isize);
            unsafe { list.SetOverlayIcon(hwnd, icon, &HSTRING::from(text)) }
                .map_err(|e| SystemError::failed(format!("the taskbar badge: {e}")))?;
            if old != 0 {
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(old as *mut core::ffi::c_void));
                }
            }
        }
        None => {
            unsafe { list.SetOverlayIcon(hwnd, HICON::default(), &HSTRING::new()) }
                .map_err(|e| SystemError::failed(format!("the taskbar badge: {e}")))?;
            let old = BADGE.replace(0);
            if old != 0 {
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(old as *mut core::ffi::c_void));
                }
            }
        }
    }
    Ok(())
}

/// Draws `text` as a red disc, the small icon the taskbar overlays.
fn badge_icon(text: &str) -> Result<HICON, SystemError> {
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    unsafe {
        let screen = GetDC(None);
        let color_dc = CreateCompatibleDC(Some(screen));
        let color = CreateCompatibleBitmap(screen, size, size);
        let old_color = SelectObject(color_dc, color.into());
        let mask_dc = CreateCompatibleDC(Some(screen));
        let mask = CreateBitmap(size, size, 1, 1, None);
        let old_mask = SelectObject(mask_dc, mask.into());

        let white = CreateSolidBrush(COLORREF(0x00FF_FFFF));
        let black = CreateSolidBrush(COLORREF(0));
        let red = CreateSolidBrush(COLORREF(0x00_20_20_E0));
        let rect = RECT {
            left: 0,
            top: 0,
            right: size,
            bottom: size,
        };

        // The mask is what makes the corners transparent: white is see-through,
        // black is the icon.
        FillRect(mask_dc, &rect, white);
        let old = SelectObject(mask_dc, black.into());
        let _ = Ellipse(mask_dc, 0, 0, size, size);
        SelectObject(mask_dc, old);

        let old = SelectObject(color_dc, red.into());
        let _ = Ellipse(color_dc, 0, 0, size, size);
        SelectObject(color_dc, old);

        SetBkMode(color_dc, TRANSPARENT);
        SetTextColor(color_dc, COLORREF(0x00FF_FFFF));
        let mut wide: Vec<u16> = text.encode_utf16().take(3).collect();
        let mut text_rect = rect;
        DrawTextW(
            color_dc,
            &mut wide,
            &mut text_rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        let info = ICONINFO {
            fIcon: TRUE,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info)
            .map_err(|e| SystemError::failed(format!("the taskbar badge: {e}")))?;

        SelectObject(color_dc, old_color);
        SelectObject(mask_dc, old_mask);
        let _ = DeleteObject(white.into());
        let _ = DeleteObject(black.into());
        let _ = DeleteObject(red.into());
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        let _ = DeleteDC(color_dc);
        let _ = DeleteDC(mask_dc);
        let _ = ReleaseDC(None, screen);
        Ok(icon)
    }
}

/// The `ITaskbarList3` progress count for `fraction`: a thousandth of the bar,
/// with anything outside 0 to 1 brought inside.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn progress_units(fraction: f64) -> u64 {
    (fraction.clamp(0.0, 1.0) * 1000.0).round() as u64
}

/// Sets or clears the taskbar progress indicator.
fn set_progress(fraction: Option<f64>) -> Result<(), SystemError> {
    let hwnd = window()?;
    let list = taskbar()?;
    match fraction {
        Some(fraction) => {
            let done = progress_units(fraction);
            unsafe {
                list.SetProgressState(hwnd, TBPF_NORMAL)
                    .map_err(|e| SystemError::failed(format!("the taskbar progress: {e}")))?;
                list.SetProgressValue(hwnd, done, 1000)
                    .map_err(|e| SystemError::failed(format!("the taskbar progress: {e}")))?;
            }
        }
        None => unsafe { list.SetProgressState(hwnd, TBPF_NOPROGRESS) }
            .map_err(|e| SystemError::failed(format!("the taskbar progress: {e}")))?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_text_is_escaped_for_the_toast() {
        assert_eq!(
            escape_xml("a & b < c > \"d\" 'e'"),
            "a &amp; b &lt; c &gt; &quot;d&quot; &apos;e&apos;"
        );
    }

    #[test]
    fn a_progress_fraction_becomes_a_thousandth_count() {
        assert_eq!(progress_units(0.0), 0);
        assert_eq!(progress_units(0.5), 500);
        assert_eq!(progress_units(1.0), 1000);
        assert_eq!(progress_units(2.0), 1000);
        assert_eq!(progress_units(-1.0), 0);
    }
}
