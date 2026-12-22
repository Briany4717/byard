//! Notifications, dock badge and dock progress on macOS (RFC-0073 §5).
//!
//! Notifications go through `UNUserNotificationCenter`: permission is asked
//! once, on the first `notify`, and a click is the delegate's
//! `userNotificationCenter:didReceiveNotificationResponse:`, posted to the
//! event loop as [`UserEvent::NotificationClicked`](crate::UserEvent).
//! The dock tile carries the badge label directly, and progress is a small
//! view drawn into the tile's icon: `AppKit` has no progress API of its own.
//!
//! A build with no bundle identity (a bare executable under `byard dev`) has
//! no app for the notification center to show a notification as, so it says
//! what would have been posted on standard error instead, as RFC-0073 §5
//! says it should. Asking for the center at all raises an Objective-C
//! exception in such a process, so nothing here does before [`bundled`] says
//! it can.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::poll_fn;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Poll, Waker};

use super::ClickSink;
use block2::{Block, RcBlock};
use byard_core::bridge::BoxFuture;
use byard_core::cap::system::{Notification, SystemBridge, SystemError};
use objc2_app_kit_winit::{NSApplication, NSBezierPath, NSColor, NSView};
use objc2_foundation_winit::{
    CGPoint, CGRect, CGSize, MainThreadMarker, NSBundle, NSError, NSString,
};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSound, UNUserNotificationCenter,
};
use objc2_winit::rc::{Allocated, Retained};
use objc2_winit::runtime::{AnyObject, Bool, ClassBuilder, NSObject, Sel};
use objc2_winit::{ClassType, msg_send_id, sel};

/// Where a notification click goes. Installed once, before the event loop
/// runs.
static CLICK: Mutex<Option<ClickSink>> = Mutex::new(None);

/// What the notification center last answered about permission.
static PERMISSION: Mutex<Permission> = Mutex::new(Permission::Idle);

/// The progress the dock tile draws, as `f64` bits. The dock has one tile, so
/// one value is all there is.
static PROGRESS: AtomicU64 = AtomicU64::new(0);

/// Ids for notifications that were posted without one.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// The id each posted notification was given by the app, by the identifier the
/// notification center knows it by. A notification posted with no id maps to
/// the empty text, which is what its click delivers.
static SENT_IDS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// A permission answer a waiting `notify` is resumed with.
struct Waiter {
    result: Mutex<Option<Result<(), SystemError>>>,
    waker: Mutex<Option<Waker>>,
}

impl Waiter {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            result: Mutex::new(None),
            waker: Mutex::new(None),
        })
    }

    fn finish(&self, result: Result<(), SystemError>) {
        *self.result.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
        if let Some(waker) = self
            .waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            waker.wake();
        }
    }

    async fn wait(&self) -> Result<(), SystemError> {
        poll_fn(|cx| {
            if let Some(result) = self
                .result
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
                return Poll::Ready(result);
            }
            *self.waker.lock().unwrap_or_else(PoisonError::into_inner) = Some(cx.waker().clone());
            // Stored after the first look: a completion between the two must
            // still find a waker, and one before it is found by this look.
            if let Some(result) = self
                .result
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
                return Poll::Ready(result);
            }
            Poll::Pending
        })
        .await
    }
}

thread_local! {
    /// The notification center's delegate. The center keeps it weakly, and it
    /// lives on the main thread for as long as the app.
    static DELEGATE: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
}

/// The state of the one permission question.
enum Permission {
    /// Nobody asked yet.
    Idle,
    /// Asked, answer not in: who waits for it.
    Pending(Vec<Arc<Waiter>>),
    /// The user allowed notifications.
    Granted,
    /// The user refused them, with what to tell the app.
    Denied(String),
}

/// The bridge. `AppKit` work goes to the event loop's thread through the
/// host's main-thread queue.
struct MacBridge;

