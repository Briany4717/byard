//! Sticky lines: for each line of a file, the lines that open the blocks it
//! is inside (a `View`, a `Row #[...] {`, a `for`, a `when`), which the code
//! view keeps at its top while that line is the first one shown, as an
//! IDE's sticky lines do.
//!
//! A block's line is where the statement that opens it starts, not where its
//! `{` is: `Box #[` written over three lines opens at the `Box`. byld is read
//! with the compiler's own lexer, so a brace in a string or a comment is not
//! one, and the languages whose blocks are between braces by their colours.
//! Other files have no blocks.

use std::sync::Arc;

use byard_compiler::Token;
use byard_compiler::code::highlight::{Style, style_of};
use byard_compiler::highlight::Kind;

use crate::languages::Language;

/// The most lines kept at the top: the outermost blocks, as the IDE keeps
/// them.
pub const MAX_STICKY: usize = 5;

/// What the reader of a file saw that matters here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    /// `{`, or another opening bracket (`(`, `[`, `#[`).
    Open { brace: bool },
    /// `}`, or another closing bracket.
    Close { brace: bool },
    /// Anything else that is not a space.
    Word,
}

/// For each of the first `lines` lines of `text`, in `language`, the lines
/// (from 1) of the blocks it is inside, outermost first, at most
/// [`MAX_STICKY`]. `starts` are the bytes the lines start at.
#[must_use]
pub fn sticky_lines(
    text: &str,
    starts: &[usize],
    language: &Arc<Language>,
    lines: usize,
) -> Vec<Vec<i64>> {
    let marks = if language.is_byld() {
        byld_marks(text)
    } else if language.has_blocks() {
        painted_marks(text, &language.paint(text))
    } else {
        return vec![Vec::new(); lines];
    };
    let line_of = |at: usize| starts.partition_point(|s| *s <= at).saturating_sub(1);
    let mut out = Vec::with_capacity(lines);
    // Each open bracket: whether it is a brace, the line its statement
    // started on, and for a brace the statement it is inside, which goes on
    // once it closes (a `{}` written in a call's arguments).
    let mut open: Vec<(bool, usize, Option<usize>)> = Vec::new();
    let mut statement: Option<usize> = None;
    let mut next = marks.iter().peekable();
    for line in 0..lines {
        out.push(
            open.iter()
                .filter(|(brace, _, _)| *brace)
                .take(MAX_STICKY)
                .map(|(_, header, _)| i64::try_from(header + 1).unwrap_or(i64::MAX))
                .collect(),
        );
        // A line break ends a statement unless a bracket other than a brace
        // is still open, as in an attribute block over several lines.
        if open.last().is_none_or(|(brace, _, _)| *brace) {
            statement = None;
        }
        while let Some((mark, _)) = next.next_if(|(_, at)| line_of(*at) == line) {
            if statement.is_none() && open.last().is_none_or(|(brace, _, _)| *brace) {
                statement = Some(line);
            }
            match *mark {
                Mark::Open { brace: true } => {
                    open.push((true, statement.unwrap_or(line), statement));
                    statement = None;
                }
                Mark::Open { brace: false } => open.push((false, line, None)),
                Mark::Close { brace: true } => {
                    // A brace closes what is open inside it too, so a stray
                    // bracket does not keep a block open for the rest.
                    let mut outer = None;
                    while let Some((brace, _, before)) = open.pop() {
                        if brace {
                            outer = before;
                            break;
                        }
                    }
                    // Inside a bracket, the statement around the braces goes
                    // on; at a block's level, the next one starts.
                    statement = if open.last().is_some_and(|(brace, _, _)| !*brace) {
                        outer
                    } else {
                        None
                    };
                }
                Mark::Close { brace: false } => {
                    if open.last().is_some_and(|(brace, _, _)| !*brace) {
                        open.pop();
                    }
                }
                Mark::Word => {}
            }
        }
    }
    out
}

/// The marks of a byld file, from its tokens.
fn byld_marks(text: &str) -> Vec<(Mark, usize)> {
    byard_compiler::lexer::lex(text)
        .tokens
        .iter()
        .map(|(token, span)| {
            let mark = match token {
                Token::LBrace => Mark::Open { brace: true },
                Token::RBrace => Mark::Close { brace: true },
                Token::LParen | Token::LBrack | Token::HashBracket => Mark::Open { brace: false },
                Token::RParen | Token::RBracket => Mark::Close { brace: false },
                _ => Mark::Word,
            };
            (mark, usize::try_from(span.start).unwrap_or(usize::MAX))
        })
        .collect()
}

