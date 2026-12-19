//! Formatting part of a file (RFC-0044 §4).
//!
//! The layout of a line depends on the brackets around it, so the whole file
//! is formatted and only the changes that touch the asked-for lines are
//! returned. The formatter writes nothing but the space between tokens, and
//! the commas that end a list, so the two texts line up token by token and a
//! change is the text between two of them.

use std::ops::{Range, RangeInclusive};

use super::{FmtError, keeps_meaning, printer, syntax_error};
use crate::lexer::{Piece, Token, Trivia, lex_with_trivia};
use crate::parser::{ParsedFile, parse};

/// A change to a source file: the bytes `start..end` become `text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    /// First byte replaced.
    pub start: usize,
    /// One past the last byte replaced.
    pub end: usize,
    /// What goes there.
    pub text: String,
}

/// The changes [`format()`](super::format) would make on `lines` of `source`
/// (0-based, both ends included), in the order they appear. Applying all of
/// them gives a file that means what `source` does.
///
/// # Errors
///
/// As [`format()`](super::format): [`FmtError::Syntax`] when `source` does not
/// parse, and [`FmtError::ChangedMeaning`] when the safety check refuses the
/// file with these changes made.
pub fn format_range(source: &str, lines: RangeInclusive<usize>) -> Result<Vec<Edit>, FmtError> {
    let first = line_start(source, *lines.start());
    let last = line_start(source, lines.end().saturating_add(1))
        .saturating_sub(1)
        .max(first);
    format_spans(source, parse(source), std::slice::from_ref(&(first..last))).map(|done| done.edits)
}

/// Where line `line` (0-based) of `source` starts, or one past the end of
/// `source` when it has fewer lines.
fn line_start(source: &str, line: usize) -> usize {
    if line == 0 {
        return 0;
    }
    source
        .match_indices('\n')
        .nth(line - 1)
        .map_or(source.len() + 1, |(at, _)| at + 1)
}

/// What [`format_spans`] made: the changes, and the file with them made and
/// parsed, so a caller that goes on editing it parses it no more.
#[derive(Debug)]
pub(crate) struct RangeFormat {
    /// The changes, in order, none overlapping.
    pub edits: Vec<Edit>,
    /// `source` with `edits` made.
    pub text: String,
    /// `text`, parsed. It has no errors, and is the program `source` was.
    pub parsed: ParsedFile,
}

/// The changes [`format()`](super::format) would make to the text between
/// tokens that meets one of `spans` (byte ranges of `source`, the text right
/// before a span's first byte and right after its last counting as meeting
/// it), for a source the caller has parsed already (`parsed` is
/// `parse(source)`, and comes back as the parse of the result when nothing
/// changes). The file, or the views the spans are in, is printed once
/// whatever the number of spans; they may overlap and come in any order. Only the result is checked to mean
/// what `source` does, and parsed, and only when something changed.
///
/// [`format_range`] is this with each range of lines as the span from the
/// start of its first line to the end of its last.
pub(crate) fn format_spans(
    source: &str,
    parsed: ParsedFile,
    spans: &[Range<usize>],
) -> Result<RangeFormat, FmtError> {
    if let Some(first) = parsed.errors.first() {
        return Err(syntax_error(source, first));
    }
    let touches = |from: usize, to: usize| {
        spans
            .iter()
            .any(|span| from <= span.end && to >= span.start)
    };
    let mut edits = Vec::new();
    if let Some(parts) = parts_holding(source, &parsed, spans) {
        for part in parts {
            let text = source.get(part.clone()).ok_or(FmtError::ChangedMeaning)?;
            let gaps = Gaps {
                offset: part.start,
                ends: false,
            };
            gaps.align(text, &printer::print(text), &touches, &mut edits)?;
        }
    } else {
        let gaps = Gaps {
            offset: 0,
            ends: true,
        };
        gaps.align(source, &printer::print(source), &touches, &mut edits)?;
    }

    if edits.is_empty() {
        return Ok(RangeFormat {
            edits,
            text: source.to_string(),
            parsed,
        });
    }
    let text = apply(source, &edits);
    match keeps_meaning(&parsed, &text) {
        Some(parsed) => Ok(RangeFormat {
            edits,
            text,
            parsed,
        }),
        None => Err(FmtError::ChangedMeaning),
    }
}

