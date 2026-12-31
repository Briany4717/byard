//! What an element is besides what it draws: what it answers to, and what a
//! reader is told of it.

use std::fmt::Arguments;
use std::ops::Range;

use byard_core::access::{AccessLive, AccessPosition, AccessRole, Declared};

use super::scene::{Tree, Words};

/// What an element answers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A press let go where it began.
    Tap,
    /// Two of them, one right after the other.
    DoubleTap,
    /// A press held where it began.
    LongPress,
    /// A secondary click or a held press on a context menu owner.
    Context,
    /// A secondary pointer press on this element.
    Secondary,
    /// The pointer came over it or over something in it.
    Enter,
    /// The pointer left it and all that is in it.
    Leave,
    /// It was given the keyboard.
    Focus,
    /// The keyboard went elsewhere.
    Blur,
    /// The keyboard came to it or to something in it.
    FocusIn,
    /// The keyboard left it and all that is in it.
    FocusOut,
    /// A press began on it.
    Down,
    /// A press was let go on it.
    Up,
    /// The pointer moved over it.
    Move,
    /// A wheel or trackpad scrolled over it.
    Wheel,
    /// Two fingers changed their separation.
    Pinch,
    /// Two fingers turned.
    Rotate,
    /// Two fingers moved together.
    Swipe,
    /// Two fingers tapped twice.
    SmartZoom,
    /// A press that began on it went far enough to be a drag.
    DragStart,
    /// The pointer moved in one.
    Drag,
    /// One was let go.
    DragEnd,
    /// The active drag crossed the window boundary for the first time.
    DragOut,
    /// A compatible offer moved over the element.
    DragOver,
    /// The offer left or was released.
    DragLeave,
    /// An accepted offer was released.
    Drop,
    /// A key went down while it has the keyboard.
    KeyDown,
    /// A whole key chord went down while it has the keyboard.
    Chord,
    /// One came up.
    KeyUp,
    /// A press beside a layer, or Escape, asks it to go.
    Dismiss,
}

impl Event {
    /// Whether it begins with a press, which only one element has.
    pub(super) const fn is_press(self) -> bool {
        matches!(
            self,
            Self::Tap
                | Self::DoubleTap
                | Self::LongPress
                | Self::Down
                | Self::Up
                | Self::DragStart
                | Self::Drag
                | Self::DragEnd
                | Self::DragOut
        )
    }
}

/// What an event hands over. Lengths are logical pixels, in the space the
/// element was laid out in.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Details<'a> {
    /// Where the pointer is, from the top left corner of the element, or where
    /// one that was measured is in the one it is inside of.
    pub x: f64,
    /// The same down.
    pub y: f64,
    /// How wide the element is.
    pub width: f64,
    /// How tall.
    pub height: f64,
    /// How far the pointer went since the press.
    pub dx: f64,
    /// The same down.
    pub dy: f64,
    /// Whether the wheel deltas are in pixels.
    pub precise: bool,
    /// The gesture phase.
    pub phase: &'static str,
    /// The direction of a swipe.
    pub direction: &'static str,
    /// The pinch scale, rotation in degrees or swipe progress.
    pub amount: f64,
    /// The drag ended outside the window.
    pub outside: bool,
    /// Horizontal release position in logical screen pixels.
    pub screen_x: f64,
    /// Vertical release position in logical screen pixels.
    pub screen_y: f64,
    /// Paths from an incoming drag.
    pub files: &'a [String],
    /// Links from an incoming drag.
    pub urls: &'a [String],
    /// Plain text from an incoming drag.
    pub text: Option<&'a str>,
    /// The image bytes while handling a drag.
    pub image: Option<&'a [u8]>,
    /// The key.
    pub key: &'a str,
}

/// An element, by what the generated view numbers it with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// One that runs actions, by the first of them.
    Action(usize),
    /// One that holds a value.
    Control(usize),
}

/// The elements the pointer and the keyboard are on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Touch {
    /// The one the pointer is over.
    pub hovered: Option<Target>,
    /// The one a press, or the key that presses it, began on.
    pub pressed: Option<Target>,
    /// The one that has the keyboard.
    pub focused: Option<Target>,
    /// Whether that one shows it, which it does when a key brought it there.
    pub focus_visible: bool,
    /// Whether the press that is held is a drag.
    pub dragging: bool,
    /// The element under a compatible incoming drag.
    pub drop_target: Option<Target>,
}

