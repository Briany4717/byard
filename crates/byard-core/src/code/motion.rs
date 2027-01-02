//! Where the caret goes inside a line: to the next grapheme, over a word, to
//! the first character that is not indentation, and between byte offsets and
//! the columns a reader counts.
//!
//! Every function takes a line and a byte offset on a grapheme boundary, and
//! gives one back, so a decomposed accent, a flag or an emoji with a skin
//! tone is one step of the caret.

use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// The grapheme boundary after `col`, or the line's end.
#[must_use]
pub fn next_grapheme(line: &str, col: usize) -> usize {
    if col >= line.len() {
        return line.len();
    }
    let mut cursor = GraphemeCursor::new(col, line.len(), true);
    cursor
        .next_boundary(line, 0)
        .ok()
        .flatten()
        .unwrap_or(line.len())
}

/// The grapheme boundary before `col`, or 0.
#[must_use]
pub fn prev_grapheme(line: &str, col: usize) -> usize {
    if col == 0 {
        return 0;
    }
    let col = col.min(line.len());
    let mut cursor = GraphemeCursor::new(col, line.len(), true);
    cursor.prev_boundary(line, 0).ok().flatten().unwrap_or(0)
}

/// What a grapheme is, for moving by word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Spaces and tabs.
    Space,
    /// A letter, a digit or `_`, in any script.
    Word,
    /// Anything else: punctuation, operators, symbols.
    Punct,
}

/// The class of a grapheme, by its first character: a letter with a
/// combining accent is a letter.
#[must_use]
pub fn class_of(grapheme: &str) -> Class {
    match grapheme.chars().next() {
        Some(c) if c.is_whitespace() => Class::Space,
        Some(c) if c.is_alphanumeric() || c == '_' => Class::Word,
        _ => Class::Punct,
    }
}

/// Whether `c` is a character of a word.
#[must_use]
pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The end of the word or run of punctuation at or after `col`, past any
/// spaces before it: where the word modifier and Right go. At the end of the
/// line it stays there; the caller goes on to the next line.
#[must_use]
pub fn word_right(line: &str, col: usize) -> usize {
    let mut at = col.min(line.len());
    let mut class = None;
    for (i, g) in line[at..].grapheme_indices(true) {
        let c = class_of(g);
        match class {
            None if c == Class::Space => {}
            None => class = Some(c),
            Some(k) if k != c => return at + i,
            Some(_) => {}
        }
    }
    at = line.len();
    at
}

/// The start of the word or run of punctuation before `col`, past any spaces
/// before the caret: where the word modifier and Left go.
#[must_use]
pub fn word_left(line: &str, col: usize) -> usize {
    let col = col.min(line.len());
    let mut class = None;
    let mut start = col;
    for (i, g) in line[..col].grapheme_indices(true).rev() {
        let c = class_of(g);
        match class {
            None if c == Class::Space => start = i,
            None => {
                class = Some(c);
                start = i;
            }
            Some(k) if k != c => return start,
            Some(_) => start = i,
        }
    }
    if class.is_some() { start } else { 0 }
}

/// The word, or run of punctuation, or run of spaces under `col`: what a
/// double press selects. A press right after a word selects that word.
#[must_use]
pub fn word_at(line: &str, col: usize) -> (usize, usize) {
    if line.is_empty() {
        return (0, 0);
    }
    let col = col.min(line.len());
    let graphemes: Vec<(usize, &str)> = line.grapheme_indices(true).collect();
    let mut idx = graphemes
        .iter()
        .position(|(i, g)| col < i + g.len())
        .unwrap_or(graphemes.len() - 1);
    // Right after a word, the word is meant, not the space after it.
    if idx > 0
        && graphemes[idx].0 == col
        && class_of(graphemes[idx].1) != Class::Word
        && class_of(graphemes[idx - 1].1) == Class::Word
    {
        idx -= 1;
    }
    let class = class_of(graphemes[idx].1);
    let mut lo = idx;
    while lo > 0 && class_of(graphemes[lo - 1].1) == class {
        lo -= 1;
    }
    let mut hi = idx;
    while hi + 1 < graphemes.len() && class_of(graphemes[hi + 1].1) == class {
        hi += 1;
    }
    (graphemes[lo].0, graphemes[hi].0 + graphemes[hi].1.len())
}

