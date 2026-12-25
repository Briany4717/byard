//! What the page listens to, and what of it is left to the browser.
//!
//! The focus is on one of three things: the canvas, the element that takes
//! text, or the one a screen reader knows the focused element by. The keys
//! are the program's on any of them.

use byard_core::access::AccessId;
use byard_core::platform::ImeEvent;
use byard_core::{EventKind, InputEvent, InputPayload, KeyModifiers};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::JsValue;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    ClipboardEvent, CompositionEvent, Element, Event, EventTarget, FocusEvent, KeyboardEvent,
    MediaQueryListEvent, PointerEvent, WheelEvent,
};

use super::{Focus, Page, Place, page};
use crate::field::{self, Typed};
use crate::input;
use crate::listen::Listener;
use crate::program::Program;

impl Page {
    /// Starts listening to the page.
    pub(super) fn listen(&self) {
        let canvas = &self.canvas;
        // The keys go to what has the focus, which a canvas can only have if
        // it says so; and a finger on it is the program's, not a scroll of the
        // page.
        if !canvas.has_attribute("tabindex") {
            canvas.set_tab_index(0);
        }
        let style = canvas.style();
        let _ = style.set_property("touch-action", "none");
        let _ = style.set_property("outline", "none");

        self.hear_pointer(canvas);
        self.hear_keys(canvas);
        if let Some(field) = &self.field {
            self.hear_keys(field.element());
            self.hear_text(field.element());
        }
        if let Some(mirror) = self.mirror.borrow().as_ref() {
            self.hear_keys(mirror.root());
            self.hear_requests(mirror.root());
        }
        self.hear(&self.document, "visibilitychange", |page, _: &Event| {
            page.seen();
        });
        if cfg!(feature = "webgl") {
            self.hear_context(canvas);
        }
        if let Ok(Some(dark)) = self.window.match_media("(prefers-color-scheme: dark)") {
            self.scheme(dark.matches());
            self.hear(&dark, "change", |page, dom: &MediaQueryListEvent| {
                page.scheme(dom.matches());
            });
        }
        if let Ok(Some(less)) = self.window.match_media("(prefers-reduced-motion: reduce)") {
            self.motion(less.matches());
            self.hear(&less, "change", |page, dom: &MediaQueryListEvent| {
                page.motion(dom.matches());
            });
        }
        // Before anyone listened, the page may have put the focus here.
        let active = self.document.active_element();
        if active.is_some_and(|active| active.is_same_node(Some(canvas))) {
            self.focused(Place::Here);
        }
        self.watch_size(self.id);
    }

    /// Ends the program when the browser takes WebGL2 back, which leaves nothing
    /// of what was made with it, and says so once there is WebGL2 again. The
    /// browser gives it back only to a page that asks here to have it.
    fn hear_context(&self, canvas: &EventTarget) {
        self.hear(canvas, "webglcontextlost", |page, dom: &Event| {
            dom.prevent_default();
            // Now, while deleting is nothing: what comes back is another
            // context, that knows none of it.
            page.end();
            let once = web_sys::AddEventListenerOptions::new();
            once.set_once(true);
            let _ = page
                .canvas
                .add_event_listener_with_callback_and_add_event_listener_options(
                    "webglcontextrestored",
                    &page.lost,
                    &once,
                );
        });
    }

    /// Calls `heard` with every `name` event of `target`, for as long as the
    /// program runs.
    fn hear<E: JsCast>(
        &self,
        target: &EventTarget,
        name: &'static str,
        mut heard: impl FnMut(&Self, &E) + 'static,
    ) {
        let id = self.id;
        let listener = Listener::new(target, name, move |dom: &E| {
            if let Some(page) = page(id) {
                heard(&page, dom);
            }
        });
        self.heard.borrow_mut().push(listener);
    }

    /// Whether the browser says its system is dark.
    pub(super) fn system_is_dark(&self) -> bool {
        let query = self.window.match_media("(prefers-color-scheme: dark)");
        query.ok().flatten().is_some_and(|query| query.matches())
    }

