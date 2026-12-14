//! macOS drag-and-drop destination and drag source (RFC-0073 §2).
//!
//! winit 0.30 handles file drops through `NSDraggingDestination` on its
//! `WinitView`, but drops of URLs, text and images, and starting an OS drag
//! session (`beginDraggingSessionWithItems:event:source:`), are not in winit.
//! This module replaces the four `NSDraggingDestination` methods on `WinitView`'s
//! class so files, URLs, text and images all arrive through one path, and starts
//! an `NSDraggingSession` when a `drag_out` gesture leaves a window.

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::sync::{Mutex, Once, OnceLock};

use byard_core::{DragOutKind, DropData, SurfaceId};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, ProtocolObject, Sel};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSDragOperation, NSDraggingContext, NSDraggingInfo, NSDraggingItem,
    NSDraggingSource, NSPasteboard, NSPasteboardTypeFileURL, NSPasteboardTypePNG,
    NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardTypeURL, NSPasteboardWriting, NSView,
};
use objc2_foundation::{
    NSArray, NSData, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::event_loop::EventLoopProxy;
use winit::window::Window;

use crate::UserEvent;

type ViewMap = HashMap<usize, (SurfaceId, EventLoopProxy<UserEvent>)>;

static INSTALL_ONCE: Once = Once::new();
static VIEWS: OnceLock<Mutex<ViewMap>> = OnceLock::new();

fn views() -> &'static Mutex<ViewMap> {
    VIEWS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ns_view_of(window: &Window) -> Option<&'static NSView> {
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return None;
    };
    let ptr = appkit.ns_view.as_ptr().cast::<NSView>();
    // SAFETY: `window` owns a valid AppKit `NSView` on the main thread; the
    // caller only uses this reference synchronously on the main thread.
    Some(unsafe { &*ptr })
}

/// Registers `NSDraggingDestination` on `window`'s `NSView` for files, URLs,
/// text and images (RFC-0073 §2).
pub(crate) fn attach(window: &Window, surface: SurfaceId, proxy: EventLoopProxy<UserEvent>) {
    let Some(view) = ns_view_of(window) else {
        return;
    };
    let key = std::ptr::from_ref(view) as usize;
    if let Ok(mut map) = views().lock() {
        map.insert(key, (surface, proxy));
    }
    INSTALL_ONCE.call_once(|| {
        let cls: &AnyClass = view.class();
        install_destination_methods(cls);
    });
    // SAFETY: `NSPasteboardType*` are static AppKit constants; `view` is a
    // valid `NSView` on the main thread.
    unsafe {
        let types = NSArray::from_slice(&[
            NSPasteboardTypeFileURL,
            NSPasteboardTypeURL,
            NSPasteboardTypeString,
            NSPasteboardTypePNG,
            NSPasteboardTypeTIFF,
        ]);
        view.registerForDraggedTypes(&types);
    }
}

/// Unregisters `window`'s `NSView` when the surface is destroyed.
pub(crate) fn detach(window: &Window) {
    let Some(view) = ns_view_of(window) else {
        return;
    };
    let key = std::ptr::from_ref(view) as usize;
    if let Ok(mut map) = views().lock() {
        map.remove(&key);
    }
}

/// Starts an OS drag session on `window` for `kind` and `value` (RFC-0073 §2).
pub(crate) fn begin_drag_out(window: &Window, kind: DragOutKind, value: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(view) = ns_view_of(window) else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(event) = app.currentEvent() else {
        return;
    };
    let writer = pasteboard_writer(kind, value);
    let item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), &writer);
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(32.0, 32.0));
    // SAFETY: `frame` is a valid view-coordinate rect and `contents` is `None`.
    unsafe {
        item.setDraggingFrame_contents(frame, None);
    }
    let items = NSArray::from_retained_slice(&[item]);
    let source = ByardDraggingSource::new(mtm);
    let source_proto: &ProtocolObject<dyn NSDraggingSource> = ProtocolObject::from_ref(&*source);
    let _session = view.beginDraggingSessionWithItems_event_source(&items, &event, source_proto);
}

