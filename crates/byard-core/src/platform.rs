//! # Platform abstraction
//!
//! Defines [`PlatformHost`], the only point of contact between the engine
//! core and a concrete windowing backend (`winit`, a future mobile host,
//! the headless *Coreolis* embedding, etc.), per RFC-0001 §6.
//!
//! `byard-core` has zero direct references to `winit`, Wayland, Win32, or
//! any other OS primitive. This module does not either: [`WindowSize`] is
//! expressed in plain `u32`/`f64`, and the only non-`std` types in the trait
//! signature ([`wgpu::Instance`], [`wgpu::Surface`]) are already a dependency
//! of `byard-core` for rendering, not for windowing. A concrete host (e.g.
//! `byard-platform`'s `WinitHost`) owns the actual window and event loop,
//! and calls into a [`PlatformHost`] implementation in response to OS events:
//!
//! ```text
//!   Host (WinitHost / etc.)                     Application code
//!   ──────────────────────                      ──────────────────────────────
//!   window + surface created  ──────────────►   PlatformHost::on_resume
//!   resize / DPI change       ──────────────►   PlatformHost::on_resize
//!   RedrawRequested            ──────────────►   PlatformHost::on_redraw
//!   mouse button press/release ──────────────►   PlatformHost::on_pointer_input
//!   close button / Cmd+Q       ──────────────►   PlatformHost::on_close_requested
//! ```
//!
//! The application implements [`PlatformHost`] once and it works unchanged
//! against any host. The host crate is the only place `winit` (or whatever
//! the next backend is) appears in the dependency tree.

use crate::ByardError;

/// Physical window dimensions plus the OS DPI scale factor.
///
/// This is the minimal data every [`PlatformHost`] callback needs about the
/// window, expressed without depending on any windowing crate's types.
/// `width`/`height` are in **physical pixels** (e.g. winit's
/// `window.inner_size()`); `scale_factor` is the OS-reported DPI scale (e.g.
/// winit's `window.scale_factor()`), see [`crate::engine`]'s module docs for
/// why the engine needs both.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowSize {
    /// Surface width in physical pixels.
    pub width: u32,
    /// Surface height in physical pixels.
    pub height: u32,
    /// OS DPI scale factor (`1.0` on non-`HiDPI`, `2.0` on Retina, etc.).
    pub scale_factor: f64,
    /// The display's refresh rate in millihertz, when the host knows it.
    ///
    /// This is the frame budget (RFC-0030 §Q3, §V2). It is adaptive rather
    /// than a fixed 16.7 ms on purpose: the budget answers "will this app drop
    /// frames on *this* machine", and on a 120 Hz panel that threshold is
    /// 8.3 ms. A tool that drew its bars against 16.7 ms there would report a
    /// comfortable frame for one that visibly stutters, lying on exactly the
    /// hardware where the frame budget matters most.
    ///
    /// `None` when the platform cannot report it, in which case the consumer
    /// falls back to 60 Hz and says so.
    pub refresh_rate_mhz: Option<u32>,
}

/// Keyboard modifier state accompanying a key or pointer event.
///
/// Carried on every [`InputEvent`] (RFC-0041 §2) so a text field can tell a
/// plain Left from Shift+Left or Ctrl+Left, and also offered to the host by
/// itself through [`PlatformHost::on_chord`], before the router sees the
/// event, so the dev runner can claim its `Mod+Shift` chords (RFC-0030 §Q1).
///
/// The `key_down` payload a `byld` handler sees is still the key name alone:
/// modifiers reach the engine's own widgets, not the language, which is the
/// reason RFC-0030 kept them off the event and still holds.
// Four `bool`s is the shape of the thing being modelled, a keyboard has four
// modifier keys and they are independent. A bitflags type would satisfy the
// lint and make every call site less readable than `mods.shift`.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct KeyModifiers {
    /// Shift.
    pub shift: bool,
    /// Control.
    pub ctrl: bool,
    /// Alt / Option.
    pub alt: bool,
    /// Command / Super / Windows.
    pub meta: bool,
}

impl KeyModifiers {
    /// Whether the platform's "Mod" key is held: `Cmd` on macOS, `Ctrl`
    /// everywhere else.
    ///
    /// A chord rather than a bare function key because bare F-keys are
    /// unusable as a default, macOS maps them to media controls unless the
    /// user flipped a preference, several are claimed by Linux window
    /// managers, and, critically, a bare key *can* collide with text entry in
    /// the app under test while a `Mod+Shift` chord cannot (§Q1).
    #[must_use]
    pub fn mod_held(self) -> bool {
        if crate::keyboard::is_mac() {
            self.meta
        } else {
            self.ctrl
        }
    }

    /// The platform's shortcut key alone: `Cmd` on macOS, `Ctrl` elsewhere.
    ///
    /// What a menu command is carried with when it is handed to a focused
    /// field as the editing key it means (RFC-0071 §3).
    #[must_use]
    pub fn default_shortcut() -> Self {
        Self {
            shift: false,
            ctrl: !crate::keyboard::is_mac(),
            alt: false,
            meta: crate::keyboard::is_mac(),
        }
    }

    /// Whether the modifier that moves the caret by a word is held: `Option`
    /// on macOS, `Ctrl` everywhere else (RFC-0041 §Q5).
    ///
    /// Not the same key as [`mod_held`](Self::mod_held) on macOS, where `Cmd`
    /// is the shortcut key and `Option` is the word key.
    #[must_use]
    pub fn word_held(self) -> bool {
        if crate::keyboard::is_mac() {
            self.alt
        } else {
            self.ctrl
        }
    }

    /// Reads a key chord as a person writes it on a command line: modifiers
    /// then a key, joined by `+`, like `shift+Left` or `mod+a`, and returns the
    /// modifiers and the key's name as a platform reports it (`ArrowLeft`).
    ///
    /// The modifiers are `shift`, `ctrl`, `alt` (or `option`), `meta` (or
    /// `cmd`, `super`) and `mod`, the platform's shortcut key (RFC-0041 §Q5).
    /// The key is a single character, or one of `Left`, `Right`, `Up`, `Down`,
    /// `Home`, `End`, `PageUp`, `PageDown`, `Insert`, `Backspace`, `Delete`,
    /// `Enter`, `Tab`, `Escape` and `Space`, the arrows also as the platform
    /// names them (`ArrowLeft`); case does not matter for those.
    ///
    /// # Errors
    ///
    /// An unknown modifier or key, in words a person can act on.
    pub fn parse_chord(chord: &str) -> Result<(Self, String), String> {
        let (head, key) = match chord.rfind('+') {
            // "mod++" is Mod and the plus key; a lone "+" is the plus key.
            Some(i) if i + 1 == chord.len() => (chord[..i].strip_suffix('+').unwrap_or(""), "+"),
            Some(i) => (&chord[..i], &chord[i + 1..]),
            None => ("", chord),
        };
        let mut mods = Self::default();
        for part in head.split('+').filter(|p| !p.is_empty()) {
            match part.to_ascii_lowercase().as_str() {
                "shift" => mods.shift = true,
                "ctrl" | "control" => mods.ctrl = true,
                "alt" | "option" => mods.alt = true,
                "meta" | "cmd" | "command" | "super" | "win" => mods.meta = true,
                "mod" => {
                    if crate::keyboard::is_mac() {
                        mods.meta = true;
                    } else {
                        mods.ctrl = true;
                    }
                }
                other => {
                    return Err(format!(
                        "`{other}` is not a modifier; use shift, ctrl, alt, meta or mod"
                    ));
                }
            }
        }
        let name = match key.to_ascii_lowercase().as_str() {
            "left" | "arrowleft" => "ArrowLeft".to_string(),
            "right" | "arrowright" => "ArrowRight".to_string(),
            "up" | "arrowup" => "ArrowUp".to_string(),
            "down" | "arrowdown" => "ArrowDown".to_string(),
            "home" => "Home".to_string(),
            "end" => "End".to_string(),
            "pageup" | "page_up" => "PageUp".to_string(),
            "pagedown" | "page_down" => "PageDown".to_string(),
            "insert" | "ins" => "Insert".to_string(),
            "backspace" => "Backspace".to_string(),
            "delete" | "del" => "Delete".to_string(),
            "enter" | "return" => "Enter".to_string(),
            "tab" => "Tab".to_string(),
            "escape" | "esc" => "Escape".to_string(),
            "space" => " ".to_string(),
            k if function_key(k).is_some() => k.to_ascii_uppercase(),
            _ if key.chars().count() == 1 => key.to_string(),
            "" => return Err(format!("`{chord}` names no key")),
            _ => {
                return Err(format!(
                    "`{key}` is not a key I know; use a single character or one of {KEY_NAMES}"
                ));
            }
        };
        Ok((mods, name))
    }

    /// Whether a key pressed with these held is part of a chord, and types nothing.
    ///
    /// Alt alone is not: Option types on macOS. Nor are Ctrl and Alt together
    /// elsewhere, which is what `AltGr` is on Windows.
    #[must_use]
    pub fn makes_chord(self) -> bool {
        if crate::keyboard::is_mac() {
            self.meta || self.ctrl
        } else {
            self.meta || self.ctrl != self.alt
        }
    }

    /// Whether this is the `Mod+Shift` prefix every dev chord uses.
    #[must_use]
    pub fn is_dev_chord(self) -> bool {
        self.mod_held() && self.shift
    }
}

/// A key chord: the modifiers held plus the logical key, the unit a
/// `shortcut` is declared and looked up by (RFC-0071 §1).
///
/// Equality is exact: every modifier must match, so `mod+t` does not fire on
/// `mod+shift+t`. Two chords compare and hash by the whole set, which is what
/// lets the shortcut table be a hash map instead of a walk of the view tree.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct KeyChord {
    /// The modifiers held.
    pub mods: KeyModifiers,
    /// The logical key, named as the platform reports it (`"a"`,
    /// `"ArrowLeft"`, `" "`).
    pub key: String,
}

impl KeyChord {
    /// Parses a chord written as a person writes it, `mod+shift+]` or
    /// `ctrl+ArrowLeft`, with the same grammar as
    /// [`KeyModifiers::parse_chord`].
    ///
    /// # Errors
    ///
    /// An unknown modifier or key, in words a person can act on.
    pub fn parse(chord: &str) -> Result<Self, String> {
        let (mods, key) = KeyModifiers::parse_chord(chord)?;
        Ok(Self { mods, key })
    }

    /// Whether a press with `mods` on `key` is this chord.
    #[must_use]
    pub fn matches(&self, mods: KeyModifiers, key: &str) -> bool {
        self.mods == mods && self.key == key
    }

    /// The chord as a person writes it, `mod+shift+k`, which
    /// [`parse`](Self::parse) reads as this one. The platform's shortcut key
    /// is `mod`, so what is written on one computer means the same on another.
    #[must_use]
    pub fn written(&self) -> String {
        let mac = crate::keyboard::is_mac();
        let KeyModifiers {
            shift,
            ctrl,
            alt,
            meta,
        } = self.mods;
        let (shortcut, other) = if mac { (meta, ctrl) } else { (ctrl, meta) };
        let mut out = String::new();
        for (held, name) in [
            (shortcut, "mod+"),
            (other, if mac { "ctrl+" } else { "meta+" }),
            (alt, "alt+"),
            (shift, "shift+"),
        ] {
            if held {
                out.push_str(name);
            }
        }
        out.push_str(match self.key.as_str() {
            " " => "Space",
            key => key.strip_prefix("Arrow").unwrap_or(key),
        });
        out
    }

    /// The chord as a menu shows it: the platform's names for the modifiers,
    /// in the order menus write them (`Ctrl+Option+Shift+Cmd` on macOS), then
    /// the key.
    #[must_use]
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if self.mods.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.mods.alt {
            parts.push(
                if crate::keyboard::is_mac() {
                    "Option"
                } else {
                    "Alt"
                }
                .to_string(),
            );
        }
        if self.mods.shift {
            parts.push("Shift".to_string());
        }
        if self.mods.meta {
            parts.push(
                if crate::keyboard::is_mac() {
                    "Cmd"
                } else {
                    "Super"
                }
                .to_string(),
            );
        }
        parts.push(display_key(&self.key));
        parts.join("+")
    }
}

impl std::fmt::Display for KeyChord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label())
    }
}

/// A key as a menu writes it: the one-character keys upper-cased (a menu says
/// `Cmd+T`, not `Cmd+t`), the named ones as they are.
fn display_key(key: &str) -> String {
    if key == " " {
        "Space".to_string()
    } else if key.chars().count() == 1 {
        key.to_uppercase()
    } else {
        key.to_string()
    }
}

