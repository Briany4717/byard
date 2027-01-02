//! Byld lexer for the shared editor's incremental highlighter.
use crate::highlight::Kind;
use crate::lexer::{Piece, Trivia, lex_with_trivia};
pub use byard_core::code::highlight::*;

/// byld's lexical colours, from the compiler's own lexer: the same kinds
/// [`crate::highlight::lexical`] gives for the whole file, worked out a line
/// at a time.
#[derive(Clone, Copy, Debug, Default)]
pub struct Byld;

/// Inside nothing that runs over lines.
const NORMAL: u32 = 0;
/// Inside a `/* */` comment; the low byte is how deep, from 1.
const COMMENT: u32 = 0x100;
/// Inside a `"""` string.
const TRIPLE: u32 = 0x200;
/// Inside a `"` string written over lines; the low byte is how many `{` of
/// interpolation are open in it.
const STRING: u32 = 0x300;

impl Highlighter for Byld {
    fn line(&self, state: u32, line: &str, out: &mut Vec<Span>) -> u32 {
        let (resumed, state) = resume(state, line, out);
        if state != NORMAL {
            return state;
        }
        normal(line, resumed, out)
    }
}

/// Colours the end of a construct the line before left open, and gives where
/// it ends and the state there: [`NORMAL`] once it closed on this line.
fn resume(state: u32, line: &str, out: &mut Vec<Span>) -> (usize, u32) {
    let kind = state & 0xF00;
    let low = state & 0xFF;
    let bytes = line.as_bytes();
    let (end, next) = match kind {
        COMMENT => {
            let mut depth = low.max(1);
            let mut i = 0;
            let mut closed = None;
            while i < bytes.len() {
                if bytes[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        closed = Some(i);
                        break;
                    }
                } else if bytes[i..].starts_with(b"/*") {
                    depth = (depth + 1).min(0xFF);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            match closed {
                Some(at) => (at, NORMAL),
                None => (line.len(), COMMENT | depth),
            }
        }
        TRIPLE => match triple_end(bytes, 0) {
            Some(at) => (at, NORMAL),
            None => (line.len(), TRIPLE),
        },
        STRING => match string_end(bytes, 0, low) {
            Ok(at) => (at, NORMAL),
            Err(open) => (line.len(), STRING | open.min(0xFF)),
        },
        _ => return (0, NORMAL),
    };
    let style = if kind == COMMENT {
        style_of(Kind::Comment)
    } else {
        style_of(Kind::String)
    };
    if end > 0 {
        out.push(Span::new(0, end, style));
    }
    (end, next)
}

/// Where the `"""` closing a triple string ends, scanning from `from`.
fn triple_end(bytes: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
        } else if bytes[i..].starts_with(b"\"\"\"") {
            return Some(i + 3);
        } else {
            i += 1;
        }
    }
    None
}

/// Where the quote closing a string ends, scanning from `from` with `braces`
/// interpolations open; or how many are open at the end of the line.
fn string_end(bytes: &[u8], from: usize, braces: u32) -> Result<usize, u32> {
    let mut i = from;
    let mut open = braces;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'"' if open == 0 => return Ok(i + 1),
            b'{' => open += 1,
            b'}' if open > 0 => open -= 1,
            _ => {}
        }
        i += 1;
    }
    Err(open)
}

