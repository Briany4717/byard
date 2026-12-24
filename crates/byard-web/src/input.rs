//! DOM events as the engine's own (RFC-0082 §6).

use byard_core::{
    ChordKeys, ClickCount, EventKind, GesturePhase, InputEvent, InputPayload, KeyModifiers,
    PhysicalKey, PointerButton, PointerId, SurfaceId,
};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::wasm_bindgen;
use web_sys::{KeyboardEvent, MouseEvent, PointerEvent, WheelEvent, Window};

#[wasm_bindgen]
extern "C" {
    /// A mouse event with the fraction of its position, which `web-sys`
    /// rounds away: a pointer on a screen of scale two stops at half pixels.
    #[wasm_bindgen(extends = MouseEvent)]
    type Precise;

    #[wasm_bindgen(method, getter, js_name = offsetX)]
    fn x(this: &Precise) -> f64;

    #[wasm_bindgen(method, getter, js_name = offsetY)]
    fn y(this: &Precise) -> f64;

    /// A wheel event with the older reading of it, in which a notch of a
    /// mouse wheel is 120 whatever the browser scrolls by.
    #[wasm_bindgen(extends = WheelEvent)]
    type Notches;

    #[wasm_bindgen(method, getter, js_name = wheelDeltaX)]
    fn across(this: &Notches) -> Option<f64>;

    #[wasm_bindgen(method, getter, js_name = wheelDeltaY)]
    fn down(this: &Notches) -> Option<f64>;
}

/// What one notch of a wheel is in [`Notches`].
const NOTCH: f64 = 120.0;

/// How many lines a wheel event of `deltaMode` page counts for.
const LINES_IN_A_PAGE: f64 = 20.0;

/// A place no element is.
const NOWHERE: (f32, f32) = (-1.0e6, -1.0e6);

/// The state the events of a page leave behind for the next one.
#[derive(Default)]
pub(crate) struct Input {
    clicks: ClickCount,
    /// The keys pressed as part of a chord, by the name they had in it.
    chord_keys: ChordKeys,
    /// Where the pointer was last.
    at: (f32, f32),
    /// Where the last press began.
    pressed_at: (f32, f32),
}

/// Milliseconds since the Unix epoch, the clock events are stamped with on
/// every target.
pub(crate) fn now_ms() -> u64 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a date after 1970, in whole milliseconds"
    )]
    {
        js_sys::Date::now() as u64
    }
}

#[allow(clippy::cast_possible_truncation, reason = "the engine's precision")]
const fn px(n: f64) -> f32 {
    n as f32
}

/// Where on the canvas a mouse event happened, in logical pixels.
fn position(event: &MouseEvent) -> (f32, f32) {
    let event = event.unchecked_ref::<Precise>();
    (px(event.x()), px(event.y()))
}

fn modifiers(event: &MouseEvent) -> KeyModifiers {
    KeyModifiers {
        shift: event.shift_key(),
        ctrl: event.ctrl_key(),
        alt: event.alt_key(),
        meta: event.meta_key(),
    }
}

/// The modifiers held during a key event.
pub(crate) fn key_modifiers(event: &KeyboardEvent) -> KeyModifiers {
    // Windows holds `Ctrl` and `Alt` down for `AltGr`, which types.
    let types = event.get_modifier_state("AltGraph");
    KeyModifiers {
        shift: event.shift_key(),
        ctrl: event.ctrl_key() && !types,
        alt: event.alt_key() && !types,
        meta: event.meta_key(),
    }
}

/// Whether pressing `key` with `mods` types it. On a Mac `Option` does: it is
/// what `@` and `|` are typed with on half of its keyboards.
pub(crate) fn types(key: &str, mods: KeyModifiers) -> bool {
    key.chars().count() == 1
        && !mods.ctrl
        && !mods.meta
        && (!mods.alt || byard_core::keyboard::is_mac())
}

/// Whether the keyboard in front of this browser is a Mac's, or a phone's or
/// tablet's that acts like one.
pub(crate) fn is_mac(window: &Window) -> bool {
    let platform = window.navigator().platform().unwrap_or_default();
    ["Mac", "iPhone", "iPad"]
        .iter()
        .any(|name| platform.starts_with(name))
}

/// An event of the page's one surface.
fn event(
    kind: EventKind,
    at: (f32, f32),
    delta: (f32, f32),
    payload: Option<InputPayload>,
    mods: KeyModifiers,
) -> InputEvent {
    InputEvent::new(SurfaceId::MAIN, kind, at, delta, payload, now_ms(), mods)
}