/// What comes with an element, given right before it. The words of the
/// language stand for themselves: `role: Some("tab_list")`.
#[derive(Clone, Copy, Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct Area<'a> {
    /// The element from one frame to the next, when it is more than told of.
    pub id: Option<usize>,
    /// The action to run when it is given another place or size.
    pub measured: Option<usize>,
    /// Whether it takes input.
    pub enabled: bool,
    /// Whether the view asks for this element to have keyboard focus.
    pub focused: Option<bool>,
    /// Whether this element requests initial focus on mount.
    pub autofocus: bool,
    /// Whether it is drawn another way under the pointer or a press.
    pub tracked: bool,
    /// Accepted drop kinds in order of files, URLs, text and image.
    pub drop_accept: [bool; 4],
    /// A press on unoccupied space moves the window.
    pub drag_region: bool,
    /// Whether the pointer goes through it and all that is in it.
    pub through: bool,
    /// Whether what is in it is told on its own, though its role is one that is
    /// named by the text inside: a screen under a tab.
    pub apart: bool,
    /// What a reader calls it.
    pub role: Option<&'static str>,
    /// Whether a reader is told nothing of it or of what is in it.
    pub hidden: bool,
    /// Its name.
    pub label: Option<Arguments<'a>>,
    /// More about it.
    pub description: Option<Arguments<'a>>,
    /// What it holds.
    pub value: Option<Arguments<'a>>,
    /// Whether it is on.
    pub checked: Option<bool>,
    /// Whether it is neither on nor off.
    pub mixed: bool,
    /// Whether it is the chosen one.
    pub selected: bool,
    /// Whether what it opens is open.
    pub expanded: Option<bool>,
    /// Whether a reader is told it takes no input.
    pub disabled: bool,
    /// How soon a change in it is told.
    pub live: Option<&'static str>,
    /// The least and the most it holds, and by how much it moves.
    pub range: [Option<f64>; 3],
    /// Logical set size, 1-based set position, depth, and table counts/indices.
    pub position: [Option<usize>; 7],
}

impl Default for Area<'_> {
    fn default() -> Self {
        Self {
            id: None,
            measured: None,
            enabled: true,
            focused: None,
            autofocus: false,
            tracked: false,
            drop_accept: [false; 4],
            drag_region: false,
            through: false,
            apart: false,
            role: None,
            hidden: false,
            label: None,
            description: None,
            value: None,
            checked: None,
            mixed: false,
            selected: false,
            expanded: None,
            disabled: false,
            live: None,
            range: [None; 3],
            position: [None; 7],
        }
    }
}

/// An [`Area`] a tree keeps, with its words among the tree's.
#[allow(clippy::struct_excessive_bools)]
pub(super) struct Kept {
    pub autofocus: bool,
    pub id: Option<usize>,
    /// Its handlers among the tree's.
    pub on: Range<usize>,
    pub measured: Option<usize>,
    pub enabled: bool,
    pub focused: Option<bool>,
    pub tracked: bool,
    /// Accepted drop kinds in order of files, URLs, text and image.
    pub drop_accept: [bool; 4],
    /// A press on unoccupied space moves the window.
    pub drag_region: bool,
    pub through: bool,
    pub apart: bool,
    pub role: Option<AccessRole>,
    pub hidden: bool,
    pub label: Option<Words>,
    description: Option<Words>,
    value: Option<Words>,
    checked: Option<bool>,
    mixed: bool,
    selected: bool,
    expanded: Option<bool>,
    disabled: bool,
    live: Option<AccessLive>,
    range: [Option<f64>; 3],
    position: [Option<usize>; 7],
}

impl Kept {
    /// What it says over what its element says by itself.
    pub fn declared(&self, tree: &Tree) -> Declared {
        let text = |words: Option<Words>| words.map(|words| tree.text(words).to_owned());
        Declared {
            description: text(self.description),
            value: text(self.value),
            checked: self.checked,
            mixed: self.mixed,
            selected: self.selected,
            expanded: self.expanded,
            disabled: self.disabled,
            live: self.live,
            range: self.range,
            position: AccessPosition::from_raw(self.position),
        }
    }

    pub fn chosen(&self) -> bool {
        self.selected || self.checked == Some(true)
    }

    /// Whether the text it holds is said to be another.
    pub fn says_value(&self) -> bool {
        self.value.is_some()
    }
}

impl Tree {
    /// Keeps `area` for the element that comes next, and the action of each
    /// event `on` it.
    pub fn keep(&mut self, area: &Area<'_>, on: impl IntoIterator<Item = (Event, usize)>) -> usize {
        let from = self.handlers.len();
        self.handlers.extend(on);
        let on = from..self.handlers.len();
        self.has_drag_regions |= area.drag_region;
        let kept = Kept {
            id: area.id,
            on,
            measured: area.measured,
            enabled: area.enabled,
            focused: area.focused,
            autofocus: area.autofocus,
            tracked: area.tracked,
            drop_accept: area.drop_accept,
            drag_region: area.drag_region,
            through: area.through,
            apart: area.apart,
            role: area.role.and_then(AccessRole::from_keyword),
            hidden: area.hidden,
            label: area.label.map(|words| self.say(words)),
            description: area.description.map(|words| self.say(words)),
            value: area.value.map(|words| self.say(words)),
            checked: area.checked,
            mixed: area.mixed,
            selected: area.selected,
            expanded: area.expanded,
            disabled: area.disabled,
            live: area.live.map(|word| match word {
                "polite" => AccessLive::Polite,
                "assertive" => AccessLive::Assertive,
                _ => AccessLive::Off,
            }),
            range: area.range,
            position: area.position,
        };
        self.areas.push(kept);
        self.areas.len() - 1
    }
}
