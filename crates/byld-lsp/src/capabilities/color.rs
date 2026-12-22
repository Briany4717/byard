//! `textDocument/documentColor` and `textDocument/colorPresentation`: a
//! swatch beside every colour a file writes, and what the picker writes back.
//!
//! A colour is written two ways: as a literal (`0x3B82F6`, `0xCC3B82F6`,
//! `#3B82F6`, `#3B82F6CC`, `#38F`), which the lexer reads, and as a token of
//! the injected theme (`t.primary`), which the project's theme resolves for
//! its active scheme. Picking a colour for a literal writes a literal of the
//! same form; picking one for a token offers the token itself first and the
//! theme's other tokens after it, closest first, so the picker never turns a
//! token into a number unless that is what is chosen.

use byard_compiler::Token;
use byard_compiler::diagnostics::Span;
use byard_compiler::interp::theme::{Theme, to_camel};
use byard_compiler::lexer::COLOR_HAS_ALPHA_TAG;
use lsp_types::{Color, ColorInformation, ColorPresentation, Range, TextEdit};

use crate::state::document::Document;

/// A colour's channels, 0 to 255, alpha last.
type Rgba = [u8; 4];

/// How a literal is written, which is how a picked colour is written back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Form {
    /// `#…` (alpha last) rather than `0x…` (alpha first).
    css: bool,
    /// How many hex digits: 3, 6 or 8.
    digits: usize,
    /// Upper-case hex letters.
    upper: bool,
}

impl Form {
    /// The form the file's colours are written in: that of its first colour
    /// literal, or `0xRRGGBB` for a file with none.
    fn of_file(doc: &Document) -> Self {
        literals(doc).next().map_or(
            Self {
                css: false,
                digits: 6,
                upper: true,
            },
            |(_, form, _)| form,
        )
    }

    /// `rgba` written in this form, widened to carry alpha when the colour
    /// is not opaque and narrowed to three digits only when it fits.
    fn write(self, [r, g, b, a]: Rgba) -> String {
        let opaque = a == u8::MAX;
        let hex = |bytes: &[u8]| -> String {
            bytes
                .iter()
                .map(|b| {
                    if self.upper {
                        format!("{b:02X}")
                    } else {
                        format!("{b:02x}")
                    }
                })
                .collect()
        };
        if self.css {
            let short = [r, g, b].iter().all(|c| c >> 4 == c & 0xF);
            if self.digits == 3 && opaque && short {
                let nibbles: String = hex(&[r, g, b]).chars().step_by(2).collect();
                format!("#{nibbles}")
            } else if self.digits == 8 || !opaque {
                format!("#{}", hex(&[r, g, b, a]))
            } else {
                format!("#{}", hex(&[r, g, b]))
            }
        } else if self.digits == 8 || !opaque {
            format!("0x{}", hex(&[a, r, g, b]))
        } else {
            format!("0x{}", hex(&[r, g, b]))
        }
    }
}

/// Reads a colour literal as written: its form and its channels. `None` for
/// any other number, `0xFF` and `0b1010` among them.
fn read_literal(text: &str) -> Option<(Form, Rgba)> {
    let (css, digits) = if let Some(digits) = text.strip_prefix('#') {
        (true, digits)
    } else {
        (false, text.strip_prefix("0x")?)
    };
    if !matches!((css, digits.len()), (true, 3 | 6 | 8) | (false, 6 | 8))
        || !digits.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let upper = !digits.bytes().any(|b| b.is_ascii_lowercase());
    let byte = |at: usize| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok();
    let rgba = match (css, digits.len()) {
        (true, 3) => {
            let nibble = |at: usize| {
                let v = u8::from_str_radix(digits.get(at..=at)?, 16).ok()?;
                Some(v << 4 | v)
            };
            [nibble(0)?, nibble(1)?, nibble(2)?, u8::MAX]
        }
        (true, 8) => [byte(0)?, byte(2)?, byte(4)?, byte(6)?],
        (false, 8) => [byte(2)?, byte(4)?, byte(6)?, byte(0)?],
        _ => [byte(0)?, byte(2)?, byte(4)?, u8::MAX],
    };
    Some((
        Form {
            css,
            digits: digits.len(),
            upper,
        },
        rgba,
    ))
}

/// Every colour literal of the file: where it is, how it is written, and
/// its channels.
fn literals(doc: &Document) -> impl Iterator<Item = (Span, Form, Rgba)> + '_ {
    doc.tokens().all().iter().filter_map(|(token, span)| {
        if !matches!(token, Token::IntLit(_)) {
            return None;
        }
        let text = doc.content.get(span.start as usize..span.end as usize)?;
        let (form, rgba) = read_literal(text)?;
        Some((*span, form, rgba))
    })
}

