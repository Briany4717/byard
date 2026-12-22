//! What an edit needs to know about the text around a node: where its tokens
//! and comments are, which brackets pair, where lines start, and how far a
//! node reaches once the comments that travel with it are counted.

use std::ops::Range;

use crate::lexer::{Piece, Token, Trivia, lex_with_trivia};

/// A bracket, by the token that closes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Bracket {
    /// `(` `)`.
    Paren,
    /// `{` `}`.
    Brace,
    /// `[` or `#[`, and `]`.
    Square,
}

/// What a [`Lexeme`] is, as far as an edit cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// An opening bracket.
    Open(Bracket),
    /// A closing bracket.
    Close(Bracket),
    /// `,`
    Comma,
    /// `:`
    Colon,
    /// `=>`
    Arrow,
    /// `|`
    Pipe,
    /// `else`
    Else,
    /// `as`
    As,
    /// Any other token.
    Token,
    /// A `//` or `/* */` comment.
    Comment,
    /// Whitespace holding at least one line break.
    Newlines,
}

impl Kind {
    fn of(token: &Token) -> Self {
        match token {
            Token::LParen => Self::Open(Bracket::Paren),
            Token::LBrace => Self::Open(Bracket::Brace),
            Token::LBrack | Token::HashBracket => Self::Open(Bracket::Square),
            Token::RParen => Self::Close(Bracket::Paren),
            Token::RBrace => Self::Close(Bracket::Brace),
            Token::RBracket => Self::Close(Bracket::Square),
            Token::Comma => Self::Comma,
            Token::Colon => Self::Colon,
            Token::Arrow => Self::Arrow,
            Token::Pipe => Self::Pipe,
            Token::Else => Self::Else,
            Token::As => Self::As,
            _ => Self::Token,
        }
    }

    /// Whether this is a token, and not a comment or line breaks.
    pub(super) fn is_token(self) -> bool {
        !matches!(self, Self::Comment | Self::Newlines)
    }
}

/// A token, a comment or a run of line breaks, with its byte range.
#[derive(Clone, Copy, Debug)]
pub(super) struct Lexeme {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
    /// For a bracket, the index of the one it pairs with.
    pair: Option<usize>,
}

/// Where each line of a text starts.
#[derive(Debug)]
pub(super) struct Lines {
    starts: Vec<usize>,
    len: usize,
}

impl Lines {
    pub(super) fn new(text: &str) -> Self {
        let starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Self {
            starts,
            len: text.len(),
        }
    }

    /// The line (from 0) `at` is on.
    pub(super) fn line_of(&self, at: usize) -> usize {
        self.starts.partition_point(|&s| s <= at).saturating_sub(1)
    }

    /// Where `line` starts; the end of the text past the last line.
    pub(super) fn start(&self, line: usize) -> usize {
        self.starts.get(line).copied().unwrap_or(self.len)
    }

    /// Whether `line` holds nothing but spaces and its line break.
    pub(super) fn is_blank(&self, text: &str, line: usize) -> bool {
        text.get(self.start(line)..self.start(line + 1))
            .is_some_and(|l| l.trim().is_empty())
    }

    /// How many columns of spaces start `line` of `text`.
    pub(super) fn indent(&self, text: &str, line: usize) -> usize {
        text.get(self.start(line)..)
            .map_or(0, |rest| rest.len() - rest.trim_start_matches(' ').len())
    }

    /// Whether only spaces are between the start of `at`'s line and `at`.
    pub(super) fn starts_line(&self, text: &str, at: usize) -> bool {
        text.get(self.start(self.line_of(at))..at)
            .is_some_and(|l| l.trim().is_empty())
    }

    /// Whether only spaces (and the line break) are between `at` and the end
    /// of its line.
    pub(super) fn ends_line(&self, text: &str, at: usize) -> bool {
        let end = self.start(self.line_of(at) + 1);
        text.get(at..end.max(at))
            .is_some_and(|l| l.trim().is_empty())
    }
}

/// Whether `text` starts with a comment (spaces and line breaks aside): put
/// after something on a line, it would end that line and belong to it.
pub(super) fn starts_with_comment(text: &str) -> bool {
    lex_with_trivia(text)
        .pieces
        .iter()
        .find(|(piece, _)| !matches!(piece, Piece::Trivia(Trivia::Newlines(_))))
        .is_some_and(|(piece, _)| matches!(piece, Piece::Trivia(Trivia::LineComment(_))))
}

