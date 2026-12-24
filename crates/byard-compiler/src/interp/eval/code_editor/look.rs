//! What a `CodeEditor`'s attributes ask of it (RFC-0079 §3, RFC-0087), read
//! once a frame.

use byard_core::frame::{RenderFrame, Transform};

use crate::code::highlight::{PLAIN, Style};
use crate::code::{Hang, Severity};
use crate::interp::env::Value;
use crate::interp::eval::Interpreter;
use crate::interp::eval::paint::dim_alpha;
use crate::interp::intrinsics::{
    CARET_SHAPES, MARKS, SCROLL_PAST, SCROLLBAR_SHOWN, SYNTAX_KINDS, WHITESPACE, WRAP_INDENT,
    WRAP_LINES, color_rgba_auto, color_to_rgba,
};
use crate::parser::ast::{Attr, AttrKind, Expr};

/// How the caret is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Caret {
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
pub(super) enum Whitespace {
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
pub(super) enum Past {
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
pub(super) enum Bars {
    #[default]
    Always,
    /// While the pointer is over the editor.
    Auto,
    Never,
}

/// Where a line that is too long goes on in the next row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Wrap {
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
pub(super) struct BarMarks {
    pub found: bool,
    pub caret: bool,
    /// The marks as serious as this one, and more.
    pub problems: Option<Severity>,
}

impl BarMarks {
    pub const fn any(self) -> bool {
        self.found || self.caret || self.problems.is_some()
    }
}

/// What the attributes ask, besides the colours and the font.
// Each is an attribute of its own.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, PartialEq)]
pub(super) struct Look {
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
pub(super) struct Feel {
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
pub(super) struct Palette {
    pub plain: [f32; 4],
    syntax: [Option<[f32; 4]>; 11],
    pub gutter: [f32; 4],
    pub gutter_active: [f32; 4],
    pub gutter_line: Option<[f32; 4]>,
    pub current_line: Option<[f32; 4]>,
    pub selection: [f32; 4],
    pub same: Option<[f32; 4]>,
    pub caret: [f32; 4],
    pub found: [f32; 4],
    pub found_current: [f32; 4],
    marks: [[f32; 4]; 3],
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

    pub const fn mark(&self, severity: Severity) -> [f32; 4] {
        match severity {
            Severity::Error => self.marks[0],
            Severity::Warning => self.marks[1],
            Severity::Info => self.marks[2],
        }
    }
}

/// A word that says how serious a mark has to be.
fn severity(word: &str) -> Option<Severity> {
    match word {
        "error" => Some(Severity::Error),
        "warning" => Some(Severity::Warning),
        "info" => Some(Severity::Info),
        _ => None,
    }
}

/// A count written in an attribute.
fn count(n: i64) -> usize {
    usize::try_from(n.max(0)).unwrap_or(0)
}

impl Interpreter {
    /// The word of the attribute `name`: written as one, or a value that is,
    /// so it can be what a person chose. `None` when there is none, and the
    /// default stands.
    fn code_word(&mut self, attrs: &[Attr], name: &str, words: &[&str]) -> Option<usize> {
        let value = attrs.iter().find_map(|a| match &a.kind {
            AttrKind::Prop { value } if a.name.as_str() == name => Some(value),
            _ => None,
        })?;
        let known = |word: &str| words.iter().position(|w| *w == word);
        if let Some(at) = Self::keyword_token(value).and_then(known) {
            return Some(at);
        }
        if let Expr::Ternary { .. } = value {
            let leaf = self.pick_gradient_leaf(value).to_owned();
            if let Some(at) = Self::keyword_token(&leaf).and_then(known) {
                return Some(at);
            }
        }
        match self.eval_pure(value) {
            Value::Str(word) => known(&word),
            _ => None,
        }
    }

    /// The items of the list the attribute `name` is.
    fn code_list<T>(
        &mut self,
        attrs: &[Attr],
        name: &str,
        item: impl Fn(&Value) -> Option<T>,
    ) -> Vec<T> {
        let value = attrs.iter().find_map(|a| match &a.kind {
            AttrKind::Prop { value } if a.name.as_str() == name => Some(value),
            _ => None,
        });
        match value.map(|value| self.eval_pure(value)) {
            Some(Value::List(items)) => items.iter().filter_map(item).collect(),
            _ => Vec::new(),
        }
    }

