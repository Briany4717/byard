//! What a person does, in the numbers of Linux and of Wayland.

use byard::render::{CursorIcon as Cursor, KeyModifiers, PointerButton};
use smithay::input::pointer::CursorIcon;

/// The places on the board of the keys that hold a modifier, the left one first.
pub(crate) const SHIFT: [u32; 2] = [42, 54];
pub(crate) const CTRL: [u32; 2] = [29, 97];
pub(crate) const ALT: [u32; 2] = [56, 100];
pub(crate) const META: [u32; 2] = [125, 126];

/// What xkb adds to the number Linux gives a key.
pub(crate) const XKB_FIRST: u32 = 8;

/// The number Linux gives a button.
pub(crate) fn button_code(button: PointerButton) -> u32 {
    match button {
        PointerButton::Left => 0x110,
        PointerButton::Right => 0x111,
        PointerButton::Middle => 0x112,
        PointerButton::Back => 0x113,
        PointerButton::Forward => 0x114,
        PointerButton::Other(code) => u32::from(code),
    }
}

/// The keys to let go of before another, for a program to have the modifiers a
/// person has: those held here that `mods` says are up. A key let go of in
/// another window, or while a field of the app had the keyboard, is never heard.
///
/// The right Alt is not one of them. On most boards it is `AltGr`, which writes a
/// third sign on each key and which `mods` has no word for.
pub(crate) fn stale(held: impl Iterator<Item = u32>, mods: KeyModifiers) -> Vec<u32> {
    held.filter(|code| {
        (SHIFT.contains(code) && !mods.shift)
            || (CTRL.contains(code) && !mods.ctrl)
            || (*code == ALT[0] && !mods.alt)
            || (META.contains(code) && !mods.meta)
    })
    .collect()
}

/// Whether the key holds a modifier.
pub(crate) fn is_modifier(code: u32) -> bool {
    [SHIFT, CTRL, ALT, META]
        .iter()
        .any(|pair| pair.contains(&code))
}

/// The cursor of Byard that is the nearest to one of Wayland.
pub(crate) fn cursor(icon: CursorIcon) -> Cursor {
    match icon {
        CursorIcon::Pointer => Cursor::Pointer,
        CursorIcon::Text => Cursor::Text,
        CursorIcon::VerticalText => Cursor::VerticalText,
        CursorIcon::Crosshair | CursorIcon::Cell => Cursor::Crosshair,
        CursorIcon::Move | CursorIcon::AllScroll => Cursor::Move,
        CursorIcon::Grab => Cursor::Grab,
        CursorIcon::Grabbing => Cursor::Grabbing,
        CursorIcon::NotAllowed | CursorIcon::NoDrop => Cursor::NotAllowed,
        CursorIcon::Wait => Cursor::Wait,
        CursorIcon::Progress => Cursor::Progress,
        CursorIcon::Help => Cursor::Help,
        CursorIcon::Copy => Cursor::Copy,
        CursorIcon::Alias => Cursor::Alias,
        CursorIcon::ZoomIn => Cursor::ZoomIn,
        CursorIcon::ZoomOut => Cursor::ZoomOut,
        CursorIcon::NResize => Cursor::ResizeN,
        CursorIcon::SResize => Cursor::ResizeS,
        CursorIcon::EResize => Cursor::ResizeE,
        CursorIcon::WResize => Cursor::ResizeW,
        CursorIcon::NeResize => Cursor::ResizeNe,
        CursorIcon::NwResize => Cursor::ResizeNw,
        CursorIcon::SeResize => Cursor::ResizeSe,
        CursorIcon::SwResize => Cursor::ResizeSw,
        CursorIcon::EwResize => Cursor::ResizeEw,
        CursorIcon::NsResize => Cursor::ResizeNs,
        CursorIcon::NeswResize => Cursor::ResizeNesw,
        CursorIcon::NwseResize => Cursor::ResizeNwse,
        CursorIcon::ColResize => Cursor::ResizeCol,
        CursorIcon::RowResize => Cursor::ResizeRow,
        _ => Cursor::Default,
    }
}

#[cfg(test)]
mod tests {
    use super::{button_code, cursor, stale};
    use byard::render::{CursorIcon as Cursor, KeyModifiers, PointerButton};
    use smithay::input::pointer::CursorIcon;

    #[test]
    fn a_modifier_let_go_elsewhere_is_let_go_here() {
        let none = KeyModifiers::default();
        let shift = KeyModifiers {
            shift: true,
            ..none
        };
        let held = [42, 30, 29, 100];
        assert_eq!(stale(held.into_iter(), none), [42, 29]);
        assert_eq!(stale(held.into_iter(), shift), [29]);
        assert_eq!(
            stale([100].into_iter(), none),
            [0; 0],
            "AltGr has no word in the modifiers"
        );
    }

    #[test]
    fn buttons_and_cursors_keep_their_names() {
        assert_eq!(button_code(PointerButton::Left), 272);
        assert_eq!(button_code(PointerButton::Other(300)), 300);
        assert_eq!(cursor(CursorIcon::NwseResize), Cursor::ResizeNwse);
        assert_eq!(cursor(CursorIcon::ContextMenu), Cursor::Default);
    }
}