fn pasteboard_writer(
    kind: DragOutKind,
    value: &str,
) -> Retained<ProtocolObject<dyn NSPasteboardWriting>> {
    let ns_str = NSString::from_str(value);
    match kind {
        DragOutKind::File => {
            let url = NSURL::fileURLWithPath(&ns_str);
            ProtocolObject::from_retained(url)
        }
        DragOutKind::Url => {
            if let Some(url) = NSURL::URLWithString(&ns_str) {
                ProtocolObject::from_retained(url)
            } else {
                ProtocolObject::from_retained(ns_str)
            }
        }
        DragOutKind::Text => ProtocolObject::from_retained(ns_str),
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ByardDraggingSource"]
    struct ByardDraggingSource;

    unsafe impl NSObjectProtocol for ByardDraggingSource {}

    unsafe impl NSDraggingSource for ByardDraggingSource {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn source_operation_mask(
            &self,
            _session: &NSDraggingSession,
            _context: NSDraggingContext,
        ) -> NSDragOperation {
            NSDragOperation::Copy | NSDragOperation::Move
        }
    }
);

impl ByardDraggingSource {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: `NSObject`'s `init` initializes the newly allocated object.
        unsafe { msg_send![super(this), init] }
    }
}

use objc2_app_kit::NSDraggingSession;

fn install_destination_methods(cls: &AnyClass) {
    // SAFETY: `cls` is `WinitView`'s Objective-C class, and each selector
    // matches the `NSDraggingDestination` method signature (`@encode`).
    unsafe {
        replace_method(
            cls,
            sel!(draggingEntered:),
            dragging_entered as unsafe extern "C-unwind" fn(_, _, _) -> _,
        );
        replace_method(
            cls,
            sel!(draggingUpdated:),
            dragging_updated as unsafe extern "C-unwind" fn(_, _, _) -> _,
        );
        replace_method(
            cls,
            sel!(draggingExited:),
            dragging_exited as unsafe extern "C-unwind" fn(_, _, _),
        );
        replace_method(
            cls,
            sel!(performDragOperation:),
            perform_drag_operation as unsafe extern "C-unwind" fn(_, _, _) -> _,
        );
    }
}

#[allow(clippy::needless_pass_by_value, reason = "accepts fn pointer directly")]
unsafe fn replace_method<F>(cls: &AnyClass, name: Sel, imp: F) {
    // SAFETY: `F` is an `extern "C-unwind" fn` whose pointer is a valid IMP for
    // `name`; `class_replaceMethod` replaces or adds the method on `cls`.
    unsafe {
        let cls_ptr = std::ptr::from_ref(cls).cast_mut().cast();
        let types = cls.instance_method(name).map_or(c"@@:@".as_ptr(), |m| {
            objc2::ffi::method_getTypeEncoding(std::ptr::from_ref(m).cast())
        });
        let imp_ptr: Imp = std::mem::transmute_copy(&imp);
        objc2::ffi::class_replaceMethod(cls_ptr, name, imp_ptr, types);
    }
}

unsafe extern "C-unwind" fn dragging_entered(
    this: *mut AnyObject,
    _cmd: Sel,
    sender: *mut AnyObject,
) -> NSDragOperation {
    handle_drag_hover(this, sender)
}

unsafe extern "C-unwind" fn dragging_updated(
    this: *mut AnyObject,
    _cmd: Sel,
    sender: *mut AnyObject,
) -> NSDragOperation {
    handle_drag_hover(this, sender)
}

unsafe extern "C-unwind" fn dragging_exited(
    this: *mut AnyObject,
    _cmd: Sel,
    _sender: *mut AnyObject,
) {
    let Some((surface, proxy)) = lookup_view(this) else {
        return;
    };
    let _ = proxy.send_event(UserEvent::DragLeft(surface));
}

unsafe extern "C-unwind" fn perform_drag_operation(
    this: *mut AnyObject,
    _cmd: Sel,
    sender: *mut AnyObject,
) -> bool {
    let Some((surface, proxy)) = lookup_view(this) else {
        return false;
    };
    // SAFETY: `this` is an `NSView` and `sender` is an `id<NSDraggingInfo>`.
    let data = unsafe { extract_drop(this.cast::<NSView>(), sender) };
    if data.is_empty() {
        return false;
    }
    let _ = proxy.send_event(UserEvent::Drop(surface, data));
    true
}

fn handle_drag_hover(this: *mut AnyObject, sender: *mut AnyObject) -> NSDragOperation {
    let Some((surface, proxy)) = lookup_view(this) else {
        return NSDragOperation::None;
    };
    // SAFETY: `this` is an `NSView` and `sender` is an `id<NSDraggingInfo>`.
    let data = unsafe { extract_drop(this.cast::<NSView>(), sender) };
    if data.is_empty() {
        return NSDragOperation::None;
    }
    let _ = proxy.send_event(UserEvent::DragEntered(surface, data));
    NSDragOperation::Copy
}