    /// The lines whose places the app asks for, from 0.
    pub(super) fn code_asked_lines(&mut self, attrs: &[Attr]) -> Vec<usize> {
        self.code_list(attrs, "place_lines", |v| {
            v.as_int().map(|n| count(n).saturating_sub(1))
        })
    }

    /// What the attributes of an editor ask, besides the colours and the font.
    #[allow(clippy::cast_possible_truncation)]
    pub(super) fn code_look(&mut self, attrs: &[Attr]) -> Look {
        let number = |this: &mut Self, name: &str, usual: f32| {
            this.eval_float_prop(attrs, name)
                .map_or(usual, |n| n as f32)
        };
        let whole = |this: &mut Self, name: &str, usual: usize| {
            this.eval_int_prop(attrs, name).map_or(usual, count)
        };
        let flag = |this: &mut Self, name: &str, usual: bool| {
            this.eval_bool_prop(attrs, name).unwrap_or(usual)
        };
        let marked = self.code_list(attrs, "scrollbar_marks", |v| match v {
            Value::Str(word) => Some(match word.as_str() {
                "found" => (true, false, None),
                "caret" => (false, true, None),
                word => (false, false, severity(word)),
            }),
            _ => None,
        });
        let bar_marks =
            marked
                .into_iter()
                .fold(BarMarks::default(), |all, (found, caret, problems)| {
                    BarMarks {
                        found: all.found || found,
                        caret: all.caret || caret,
                        problems: all.problems.max(problems),
                    }
                });
        Look {
            numbers: flag(self, "line_numbers", true),
            relative: flag(self, "relative_numbers", false),
            digits: whole(self, "number_digits", 2),
            extra: number(self, "gutter_space", 0.0),
            caret: match self.code_word(attrs, "caret_shape", CARET_SHAPES) {
                Some(1) => Caret::Block,
                Some(2) => Caret::Underline,
                Some(3) => Caret::Hollow,
                _ => Caret::Bar,
            },
            blink: flag(self, "caret_blink", true),
            glide: flag(self, "caret_glide", false),
            guide_width: number(self, "guide_width", 1.0),
            guide_active_width: number(self, "guide_active_width", 1.0),
            whitespace: match self.code_word(attrs, "whitespace", WHITESPACE) {
                Some(1) => Whitespace::Selection,
                Some(2) => Whitespace::Trailing,
                Some(3) => Whitespace::Boundary,
                Some(4) => Whitespace::All,
                _ => Whitespace::None,
            },
            space_mark: self.eval_str_prop(attrs, "space_mark"),
            tab_mark: self.eval_str_prop(attrs, "tab_mark"),
            rulers: self.code_list(attrs, "rulers", |v| v.as_int().map(count)),
            selection_radius: number(self, "selection_radius", 0.0),
            sticky: whole(self, "sticky_lines", 0),
            past: match self.code_word(attrs, "scroll_past", SCROLL_PAST) {
                Some(0) => Past::None,
                Some(1) => Past::Margin,
                Some(2) => Past::Page,
                _ => Past::Third,
            },
            margin: (
                whole(self, "margin_lines", 1),
                whole(self, "margin_columns", 4),
            ),
            bars: match self.code_word(attrs, "scrollbar_shown", SCROLLBAR_SHOWN) {
                Some(1) => Bars::Auto,
                Some(2) => Bars::Never,
                _ => Bars::Always,
            },
            bar_marks,
            wrap: match self.code_word(attrs, "wrap_lines", WRAP_LINES) {
                Some(1) => Wrap::Edge,
                Some(2) => Wrap::Column,
                Some(3) => Wrap::Bounded,
                _ => Wrap::None,
            },
            wrap_column: whole(self, "wrap_column", 80),
            hang: match self.code_word(attrs, "wrap_indent", WRAP_INDENT) {
                Some(0) => Hang::None,
                Some(2) => Hang::More,
                _ => Hang::Same,
            },
            minimap: whole(self, "minimap", 0),
            marks: match self.code_word(attrs, "marks", MARKS) {
                Some(0) => None,
                Some(1) => Some(Severity::Error),
                Some(2) => Some(Severity::Warning),
                _ => Some(Severity::Info),
            },
            mark_text: flag(self, "mark_text", false),
        }
    }

