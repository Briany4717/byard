//! Typed editor attributes shared by the interpreter and compiled views.
use crate::code::highlight::{PLAIN, Style};
use crate::code::{Hang, Severity};
use crate::frame::{RenderFrame, Transform};
/// How the caret is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Caret {
    /// A line before the character.
    #[default]
    Bar,
    /// Over the character.
    Block,
    /// A line under it.
    Underline,
    /// A line round it.
    Hollow,
}

/// Which spaces are drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Whitespace {
    #[default]
    None,
    /// Those that are selected.
    Selection,
    /// Those at the end of a line.
    Trailing,
    /// All but one alone between two words.
    Boundary,
    All,
}

/// How far past the last line the text goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Past {
    /// A third of the view.
    #[default]
    Third,
    None,
    /// As many lines as are kept round the caret.
    Margin,
    /// Until the last line is the first in view.
    Page,
}

/// When the scroll bars are drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Bars {
    #[default]
    Always,
    /// While the pointer is over the editor.
    Auto,
    Never,
}

/// Where a line that is too long goes on in the next row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wrap {
    #[default]
    None,
    /// At the editor's edge.
    Edge,
    /// At `wrap_column`.
    Column,
    /// At the first of both.
    Bounded,
}

/// What of the document is marked beside the scroll bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BarMarks {
    pub found: bool,
    pub caret: bool,
    /// The marks as serious as this one, and more.
    pub problems: Option<Severity>,
}

impl BarMarks {
    #[must_use]
    pub const fn any(self) -> bool {
        self.found || self.caret || self.problems.is_some()
    }
}

/// What the attributes ask, besides the colours and the font.
// Each is an attribute of its own.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, PartialEq)]
#[cfg_attr(test, derive(Default))]
pub struct Look {
    pub numbers: bool,
    /// Whether the lines are counted from the caret's.
    pub relative: bool,
    /// The digits the numbers have room for at least.
    pub digits: usize,
    /// The room after the numbers.
    pub extra: f32,
    pub caret: Caret,
    pub blink: bool,
    pub glide: bool,
    pub guide_width: f32,
    pub guide_active_width: f32,
    pub whitespace: Whitespace,
    /// What is drawn for a space and a tab, a dot and an arrow when `None`.
    pub space_mark: Option<String>,
    pub tab_mark: Option<String>,
    pub rulers: Vec<usize>,
    pub selection_radius: f32,
    pub sticky: usize,
    pub past: Past,
    /// The lines and columns kept in sight round the caret.
    pub margin: (usize, usize),
    pub bars: Bars,
    pub bar_marks: BarMarks,
    pub wrap: Wrap,
    pub wrap_column: usize,
    pub hang: Hang,
    /// How many columns of the code the small picture of it shows, 0 for none.
    pub minimap: usize,
    /// The marks as serious as this one are drawn, and more serious ones.
    pub marks: Option<Severity>,
    /// Whether a mark's message is written after its line.
    pub mark_text: bool,
}

/// What an editor's handlers have to know of it.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(test, derive(Default))]
pub struct Feel {
    pub read_only: bool,
    pub completing: bool,
    /// Whether what is selected can be dragged somewhere else.
    pub drag_text: bool,
    pub past: Past,
    pub margin: usize,
    pub bars: Bars,
    /// By how much what the wheel says is made more, and with Alt held.
    pub speed: f32,
    pub speed_alt: f32,
}

/// The colours an editor draws with.
#[cfg_attr(test, derive(Default))]
pub struct Palette {
    pub plain: [f32; 4],
    pub syntax: [Option<[f32; 4]>; 11],
    pub gutter: [f32; 4],
    pub gutter_active: [f32; 4],
    pub gutter_line: Option<[f32; 4]>,
    pub current_line: Option<[f32; 4]>,
    pub selection: [f32; 4],
    pub same: Option<[f32; 4]>,
    pub caret: [f32; 4],
    pub found: [f32; 4],
    pub found_current: [f32; 4],
    pub marks: [[f32; 4]; 3],
    pub scrollbar: [f32; 4],
    pub sticky_bg: [f32; 4],
    pub guide: Option<[f32; 4]>,
    pub guide_active: Option<[f32; 4]>,
    pub guide_colors: Vec<[f32; 4]>,
    pub bracket_colors: Vec<[f32; 4]>,
    pub whitespace: [f32; 4],
    pub ruler: [f32; 4],
}

impl Palette {
    #[must_use]
    pub fn of(&self, style: Style) -> [f32; 4] {
        if style == PLAIN {
            return self.plain;
        }
        self.syntax
            .get(usize::from(style) - 1)
            .copied()
            .flatten()
            .unwrap_or(self.plain)
    }

    #[must_use]
    pub const fn mark(&self, severity: Severity) -> [f32; 4] {
        match severity {
            Severity::Error => self.marks[0],
            Severity::Warning => self.marks[1],
            Severity::Info => self.marks[2],
        }
    }
}

/// Fills boxes of one frame that all move with one element.
pub(super) fn fill(
    frame: &mut RenderFrame,
    transform: Transform,
    [x, y, w, h]: [f32; 4],
    radii: [f32; 4],
    color: [f32; 4],
) {
    if w > 0.0 && h > 0.0 {
        crate::controls::push_fill(
            frame,
            crate::BoxInstance {
                rect: [x, y, w, h],
                color,
                radii,
                transform,
                smooth: 0.0,
            },
        );
    }
}
