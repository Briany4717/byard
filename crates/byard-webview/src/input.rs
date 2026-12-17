//! Byard's input events as a web page takes them (RFC-0075 §4).
//!
//! Byard routes the events that land on the page, in the page's own logical
//! pixels, and the keys it has while focused. This turns each into the
//! values a `WPEEvent` is made of: what kind it is, where, which button or
//! key, and the modifiers held. It knows nothing of WPE's types, so it is
//! tested without WPE installed.

use byard_core::platform::{EventKind, InputEvent, InputPayload, KeyModifiers, PointerButton};

/// `WPE_MODIFIER_KEYBOARD_CONTROL` and the rest of `WPEModifiers`.
pub(crate) mod modifier {
    pub const CONTROL: u32 = 1 << 0;
    pub const SHIFT: u32 = 1 << 1;
    pub const ALT: u32 = 1 << 2;
    pub const META: u32 = 1 << 3;
    pub const BUTTON1: u32 = 1 << 8;
    pub const BUTTON2: u32 = 1 << 9;
    pub const BUTTON3: u32 = 1 << 10;
}

/// One event for the page, in WPE's terms.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum PageInput {
    /// A contact with a stable sequence for the duration of this touch.
    Touch {
        phase: u32,
        sequence: u32,
        x: f64,
        y: f64,
        modifiers: u32,
        time: u32,
    },
    /// A pointer button went down or up: `WPE_EVENT_POINTER_DOWN` or `_UP`.
    Button {
        press: bool,
        x: f64,
        y: f64,
        /// `WPE_BUTTON_PRIMARY` (1), `_MIDDLE` (2) or `_SECONDARY` (3).
        button: u32,
        clicks: u32,
        modifiers: u32,
        time: u32,
    },
    /// The pointer moved: `WPE_EVENT_POINTER_MOVE`.
    Move {
        x: f64,
        y: f64,
        modifiers: u32,
        time: u32,
    },
    /// A wheel turned or a touchpad scrolled: `WPE_EVENT_SCROLL`. A wheel
    /// gives lines and a touchpad pixels, which is what `precise` says.
    Scroll {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        precise: bool,
        modifiers: u32,
        time: u32,
    },
    /// A key went down or up: `WPE_EVENT_KEYBOARD_KEY_DOWN` or `_UP`.
    Key {
        press: bool,
        /// The X keysym, from which the page also makes the text typed.
        keyval: u32,
        modifiers: u32,
        time: u32,
    },
}

/// The pointer buttons held on one page, which a move does not say but WPE
/// wants with every event: a drag is a move with a button held.
#[derive(Debug, Default)]
pub(crate) struct Pointer {
    held: u32,
    contacts: Vec<Option<byard_core::platform::PointerId>>,
}

impl Pointer {
    /// The page's event for `event`, or `None` for one a page has no use for.
    pub(crate) fn page_input(&mut self, event: &InputEvent) -> Option<PageInput> {
        if event.pointer != byard_core::platform::PointerId::MOUSE
            && matches!(
                event.kind,
                EventKind::PointerDown | EventKind::PointerUp | EventKind::PointerMove
            )
        {
            let id = Some(event.pointer);
            let active = self.contacts.iter().position(|&p| p == id);
            let (slot, phase) = match event.kind {
                EventKind::PointerDown => {
                    let slot = active
                        .or_else(|| self.contacts.iter().position(Option::is_none))
                        .unwrap_or_else(|| {
                            self.contacts.push(None);
                            self.contacts.len() - 1
                        });
                    self.contacts[slot] = id;
                    (slot, 9) // WPE_EVENT_TOUCH_DOWN
                }
                EventKind::PointerUp => {
                    let slot = active?;
                    self.contacts[slot] = None;
                    (slot, 10) // WPE_EVENT_TOUCH_UP
                }
                _ => (active?, 11), // WPE_EVENT_TOUCH_MOVE
            };
            return Some(PageInput::Touch {
                phase,
                sequence: u32::try_from(slot + 1).ok()?,
                x: event.pos.0.into(),
                y: event.pos.1.into(),
                modifiers: keyboard(event.mods),
                time: wpe_time(event.time_ms),
            });
        }
        let button = event.button.map_or(modifier::BUTTON1, held_button);
        match event.kind {
            EventKind::PointerDown => self.held |= button,
            EventKind::PointerUp => self.held &= !button,
            _ => {}
        }
        PageInput::from_event(event, self.held)
    }
}

