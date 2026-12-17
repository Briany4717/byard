//! The page's input method on the `WebKit` thread.
use super::{Api, NULL, Object, PlatformEmitter, Ptr, Wake, WebKitPage, api};
use byard_core::frame::{Rect, SurroundingText};
use byard_core::{EventKind, InputEvent, InputPayload};
use std::cell::{Cell, RefCell};
use std::ffi::{CString, c_char};
use std::sync::Arc;

pub(super) enum Composition {
    Preedit(String, usize),
    Commit(String),
}
impl Composition {
    pub fn from_event(event: &InputEvent) -> Option<Self> {
        match (event.kind, event.payload.as_ref()) {
            (EventKind::Composition, Some(InputPayload::Preedit { text, cursor })) => Some(
                Self::Preedit(text.clone(), cursor.map_or(text.len(), |c| c.0)),
            ),
            (EventKind::CompositionCommit, Some(InputPayload::Key(text))) => {
                Some(Self::Commit(text.clone()))
            }
            (EventKind::CompositionEnd, _) => Some(Self::Preedit(String::new(), 0)),
            _ => None,
        }
    }
}

#[repr(C)]
struct Class {
    preedit: unsafe extern "C" fn(Ptr, *mut *mut c_char, *mut Ptr, *mut u32),
    filter: Ptr,
    focus_in: unsafe extern "C" fn(Ptr),
    focus_out: unsafe extern "C" fn(Ptr),
    cursor: unsafe extern "C" fn(Ptr, i32, i32, i32, i32),
    surrounding: unsafe extern "C" fn(Ptr, *const c_char, u32, u32, u32),
    reset: unsafe extern "C" fn(Ptr),
}

pub(super) unsafe extern "C" fn init(class: Ptr, _: Ptr) {
    let Ok(api) = api() else { return };
    // SAFETY: the class prefix follows GObjectClass in WPEInputMethodContext.h.
    unsafe {
        let table = super::platform::class_fields::<Class>(api, class);
        std::ptr::addr_of_mut!((*table).preedit).write(preedit);
        std::ptr::addr_of_mut!((*table).focus_in).write(focus_in);
        std::ptr::addr_of_mut!((*table).focus_out).write(focus_out);
        std::ptr::addr_of_mut!((*table).cursor).write(cursor);
        std::ptr::addr_of_mut!((*table).surrounding).write(surrounding);
        std::ptr::addr_of_mut!((*table).reset).write(reset);
    }
}

const KEY: &std::ffi::CStr = c"byard-input";
#[derive(Default)]
struct State {
    context: RefCell<Option<Object>>,
    host: RefCell<Option<(PlatformEmitter, Wake)>>,
    active: Cell<bool>,
    caret: Cell<Rect>,
    surrounding: RefCell<Option<Arc<SurroundingText>>>,
    preedit: RefCell<(CString, u32)>,
}

impl State {
    fn publish(&self) {
        if let Some((emitter, wake)) = self.host.borrow().as_ref()
            && let Some(texture) = emitter.texture()
        {
            texture.set_text_input(
                self.active
                    .get()
                    .then(|| (self.caret.get(), self.surrounding.borrow().clone())),
            );
            wake.frame();
        }
    }
}

unsafe extern "C" fn release(data: Ptr) {
    // SAFETY: only the view owns this allocation.
    drop(unsafe { Box::from_raw(data.cast::<State>()) });
}

unsafe fn state<'a>(api: &Api, view: Ptr) -> &'a State {
    // SAFETY: callers keep the view alive on the `WebKit` thread.
    unsafe {
        let mut data = (api.g_object_get_data)(view, KEY.as_ptr()).cast::<State>();
        if data.is_null() {
            data = Box::into_raw(Box::<State>::default());
            (api.g_object_set_data_full)(view, KEY.as_ptr(), data.cast(), Some(release));
        }
        &*data
    }
}

pub(super) unsafe fn attach(api: &'static Api, view: Ptr, context: Ptr) {
    // SAFETY: both objects are live during construction.
    unsafe {
        state(api, view)
            .context
            .replace(Object::retain(api, context));
    }
}

pub(super) fn connect(page: &WebKitPage, emitter: PlatformEmitter, wake: Wake) {
    // SAFETY: the page owns the view.
    let s = unsafe { state(page.api, page.view) };
    s.host.replace(Some((emitter, wake)));
    if s.active.get() {
        s.publish();
    }
}