/// How far a node reaches, comments that travel with it included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Extent {
    /// Where its first comment, or else its first token, starts.
    pub start: usize,
    /// Where its trailing comment, or else its last token, ends.
    pub end: usize,
    /// Where its last token ends.
    pub token_end: usize,
}

impl Extent {
    /// Whether the extent ends with a comment, which nothing may follow on
    /// its line.
    pub(super) fn ends_in_comment(&self) -> bool {
        self.end != self.token_end
    }
}

/// The lexemes of a source, with the pairs of brackets and the lines.
#[derive(Debug)]
pub(super) struct Layout {
    lexemes: Vec<Lexeme>,
    pub lines: Lines,
}

impl Layout {
    pub(super) fn new(source: &str) -> Self {
        let pieces = lex_with_trivia(source).pieces;
        let mut lexemes = Vec::with_capacity(pieces.len());
        let mut open: Vec<usize> = Vec::new();
        for (piece, span) in pieces {
            let kind = match piece {
                Piece::Token(token) => Kind::of(&token),
                Piece::Trivia(Trivia::LineComment(_)) => Kind::Comment,
                Piece::Trivia(Trivia::Newlines(_)) => Kind::Newlines,
            };
            let index = lexemes.len();
            let mut pair = None;
            match kind {
                Kind::Open(_) => open.push(index),
                Kind::Close(bracket) => {
                    let opens = open.last().is_some_and(|&o| {
                        matches!(lexemes.get(o), Some(Lexeme { kind: Kind::Open(b), .. }) if *b == bracket)
                    });
                    if opens {
                        if let Some(o) = open.pop() {
                            pair = Some(o);
                            if let Some(opener) = lexemes.get_mut(o) {
                                opener.pair = Some(index);
                            }
                        }
                    }
                }
                _ => {}
            }
            lexemes.push(Lexeme {
                kind,
                start: span.start as usize,
                end: span.end as usize,
                pair,
            });
        }
        Self {
            lexemes,
            lines: Lines::new(source),
        }
    }

    pub(super) fn get(&self, index: usize) -> Option<&Lexeme> {
        self.lexemes.get(index)
    }

    /// The index of the lexeme that starts at `at`.
    pub(super) fn starting_at(&self, at: usize) -> Option<usize> {
        let i = self.lexemes.partition_point(|l| l.start < at);
        (self.lexemes.get(i)?.start == at).then_some(i)
    }

    /// The index of the token that ends at `at`.
    pub(super) fn token_ending_at(&self, at: usize) -> Option<usize> {
        let i = self
            .lexemes
            .partition_point(|l| l.start < at)
            .checked_sub(1)?;
        let lexeme = self.lexemes.get(i)?;
        (lexeme.end == at && lexeme.kind.is_token()).then_some(i)
    }

    /// The index of the first token that starts at `at` or after it.
    pub(super) fn token_from(&self, at: usize) -> Option<usize> {
        let first = self.lexemes.partition_point(|l| l.start < at);
        (first..self.lexemes.len()).find(|&i| self.lexemes[i].kind.is_token())
    }

    /// The first token of `kind` at or after `at`, skipping over anything in
    /// brackets on the way.
    pub(super) fn find_from(&self, at: usize, kind: Kind) -> Option<usize> {
        let mut i = self.token_from(at)?;
        loop {
            let lexeme = self.lexemes.get(i)?;
            if lexeme.kind == kind {
                return Some(i);
            }
            i = match lexeme.kind {
                Kind::Open(_) => lexeme.pair? + 1,
                _ => i + 1,
            };
        }
    }