/// An event with no place on the canvas.
pub(crate) fn plain(
    kind: EventKind,
    payload: Option<InputPayload>,
    mods: KeyModifiers,
) -> InputEvent {
    event(kind, (0.0, 0.0), (0.0, 0.0), payload, mods)
}

/// The button a DOM event names, and its bit in `buttons`.
fn button(number: i16) -> Option<(PointerButton, u16)> {
    match number {
        0 => Some((PointerButton::Left, 1)),
        1 => Some((PointerButton::Middle, 4)),
        2 => Some((PointerButton::Right, 2)),
        3 => Some((PointerButton::Back, 8)),
        4 => Some((PointerButton::Forward, 16)),
        _ => None,
    }
}

/// The mouse is pointer zero everywhere; a finger or a pen has a number of
/// its own while it is down.
fn pointer(event: &PointerEvent) -> PointerId {
    if event.pointer_type() == "mouse" {
        PointerId::MOUSE
    } else {
        PointerId(u64::from(event.pointer_id().unsigned_abs()) + 1)
    }
}

impl Input {
    /// A `pointerdown`, `pointerup` or `pointermove`.
    ///
    /// The browser sends the first two only for the first button pressed and
    /// the last one let go. A second button in between arrives as a move that
    /// names it.
    pub(crate) fn pointer(&mut self, dom: &PointerEvent) -> InputEvent {
        let at = position(dom);
        self.at = at;
        let mods = modifiers(dom);
        let Some((button, bit)) = button(dom.button()) else {
            let mut moved = event(EventKind::PointerMove, at, (0.0, 0.0), None, mods);
            moved.pointer = pointer(dom);
            return moved;
        };
        let pressed = dom.buttons() & bit != 0;
        let (kind, clicks) = if pressed {
            self.pressed_at = at;
            (EventKind::PointerDown, self.clicks.press(now_ms(), at))
        } else {
            (EventKind::PointerUp, self.clicks.count())
        };
        let secondary = (button == PointerButton::Right).then_some(InputPayload::Bool(true));
        let mut press = event(kind, at, (0.0, 0.0), secondary, mods);
        press.button = Some(button);
        press.pointer = pointer(dom);
        press.clicks = clicks;
        press
    }

    /// A `pointercancel`: the system took the gesture for itself, and no
    /// `pointerup` will come. A drag ends where it got to; a press is let go
    /// over nothing, so it is no tap.
    pub(crate) fn cancelled(&mut self, dom: &PointerEvent) -> [InputEvent; 2] {
        let moved = (self.at.0 - self.pressed_at.0).hypot(self.at.1 - self.pressed_at.1);
        let end = if moved > ClickCount::CLICK_SLOP {
            self.at
        } else {
            NOWHERE
        };
        [EventKind::PointerMove, EventKind::PointerUp].map(|kind| {
            let mut gone = event(kind, end, (0.0, 0.0), None, modifiers(dom));
            gone.pointer = pointer(dom);
            gone.button = (kind == EventKind::PointerUp).then_some(PointerButton::Left);
            gone
        })
    }

    /// A `wheel`: the event a mouse wheel and a trackpad both make, and, for
    /// a trackpad, the `scroll` that is its own.
    pub(crate) fn wheel(&mut self, dom: &WheelEvent) -> [Option<InputEvent>; 2] {
        let at = position(dom);
        self.at = at;
        let mods = modifiers(dom);
        // The DOM counts what the page moves by; the engine, like the systems
        // under it, what the content does.
        let ((dx, dy), precise) = match notches(dom) {
            Some(lines) => (lines, false),
            None => ((-px(dom.delta_x()), -px(dom.delta_y())), true),
        };
        let phase = GesturePhase::Changed;
        // A pinch on a trackpad is a wheel with Ctrl held, in every browser.
        if dom.ctrl_key() {
            let step = if precise { 0.01 } else { 0.1 };
            let scale = (1.0 + f64::from(dy) * step).clamp(0.01, 100.0);
            let pinch = InputPayload::Pinch { scale, phase };
            let pinched = event(EventKind::Pinch, at, (0.0, 0.0), Some(pinch), mods);
            return [Some(pinched), None];
        }
        let wheel = InputPayload::Wheel { phase, precise };
        let scrolled = event(EventKind::Wheel, at, (dx, dy), Some(wheel), mods);
        let own = precise.then(|| event(EventKind::Scroll, at, (dx, dy), None, mods));
        [Some(scrolled), own]
    }
}

