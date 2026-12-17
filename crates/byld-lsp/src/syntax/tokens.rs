//! A file's tokens as the compiler's lexer reads them, kept in source order so
//! that a question about a place in the file is a binary search.
//!
//! The syntax tree keeps a span for each node but not for every name a node
//! holds: a `var`'s span starts at its keyword, a lambda keeps its parameters'
//! names without their places. The tokens have them all, exactly where the
//! lexer found them, so a name is located by looking for its token inside the
//! node's span rather than by counting characters past a keyword.
//!
//! A string is one token to the lexer; the parser lexes each `{ … }` of it
//! again. So are they here: the tokens of every interpolation are kept beside
//! the string's own, so that a name or a call written inside one is found
//! like any other.

use byard_compiler::Symbol;
use byard_compiler::Token;
use byard_compiler::diagnostics::Span;
use byard_compiler::lexer::{SpannedToken, lex};

/// The tokens of one file, in source order.
#[derive(Debug, Default)]
pub struct Tokens(Vec<SpannedToken>);

impl Tokens {
    /// Lexes `source`, and the interpolations of its strings. A lexing error
    /// leaves no token behind and is skipped, which is what the parser sees
    /// as well.
    #[must_use]
    pub fn lex(source: &str) -> Self {
        let mut tokens = Vec::new();
        lex_into(source, 0, &mut tokens);
        tokens.sort_by_key(|(_, span)| span.start);
        Self(tokens)
    }

    /// Every token, in source order.
    #[must_use]
    pub fn all(&self) -> &[SpannedToken] {
        &self.0
    }

    /// The position of the first token that starts at or after `offset`.
    #[must_use]
    pub fn first_from(&self, offset: u32) -> usize {
        self.0.partition_point(|(_, span)| span.start < offset)
    }

    /// The tokens that start inside `from..to`.
    fn within(&self, from: u32, to: u32) -> &[SpannedToken] {
        let first = self.first_from(from);
        let last = self.first_from(to);
        &self.0[first..last.max(first)]
    }

    /// Where the identifier `name` is first written inside `from..to`.
    #[must_use]
    pub fn ident(&self, from: u32, to: u32, name: &Symbol) -> Option<Span> {
        self.within(from, to)
            .iter()
            .find(|(token, _)| matches!(token, Token::Ident(word) if word == name))
            .map(|(_, span)| *span)
    }

    /// Where the identifier `name` is first written inside `from..to` after
    /// the first token there that is `after`: the binding of `on open(item)`
    /// after its `(`, the name of `inject Theme as t` after its `as`.
    #[must_use]
    pub fn ident_after(&self, from: u32, to: u32, after: &Token, name: &Symbol) -> Option<Span> {
        let tokens = self.within(from, to);
        let at = tokens.iter().position(|(token, _)| token == after)?;
        tokens[at + 1..]
            .iter()
            .find(|(token, _)| matches!(token, Token::Ident(word) if word == name))
            .map(|(_, span)| *span)
    }

    /// The label of an argument whose value starts at `value_start`: the
    /// `name` of `name: value`, when that is what is written right before it.
    #[must_use]
    pub fn label_before(&self, value_start: u32, name: &Symbol) -> Option<Span> {
        let at = self.first_from(value_start);
        let colon = at.checked_sub(1)?;
        let label = colon.checked_sub(1)?;
        match (&self.0[label], &self.0[colon]) {
            ((Token::Ident(word), span), (Token::Colon, _)) if word == name => Some(*span),
            _ => None,
        }
    }

    /// The span of each segment of the dotted name that starts at `start`
    /// (`m.Card` is `m` and `Card`), as many as `segments` asks for.
    #[must_use]
    pub fn dotted(&self, start: u32, segments: usize) -> Vec<Span> {
        let mut out = Vec::with_capacity(segments);
        let mut at = self.first_from(start);
        while out.len() < segments {
            match self.0.get(at) {
                Some((Token::Ident(_), span)) => out.push(*span),
                _ => break,
            }
            if out.len() < segments && !matches!(self.0.get(at + 1), Some((Token::Dot, _))) {
                break;
            }
            at += 2;
        }
        out
    }
}

