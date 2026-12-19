//! `preview "name" #[…] { answer …  Call(…) }` (RFC-0077 §7).
//!
//! ```text
//! preview      := "preview" STRING attr_block? "{" (answer | element)* "}"
//! answer       := "answer" IDENT "." IDENT "(" (pattern ("," pattern)*)? ")"
//!                 ("after" ms)? "=>" result
//! pattern      := "_" | literal
//! result       := ("ok" | "err") "(" expr ")" | "items" "(" expr ")" ("every" ms)?
//! ms           := INT | DURATION
//! ```
//!
//! `preview`, `answer`, `after`, `ok`, `err`, `items` and `every` are not
//! reserved: each is a keyword only where it stands here.

use super::Parser;
use super::ast::{
    AnswerDecl, AnswerPattern, AnswerResult, ElementNode, Expr, PreviewDecl, StrPart,
};
use crate::diagnostics::CompileError;
use crate::lexer::Token;
use crate::symbol::Symbol;

impl Parser<'_> {
    /// Parses a preview, the cursor on `preview`. `None` when its body has no
    /// view call to draw, which is told.
    pub(super) fn parse_preview(&mut self) -> Option<PreviewDecl> {
        let start = self.cur_span();
        self.advance(); // preview
        let name_span = self.cur_span();
        self.advance(); // the name
        let mut parts = self.parse_string_literal(name_span);
        let name = match (parts.pop(), parts.is_empty()) {
            (Some(StrPart::Text(text)), true) if !text.is_empty() => text,
            _ => {
                self.errors
                    .push(CompileError::InvalidPreviewName { span: name_span });
                self.text(name_span).trim_matches('"').to_string()
            }
        };
        let attrs = if matches!(self.cur(), Some(Token::HashBracket)) {
            self.parse_attr_block()
        } else {
            Vec::new()
        };
        let open = self.cur_span();
        if !self.expect(&Token::LBrace, "'{' to open the preview's body") {
            self.skip_to_item_start();
            return None;
        }
        let mut answers = Vec::new();
        let mut calls: Vec<ElementNode> = Vec::new();
        while !matches!(self.cur(), Some(Token::RBrace) | None) {
            let before = self.pos;
            match self.cur() {
                Some(Token::Ident(word))
                    if word.as_str() == "answer"
                        && matches!(self.peek2(), Some(Token::Ident(_))) =>
                {
                    answers.push(self.parse_answer());
                }
                Some(Token::Ident(_)) => calls.push(self.parse_element()),
                _ => self.error("an `answer` clause or the view call the preview draws"),
            }
            if self.pos == before {
                self.advance();
            }
        }
        self.expect(&Token::RBrace, "'}' to close the preview");
        let body_span = self.span_from(open);
        if calls.len() != 1 {
            self.errors.push(CompileError::PreviewCallCount {
                span: body_span,
                found: calls.len(),
            });
        }
        if calls.is_empty() {
            return None;
        }
        let call = calls.swap_remove(0);
        Some(PreviewDecl {
            name,
            name_span,
            attrs,
            answers,
            call,
            body_span,
            span: self.span_from(start),
        })
    }

    /// `answer Controller.method(patterns) after ms => result`, the cursor on
    /// `answer`.
    fn parse_answer(&mut self) -> AnswerDecl {
        let start = self.cur_span();
        self.advance(); // answer
        let target_start = self.cur_span();
        let controller = self
            .expect_ident("a controller's name after `answer`")
            .unwrap_or_else(|| Symbol::intern(""));
        self.expect(&Token::Dot, "'.' and the method answered");
        let method = self
            .expect_name("the method answered")
            .unwrap_or_else(|| Symbol::intern(""));
        let target_span = self.span_from(target_start);
        let mut patterns = Vec::new();
        if self.expect(&Token::LParen, "'(' and a pattern for each argument") {
            while !matches!(self.cur(), Some(Token::RParen) | None) {
                let before = self.pos;
                patterns.push(self.parse_answer_pattern());
                if self.pos == before || !self.eat(&Token::Comma) {
                    break;
                }
            }
            self.expect_close_paren();
        }
        let after_ms = if self.at_word("after") {
            self.advance();
            self.parse_ms("a time after `after`, like `800` or `800ms`")
        } else {
            None
        };
        self.expect(&Token::Arrow, "'=>' and what the call gives");
        let result = self.parse_answer_result();
        AnswerDecl {
            controller,
            method,
            target_span,
            patterns,
            after_ms,
            result,
            span: self.span_from(start),
        }
    }

    /// `_` or a literal. Anything else is told and read as `_`, so the rest
    /// of the clause still parses.
    fn parse_answer_pattern(&mut self) -> AnswerPattern {
        let span = self.cur_span();
        if self.at_word("_") {
            self.advance();
            return AnswerPattern::Any(span);
        }
        let value = self.parse_expr(0);
        if is_literal(&value) {
            AnswerPattern::Value(value)
        } else {
            self.errors
                .push(CompileError::InvalidAnswerPattern { span: value.span() });
            AnswerPattern::Any(value.span())
        }
    }

    /// `ok(expr)`, `err(expr)` or `items(expr) every ms`.
    fn parse_answer_result(&mut self) -> AnswerResult {
        let kind = match self.cur() {
            Some(Token::Ident(word)) => match word.as_str() {
                "ok" => Some(ResultKind::Ok),
                "err" => Some(ResultKind::Err),
                "items" => Some(ResultKind::Items),
                _ => None,
            },
            _ => None,
        };
        let Some(kind) = kind else {
            let span = self.cur_span();
            self.error("`ok(…)`, `err(…)` or `items(…)` after `=>`");
            return AnswerResult::Ok(Expr::Error(span));
        };
        self.advance();
        let value = if self.expect(&Token::LParen, "'(' and the value given") {
            let value = self.parse_expr(0);
            self.expect_close_paren();
            value
        } else {
            Expr::Error(self.cur_span())
        };
        match kind {
            ResultKind::Ok => AnswerResult::Ok(value),
            ResultKind::Err => AnswerResult::Err(value),
            ResultKind::Items => {
                let every_ms = if self.at_word("every") {
                    self.advance();
                    self.parse_ms("a time after `every`, like `500` or `500ms`")
                } else {
                    None
                };
                AnswerResult::Items {
                    list: value,
                    every_ms,
                }
            }
        }
    }

    /// A count of milliseconds: `800` or a duration, `800ms`, `1.5s`.
    fn parse_ms(&mut self, expected: &str) -> Option<u32> {
        let ms = match self.cur() {
            Some(Token::IntLit(n)) => u32::try_from(*n).ok(),
            Some(Token::DurationLit(ms)) => Some(*ms),
            _ => None,
        };
        if ms.is_some() {
            self.advance();
        } else {
            self.error(expected);
        }
        ms
    }

    /// Whether the cursor is on the identifier `word`.
    fn at_word(&self, word: &str) -> bool {
        matches!(self.cur(), Some(Token::Ident(w)) if w.as_str() == word)
    }
}

/// The word that opens what an `answer` gives.
#[derive(Clone, Copy)]
enum ResultKind {
    Ok,
    Err,
    Items,
}

/// Whether `expr` is a literal an argument can be compared with: a number, a
/// text with nothing interpolated, `true` or `false`.
fn is_literal(expr: &Expr) -> bool {
    match expr {
        Expr::IntLit(..) | Expr::FloatLit(..) => true,
        Expr::StrLit(parts, _) => parts.iter().all(|p| matches!(p, StrPart::Text(_))),
        Expr::Ident(name, _) => matches!(name.as_str(), "true" | "false"),
        Expr::Unary {
            op: super::ast::UnOp::Neg,
            rhs,
            ..
        } => matches!(rhs.as_ref(), Expr::IntLit(..) | Expr::FloatLit(..)),
        _ => false,
    }
}