impl PageInput {
    /// The page's event for `event`, with `held` the buttons held once it has
    /// happened, as WPE's own platforms report them: a press holds its
    /// button, and a release no longer does.
    fn from_event(event: &InputEvent, held: u32) -> Option<Self> {
        let (x, y) = (f64::from(event.pos.0), f64::from(event.pos.1));
        let time = wpe_time(event.time_ms);
        let keys = keyboard(event.mods);
        Some(match event.kind {
            EventKind::PointerDown | EventKind::PointerUp => Self::Button {
                press: event.kind == EventKind::PointerDown,
                x,
                y,
                button: event.button.map_or(1, wpe_button),
                // A release counts no presses, as WPE's own platforms say.
                clicks: if event.kind == EventKind::PointerDown {
                    u32::from(event.clicks.max(1))
                } else {
                    0
                },
                modifiers: keys | held,
                time,
            },
            EventKind::PointerMove => Self::Move {
                x,
                y,
                modifiers: keys | held,
                time,
            },
            // Byard's and WPE's deltas agree: positive is a wheel turned
            // forward, toward the top of the page. A wheel gives lines unless
            // it says it is precise; a touchpad gives pixels.
            EventKind::Wheel | EventKind::Scroll => Self::Scroll {
                x,
                y,
                dx: f64::from(event.delta.0),
                dy: f64::from(event.delta.1),
                precise: event.kind == EventKind::Scroll
                    || matches!(
                        event.payload,
                        Some(InputPayload::Wheel { precise: true, .. })
                    ),
                modifiers: keys,
                time,
            },
            EventKind::KeyDown | EventKind::KeyUp => {
                let Some(InputPayload::Key(name)) = event.payload.as_ref() else {
                    return None;
                };
                Self::Key {
                    press: event.kind == EventKind::KeyDown,
                    keyval: keysym(name)?,
                    modifiers: keys,
                    time,
                }
            }
            _ => return None,
        })
    }
}

/// WPE's event time: milliseconds, wrapping as a `guint32` does.
fn wpe_time(ms: u64) -> u32 {
    u32::try_from(ms % (u64::from(u32::MAX) + 1)).unwrap_or(0)
}

fn keyboard(mods: KeyModifiers) -> u32 {
    let mut out = 0;
    if mods.ctrl {
        out |= modifier::CONTROL;
    }
    if mods.shift {
        out |= modifier::SHIFT;
    }
    if mods.alt {
        out |= modifier::ALT;
    }
    if mods.meta {
        out |= modifier::META;
    }
    out
}

fn wpe_button(button: PointerButton) -> u32 {
    match button {
        PointerButton::Middle => 2,
        PointerButton::Right => 3,
        _ => 1,
    }
}

fn held_button(button: PointerButton) -> u32 {
    match button {
        PointerButton::Middle => modifier::BUTTON2,
        PointerButton::Right => modifier::BUTTON3,
        _ => modifier::BUTTON1,
    }
}

