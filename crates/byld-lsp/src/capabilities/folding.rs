//! `textDocument/foldingRange`: the blocks a file can be folded by.
//!
//! A bracket pair that spans lines folds: a view's or a `fn`'s body, a
//! children block, a `style { }` block, a `when`, `for` or `match` body (all
//! `{ }`), an attribute list (`#[ ]`), and a parameter or argument list
//! (`( )`). A `fn` whose body is an expression written over lines folds from
//! its `fn` to its last line. A run of `//` lines folds as a comment, and a
//! run of `use` lines as imports. The brackets are matched on the lexer's
//! tokens, so a brace inside a string or a comment is never one, and a file
//! that does not parse still folds as far as its brackets go.

use byard_compiler::Token;
use byard_compiler::diagnostics::Span;
use byard_compiler::lexer::{Piece, Trivia, lex_with_trivia};
use byard_compiler::parser::ast::{Expr, Member};
use lsp_types::{FoldingRange, FoldingRangeKind};

use crate::state::document::Document;

/// Every range of `doc` that folds, sorted by the line it starts on, at most
/// one for each line: where two start on one line, the outer one.
#[must_use]
pub fn handle_folding_ranges(doc: &Document) -> Vec<FoldingRange> {
    let line = |offset: u32| {
        doc.line_index
            .offset_to_position(&doc.content, offset as usize)
            .line
    };
    let mut ranges = Vec::new();

    let mut open: Vec<(&Token, u32)> = Vec::new();
    for (token, span) in doc.tokens().all() {
        match token {
            Token::LBrace | Token::LParen | Token::HashBracket | Token::LBrack => {
                open.push((token, span.start));
            }
            Token::RBrace | Token::RParen | Token::RBracket => {
                let Some(at) = open.iter().rposition(|(opener, _)| pairs(opener, token)) else {
                    continue;
                };
                // Openers left unclosed inside this pair were never closed.
                let (_, start) = open[at];
                open.truncate(at);
                let (first, last) = (line(start), line(span.start));
                // The closing line stays in view, as editors fold a block.
                if last > first + 1 {
                    ranges.push(region(first, last - 1, None));
                }
            }
            _ => {}
        }
    }

    for span in fn_spans(doc) {
        let (first, last) = (line(span.start), line(span.end));
        if last > first {
            ranges.push(region(first, last, None));
        }
    }

    runs(doc, &line, &mut ranges);

    // Longest first among ranges of one line, so the outer one is kept.
    ranges.sort_by_key(|r| (r.start_line, std::cmp::Reverse(r.end_line)));
    ranges.dedup_by_key(|r| r.start_line);
    ranges
}

fn pairs(opener: &Token, closer: &Token) -> bool {
    matches!(
        (opener, closer),
        (Token::LBrace, Token::RBrace)
            | (Token::LParen, Token::RParen)
            | (Token::HashBracket | Token::LBrack, Token::RBracket)
    )
}

fn region(start_line: u32, end_line: u32, kind: Option<FoldingRangeKind>) -> FoldingRange {
    FoldingRange {
        start_line,
        start_character: None,
        end_line,
        end_character: None,
        kind,
        collapsed_text: None,
    }
}

/// The spans of every `fn` whose body is an expression rather than a block:
/// those of the file's top level and of its views' bodies.
fn fn_spans(doc: &Document) -> Vec<Span> {
    let mut spans: Vec<Span> = doc
        .parsed
        .fns
        .iter()
        .filter(|f| !matches!(f.body, Expr::Block(..)))
        .map(|f| f.span)
        .collect();
    for view in &doc.parsed.views {
        member_fns(&view.body, &mut spans);
    }
    spans
}