/// The number of a function key named `f1` to `f24` (any case), or `None`.
fn function_key(key: &str) -> Option<u8> {
    let n: u8 = key.strip_prefix(['f', 'F'])?.parse().ok()?;
    (1..=24).contains(&n).then_some(n)
}

/// The named keys a chord accepts besides a single character, as the parser
/// spells them. Also what a "did you mean" suggestion is chosen from.
pub const NAMED_KEYS: &[&str] = &[
    "Left",
    "Right",
    "Up",
    "Down",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Insert",
    "Backspace",
    "Delete",
    "Enter",
    "Tab",
    "Escape",
    "Space",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
];

/// The key names a command line accepts, as an error lists them.
const KEY_NAMES: &str = "Left, Right, Up, Down, Home, End, PageUp, PageDown, Insert, Backspace, \
     Delete, Enter, Tab, Escape, Space or F1 to F24 (an arrow also as ArrowLeft and so on)";

/// A mouse/pointer button, expressed without depending on any windowing
/// crate's types, mirrors the variants `winit::event::MouseButton` exposes
/// today, since that is the only host that currently exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerButton {
    /// The primary (usually left) button.
    Left,
    /// The secondary (usually right) button.
    Right,
    /// The middle/wheel button.
    Middle,
    /// A "navigate back" side button, where the device has one.
    Back,
    /// A "navigate forward" side button, where the device has one.
    Forward,
    /// Any other, vendor-specific button, identified by its raw code.
    Other(u16),
}

/// A pointer button's transition state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerState {
    /// The button was just pressed down.
    Pressed,
    /// The button was just released.
    Released,
}

/// The stage a continuous input is in: a wheel, a pinch, a rotation or a
/// swipe (RFC-0073 §3).
///
/// A gesture is a stream of events, not one: [`Began`](Self::Began) once,
/// [`Changed`](Self::Changed) while it moves, then exactly one of
/// [`Ended`](Self::Ended) or [`Cancelled`](Self::Cancelled). A wheel's
/// [`Momentum`](Self::Momentum) is the platform's own inertia after the
/// fingers lifted, which an app must not simulate again.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GesturePhase {
    /// The gesture started.
    Began,
    /// It moved.
    #[default]
    Changed,
    /// It finished.
    Ended,
    /// The platform took it back, and its effect should be undone.
    Cancelled,
    /// A wheel's platform-provided inertia, after the fingers lifted.
    Momentum,
}

impl GesturePhase {
    /// The phase as text, the way a `byld` handler reads it: `began`,
    /// `changed`, `ended`, `cancelled` or `momentum`, the same words as the
    /// enum cases `.began`, `.changed`, `.ended`, `.cancelled`, `.momentum`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Began => "began",
            Self::Changed => "changed",
            Self::Ended => "ended",
            Self::Cancelled => "cancelled",
            Self::Momentum => "momentum",
        }
    }
}

/// Which pointer an event came from (RFC-0069 section 10c).
///
/// A mouse is one pointer for the whole window, [`PointerId::MOUSE`]; a touch
/// screen or a pen reports one id per finger or tool, so a view can keep what
/// it is doing with each apart. Ids are the host's to assign and only mean
/// something while that pointer is down.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PointerId(pub u64);

impl PointerId {
    /// The mouse, and the pointer of a host that has only one.
    pub const MOUSE: Self = Self(0);
}

/// A key's physical identity, independent of the keyboard layout's language
/// (RFC-0069 section 10c).
///
/// A logical key is what was typed (`é`, `ArrowLeft`); the physical key is
/// where it is on the board (`KeyE`, `ArrowLeft`). A view that forwards input
/// to foreign content, or binds a shortcut that must not move with the
/// layout, uses this. A host names the keys it knows and gives the raw code
/// it was handed otherwise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PhysicalKey {
    /// A key with a cross-platform name, such as `KeyA` or `ShiftLeft`, as
    /// the windowing layer names it.
    Named(&'static str),
    /// The platform's own key code, when it has no cross-platform name.
    Code(u32),
    /// The host could not say.
    #[default]
    Unidentified,
}

/// Names the keys of a chord as a chord is written.
///
/// A windowing layer names a key by what it types: `E` with Shift or Caps Lock,
/// `}` for the `]` key with Shift. In a chord it types nothing, and is the key
/// it is: `mod+shift+e`, `mod+shift+]`. A key let go has the name it was pressed
/// with, whatever was let go before it.
#[derive(Debug, Default)]
pub struct ChordKeys(Vec<(PhysicalKey, char)>);

impl ChordKeys {
    /// The name of the key at `physical`, which types `typed` with `mods` held.
    /// `written` is what it types with nothing held, if the host can say.
    pub fn name(
        &mut self,
        physical: PhysicalKey,
        pressed: bool,
        mods: KeyModifiers,
        typed: String,
        written: impl FnOnce() -> Option<char>,
    ) -> String {
        let held = self.0.iter().position(|(key, _)| *key == physical);
        let held = held.map(|at| self.0.swap_remove(at).1);
        if !pressed {
            return held.map_or(typed, String::from);
        }
        let Some(letter) = only_char(&typed).filter(|_| mods.makes_chord()) else {
            return typed;
        };
        let name = written()
            .or_else(|| only_char(&typed.to_lowercase()))
            .unwrap_or(letter);
        self.0.push((physical, name));
        String::from(name)
    }
}

/// The one character `text` is, or `None`.
#[must_use]
pub fn only_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    chars.next().filter(|_| chars.next().is_none())
}

/// Counts consecutive presses into a click count (RFC-0069 section 10c).
///
/// A host feeds it each press with its time and position, and stamps the
/// count it returns onto the press and release it makes. A press within
/// [`DOUBLE_CLICK_MS`](Self::DOUBLE_CLICK_MS) and
/// [`CLICK_SLOP`](Self::CLICK_SLOP) of the last is the next click of the same
/// gesture; anything else starts again at one.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClickCount {
    last: Option<(u64, (f32, f32))>,
    count: u8,
}

impl ClickCount {
    /// Milliseconds within which a press is the next click of the last one.
    pub const DOUBLE_CLICK_MS: u64 = 300;
    /// Logical pixels a press may move and still be the same gesture.
    pub const CLICK_SLOP: f32 = 8.0;

    /// Records a press and returns the click count it belongs to.
    pub fn press(&mut self, time_ms: u64, pos: (f32, f32)) -> u8 {
        self.count = match self.last {
            Some((t, p))
                if time_ms.saturating_sub(t) < Self::DOUBLE_CLICK_MS
                    && (pos.0 - p.0).abs() <= Self::CLICK_SLOP
                    && (pos.1 - p.1).abs() <= Self::CLICK_SLOP =>
            {
                self.count.saturating_add(1).max(1)
            }
            _ => 1,
        };
        self.last = Some((time_ms, pos));
        self.count
    }

    /// The count of the press in flight, zero before the first one.
    #[must_use]
    pub const fn count(&self) -> u8 {
        self.count
    }
}

/// The pointer cursor shape an element or native view asks for (RFC-0073 §4).
///
/// Platform-independent: `byard-platform` maps each variant onto the host
/// windowing library's cursor icon (or hides the cursor for [`CursorIcon::None`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CursorIcon {
    /// The platform's standard arrow cursor.
    #[default]
    Default,
    /// Pointing hand (links, clickable controls).
    Pointer,
    /// Horizontal I-beam for selectable or editable text (`TextField` default).
    Text,
    /// Vertical I-beam for vertical text.
    VerticalText,
    /// Crosshair for precision selection.
    Crosshair,
    /// Four-way move cursor.
    Move,
    /// Open hand indicating draggable content.
    Grab,
    /// Closed hand while dragging.
    Grabbing,
    /// Action not allowed / forbidden.
    NotAllowed,
    /// Busy / waiting (hourglass or spinner).
    Wait,
    /// Background activity while still interactive.
    Progress,
    /// Help / question mark.
    Help,
    /// Copy drag-and-drop indicator.
    Copy,
    /// Alias / shortcut link indicator.
    Alias,
    /// Zoom in (magnifying glass with plus).
    ZoomIn,
    /// Zoom out (magnifying glass with minus).
    ZoomOut,
    /// North edge resize.
    ResizeN,
    /// South edge resize.
    ResizeS,
    /// East edge resize.
    ResizeE,
    /// West edge resize.
    ResizeW,
    /// North-east corner resize.
    ResizeNe,
    /// North-west corner resize.
    ResizeNw,
    /// South-east corner resize.
    ResizeSe,
    /// South-west corner resize.
    ResizeSw,
    /// East-west horizontal resize.
    ResizeEw,
    /// North-south vertical resize.
    ResizeNs,
    /// North-east / south-west diagonal resize.
    ResizeNesw,
    /// North-west / south-east diagonal resize.
    ResizeNwse,
    /// Column splitter resize.
    ResizeCol,
    /// Row splitter resize.
    ResizeRow,
    /// Hide the pointer cursor.
    None,
}

impl CursorIcon {
    /// Every keyword `cursor:` accepts in `byld` (RFC-0073 §4).
    pub const KEYWORDS: [&'static str; 31] = [
        "default",
        "pointer",
        "text",
        "vertical_text",
        "crosshair",
        "move",
        "grab",
        "grabbing",
        "not_allowed",
        "wait",
        "progress",
        "help",
        "copy",
        "alias",
        "zoom_in",
        "zoom_out",
        "resize_n",
        "resize_s",
        "resize_e",
        "resize_w",
        "resize_ne",
        "resize_nw",
        "resize_se",
        "resize_sw",
        "resize_ew",
        "resize_ns",
        "resize_nesw",
        "resize_nwse",
        "resize_col",
        "resize_row",
        "none",
    ];

    /// Parses a `byld` `cursor:` keyword into its [`CursorIcon`] variant.
    #[must_use]
    pub fn from_keyword(word: &str) -> Option<Self> {
        match word {
            "default" => Some(Self::Default),
            "pointer" => Some(Self::Pointer),
            "text" => Some(Self::Text),
            "vertical_text" => Some(Self::VerticalText),
            "crosshair" => Some(Self::Crosshair),
            "move" => Some(Self::Move),
            "grab" => Some(Self::Grab),
            "grabbing" => Some(Self::Grabbing),
            "not_allowed" => Some(Self::NotAllowed),
            "wait" => Some(Self::Wait),
            "progress" => Some(Self::Progress),
            "help" => Some(Self::Help),
            "copy" => Some(Self::Copy),
            "alias" => Some(Self::Alias),
            "zoom_in" => Some(Self::ZoomIn),
            "zoom_out" => Some(Self::ZoomOut),
            "resize_n" => Some(Self::ResizeN),
            "resize_s" => Some(Self::ResizeS),
            "resize_e" => Some(Self::ResizeE),
            "resize_w" => Some(Self::ResizeW),
            "resize_ne" => Some(Self::ResizeNe),
            "resize_nw" => Some(Self::ResizeNw),
            "resize_se" => Some(Self::ResizeSe),
            "resize_sw" => Some(Self::ResizeSw),
            "resize_ew" => Some(Self::ResizeEw),
            "resize_ns" => Some(Self::ResizeNs),
            "resize_nesw" => Some(Self::ResizeNesw),
            "resize_nwse" => Some(Self::ResizeNwse),
            "resize_col" => Some(Self::ResizeCol),
            "resize_row" => Some(Self::ResizeRow),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// The `byld` keyword for this cursor icon.
    #[must_use]
    pub const fn as_keyword(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Pointer => "pointer",
            Self::Text => "text",
            Self::VerticalText => "vertical_text",
            Self::Crosshair => "crosshair",
            Self::Move => "move",
            Self::Grab => "grab",
            Self::Grabbing => "grabbing",
            Self::NotAllowed => "not_allowed",
            Self::Wait => "wait",
            Self::Progress => "progress",
            Self::Help => "help",
            Self::Copy => "copy",
            Self::Alias => "alias",
            Self::ZoomIn => "zoom_in",
            Self::ZoomOut => "zoom_out",
            Self::ResizeN => "resize_n",
            Self::ResizeS => "resize_s",
            Self::ResizeE => "resize_e",
            Self::ResizeW => "resize_w",
            Self::ResizeNe => "resize_ne",
            Self::ResizeNw => "resize_nw",
            Self::ResizeSe => "resize_se",
            Self::ResizeSw => "resize_sw",
            Self::ResizeEw => "resize_ew",
            Self::ResizeNs => "resize_ns",
            Self::ResizeNesw => "resize_nesw",
            Self::ResizeNwse => "resize_nwse",
            Self::ResizeCol => "resize_col",
            Self::ResizeRow => "resize_row",
            Self::None => "none",
        }
    }
}

/// The direction a two-finger swipe went (RFC-0073 §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipeDirection {
    /// Toward the left edge: forward in a browser.
    Left,
    /// Toward the right edge: back in a browser.
    Right,
    /// Upward.
    Up,
    /// Downward.
    Down,
}

