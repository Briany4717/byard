//! What a program in a panel and the one around it say to each other, besides
//! the [drawings](super::Writer).
//!
//! A message is its length, in four bytes, and then what it is.

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use super::bytes::{In, Out};
use super::{MAX_BYTES, Refused};
use crate::frame::Rect;
use crate::platform::{
    CursorIcon, EventKind, GesturePhase, InputEvent, InputPayload, KeyModifiers, PhysicalKey,
    PointerButton, PointerId,
};

type Read<T> = Result<T, Refused>;

/// What the program around it says to the one in the panel.
#[derive(Clone, Debug, PartialEq)]
pub enum ToGuest {
    /// Something that happened over it, in its own coordinates.
    Input(InputEvent),
    /// How large it is now, in logical pixels, and how many pixels one has.
    Size(f32, f32, f32),
    /// Whether anybody sees it.
    Shown(bool),
    /// Whether the system is dark, and whether the person asked for less
    /// motion.
    Look {
        /// The system is dark.
        dark: bool,
        /// The person asked for less motion.
        still: bool,
    },
    /// The drawing that it sent was taken: another may follow.
    Taken,
    /// A texture of a view of its was lost: the view, and the key.
    Lost([u64; 2]),
    /// What is on the clipboard, which it asked for.
    Pasted(Option<String>),
}

/// What the program in the panel says to the one around it.
#[derive(Clone, Debug, PartialEq)]
pub enum ToHost {
    /// The first thing it says: the [`VERSION`](super::VERSION) it speaks.
    Hello(u32),
    /// What it draws, which its [`Writer`](super::Writer) wrote.
    Scene(Vec<u8>),
    /// How the pointer looks over it, and where what is typed goes, if it goes
    /// somewhere.
    State {
        /// The pointer.
        cursor: CursorIcon,
        /// The caret, and whether what is typed is a secret.
        typing: Option<(Rect, bool)>,
    },
    /// Its window has this title.
    Title(String),
    /// Put this on the clipboard.
    Copy(String),
    /// Say what is on the clipboard.
    Paste,
}

/// The events that reach a program in a panel, by the number each has in a
/// message.
const KINDS: [EventKind; 18] = [
    EventKind::PointerDown,
    EventKind::PointerUp,
    EventKind::PointerMove,
    EventKind::PointerEnter,
    EventKind::PointerExit,
    EventKind::Scroll,
    EventKind::Wheel,
    EventKind::KeyDown,
    EventKind::KeyUp,
    EventKind::TextInput,
    EventKind::Composition,
    EventKind::CompositionCommit,
    EventKind::CompositionEnd,
    EventKind::WindowFocus,
    EventKind::Pinch,
    EventKind::Rotate,
    EventKind::Swipe,
    EventKind::SmartZoom,
];

const CURSORS: [CursorIcon; 30] = [
    CursorIcon::Default,
    CursorIcon::Pointer,
    CursorIcon::Text,
    CursorIcon::VerticalText,
    CursorIcon::Crosshair,
    CursorIcon::Move,
    CursorIcon::Grab,
    CursorIcon::Grabbing,
    CursorIcon::NotAllowed,
    CursorIcon::Wait,
    CursorIcon::Progress,
    CursorIcon::Help,
    CursorIcon::Copy,
    CursorIcon::Alias,
    CursorIcon::ZoomIn,
    CursorIcon::ZoomOut,
    CursorIcon::ResizeN,
    CursorIcon::ResizeS,
    CursorIcon::ResizeE,
    CursorIcon::ResizeW,
    CursorIcon::ResizeNe,
    CursorIcon::ResizeNw,
    CursorIcon::ResizeSe,
    CursorIcon::ResizeSw,
    CursorIcon::ResizeEw,
    CursorIcon::ResizeNs,
    CursorIcon::ResizeNesw,
    CursorIcon::ResizeNwse,
    CursorIcon::ResizeCol,
    CursorIcon::ResizeRow,
];