    /// The text an expression whose span is `start..end` is written as. The
    /// parser leaves parentheses out of spans, so `(a ?? 0) == 0` spans from
    /// the `a`: the range takes in every bracket the span cuts through, and
    /// then the parentheses written around it (not a call's).
    pub(super) fn written(&self, start: usize, end: usize) -> Option<Range<usize>> {
        let mut first = self.token_from(start)?;
        let mut last = self.token_ending_at(end)?;
        loop {
            let (mut lo, mut hi) = (first, last);
            for lexeme in self.lexemes.get(first..=last)? {
                if let Some(pair) = lexeme.pair {
                    lo = lo.min(pair);
                    hi = hi.max(pair);
                }
            }
            if (lo, hi) == (first, last) {
                break;
            }
            (first, last) = (lo, hi);
        }
        while let (Some(before), Some(after)) = (self.prev_token(first), self.next_token(last)) {
            let open = self.lexemes.get(before)?;
            if open.kind != Kind::Open(Bracket::Paren) || open.pair != Some(after) {
                break;
            }
            // After a name or a closing bracket, the `(` is a call's.
            let grouping = self
                .prev_token(before)
                .and_then(|p| self.lexemes.get(p))
                .is_none_or(|l| matches!(l.kind, Kind::Colon | Kind::Comma | Kind::Open(_)));
            if !grouping {
                break;
            }
            (first, last) = (before, after);
        }
        Some(self.lexemes.get(first)?.start..self.lexemes.get(last)?.end)
    }

    /// The bracket `index` pairs with.
    pub(super) fn pair(&self, index: usize) -> Option<usize> {
        self.lexemes.get(index)?.pair
    }

    /// The token after `index`.
    pub(super) fn next_token(&self, index: usize) -> Option<usize> {
        (index + 1..self.lexemes.len()).find(|&i| self.lexemes[i].kind.is_token())
    }

    /// The token before `index`.
    pub(super) fn prev_token(&self, index: usize) -> Option<usize> {
        (0..index).rev().find(|&i| self.lexemes[i].kind.is_token())
    }

    /// Whether a comment sits between the lexemes `from` and `to`, both
    /// excluded.
    pub(super) fn comment_between(&self, from: usize, to: usize) -> bool {
        self.lexemes
            .get(from + 1..to)
            .is_some_and(|between| between.iter().any(|l| l.kind == Kind::Comment))
    }

    /// The extent of a node whose tokens are `start..end`: with the comment
    /// lines right above it and a comment at the end of its last line, the
    /// rule the formatter keeps comments by (a comment belongs to the token
    /// after it; one that ends a line, to the line).
    ///
    /// Above it means on the lines just before its first token, each holding
    /// only a comment, with no blank line between them and the node; a
    /// comment before the token on the token's own line counts too. A
    /// comment that ends the line of a token before it belongs to that token,
    /// and stays.
    pub(super) fn extent(&self, start: usize, end: usize) -> Option<Extent> {
        let first = self.starting_at(start)?;
        let last = self.token_ending_at(end)?;
        let mut from = first;
        let mut k = first;
        // Comments on the node's own line, before it.
        while k > 0 && self.lexemes[k - 1].kind == Kind::Comment {
            k -= 1;
            from = k;
        }
        // Whole comment lines above it.
        while let (Some(newline), Some(comment)) = (
            k.checked_sub(1).and_then(|i| self.lexemes.get(i)),
            k.checked_sub(2).and_then(|i| self.lexemes.get(i)),
        ) {
            let own_line = match k.checked_sub(3).and_then(|i| self.lexemes.get(i)) {
                None => true,
                Some(before) => before.kind == Kind::Newlines,
            };
            if newline.kind != Kind::Newlines
                || comment.kind != Kind::Comment
                || !own_line
                || self.breaks_in(newline) != 1
            {
                break;
            }
            k -= 2;
            from = k;
        }
        let mut until = last;
        if let Some(next) = self.lexemes.get(last + 1) {
            let line_ends = self
                .lexemes
                .get(last + 2)
                .is_none_or(|l| l.kind == Kind::Newlines);
            if next.kind == Kind::Comment && line_ends {
                until = last + 1;
            }
        }
        Some(Extent {
            start: self.lexemes[from].start,
            end: self.lexemes[until].end,
            token_end: self.lexemes[last].end,
        })
    }

    /// Whether `at` is inside a token, as a line of a string written over
    /// several lines is.
    pub(super) fn inside_token(&self, at: usize) -> bool {
        let i = self.lexemes.partition_point(|l| l.start < at);
        i.checked_sub(1)
            .and_then(|i| self.lexemes.get(i))
            .is_some_and(|l| l.kind != Kind::Newlines && l.end > at)
    }