impl SystemBridge for MacBridge {
    fn notify(&self, notification: Notification) -> BoxFuture<'static, Result<(), SystemError>> {
        Box::pin(async move { post(notification).await })
    }

    fn set_badge(&self, text: Option<String>) -> BoxFuture<'static, Result<(), SystemError>> {
        let result = Self::on_dock(move || set_badge(text.as_deref()));
        Box::pin(async move { result })
    }

    fn set_progress(&self, fraction: Option<f64>) -> BoxFuture<'static, Result<(), SystemError>> {
        let result = Self::on_dock(move || set_progress(fraction));
        Box::pin(async move { result })
    }
}

impl MacBridge {
    /// Runs `work` on the main thread, where `AppKit` lives, now if this
    /// already is it. The dock updates itself, so the answer says only that it
    /// was scheduled.
    fn on_dock(
        work: impl FnOnce() -> Result<(), SystemError> + Send + 'static,
    ) -> Result<(), SystemError> {
        if MainThreadMarker::new().is_some() {
            return work();
        }
        // The work is queued as soon as it is posted; the reply only says
        // whether it ran, and a host that already ended has no dock to
        // update, so nobody waits for it.
        drop(crate::main_thread::on_main(move |_windows| {
            if let Err(error) = work() {
                eprintln!("  the dock was not updated: {}", error.message);
            }
        }));
        Ok(())
    }
}

/// Makes the bridge, installing the notification center's delegate and the
/// click sink.
pub(crate) fn bridge() -> Arc<dyn SystemBridge> {
    Arc::new(MacBridge)
}

/// Points clicks at `on_click`, called once by the host when the loop is made.
pub(crate) fn install_click(on_click: ClickSink) {
    *CLICK.lock().unwrap_or_else(PoisonError::into_inner) = Some(on_click);
    install_delegate();
}

/// Whether this process has the bundle identity a notification needs.
/// `UNUserNotificationCenter::currentNotificationCenter` aborts without one.
fn bundled() -> bool {
    let (path, id) = unsafe {
        let bundle = NSBundle::mainBundle();
        (bundle.bundlePath(), bundle.bundleIdentifier())
    };
    let id = id.map(|id| id.to_string());
    is_app_bundle(Path::new(&path.to_string()), id.as_deref())
}

/// Whether a main bundle at `path` with identifier `id` is an app's. The
/// identifier alone does not say so: a bare executable can carry one in an
/// `Info.plist` linked into it, and its bundle is then the folder it is in.
fn is_app_bundle(path: &Path, id: Option<&str>) -> bool {
    id.is_some_and(|id| !id.is_empty())
        && path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
}

/// Posts `notification`, asking permission the first time.
async fn post(notification: Notification) -> Result<(), SystemError> {
    if !bundled() {
        eprintln!(
            "  notification {:?}: {} (not shown: this app is not bundled, so macOS has no \
             application identity to show it as)",
            notification.title,
            notification.body.as_deref().unwrap_or("")
        );
        return Ok(());
    }
    ensure_permission().await?;
    let done = schedule(notification);
    done.wait().await
}

/// Builds the notification and hands it to the center, returning the waiter
/// its completion handler finishes.
///
/// Not `async`: every Objective-C object here is dropped before the caller
/// waits, so the future that waits is `Send` like every other capability
/// future.
fn schedule(notification: Notification) -> Arc<Waiter> {
    let content: Retained<UNMutableNotificationContent> =
        unsafe { msg_send_id![UNMutableNotificationContent::class(), new] };
    let title = NSString::from_str(&notification.title);
    unsafe {
        content.setTitle(&title);
        if let Some(body) = notification.body.as_deref() {
            content.setBody(&NSString::from_str(body));
            content.setSound(Some(&UNNotificationSound::defaultSound()));
        }
    }
    let app_id = notification.id.unwrap_or_default();
    let identifier = if app_id.is_empty() {
        format!(
            "byard-notification-{}",
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        )
    } else {
        app_id.clone()
    };
    {
        let mut sent = SENT_IDS.lock().unwrap_or_else(PoisonError::into_inner);
        let sent = sent.get_or_insert_with(HashMap::new);
        if sent.len() >= 256 {
            sent.clear();
        }
        sent.insert(identifier.clone(), app_id);
    }
    let request = unsafe {
        UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&identifier),
            &content,
            None,
        )
    };
    let done = Waiter::new();
    let finished = Arc::clone(&done);
    let completion = RcBlock::new(move |error: *mut NSError| {
        let result = if error.is_null() {
            Ok(())
        } else {
            Err(SystemError::failed("the notification center refused it"))
        };
        finished.finish(result);
    });
    let center = unsafe { UNUserNotificationCenter::currentNotificationCenter() };
    unsafe {
        center.addNotificationRequest_withCompletionHandler(&request, Some(&completion));
    }
    done
}