    /// Tells the program the scheme: the one the page asked for or, if it
    /// asked for none, the system's.
    pub(super) fn scheme(&self, system: bool) {
        let dark = self.asked.get().unwrap_or(system);
        self.send([input::plain(
            EventKind::SystemScheme,
            Some(InputPayload::Bool(dark)),
            KeyModifiers::default(),
        )]);
    }

    /// Tells the program whether the person asked their system for less motion.
    fn motion(&self, reduced: bool) {
        self.send([input::plain(
            EventKind::ReducedMotion,
            Some(InputPayload::Bool(reduced)),
            KeyModifiers::default(),
        )]);
    }

    fn hear_pointer(&self, target: &EventTarget) {
        self.hear(target, "pointermove", |page, dom: &PointerEvent| {
            let event = page.input.borrow_mut().pointer(dom);
            page.send([event]);
        });
        self.hear(target, "pointerdown", |page, dom: &PointerEvent| {
            // A drag that leaves the canvas still ends in it.
            let _ = page.canvas.set_pointer_capture(dom.pointer_id());
            page.press(dom, dom.pointer_type() == "touch");
        });
        self.hear(target, "pointerup", |page, dom: &PointerEvent| {
            page.press(dom, false);
        });
        // The press put the focus where the program wants it. This is where
        // the browser would move it to the canvas, and a finger held down
        // would select the page around it.
        self.hear(target, "mousedown", |_, dom: &Event| dom.prevent_default());
        self.hear(target, "pointerleave", |page, dom: &PointerEvent| {
            page.send([input::left(dom)]);
        });
        self.hear(target, "pointercancel", |page, dom: &PointerEvent| {
            let events = page.input.borrow_mut().cancelled(dom);
            page.send(events);
        });
        self.hear(target, "wheel", |page, dom: &WheelEvent| {
            let events = page.input.borrow_mut().wheel(dom);
            // What the program has no use for moves the page it is in, and a
            // pinch enlarges it.
            if events[0].as_ref().is_some_and(|event| page.wants(event)) {
                dom.prevent_default();
                page.send(events.into_iter().flatten());
            }
        });
        // The program has a menu of its own for it, or none.
        self.hear(target, "contextmenu", |_, dom: &Event| {
            dom.prevent_default();
        });
    }

    /// A button going down or up. Stepped at once: a phone shows its keyboard
    /// only for a focus that moves while it handles the touch.
    fn press(&self, dom: &PointerEvent, finger: bool) {
        self.focus.set(Focus {
            finger,
            ..self.focus.get()
        });
        let event = self.input.borrow_mut().pointer(dom);
        self.send([event]);
        self.step(true);
    }

    /// Whether the program does something with this wheel or pinch.
    fn wants(&self, event: &InputEvent) -> bool {
        let Ok(running) = self.running.try_borrow() else {
            return true;
        };
        running
            .as_ref()
            .is_some_and(|running| running.logic.runtime().takes(event))
    }

    fn hear_keys(&self, target: &EventTarget) {
        self.hear(target, "keydown", |page, dom: &KeyboardEvent| {
            page.key_down(dom);
        });
        self.hear(target, "keyup", |page, dom: &KeyboardEvent| {
            let mods = input::key_modifiers(dom);
            let key = page.input.borrow_mut().key(dom, false, mods);
            if let Some(key) = key {
                page.send([input::plain(
                    EventKind::KeyUp,
                    Some(InputPayload::Key(key)),
                    mods,
                )]);
            }
        });
        self.hear(target, "focusin", |page, dom: &FocusEvent| {
            let focus = page.focus.get();
            if focus.moving || focus.place == Place::Here {
                return;
            }
            page.focused(Place::Here);
            // A page gives it to an `autofocus` canvas when it first draws,
            // which may be after the program began to listen.
            let by_page = !focus.been
                && dom.related_target().is_none()
                && page.canvas.has_attribute("autofocus");
            // Tab brought it here, and goes on to the first thing in it.
            let by_tab = !by_page && page.canvas.matches(":focus-visible").unwrap_or(false);
            if by_tab && focus.place == Place::Elsewhere && !focus.finger {
                page.enter();
            }
        });
        self.hear(target, "focusout", |page, dom: &FocusEvent| {
            let focus = page.focus.get();
            if focus.moving || page.is_ours(dom.related_target().as_ref()) {
                return;
            }
            page.focused(if page.document.has_focus().unwrap_or(true) {
                Place::Elsewhere
            } else {
                Place::Away
            });
        });
    }