impl SwipeDirection {
    /// The direction as text, the way a `byld` handler reads it (`left`,
    /// `right`, `up`, `down`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

/// One kind of content a drag and drop can carry (RFC-0073 §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropKind {
    /// File paths.
    Files,
    /// Web or file URLs.
    Urls,
    /// Plain text.
    Text,
    /// Image bytes.
    Image,
}

impl DropKind {
    /// The name the `byld` `drop_accept` list uses.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Urls => "urls",
            Self::Text => "text",
            Self::Image => "image",
        }
    }

    /// The kind a `drop_accept` keyword names, if it names one.
    #[must_use]
    pub fn from_keyword(word: &str) -> Option<Self> {
        match word.trim_start_matches('.') {
            "files" | "file" => Some(Self::Files),
            "urls" | "url" => Some(Self::Urls),
            "text" => Some(Self::Text),
            "image" => Some(Self::Image),
            _ => None,
        }
    }
}

/// What a drag and drop delivered to a window (RFC-0073 §2).
///
/// One payload for every platform: a file drop fills `files`, a URL drop
/// `urls`, a text drop `text` and an image drop `image`. `at` is the pointer
/// in the surface's logical pixels when the platform knows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DropData {
    /// The dropped file paths, as the platform gives them.
    pub files: Vec<String>,
    /// The dropped URLs.
    pub urls: Vec<String>,
    /// The dropped text, when there was any.
    pub text: Option<String>,
    /// The dropped image bytes, when there were any.
    pub image: Option<Vec<u8>>,
    /// The pointer position in the surface's logical pixels.
    pub at: (f32, f32),
}

impl DropData {
    /// Whether this drop carries `kind`.
    #[must_use]
    pub fn has(&self, kind: DropKind) -> bool {
        match kind {
            DropKind::Files => !self.files.is_empty(),
            DropKind::Urls => !self.urls.is_empty(),
            DropKind::Text => self.text.is_some(),
            DropKind::Image => self.image.is_some(),
        }
    }

    /// Whether this drop carries nothing at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.urls.is_empty() && self.text.is_none() && self.image.is_none()
    }
}

/// The kinds of item `drag_out` can offer to another app (RFC-0073 §2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragOutKind {
    /// A file path.
    File,
    /// A URL.
    Url,
    /// Plain text.
    Text,
}

impl DragOutKind {
    /// The kind a `drag_out` `kind:` keyword names.
    #[must_use]
    pub fn from_keyword(word: &str) -> Option<Self> {
        match word.trim_start_matches('.') {
            "file" => Some(Self::File),
            "url" => Some(Self::Url),
            "text" => Some(Self::Text),
            _ => None,
        }
    }
}

/// A request from the logic thread to start an OS drag session (RFC-0073 §2)
/// when a drag gesture on a `drag_out` element leaves the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragOutRequest {
    /// The surface the drag started on.
    pub surface: crate::SurfaceId,
    /// What is dragged: a file, a URL or text.
    pub kind: DragOutKind,
    /// The path, URL or text.
    pub value: String,
}

/// The event kinds the Phase-2 router models.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EventKind {
    /// A pointer press.
    PointerDown,
    /// A pointer release.
    PointerUp,
    /// A qualifying tap (down+up within thresholds).
    Tap,
    /// Continuous pointer movement.
    PointerMove,
    /// Continuous scroll.
    Scroll,
    /// Continuous wheel.
    Wheel,
    /// A value change from a value-carrying intrinsic.
    Change,
    /// A keyboard key press; key name in `InputEvent.payload` as `InputPayload::Key`.
    KeyDown,
    /// A keyboard key release; key name in `InputEvent.payload` as `InputPayload::Key`.
    KeyUp,
    /// Printable text input (character key or IME commit); text in `InputEvent.payload` as `InputPayload::Key`.
    TextInput,
    // ── Remaining event catalog ─────────────────────────────────────
    /// Cursor entered an element's hit rect (synthesized by the router).
    PointerEnter,
    /// Cursor left an element's hit rect (synthesized by the router).
    PointerExit,
    /// Pointer hovering inside an element (fires on `PointerMove` while inside, no button).
    Hover,
    /// Press held > 500 ms without significant movement.
    LongPress,
    /// Two qualifying taps within `DOUBLE_TAP_MS` ms.
    DoubleTap,
    /// Secondary (right) button tap.
    Secondary,
    /// The IME's preedit changed (RFC-0040); the preedit and its cursor in
    /// `InputEvent.payload` as `InputPayload::Preedit`. An empty preedit
    /// clears it.
    Composition,
    /// The IME committed text (RFC-0040); the text in `InputEvent.payload` as
    /// `InputPayload::Key`. Delivered to the field that owned the
    /// composition, which is not always the one that has focus now.
    CompositionCommit,
    /// The platform turned the IME off (RFC-0040): any preedit is gone and
    /// no commit is coming for it.
    CompositionEnd,
    /// The system's appearance is light or dark, reported by the host when
    /// the window opens and whenever the user changes it; `true` in
    /// `InputEvent.payload` as `InputPayload::Bool` means dark.
    SystemScheme,
    /// Whether the person asked the system for less motion, reported by the
    /// host when the window opens and whenever it changes; `true` in
    /// `InputEvent.payload` as `InputPayload::Bool` means less.
    ReducedMotion,
    /// An assistive technology asked to move keyboard focus to an element
    /// (RFC-0042 §5); the element in `InputEvent.payload` as
    /// `InputPayload::Element`. Not routed to a handler: the router moves
    /// focus itself, as a Tab press would.
    AccessFocus,
    /// An assistive technology asked to scroll an element into view
    /// (RFC-0042 §5); the element in `InputEvent.payload` as
    /// `InputPayload::Element`, and where it is in viewport space in
    /// `InputEvent.pos` (its top-left) and `InputEvent.delta` (its size).
    AccessScrollIntoView,
    /// An assistive technology asked to move a text field's caret and
    /// selection (RFC-0042 §5); both ends are in `InputEvent.payload` as
    /// `InputPayload::Selection`. Not routed to a handler: the field's editing
    /// state takes them.
    AccessSelect,
    /// The window gained or lost focus, reported by the host; `true` in
    /// `InputEvent.payload` as `InputPayload::Bool` means it has focus. A
    /// text field's caret only blinks in a window that has it (RFC-0041 §6).
    WindowFocus,
    /// The platform asked to close a surface (the window's close button,
    /// Alt+F4, Cmd+W; RFC-0068 §2). Not routed to an element: the surface's
    /// `Window` runs its `close =>`, and a window with none ends the program.
    CloseRequest,
    /// The platform gave a surface a size, or its user changed it (RFC-0068
    /// §2): the new size in logical pixels is in `InputEvent.pos`. Not routed
    /// to an element; the program of several windows draws the surface again
    /// at it and its `window.width` and `window.height` follow.
    SurfaceResized,
    /// Where the platform's window buttons are, in logical pixels, from each
    /// edge (RFC-0073 §1): in `InputEvent.payload` as `InputPayload::Insets`.
    /// All zero in full screen. Not routed to an element; the interpreter
    /// writes the signals behind `window.safe_insets`.
    SafeInsets,
    /// The platform's list of connected screens changed (RFC-0068 §4): the new
    /// list, in the order `screens` reads it, is in `InputEvent.payload` as
    /// `InputPayload::Screens`. Not routed to an element; the interpreter
    /// writes the `screens` list.
    Screens,
    /// The compositor dismissed a popup (`xdg_popup.popup_done`, RFC-0068 §7):
    /// the user clicked outside a popup that had the grab. Not routed to an
    /// element: the popup's overlay runs its `dismiss`, as a press outside runs
    /// it in a window.
    PopupDone,
    /// The platform's menu sent a command (RFC-0071 §3): a `MenuItem` was
    /// chosen, or a standard Edit command was. The command is in
    /// `InputEvent.payload` as [`InputPayload::Menu`]. Not routed to an
    /// element: the interpreter runs the item's action or applies the edit.
    MenuCommand,
    // ── Trackpad gestures (RFC-0073 §3) ─────────────────────────────────
    /// A pinch: the scale factor since the last event and the phase, in
    /// `InputEvent.payload` as [`InputPayload::Pinch`].
    Pinch,
    /// A rotation: the angle in degrees since the last event and the phase,
    /// in `InputEvent.payload` as [`InputPayload::Rotate`].
    Rotate,
    /// A two-finger swipe: its direction, phase and progress, in
    /// `InputEvent.payload` as [`InputPayload::Swipe`].
    Swipe,
    /// A smart zoom (a two-finger double tap on macOS): where it happened, in
    /// `InputEvent.payload` as [`InputPayload::SmartZoom`].
    SmartZoom,
    /// The system opened a URL or a file into the app (RFC-0073 §6):
    /// `InputEvent.payload` is `InputPayload::Open`. Not routed to an element;
    /// the interpreter hands it to deep-link routing and `on open` handlers.
    Open,
    /// A system notification was clicked (RFC-0073 §5): `InputEvent.payload`
    /// is `InputPayload::NotificationClick` carrying the notification's `id`.
    /// Not routed to an element; the interpreter runs mounted
    /// `on notification_click` handlers.
    NotificationClick,
    /// A platform view's OS view gained or lost keyboard focus, or let Tab go
    /// past one of its ends (RFC-0069 §7): what happened, and which view, are
    /// in `InputEvent.payload` as `InputPayload::PlatformFocus`. Consumed by
    /// the interpreter, which moves Byard's focus to match.
    PlatformFocus,
    /// A platform view raised one of its declared events (RFC-0069 §2): the
    /// view, the event's name and its value are in `InputEvent.payload` as
    /// `InputPayload::Platform`. Routed to the element that owns the view, in
    /// the same tick order as a tap.
    /// Also carries `InputPayload::PlatformDestroyed` after the last event.
    PlatformEvent,
    /// An assistive technology asked a node a native or platform view
    /// described to act (RFC-0069 §8): the node and the action are in
    /// `InputEvent.payload` as `InputPayload::Access`. Routed to the view that
    /// owns the node, not to a byld handler.
    AccessAction,
    /// A surface became hidden or visible again (RFC-0072 §3): `true` in
    /// `InputEvent.payload` as `InputPayload::Bool` means visible, `false`
    /// means hidden or minimised. Not routed to an element; the interpreter
    /// pauses paint and motion for hidden surfaces and notifies native views.
    SurfaceVisibility,
    /// A drop is hovering the window (RFC-0073 §2): what it carries is in
    /// `InputEvent.payload` as `InputPayload::Drop`, and where it is in
    /// `InputEvent.pos`. Routed to the element under the pointer that accepts
    /// one of its kinds.
    DragOver,
    /// The drop that was hovering the window left it (RFC-0073 §2). Routed to
    /// the element that last accepted the drop.
    DragLeave,
    /// The drop was released over the window (RFC-0073 §2): what it carries is
    /// in `InputEvent.payload` as `InputPayload::Drop`. Routed to the element
    /// under the pointer that accepts one of its kinds.
    Drop,
    /// The window moved on the desktop (RFC-0073 §2): its new top-left corner
    /// in screen coordinates is in `InputEvent.pos`. Not routed to an element;
    /// the program keeps it to turn a pointer position into a screen point.
    WindowPosition,
    /// The system reported memory pressure (RFC-0072 §4): `InputEvent.payload`
    /// carries `InputPayload::MemoryPressure`. Not routed to an element; the
    /// interpreter trims logic caches and notifies mounted views, `App`, and
    /// native views.
    MemoryPressure,
}

impl EventKind {
    /// Whether this is a continuous (coalescible) event.
    #[must_use]
    pub fn is_continuous(self) -> bool {
        matches!(
            self,
            Self::PointerMove | Self::Scroll | Self::Wheel | Self::DragOver
        )
    }

    /// Whether this event is one of the trackpad gestures of RFC-0073 §3,
    /// which carry a [`GesturePhase`] in their payload.
    #[must_use]
    pub fn is_gesture(self) -> bool {
        matches!(
            self,
            Self::Pinch | Self::Rotate | Self::Swipe | Self::SmartZoom
        )
    }