const PHASES: [GesturePhase; 5] = [
    GesturePhase::Began,
    GesturePhase::Changed,
    GesturePhase::Ended,
    GesturePhase::Cancelled,
    GesturePhase::Momentum,
];

const BUTTONS: [PointerButton; 5] = [
    PointerButton::Left,
    PointerButton::Right,
    PointerButton::Middle,
    PointerButton::Back,
    PointerButton::Forward,
];

/// Whether an event of this kind is for a program in a panel.
#[must_use]
pub fn carries(kind: EventKind) -> bool {
    KINDS.contains(&kind)
}

/// Writes a message at the end of `to`, its length first.
fn framed(to: &mut Vec<u8>, write: impl FnOnce(&mut Out)) {
    let start = to.len();
    let mut out = Out(std::mem::take(to));
    out.count(0);
    write(&mut out);
    let length = u32::try_from(out.0.len() - start - 4).unwrap_or(u32::MAX);
    out.0[start..start + 4].copy_from_slice(&length.to_le_bytes());
    *to = out.0;
}

/// How long the message that `head` comes before is.
///
/// # Errors
///
/// Nobody writes one that long.
pub fn length(head: [u8; 4]) -> Read<usize> {
    let length = u32::from_le_bytes(head) as usize;
    if length == 0 || length > MAX_BYTES {
        return Err(Refused("a message of a length that none has"));
    }
    Ok(length)
}

fn at<T: PartialEq>(all: &[T], one: &T) -> Option<u8> {
    let at = all.iter().position(|other| other == one)?;
    u8::try_from(at).ok()
}

fn from<T: Copy>(all: &[T], at: u8) -> Read<T> {
    all.get(usize::from(at))
        .copied()
        .ok_or(Refused("an unknown event"))
}

impl ToGuest {
    /// Writes it at the end of `to`. An event that [`carries`] says is not for
    /// a program in a panel writes nothing.
    pub fn write(&self, to: &mut Vec<u8>) {
        if let Self::Input(event) = self
            && !carries(event.kind)
        {
            return;
        }
        framed(to, |out| match self {
            Self::Input(event) => {
                out.u8(1);
                write_event(event, out);
            }
            Self::Size(width, height, scale) => {
                out.u8(2);
                out.pod(&[*width, *height, *scale]);
            }
            Self::Shown(shown) => {
                out.u8(3);
                out.u8(u8::from(*shown));
            }
            Self::Look { dark, still } => {
                out.u8(4);
                out.u8(u8::from(*dark));
                out.u8(u8::from(*still));
            }
            Self::Taken => out.u8(5),
            Self::Lost(texture) => {
                out.u8(6);
                out.pod(texture);
            }
            Self::Pasted(text) => {
                out.u8(7);
                out.u8(u8::from(text.is_some()));
                out.blob(text.as_deref().unwrap_or_default().as_bytes());
            }
        });
    }

    /// Reads one, without its length.
    ///
    /// # Errors
    ///
    /// It is not one.
    pub fn read(message: &[u8]) -> Read<Self> {
        let mut r = In(message);
        let said = match r.u8()? {
            1 => Self::Input(read_event(&mut r)?),
            2 => {
                let [width, height, scale] = r.numbers()?;
                Self::Size(width, height, scale)
            }
            3 => Self::Shown(r.u8()? != 0),
            4 => Self::Look {
                dark: r.u8()? != 0,
                still: r.u8()? != 0,
            },
            5 => Self::Taken,
            6 => Self::Lost(r.pod()?),
            7 => {
                let any = r.u8()? != 0;
                let text = r.text()?;
                Self::Pasted(any.then(|| text.to_owned()))
            }
            _ => return Err(Refused("an unknown message")),
        };
        Ok(said)
    }
}