/// Asks permission if nobody has, and waits for the answer.
async fn ensure_permission() -> Result<(), SystemError> {
    let wait = Waiter::new();
    let ask = {
        let mut permission = PERMISSION.lock().unwrap_or_else(PoisonError::into_inner);
        match &mut *permission {
            Permission::Granted => return Ok(()),
            Permission::Denied(message) => return Err(SystemError::denied(message.clone())),
            Permission::Pending(waiters) => {
                waiters.push(Arc::clone(&wait));
                false
            }
            Permission::Idle => {
                *permission = Permission::Pending(vec![Arc::clone(&wait)]);
                true
            }
        }
    };
    if ask {
        request_authorization();
    }
    wait.wait().await
}

/// Asks the notification center for permission to alert, sound and badge.
fn request_authorization() {
    let options = UNAuthorizationOptions::UNAuthorizationOptionAlert
        | UNAuthorizationOptions::UNAuthorizationOptionSound
        | UNAuthorizationOptions::UNAuthorizationOptionBadge;
    let completion = RcBlock::new(|granted: Bool, _error: *mut NSError| {
        let result = if granted.as_bool() {
            Ok(())
        } else {
            Err(SystemError::denied("notification permission was refused"))
        };
        let mut permission = PERMISSION.lock().unwrap_or_else(PoisonError::into_inner);
        let next = match &result {
            Ok(()) => Permission::Granted,
            Err(error) => Permission::Denied(error.message.clone()),
        };
        let waiting = std::mem::replace(&mut *permission, next);
        drop(permission);
        if let Permission::Pending(waiters) = waiting {
            for waiter in waiters {
                waiter.finish(result.clone());
            }
        }
    });
    let center = unsafe { UNUserNotificationCenter::currentNotificationCenter() };
    unsafe {
        center.requestAuthorizationWithOptions_completionHandler(options, &completion);
    }
}

/// Sets or clears the dock tile's badge.
fn set_badge(text: Option<&str>) -> Result<(), SystemError> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Err(SystemError::failed(
            "a dock badge has to be set on the main thread",
        ));
    };
    let tile = unsafe { NSApplication::sharedApplication(mtm).dockTile() };
    let label = text.map(NSString::from_str);
    unsafe {
        tile.setBadgeLabel(label.as_deref());
        tile.display();
    }
    Ok(())
}

/// The fraction the dock draws for `fraction`: a progress bar is a part of
/// its track, so anything outside 0 to 1 is brought inside.
fn drawn_fraction(fraction: f64) -> f64 {
    fraction.clamp(0.0, 1.0)
}

/// Sets or clears the progress drawn at the bottom of the dock tile.
fn set_progress(fraction: Option<f64>) -> Result<(), SystemError> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Err(SystemError::failed(
            "dock progress has to be set on the main thread",
        ));
    };
    let tile = unsafe { NSApplication::sharedApplication(mtm).dockTile() };
    if let Some(fraction) = fraction {
        PROGRESS.store(drawn_fraction(fraction).to_bits(), Ordering::Relaxed);
        let frame = CGRect::new(CGPoint::ZERO, unsafe { tile.size() });
        let Some(class) = progress_class() else {
            return Err(SystemError::failed(
                "the dock progress view class could not be registered",
            ));
        };
        let view: Retained<NSView> = unsafe {
            let allocated: Allocated<NSView> = msg_send_id![class, alloc];
            msg_send_id![allocated, initWithFrame: frame]
        };
        unsafe {
            tile.setContentView(Some(&view));
            tile.display();
        }
    } else {
        unsafe {
            tile.setContentView(None);
            tile.display();
        }
    }
    Ok(())
}