    /// Whether this event happens at a place, so `InputEvent.pos` is where
    /// it happened and hit testing may route it.
    ///
    /// Keyboard, text and value-change events have no position: hosts send
    /// them with `pos: (0.0, 0.0)`, and they go to the focused element. Routing
    /// one by rect would hand it to whatever sits at the window's corner.
    #[must_use]
    pub fn is_positional(self) -> bool {
        match self {
            Self::PointerDown
            | Self::PointerUp
            | Self::Tap
            | Self::PointerMove
            | Self::Scroll
            | Self::Wheel
            | Self::PointerEnter
            | Self::PointerExit
            | Self::Hover
            | Self::LongPress
            | Self::DoubleTap
            | Self::Secondary
            | Self::Pinch
            | Self::Rotate
            | Self::Swipe
            | Self::SmartZoom
            | Self::DragOver
            | Self::DragLeave
            | Self::Drop => true,
            Self::Change
            | Self::KeyDown
            | Self::KeyUp
            | Self::TextInput
            | Self::Composition
            | Self::CompositionCommit
            | Self::CompositionEnd
            | Self::SystemScheme
            | Self::ReducedMotion
            | Self::AccessFocus
            | Self::AccessScrollIntoView
            | Self::AccessSelect
            | Self::WindowFocus
            | Self::CloseRequest
            | Self::SurfaceResized
            | Self::SafeInsets
            | Self::Screens
            | Self::PopupDone
            | Self::MenuCommand
            | Self::Open
            | Self::NotificationClick
            | Self::PlatformFocus
            | Self::PlatformEvent
            | Self::AccessAction
            | Self::SurfaceVisibility
            | Self::WindowPosition
            | Self::MemoryPressure => false,
        }
    }
}

/// A simple payload for input events.
#[derive(Clone, Debug, PartialEq)]
pub enum InputPayload {
    /// A string payload (e.g. text input value).
    Str(String),
    /// A boolean payload (e.g. toggle state).
    Bool(bool),
    /// A float payload (e.g. slider position).
    Float(f32),
    /// A number at full precision: the value an assistive technology set a
    /// slider to (RFC-0042), which an `f32` would turn from `0.7` into
    /// `0.699999988…`.
    Number(f64),
    /// An element, by its index in the lowered tree (RFC-0042 `AccessId`).
    Element(u32),
    /// A text field's caret and selection, as byte offsets into its value
    /// (RFC-0042 §5).
    Selection {
        /// The field.
        element: u32,
        /// The end that stays as the selection is extended.
        anchor: usize,
        /// The end the caret is at.
        focus: usize,
    },
    /// A key name or printable text (keyboard events).
    Key(String),
    /// The connected screens, as the host lists them (RFC-0068 §4).
    Screens(Vec<crate::surface::ScreenInfo>),
    /// A URL or file the system opened into the app (RFC-0073 §6).
    Open(OpenItem),
    /// The `id` of a clicked system notification (RFC-0073 §5).
    NotificationClick(String),
    /// What a drag and drop carries (RFC-0073 §2).
    Drop(DropData),
    /// Where the platform's window buttons are (RFC-0073 §1), in logical
    /// pixels from each edge; all zero in full screen.
    Insets(crate::surface::SafeInsets),
    /// An IME preedit and its cursor, a byte range inside it (RFC-0040).
    Preedit {
        /// The text being composed.
        text: String,
        /// The IME's cursor; `None` hides it.
        cursor: Option<(usize, usize)>,
    },
    /// What a platform menu item sent (RFC-0071 §3).
    Menu(crate::menu::MenuCommand),
    /// System memory pressure level (RFC-0072 §4).
    MemoryPressure(MemoryPressure),
    /// A wheel event's phase and whether its delta is in pixels (RFC-0073 §3).
    Wheel {
        /// Where in the gesture it is.
        phase: GesturePhase,
        /// `true` for pixel deltas (a trackpad, a high-resolution mouse),
        /// `false` for line deltas (a classic wheel).
        precise: bool,
    },
    /// A pinch's scale factor since the last event and its phase (RFC-0073
    /// §3): `1.0` is no change, `1.1` a tenth larger.
    Pinch {
        /// The factor since the last event.
        scale: f64,
        /// Where in the gesture it is.
        phase: GesturePhase,
    },
    /// A rotation's angle in degrees since the last event and its phase
    /// (RFC-0073 §3), counterclockwise positive.
    Rotate {
        /// The angle since the last event, in degrees.
        angle: f64,
        /// Where in the gesture it is.
        phase: GesturePhase,
    },
    /// A two-finger swipe's direction, phase and progress (RFC-0073 §3).
    Swipe {
        /// Which way it went.
        direction: SwipeDirection,
        /// Where in the gesture it is.
        phase: GesturePhase,
        /// How far, `0.0` to `1.0`: an interactive transition follows it.
        progress: f64,
    },
    /// A smart zoom's centre, in surface coordinates (RFC-0073 §3).
    SmartZoom {
        /// Where it happened, in logical pixels.
        at: (f32, f32),
    },
    /// An event a platform view raised (RFC-0069 §2), from its OS half on the
    /// main thread to the element in the logic thread's tree.
    Platform {
        /// Which mounted view raised it.
        view: crate::render::PlatformViewId,
        /// The declared event's name, as `byld` writes it.
        event: String,
        /// Its value, in the boundary's data vocabulary.
        value: crate::bridge::HostValue,
    },
    /// The host finished processing a destroy request. All events raised
    /// during destruction precede this acknowledgement in the input queue.
    PlatformDestroyed {
        /// The retired view whose handlers can now be released.
        view: crate::render::PlatformViewId,
    },
    /// An action an assistive technology asked of a node a view described
    /// (RFC-0069 §8).
    Access {
        /// The node, by its index in the accessibility tree.
        element: u32,
        /// What was asked.
        action: crate::access::AccessAction,
    },
    /// What happened to a platform view's OS focus (RFC-0069 §7).
    PlatformFocus {
        /// Which mounted view.
        view: crate::render::PlatformViewId,
        /// Gained, lost, or left through one end.
        change: PlatformFocusChange,
    },
}

/// What happened to a platform view's OS focus (RFC-0069 §7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlatformFocusChange {
    /// The OS view became first responder, as a click on it does.
    Gained,
    /// It stopped being first responder, as a click on Byard content does.
    Lost,
    /// Tab went past its last control: Byard moves to the next stop.
    LeftForward,
    /// Shift+Tab went past its first: Byard moves to the previous stop.
    LeftBackward,
}

/// System memory pressure severity delivered to the engine and application
/// (RFC-0072 §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MemoryPressure {
    /// Moderate pressure: trim rebuildable slack and idle off-screen caches.
    Moderate,
    /// Critical pressure: rebuild atlases to the last frame's working set,
    /// release hidden surfaces' redraw targets at once, and drop all
    /// rebuildable caches.
    Critical,
}

impl MemoryPressure {
    /// The lowercase case name matching byld's `MemoryPressure` enum.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Moderate => "moderate",
            Self::Critical => "critical",
        }
    }
}

impl std::fmt::Display for MemoryPressure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An input-method event, independent of any windowing library (RFC-0040
/// §3). A host maps its platform's IME events onto this and hands them to
/// [`PlatformHost::on_ime`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImeEvent {
    /// The platform turned the IME on for this window.
    Enabled,
    /// The preedit is now `text`, with the IME cursor at `cursor` (bytes).
    /// An empty `text` clears it.
    Preedit {
        /// The text being composed.
        text: String,
        /// The IME's cursor; `None` hides it.
        cursor: Option<(usize, usize)>,
    },
    /// Insert `text` into the value at the caret.
    Commit(String),
    /// The platform turned the IME off; any preedit is gone.
    Disabled,
}

impl ImeEvent {
    /// The engine input event this becomes, or `None` for one the engine
    /// has no use for (`Enabled`: the field is already focused, which is
    /// what asked for the IME).
    #[must_use]
    pub fn into_input(self, time_ms: u64) -> Option<InputEvent> {
        let (kind, payload) = match self {
            Self::Enabled => return None,
            Self::Preedit { text, cursor } => (
                EventKind::Composition,
                Some(InputPayload::Preedit { text, cursor }),
            ),
            Self::Commit(text) => (EventKind::CompositionCommit, Some(InputPayload::Key(text))),
            Self::Disabled => (EventKind::CompositionEnd, None),
        };
        Some(InputEvent::new(
            crate::SurfaceId::MAIN,
            kind,
            (0.0, 0.0),
            (0.0, 0.0),
            payload,
            time_ms,
            KeyModifiers::default(),
        ))
    }
}

/// A normalized, `Send`-able input event produced by the platform thread.
#[derive(Clone, Debug, PartialEq)]
pub struct InputEvent {
    /// The surface the event happened on (RFC-0068 §6). [`SurfaceId::MAIN`](crate::SurfaceId::MAIN)
    /// for every event of a single-surface program, which is every program
    /// today. Positions are in this surface's coordinates.
    pub surface: crate::surface::SurfaceId,
    /// The event kind.
    pub kind: EventKind,
    /// Absolute cursor position (logical px).
    pub pos: (f32, f32),
    /// Incremental delta for continuous events.
    pub delta: (f32, f32),
    /// The new value for a `Change` event (write-back payload).
    pub payload: Option<InputPayload>,
    /// Event time in milliseconds (for the tap interval).
    pub time_ms: u64,
    /// The modifier keys held when the event happened (RFC-0041 §2). Default
    /// (none held) for events that have no keyboard to ask, such as a
    /// system-scheme change.
    pub mods: KeyModifiers,
    /// The pointer button a press or release is about, or the one held during
    /// a move (RFC-0069 §10c).
    pub button: Option<PointerButton>,
    /// Which pointer the event came from.
    pub pointer: PointerId,
    /// Consecutive presses of the same gesture: 1 for a press, 2 for a double
    /// click, and so on (RFC-0069 §10c).
    pub clicks: u8,
    /// The physical key, for a key event.
    pub physical: PhysicalKey,
    /// Whether a key event is the platform repeating a held key.
    pub repeat: bool,
}

impl InputEvent {
    /// An event with everything a plain event carries, and the fields only
    /// some events use at their neutral values.
    #[must_use]
    pub fn new(
        surface: crate::surface::SurfaceId,
        kind: EventKind,
        pos: (f32, f32),
        delta: (f32, f32),
        payload: Option<InputPayload>,
        time_ms: u64,
        mods: KeyModifiers,
    ) -> Self {
        Self {
            surface,
            kind,
            pos,
            delta,
            payload,
            time_ms,
            mods,
            button: None,
            pointer: PointerId::MOUSE,
            clicks: 0,
            physical: PhysicalKey::Unidentified,
            repeat: false,
        }
    }

    /// Where a wheel or a gesture is in its life, and whether its delta is in
    /// pixels rather than wheel lines (RFC-0073 §3).
    ///
    /// Read from the payload, which is the one place a host puts them. A
    /// trackpad's `scroll` is precise by definition. Any other event is a
    /// lone [`GesturePhase::Changed`] that is not precise.
    #[must_use]
    pub fn gesture(&self) -> (GesturePhase, bool) {
        match &self.payload {
            Some(InputPayload::Wheel { phase, precise }) => (*phase, *precise),
            Some(
                InputPayload::Pinch { phase, .. }
                | InputPayload::Rotate { phase, .. }
                | InputPayload::Swipe { phase, .. },
            ) => (*phase, false),
            _ => (GesturePhase::Changed, self.kind == EventKind::Scroll),
        }
    }
}

impl Default for InputEvent {
    /// A neutral pointer move on the main surface, for a literal that sets
    /// the fields it cares about and takes the rest from here.
    fn default() -> Self {
        Self::new(
            crate::SurfaceId::MAIN,
            EventKind::PointerMove,
            (0.0, 0.0),
            (0.0, 0.0),
            None,
            0,
            KeyModifiers::default(),
        )
    }
}

/// A URL or a file the operating system asked the app to open: a link
/// clicked in another app, a file double-clicked, `open -a` (RFC-0073 §6).
///
/// Exactly one of the two is normally set, but neither is guaranteed: a
/// handler reads the one it understands and says what it does with the other
/// missing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenItem {
    /// The URL, when a link was opened.
    pub url: Option<String>,
    /// The file's path, when a file was opened.
    pub path: Option<String>,
}