    /// Whether `target` is one of the things the program has the focus by.
    fn is_ours(&self, target: Option<&EventTarget>) -> bool {
        let Some(node) = target.and_then(|t| t.dyn_ref::<web_sys::Node>()) else {
            return false;
        };
        node.is_same_node(Some(&self.canvas))
            || self
                .field
                .as_ref()
                .is_some_and(|field| node.is_same_node(Some(field.element())))
            || self
                .mirror
                .borrow()
                .as_ref()
                .is_some_and(|mirror| mirror.root().contains(Some(node)))
    }

    /// Whether what is typed goes to a text field.
    fn editing(&self) -> bool {
        self.field.as_ref().is_some_and(|field| {
            self.document
                .active_element()
                .is_some_and(|active| active.is_same_node(Some(field.element())))
        })
    }

    /// Asks something of the program, or answers with the default when it is
    /// over.
    fn program<T: Default>(&self, ask: impl FnOnce(&mut Program) -> T) -> T {
        self.running
            .try_borrow_mut()
            .ok()
            .and_then(|mut running| Some(ask(running.as_mut()?.logic.runtime_mut())))
            .unwrap_or_default()
    }

    /// Moves the program's focus to its first stop, if it has none yet.
    fn enter(&self) {
        if self.program(|program| program.has_focus()) {
            return;
        }
        self.key("Tab", KeyModifiers::default());
    }

    /// Presses `key` for the program, and steps it, so what it did is known.
    fn key(&self, key: &str, mods: KeyModifiers) {
        self.send([input::plain(
            EventKind::KeyDown,
            Some(InputPayload::Key(String::from(key))),
            mods,
        )]);
        self.step(false);
    }

    fn key_down(&self, dom: &KeyboardEvent) {
        // An input method has it, and says what became of it. The second is
        // how older browsers put it.
        if dom.is_composing() || dom.key_code() == 229 {
            return;
        }
        let mods = input::key_modifiers(dom);
        let Some(key) = self.input.borrow_mut().key(dom, true, mods) else {
            return;
        };
        let plain = !(mods.ctrl || mods.alt || mods.meta);
        // Past the last stop the focus goes on to the rest of the page: a
        // program one cannot leave with the keyboard is a trap.
        if key == "Tab" && plain && self.program(|p| p.leaves_by_tab(mods.shift)) {
            self.program(Program::release_focus);
            if mods.shift {
                self.move_focus(&self.canvas);
            }
            self.step_due.set(true);
            self.ask();
            return;
        }
        let editing = self.editing();
        let shortcut = mods.mod_held() && !mods.alt;
        // The browser asks for these with events of their own, which are the
        // only ones it lets read and write the clipboard.
        if editing && shortcut && key.eq_ignore_ascii_case("v") {
            return;
        }
        let typed = input::types(&key, mods);
        let mut event = input::plain(
            EventKind::KeyDown,
            Some(InputPayload::Key(String::from(key.as_str()))),
            mods,
        );
        event.repeat = dom.repeat();
        self.send([event]);
        if typed && !editing {
            self.send([input::plain(
                EventKind::TextInput,
                Some(InputPayload::Key(key)),
                mods,
            )]);
        }
        self.step(false);
        // The text of a key typed into a field comes with the event the
        // browser edits its element by.
        let ours = self.program(|program| program.took_key());
        if ours && !(typed && editing) && self.give_copied() {
            dom.prevent_default();
        }
    }