pub(super) fn disconnect(page: &WebKitPage) {
    // SAFETY: release the context before dropping the page.
    let s = unsafe { state(page.api, page.view) };
    s.host.take();
    s.context.take();
}

fn with_context(context: Ptr, f: impl FnOnce(&Api, &State)) {
    let Ok(api) = api() else { return };
    // SAFETY: called synchronously by the context's virtual methods.
    unsafe {
        let view = (api.wpe_input_method_context_get_view)(context);
        if !view.is_null() {
            f(api, state(api, view));
        }
    }
}

unsafe extern "C" fn focus_in(context: Ptr) {
    with_context(context, |_, s| {
        s.active.set(true);
        s.publish();
    });
}
unsafe extern "C" fn focus_out(context: Ptr) {
    with_context(context, |_, s| {
        s.active.set(false);
        s.surrounding.take();
        s.preedit.take();
        s.publish();
    });
}
unsafe extern "C" fn reset(context: Ptr) {
    with_context(context, |_, s| {
        s.preedit.take();
    });
}
#[expect(
    clippy::cast_precision_loss,
    reason = "page coordinates fit in logical pixels"
)]
unsafe extern "C" fn cursor(context: Ptr, x: i32, y: i32, w: i32, h: i32) {
    with_context(context, |_, s| {
        s.caret
            .set(Rect::new(x as f32, y as f32, w as f32, h as f32));
        s.publish();
    });
}

unsafe extern "C" fn surrounding(
    context: Ptr,
    text: *const c_char,
    len: u32,
    cursor: u32,
    anchor: u32,
) {
    with_context(context, |api, s| {
        // SAFETY: WPE lends len bytes for this callback. Never expose password,
        // PIN or private input to the compositor.
        let private = unsafe {
            matches!(
                (api.wpe_input_method_context_get_input_purpose)(context),
                8 | 9
            ) || (api.wpe_input_method_context_get_input_hints)(context) & (1 << 11) != 0
        };
        let value = if text.is_null() || private {
            None
        } else {
            let bytes = unsafe { std::slice::from_raw_parts(text.cast::<u8>(), len as usize) };
            std::str::from_utf8(bytes)
                .ok()
                .and_then(|text| SurroundingText::new(text, cursor as usize, anchor as usize))
                .map(Arc::new)
        };
        s.surrounding.replace(value);
        s.publish();
    });
}

unsafe extern "C" fn preedit(
    context: Ptr,
    text: *mut *mut c_char,
    lines: *mut Ptr,
    cursor: *mut u32,
) {
    with_context(context, |api, s| {
        let value = s.preedit.borrow();
        // SAFETY: optional output slots belong to WPE, which frees the copy.
        unsafe {
            if !text.is_null() {
                *text = (api.g_strdup)(value.0.as_ptr());
            }
            if !lines.is_null() {
                *lines = NULL;
            }
            if !cursor.is_null() {
                *cursor = value.1;
            }
        }
    });
}

pub(super) fn compose(page: &WebKitPage, event: Composition) {
    let api = page.api;
    // SAFETY: the page retains the view and its context. Signals are synchronous
    // and may call get_preedit_string before returning.
    unsafe {
        let s = state(api, page.view);
        let context = s.context.borrow();
        let Some(context) = context.as_ref() else {
            return;
        };
        let ptr = context.ptr();
        let emit = api.g_signal_emit_by_name;
        let started = !s.preedit.borrow().0.as_bytes().is_empty();
        match event {
            Composition::Preedit(text, index) => {
                let cursor = text.get(..index).unwrap_or(&text).chars().count();
                let Ok(value) = CString::new(text) else {
                    return;
                };
                let empty = value.as_bytes().is_empty();
                if empty && !started {
                    return;
                }
                s.preedit
                    .replace((value, u32::try_from(cursor).unwrap_or(u32::MAX)));
                if !started {
                    emit(ptr, c"preedit-started".as_ptr());
                }
                emit(ptr, c"preedit-changed".as_ptr());
                if empty {
                    emit(ptr, c"preedit-finished".as_ptr());
                }
            }
            Composition::Commit(text) => {
                let Ok(text) = CString::new(text) else { return };
                emit(ptr, c"committed".as_ptr(), text.as_ptr());
                if started {
                    s.preedit.take();
                    emit(ptr, c"preedit-finished".as_ptr());
                }
            }
        }
    }
}
