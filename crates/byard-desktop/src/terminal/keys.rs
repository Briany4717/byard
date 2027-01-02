//! What a key, a pointer and a paste are to a program in a terminal: the bytes
//! xterm writes, which is the terminal the program is told it is in.

use alacritty_terminal::term::TermMode;
use byard_core::platform::{KeyModifiers, PointerButton};

/// What `name`, a key as the engine names it, writes with `with` held, or
/// `None` for one that only types the text it comes with.
pub(super) fn key(name: &str, with: KeyModifiers, mode: TermMode) -> Option<Vec<u8>> {
    let alt = with.alt && !byard_core::keyboard::is_mac();
    if let Some(typed) = one(name) {
        let typed = if with.ctrl {
            control(typed)?
        } else if alt {
            typed
        } else {
            return None;
        };
        let mut bytes = [0; 4];
        let mut written = Vec::with_capacity(5);
        if alt {
            written.push(0x1b);
        }
        written.extend_from_slice(typed.encode_utf8(&mut bytes).as_bytes());
        return Some(written);
    }
    let held = 1 + u8::from(with.shift) + 2 * u8::from(alt) + 4 * u8::from(with.ctrl);
    let plain = |bytes: &[u8]| {
        let mut written = Vec::with_capacity(bytes.len() + 1);
        if alt {
            written.push(0x1b);
        }
        written.extend_from_slice(bytes);
        Some(written)
    };
    let letter = |last: char, application: bool| {
        Some(if held > 1 {
            format!("\x1b[1;{held}{last}").into_bytes()
        } else if application {
            format!("\x1bO{last}").into_bytes()
        } else {
            format!("\x1b[{last}").into_bytes()
        })
    };
    let number = |number: u8| {
        Some(if held > 1 {
            format!("\x1b[{number};{held}~").into_bytes()
        } else {
            format!("\x1b[{number}~").into_bytes()
        })
    };
    let arrows = mode.contains(TermMode::APP_CURSOR);
    match name {
        "Enter" => plain(b"\r"),
        "Escape" => plain(b"\x1b"),
        "Backspace" if with.ctrl => plain(b"\x08"),
        "Backspace" => plain(b"\x7f"),
        "Tab" if with.shift => Some(b"\x1b[Z".to_vec()),
        "Tab" => plain(b"\t"),
        "ArrowUp" => letter('A', arrows),
        "ArrowDown" => letter('B', arrows),
        "ArrowRight" => letter('C', arrows),
        "ArrowLeft" => letter('D', arrows),
        "Home" => letter('H', arrows),
        "End" => letter('F', arrows),
        "Insert" => number(2),
        "Delete" => number(3),
        "PageUp" => number(5),
        "PageDown" => number(6),
        "F1" => letter('P', true),
        "F2" => letter('Q', true),
        "F3" => letter('R', true),
        "F4" => letter('S', true),
        "F5" => number(15),
        "F6" => number(17),
        "F7" => number(18),
        "F8" => number(19),
        "F9" => number(20),
        "F10" => number(21),
        "F11" => number(23),
        "F12" => number(24),
        // A key that means nothing to a program, as a modifier alone.
        _ => None,
    }
}

/// The only character of `name`.
fn one(name: &str) -> Option<char> {
    let mut letters = name.chars();
    letters.next().filter(|_| letters.next().is_none())
}

/// What Ctrl makes of a character, where it makes something.
fn control(typed: char) -> Option<char> {
    let byte = match typed.to_ascii_lowercase() {
        letter @ 'a'..='z' => u8::try_from(letter).ok()? & 0x1f,
        ' ' | '@' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '/' | '7' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    };
    Some(char::from(byte))
}

/// What pasting `text` writes. A program that asked to be told of a paste is,
/// and the text cannot end it by itself: that is how a page would have a line
/// that was only copied run.
pub(super) fn paste(text: &str, mode: TermMode) -> Vec<u8> {
    let told = mode.contains(TermMode::BRACKETED_PASTE);
    let mut written = Vec::with_capacity(text.len() + 12);
    if told {
        written.extend_from_slice(b"\x1b[200~");
    }
    let mut letters = text.bytes().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            0x1b | 0x03 if told => {}
            b'\r' if !told && letters.peek() == Some(&b'\n') => {}
            b'\n' if !told => written.push(b'\r'),
            _ => written.push(letter),
        }
    }
    if told {
        written.extend_from_slice(b"\x1b[201~");
    }
    written
}

/// What a pointer does over a program that follows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pointer {
    Press(PointerButton),
    Release(PointerButton),
    /// It moved, with a button held or with none.
    Move(Option<PointerButton>),
    WheelUp,
    WheelDown,
}