fn member_fns(members: &[Member], out: &mut Vec<Span>) {
    for member in members {
        match member {
            Member::Fn { body, span, .. } if !matches!(body, Expr::Block(..)) => {
                out.push(*span);
            }
            Member::When { then, els, .. } => {
                member_fns(then, out);
                if let Some(els) = els {
                    member_fns(els, out);
                }
            }
            Member::For { body, .. } | Member::Route { body, .. } => member_fns(body, out),
            Member::Match { arms, .. } => {
                for arm in arms {
                    member_fns(&arm.body, out);
                }
            }
            _ => {}
        }
    }
}

/// Runs of two or more lines of `//` comments, and of `use` declarations.
fn runs(doc: &Document, line: &impl Fn(u32) -> u32, out: &mut Vec<FoldingRange>) {
    let trivia = lex_with_trivia(&doc.content);
    // The run being read: its kind, its first line and its last.
    let mut run: Option<(FoldingRangeKind, u32, u32)> = None;
    let mut close = |run: &mut Option<(FoldingRangeKind, u32, u32)>| {
        if let Some((kind, first, last)) = run.take()
            && last > first
        {
            out.push(region(first, last, Some(kind)));
        }
    };
    for (piece, span) in &trivia.pieces {
        let (first, last) = (line(span.start), line(span.end));
        let kind = match piece {
            Piece::Trivia(Trivia::Newlines(_)) => continue,
            Piece::Trivia(Trivia::LineComment(_)) => FoldingRangeKind::Comment,
            Piece::Token(Token::Use) => FoldingRangeKind::Imports,
            Piece::Token(_) => {
                // The rest of a `use` line belongs to its declaration.
                if matches!(&run, Some((FoldingRangeKind::Imports, _, end)) if *end == first) {
                    continue;
                }
                close(&mut run);
                continue;
            }
        };
        match &mut run {
            Some((current, _, end)) if *current == kind && first <= *end + 1 => *end = last,
            _ => {
                close(&mut run);
                run = Some((kind, first, last));
            }
        }
    }
    close(&mut run);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folds(text: &str) -> Vec<(u32, u32, Option<FoldingRangeKind>)> {
        let path = std::env::temp_dir().join("folds.byd");
        let uri = crate::semantic::workspace::uri_of(&path).unwrap();
        let doc = Document::new(uri, Some(1), text.to_string());
        handle_folding_ranges(&doc)
            .into_iter()
            .map(|r| (r.start_line, r.end_line, r.kind))
            .collect()
    }

    #[test]
    fn a_view_its_children_and_its_style_fold() {
        let text = "View Main() {\n    Column {\n        Text(\"a\")\n        Text(\"}\")\n    }\n    style {\n        .title { color: 0xFF0000 }\n    }\n}\n";
        assert_eq!(folds(text), [(0, 7, None), (1, 3, None), (5, 6, None)]);
    }

    #[test]
    fn an_attribute_list_over_lines_folds_with_its_closing_line() {
        let text = "View Main() {\n    Box #[\n        bg: 0xFF0000,\n        p: 8\n    ] {}\n}\n";
        assert_eq!(folds(text), [(0, 4, None), (1, 3, None)]);
    }

    #[test]
    fn a_fn_written_over_lines_folds_to_its_last_line() {
        let text = "fn total(\n    a: Int,\n    b: Int\n) -> Int =>\n    a +\n    b\n";
        assert_eq!(folds(text), [(0, 5, None)]);
    }

    #[test]
    fn comment_and_use_runs_fold() {
        let text = "use a\nuse b as c\n\n// one\n// two\n// three\nView Main() {}\n// alone\n";
        assert_eq!(
            folds(text),
            [
                (0, 1, Some(FoldingRangeKind::Imports)),
                (3, 5, Some(FoldingRangeKind::Comment)),
            ]
        );
    }

    #[test]
    fn a_file_that_does_not_parse_still_folds_its_brackets() {
        let text = "View Main() {\n    Column {\n        Text(\n    }\n";
        assert_eq!(folds(text), [(1, 2, None)]);
    }
}
