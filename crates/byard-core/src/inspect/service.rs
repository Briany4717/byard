//! What an inspect server asks a running app's logic thread, and what the
//! logic thread answers (RFC-0077 §3 to §6).
//!
//! The frame record of [`super::FrameRecord`] flows one way, every recorded
//! frame. These flow on request: the server sends a [`Request`] when a client
//! asks for something only the interpreter can answer (an element's layout
//! and style, picking, the outline in the window), and the logic thread
//! answers with an [`Answer`] when it has it. Both are carried by the
//! [`InspectChannel`](super::InspectChannel): a request wakes the logic thread
//! and an answer wakes the server, and neither side ever waits on the other.
//!
//! Nothing here is sent or computed while no client asks: the logic thread
//! looks for requests with one relaxed load a frame, and only when inspect
//! is enabled.

use super::FileSpan;
use super::state::{CallEvent, InstanceState, Page, PageRequest, VarWrite};
use super::telemetry::{FaultEvent, PressureEvent, Reading, ReloadEvent};

/// What the server asks the logic thread.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// The elements, by `uid`, whose layout and style a client watches. Each
    /// is answered with an [`Answer::Element`] on the next recorded frame
    /// and again whenever its layout or style changes. Empty stops it.
    Watch(Vec<u32>),
    /// Outline these elements in the app's window.
    Highlight(Highlight),
    /// Turns picking on or off: while on, pointer moves and presses over the
    /// window are answered with [`Answer::Pointer`] and not delivered to the
    /// app, and `Escape` ends it ([`Answer::PickEnded`]).
    Pick(bool),
    /// The view instances whose bindings a client watches, `0` for the root
    /// view. Each is answered with an [`Answer::State`] on the next frame and
    /// again on every frame in which one of its values changed. Empty stops
    /// it.
    State(Vec<u32>),
    /// Write a `var` at the start of the next tick, as an action would.
    /// Answered with [`Answer::Wrote`].
    Write(Box<VarWrite>),
    /// The next page of a long value: answered with [`Answer::Page`].
    More(Box<PageRequest>),
    /// Turns the call log on or off: while on, each controller call is
    /// answered with [`Answer::Call`] events.
    Calls(bool),
}

/// What the app outlines in its window, as a layer above everything it draws
/// (RFC-0077 §4).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Highlight {
    /// The elements outlined in the accent colour, with a label naming each
    /// and its size, by `uid`.
    pub uids: Vec<u32>,
    /// Whether the first of them also has its padding and its gaps tinted,
    /// as browsers' developer tools draw them.
    pub layout: bool,
}

impl Highlight {
    /// Whether nothing is outlined.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.uids.is_empty()
    }
}

/// What the logic thread answers.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// The layout and resolved style of a watched element.
    Element(Box<ElementDetail>),
    /// Where the pointer is over the window while picking, in logical pixels,
    /// and whether it was pressed there (which picks).
    Pointer {
        /// The pointer's position.
        x: f32,
        /// See `x`.
        y: f32,
        /// Pressed: the element under it is picked.
        press: bool,
    },
    /// Picking ended in the app's window (`Escape`).
    PickEnded,
    /// The bindings of a watched view instance.
    State(Box<InstanceState>),
    /// A `var` write was applied, or why it was not.
    Wrote {
        /// The request it answers.
        id: u64,
        /// Why it was refused, or `None` when it was written.
        refused: Option<String>,
    },
    /// A page of a long value.
    Page(Box<Page>),
    /// Something happened to a controller call.
    Call(Box<CallEvent>),
    /// A reading of the frames, while a tool watches telemetry.
    Telemetry(Box<Reading>),
    /// The program was reloaded, while a tool watches telemetry.
    Reload(Box<ReloadEvent>),
    /// The program faulted, while a tool watches telemetry.
    Fault(Box<FaultEvent>),
    /// The system asked for memory back, while a tool watches telemetry.
    Pressure(PressureEvent),
}

/// One element's layout and resolved style (RFC-0077 §3, "Layout and resolved
/// style").
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ElementDetail {
    /// The element.
    pub uid: u32,
    /// What the layout engine was given and what it worked out.
    pub layout: LayoutDetail,
    /// Each property that applies, with the tier that set it.
    pub style: Vec<StyleEntry>,
    /// The interaction states the element is in (`hover`, `pressed`, …).
    pub states: Vec<String>,
}

/// An element's layout: the inputs the layout engine was given, as `name`
/// and value, and its outputs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutDetail {
    /// The inputs that are not the engine's defaults, as `(name, value)`:
    /// `direction`, `grow`, `basis`, `width`, `gap` and the rest.
    pub inputs: Vec<(&'static str, String)>,
    /// The position in its parent, in logical pixels.
    pub location: [f32; 2],
    /// The size it took.
    pub size: [f32; 2],
    /// The size of what it holds, larger than `size` when it overflows.
    pub content: [f32; 2],
    /// `[top, right, bottom, left]`, resolved.
    pub padding: [f32; 4],
    /// `[top, right, bottom, left]`, resolved.
    pub border: [f32; 4],
    /// `[top, right, bottom, left]`, resolved.
    pub margin: [f32; 4],
}

/// Which of RFC-0016's tiers set a property.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tier {
    /// The theme's default for the element.
    Theme,
    /// A style spread into the element (`..card`).
    Style,
    /// An `on <state>` block that is active now.
    State,
    /// Written on the element itself.
    Inline,
}

impl Tier {
    /// The tier's name on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Theme => "theme",
            Self::Style => "style",
            Self::State => "state",
            Self::Inline => "inline",
        }
    }
}

/// One property of an element's resolved style.
#[derive(Clone, Debug, PartialEq)]
pub struct StyleEntry {
    /// The property (`bg`, `p`, `color`).
    pub name: String,
    /// Its value, as text.
    pub value: String,
    /// The tier that set it.
    pub tier: Tier,
    /// For [`Tier::State`], the block's states (`hover`, `focused+hover`).
    pub state: Option<String>,
    /// Where the value is written, or `None` for a theme default.
    pub span: Option<FileSpan>,
}
