//! Colours of a document, a line at a time.
//!
//! Two layers, as in a whole-file highlight pass:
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

use crate::syntax::Kind;

/// A colour of code: 0 is plain, `k.index() + 1` is the [`Kind`] `k`.
pub type Style = u8;

/// Plain text.
pub const PLAIN: Style = 0;

/// The style of a highlight kind.
#[must_use]
pub const fn style_of(kind: Kind) -> Style {
    kind as Style + 1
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
