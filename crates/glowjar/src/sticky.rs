//! Sticky lines: for each line of a file, the lines that open the blocks it
//! is inside (a `View`, a `Row #[...] {`, a `for`, a `when`), which the code
//! view keeps at its top while that line is the first one shown, as an
//! IDE's sticky lines do.
//!
//! A block's line is where the statement that opens it starts, not where its
//! `{` is: `Box #[` written over three lines opens at the `Box`. byld is read
//! with the compiler's own lexer, so a brace in a string or a comment is not
//! one; Rust with a scanner that skips strings, characters and comments.
//! Other files have no blocks.

use byard_compiler::Token;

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
pub fn sticky_lines(text: &str, starts: &[usize], language: &str, lines: usize) -> Vec<Vec<i64>> {
    let marks = match language {
        "byld" => byld_marks(text),
        "Rust" => scanned_marks(text),
        _ => return vec![Vec::new(); lines],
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

/// The marks of a file with C's comments and strings: Rust's.
fn scanned_marks(text: &str) -> Vec<(Mark, usize)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let b = bytes[at];
        match b {
            b'/' if bytes.get(at + 1) == Some(&b'/') => {
                at = memchr_line(bytes, at);
                continue;
            }
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                at = find(bytes, at + 2, b"*/").map_or(bytes.len(), |end| end + 2);
                continue;
            }
            b'"' => {
                out.push((Mark::Word, at));
                at = string_end(bytes, at + 1);
                continue;
            }
            // A character, not a lifetime: `'x'` or `'\n'`.
            b'\'' if bytes.get(at + 1) == Some(&b'\\') || bytes.get(at + 2) == Some(&b'\'') => {
                out.push((Mark::Word, at));
                at = find(bytes, at + 2, b"'").map_or(bytes.len(), |end| end + 1);
                continue;
            }
            b'{' => out.push((Mark::Open { brace: true }, at)),
            b'}' => out.push((Mark::Close { brace: true }, at)),
            b'(' | b'[' => out.push((Mark::Open { brace: false }, at)),
            b')' | b']' => out.push((Mark::Close { brace: false }, at)),
            b if b.is_ascii_whitespace() => {}
            _ => out.push((Mark::Word, at)),
        }
        at += 1;
    }
    out
}

/// Where the line that `at` is on ends.
fn memchr_line(bytes: &[u8], at: usize) -> usize {
    bytes[at..]
        .iter()
        .position(|b| *b == b'\n')
        .map_or(bytes.len(), |n| at + n)
}

fn find(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|n| from + n)
}

/// Past the `"` that closes a string whose text starts at `at`.
fn string_end(bytes: &[u8], mut at: usize) -> usize {
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'"' => return at + 1,
            _ => at += 1,
        }
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(text: &str, language: &str) -> Vec<Vec<i64>> {
        let starts: Vec<usize> = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(at, _)| at + 1))
            .collect();
        let lines = text.lines().count();
        sticky_lines(text, &starts, language, lines)
    }

    #[test]
    fn each_line_has_the_blocks_it_is_inside() {
        let text = "View Card(title: Str) {\n    Column #[gap: 4] {\n        Text(title)\n        for item in items {\n            Text(item)\n        }\n    }\n}\n";
        let sticky = of(text, "byld");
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
        let sticky = of(text, "byld");
        // Inside the box, the box's line is kept, not the `] {` one; the
        // brace in the string closes nothing.
        assert_eq!(sticky[5], vec![1, 2]);
        assert_eq!(sticky[6], vec![1, 2]);
    }

    #[test]
    fn braces_in_the_arguments_do_not_move_the_block_line() {
        let text =
            "View List(\n    items: List<Str>,\n    on_new: Fn() = {},\n) {\n    Text(\"a\")\n}\n";
        let sticky = of(text, "byld");
        assert_eq!(sticky[4], vec![1]);
    }

    #[test]
    fn else_opens_a_block_of_its_own() {
        let text = "fn f() {\n    if a {\n        b()\n    } else {\n        c()\n    }\n}\n";
        let sticky = of(text, "Rust");
        assert_eq!(sticky[2], vec![1, 2]);
        assert_eq!(sticky[4], vec![1, 4]);
    }

    #[test]
    fn rust_strings_characters_and_comments_hold_no_braces() {
        let text = "fn f() {\n    let s = \"{\"; // {\n    let c = '{'; /* { */\n    g(s, c)\n}\nfn h<'a>(x: &'a str) {\n    x\n}\n";
        let sticky = of(text, "Rust");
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
        let sticky = of(&text, "byld");
        assert_eq!(sticky[7], vec![1, 2, 3, 4, 5]);
        assert!(of("a {\n b\n}\n", "Text").iter().all(Vec::is_empty));
    }
}