/// The dock tile's progress view, made once.
fn progress_class() -> Option<&'static objc2_winit::runtime::AnyClass> {
    const NAME: &str = "ByardDockProgressView";
    if let Some(class) = objc2_winit::runtime::AnyClass::get(NAME) {
        return Some(class);
    }
    // `None` here means another thread registered the class since the lookup.
    let Some(mut builder) = ClassBuilder::new(NAME, NSView::class()) else {
        return objc2_winit::runtime::AnyClass::get(NAME);
    };
    unsafe {
        builder.add_method(
            sel!(drawRect:),
            draw_progress as unsafe extern "C" fn(_, _, _),
        );
    }
    Some(builder.register())
}

/// Draws the app's icon with the progress bar over its bottom edge.
unsafe extern "C" fn draw_progress(view: &NSView, _cmd: Sel, _dirty: CGRect) {
    unsafe {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let bounds = view.bounds();
        let app = NSApplication::sharedApplication(mtm);
        if let Some(icon) = app.applicationIconImage() {
            icon.drawInRect(bounds);
        }
        let fraction = f64::from_bits(PROGRESS.load(Ordering::Relaxed));
        let height = 6.0;
        let inset = 6.0;
        let track = CGRect::new(
            CGPoint::new(inset, 4.0),
            CGSize::new((bounds.size.width - inset * 2.0).max(0.0), height),
        );
        NSColor::colorWithWhite_alpha(0.0, 0.55).setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(track, 3.0, 3.0).fill();
        let filled = (track.size.width * fraction).max(0.0);
        if filled > 0.0 {
            let bar = CGRect::new(track.origin, CGSize::new(filled, height));
            NSColor::whiteColor().setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bar, 3.0, 3.0).fill();
        }
    }
}

/// Installs the notification center's delegate, once per process. An app that
/// is not bundled posts no notifications, so it has no clicks to hear of.
fn install_delegate() {
    if !bundled() {
        return;
    }
    let Some(_mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(class) = delegate_class() else {
        return;
    };
    let delegate: Retained<AnyObject> = unsafe { msg_send_id![class, new] };
    let center = unsafe { UNUserNotificationCenter::currentNotificationCenter() };
    // The typed setter wants a `ProtocolObject`, which a class built by hand at
    // run time cannot be at the type level; the object does implement the two
    // methods the protocol asks for, so it is handed over as itself.
    let _: () = unsafe { objc2_winit::msg_send![&center, setDelegate: &*delegate] };
    // The center keeps its delegate weakly, so this thread keeps it strongly.
    DELEGATE.with(|slot| *slot.borrow_mut() = Some(delegate));
}

/// The delegate class, made once.
fn delegate_class() -> Option<&'static objc2_winit::runtime::AnyClass> {
    const NAME: &str = "ByardNotificationDelegate";
    if let Some(class) = objc2_winit::runtime::AnyClass::get(NAME) {
        return Some(class);
    }
    // `None` here means another thread registered the class since the lookup.
    let Some(mut builder) = ClassBuilder::new(NAME, NSObject::class()) else {
        return objc2_winit::runtime::AnyClass::get(NAME);
    };
    unsafe {
        builder.add_method(
            sel!(userNotificationCenter:willPresentNotification:withCompletionHandler:),
            will_present as unsafe extern "C" fn(_, _, _, _, _),
        );
        builder.add_method(
            sel!(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:),
            did_receive as unsafe extern "C" fn(_, _, _, _, _),
        );
    }
    Some(builder.register())
}