/// A colour the theme holds, as the channels it stands for. A value with
/// eight digits written, or above `0xFFFFFF`, carries its alpha first.
fn theme_rgba(value: i64) -> Rgba {
    let bits = value & 0xFFFF_FFFF;
    let has_alpha = value & COLOR_HAS_ALPHA_TAG != 0 || bits > 0x00FF_FFFF;
    let [a, r, g, b] = u32::try_from(bits).unwrap_or(u32::MAX).to_be_bytes();
    [r, g, b, if has_alpha { a } else { u8::MAX }]
}

/// The colour of theme token `token` as the theme's active scheme draws it.
fn token_rgba(theme: &Theme, token: &str) -> Option<Rgba> {
    theme
        .color(&to_camel(token), theme.active_dark)
        .map(theme_rgba)
}

fn to_lsp([r, g, b, a]: Rgba) -> Color {
    let unit = |c: u8| f32::from(c) / 255.0;
    Color {
        red: unit(r),
        green: unit(g),
        blue: unit(b),
        alpha: unit(a),
    }
}

/// A channel of a colour the editor sent, 0.0 to 1.0, as a byte.
#[allow(clippy::cast_sign_loss)]
fn channel(value: f32) -> u8 {
    // Clamped to 0..=255 first, so the cast neither wraps nor truncates.
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn from_lsp(color: Color) -> Rgba {
    [
        channel(color.red),
        channel(color.green),
        channel(color.blue),
        channel(color.alpha),
    ]
}

/// Every colour the file writes, literal or theme token, with its swatch.
#[must_use]
pub fn handle_document_color(doc: &Document, theme: &Theme) -> Vec<ColorInformation> {
    let mut colors: Vec<(Span, Rgba)> = literals(doc).map(|(span, _, rgba)| (span, rgba)).collect();
    for token in doc.index().theme_tokens() {
        if let Some(rgba) = token_rgba(theme, token.token.as_str()) {
            colors.push((token.span, rgba));
        }
    }
    colors.sort_by_key(|(span, _)| span.start);
    colors
        .into_iter()
        .map(|(span, rgba)| ColorInformation {
            range: doc.line_index.span_to_range(&doc.content, span),
            color: to_lsp(rgba),
        })
        .collect()
}

/// What the picker may write for `color` at `range`: for a literal, the
/// literal in the form it is written in; for a theme token, the token itself,
/// the theme's other tokens, closest to `color` first, and a literal in the
/// form the file's colours are written in.
#[must_use]
pub fn handle_color_presentation(
    doc: &Document,
    theme: &Theme,
    color: Color,
    range: Range,
) -> Vec<ColorPresentation> {
    let picked = from_lsp(color);
    let span_of = |span: Span| doc.line_index.span_to_range(&doc.content, span);
    let present = |label: String| ColorPresentation {
        text_edit: Some(TextEdit::new(range, label.clone())),
        label,
        additional_text_edits: None,
    };
    if let Some((_, form, _)) = literals(doc).find(|(span, _, _)| span_of(*span) == range) {
        return vec![present(form.write(picked))];
    }
    let token = doc
        .index()
        .theme_tokens()
        .iter()
        .find(|t| span_of(t.span) == range);
    let Some(token) = token else {
        return vec![present(Form::of_file(doc).write(picked))];
    };
    // `t` of `t.primary`: the name the theme is injected as.
    let receiver = doc
        .content
        .get(token.span.start as usize..token.span.end as usize)
        .and_then(|written| written.rsplit_once('.'))
        .map_or("t", |(receiver, _)| receiver.trim_end());
    let own = to_camel(token.token.as_str());
    let mut others: Vec<(u32, &str)> = Vec::new();
    for name in theme.token_names() {
        if name == own || others.iter().any(|(_, seen)| *seen == name) {
            continue;
        }
        if let Some(rgba) = token_rgba(theme, name) {
            others.push((distance(rgba, picked), name));
        }
    }
    others.sort_unstable();
    let mut presentations = Vec::with_capacity(others.len() + 2);
    presentations.push(present(format!("{receiver}.{}", token.token)));
    presentations.extend(
        others
            .into_iter()
            .map(|(_, name)| present(format!("{receiver}.{name}"))),
    );
    presentations.push(present(Form::of_file(doc).write(picked)));
    presentations
}

/// How far apart two colours are: the squared distance of their channels.
fn distance(a: Rgba, b: Rgba) -> u32 {
    a.iter()
        .zip(b)
        .map(|(x, y)| u32::from(x.abs_diff(y)).pow(2))
        .sum()
}

#[cfg(test)]
mod tests {
    use lsp_types::Position;

    use super::*;

    fn doc(text: &str) -> Document {
        let path = std::env::temp_dir().join("colors.byd");
        let uri = crate::semantic::workspace::uri_of(&path).unwrap();
        Document::new(uri, Some(1), text.to_string())
    }

    #[test]
    fn every_written_form_of_a_colour_is_read() {
        let read = |text| read_literal(text).map(|(_, rgba)| rgba);
        assert_eq!(read("0x3B82F6"), Some([0x3B, 0x82, 0xF6, 0xFF]));
        assert_eq!(read("0xCC3B82F6"), Some([0x3B, 0x82, 0xF6, 0xCC]));
        assert_eq!(read("#3b82f6"), Some([0x3B, 0x82, 0xF6, 0xFF]));
        assert_eq!(read("#3B82F6CC"), Some([0x3B, 0x82, 0xF6, 0xCC]));
        assert_eq!(read("#38F"), Some([0x33, 0x88, 0xFF, 0xFF]));
        assert_eq!(read("0xFF"), None);
        assert_eq!(read("12"), None);
        assert_eq!(read("#12345"), None);
    }

    #[test]
    fn a_picked_colour_is_written_in_the_literals_own_form() {
        let opaque = [0x12, 0xAB, 0xEF, 0xFF];
        let faded = [0x12, 0xAB, 0xEF, 0x80];
        let form = |text| read_literal(text).unwrap().0;
        assert_eq!(form("0x000000").write(opaque), "0x12ABEF");
        assert_eq!(form("0xabcdef").write(opaque), "0x12abef");
        // Alpha that is not opaque widens the literal; it never drops it.
        assert_eq!(form("0x000000").write(faded), "0x8012ABEF");
        assert_eq!(form("0xFF000000").write(opaque), "0xFF12ABEF");
        assert_eq!(form("#000000").write(faded), "#12ABEF80");
        assert_eq!(form("#000").write([0x11, 0x22, 0x33, 0xFF]), "#123");
        assert_eq!(form("#000").write(opaque), "#12ABEF");
    }

    #[test]
    fn literals_and_theme_tokens_have_swatches() {
        let text = "View Main() {\n  inject Theme as t\n  Box #[bg: 0xFF0000, color: t.primary] {}\n  Text(\"{1}\") #[color: t.titleLarge]\n}\n";
        let doc = doc(text);
        let theme = Theme::byard_base();
        let colors = handle_document_color(&doc, &theme);
        assert_eq!(colors.len(), 2, "{colors:?}");
        assert_eq!(colors[0].color, to_lsp([0xFF, 0, 0, 0xFF]));
        assert_eq!(
            colors[0].range,
            Range::new(Position::new(2, 12), Position::new(2, 20))
        );
        let primary = token_rgba(&theme, "primary").unwrap();
        assert_eq!(colors[1].color, to_lsp(primary));
        assert_eq!(
            colors[1].range,
            Range::new(Position::new(2, 29), Position::new(2, 38))
        );
    }

    #[test]
    fn a_token_offers_itself_then_the_closest_tokens_then_a_literal() {
        let text =
            "View Main() {\n  inject Theme as t\n  Box #[bg: #ff0000, color: t.primary] {}\n}\n";
        let doc = doc(text);
        let theme = Theme::byard_base();
        let range = Range::new(Position::new(2, 28), Position::new(2, 37));
        let picked = to_lsp([1, 2, 3, 0xFF]);
        let offered = handle_color_presentation(&doc, &theme, picked, range);
        let labels: Vec<&str> = offered.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(labels[0], "t.primary");
        assert!(labels[1].starts_with("t."));
        assert_eq!(labels.last(), Some(&"#010203"));
        assert!(
            labels[1..labels.len() - 1]
                .iter()
                .all(|l| l.starts_with("t."))
        );
        assert!(
            offered
                .iter()
                .all(|p| p.text_edit.as_ref().unwrap().range == range)
        );
    }

    #[test]
    fn a_literal_is_answered_in_its_own_form() {
        let text = "View Main() {\n  Box #[bg: #ff0000] {}\n}\n";
        let doc = doc(text);
        let range = Range::new(Position::new(1, 12), Position::new(1, 19));
        let offered = handle_color_presentation(
            &doc,
            &Theme::byard_base(),
            to_lsp([0, 0x80, 0xFF, 0xFF]),
            range,
        );
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].label, "#0080ff");
    }
}
