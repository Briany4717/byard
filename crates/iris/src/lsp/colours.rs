//! The colours a language server gives a file (its semantic tokens), as the
//! editor's.

use byard_compiler::code::Span;
use byard_compiler::code::highlight::{Style, style_of};
use byard_compiler::highlight::Kind;

/// The kinds of a name a server is told Iris has a colour for.
pub const KINDS: &[&str] = &[
    "namespace",
    "type",
    "class",
    "enum",
    "interface",
    "struct",
    "typeParameter",
    "parameter",
    "variable",
    "property",
    "enumMember",
    "function",
    "method",
    "macro",
    "decorator",
];

/// The colour of what a server calls `kind`, or `None` for what the editor
/// colours by itself: comments, texts, numbers and the words of the language.
fn colour_of(kind: &str) -> Option<Style> {
    let kind = match kind {
        "type" | "class" | "enum" | "interface" | "struct" | "typeParameter" | "enumMember"
        | "builtinType" | "typeAlias" | "union" => Kind::Type,
        "function" | "method" | "macro" => Kind::Function,
        "namespace" | "parameter" | "variable" | "const" | "constParameter" | "static" => {
            Kind::Variable
        }
        "property" => Kind::Property,
        "decorator" | "derive" | "deriveHelper" | "attribute" | "builtinAttribute"
        | "toolModule" => Kind::Event,
        "lifetime" | "label" => Kind::Keyword,
        _ => return None,
    };
    Some(style_of(kind))
}

/// The colour of each kind in a server's list of them.
#[must_use]
pub fn legend<'a>(kinds: impl IntoIterator<Item = &'a str>) -> Vec<Option<Style>> {
    kinds.into_iter().map(colour_of).collect()
}

/// The colours of each line of `text`, from a server's `tokens`: five numbers
/// for each, the lines and the columns from the one before, how long it is, its
/// kind in `legend`, and what else is known of it.
#[must_use]
pub fn lines(text: &str, tokens: &[u32], legend: &[Option<Style>]) -> Vec<Vec<Span>> {
    let mut out: Vec<Vec<Span>> = Vec::new();
    let tokens = tokens.chunks_exact(5);
    let mut tokens = tokens.map(|t| [t[0], t[1], t[2], t[3]]).peekable();
    // Where the next token is, in the line and in UTF-16 units of it.
    let (mut at_line, mut at_unit) = (0u32, 0u32);
    let mut begun = false;
    for (number, line) in text.split('\n').enumerate() {
        let mut spans = Vec::new();
        // How much of the line was gone over, in bytes and in units.
        let (mut byte, mut unit) = (0usize, 0u32);
        let mut reach = |to: u32| {
            while unit < to {
                let Some(c) = line[byte..].chars().next() else {
                    break;
                };
                byte += c.len_utf8();
                unit += u32::try_from(c.len_utf16()).unwrap_or(1);
            }
            byte
        };
        while let Some(&[lines, units, long, kind]) = tokens.peek() {
            let (next_line, next_unit) = if lines > 0 || !begun {
                (at_line + lines, units)
            } else {
                (at_line, at_unit + units)
            };
            if next_line as usize > number {
                break;
            }
            (at_line, at_unit, begun) = (next_line, next_unit, true);
            tokens.next();
            if (next_line as usize) < number {
                continue;
            }
            let start = reach(at_unit);
            let end = reach(at_unit.saturating_add(long));
            let style = legend.get(kind as usize).copied().flatten();
            if let (Some(style), true) = (style, end > start) {
                spans.push(Span::new(start, end, style));
            }
        }
        out.push(spans);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_line_has_the_colours_of_its_names() {
        let legend = legend(["comment", "struct", "variable", "macro"]);
        // `ñ` is two bytes and one unit, and `𝄞` four and two.
        let text = "// a\nlet ñ = Ab;\n\n\"𝄞\", go!()";
        let tokens = [
            0, 0, 4, 0, 0, // the comment, which is the editor's
            1, 4, 1, 2, 0, // ñ
            0, 4, 2, 1, 0, // Ab
            2, 6, 2, 3, 0, // go
        ];
        let kind = |k| style_of(k);
        assert_eq!(
            lines(text, &tokens, &legend),
            [
                vec![],
                vec![
                    Span::new(4, 6, kind(Kind::Variable)),
                    Span::new(9, 11, kind(Kind::Type))
                ],
                vec![],
                vec![Span::new(8, 10, kind(Kind::Function))],
            ]
        );
    }

    #[test]
    fn what_makes_no_sense_colours_nothing() {
        let legend = legend(["struct"]);
        let none: [Vec<Span>; 1] = [vec![]];
        // Past the end of the line and of the text, and a kind that is not one.
        assert_eq!(lines("ab", &[0, 9, 4, 0, 0], &legend), none);
        assert_eq!(lines("ab", &[7, 0, 1, 0, 0], &legend), none);
        assert_eq!(lines("ab", &[0, 0, 1, 5, 0], &legend), none);
        assert_eq!(lines("ab", &[0, 0], &legend), none);
    }
}