impl OpenItem {
    /// A link.
    #[must_use]
    pub fn url(url: impl Into<String>) -> Self {
        Self {
            url: Some(url.into()),
            path: None,
        }
    }

    /// A file.
    #[must_use]
    pub fn path(path: impl Into<String>) -> Self {
        Self {
            url: None,
            path: Some(path.into()),
        }
    }

    /// Whether it names nothing at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.url.is_none() && self.path.is_none()
    }

    /// The URLs and files in a process's command-line arguments: a link with a
    /// scheme, or an existing path, which is how a system starts an app for a
    /// double-clicked file or a clicked link on Windows and Linux
    /// (RFC-0073 §6). Flags (leading `-`) are ignored.
    #[must_use]
    pub fn from_args(args: impl IntoIterator<Item = String>) -> Vec<Self> {
        args.into_iter()
            .filter(|arg| !arg.starts_with('-'))
            .filter_map(|arg| {
                if std::path::Path::new(&arg).exists() {
                    return Some(Self::path(arg));
                }
                crate::cap::system::url_scheme(&arg).map(|_| Self::url(arg))
            })
            .collect()
    }
}

/// Application hooks driven by a concrete platform host.
///
/// Implement this trait once per application; a host (e.g. `WinitHost` from
/// `byard-platform`) owns the window and event loop and calls these methods
/// in response to OS events. Neither side needs to know the other's concrete
/// type, which is what keeps `winit` (or any future backend) out of
/// `byard-core`'s dependency tree (RFC-0001 §6).
///
/// ## Scope: this trait drives [`Engine`](crate::engine::Engine)
///
/// `PlatformHost` owns an `Engine` and calls it in response to OS events.
/// [`on_resume`](PlatformHost::on_resume) initialises the engine and calls
/// [`Engine::start_logic`](crate::engine::Engine::start_logic) to spawn the
/// logic thread; [`on_redraw`](PlatformHost::on_redraw) calls
/// [`Engine::render_latest`](crate::engine::Engine::render_latest), which
/// reads the latest [`RenderFrame`](crate::frame::RenderFrame) from the
/// engine's [`Relay`](crate::relay::Relay), the logic thread never blocks
/// the render thread, per RFC-0001 §5.
pub trait PlatformHost {
    /// Called once, after the host has created its window and `wgpu`
    /// surface, before the first redraw. Implementations typically call
    /// [`Engine::init`](crate::engine::Engine::init) here (via
    /// `pollster::block_on` or similar, since this method is synchronous)
    /// and store the resulting `Engine`.
    ///
    /// `instance` is borrowed only for the duration of this call, adapter
    /// and device creation must happen before it returns; `surface` is
    /// moved in because the resulting `Engine` owns it for its lifetime.
    ///
    /// `waker` is a frame-waker tied to the host's event loop (see
    /// [`Engine::set_frame_waker`](crate::engine::Engine::set_frame_waker)).
    /// An event-driven (`Wait`-mode) host should install it on the `Engine` it
    /// creates here, `engine.set_frame_waker(waker)`, so input results are
    /// presented as soon as the logic thread publishes them. A
    /// continuously-redrawing (`Poll`) host may ignore it.
    ///
    /// # Errors
    ///
    /// Returns whatever [`ByardError`] engine initialisation produces (see
    /// [`Engine::init`](crate::engine::Engine::init)'s own error
    /// documentation). The host should treat this as fatal startup failure.
    fn on_resume(
        &mut self,
        instance: &wgpu::Instance,
        surface: wgpu::Surface<'static>,
        size: WindowSize,
        waker: crate::relay::FrameWaker,
    ) -> Result<(), ByardError>;

    /// Whether the program draws several surfaces (RFC-0068): it writes a
    /// `Window`. Asked before the host opens anything, because it decides what
    /// happens first: a program of one window opens it and calls
    /// [`on_resume`](Self::on_resume) as it always did; a program of several
    /// opens no window until the logic thread says which, so it calls
    /// [`on_start`](Self::on_start) instead, and the first window the program
    /// asks for becomes the engine's first surface through
    /// [`on_surface_created`](Self::on_surface_created). Defaults to `false`.
    fn is_multi_surface(&self) -> bool {
        false
    }

    /// For a program of several windows, in place of
    /// [`on_resume`](Self::on_resume): there is no window yet, so the host
    /// makes its engine without a surface
    /// ([`Engine::without_surface`](crate::engine::Engine::without_surface))
    /// and starts the logic thread, which will ask for the windows. `waker`
    /// is as for `on_resume`.
    ///
    /// # Errors
    ///
    /// As `on_resume`.
    fn on_start(&mut self, _waker: crate::relay::FrameWaker) -> Result<(), ByardError> {
        Ok(())
    }

    /// Called whenever a window is resized or the OS DPI scale changes. In a
    /// program of one window `surface` is always
    /// [`SurfaceId::MAIN`](crate::SurfaceId::MAIN).
    ///
    /// Implementations typically forward this directly to
    /// [`Engine::resize_surface`](crate::engine::Engine::resize_surface).
    fn on_resize(&mut self, surface: crate::SurfaceId, size: WindowSize);

    /// Called when the host requests a redraw of `surface` (e.g. winit's
    /// `WindowEvent::RedrawRequested`).
    ///
    /// Implementations typically call
    /// [`Engine::render_surface`](crate::engine::Engine::render_surface) here.
    ///
    /// # Errors
    ///
    /// Returns whatever [`ByardError`] frame rendering produces. Transient
    /// surface loss is already handled internally and never reaches this
    /// method as an error, only unrecoverable surface errors do.
    fn on_redraw(&mut self, surface: crate::SurfaceId) -> Result<(), ByardError>;

    /// Called once per event-loop round with every surface that asked for a
    /// redraw in it, in a program of several windows (RFC-0068 §5): they are
    /// drawn as one round, so the glyph atlas is trimmed once, after the last.
    /// The default draws them one by one with [`on_redraw`](Self::on_redraw);
    /// a host that owns an [`Engine`](crate::engine::Engine) answers with
    /// [`Engine::render_surfaces`](crate::engine::Engine::render_surfaces).
    ///
    /// # Errors
    ///
    /// As [`on_redraw`](Self::on_redraw).
    fn on_redraw_round(&mut self, surfaces: &[crate::SurfaceId]) -> Result<(), ByardError> {
        let mut first = None;
        for &surface in surfaces {
            if let Err(e) = self.on_redraw(surface) {
                first.get_or_insert(e);
            }
        }
        first.map_or(Ok(()), Err)
    }

    #[cfg(all(target_os = "linux", feature = "wayland"))]
    #[doc(hidden)]
    fn redraw_with_hook(
        &mut self,
        ids: &[crate::SurfaceId],
        hook: &mut dyn FnMut(crate::SurfaceId),
    ) -> Result<(), ByardError> {
        for &id in ids {
            hook(id);
        }
        self.on_redraw_round(ids)
    }

    /// Whether the application still has frame-driven work, the render-thread
    /// side of the RFC-0010 active-animation set (extended by RFC-0025's
    /// repeating animations).
    ///
    /// A continuously-redrawing (`Poll`) host asks this between iterations and
    /// spins **only while it is true**: once every animation has settled, and
    /// nothing else is in flight, the loop drops back to blocking on OS events,
    /// so a static scene costs exactly zero frames. Input and the frame waker
    /// both wake it again, so nothing is missed.
    ///
    /// Defaults to `true`, which is the historical always-spin behaviour: a host
    /// that cannot answer keeps redrawing rather than risking a stalled window.
    fn wants_frames(&self) -> bool {
        true
    }

    /// Called when the user requests the window close (close button,
    /// Cmd+Q, etc.) in a program of one window. Returning `true` tells the
    /// host it is safe to exit its event loop; returning `false` keeps the
    /// window open (e.g. to show an unsaved-changes prompt in a future
    /// application).
    ///
    /// Defaults to always permitting the close, since most applications,
    /// including every example in this crate today, have nothing to guard.
    fn on_close_requested(&mut self, _surface: crate::SurfaceId) -> bool {
        true
    }

    /// Called when the event loop is ending, which on some platforms is the
    /// last thing the process runs: nothing is dropped after it. A host that
    /// owns an [`Engine`](crate::engine::Engine) drops it here, so that what
    /// the app asked its controllers to save is saved.
    ///
    /// Defaults to a no-op.
    fn on_exit(&mut self) {}

    /// Called when the user asks to close one window of a program of several
    /// and that window has a `close =>` (RFC-0068 §2): the host passes it on
    /// to the program as an [`EventKind::CloseRequest`] of that surface. A
    /// window with no `close =>` ends the program and never gets here.
    ///
    /// Defaults to a no-op.
    fn on_surface_close(&mut self, _surface: crate::SurfaceId) {}

    /// Called when the compositor dismisses a popup (`xdg_popup.popup_done`,
    /// RFC-0068 §7), as it does on a click outside a popup that has the grab:
    /// the host passes it on to the program as an [`EventKind::PopupDone`] of
    /// that surface, which runs the overlay's `dismiss`.
    ///
    /// Defaults to a no-op.
    fn on_popup_done(&mut self, _surface: crate::SurfaceId) {}

    /// Called when a pointer (mouse) button changes state over `surface` at
    /// coordinates (x, y), from pointer `pointer` (RFC-0069 §10c): the mouse
    /// is [`PointerId::MOUSE`], a touch screen or pen gives one id per finger
    /// or tool.
    ///
    /// Defaults to a no-op.
    fn on_pointer_input(
        &mut self,
        _surface: crate::SurfaceId,
        _button: PointerButton,
        _state: PointerState,
        _x: f32,
        _y: f32,
        _pointer: PointerId,
    ) {
    }

    /// Called with the system's appearance (`true` ⇒ dark), when it is known,
    /// before [`on_resume`](Self::on_resume) or [`on_start`](Self::on_start),
    /// so that the first frame can be drawn in it, and whenever it changes.
    ///
    /// On Linux another program has it, and it is told only to a host that
    /// runs the work [`follow_system_settings`](Self::follow_system_settings)
    /// gives it.
    ///
    /// Defaults to a no-op.
    fn on_system_scheme(&mut self, _dark: bool) {}

    /// Called with whether the person asked the system for less motion, when it
    /// is known, before the first frame, and whenever it changes. A program that
    /// is told so moves nothing: see `window.reduced_motion` in the guide.
    ///
    /// Told on Linux as [`on_system_scheme`](Self::on_system_scheme) is.
    ///
    /// Defaults to a no-op.
    fn on_reduced_motion(&mut self, _reduced: bool) {}

