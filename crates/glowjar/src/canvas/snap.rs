//! What a handle snaps to (RFC-0078 Q8).
//!
//! A spacing handle (`p`, `m`, `gap`, and `width` and `height`) snaps to
//! multiples of 4 and to every value that attribute already has in the
//! project's files, so the project's own rhythm is the easiest thing to
//! reach. `radius` snaps to the theme's shape scale: the RFC-0022 steps and
//! the project's own shapes. Any other number (a border's width, a count)
//! and every value with snapping off is a whole pixel.

use std::collections::{BTreeSet, HashMap};

use byard_compiler::interp::theme::Theme;
use byard_compiler::lexer::Token;

/// RFC-0022 §6's corner radii.
const SHAPE_SCALE: [i64; 9] = [0, 4, 8, 12, 16, 20, 28, 32, 48];

/// The grid a spacing value snaps to, besides the project's own values.
const GRID: i64 = 4;

/// The attributes a handle can change and that snap as spacing does.
const SPACING: [&str; 11] = [
    "p", "pt", "pr", "pb", "pl", "m", "mt", "mr", "mb", "ml", "gap",
];

/// What the values of a project snap to.
#[derive(Debug, Default, Clone)]
pub struct Snapper {
    /// The values each spacing attribute is written with in the project.
    used: HashMap<String, BTreeSet<i64>>,
    /// The radii `radius` snaps to.
    shapes: BTreeSet<i64>,
}

impl Snapper {
    /// The snapping of a project whose files hold `texts`, with `theme`.
    #[must_use]
    pub fn new<'a>(texts: impl IntoIterator<Item = &'a str>, theme: &Theme) -> Self {
        let mut used: HashMap<String, BTreeSet<i64>> = HashMap::new();
        for text in texts {
            note_values(text, &mut used);
        }
        let mut shapes: BTreeSet<i64> = SHAPE_SCALE.into_iter().collect();
        for name in theme.shape_tokens() {
            if let Some(radius) = theme
                .shape(name)
                .and_then(byard_compiler::interp::theme::ShapeToken::uniform)
            {
                shapes.insert(whole(f64::from(radius)));
            }
        }
        Self { used, shapes }
    }

    /// `value` for attribute `name`, snapped when `on`, else a whole pixel.
    /// Never below 0.
    #[must_use]
    pub fn snap(&self, name: &str, value: f64, on: bool) -> i64 {
        let whole = whole(value).max(0);
        if !on {
            return whole;
        }
        if name == "radius" {
            return nearest(self.shapes.iter().copied(), value).unwrap_or(whole);
        }
        if !SPACING.contains(&name) && name != "width" && name != "height" {
            return whole;
        }
        let grid = whole_grid(value);
        let used = self.used.get(name).into_iter().flatten().copied();
        nearest(used.chain(std::iter::once(grid)), value).unwrap_or(grid)
    }
}

/// `value` rounded to the nearest whole pixel, held to what an `i64` takes.
fn whole(value: f64) -> i64 {
    if !value.is_finite() {
        return 0;
    }
    // In range by the clamp: a layout value is far smaller.
    #[allow(clippy::cast_possible_truncation)]
    let rounded = value.round().clamp(-1e12, 1e12) as i64;
    rounded
}

/// The multiple of the grid nearest `value`, never below 0.
fn whole_grid(value: f64) -> i64 {
    let grid = f64::from(u8::try_from(GRID).unwrap_or(4));
    (whole(value / grid) * GRID).max(0)
}

/// The candidate nearest `value`.
fn nearest(candidates: impl Iterator<Item = i64>, value: f64) -> Option<i64> {
    candidates
        .filter(|c| *c >= 0)
        .min_by(|a, b| distance(*a, value).total_cmp(&distance(*b, value)))
}

fn distance(candidate: i64, value: f64) -> f64 {
    // A layout value is far below 2^53, where an i64 stops being exact.
    #[allow(clippy::cast_precision_loss)]
    let at = candidate as f64;
    (at - value).abs()
}

/// Notes each `name: <int>` of a spacing attribute, or `width`/`height`, in
/// `text`, read with the lexer so a comment or a string is never counted.
fn note_values(text: &str, used: &mut HashMap<String, BTreeSet<i64>>) {
    let lexed = byard_compiler::lexer::lex(text);
    for window in lexed.tokens.windows(3) {
        let [
            (Token::Ident(name), _),
            (Token::Colon, _),
            (Token::IntLit(value), _),
        ] = window
        else {
            continue;
        };
        let name = name.as_str();
        if SPACING.contains(&name) || name == "width" || name == "height" {
            used.entry(name.to_string()).or_default().insert(*value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapper() -> Snapper {
        Snapper::new(
            [
                "View A() { Column #[gap: 10, p: 14] { Text(\"gap: 99\") } }",
                "View B() { Row #[gap: 22] // gap: 77\n {} }",
            ],
            &Theme::byard_base(),
        )
    }

    #[test]
    fn spacing_snaps_to_fours_and_to_the_values_the_project_uses() {
        let s = snapper();
        assert_eq!(s.snap("gap", 9.2, true), 10);
        assert_eq!(s.snap("gap", 13.1, true), 12);
        assert_eq!(s.snap("gap", 21.0, true), 22);
        // A value in a string or a comment is not the project's.
        assert_eq!(s.snap("gap", 98.0, true), 100);
        assert_eq!(s.snap("gap", 77.0, true), 76);
        assert_eq!(s.snap("p", 14.4, true), 14);
        assert_eq!(s.snap("p", -6.0, true), 0);
    }

    #[test]
    fn radius_snaps_to_the_shape_scale_and_off_is_a_whole_pixel() {
        let s = snapper();
        assert_eq!(s.snap("radius", 15.0, true), 16);
        assert_eq!(s.snap("radius", 25.0, true), 28);
        assert_eq!(s.snap("radius", 15.0, false), 15);
        assert_eq!(s.snap("gap", 13.4, false), 13);
        assert_eq!(s.snap("width", f64::NAN, false), 0);
        // What is not spacing or a corner is a whole pixel, snapped or not.
        assert_eq!(s.snap("border_width", 2.6, true), 3);
    }
}