/// Lexes `source`, which starts at byte `base` of the file, into `out`,
/// with the interpolations of its strings.
fn lex_into(source: &str, base: u32, out: &mut Vec<SpannedToken>) {
    for (token, span) in lex(source).tokens {
        let span = Span::new(span.start + base, span.end + base);
        if matches!(token, Token::StrLit) {
            let local = (span.start - base) as usize..(span.end - base) as usize;
            if let Some(literal) = source.get(local.clone()) {
                for (start, end) in interpolations(literal) {
                    let at = local.start + start;
                    if let Some(fragment) = source.get(at..local.start + end) {
                        let offset = u32::try_from(at).unwrap_or(u32::MAX);
                        lex_into(fragment, base + offset, out);
                    }
                }
            }
        }
        out.push((token, span));
    }
}

/// The byte ranges, inside a string literal as written (quotes included), of
/// the expressions between its `{` and `}`. An escaped `\{` is text, and a
/// string inside an interpolation is skipped whole, braces and all.
fn interpolations(literal: &str) -> Vec<(usize, usize)> {
    let bytes = literal.as_bytes();
    let quotes = if literal.starts_with("\"\"\"") { 3 } else { 1 };
    let end = bytes.len().saturating_sub(quotes);
    let mut found = Vec::new();
    let mut at = quotes;
    while at < end {
        match bytes[at] {
            b'\\' => at += 2,
            b'{' => {
                let start = at + 1;
                let mut depth = 1usize;
                let mut in_string = false;
                at = start;
                while at < end {
                    match (in_string, bytes[at]) {
                        (_, b'\\') => at += 1,
                        (_, b'"') => in_string = !in_string,
                        (false, b'{') => depth += 1,
                        (false, b'}') => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    at += 1;
                }
                found.push((start, at.min(end)));
                at += 1;
            }
            _ => at += 1,
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_found_where_it_is_written_not_by_counting() {
        let source = "private View   Card(label: Str) {}";
        let tokens = Tokens::lex(source);
        let card = Symbol::intern("Card");
        let span = tokens.ident(0, source.len() as u32, &card).unwrap();
        assert_eq!(&source[span.start as usize..span.end as usize], "Card");
    }

    #[test]
    fn the_name_after_a_token_skips_one_written_before_it() {
        let source = "on open(open) => {}";
        let tokens = Tokens::lex(source);
        let open = Symbol::intern("open");
        let span = tokens
            .ident_after(0, source.len() as u32, &Token::LParen, &open)
            .unwrap();
        assert_eq!(span.start, 8);
    }

    #[test]
    fn a_label_is_the_name_and_colon_right_before_the_value() {
        let source = "Tile(label: \"a\", value: v)";
        let tokens = Tokens::lex(source);
        let value = Symbol::intern("value");
        let at = source.find('v').unwrap() as u32;
        // The `v` of `value:` is the label itself, not a value after one.
        assert_eq!(tokens.label_before(at, &value), None);
        let v = source.rfind('v').unwrap() as u32;
        let span = tokens.label_before(v, &value).unwrap();
        assert_eq!(&source[span.start as usize..span.end as usize], "value");
    }

    #[test]
    fn the_names_of_an_interpolation_are_tokens_where_they_are_written() {
        let source = "Text(\"n = {count(a: 1)} \\{x} {\"{y}\"}\")";
        let tokens = Tokens::lex(source);
        let names: Vec<&str> = tokens
            .all()
            .iter()
            .filter(|(token, _)| matches!(token, Token::Ident(_)))
            .map(|(_, span)| &source[span.start as usize..span.end as usize])
            .collect();
        // `\{x}` is text; a string inside an interpolation has its own.
        assert_eq!(names, ["Text", "count", "a", "y"]);
        let count = source.find("count").unwrap() as u32;
        let label = tokens.label_before(count + 9, &Symbol::intern("a"));
        assert!(label.is_some());
        // Still in source order, so the binary searches hold.
        assert!(
            tokens
                .all()
                .windows(2)
                .all(|w| w[0].1.start <= w[1].1.start)
        );
    }

    #[test]
    fn a_dotted_name_has_a_span_for_each_segment() {
        let source = "m.Card(x)";
        let tokens = Tokens::lex(source);
        let spans = tokens.dotted(0, 2);
        assert_eq!(spans, vec![Span::new(0, 1), Span::new(2, 6)]);
        assert_eq!(tokens.dotted(0, 1), vec![Span::new(0, 1)]);
    }
}