/// A notification arrives while the app is in front: show it anyway, which
/// the system does not do by default.
unsafe extern "C" fn will_present(
    _this: &AnyObject,
    _cmd: Sel,
    _center: &UNUserNotificationCenter,
    _notification: &UNNotification,
    completion: &Block<dyn Fn(UNNotificationPresentationOptions)>,
) {
    completion.call((
        UNNotificationPresentationOptions::UNNotificationPresentationOptionBanner
            | UNNotificationPresentationOptions::UNNotificationPresentationOptionSound,
    ));
}

/// The user clicked a notification: bring the app forward and hand the id to
/// the event loop.
unsafe extern "C" fn did_receive(
    _this: &AnyObject,
    _cmd: Sel,
    _center: &UNUserNotificationCenter,
    response: &UNNotificationResponse,
    completion: &Block<dyn Fn()>,
) {
    let identifier = unsafe { response.notification().request().identifier().to_string() };
    let id = SENT_IDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
        .and_then(|sent| sent.remove(&identifier))
        .unwrap_or(identifier);
    bring_forward();
    clicked(&id);
    completion.call(());
}

/// Activates the application, so a click on a notification of a background
/// app brings its window forward.
fn bring_forward() {
    if let Some(mtm) = MainThreadMarker::new() {
        unsafe {
            NSApplication::sharedApplication(mtm).activate();
        }
    }
}

/// Delivers one clicked notification's id, if a sink is installed.
fn clicked(id: &str) {
    let sink = CLICK.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(sink) = sink.as_ref() {
        sink(id.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A completion on another thread resumes the waiting future exactly once.
    #[test]
    fn a_permission_answer_reaches_its_waiter() {
        let waiter = Waiter::new();
        let answer = Arc::clone(&waiter);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(10));
            answer.finish(Ok(()));
        });
        assert_eq!(pollster::block_on(waiter.wait()), Ok(()));
    }

    #[test]
    fn a_refused_permission_is_a_denied_error() {
        let waiter = Waiter::new();
        waiter.finish(Err(SystemError::denied("no")));
        let error = pollster::block_on(waiter.wait()).expect_err("denied");
        assert_eq!(error.kind, byard_core::cap::system::SystemErrorKind::Denied);
    }

    #[test]
    fn a_click_reaches_the_installed_sink() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let slot = Arc::clone(&seen);
        *CLICK.lock().unwrap() = Some(Arc::new(move |id| slot.lock().unwrap().push(id)));
        clicked("dl-1");
        assert_eq!(*seen.lock().unwrap(), ["dl-1"]);
        *CLICK.lock().unwrap() = None;
    }

    #[test]
    fn an_unbundled_app_says_what_it_would_have_posted_and_succeeds() {
        // The test binary is not a bundle, which is exactly `byard dev`'s
        // case: the notification goes to standard error, not the center.
        let result = pollster::block_on(post(Notification {
            title: "Done".into(),
            body: Some("saved".into()),
            id: Some("save".into()),
        }));
        assert_eq!(result, Ok(()));
    }

    #[test]
    fn only_an_app_bundle_with_an_identifier_reaches_the_center() {
        let app = Path::new("/Applications/Demo.app");
        let bare = Path::new("/work/target/release");
        assert!(is_app_bundle(app, Some("dev.byard.demo")));
        assert!(!is_app_bundle(app, None));
        assert!(!is_app_bundle(app, Some("")));
        assert!(!is_app_bundle(bare, None));
        assert!(!is_app_bundle(bare, Some("dev.byard.demo")));
    }

    #[test]
    fn the_test_binary_is_not_bundled() {
        assert!(!bundled());
    }

    #[test]
    fn progress_is_clamped_to_the_range_the_platform_draws() {
        // The dock draws a fraction of the track, so anything outside 0..=1
        // would draw past it or backwards.
        assert_eq!(drawn_fraction(1.5), 1.0);
        assert_eq!(drawn_fraction(-0.5), 0.0);
        assert_eq!(drawn_fraction(0.25), 0.25);
    }
}
