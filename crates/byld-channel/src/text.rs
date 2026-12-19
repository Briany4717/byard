//! Positions as the protocol counts them (a line, and a column in UTF-16
//! code units) and as Rust does (a byte offset), a text with the editor's
//! changes made, and the `file:` URIs that name files.

use std::path::{Path, PathBuf};

use lsp_types::{Position, Range, TextDocumentContentChangeEvent, Uri};

/// The byte offset of `position` in `text`. A line past the end is the end
/// of the text; a column past the end of its line is the end of the line,
/// and one inside a character's two code units is the character's start.
#[must_use]
pub fn offset(text: &str, position: Position) -> usize {
    let mut line_start = 0;
    for _ in 0..position.line {
        match text[line_start..].find('\n') {
            Some(n) => line_start += n + 1,
            None => return text.len(),
        }
    }
    let line_end = text[line_start..]
        .find('\n')
        .map_or(text.len(), |n| line_start + n);
    let line = &text[line_start..line_end];
    let mut units = 0u32;
    for (at, c) in line.char_indices() {
        let width = u32::try_from(c.len_utf16()).unwrap_or(2);
        if units + width > position.character {
            return line_start + at;
        }
        units += width;
    }
    line_end
}

/// The position of byte `offset` of `text`. An offset inside a character is
/// that character's start; one past the end is the end.
#[must_use]
pub fn position(text: &str, offset: usize) -> Position {
    let mut at = offset.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let before = &text[..at];
    let line = before.bytes().filter(|&b| b == b'\n').count();
    let line_start = before.rfind('\n').map_or(0, |n| n + 1);
    let character: usize = before[line_start..].chars().map(char::len_utf16).sum();
    Position::new(
        u32::try_from(line).unwrap_or(u32::MAX),
        u32::try_from(character).unwrap_or(u32::MAX),
    )
}

/// The range of bytes `start..end` of `text`.
#[must_use]
pub fn range(text: &str, start: usize, end: usize) -> Range {
    Range::new(position(text, start), position(text, end))
}

/// Why a change could not be made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadRange(pub Range);

impl std::fmt::Display for BadRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Range { start, end } = self.0;
        write!(
            f,
            "the range {}:{} to {}:{} ends before it starts",
            start.line, start.character, end.line, end.character
        )
    }
}

impl std::error::Error for BadRange {}

/// Makes `changes` on `text`, in order: each replaces its range, or the whole
/// text when it has none.
///
/// # Errors
///
/// [`BadRange`] for a range whose end is before its start; the text is then
/// as the changes before it left it.
pub fn apply(
    text: &mut String,
    changes: &[TextDocumentContentChangeEvent],
) -> Result<(), BadRange> {
    for change in changes {
        match change.range {
            None => {
                text.clear();
                text.push_str(&change.text);
            }
            Some(range) => {
                let start = offset(text, range.start);
                let end = offset(text, range.end);
                if end < start {
                    return Err(BadRange(range));
                }
                text.replace_range(start..end, &change.text);
            }
        }
    }
    Ok(())
}

/// The path a `file:` URI names, or `None` for another scheme or a URI that
/// does not read.
#[must_use]
pub fn path_of(uri: &Uri) -> Option<PathBuf> {
    url::Url::parse(uri.as_str()).ok()?.to_file_path().ok()
}

/// The `file:` URI of the absolute path `path`, as an editor writes it.
#[must_use]
pub fn uri_of(path: &Path) -> Option<Uri> {
    url::Url::from_file_path(path).ok()?.as_str().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_count_utf16_units_and_offsets_count_bytes() {
        let text = "a\nb\u{e9}\u{1F600}c\n";
        // `é` is one unit and two bytes; the emoji is two units and four.
        assert_eq!(offset(text, Position::new(1, 0)), 2);
        assert_eq!(offset(text, Position::new(1, 2)), 5);
        assert_eq!(offset(text, Position::new(1, 4)), 9);
        // Inside the emoji's two units: its start.
        assert_eq!(offset(text, Position::new(1, 3)), 5);
        // Past the line, past the text.
        assert_eq!(offset(text, Position::new(1, 99)), 10);
        assert_eq!(offset(text, Position::new(9, 0)), text.len());
        for at in [0, 2, 5, 9, 10, text.len()] {
            assert_eq!(offset(text, position(text, at)), at, "{at}");
        }
        assert_eq!(position(text, 6), Position::new(1, 2));
        assert_eq!(
            range(text, 2, 5),
            Range::new(Position::new(1, 0), Position::new(1, 2))
        );
    }

    #[test]
    fn changes_are_made_in_order() {
        let mut text = "View A {\n}\n".to_string();
        let change = |range: Option<Range>, text: &str| TextDocumentContentChangeEvent {
            range,
            range_length: None,
            text: text.into(),
        };
        apply(
            &mut text,
            &[
                change(
                    Some(Range::new(Position::new(0, 5), Position::new(0, 6))),
                    "Main",
                ),
                change(
                    Some(Range::new(Position::new(1, 0), Position::new(1, 0))),
                    "    Text(\"x\")\n",
                ),
            ],
        )
        .unwrap();
        assert_eq!(text, "View Main {\n    Text(\"x\")\n}\n");
        apply(&mut text, &[change(None, "whole")]).unwrap();
        assert_eq!(text, "whole");
        let backwards = Range::new(Position::new(0, 3), Position::new(0, 1));
        assert_eq!(
            apply(&mut text, &[change(Some(backwards), "")]),
            Err(BadRange(backwards))
        );
    }

    #[test]
    fn a_file_uri_names_its_path_and_back() {
        let dir = std::env::temp_dir().join("a b");
        let uri = uri_of(&dir).unwrap();
        assert!(uri.as_str().starts_with("file:"), "{}", uri.as_str());
        assert!(uri.as_str().contains("a%20b"), "{}", uri.as_str());
        assert_eq!(path_of(&uri), Some(dir));
        assert_eq!(path_of(&"https://byard.dev/a".parse().unwrap()), None);
    }
}