/// The views and previews the spans are in, each from the start of its line
/// to its `}`, in order, when every span is inside one, clear of the text
/// around it (which a span at its very start or end meets): the formatter
/// lays a view or a preview out the same printed alone as in its file (it
/// starts a line, at no depth), so a large file is printed one at a time.
/// `None` when the whole file must be printed: a span outside every view and
/// preview, one that shares its first line with what comes before it, or
/// `\r\n` line ends, which the printer keeps from the file's first line.
fn parts_holding(
    source: &str,
    parsed: &ParsedFile,
    spans: &[Range<usize>],
) -> Option<Vec<Range<usize>>> {
    if source.contains('\r') {
        return None;
    }
    let mut parts: Vec<Range<usize>> = Vec::new();
    // A preview starts a line at no depth too (RFC-0077 §7).
    let units = || {
        parsed
            .views
            .iter()
            .map(|view| view.span)
            .chain(parsed.previews.iter().map(|preview| preview.span))
    };
    for span in spans {
        let unit = units()
            .find(|unit| (unit.start as usize) < span.start && span.end < unit.end as usize)?;
        let (start, end) = (unit.start as usize, unit.end as usize);
        let line = source.get(..start)?.rfind('\n').map_or(0, |at| at + 1);
        // Only words (`private`) before it on its line.
        let before = source.get(line..start)?;
        if !before
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == ' ' || c == '\t')
        {
            return None;
        }
        if !parts.iter().any(|part| part.start == line) {
            parts.push(line..end);
        }
    }
    parts.sort_by_key(|part| part.start);
    Some(parts)
}

/// Lines up the tokens of a text and of its printed form, and records the
/// changes to the text between them that the spans meet.
struct Gaps {
    /// Where the text starts in the file.
    offset: usize,
    /// Whether the text before the first token and after the last count:
    /// they do for a whole file, and belong to what is around a part.
    ends: bool,
}

impl Gaps {
    fn align(
        &self,
        source: &str,
        formatted: &str,
        touches: &impl Fn(usize, usize) -> bool,
        edits: &mut Vec<Edit>,
    ) -> Result<(), FmtError> {
        let before = tokens(source);
        let after = tokens(formatted);
        // Where the previous pair of tokens ends, in each text.
        let (mut from, mut to) = (0usize, 0usize);
        let (mut i, mut j) = (0usize, 0usize);
        let mut first = true;
        loop {
            // A comma only one side has belongs to the change around it.
            match (before.get(i), after.get(j)) {
                (Some(a), Some(b)) if source[a.0..a.1] != formatted[b.0..b.1] => {
                    if a.2 {
                        i += 1;
                    } else if b.2 {
                        j += 1;
                    } else {
                        return Err(FmtError::ChangedMeaning);
                    }
                    continue;
                }
                _ => {}
            }
            let pair = before.get(i).zip(after.get(j));
            let (end, new_end) = pair.map_or((source.len(), formatted.len()), |(a, b)| (a.0, b.0));
            let counts = self.ends || (!first && pair.is_some());
            let (old, new) = (&source[from..end], &formatted[to..new_end]);
            let (at, until) = (self.offset + from, self.offset + end);
            if counts && old != new && touches(at, until) {
                edits.push(Edit {
                    start: at,
                    end: until,
                    text: new.to_string(),
                });
            }
            let Some((a, b)) = pair else { break };
            (from, to) = (a.1, b.1);
            i += 1;
            j += 1;
            first = false;
        }
        Ok(())
    }
}

/// `source` with `edits`, which are in order and do not overlap, made.
fn apply(source: &str, edits: &[Edit]) -> String {
    let grown: usize = edits.iter().map(|e| e.text.len()).sum();
    let mut out = String::with_capacity(source.len() + grown);
    let mut at = 0;
    for edit in edits {
        out.push_str(&source[at..edit.start]);
        out.push_str(&edit.text);
        at = edit.end;
    }
    out.push_str(&source[at..]);
    out
}