    /// Gives the host the work of following the system's settings, on a
    /// platform where another program has to be asked for it (Linux, over
    /// D-Bus): a future to spawn on the pool the program's controllers run on
    /// ([`Engine::io_handle`](crate::engine::Engine::io_handle)), at once, so
    /// that the answer comes while the graphics start. What it learns comes
    /// back through [`on_system_scheme`](Self::on_system_scheme) and
    /// [`on_reduced_motion`](Self::on_reduced_motion).
    ///
    /// Called once, before anything else. Defaults to dropping it: nothing is
    /// asked then, and nothing is connected to.
    fn follow_system_settings(&mut self, _work: crate::bridge::BoxFuture<'static, ()>) {}

    /// Called with where the platform's window buttons are over `surface`
    /// (RFC-0073 §1), in logical pixels from each edge, when the window opens,
    /// when it is resized or its title bar changes, and whenever it enters or
    /// leaves full screen (where the answer is all zeros). A host forwards it
    /// as [`EventKind::SafeInsets`] with [`InputPayload::Insets`], which
    /// updates `window.safe_insets`.
    ///
    /// Defaults to a no-op, so a host that does not compute insets leaves
    /// `window.safe_insets` at zero.
    fn on_safe_insets(&mut self, _surface: crate::SurfaceId, _insets: crate::SafeInsets) {}

    /// A URL or file was opened into the app: a link clicked in another app, a
    /// file double-clicked, `open -a` (RFC-0073 §6).
    ///
    /// Defaults to a no-op, so a host that ignores open events still runs.
    fn on_open(&mut self, _item: crate::OpenItem) {}

    /// Gives the host the platform's [`SystemBridge`](crate::cap::system::SystemBridge)
    /// once the event loop exists, so [`System`](crate::cap::System) can post
    /// notifications, update dock/taskbar badges and progress, and show native
    /// panels (RFC-0073 §5), when the window host was built with the `system`
    /// feature.
    ///
    /// Called before [`on_resume`](Self::on_resume) or [`on_start`](Self::on_start).
    /// Defaults to a no-op, so a host that does not forward a bridge leaves
    /// `System` with its default behaviour (answering `unsupported`).
    fn on_system_bridge(&mut self, _bridge: std::sync::Arc<dyn crate::cap::system::SystemBridge>) {}

    /// A system notification was clicked, either while the app was running or
    /// when launching it (RFC-0073 §5).
    ///
    /// Defaults to a no-op, so a host that ignores notification clicks still runs.
    fn on_notification_click(&mut self, _id: String) {}

    /// Called when the cursor moves to coordinates (x, y) of `surface`.
    ///
    /// Defaults to a no-op.
    fn on_cursor_moved(&mut self, _surface: crate::SurfaceId, _x: f32, _y: f32) {}

    /// Motion from a specific contact. Hosts that track only the cursor
    /// receive it through the usual cursor callback.
    fn on_pointer_moved(&mut self, surface: crate::SurfaceId, x: f32, y: f32, _pointer: PointerId) {
        self.on_cursor_moved(surface, x, y);
    }

    /// Whether a press at `(x, y)` of `surface` starts a window drag
    /// (RFC-0073 §1): the latest frame says it landed on a `drag_region` with
    /// no element taking the press over it. A host asks this on the press,
    /// before forwarding it, and moves the window instead of delivering it.
    ///
    /// Defaults to `false`, so a host that does not implement drag regions
    /// forwards every press as it did.
    fn window_drag_at(&self, _surface: crate::SurfaceId, _x: f32, _y: f32) -> bool {
        false
    }

    /// Called when a keyboard key is pressed or released in `surface`.
    ///
    /// `key` is the logical key name (e.g. `"a"`, `"Enter"`, `"Backspace"`,
    /// `"Tab"`). `pressed` is `true` for key-down, `false` for key-up.
    /// `physical` is where the key is on the board, and `repeat` whether the
    /// platform is repeating a held key (RFC-0069 §10c).
    ///
    /// Defaults to a no-op.
    fn on_key(
        &mut self,
        _surface: crate::SurfaceId,
        _key: &str,
        _pressed: bool,
        _physical: PhysicalKey,
        _repeat: bool,
    ) {
    }

    /// Called when a key that has no name goes down or up in `surface`: a
    /// modifier by itself, a dead key, one of the system's.
    ///
    /// [`on_key`](Self::on_key) is not called for it, since nothing of the
    /// program's is written for it. It is for what forwards the keyboard whole,
    /// as a native view that shows another program does.
    ///
    /// Defaults to a no-op.
    fn on_unnamed_key(
        &mut self,
        _surface: crate::SurfaceId,
        _pressed: bool,
        _physical: PhysicalKey,
        _repeat: bool,
    ) {
    }

    /// Called before [`on_key`](Self::on_key) with the modifier state, so a
    /// host can claim a chord for itself.
    ///
    /// Returning `true` **consumes** the event: `on_key` is not called and the
    /// app under test never sees it. That is the whole point, a dev chord
    /// that reached the router would be indistinguishable from the user typing
    /// (RFC-0030 §V3).
    ///
    /// The default ignores every chord, so a host that does not opt in behaves
    /// exactly as before.
    fn on_chord(
        &mut self,
        _surface: crate::SurfaceId,
        _key: &str,
        _pressed: bool,
        _mods: KeyModifiers,
    ) -> bool {
        false
    }

    /// Called when the modifier keys change (Shift, Ctrl, Alt, Cmd/Super), so
    /// a host can stamp the state onto the key and pointer events it creates
    /// afterwards ([`InputEvent::mods`], RFC-0041 §2).
    ///
    /// Defaults to a no-op: a host that does not record them sends events with
    /// no modifiers held, and a text field then edits as it always did.
    fn on_modifiers(&mut self, _mods: KeyModifiers) {}

    /// Called when `surface` gains (`true`) or loses focus, so the engine can
    /// stop a text field's caret blinking in a window nobody is typing into
    /// (RFC-0041 §6). A host usually forwards it as an
    /// [`EventKind::WindowFocus`] input event.
    ///
    /// Defaults to a no-op.
    fn on_window_focus(&mut self, _surface: crate::SurfaceId, _focused: bool) {}

    /// Called when printable text is committed (character keys, IME commit)
    /// in `surface`.
    ///
    /// `text` is the committed string (usually one character but may be more
    /// for IME). Defaults to a no-op.
    fn on_text(&mut self, _surface: crate::SurfaceId, _text: &str) {}

    /// Called on an input-method event (RFC-0040): a preedit, a commit, or
    /// the IME turning on or off. A host usually forwards
    /// [`ImeEvent::into_input`] to its engine.
    ///
    /// Defaults to a no-op, so a host that does not opt in behaves exactly as
    /// before.
    fn on_ime(&mut self, _surface: crate::SurfaceId, _event: ImeEvent) {}

    /// The focused text field's caret this frame in `surface`, in viewport
    /// space, or `None` when no text field has focus there (RFC-0040 §4). The
    /// platform thread reads it after each redraw to turn the IME on or off
    /// and to place its candidate window. A host usually answers from
    /// [`Engine::text_input`](crate::engine::Engine::text_input).
    ///
    /// Defaults to `None`: a host that does not opt in never enables the IME.
    fn text_input(&self, _surface: crate::SurfaceId) -> Option<crate::frame::TextInputState> {
        None
    }

    /// Text around the focused insertion point, if supplied by the view.
    fn surrounding_text(
        &self,
        _surface: crate::SurfaceId,
    ) -> Option<std::sync::Arc<crate::frame::SurroundingText>> {
        None
    }

    /// The pointer cursor this frame resolved for `surface` (RFC-0073 §4).
    /// The platform thread reads it after each redraw and tells the OS window
    /// only when it differs from the cursor last applied to that surface.
    ///
    /// Defaults to [`CursorIcon::Default`].
    fn cursor(&self, _surface: crate::SurfaceId) -> CursorIcon {
        CursorIcon::Default
    }

    /// Called with `true` when an assistive technology connects to the window
    /// and `false` when the last one goes (RFC-0042 §5). A host passes it on
    /// to its engine ([`Engine::set_access_active`](crate::engine::Engine::set_access_active)),
    /// which is what makes the logic thread start, or stop, building the
    /// accessibility tree.
    ///
    /// Defaults to a no-op: a host that does not opt in never has a tree.
    fn on_access_active(&mut self, _active: bool) {}

    /// The latest frame published for `surface`, from which the platform
    /// reads that surface's accessibility tree to send to the assistive
    /// technology (RFC-0042 §5, RFC-0068 §5): each surface has its own tree
    /// and the host keeps one adapter for each. A host usually answers from
    /// [`Engine::latest_frame_for`](crate::engine::Engine::latest_frame_for).
    ///
    /// Defaults to `None`: a host that does not opt in has no tree to send.
    fn access_frame(
        &self,
        _surface: crate::SurfaceId,
    ) -> Option<std::sync::Arc<crate::frame::RenderFrame>> {
        None
    }

    /// Called when an assistive technology asks a node of `surface`'s tree to
    /// act (RFC-0042 §5). A host usually passes it on to
    /// [`Engine::push_access_request_for`](crate::engine::Engine::push_access_request_for).
    ///
    /// Defaults to a no-op.
    fn on_access_request(
        &mut self,
        _surface: crate::SurfaceId,
        _request: crate::access::AccessRequest,
    ) {
    }

    /// Called on a trackpad-style scroll gesture at cursor position `(x, y)`
    /// of `surface`, with `(dx, dy)` the scroll delta in logical pixels
    /// (RFC-0012 §A loose end: `scroll`'s hardware origin). The same motion
    /// also arrives through [`on_wheel`](Self::on_wheel), which carries its
    /// [`GesturePhase`] and precision.
    ///
    /// Defaults to a no-op.
    fn on_scroll(&mut self, _surface: crate::SurfaceId, _dx: f32, _dy: f32, _x: f32, _y: f32) {}

    /// Called on a wheel event at cursor position `(x, y)` of `surface`, with
    /// `(dx, dy)` the delta (RFC-0012 §A loose end: `wheel`'s hardware
    /// origin), its [`GesturePhase`] and whether it is precise, pixel, deltas
    /// (RFC-0073 §3).
    ///
    /// Defaults to a no-op.
    #[allow(
        clippy::too_many_arguments,
        reason = "one call per OS wheel event, and the arguments are that event"
    )]
    fn on_wheel(
        &mut self,
        _surface: crate::SurfaceId,
        _dx: f32,
        _dy: f32,
        _x: f32,
        _y: f32,
        _phase: GesturePhase,
        _precise: bool,
    ) {
    }

    /// Called on a pinch at cursor position `(x, y)` of `surface` (RFC-0073
    /// §3), with `scale` the factor since the last event (`1.0` is no change)
    /// and the gesture's [`GesturePhase`].
    ///
    /// Defaults to a no-op.
    fn on_pinch(
        &mut self,
        _surface: crate::SurfaceId,
        _scale: f64,
        _phase: GesturePhase,
        _x: f32,
        _y: f32,
    ) {
    }

    /// Called on a rotation at cursor position `(x, y)` of `surface`
    /// (RFC-0073 §3), with `angle` the change in degrees since the last event,
    /// counterclockwise positive, and the gesture's [`GesturePhase`].
    ///
    /// Defaults to a no-op.
    fn on_rotate(
        &mut self,
        _surface: crate::SurfaceId,
        _angle: f64,
        _phase: GesturePhase,
        _x: f32,
        _y: f32,
    ) {
    }

    /// Called on a two-finger swipe at cursor position `(x, y)` of `surface`
    /// (RFC-0073 §3), with its direction, [`GesturePhase`] and `progress`
    /// (`0.0` to `1.0`, for an interactive transition that follows it).
    ///
    /// Defaults to a no-op.
    fn on_swipe(
        &mut self,
        _surface: crate::SurfaceId,
        _direction: SwipeDirection,
        _phase: GesturePhase,
        _progress: f64,
        _x: f32,
        _y: f32,
    ) {
    }

    /// Called on a smart zoom (a two-finger double tap on macOS, RFC-0073 §3)
    /// at `(x, y)` of `surface`.
    ///
    /// Defaults to a no-op.
    fn on_smart_zoom(&mut self, _surface: crate::SurfaceId, _x: f32, _y: f32) {}

    // ── Drag and drop (RFC-0073 §2) ─────────────────────────────────────

    /// A drop started hovering `surface` (RFC-0073 §2): what it carries, and
    /// where the pointer is. A host usually forwards it as an
    /// [`EventKind::DragOver`] input event with an [`InputPayload::Drop`].
    ///
    /// Defaults to a no-op.
    fn on_drag_entered(&mut self, _surface: crate::SurfaceId, _data: DropData) {}

    /// The drop that was hovering `surface` left it without being released.
    /// A host usually forwards it as an [`EventKind::DragLeave`] input event.
    ///
    /// Defaults to a no-op.
    fn on_drag_left(&mut self, _surface: crate::SurfaceId) {}

    /// A drop was released over `surface` (RFC-0073 §2): what it carries, and
    /// where the pointer is. A host usually forwards it as an
    /// [`EventKind::Drop`] input event with an [`InputPayload::Drop`].
    ///
    /// Defaults to a no-op.
    fn on_drop(&mut self, _surface: crate::SurfaceId, _data: DropData) {}

    /// `surface`'s window moved on the desktop (RFC-0073 §2): its new
    /// top-left corner in screen coordinates. A host usually forwards it as an
    /// [`EventKind::WindowPosition`] input event, so a drag that ends outside
    /// can report the screen point.
    ///
    /// Defaults to a no-op.
    fn on_window_moved(&mut self, _surface: crate::SurfaceId, _x: f64, _y: f64) {}

    /// Takes a pending OS drag-out request queued when a drag on a `drag_out`
    /// element left the window (RFC-0073 §2).
    ///
    /// Defaults to `None`.
    fn take_drag_out(&mut self) -> Option<DragOutRequest> {
        None
    }

    // ── Several surfaces (RFC-0068 §5) ──────────────────────────────────

    /// The platform's list of screens changed, or was first read (RFC-0068
    /// §4): a screen was connected, unplugged, moved or re-scaled. `screens`
    /// is in the order a program reads it (see
    /// [`ScreenInfo::sort`](crate::ScreenInfo::sort)). A host with no notion
    /// of screens, which is every host of a program with no `Panel` today,
    /// never calls it.
    fn on_screens(&mut self, _screens: Vec<crate::surface::ScreenInfo>) {}

    /// The surfaces whose frame the last [`on_redraw_round`](Self::on_redraw_round)
    /// actually presented, when the host can say. `None` (the default) means
    /// it cannot, and a backend that paces on frame callbacks takes every
    /// surface of the round to have been presented.
    fn take_presented(&mut self) -> Option<Vec<crate::SurfaceId>> {
        None
    }

    /// Takes the changes to the set of surfaces the logic thread queued, in
    /// order. A host of several windows asks when the frame waker woke it
    /// ([`Engine::drain_surface_changes`](crate::engine::Engine::drain_surface_changes)).
    ///
    /// Defaults to none, which is every program of one window.
    fn take_surface_changes(&mut self) -> Vec<crate::SurfaceChange> {
        Vec::new()
    }

    /// Takes the menu changes the logic thread queued, in order (RFC-0071
    /// §3). A host installs its native menu bar, or opens a context menu, to
    /// match them.
    ///
    /// Defaults to none, a host with no menus.
    fn take_menu_changes(&mut self) -> Vec<crate::menu::MenuChange> {
        Vec::new()
    }

    /// The platform's menu chose something (RFC-0071 §3): a `MenuItem` by its
    /// id, or a standard Edit command. A host passes it on as an
    /// [`InputEvent`] of [`EventKind::MenuCommand`], so the action runs on the
    /// logic thread in the next tick.
    ///
    /// Defaults to a no-op.
    fn on_menu_command(&mut self, _surface: crate::SurfaceId, _command: crate::menu::MenuCommand) {}

    /// Called when the host made a window for `surface`, with the `wgpu`
    /// surface of it (`size` is the window's own size, physical, and
    /// `transparent` whether it is to blend with what is behind it). The first
    /// one of a program is the engine's first surface
    /// ([`Engine::attach_first_surface`](crate::engine::Engine::attach_first_surface),
    /// which is why the `instance` is here); the rest go to
    /// [`Engine::add_surface`](crate::engine::Engine::add_surface).
    ///
    /// # Errors
    ///
    /// Whatever the engine says when it cannot draw into the surface; the host
    /// treats it as fatal.
    fn on_surface_created(
        &mut self,
        _instance: &wgpu::Instance,
        _surface: crate::SurfaceId,
        _wgpu_surface: wgpu::Surface<'static>,
        _size: WindowSize,
        _transparent: bool,
    ) -> Result<(), ByardError> {
        Ok(())
    }

    /// Called when the window of `surface` is gone. A host usually passes it
    /// to [`Engine::drop_surface`](crate::engine::Engine::drop_surface).
    fn on_surface_destroyed(&mut self, _surface: crate::SurfaceId) {}

    /// The version of the latest frame published for `surface`, `None` if
    /// there is none. A host of several windows compares it with the version
    /// it last drew to ask for a redraw of the surfaces that changed and no
    /// others.
    ///
    /// Defaults to `None`.
    fn frame_version(&self, _surface: crate::SurfaceId) -> Option<u64> {
        None
    }

    // ── Hidden surfaces (RFC-0072 §3) ───────────────────────────────────

    /// Called when `surface` changes visibility: occluded, minimised,
    /// app-hidden, Wayland frame-callback stalled, or visible again.
    ///
    /// A host forwards this to
    /// [`Engine::set_surface_visibility`](crate::engine::Engine::set_surface_visibility).
    /// Defaults to a no-op.
    fn on_surface_visibility(
        &mut self,
        _surface: crate::SurfaceId,
        _visibility: crate::SurfaceVisibility,
    ) {
    }

    /// The earliest instant at which a surface that is hidden, or has drawn
    /// nothing for a while, should let go of its GPU targets, or `None` when
    /// none has any to let go of (RFC-0072 §3).
    ///
    /// A `Wait`-mode event loop uses this to schedule a single wake-up
    /// (`WaitUntil`) instead of polling. Defaults to `None`.
    fn next_release_deadline(&self) -> Option<crate::time::Instant> {
        None
    }

    /// Earliest instant at which the host needs the event loop to wake even
    /// without OS events (for example, a compiled view's next timer deadline).
    ///
    /// Defaults to `None` (block indefinitely in `Wait` mode).
    fn next_wake_deadline(&self) -> Option<crate::time::Instant> {
        None
    }

    /// Releases the GPU targets of any surface that by `now` has been hidden, or
    /// at rest, for as long as it keeps them (RFC-0072 §3).
    ///
    /// A host forwards this to
    /// [`Engine::release_idle_surfaces`](crate::engine::Engine::release_idle_surfaces).
    /// Defaults to a no-op.
    fn release_idle_surfaces(&mut self, _now: crate::time::Instant) {}

    // ── Memory pressure (RFC-0072 §4) ───────────────────────────────────

    /// Called when the operating system reports memory pressure (`moderate` or
    /// `critical`) or a test injects one.
    ///
    /// A host forwards this to
    /// [`Engine::on_memory_pressure`](crate::engine::Engine::on_memory_pressure).
    /// Defaults to a no-op.
    fn on_memory_pressure(&mut self, _level: MemoryPressure) {}
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_key_is_spelt_short_or_as_the_platform_does() {
        assert_eq!(
            KeyModifiers::parse_chord("ArrowDown").map(|c| c.1),
            Ok("ArrowDown".to_string())
        );
        assert_eq!(
            KeyModifiers::parse_chord("down").map(|c| c.1),
            Ok("ArrowDown".to_string())
        );
    }

    use super::*;

    /// RFC-0073 §4: every keyword the language lists parses back to the same
    /// keyword, so the attribute's vocabulary and the platform type cannot
    /// drift apart.
    #[test]
    fn every_cursor_keyword_round_trips_through_the_enum() {
        for keyword in CursorIcon::KEYWORDS {
            let icon = CursorIcon::from_keyword(keyword).expect("listed keyword parses");
            assert_eq!(icon.as_keyword(), keyword);
        }
        assert_eq!(CursorIcon::from_keyword("flibber"), None);
    }

    /// Minimal `PlatformHost` that exercises only the trait's default
    /// methods, so the default `on_close_requested` body is covered without
    /// needing a real `wgpu`/window environment.
    struct DefaultsOnlyHost;

    impl PlatformHost for DefaultsOnlyHost {
        fn on_resume(
            &mut self,
            _instance: &wgpu::Instance,
            _surface: wgpu::Surface<'static>,
            _size: WindowSize,
            _waker: crate::relay::FrameWaker,
        ) -> Result<(), ByardError> {
            Ok(())
        }

        fn on_resize(&mut self, _surface: crate::SurfaceId, _size: WindowSize) {}

        fn on_redraw(&mut self, _surface: crate::SurfaceId) -> Result<(), ByardError> {
            Ok(())
        }
    }

    /// RFC-0068 §6: every event carries its surface, and the one implicit
    /// window is `MAIN`, which is also what a default event says.
    #[test]
    fn an_input_event_names_its_surface_and_defaults_to_the_main_one() {
        let event = InputEvent::new(
            crate::SurfaceId::default(),
            EventKind::Tap,
            (1.0, 2.0),
            (0.0, 0.0),
            None,
            0,
            KeyModifiers::default(),
        );
        assert_eq!(event.surface, crate::SurfaceId::MAIN);
        assert_eq!(event.button, None);
        assert_eq!(event.pointer, PointerId::MOUSE);
        assert_eq!(event.clicks, 0);
        assert_eq!(event.physical, PhysicalKey::Unidentified);
        assert!(!event.repeat);
        let elsewhere = InputEvent {
            surface: crate::SurfaceId::new(4),
            ..event.clone()
        };
        assert_ne!(elsewhere, event);
    }

    /// A host that says nothing about several windows is a host of one: no
    /// changes to apply, no frame to compare, nothing to create.
    #[test]
    fn a_host_that_says_nothing_about_surfaces_is_a_host_of_one_window() {
        let mut host = DefaultsOnlyHost;
        assert!(!host.is_multi_surface());
        assert_eq!(host.take_surface_changes().len(), 0);
        assert_eq!(host.take_menu_changes().len(), 0);
        host.on_menu_command(
            crate::SurfaceId::MAIN,
            crate::menu::MenuCommand::Edit(crate::menu::EditCommand::Copy),
        );
        assert_eq!(host.frame_version(crate::SurfaceId::MAIN), None);
        assert!(host.access_frame(crate::SurfaceId::new(1)).is_none());
    }

    /// A round of redraws is each surface's `on_redraw` unless the host draws
    /// them together, and every surface is attempted even if one fails.
    #[test]
    fn a_host_that_does_not_say_what_it_presented_leaves_the_backend_to_assume_all() {
        let mut host = DefaultsOnlyHost;
        assert_eq!(host.take_presented(), None);
        // And a host that has no screens takes the list and does nothing.
        host.on_screens(vec![crate::ScreenInfo::new("DP-1", 1920.0, 1080.0)]);
    }

    #[test]
    fn the_list_of_screens_is_an_event_that_is_not_positional() {
        assert!(!EventKind::Screens.is_positional());
        let payload = InputPayload::Screens(vec![crate::ScreenInfo::new("DP-1", 1.0, 1.0)]);
        assert_eq!(payload.clone(), payload);
    }

    #[test]
    fn a_round_of_redraws_defaults_to_one_redraw_each_and_reports_the_first_error() {
        struct Failing(Vec<u32>);
        impl PlatformHost for Failing {
            fn on_resume(
                &mut self,
                _: &wgpu::Instance,
                _: wgpu::Surface<'static>,
                _: WindowSize,
                _: crate::relay::FrameWaker,
            ) -> Result<(), ByardError> {
                Ok(())
            }
            fn on_resize(&mut self, _: crate::SurfaceId, _: WindowSize) {}
            fn on_redraw(&mut self, surface: crate::SurfaceId) -> Result<(), ByardError> {
                self.0.push(surface.index());
                if surface.index() == 1 {
                    Err(ByardError::RenderSurface("one".to_string()))
                } else {
                    Ok(())
                }
            }
        }
        let mut host = Failing(Vec::new());
        let ids = [1, 2].map(crate::SurfaceId::new);
        let result = host.on_redraw_round(&ids);
        assert_eq!(host.0, [1, 2], "the second is drawn after the first fails");
        assert!(result.is_err());
    }

    #[test]
    fn on_close_requested_defaults_to_true() {
        let mut host = DefaultsOnlyHost;
        assert!(host.on_close_requested(crate::SurfaceId::MAIN));
    }

    #[test]
    fn on_pointer_input_default_is_a_no_op() {
        let mut host = DefaultsOnlyHost;
        // Must not panic for any button/state combination.
        let main = crate::SurfaceId::MAIN;
        host.on_pointer_input(
            main,
            PointerButton::Left,
            PointerState::Pressed,
            0.0,
            0.0,
            PointerId::MOUSE,
        );
        host.on_pointer_input(
            main,
            PointerButton::Other(7),
            PointerState::Released,
            10.0,
            20.0,
            PointerId(3),
        );
        host.on_cursor_moved(main, 15.0, 25.0);
    }

    #[test]
    fn on_scroll_and_on_wheel_defaults_are_no_ops() {
        let mut host = DefaultsOnlyHost;
        // Must not panic for any delta/position combination.
        host.on_scroll(crate::SurfaceId::MAIN, 1.0, -2.0, 10.0, 20.0);
        host.on_wheel(
            crate::SurfaceId::MAIN,
            0.0,
            3.0,
            30.0,
            40.0,
            GesturePhase::Began,
            false,
        );
        host.on_wheel(
            crate::SurfaceId::MAIN,
            2.0,
            -1.0,
            30.0,
            40.0,
            GesturePhase::Momentum,
            true,
        );
    }

    /// RFC-0073 §3: the gesture callbacks are all optional, so a host that
    /// does not care about gestures implements none of them.
    #[test]
    fn gesture_callbacks_default_to_no_ops() {
        let mut host = DefaultsOnlyHost;
        host.on_pinch(crate::SurfaceId::MAIN, 1.2, GesturePhase::Changed, 1.0, 2.0);
        host.on_rotate(crate::SurfaceId::MAIN, -15.0, GesturePhase::Ended, 1.0, 2.0);
        host.on_swipe(
            crate::SurfaceId::MAIN,
            SwipeDirection::Right,
            GesturePhase::Began,
            0.25,
            1.0,
            2.0,
        );
        host.on_smart_zoom(crate::SurfaceId::MAIN, 3.0, 4.0);
    }

    #[test]
    fn a_gesture_phase_and_direction_read_as_the_words_byld_compares() {
        assert_eq!(GesturePhase::default(), GesturePhase::Changed);
        for (phase, word) in [
            (GesturePhase::Began, "began"),
            (GesturePhase::Changed, "changed"),
            (GesturePhase::Ended, "ended"),
            (GesturePhase::Cancelled, "cancelled"),
            (GesturePhase::Momentum, "momentum"),
        ] {
            assert_eq!(phase.as_str(), word);
        }
        for (direction, word) in [
            (SwipeDirection::Left, "left"),
            (SwipeDirection::Right, "right"),
            (SwipeDirection::Up, "up"),
            (SwipeDirection::Down, "down"),
        ] {
            assert_eq!(direction.as_str(), word);
        }
    }

    /// RFC-0073 §3: a gesture happens where the pointer is, so it is routed by
    /// position like a wheel, and a smart zoom is a gesture too.
    #[test]
    fn gestures_are_positional_events() {
        for kind in [
            EventKind::Pinch,
            EventKind::Rotate,
            EventKind::Swipe,
            EventKind::SmartZoom,
        ] {
            assert!(kind.is_positional(), "{kind:?}");
            assert!(kind.is_gesture(), "{kind:?}");
        }
        assert!(EventKind::Wheel.is_positional());
        assert!(!EventKind::Wheel.is_gesture());
        assert!(!EventKind::KeyDown.is_positional());
    }

    /// The payloads are plain data, readable without any windowing crate.
    #[test]
    fn gesture_payloads_are_comparable_and_debuggable() {
        let pinch = InputPayload::Pinch {
            scale: 1.5,
            phase: GesturePhase::Changed,
        };
        assert_eq!(pinch.clone(), pinch);
        let _ = format!("{pinch:?}");
        assert_ne!(
            pinch,
            InputPayload::Pinch {
                scale: 0.5,
                phase: GesturePhase::Changed
            }
        );
        let swipe = InputPayload::Swipe {
            direction: SwipeDirection::Left,
            phase: GesturePhase::Momentum,
            progress: 0.75,
        };
        assert_eq!(swipe.clone(), swipe);
        let _ = format!("{swipe:?}");
    }

    /// RFC-0073 §3: an event's phase and precision come from its payload,
    /// whatever kind of gesture it is.
    #[test]
    fn an_events_gesture_phase_and_precision_come_from_its_payload() {
        let with = |kind, payload| InputEvent {
            kind,
            payload,
            ..InputEvent::default()
        };
        let wheel = with(
            EventKind::Wheel,
            Some(InputPayload::Wheel {
                phase: GesturePhase::Momentum,
                precise: true,
            }),
        );
        assert_eq!(wheel.gesture(), (GesturePhase::Momentum, true));
        let pinch = with(
            EventKind::Pinch,
            Some(InputPayload::Pinch {
                scale: 1.1,
                phase: GesturePhase::Began,
            }),
        );
        assert_eq!(pinch.gesture(), (GesturePhase::Began, false));
        assert_eq!(
            with(EventKind::Scroll, None).gesture(),
            (GesturePhase::Changed, true)
        );
        assert_eq!(
            with(EventKind::Tap, None).gesture(),
            (GesturePhase::Changed, false)
        );
    }

    /// A click count follows presses that are one gesture and starts over
    /// when the press is too late or too far (RFC-0069 §10c).
    #[test]
    fn clicks_count_until_the_gesture_breaks() {
        let mut clicks = ClickCount::default();
        assert_eq!(clicks.count(), 0, "nothing pressed yet");
        assert_eq!(clicks.press(1000, (10.0, 10.0)), 1);
        assert_eq!(clicks.press(1100, (12.0, 11.0)), 2, "a double click");
        assert_eq!(clicks.press(1200, (10.0, 10.0)), 3, "and a triple");
        assert_eq!(clicks.press(2000, (10.0, 10.0)), 1, "too late to be one");
        assert_eq!(clicks.press(2010, (100.0, 10.0)), 1, "too far to be one");
    }

    #[test]
    fn pointer_button_and_state_are_copy_clone_eq_and_debug() {
        let a = PointerButton::Left;
        let b = a; // Copy
        assert_eq!(a, b);
        assert_ne!(PointerButton::Left, PointerButton::Right);
        assert_eq!(PointerButton::Other(3), PointerButton::Other(3));
        assert_ne!(PointerButton::Other(3), PointerButton::Other(4));
        let _ = format!("{a:?}");

        let pressed = PointerState::Pressed;
        assert_ne!(pressed, PointerState::Released);
        let _ = format!("{pressed:?}");
    }

    #[test]
    fn a_dev_chord_is_mod_plus_shift_and_mod_is_platform_specific() {
        // The chord exists so it cannot collide with text entry in the app
        // under test, which a bare function key can.
        let mods = KeyModifiers {
            shift: true,
            meta: cfg!(target_os = "macos"),
            ctrl: !cfg!(target_os = "macos"),
            alt: false,
        };
        assert!(mods.is_dev_chord());
        assert!(
            !KeyModifiers {
                shift: false,
                ..mods
            }
            .is_dev_chord()
        );
        assert!(!KeyModifiers::default().is_dev_chord());
    }

    /// `E` is what Shift+E types, and `e` is the key of `mod+shift+e`.
    #[test]
    fn a_key_of_a_chord_is_named_as_the_chord_is_written() {
        let mut keys = ChordKeys::default();
        let mut name = |code, pressed, chord: &str, typed: &str, written| {
            let (mods, _) = KeyModifiers::parse_chord(chord).unwrap();
            let key = PhysicalKey::Code(code);
            keys.name(key, pressed, mods, typed.to_string(), || written)
        };
        assert_eq!(name(1, true, "mod+shift+e", "E", Some('e')), "e");
        // Let go once Mod was, it is still the key that was pressed.
        assert_eq!(name(1, false, "shift+e", "E", Some('e')), "e");
        assert_eq!(name(2, true, "mod+shift+]", "}", Some(']')), "]");
        assert_eq!(name(2, false, "shift+]", "}", Some(']')), "]");
        // A host that cannot say what is written on the key.
        assert_eq!(name(1, true, "mod+shift+e", "E", None), "e");
        // What types is what it types.
        assert_eq!(name(3, true, "shift+e", "E", Some('e')), "E");
        assert_eq!(name(3, false, "shift+e", "E", Some('e')), "E");
        assert_eq!(
            name(4, true, "mod+shift+Left", "ArrowLeft", None),
            "ArrowLeft"
        );
    }

    #[test]
    fn function_keys_are_named_as_the_platform_names_them() {
        assert_eq!(KeyChord::parse("F5").unwrap().key, "F5");
        assert_eq!(KeyChord::parse("f11").unwrap().key, "F11");
        assert_eq!(KeyChord::parse("shift+F24").unwrap().key, "F24");
        assert_eq!(KeyChord::parse("mod+f").unwrap().key, "f");
        assert!(KeyChord::parse("F25").is_err());
        assert!(KeyChord::parse("F0").is_err());
        assert_eq!(KeyChord::parse("F5").unwrap().label(), "F5");
    }

    #[test]
    fn a_chord_is_written_as_it_is_read() {
        for written in [
            "mod+shift+k",
            "mod+alt+Left",
            "alt+1",
            "mod+Space",
            "mod++",
            "+",
            "F5",
            "mod+PageUp",
        ] {
            assert_eq!(KeyChord::parse(written).unwrap().written(), written);
        }
    }

    #[test]
    fn a_chord_is_modifiers_then_a_key_and_names_the_key_as_a_platform_does() {
        let (mods, key) = KeyModifiers::parse_chord("shift+Left").unwrap();
        assert_eq!(
            (mods, key.as_str()),
            (
                KeyModifiers {
                    shift: true,
                    ..KeyModifiers::default()
                },
                "ArrowLeft"
            )
        );
        let (mods, key) = KeyModifiers::parse_chord("mod+a").unwrap();
        assert!(mods.mod_held() && !mods.shift);
        assert_eq!(key, "a");
        let (mods, key) = KeyModifiers::parse_chord("ctrl+Shift+DELETE").unwrap();
        assert!(mods.ctrl && mods.shift && !mods.alt);
        assert_eq!(key, "Delete");
        let (mods, key) = KeyModifiers::parse_chord("Home").unwrap();
        assert_eq!((mods, key.as_str()), (KeyModifiers::default(), "Home"));
        assert_eq!(KeyModifiers::parse_chord("mod++").unwrap().1, "+");
        assert_eq!(KeyModifiers::parse_chord("+").unwrap().1, "+");
        assert_eq!(KeyModifiers::parse_chord("space").unwrap().1, " ");
        for (given, name) in [
            ("PageUp", "PageUp"),
            ("pagedown", "PageDown"),
            ("Insert", "Insert"),
            ("home", "Home"),
            ("END", "End"),
        ] {
            assert_eq!(KeyModifiers::parse_chord(given).unwrap().1, name);
        }
        let err = KeyModifiers::parse_chord("Flibber").unwrap_err();
        assert!(err.contains("PageUp") && err.contains("Insert"), "{err}");
    }

    #[test]
    fn a_chord_that_names_nothing_it_knows_is_refused_with_the_word_that_failed() {
        let err = KeyModifiers::parse_chord("hyper+a").unwrap_err();
        assert!(err.contains("hyper"), "{err}");
        let err = KeyModifiers::parse_chord("shift+Flibber").unwrap_err();
        assert!(err.contains("Flibber"), "{err}");
        assert!(KeyModifiers::parse_chord("").is_err());
    }

    #[test]
    fn a_key_chord_parses_matches_and_labels_for_a_menu() {
        let chord = KeyChord::parse("mod+shift+t").expect("a chord");
        assert!(chord.matches(chord.mods, "t"));
        assert!(!chord.matches(chord.mods, "y"));
        assert!(!chord.matches(KeyModifiers::default(), "t"));
        let label = chord.label();
        assert!(label.contains("Shift") && label.ends_with('T'), "{label}");
        assert_eq!(
            KeyChord::parse("Escape").expect("a chord").label(),
            "Escape"
        );
        assert_eq!(KeyChord::parse("space").expect("a chord").label(), "Space");
        // The key is named as the platform reports it, so `Left` is `ArrowLeft`.
        assert_eq!(
            KeyChord::parse("ctrl+Left").expect("a chord").label(),
            "Ctrl+ArrowLeft"
        );
        assert!(KeyChord::parse("Flibber").is_err());
    }

    #[test]
    fn window_size_is_copy_clone_eq_and_debug() {
        let a = WindowSize {
            width: 800,
            height: 600,
            scale_factor: 2.0,
            refresh_rate_mhz: Some(120_000),
        };
        let b = a; // Copy
        assert_eq!(a, b);

        let c = WindowSize { width: 801, ..a };
        assert_ne!(a, c);

        // Debug must not panic.
        let _ = format!("{a:?}");
    }

    /// RFC-0073 §2: one payload says what a drop carried, by kind.
    #[test]
    fn a_drop_says_what_it_carries() {
        let mut data = DropData::default();
        assert!(data.is_empty());
        for kind in [
            DropKind::Files,
            DropKind::Urls,
            DropKind::Text,
            DropKind::Image,
        ] {
            assert!(!data.has(kind));
        }
        data.files.push("a.txt".into());
        assert!(data.has(DropKind::Files) && !data.is_empty());
        data.urls.push("https://byard.dev".into());
        data.text = Some("hi".into());
        data.image = Some(vec![1, 2, 3]);
        for kind in [
            DropKind::Files,
            DropKind::Urls,
            DropKind::Text,
            DropKind::Image,
        ] {
            assert!(data.has(kind), "{kind:?}");
        }
        // The keywords the language writes are the ones the kinds answer to.
        for kind in [
            DropKind::Files,
            DropKind::Urls,
            DropKind::Text,
            DropKind::Image,
        ] {
            assert_eq!(DropKind::from_keyword(kind.keyword()), Some(kind));
            assert_eq!(
                DropKind::from_keyword(&format!(".{}", kind.keyword())),
                Some(kind)
            );
        }
        assert_eq!(DropKind::from_keyword("nonsense"), None);
    }

    /// RFC-0073 §2: a drop happens at a place, a window move does not, and a
    /// hovering drop is continuous.
    #[test]
    fn drag_and_drop_events_say_where_they_happen() {
        assert!(EventKind::DragOver.is_positional() && EventKind::DragOver.is_continuous());
        assert!(EventKind::Drop.is_positional() && !EventKind::Drop.is_continuous());
        assert!(EventKind::DragLeave.is_positional());
        assert!(!EventKind::WindowPosition.is_positional());
    }
}
