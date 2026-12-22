//! Colours of a document, a line at a time.
//!
//! Two layers, as [`crate::highlight`] has them for a whole file:
//!
//! - the **lexical** layer is worked out by the document itself, through a
//!   [`Highlighter`], for the lines that are drawn and the lines above them.
//!   A highlighter reads one line given the state the line before left
//!   (inside a block comment, inside a string written over lines), so a
//!   change re-reads the lines it touched, and the lines after only while
//!   the state they start in differs from before;
//! - the **semantic** layer is what a full parse knows (a view's name, an
//!   attribute, an event). It is too slow to redo on every key, so whoever
//!   owns the document works it out on another thread and hands it in with
//!   the version it read ([`crate::code::Buffer::set_semantic`]); lines
//!   changed since keep their lexical colours until the next one arrives.
//!
//! A colour is a [`Style`]: 0 for plain text, and one more than a
//! [`Kind`]'s index for the rest, so a language other than byld colours its
//! code with the same eleven kinds and an editor's palette serves both.

use crate::highlight::Kind;
use crate::lexer::{Piece, Trivia, lex_with_trivia};

/// A colour of code: 0 is plain, `k.index() + 1` is the [`Kind`] `k`.
pub type Style = u8;

/// Plain text.
pub const PLAIN: Style = 0;

/// The style of a highlight kind.
#[must_use]
pub const fn style_of(kind: Kind) -> Style {
    kind.index() as Style + 1
}

/// The kind of a style, `None` for plain.
#[must_use]
pub fn kind_of(style: Style) -> Option<Kind> {
    Kind::ALL.get(usize::from(style).checked_sub(1)?).copied()
}

/// A piece of one line in one style: bytes `start..end` of the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// The first byte.
    pub start: u32,
    /// The byte after the last.
    pub end: u32,
    /// Its colour.
    pub style: Style,
}

impl Span {
    /// Bytes `start..end` in `style`.
    #[must_use]
    pub fn new(start: usize, end: usize, style: Style) -> Self {
        Self {
            start: u32::try_from(start).unwrap_or(u32::MAX),
            end: u32::try_from(end).unwrap_or(u32::MAX),
            style,
        }
    }
}

/// Reads the colours of a language one line at a time.
///
/// `state` is what the line before left: 0 at the top of a file, and
/// whatever a highlighter returns for constructs that run over lines. A
/// highlighter whose state never leaves 0 colours any line on its own, which
/// is what lets a document colour only the lines in view.
pub trait Highlighter: Send + Sync {
    /// Pushes the spans of `line`, in order and not overlapping, onto `out`,
    /// and returns the state the next line starts in.
    fn line(&self, state: u32, line: &str, out: &mut Vec<Span>) -> u32;
}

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

/// The runs of one line to draw: the lexical spans with the semantic ones
/// over them, where a semantic span wins inside a lexical one (a name in a
/// string's interpolation is a name), as `(start, end, style)` covering the
/// whole line, plain between.
pub fn runs(len: usize, lexical: &[Span], semantic: &[Span], out: &mut Vec<(usize, usize, Style)>) {
    out.clear();
    if len == 0 {
        return;
    }
    // Runs go after `floor`, a run of the same style joining the one before
    // it. Everything is written in `out`, which a caller keeps between
    // lines: a line drawn allocates nothing once it is large enough.
    let push =
        |s: usize, e: usize, style: Style, floor: usize, out: &mut Vec<(usize, usize, Style)>| {
            if e <= s {
                return;
            }
            if out.len() > floor {
                if let Some(last) = out.last_mut() {
                    if last.2 == style && last.1 == s {
                        last.1 = e;
                        return;
                    }
                }
            }
            out.push((s, e, style));
        };
    // The lexical layer as runs covering the line.
    let mut at = 0;
    for span in lexical {
        let (s, e) = (
            (span.start as usize).clamp(at, len),
            (span.end as usize).min(len),
        );
        push(at, s, PLAIN, 0, out);
        push(s, e, span.style, 0, out);
        at = at.max(e);
    }
    push(at, len, PLAIN, 0, out);
    if semantic.is_empty() {
        return;
    }
    // The semantic spans cut into those runs, written after them; the
    // lexical runs are then taken off the front.
    let base = out.len();
    let mut sem = semantic.iter().peekable();
    for i in 0..base {
        let (s, e, style) = out[i];
        let mut at = s;
        while let Some(span) = sem.peek() {
            let (ss, se) = (span.start as usize, (span.end as usize).min(len));
            if ss >= e {
                break;
            }
            if se <= at {
                sem.next();
                continue;
            }
            let ss = ss.max(at);
            push(at, ss, style, base, out);
            let end = se.min(e);
            push(ss, end, span.style, base, out);
            at = end;
            if se <= e {
                sem.next();
            } else {
                break;
            }
        }
        push(at, e, style, base, out);
    }
    out.drain(..base);
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut dirs = vec![root.join("examples"), root.join("crates/glowjar/src")];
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
}