/// Colours `line[from..]`, which starts outside any construct, with the
/// lexer, and gives the state at its end.
fn normal(line: &str, from: usize, out: &mut Vec<Span>) -> u32 {
    let rest = &line[from..];
    if rest.trim().is_empty() {
        return NORMAL;
    }
    let file = lex_with_trivia(rest);
    // An unterminated string or comment runs to the end of the line here,
    // and its state carries it into the next.
    let open = file
        .errors
        .iter()
        .filter_map(|e| match e {
            crate::CompileError::UnterminatedString { span }
            | crate::CompileError::UnterminatedComment { span } => Some(span.start as usize),
            _ => None,
        })
        .min();
    for (piece, span) in &file.pieces {
        let (s, e) = (span.start as usize, span.end as usize);
        if open.is_some_and(|o| s >= o) {
            break;
        }
        let kind = match piece {
            Piece::Trivia(Trivia::LineComment(_)) => Some(Kind::Comment),
            Piece::Trivia(Trivia::Newlines(_)) => None,
            Piece::Token(token) => crate::highlight::token_kind(token),
        };
        if let Some(kind) = kind {
            out.push(Span::new(from + s, from + e, style_of(kind)));
        }
    }
    let Some(o) = open else {
        return NORMAL;
    };
    let at = from + o;
    let bytes = line.as_bytes();
    let (style, state) = if bytes[at..].starts_with(b"/*") {
        let mut depth = 0u32;
        let mut i = at;
        while i < bytes.len() {
            if bytes[i..].starts_with(b"/*") {
                depth += 1;
                i += 2;
            } else if bytes[i..].starts_with(b"*/") {
                depth = depth.saturating_sub(1);
                i += 2;
            } else {
                i += 1;
            }
        }
        (style_of(Kind::Comment), COMMENT | depth.clamp(1, 0xFF))
    } else if bytes[at..].starts_with(b"\"\"\"") {
        (style_of(Kind::String), TRIPLE)
    } else {
        let open = string_end(bytes, at + 1, 0).err().unwrap_or(0);
        (style_of(Kind::String), STRING | open.min(0xFF))
    };
    out.push(Span::new(at, line.len(), style));
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::{Buffer, Pos, Selection};
    use std::sync::Arc;

    fn colour(lines: &[&str]) -> Vec<Vec<Span>> {
        let mut state = 0;
        lines
            .iter()
            .map(|l| {
                let mut out = Vec::new();
                state = Byld.line(state, l, &mut out);
                out
            })
            .collect()
    }

    /// The kind of every byte of a file, from the whole-file layer.
    fn whole(source: &str) -> Vec<Option<Kind>> {
        let mut kinds = vec![None; source.len()];
        for h in crate::highlight::lexical(source) {
            for k in &mut kinds[h.span.start as usize..h.span.end as usize] {
                *k = Some(h.kind);
            }
        }
        // A line break inside a string or a comment belongs to no line.
        for (k, b) in kinds.iter_mut().zip(source.bytes()) {
            if b == b'\n' {
                *k = None;
            }
        }
        kinds
    }

    /// The kind of every byte of a file, a line at a time.
    fn by_line(source: &str) -> Vec<Option<Kind>> {
        let mut kinds = vec![None; source.len()];
        let mut state = 0;
        let mut at = 0;
        for line in source.split('\n') {
            let mut spans = Vec::new();
            state = Byld.line(state, line, &mut spans);
            for s in spans {
                for k in &mut kinds[at + s.start as usize..at + s.end as usize] {
                    *k = kind_of(s.style);
                }
            }
            at += line.len() + 1;
        }
        kinds
    }

    #[test]
    fn a_line_is_coloured_as_the_whole_file_colours_it() {
        let src = "View Main() {\n    var n = 1 // count\n    Text(\"{n} items\") #[size: 12]\n}";
        assert_eq!(by_line(src), whole(src));
    }

    #[test]
    fn constructs_over_lines_carry_their_state() {
        let src =
            "let a = 1 /* one\n two /* nested */ still\n end */ let b = \"\"\"x\ny\n\"\"\" + 2";
        assert_eq!(by_line(src), whole(src));
        let spans = colour(&["x /* a", "b */ y"]);
        assert_eq!(spans[1][0], Span::new(0, 4, style_of(Kind::Comment)));
    }

    #[test]
    fn every_example_and_guide_sample_colours_the_same_by_line() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files = Vec::new();
        let mut dirs = vec![root.join("examples"), root.join("crates/iris/src")];
        while let Some(dir) = dirs.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "byd") {
                    files.push(p);
                }
            }
        }
        assert!(files.len() > 10, "{files:?}");
        for f in files {
            let src = std::fs::read_to_string(&f).unwrap().replace("\r\n", "\n");
            assert_eq!(by_line(&src), whole(&src), "{}", f.display());
        }
    }

    #[test]
    fn semantic_spans_cut_into_the_lexical_runs() {
        let mut out = Vec::new();
        runs(
            10,
            &[Span::new(2, 8, 6)],
            &[Span::new(4, 5, 4), Span::new(9, 10, 10)],
            &mut out,
        );
        assert_eq!(
            out,
            vec![
                (0, 2, 0),
                (2, 4, 6),
                (4, 5, 4),
                (5, 8, 6),
                (8, 9, 0),
                (9, 10, 10)
            ]
        );
        runs(3, &[], &[], &mut out);
        assert_eq!(out, vec![(0, 3, 0)]);
    }
    #[test]
    fn colours_follow_their_lines_and_late_semantic_colours_are_carried_over() {
        let mut b = Buffer::new("let a = 1\nlet b = 2", Some(Arc::new(Byld)));
        let mut out = Vec::new();
        b.line_runs(1, &mut out);
        assert_eq!(out[0], (0, 3, 1));
        let v = b.version();
        // A line is inserted above, after the semantic pass read the text.
        b.set_selection(Selection::caret(Pos::new(0, 0)));
        b.type_text("x", 0);
        b.newline(0);
        let taken = b.set_semantic(v, vec![vec![Span::new(4, 5, 4)], vec![Span::new(4, 5, 4)]]);
        assert!(taken);
        // The line typed into lost its semantic colours; the other kept them,
        // one line further down.
        b.line_runs(2, &mut out);
        assert!(out.contains(&(4, 5, 4)), "{out:?}");
        b.line_runs(1, &mut out);
        assert!(!out.contains(&(4, 5, 4)), "{out:?}");
        // A layer for a text the log no longer reaches is refused.
        assert!(!b.set_semantic(v + 100, Vec::new()));
    }
    #[test]
    fn brackets_are_counted_from_the_top_and_not_in_a_text() {
        let mut b = Buffer::new(
            "a {\n b(\"(\", [1]) // {\n}\n",
            Some(std::sync::Arc::new(crate::code::Byld)),
        );
        let on = |b: &mut Buffer, i: usize| {
            let mut out = Vec::new();
            b.brackets_on(i, &mut out);
            out
        };
        assert_eq!(on(&mut b, 2), [(0, 0)]);
        assert_eq!(on(&mut b, 1), [(2, 1), (8, 2), (10, 2), (11, 1)]);
        b.edit(&[(Pos::new(0, 2), Pos::new(0, 3), "")], None);
        assert_eq!(on(&mut b, 1), [(2, 0), (8, 1), (10, 1), (11, 0)]);
    }
}