/// The byte offset of the line's first character that is not a space or a
/// tab, or the line's length when it has none.
#[must_use]
pub fn first_non_blank(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

/// Where Home goes from `col`: to the first character that is not
/// indentation, or, from there, to the start of the line.
#[must_use]
pub fn smart_home(line: &str, col: usize) -> usize {
    let first = first_non_blank(line);
    if col == first { 0 } else { first }
}

/// The column a reader counts at byte `col`: one for each grapheme, and a
/// tab to the next stop of `tab` columns.
#[must_use]
pub fn visual_col(line: &str, col: usize, tab: usize) -> usize {
    let tab = tab.max(1);
    let mut v = 0;
    for (i, g) in line.grapheme_indices(true) {
        if i >= col {
            break;
        }
        v = if g == "\t" {
            (v / tab + 1) * tab
        } else {
            v + 1
        };
    }
    v
}

/// The byte offset nearest visual column `target`, never past the line's
/// end: where the caret lands on a line above or below.
#[must_use]
pub fn col_at_visual(line: &str, target: usize, tab: usize) -> usize {
    let tab = tab.max(1);
    let mut v = 0;
    for (i, g) in line.grapheme_indices(true) {
        let next = if g == "\t" {
            (v / tab + 1) * tab
        } else {
            v + 1
        };
        if next > target {
            // Past the middle of a tab lands after it.
            return if target - v > (next - v) / 2 {
                i + g.len()
            } else {
                i
            };
        }
        v = next;
    }
    line.len()
}

/// The line's indentation as written: its leading spaces and tabs.
#[must_use]
pub fn indentation(line: &str) -> &str {
    &line[..first_non_blank(line)]
}

/// How many columns the line's indentation takes.
#[must_use]
pub fn indent_width(line: &str, tab: usize) -> usize {
    visual_col(line, first_non_blank(line), tab)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphemes_are_one_step_each() {
        let line = "a\u{1F44D}\u{1F3FD}e\u{301}\u{1F1EF}\u{1F1F5}";
        let mut stops = vec![0];
        let mut at = 0;
        while at < line.len() {
            at = next_grapheme(line, at);
            stops.push(at);
        }
        assert_eq!(stops, vec![0, 1, 9, 12, 20]);
        let mut back = vec![line.len()];
        let mut at = line.len();
        while at > 0 {
            at = prev_grapheme(line, at);
            back.push(at);
        }
        back.reverse();
        assert_eq!(back, stops);
    }

    #[test]
    fn words_move_over_letters_of_any_script_and_punctuation_runs() {
        let line = "  let naïve = café.size()";
        assert_eq!(word_right(line, 0), 5);
        assert_eq!(word_right(line, 5), 12);
        assert_eq!(word_right(line, 12), 14);
        assert_eq!(word_right(line, 14), 20);
        assert_eq!(word_right(line, 20), 21);
        assert_eq!(word_left(line, 20), 15);
        assert_eq!(word_left(line, 15), 13);
        assert_eq!(word_left(line, 6), 2);
        assert_eq!(word_left(line, 2), 0);
        // A decomposed accent is part of its letter.
        assert_eq!(word_right("cafe\u{301} x", 0), 6);
    }

    #[test]
    fn a_double_press_takes_the_word_under_it() {
        let line = "Text(\"hello world\")";
        assert_eq!(word_at(line, 1), (0, 4));
        assert_eq!(word_at(line, 4), (0, 4));
        assert_eq!(word_at(line, 8), (6, 11));
        assert_eq!(word_at(line, 11), (6, 11));
        assert_eq!(word_at("a   b", 2), (1, 4));
        assert_eq!(word_at("", 0), (0, 0));
    }

    #[test]
    fn home_goes_to_the_code_then_the_start() {
        assert_eq!(smart_home("    x = 1", 7), 4);
        assert_eq!(smart_home("    x = 1", 4), 0);
        assert_eq!(smart_home("    x = 1", 0), 4);
        assert_eq!(smart_home("    ", 2), 4);
    }

    #[test]
    fn visual_columns_expand_tabs() {
        assert_eq!(visual_col("\tab", 1, 4), 4);
        assert_eq!(visual_col("a\tb", 2, 4), 4);
        assert_eq!(col_at_visual("\tab", 4, 4), 1);
        assert_eq!(col_at_visual("\tab", 1, 4), 0);
        assert_eq!(col_at_visual("\tab", 3, 4), 1);
        assert_eq!(col_at_visual("ab", 9, 4), 2);
        assert_eq!(col_at_visual("e\u{301}x", 1, 4), 3);
        assert_eq!(indent_width("\t  x", 4), 6);
    }
}