/// Each token and comment of `source`: where it starts and ends, and whether
/// it is a comma.
fn tokens(source: &str) -> Vec<(usize, usize, bool)> {
    lex_with_trivia(source)
        .pieces
        .iter()
        .filter_map(|(piece, span)| {
            let comma = match piece {
                Piece::Token(t) => matches!(t, Token::Comma),
                Piece::Trivia(Trivia::LineComment(_)) => false,
                Piece::Trivia(Trivia::Newlines(_)) => return None,
            };
            Some((span.start as usize, span.end as usize, comma))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two spans far apart are formatted in one pass, and the lines between
    /// them are left as they were.
    #[test]
    fn several_ranges_format_only_their_lines() {
        let src = "View M() {\n    Text( \"a\" )\n    Text( \"b\" )\n    Text( \"c\" )\n}\n";
        let line = |n| line_start(src, n)..line_start(src, n + 1) - 1;
        let done = format_spans(src, parse(src), &[line(3), line(1)]).unwrap();
        assert_eq!(
            done.text,
            "View M() {\n    Text(\"a\")\n    Text( \"b\" )\n    Text(\"c\")\n}\n"
        );
        assert!(done.parsed.errors.is_empty(), "{:?}", done.parsed.errors);
        assert_eq!(done.parsed.views.len(), 1);
        assert_eq!(
            done.edits,
            format_range(src, 1..=1)
                .unwrap()
                .into_iter()
                .chain(format_range(src, 3..=3).unwrap())
                .collect::<Vec<_>>()
        );
    }

    /// Spans inside views print those views alone, and lay them out as the
    /// whole file printed would.
    #[test]
    fn a_view_printed_alone_is_laid_out_as_in_its_file() {
        let src = "// two views\n\nView A() {\n  Text( \"a\" )   #[ size : 2 ]\n}\n\n\
                   private View B(x: Int) {\nRow {\n Text(\"b\")\n}\n}\n";
        let parsed = parse(src);
        let inside: Vec<Range<usize>> = parsed
            .views
            .iter()
            .map(|v| v.span.start as usize + 1..v.span.end as usize - 1)
            .collect();
        assert_eq!(
            parts_holding(src, &parsed, &inside).map(|parts| parts.len()),
            Some(2)
        );
        let done = format_spans(src, parsed, &inside).unwrap();
        assert_eq!(done.text, crate::fmt::format(src).unwrap());
    }

    /// A span inside a preview prints that preview alone (RFC-0077 §7).
    #[test]
    fn a_preview_printed_alone_is_laid_out_as_in_its_file() {
        let src = "View A() {\n    Text(\"a\")\n}\n\npreview  \"one\"#[size:(10,20)] {\n\
                   answer  Http.get( _ )=>ok(1)\nA( )\n}\n";
        let parsed = parse(src);
        let preview = parsed.previews[0].span;
        let inside = preview.start as usize + 1..preview.end as usize - 1;
        let parts = parts_holding(src, &parsed, std::slice::from_ref(&inside)).unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0], preview.start as usize..preview.end as usize);
        let done = format_spans(src, parsed, std::slice::from_ref(&inside)).unwrap();
        assert_eq!(done.text, crate::fmt::format(src).unwrap());
        assert!(
            done.text.ends_with(
                "preview \"one\" #[size: (10, 20)] {\n    answer Http.get(_) => ok(1)\n    A()\n}\n"
            ),
            "{}",
            done.text
        );
    }

    /// No range, no change, and still the parse of the file.
    #[test]
    fn no_range_changes_nothing() {
        let src = "View M() {\n    Text( \"a\" )\n}\n";
        let done = format_spans(src, parse(src), &[]).unwrap();
        assert!(done.edits.is_empty(), "{:?}", done.edits);
        assert_eq!(done.text, src);
    }
}
