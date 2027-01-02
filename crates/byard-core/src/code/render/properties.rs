//! Resolve the same editor settings from expressions or compiled property values.
use super::{
    dim_alpha,
    look::{BarMarks, Bars, Caret, Feel, Look, Palette, Past, Whitespace, Wrap},
};
use crate::bridge::HostValue;
use crate::code::{Hang, Severity};
use crate::syntax::{
    CARET_SHAPES, MARKS, SCROLL_PAST, SCROLLBAR_SHOWN, SYNTAX_KINDS, WHITESPACE, WRAP_INDENT,
    WRAP_LINES,
};

use crate::color::to_rgba as color_to_rgba;
fn color_rgba_auto(hex: i64) -> [f32; 4] {
    color_to_rgba(hex, crate::color::has_alpha(hex))
}

pub struct Theme {
    pub primary: i64,
    pub on_surface: i64,
    pub surface: i64,
}

impl Theme {
    /// Convert a host's linear colours back to packed ARGB.
    #[must_use]
    pub fn from_linear(primary: [f32; 4], on_surface: [f32; 4], surface: [f32; 4]) -> Self {
        let packed = |color| {
            let [r, g, b, a] = crate::color::pack_srgb(color).to_le_bytes();
            i64::from(u32::from_be_bytes([a, r, g, b])) | crate::color::ALPHA_TAG
        };
        Self {
            primary: packed(primary),
            on_surface: packed(on_surface),
            surface: packed(surface),
        }
    }
}

pub struct Appearance {
    pub look: Look,
    pub feel: Feel,
    pub palette: Palette,
    pub asked: Vec<usize>,
}

