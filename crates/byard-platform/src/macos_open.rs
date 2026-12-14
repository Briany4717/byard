//! macOS delivery of opened URLs and files (RFC-0073 §6).
//!
//! The system hands a running app's `NSApplicationDelegate` an
//! `application:openURLs:` for a clicked link and an `application:openFiles:`
//! for a double-clicked file or `open -a`. Winit 0.30 installs its own delegate
//! and forwards neither, and replacing it would lose the launch handling it
//! does. So this module adds the two methods to a subclass of winit's delegate
//! class and moves the existing delegate instance onto it: every method winit
//! wrote is still inherited, and the two new ones arrive beside them.
//!
//! The items go through the event loop's proxy, so the delegate (which runs on
//! the main thread) never touches the host directly.

#![allow(unsafe_code)]

use std::sync::{Mutex, PoisonError};

use byard_core::OpenItem;
use objc2_app_kit_winit::NSApplication;
use objc2_foundation_winit::{MainThreadMarker, NSArray, NSString, NSURL};
use objc2_winit::rc::Retained;
use objc2_winit::runtime::{AnyObject, ClassBuilder, Sel};
use objc2_winit::sel;
use winit::event_loop::EventLoopProxy;

use crate::UserEvent;

/// The proxy the delegate methods post through. One app has one event loop,
/// so one slot is enough, and it is set before the methods can run.
static PROXY: Mutex<Option<EventLoopProxy<UserEvent>>> = Mutex::new(None);

/// Posts one item to the event loop, if it is still there.
fn send(item: OpenItem) {
    let proxy = PROXY.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(proxy) = proxy.as_ref() {
        let _ = proxy.send_event(UserEvent::Opened(item));
    }
}

/// `application:openURLs:`: each URL as its absolute text.
unsafe extern "C" fn open_urls(
    _this: &AnyObject,
    _cmd: Sel,
    _application: &NSApplication,
    urls: &NSArray<NSURL>,
) {
    for url in urls {
        if let Some(text) = unsafe { url.absoluteString() } {
            send(OpenItem::url(text.to_string()));
        }
    }
}

/// `application:openFiles:`: each file as its path.
unsafe extern "C" fn open_files(
    _this: &AnyObject,
    _cmd: Sel,
    _application: &NSApplication,
    files: &NSArray<NSString>,
) {
    for file in files {
        send(OpenItem::path(file.to_string()));
    }
}

/// Adds the two methods to winit's application delegate, once per process.
///
/// Call after the event loop is created (winit makes its delegate then) and
/// before it runs. A machine where the delegate is already the subclass, or
/// where there is no delegate to extend, is left alone rather than failing:
/// an app that cannot receive open events still runs.
pub(crate) fn install(proxy: EventLoopProxy<UserEvent>) {
    let mut slot = PROXY.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.is_some() {
        return;
    }
    *slot = Some(proxy);
    drop(slot);

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(delegate) = (unsafe { app.delegate() }) else {
        return;
    };
    let object: &AnyObject = unsafe { &*Retained::as_ptr(&delegate).cast::<AnyObject>() };
    let superclass = object.class();
    let Some(mut builder) = ClassBuilder::new("ByardOpenDelegate", superclass) else {
        // Already installed by an earlier event loop in this process.
        return;
    };
    unsafe {
        builder.add_method(
            sel!(application:openURLs:),
            open_urls as unsafe extern "C" fn(_, _, _, _),
        );
        builder.add_method(
            sel!(application:openFiles:),
            open_files as unsafe extern "C" fn(_, _, _, _),
        );
    }
    let subclass = builder.register();
    // SAFETY: the subclass adds no ivars, so the instance size is unchanged,
    // and it inherits every method of the delegate's own class: the two it
    // overrides have the same signature as the protocol's optional methods.
    unsafe {
        AnyObject::set_class(object, subclass);
    }
}