    /// What the handlers of an editor have to know of its attributes.
    #[allow(clippy::cast_possible_truncation)]
    pub(super) fn code_feel(&mut self, attrs: &[Attr], look: &Look) -> Feel {
        let speed = self.eval_float_prop(attrs, "scroll_speed").unwrap_or(1.0) as f32;
        let alt = self.eval_float_prop(attrs, "scroll_speed_alt");
        Feel {
            read_only: self.eval_bool_prop(attrs, "read_only").unwrap_or(false),
            completing: self.eval_bool_prop(attrs, "completing").unwrap_or(false),
            drag_text: self.eval_bool_prop(attrs, "drag_text").unwrap_or(false),
            past: look.past,
            margin: look.margin.0,
            bars: look.bars,
            speed,
            speed_alt: alt.map_or(speed, |n| n as f32),
        }
    }

    /// The colours an editor's attributes give, with the defaults it has.
    pub(super) fn code_palette(&mut self, attrs: &[Attr], opacity: f32) -> Palette {
        let given = |this: &mut Self, name: &str| {
            this.eval_color_prop(attrs, name)
                .map(|c| dim_alpha(color_rgba_auto(c), opacity))
        };
        let colour = |this: &mut Self, name: &str, default: i64| {
            given(this, name).unwrap_or_else(|| dim_alpha(color_rgba_auto(default), opacity))
        };
        let plain = colour(self, "color", self.theme.on_surface());
        let mut syntax = [None; 11];
        let tuple = attrs.iter().find_map(|a| match &a.kind {
            AttrKind::Prop {
                value: Expr::Tuple(args, _),
            } if a.name.as_str() == "syntax" => Some(args),
            _ => None,
        });
        for arg in tuple.into_iter().flatten() {
            let Some(name) = &arg.name else {
                continue;
            };
            let Some(i) = SYNTAX_KINDS.iter().position(|k| *k == name.as_str()) else {
                continue;
            };
            syntax[i] = self
                .eval_color_expr(&arg.value)
                .map(|c| dim_alpha(color_rgba_auto(c), opacity));
        }
        let shade = |v: &Value| v.as_int().map(|c| dim_alpha(color_rgba_auto(c), opacity));
        let primary = color_to_rgba(self.theme.primary(), false);
        let selection = self
            .eval_color_prop(attrs, "selection")
            .map_or([primary[0], primary[1], primary[2], 0.3], color_rgba_auto);
        Palette {
            plain,
            syntax,
            gutter: colour(self, "gutter", 0x8080_8080),
            gutter_active: colour(self, "gutter_active", self.theme.on_surface()),
            gutter_line: given(self, "gutter_line"),
            current_line: given(self, "current_line"),
            selection: dim_alpha(selection, opacity),
            same: given(self, "same"),
            caret: colour(self, "caret_color", self.theme.on_surface()),
            found: colour(self, "found", 0x5532_6CE5),
            found_current: colour(self, "found_current", 0x99_3574F0),
            marks: [
                colour(self, "error_color", 0xFFE5_5B5B),
                colour(self, "warning_color", 0xFFE0_B341),
                colour(self, "info_color", 0xAA7A_8899),
            ],
            scrollbar: colour(self, "scrollbar", 0x5580_8080),
            sticky_bg: colour(self, "sticky_bg", self.theme.surface()),
            guide: given(self, "guides"),
            guide_active: given(self, "guide_active"),
            guide_colors: self.code_list(attrs, "guide_colors", shade),
            bracket_colors: self.code_list(attrs, "bracket_colors", shade),
            whitespace: colour(self, "whitespace_color", 0x6680_8080),
            ruler: colour(self, "ruler_color", 0x3380_8080),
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
        crate::interp::eval::paint::push_fill(
            frame,
            byard_core::BoxInstance {
                rect: [x, y, w, h],
                color,
                radii,
                transform,
                smooth: 0.0,
            },
        );
    }
}