/// A `pointerleave`: over nothing now, so nothing is hovered.
pub(crate) fn left(dom: &PointerEvent) -> InputEvent {
    let mut moved = event(
        EventKind::PointerMove,
        NOWHERE,
        (0.0, 0.0),
        None,
        modifiers(dom),
    );
    moved.pointer = pointer(dom);
    moved
}

/// How many notches of a wheel `dom` is, right and down negative as the
/// systems have them, or `None` for a trackpad's pixels.
fn notches(dom: &WheelEvent) -> Option<(f32, f32)> {
    let lines = match dom.delta_mode() {
        WheelEvent::DOM_DELTA_LINE => 3.0,
        WheelEvent::DOM_DELTA_PAGE => 3.0 / LINES_IN_A_PAGE,
        _ => {
            // Pixels for both. A trackpad's are three for each of the older
            // reading's; a notch is a whole 120 of it, whatever the pixels.
            let older = dom.unchecked_ref::<Notches>();
            let (across, down) = (older.across()?, older.down()?);
            let whole = |n: f64| n % NOTCH == 0.0;
            let of_pixels = |n: f64, delta: f64| (n + delta * 3.0).abs() < 1.0;
            let trackpad = of_pixels(across, dom.delta_x()) && of_pixels(down, dom.delta_y());
            return (whole(across) && whole(down) && !trackpad)
                .then(|| (px(across / NOTCH), px(down / NOTCH)));
        }
    };
    Some((px(-dom.delta_x() / lines), px(-dom.delta_y() / lines)))
}

impl Input {
    /// [`key_name`], or for a key of a chord the one the chord is written with.
    pub(crate) fn key(
        &mut self,
        dom: &KeyboardEvent,
        pressed: bool,
        mods: KeyModifiers,
    ) -> Option<String> {
        let typed = key_name(dom)?;
        // The browser's number for the key, the same whatever is held.
        let physical = PhysicalKey::Code(dom.key_code());
        let name = self.chord_keys.name(physical, pressed, mods, typed, || {
            unshifted(&dom.code(), &dom.key())
        });
        Some(name)
    }
}

/// What the key at `code` types without Shift, if with it it types `key`, as on
/// a US keyboard. A page is not told what is written on a key of any other.
fn unshifted(code: &str, key: &str) -> Option<char> {
    const KEYS: [(&str, &str, char); 21] = [
        ("Digit1", "!", '1'),
        ("Digit2", "@", '2'),
        ("Digit3", "#", '3'),
        ("Digit4", "$", '4'),
        ("Digit5", "%", '5'),
        ("Digit6", "^", '6'),
        ("Digit7", "&", '7'),
        ("Digit8", "*", '8'),
        ("Digit9", "(", '9'),
        ("Digit0", ")", '0'),
        ("Minus", "_", '-'),
        ("Equal", "+", '='),
        ("BracketLeft", "{", '['),
        ("BracketRight", "}", ']'),
        ("Backslash", "|", '\\'),
        ("Semicolon", ":", ';'),
        ("Quote", "\"", '\''),
        ("Backquote", "~", '`'),
        ("Comma", "<", ','),
        ("Period", ">", '.'),
        ("Slash", "?", '/'),
    ];
    let known = KEYS
        .iter()
        .find(|(at, typed, _)| *at == code && *typed == key);
    known.map(|(_, _, written)| *written)
}

/// The name a program knows the key of `dom` by, or `None` for one it is not
/// told of: a modifier on its own, a dead key, a key an input method took.
///
/// The names are the DOM's to begin with, so this only leaves some out.
fn key_name(dom: &KeyboardEvent) -> Option<String> {
    let key = dom.key();
    let mut chars = key.chars();
    let one = chars.next().is_some() && chars.next().is_none();
    let named = matches!(
        key.as_str(),
        "Backspace"
            | "Delete"
            | "Enter"
            | "Tab"
            | "Escape"
            | "ArrowLeft"
            | "ArrowRight"
            | "ArrowUp"
            | "ArrowDown"
            | "Home"
            | "End"
            | "PageUp"
            | "PageDown"
            | "Insert"
            | "ContextMenu"
    );
    let function = key
        .strip_prefix('F')
        .is_some_and(|n| n.parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)));
    (one || named || function).then_some(key)
}