impl Appearance {
    /// The same property values supplied to native views by compiled programs.
    pub fn from_props(props: &[(String, HostValue)], theme: Theme, opacity: f32) -> Self {
        Compiled(props).resolve(theme, opacity)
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

pub trait Properties: Sized {
    fn int(&mut self, name: &str) -> Option<i64>;
    fn number(&mut self, name: &str) -> Option<f64>;
    fn flag(&mut self, name: &str) -> Option<bool>;
    fn string(&mut self, name: &str) -> Option<String>;
    fn word(&mut self, name: &str, words: &[&str]) -> Option<usize>;
    fn color(&mut self, name: &str) -> Option<i64>;
    fn syntax(&mut self) -> [Option<i64>; 11];
    fn integers<T>(&mut self, name: &str, map: impl Fn(i64) -> T) -> Vec<T>;
    fn marks(&mut self, visit: impl FnMut(&str));

    fn resolve(&mut self, theme: Theme, opacity: f32) -> Appearance {
        let palette = self.palette(theme, opacity);
        let look = self.look();
        let feel = self.feel(&look);
        let asked = self.integers("place_lines", |n| count(n).saturating_sub(1));
        Appearance {
            look,
            feel,
            palette,
            asked,
        }
    }

    /// What the attributes of an editor ask, besides the colours and the font.
    #[allow(clippy::cast_possible_truncation)]
    fn look(&mut self) -> Look {
        let number =
            |this: &mut Self, name: &str, usual: f32| this.number(name).map_or(usual, |n| n as f32);
        let whole = |this: &mut Self, name: &str, usual: usize| this.int(name).map_or(usual, count);
        let flag = |this: &mut Self, name: &str, usual: bool| this.flag(name).unwrap_or(usual);
        let mut bar_marks = BarMarks::default();
        self.marks(|word| match word {
            "found" => bar_marks.found = true,
            "caret" => bar_marks.caret = true,
            word => bar_marks.problems = bar_marks.problems.max(severity(word)),
        });
        Look {
            numbers: flag(self, "line_numbers", true),
            relative: flag(self, "relative_numbers", false),
            digits: whole(self, "number_digits", 2),
            extra: number(self, "gutter_space", 0.0),
            caret: match self.word("caret_shape", CARET_SHAPES) {
                Some(1) => Caret::Block,
                Some(2) => Caret::Underline,
                Some(3) => Caret::Hollow,
                _ => Caret::Bar,
            },
            blink: flag(self, "caret_blink", true),
            glide: flag(self, "caret_glide", false),
            guide_width: number(self, "guide_width", 1.0),
            guide_active_width: number(self, "guide_active_width", 1.0),
            whitespace: match self.word("whitespace", WHITESPACE) {
                Some(1) => Whitespace::Selection,
                Some(2) => Whitespace::Trailing,
                Some(3) => Whitespace::Boundary,
                Some(4) => Whitespace::All,
                _ => Whitespace::None,
            },
            space_mark: self.string("space_mark"),
            tab_mark: self.string("tab_mark"),
            rulers: self.integers("rulers", count),
            selection_radius: number(self, "selection_radius", 0.0),
            sticky: whole(self, "sticky_lines", 0),
            past: match self.word("scroll_past", SCROLL_PAST) {
                Some(0) => Past::None,
                Some(1) => Past::Margin,
                Some(2) => Past::Page,
                _ => Past::Third,
            },
            margin: (
                whole(self, "margin_lines", 1),
                whole(self, "margin_columns", 4),
            ),
            bars: match self.word("scrollbar_shown", SCROLLBAR_SHOWN) {
                Some(1) => Bars::Auto,
                Some(2) => Bars::Never,
                _ => Bars::Always,
            },
            bar_marks,
            wrap: match self.word("wrap_lines", WRAP_LINES) {
                Some(1) => Wrap::Edge,
                Some(2) => Wrap::Column,
                Some(3) => Wrap::Bounded,
                _ => Wrap::None,
            },
            wrap_column: whole(self, "wrap_column", 80),
            hang: match self.word("wrap_indent", WRAP_INDENT) {
                Some(0) => Hang::None,
                Some(2) => Hang::More,
                _ => Hang::Same,
            },
            minimap: whole(self, "minimap", 0),
            marks: match self.word("marks", MARKS) {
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
    fn feel(&mut self, look: &Look) -> Feel {
        let speed = self.number("scroll_speed").unwrap_or(1.0) as f32;
        let alt = self.number("scroll_speed_alt");
        Feel {
            read_only: self.flag("read_only").unwrap_or(false),
            completing: self.flag("completing").unwrap_or(false),
            drag_text: self.flag("drag_text").unwrap_or(false),
            past: look.past,
            margin: look.margin.0,
            bars: look.bars,
            speed,
            speed_alt: alt.map_or(speed, |n| n as f32),
        }
    }

    /// The colours an editor's attributes give, with the defaults it has.
    fn palette(&mut self, theme: Theme, opacity: f32) -> Palette {
        let given = |this: &mut Self, name: &str| {
            this.color(name)
                .map(|c| dim_alpha(color_rgba_auto(c), opacity))
        };
        let colour = |this: &mut Self, name: &str, default: i64| {
            given(this, name).unwrap_or_else(|| dim_alpha(color_rgba_auto(default), opacity))
        };
        let plain = colour(self, "color", theme.on_surface);
        let shade = |c| dim_alpha(color_rgba_auto(c), opacity);
        let syntax = self.syntax().map(|c| c.map(shade));
        let primary = color_to_rgba(theme.primary, false);
        let selection = self
            .color("selection")
            .map_or([primary[0], primary[1], primary[2], 0.3], color_rgba_auto);
        Palette {
            plain,
            syntax,
            gutter: colour(self, "gutter", 0x8080_8080),
            gutter_active: colour(self, "gutter_active", theme.on_surface),
            gutter_line: given(self, "gutter_line"),
            current_line: given(self, "current_line"),
            selection: dim_alpha(selection, opacity),
            same: given(self, "same"),
            caret: colour(self, "caret_color", theme.on_surface),
            found: colour(self, "found", 0x5532_6CE5),
            found_current: colour(self, "found_current", 0x99_3574F0),
            marks: [
                colour(self, "error_color", 0xFFE5_5B5B),
                colour(self, "warning_color", 0xFFE0_B341),
                colour(self, "info_color", 0xAA7A_8899),
            ],
            scrollbar: colour(self, "scrollbar", 0x5580_8080),
            sticky_bg: colour(self, "sticky_bg", theme.surface),
            guide: given(self, "guides"),
            guide_active: given(self, "guide_active"),
            guide_colors: self.integers("guide_colors", shade),
            bracket_colors: self.integers("bracket_colors", shade),
            whitespace: colour(self, "whitespace_color", 0x6680_8080),
            ruler: colour(self, "ruler_color", 0x3380_8080),
        }
    }
}

struct Compiled<'a>(&'a [(String, HostValue)]);
impl Compiled<'_> {
    fn value(&self, name: &str) -> Option<&HostValue> {
        self.0
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    }
}
impl Properties for Compiled<'_> {
    fn int(&mut self, name: &str) -> Option<i64> {
        match self.value(name)? {
            HostValue::Int(n) => Some(*n),
            _ => None,
        }
    }
    #[allow(clippy::cast_precision_loss)]
    fn number(&mut self, name: &str) -> Option<f64> {
        match self.value(name)? {
            HostValue::Float(n) => Some(*n),
            HostValue::Int(n) => Some(*n as f64),
            _ => None,
        }
    }
    fn flag(&mut self, name: &str) -> Option<bool> {
        match self.value(name)? {
            HostValue::Bool(v) => Some(*v),
            _ => None,
        }
    }
    fn string(&mut self, name: &str) -> Option<String> {
        match self.value(name)? {
            HostValue::Str(v) => Some(v.to_owned()),
            _ => None,
        }
    }
    fn word(&mut self, name: &str, words: &[&str]) -> Option<usize> {
        let HostValue::Str(s) = self.value(name)? else {
            return None;
        };
        words.iter().position(|word| *word == s)
    }
    fn color(&mut self, name: &str) -> Option<i64> {
        self.int(name)
    }
    fn syntax(&mut self) -> [Option<i64>; 11] {
        let mut syntax = [None; 11];
        if let Some(HostValue::Record(fields)) = self.value("syntax") {
            for (name, value) in fields {
                if let HostValue::Int(color) = value
                    && let Some(i) = SYNTAX_KINDS.iter().position(|k| *k == name)
                {
                    syntax[i] = Some(*color);
                }
            }
        }
        syntax
    }
    fn integers<T>(&mut self, name: &str, map: impl Fn(i64) -> T) -> Vec<T> {
        let Some(HostValue::List(values)) = self.value(name) else {
            return Vec::new();
        };
        values
            .iter()
            .filter_map(|value| match value {
                HostValue::Int(n) => Some(map(*n)),
                _ => None,
            })
            .collect()
    }
    fn marks(&mut self, mut visit: impl FnMut(&str)) {
        if let Some(HostValue::List(values)) = self.value("scrollbar_marks") {
            for value in values {
                if let HostValue::Str(word) = value {
                    visit(word);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::HostValue::{Bool, Float, Int, List, Record, Str};

    fn theme() -> Theme {
        Theme {
            primary: 0x0000_ff00,
            on_surface: 0x00ff_ffff,
            surface: 0,
        }
    }

    #[test]
    fn compiled_editor_resolves_theme_and_reactive_settings() {
        let props = [
            ("read_only".into(), Bool(true)),
            ("wrap_lines".into(), Str("bounded".into())),
            ("scroll_speed".into(), Float(2.5)),
            (
                "scrollbar_marks".into(),
                List(vec![
                    Str("found".into()),
                    Str("warning".into()),
                    Str("error".into()),
                ]),
            ),
            ("place_lines".into(), List(vec![Int(1), Int(9), Int(0)])),
            (
                "syntax".into(),
                Record(vec![("keyword".into(), Int(0x00ff_0000))]),
            ),
            ("guide_colors".into(), List(vec![Int(0x80ff_ffff)])),
        ];
        let resolved = Appearance::from_props(&props, theme(), 0.5);
        assert_eq!(resolved.look.wrap, Wrap::Bounded);
        assert_eq!(resolved.look.bar_marks.problems, Some(Severity::Warning));
        assert!(resolved.look.bar_marks.found);
        assert!(resolved.feel.read_only);
        assert_eq!(resolved.feel.speed_alt, 2.5);
        assert_eq!(resolved.asked, [0, 8, 0]);
        assert_eq!(resolved.palette.syntax[0], Some([1., 0., 0., 0.5]));
        assert_eq!(resolved.palette.guide_colors[0][3], 64. / 255.);
        let defaults = Appearance::from_props(&[], theme(), 1.);
        assert_eq!(defaults.palette.selection, [0., 1., 0., 0.3]);
        assert!(defaults.look.numbers && defaults.look.blink);
        assert!(!defaults.feel.read_only);
        assert_eq!(defaults.look.wrap, Wrap::None);
        assert_eq!(defaults.asked, Vec::<usize>::new());
    }
}