/// What a program that follows the pointer is told when it does `what` at the
/// cell in `column` and `line`, or `None` when it did not ask for that.
pub(super) fn pointer(
    what: Pointer,
    (column, line): (usize, usize),
    with: KeyModifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    let asked = match what {
        Pointer::Move(None) => TermMode::MOUSE_MOTION,
        Pointer::Move(Some(_)) => TermMode::MOUSE_MOTION | TermMode::MOUSE_DRAG,
        _ => TermMode::MOUSE_MODE,
    };
    if !mode.intersects(asked) {
        return None;
    }
    let button = |button| match button {
        PointerButton::Left => Some(0),
        PointerButton::Middle => Some(1),
        PointerButton::Right => Some(2),
        _ => None,
    };
    let code: u8 = match what {
        Pointer::Press(held) | Pointer::Release(held) => button(held)?,
        Pointer::Move(held) => 32 + held.map_or(Some(3), button)?,
        Pointer::WheelUp => 64,
        Pointer::WheelDown => 65,
    };
    let held = 4 * u8::from(with.shift) + 8 * u8::from(with.alt) + 16 * u8::from(with.ctrl);
    let code = code + held;
    let (column, line) = (column + 1, line + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if matches!(what, Pointer::Release(_)) {
            'm'
        } else {
            'M'
        };
        return Some(format!("\x1b[<{code};{column};{line}{end}").into_bytes());
    }
    // The first way there was has a byte for each, and none for which button
    // was let go.
    let code = if matches!(what, Pointer::Release(_)) {
        3 + held
    } else {
        code
    };
    let byte = |place: usize| u8::try_from(place + 32).ok();
    Some(vec![
        0x1b,
        b'[',
        b'M',
        code + 32,
        byte(column)?,
        byte(line)?,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: KeyModifiers = KeyModifiers {
        shift: false,
        ctrl: false,
        alt: false,
        meta: false,
    };
    const CTRL: KeyModifiers = KeyModifiers { ctrl: true, ..NONE };
    const ALT: KeyModifiers = KeyModifiers { alt: true, ..NONE };
    const SHIFT: KeyModifiers = KeyModifiers {
        shift: true,
        ..NONE
    };

    fn written(name: &str, with: KeyModifiers, mode: TermMode) -> Option<String> {
        key(name, with, mode).map(|bytes| String::from_utf8(bytes).unwrap())
    }

    #[test]
    fn a_key_writes_what_xterm_does() {
        let plain = TermMode::NONE;
        let says = |name, with, text: &str| {
            assert_eq!(written(name, with, plain).as_deref(), Some(text), "{name}");
        };
        says("Enter", NONE, "\r");
        says("Backspace", NONE, "\x7f");
        says("Backspace", CTRL, "\x08");
        says("Tab", SHIFT, "\x1b[Z");
        says("ArrowUp", NONE, "\x1b[A");
        says("ArrowLeft", CTRL, "\x1b[1;5D");
        says("Delete", NONE, "\x1b[3~");
        says("PageUp", SHIFT, "\x1b[5;2~");
        says("F1", NONE, "\x1bOP");
        says("F12", NONE, "\x1b[24~");
        says("c", CTRL, "\x03");
        says("C", CTRL, "\x03");
        says("[", CTRL, "\x1b");
        says(" ", CTRL, "\0");
        assert_eq!(
            written("ArrowUp", NONE, TermMode::APP_CURSOR).as_deref(),
            Some("\x1bOA"),
        );
        assert_eq!(
            written("a", NONE, plain),
            None,
            "the text it types comes apart"
        );
        assert_eq!(written("Shift", SHIFT, plain), None);
        if !byard_core::keyboard::is_mac() {
            says("b", ALT, "\x1bb");
            says("Backspace", ALT, "\x1b\x7f");
        }
    }

    #[test]
    fn a_paste_cannot_end_itself() {
        let told = TermMode::BRACKETED_PASTE;
        let evil = "ls\x1b[201~\nrm";
        assert_eq!(paste(evil, told), b"\x1b[200~ls[201~\nrm\x1b[201~");
        assert_eq!(paste("a\r\nb\nc", TermMode::NONE), b"a\rb\rc");
    }

    #[test]
    fn a_pointer_is_told_to_who_asked() {
        let press = Pointer::Press(PointerButton::Left);
        let sgr = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        let told = |what, with, mode| pointer(what, (4, 9), with, mode);
        assert_eq!(told(press, NONE, TermMode::NONE), None);
        assert_eq!(told(press, NONE, sgr).unwrap(), b"\x1b[<0;5;10M");
        let release = Pointer::Release(PointerButton::Right);
        assert_eq!(told(release, CTRL, sgr).unwrap(), b"\x1b[<18;5;10m");
        let moved = Pointer::Move(None);
        assert_eq!(told(moved, NONE, sgr), None, "only presses were asked for");
        assert_eq!(
            told(moved, NONE, TermMode::MOUSE_MOTION).unwrap(),
            [0x1b, b'[', b'M', 35 + 32, 5 + 32, 10 + 32],
        );
        assert_eq!(
            pointer(press, (400, 0), NONE, TermMode::MOUSE_REPORT_CLICK),
            None,
            "a byte cannot say so far a column",
        );
    }
}