/// The X keysym for a key as Byard names it: a character, or a named key.
fn keysym(name: &str) -> Option<u32> {
    let named = match name {
        "Backspace" => 0xff08,
        "Tab" => 0xff09,
        "Enter" => 0xff0d,
        "Escape" => 0xff1b,
        "Delete" => 0xffff,
        "Home" => 0xff50,
        "ArrowLeft" => 0xff51,
        "ArrowUp" => 0xff52,
        "ArrowRight" => 0xff53,
        "ArrowDown" => 0xff54,
        "PageUp" => 0xff55,
        "PageDown" => 0xff56,
        "End" => 0xff57,
        "Insert" => 0xff63,
        "ContextMenu" => 0xff67,
        _ => 0,
    };
    if named != 0 {
        return Some(named);
    }
    if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<u32>().ok())
        && (1..=35).contains(&n)
    {
        return Some(0xffbe + n - 1);
    }
    let mut chars = name.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let code = u32::from(c);
    // Latin-1 keysyms are the code point; every other character is its code
    // point with the Unicode keysym bit.
    Some(
        if (0x20..=0x7e).contains(&code) || (0xa0..=0xff).contains(&code) {
            code
        } else {
            0x0100_0000 | code
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_core::SurfaceId;

    fn event(kind: EventKind, pos: (f32, f32)) -> InputEvent {
        InputEvent::new(
            SurfaceId::MAIN,
            kind,
            pos,
            (0.0, 0.0),
            None,
            1234,
            KeyModifiers::default(),
        )
    }

    fn key(kind: EventKind, name: &str, mods: KeyModifiers) -> InputEvent {
        let mut ev = event(kind, (0.0, 0.0));
        ev.payload = Some(InputPayload::Key(name.into()));
        ev.mods = mods;
        ev
    }

    #[test]
    fn a_finger_does_not_hold_the_mouse_button() {
        let mut pointer = Pointer::default();
        let mut down = event(EventKind::PointerDown, (8.25, 19.5));
        down.pointer = byard_core::platform::PointerId(1);
        assert!(!matches!(
            pointer.page_input(&down),
            Some(PageInput::Button { .. })
        ));
        assert_eq!(pointer.held, 0);
        down.kind = EventKind::PointerMove;
        assert_eq!(
            pointer.page_input(&down),
            Some(PageInput::Touch {
                phase: 11,
                sequence: 1,
                x: 8.25,
                y: 19.5,
                modifiers: 0,
                time: 1234
            })
        );
        down.kind = EventKind::PointerUp;
        assert!(matches!(
            pointer.page_input(&down),
            Some(PageInput::Touch {
                phase: 10,
                sequence: 1,
                ..
            })
        ));
        assert_eq!(pointer.page_input(&down), None);
    }

    #[test]
    fn a_click_is_a_primary_button_at_the_same_page_position() {
        let mut down = event(EventKind::PointerDown, (12.5, 40.0));
        down.button = Some(PointerButton::Left);
        down.clicks = 2;
        assert_eq!(
            Pointer::default().page_input(&down),
            Some(PageInput::Button {
                press: true,
                x: 12.5,
                y: 40.0,
                button: 1,
                clicks: 2,
                modifiers: modifier::BUTTON1,
                time: 1234,
            })
        );
        let mut up = event(EventKind::PointerUp, (12.5, 40.0));
        up.button = Some(PointerButton::Right);
        assert!(matches!(
            Pointer::default().page_input(&up),
            Some(PageInput::Button {
                press: false,
                button: 3,
                modifiers: 0,
                ..
            })
        ));
    }

    #[test]
    fn a_move_after_a_press_says_the_button_is_held_until_the_release() {
        let mut pointer = Pointer::default();
        let mut down = event(EventKind::PointerDown, (1.0, 1.0));
        down.button = Some(PointerButton::Left);
        assert!(pointer.page_input(&down).is_some());
        // Byard's move does not say which button is held.
        let mut moved = event(EventKind::PointerMove, (3.0, 4.0));
        moved.mods.shift = true;
        assert_eq!(
            pointer.page_input(&moved),
            Some(PageInput::Move {
                x: 3.0,
                y: 4.0,
                modifiers: modifier::BUTTON1 | modifier::SHIFT,
                time: 1234,
            })
        );
        let mut up = event(EventKind::PointerUp, (3.0, 4.0));
        up.button = Some(PointerButton::Left);
        assert!(matches!(
            pointer.page_input(&up),
            Some(PageInput::Button {
                press: false,
                clicks: 0,
                modifiers: 0,
                ..
            })
        ));
        assert!(matches!(
            pointer.page_input(&event(EventKind::PointerMove, (5.0, 5.0))),
            Some(PageInput::Move { modifiers: 0, .. })
        ));
    }

    #[test]
    fn a_precise_wheel_is_pixels() {
        let mut wheel = event(EventKind::Wheel, (0.0, 0.0));
        wheel.delta = (0.0, -12.0);
        wheel.payload = Some(InputPayload::Wheel {
            phase: byard_core::platform::GesturePhase::Changed,
            precise: true,
        });
        assert!(matches!(
            Pointer::default().page_input(&wheel),
            Some(PageInput::Scroll { precise: true, .. })
        ));
    }

    #[test]
    fn a_wheel_is_lines_and_a_touchpad_is_pixels_in_the_same_direction() {
        // Turned toward the user: down the page, for both.
        let mut wheel = event(EventKind::Wheel, (5.0, 6.0));
        wheel.delta = (0.0, -1.0);
        assert_eq!(
            Pointer::default().page_input(&wheel),
            Some(PageInput::Scroll {
                x: 5.0,
                y: 6.0,
                dx: 0.0,
                dy: -1.0,
                precise: false,
                modifiers: 0,
                time: 1234,
            })
        );
        let mut pad = event(EventKind::Scroll, (5.0, 6.0));
        pad.delta = (2.0, 30.0);
        assert_eq!(
            Pointer::default().page_input(&pad),
            Some(PageInput::Scroll {
                x: 5.0,
                y: 6.0,
                dx: 2.0,
                dy: 30.0,
                precise: true,
                modifiers: 0,
                time: 1234,
            })
        );
    }

    #[test]
    fn keys_become_keysyms_the_page_types_from() {
        let none = KeyModifiers::default();
        let sym = |name: &str| match Pointer::default().page_input(&key(
            EventKind::KeyDown,
            name,
            none,
        )) {
            Some(PageInput::Key { keyval, .. }) => Some(keyval),
            _ => None,
        };
        assert_eq!(sym("a"), Some(0x61));
        assert_eq!(sym("A"), Some(0x41));
        assert_eq!(sym(" "), Some(0x20));
        assert_eq!(sym("é"), Some(0xe9));
        assert_eq!(sym("ж"), Some(0x0100_0436));
        assert_eq!(sym("Enter"), Some(0xff0d));
        assert_eq!(sym("ArrowLeft"), Some(0xff51));
        assert_eq!(sym("F5"), Some(0xffc2));
        assert_eq!(sym("Unidentified"), None);
    }

    #[test]
    fn a_chord_keeps_its_modifiers() {
        let ctrl = KeyModifiers {
            ctrl: true,
            ..KeyModifiers::default()
        };
        assert_eq!(
            Pointer::default().page_input(&key(EventKind::KeyUp, "c", ctrl)),
            Some(PageInput::Key {
                press: false,
                keyval: 0x63,
                modifiers: modifier::CONTROL,
                time: 1234,
            })
        );
    }
}