impl ToHost {
    /// Writes a drawing at the end of `to`, without taking it.
    pub fn write_scene(scene: &[u8], to: &mut Vec<u8>) {
        framed(to, |out| {
            out.u8(2);
            out.0.extend_from_slice(scene);
        });
    }

    /// Whether `said` is what [`write_scene`](Self::write_scene) wrote for
    /// `scene`.
    #[must_use]
    pub fn is_scene(said: &[u8], scene: &[u8]) -> bool {
        said.split_at_checked(5)
            .is_some_and(|(_, rest)| rest == scene)
    }

    /// Writes it at the end of `to`.
    pub fn write(&self, to: &mut Vec<u8>) {
        if let Self::Scene(scene) = self {
            return Self::write_scene(scene, to);
        }
        framed(to, |out| match self {
            Self::Hello(version) => {
                out.u8(1);
                out.pod(version);
            }
            Self::Scene(_) => {}
            Self::State { cursor, typing } => {
                out.u8(3);
                out.u8(at(&CURSORS, cursor).unwrap_or(0));
                out.u8(match typing {
                    None => 0,
                    Some((_, false)) => 1,
                    Some((_, true)) => 2,
                });
                out.rect(typing.map_or(Rect::default(), |(caret, _)| caret));
            }
            Self::Title(title) => {
                out.u8(4);
                out.blob(title.as_bytes());
            }
            Self::Copy(text) => {
                out.u8(5);
                out.blob(text.as_bytes());
            }
            Self::Paste => out.u8(6),
        });
    }

    /// Reads one, without its length.
    ///
    /// # Errors
    ///
    /// It is not one.
    pub fn read(mut message: Vec<u8>) -> Read<Self> {
        if message.first() == Some(&2) {
            // The one that is large keeps its room.
            message.remove(0);
            return Ok(Self::Scene(message));
        }
        let mut r = In(&message);
        let said = match r.u8()? {
            1 => Self::Hello(r.pod()?),
            3 => {
                let cursor = from(&CURSORS, r.u8()?)?;
                let typing = r.u8()?;
                let caret = r.rect()?;
                Self::State {
                    cursor,
                    typing: (typing != 0).then_some((caret, typing == 2)),
                }
            }
            4 => Self::Title(r.text()?.to_owned()),
            5 => Self::Copy(r.text()?.to_owned()),
            6 => Self::Paste,
            _ => return Err(Refused("an unknown message")),
        };
        Ok(said)
    }
}

fn write_event(event: &InputEvent, out: &mut Out) {
    out.u8(at(&KINDS, &event.kind).unwrap_or(u8::MAX));
    out.pod(&[event.pos.0, event.pos.1, event.delta.0, event.delta.1]);
    out.pod(&event.time_ms);
    let mods = event.mods;
    let held = [mods.shift, mods.ctrl, mods.alt, mods.meta, event.repeat];
    out.u8((0..)
        .zip(held)
        .fold(0, |all, (bit, on)| all | u8::from(on) << bit));
    out.pod(&match event.button {
        None => 0_u32,
        Some(PointerButton::Other(code)) => 0x1_0000 | u32::from(code),
        Some(button) => u32::from(at(&BUTTONS, &button).unwrap_or(0)) + 1,
    });
    out.pod(&event.pointer.0);
    out.u8(event.clicks);
    match event.physical {
        PhysicalKey::Unidentified => out.u8(0),
        PhysicalKey::Code(code) => {
            out.u8(1);
            out.pod(&code);
        }
        PhysicalKey::Named(name) => {
            out.u8(2);
            out.blob(name.as_bytes());
        }
    }
    let phase = |phase: &GesturePhase| at(&PHASES, phase).unwrap_or(1);
    match &event.payload {
        Some(InputPayload::Key(text)) => {
            out.u8(1);
            out.blob(text.as_bytes());
        }
        Some(InputPayload::Preedit { text, cursor }) => {
            out.u8(2);
            out.blob(text.as_bytes());
            let (from, to) = cursor.unwrap_or((usize::MAX, usize::MAX));
            out.count(from);
            out.count(to);
        }
        Some(InputPayload::Wheel { phase: p, precise }) => {
            out.u8(3);
            out.u8(phase(p));
            out.u8(u8::from(*precise));
        }
        Some(InputPayload::Bool(on)) => {
            out.u8(4);
            out.u8(u8::from(*on));
        }
        Some(InputPayload::Pinch { scale, phase: p }) => {
            out.u8(5);
            out.pod(scale);
            out.u8(phase(p));
        }
        Some(InputPayload::Rotate { angle, phase: p }) => {
            out.u8(6);
            out.pod(angle);
            out.u8(phase(p));
        }
        Some(InputPayload::SmartZoom { at }) => {
            out.u8(7);
            out.pod(&[at.0, at.1]);
        }
        _ => out.u8(0),
    }
}

