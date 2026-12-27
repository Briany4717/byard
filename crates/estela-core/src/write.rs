//! Numbers and paths as text, short and the same each time.

use std::fmt::Write as _;

use kurbo::{BezPath, PathEl, Point};

use crate::shape::{Knot, Sub};

/// `v` with at most `places` decimals and no more of it than needed.
#[must_use]
pub fn number(v: f64, places: usize) -> String {
    let mut text = format!("{v:.places$}");
    if text.contains('.') {
        let keep = text.trim_end_matches('0').trim_end_matches('.').len();
        text.truncate(keep);
    }
    if text == "-0" {
        text.remove(0);
    }
    text
}

/// `path` as the text SVG and byld have for it.
#[must_use]
pub fn path_text(path: &BezPath, places: usize) -> String {
    let mut out = String::new();
    let mut from = Point::ZERO;
    let mut start = Point::ZERO;
    let n = |v: f64| number(v, places);
    let same = |a: f64, b: f64| n(a) == n(b);
    for el in path.elements() {
        // Writing to a string does not fail.
        let _ = match *el {
            PathEl::MoveTo(p) => {
                start = p;
                write!(out, "M{} {}", n(p.x), n(p.y))
            }
            PathEl::LineTo(p) if same(p.y, from.y) => write!(out, "H{}", n(p.x)),
            PathEl::LineTo(p) if same(p.x, from.x) => write!(out, "V{}", n(p.y)),
            PathEl::LineTo(p) => write!(out, "L{} {}", n(p.x), n(p.y)),
            PathEl::QuadTo(c, p) => {
                write!(out, "Q{} {} {} {}", n(c.x), n(c.y), n(p.x), n(p.y))
            }
            PathEl::CurveTo(a, b, p) => write!(
                out,
                "C{} {} {} {} {} {}",
                n(a.x),
                n(a.y),
                n(b.x),
                n(b.y),
                n(p.x),
                n(p.y)
            ),
            PathEl::ClosePath => write!(out, "Z"),
        };
        from = el.end_point().unwrap_or(start);
    }
    out
}

/// The knots of `subs` as a path, with their corners as they are before they are
/// rounded.
#[must_use]
pub fn bare(subs: &[Sub]) -> BezPath {
    let mut path = BezPath::new();
    for sub in subs {
        let sharp = Sub {
            knots: sub
                .knots
                .iter()
                .map(|knot| Knot {
                    round: 0.0,
                    ..*knot
                })
                .collect(),
            closed: sub.closed,
        };
        sharp.draw(&mut path);
    }
    path
}

/// `text` between quotes, as TOML has it.
#[must_use]
pub fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_as_short_as_they_can_be() {
        assert_eq!(number(12.0, 3), "12");
        assert_eq!(number(0.5004, 3), "0.5");
        assert_eq!(number(-0.0001, 2), "0");
        assert_eq!(number(100.0, 0), "100");
    }

    #[test]
    fn a_path_goes_out_and_in() {
        let path = BezPath::from_svg("M1 2H9V8.25C9 10 4 10 1 8Z").unwrap();
        assert_eq!(path_text(&path, 2), "M1 2H9V8.25C9 10 4 10 1 8Z");
    }
}