/// The marks of a file whose blocks are between braces, from its colours: a
/// brace in a comment or a string is none.
fn painted_marks(text: &str, styles: &[Style]) -> Vec<(Mark, usize)> {
    let (comment, string) = (style_of(Kind::Comment), style_of(Kind::String));
    let mut out = Vec::new();
    for (at, (b, style)) in text.bytes().zip(styles).enumerate() {
        if *style == comment || b.is_ascii_whitespace() {
            continue;
        }
        let mark = match b {
            _ if *style == string => Mark::Word,
            b'{' => Mark::Open { brace: true },
            b'}' => Mark::Close { brace: true },
            b'(' | b'[' => Mark::Open { brace: false },
            b')' | b']' => Mark::Close { brace: false },
            _ => Mark::Word,
        };
        out.push((mark, at));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(text: &str, file: &str) -> Vec<Vec<i64>> {
        let language = crate::languages::Languages::default().of(file.as_ref());
        let starts: Vec<usize> = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(at, _)| at + 1))
            .collect();
        let lines = text.lines().count();
        sticky_lines(text, &starts, &language, lines)
    }

    #[test]
    fn each_line_has_the_blocks_it_is_inside() {
        let text = "View Card(title: Str) {\n    Column #[gap: 4] {\n        Text(title)\n        for item in items {\n            Text(item)\n        }\n    }\n}\n";
        let sticky = of(text, "a.byd");
        assert_eq!(sticky[0], Vec::<i64>::new());
        assert_eq!(sticky[1], vec![1]);
        assert_eq!(sticky[2], vec![1, 2]);
        assert_eq!(sticky[4], vec![1, 2, 4]);
        assert_eq!(sticky[6], vec![1, 2]);
        assert_eq!(sticky[7], vec![1]);
    }

    #[test]
    fn a_block_opens_where_its_statement_starts() {
        let text = "View Main() {\n    Box #[\n        p: 8,\n        bg: 0x101010,\n    ] {\n        Text(\"{a} }\")\n    }\n}\n";
        let sticky = of(text, "a.byd");
        // Inside the box, the box's line is kept, not the `] {` one; the
        // brace in the string closes nothing.
        assert_eq!(sticky[5], vec![1, 2]);
        assert_eq!(sticky[6], vec![1, 2]);
    }

    #[test]
    fn braces_in_the_arguments_do_not_move_the_block_line() {
        let text =
            "View List(\n    items: List<Str>,\n    on_new: Fn() = {},\n) {\n    Text(\"a\")\n}\n";
        let sticky = of(text, "a.byd");
        assert_eq!(sticky[4], vec![1]);
    }

    #[test]
    fn else_opens_a_block_of_its_own() {
        let text = "fn f() {\n    if a {\n        b()\n    } else {\n        c()\n    }\n}\n";
        let sticky = of(text, "a.rs");
        assert_eq!(sticky[2], vec![1, 2]);
        assert_eq!(sticky[4], vec![1, 4]);
    }

    #[test]
    fn rust_strings_characters_and_comments_hold_no_braces() {
        let text = "fn f() {\n    let s = \"{\"; // {\n    let c = '{'; /* { */\n    g(s, c)\n}\nfn h<'a>(x: &'a str) {\n    x\n}\n";
        let sticky = of(text, "a.rs");
        assert_eq!(sticky[3], vec![1]);
        assert_eq!(sticky[4], vec![1]);
        assert_eq!(sticky[6], vec![6]);
    }

    #[test]
    fn at_most_the_outermost_five_are_kept_and_text_has_none() {
        let mut text = String::new();
        for n in 0..8 {
            text.push_str(&"    ".repeat(n));
            text.push_str("Box {\n");
        }
        let sticky = of(&text, "a.byd");
        assert_eq!(sticky[7], vec![1, 2, 3, 4, 5]);
        assert!(of("a {\n b\n}\n", "a.txt").iter().all(Vec::is_empty));
    }
}