fn read_event(r: &mut In<'_>) -> Read<InputEvent> {
    let kind = from(&KINDS, r.u8()?)?;
    let [x, y, dx, dy] = r.numbers()?;
    let time_ms = r.pod()?;
    let held = r.u8()?;
    let on = |bit: u8| held & 1 << bit != 0;
    let button: u32 = r.pod()?;
    let button = match button {
        0 => None,
        1..=5 => BUTTONS.get(button as usize - 1).copied(),
        #[allow(clippy::cast_possible_truncation)]
        code => Some(PointerButton::Other(code as u16)),
    };
    let pointer = PointerId(r.pod()?);
    let clicks = r.u8()?;
    let physical = match r.u8()? {
        0 => PhysicalKey::Unidentified,
        1 => PhysicalKey::Code(r.pod()?),
        _ => named(r.text()?),
    };
    let payload = match r.u8()? {
        0 => None,
        1 => Some(InputPayload::Key(r.text()?.to_owned())),
        2 => {
            let text = r.text()?.to_owned();
            let [from, to]: [u32; 2] = r.pod()?;
            let inside = |at: u32| text.is_char_boundary(at as usize);
            let cursor = (inside(from) && inside(to)).then_some((from as usize, to as usize));
            Some(InputPayload::Preedit { text, cursor })
        }
        3 => Some(InputPayload::Wheel {
            phase: from(&PHASES, r.u8()?)?,
            precise: r.u8()? != 0,
        }),
        4 => Some(InputPayload::Bool(r.u8()? != 0)),
        5 => Some(InputPayload::Pinch {
            scale: r.pod()?,
            phase: from(&PHASES, r.u8()?)?,
        }),
        6 => Some(InputPayload::Rotate {
            angle: r.pod()?,
            phase: from(&PHASES, r.u8()?)?,
        }),
        7 => {
            let [x, y] = r.numbers()?;
            Some(InputPayload::SmartZoom { at: (x, y) })
        }
        _ => return Err(Refused("an unknown event")),
    };
    Ok(InputEvent {
        kind,
        pos: (x, y),
        delta: (dx, dy),
        payload,
        time_ms,
        mods: KeyModifiers {
            shift: on(0),
            ctrl: on(1),
            alt: on(2),
            meta: on(3),
        },
        button,
        pointer,
        clicks,
        physical,
        repeat: on(4),
        ..InputEvent::default()
    })
}

/// The key called `name`. A name lives as long as the program, and there are
/// as many as keys on a keyboard.
fn named(name: &str) -> PhysicalKey {
    const MOST: usize = 512;
    static NAMES: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    let names = names.get_or_insert_default();
    if let Some(known) = names.get(name) {
        return PhysicalKey::Named(known);
    }
    if names.len() == MOST || name.len() > 32 {
        return PhysicalKey::Unidentified;
    }
    let kept: &'static str = Box::leak(name.into());
    names.insert(kept);
    PhysicalKey::Named(kept)
}