    /// Gives the browser what the program just copied, if anything. Returns
    /// `false` when it has to wait for a `copy` event: a page that did not
    /// come over HTTPS is told of nothing else.
    fn give_copied(&self) -> bool {
        let Some(text) = self.clipboard.copied() else {
            return true;
        };
        let navigator = self.window.navigator();
        let there = js_sys::Reflect::get(&navigator, &JsValue::from_str("clipboard"))
            .is_ok_and(|clipboard| clipboard.is_object());
        if !there {
            self.clipboard.copy_again(&text);
            return false;
        }
        let taken = JsFuture::from(navigator.clipboard().write_text(&text));
        wasm_bindgen_futures::spawn_local(async move {
            if let Err(why) = taken.await {
                byard_core::tell!("the browser did not take what was copied: {why:?}");
            }
        });
        true
    }

    fn hear_text(&self, target: &EventTarget) {
        self.hear(target, "beforeinput", |page, dom: &web_sys::InputEvent| {
            let Some(typed) = field::typed(dom) else {
                return;
            };
            dom.prevent_default();
            match typed {
                Typed::Text(text) => page.send([input::plain(
                    EventKind::TextInput,
                    Some(InputPayload::Key(text)),
                    KeyModifiers::default(),
                )]),
                Typed::Key(key, mods) => page.key(key, mods),
            }
        });
        // Whatever still got in, by an event that cannot be refused.
        self.hear(target, "input", |page, dom: &web_sys::InputEvent| {
            if let Some(field) = &page.field
                && !dom.is_composing()
            {
                field.clear();
            }
        });
        self.hear(
            target,
            "compositionupdate",
            |page, dom: &CompositionEvent| {
                page.ime(field::preedit(dom.data().unwrap_or_default()));
            },
        );
        self.hear(target, "compositionend", |page, dom: &CompositionEvent| {
            page.ime(field::preedit(String::new()));
            if let Some(text) = dom.data().filter(|text| !text.is_empty()) {
                page.ime(ImeEvent::Commit(text));
            }
            if let Some(field) = &page.field {
                field.clear();
            }
        });
        self.hear(target, "paste", |page, dom: &ClipboardEvent| {
            dom.prevent_default();
            let text = dom
                .clipboard_data()
                .and_then(|data| data.get_data("text/plain").ok())
                .filter(|text| !text.is_empty());
            if let Some(text) = text {
                page.clipboard.pasted(text);
                page.key("v", KeyModifiers::default_shortcut());
            }
        });
        for (name, key) in [("copy", "c"), ("cut", "x")] {
            self.hear(target, name, move |page, dom: &ClipboardEvent| {
                dom.prevent_default();
                // Nothing waits when the browser's menu asked and no key did.
                let copied = page.clipboard.copied().or_else(|| {
                    page.key(key, KeyModifiers::default_shortcut());
                    page.clipboard.copied()
                });
                if let (Some(text), Some(data)) = (copied, dom.clipboard_data()) {
                    let _ = data.set_data("text/plain", &text);
                }
            });
        }
    }

    fn ime(&self, event: ImeEvent) {
        if let Some(event) = event.into_input(input::now_ms()) {
            self.send([event]);
        }
    }

    /// Listens to what a screen reader does to the elements that stand for
    /// the program's.
    fn hear_requests(&self, target: &EventTarget) {
        for kind in ["click", "input", "focusin"] {
            self.hear(target, kind, move |page, dom: &Event| {
                if page.focus.get().moving {
                    return;
                }
                let target = dom.target().and_then(|t| t.dyn_into::<Element>().ok());
                let request = target.and_then(|target| {
                    let mirror = page.mirror.borrow();
                    mirror.as_ref()?.asked(&target, kind)
                });
                if let (Some(request), Ok(running)) = (request, page.running.try_borrow())
                    && let Some(running) = running.as_ref()
                    && !(kind == "focusin" && has_focus(&running.engine, request.target))
                {
                    running
                        .engine
                        .push_access_request(&request, input::now_ms());
                }
            });
        }
    }
}

/// Whether `id` has the program's focus already.
fn has_focus(engine: &byard_core::Engine, id: AccessId) -> bool {
    engine
        .latest_frame()
        .and_then(|frame| frame.access().map(|tree| tree.focus == Some(id)))
        .unwrap_or(false)
}
