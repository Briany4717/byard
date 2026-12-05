//! Formatting part of a file (RFC-0044 §4).
//!
//! The layout of a line depends on the brackets around it, so the whole file
//! is formatted and only the changes that touch the asked-for lines are
//! returned. The formatter writes nothing but the space between tokens, and
//! the commas that end a list, so the two texts line up token by token and a
//! change is the text between two of them.

use std::ops::RangeInclusive;

use super::{FmtError, format, keeps_meaning};
use crate::lexer::{Piece, Token, lex_with_trivia};
use crate::parser::parse;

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

/// The changes [`format()`] would make on `lines` of `source` (0-based, both
/// ends included), in the order they appear. Applying all of them gives a file
/// that means what `source` does.
///
/// # Errors
///
/// As [`format()`]: [`FmtError::Syntax`] when `source` does not parse, and
/// [`FmtError::ChangedMeaning`] when the safety check refuses either the
/// formatted file or the file with only these changes made.
pub fn format_range(source: &str, lines: RangeInclusive<usize>) -> Result<Vec<Edit>, FmtError> {
    let formatted = format(source)?;
    let before = tokens(source);
    let after = tokens(&formatted);

    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(source.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let line_of = |at: usize| line_starts.partition_point(|&s| s <= at) - 1;

    let mut edits = Vec::new();
    // Where the previous pair of tokens ends, in each text.
    let (mut from, mut to) = (0usize, 0usize);
    let (mut i, mut j) = (0usize, 0usize);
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
        let (old, new) = (&source[from..end], &formatted[to..new_end]);
        if old != new {
            // The text between two tokens touches every line from the one it
            // starts on to the one the next token is on.
            if line_of(from) <= *lines.end() && line_of(end) >= *lines.start() {
                edits.push(Edit {
                    start: from,
                    end,
                    text: new.to_string(),
                });
            }
        }
        let Some((a, b)) = pair else { break };
        (from, to) = (a.1, b.1);
        i += 1;
        j += 1;
    }

    if keeps_meaning(&parse(source), &apply(source, &edits)) {
        Ok(edits)
    } else {
        Err(FmtError::ChangedMeaning)
    }
}

/// `source` with `edits`, which are in order and do not overlap, made.
fn apply(source: &str, edits: &[Edit]) -> String {
    let mut out = String::with_capacity(source.len());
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
                Piece::Trivia(crate::lexer::Trivia::LineComment(_)) => false,
                Piece::Trivia(crate::lexer::Trivia::Newlines(_)) => return None,
            };
            Some((span.start as usize, span.end as usize, comma))
        })
        .collect()
}