    /// `text[range]` with each line after the first moved from `old`
    /// columns of indent to `new`, as a member does that goes from one depth
    /// to another. A blank line, and a line that starts inside a token (a
    /// string written over several lines), stay as they are.
    pub(super) fn reindent(
        &self,
        text: &str,
        range: Range<usize>,
        old: usize,
        new: usize,
    ) -> String {
        let Some(piece) = text.get(range.clone()) else {
            return String::new();
        };
        let mut out = String::with_capacity(piece.len() + piece.len() / 8);
        let mut at = range.start;
        for (n, line) in piece.split_inclusive('\n').enumerate() {
            let start = at;
            at += line.len();
            let rest = line.trim_start_matches(' ');
            if n == 0 || rest.trim().is_empty() || self.inside_token(start) {
                out.push_str(line);
                continue;
            }
            let spaces = (line.len() - rest.len() + new).saturating_sub(old);
            out.extend(std::iter::repeat_n(' ', spaces));
            out.push_str(rest);
        }
        out
    }

    /// How many line breaks a `Newlines` lexeme holds.
    fn breaks_in(&self, lexeme: &Lexeme) -> usize {
        // The lexeme's own text is not kept; its line span says it.
        self.lines.line_of(lexeme.end) - self.lines.line_of(lexeme.start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text of an expression, from the span the parser gives it.
    #[test]
    fn an_expression_takes_the_brackets_its_span_cuts_through() {
        let cases = [
            ("x: (a ?? 0) == 0, y", "a ?? 0) == 0", "(a ?? 0) == 0"),
            ("x: a * (1 + 2), y", "a * (1 + 2", "a * (1 + 2)"),
            ("x: (a), y", "a", "(a)"),
            ("x: ((a)), y", "a", "((a))"),
            ("Text((a), b)", "a", "(a)"),
            ("Text(a)", "a", "a"),
            ("f(a) + g(b)", "a", "a"),
        ];
        for (src, span, written) in cases {
            let layout = Layout::new(src);
            let start = src.find(span).unwrap();
            let range = layout.written(start, start + span.len()).unwrap();
            assert_eq!(&src[range], written, "{src:?}");
        }
    }

    fn extent_of(src: &str, node: &str) -> String {
        let layout = Layout::new(src);
        let start = src.find(node).unwrap();
        let ext = layout.extent(start, start + node.len()).unwrap();
        src[ext.start..ext.end].to_string()
    }

    #[test]
    fn comment_lines_right_above_and_the_line_end_comment_travel() {
        let src = "{\n    // a\n    // b\n    Text(\"x\") // c\n    Text(\"y\")\n}\n";
        assert_eq!(
            extent_of(src, "Text(\"x\")"),
            "// a\n    // b\n    Text(\"x\") // c"
        );
        assert_eq!(extent_of(src, "Text(\"y\")"), "Text(\"y\")");
    }

    #[test]
    fn a_blank_line_or_another_tokens_comment_stops_the_travel() {
        let src = "{\n    // section\n\n    // a\n    A\n}\n";
        assert_eq!(extent_of(src, "A"), "// a\n    A");
        let src = "{ // opener's\n    A\n}\n";
        assert_eq!(extent_of(src, "A"), "A");
        let src = "{\n    B // b's\n    A /* not at the end */ C\n}\n";
        assert_eq!(extent_of(src, "A"), "A");
        assert_eq!(extent_of(src, "C"), "/* not at the end */ C");
    }

    #[test]
    fn a_member_moves_to_another_depth_but_its_strings_do_not() {
        let src = "    Column {\n        Text(\"a\n  b\")\n\n    }\n";
        let layout = Layout::new(src);
        let start = src.find("Column").unwrap();
        assert_eq!(
            layout.reindent(src, start..src.len() - 1, 4, 8),
            "Column {\n            Text(\"a\n  b\")\n\n        }"
        );
        assert_eq!(layout.lines.indent(src, 1), 8);
    }

    #[test]
    fn brackets_pair_and_lines_are_counted() {
        let src = "a(b[c], #[d]) {\n\n}";
        let layout = Layout::new(src);
        let open = layout.starting_at(1).unwrap();
        let close = layout.pair(open).unwrap();
        assert_eq!(layout.get(close).unwrap().start, 12);
        let brace = layout.find_from(0, Kind::Open(Bracket::Brace)).unwrap();
        assert_eq!(layout.get(brace).unwrap().start, 14);
        assert!(layout.lines.is_blank(src, 1));
        assert!(layout.lines.starts_line(src, 17) && layout.lines.ends_line(src, 15));
    }
}