fn lookup_view(this: *mut AnyObject) -> Option<(SurfaceId, EventLoopProxy<UserEvent>)> {
    let key = this as usize;
    views().lock().ok()?.get(&key).cloned()
}

unsafe fn extract_drop(view_ptr: *const NSView, sender: *mut AnyObject) -> DropData {
    if view_ptr.is_null() || sender.is_null() {
        return DropData::default();
    }
    // SAFETY: AppKit passes valid `NSView` and `NSDraggingInfo` pointers to
    // `NSDraggingDestination` callbacks on the main thread.
    let (view, info) = unsafe {
        (
            &*view_ptr,
            &*(sender.cast::<ProtocolObject<dyn NSDraggingInfo>>()),
        )
    };
    let loc = info.draggingLocation();
    let local = view.convertPoint_fromView(loc, None);
    let bounds = view.bounds();
    let at = flip_y(local.x, local.y, bounds.size.height, view.isFlipped());
    let pb = info.draggingPasteboard();
    // SAFETY: `pb` is a valid `NSPasteboard` owned by the dragging info.
    let mut data = unsafe { read_pasteboard(&pb) };
    data.at = at;
    data
}

unsafe fn read_pasteboard(pb: &NSPasteboard) -> DropData {
    let mut file_urls = Vec::new();
    let mut raw_urls = Vec::new();
    let mut text = None;
    let mut image = None;

    if let Some(items) = pb.pasteboardItems() {
        for item in &items {
            // SAFETY: AppKit pasteboard type constants are valid static refs.
            unsafe {
                if let Some(s) = item.stringForType(NSPasteboardTypeFileURL) {
                    if let Some(url) = NSURL::URLWithString(&s) {
                        if let Some(path) = url.path() {
                            file_urls.push(path.to_string());
                        }
                    }
                }
                if let Some(s) = item.stringForType(NSPasteboardTypeURL) {
                    raw_urls.push(s.to_string());
                }
                if text.is_none() {
                    if let Some(s) = item.stringForType(NSPasteboardTypeString) {
                        let s = s.to_string();
                        if !s.is_empty() {
                            text = Some(s);
                        }
                    }
                }
                if image.is_none() {
                    if let Some(bytes) = item
                        .dataForType(NSPasteboardTypePNG)
                        .or_else(|| item.dataForType(NSPasteboardTypeTIFF))
                    {
                        image = Some(ns_data_bytes(&bytes));
                    }
                }
            }
        }
    }

    let (files, urls) = classify_urls(file_urls, raw_urls);
    DropData {
        files,
        urls,
        text,
        image,
        at: (0.0, 0.0),
    }
}

fn ns_data_bytes(data: &NSData) -> Vec<u8> {
    data.to_vec()
}

/// Converts `AppKit` view-local coordinates to Byard's top-left logical pixels.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn flip_y(local_x: f64, local_y: f64, height: f64, flipped: bool) -> (f32, f32) {
    let y = if flipped { local_y } else { height - local_y };
    (local_x as f32, y as f32)
}

/// Separates local file paths from non-file URLs without duplicating `file://`
/// entries in `urls`.
#[must_use]
pub(crate) fn classify_urls(
    file_urls: Vec<String>,
    raw_urls: Vec<String>,
) -> (Vec<String>, Vec<String>) {
    let mut urls = Vec::new();
    for u in raw_urls {
        if u.starts_with("file://") {
            continue;
        }
        if !urls.contains(&u) {
            urls.push(u);
        }
    }
    (file_urls, urls)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flip_y_converts_bottom_left_appkit_coords_to_top_left() {
        assert_eq!(flip_y(40.0, 150.0, 200.0, false), (40.0, 50.0));
        assert_eq!(flip_y(40.0, 150.0, 200.0, true), (40.0, 150.0));
    }

    #[test]
    fn classify_urls_keeps_web_urls_and_drops_duplicate_file_urls() {
        let (files, urls) = classify_urls(
            vec!["/tmp/a.txt".into()],
            vec![
                "file:///tmp/a.txt".into(),
                "https://byard.dev".into(),
                "https://byard.dev".into(),
            ],
        );
        assert_eq!(files, vec!["/tmp/a.txt"]);
        assert_eq!(urls, vec!["https://byard.dev"]);
    }

    #[test]
    fn pasteboard_writer_builds_items_for_file_url_and_text() {
        let _ = pasteboard_writer(DragOutKind::File, "/tmp/a.txt");
        let _ = pasteboard_writer(DragOutKind::Url, "https://byard.dev");
        let _ = pasteboard_writer(DragOutKind::Text, "hello");
    }
}
