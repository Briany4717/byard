//! Pratt (precedence-climbing) expression parser + string-interpolation
//! splitting (RFC-0002 §"Parser", §"Grammar"; the PEP 701 interpolation model).
//!
//! `nud` handles expression *starts* (literals, identifiers, arrays, parens,
//! lambdas, leading-dot class references); `led` handles infix/postfix
//! continuations (`.`, calls, `++`/`--`, `= += -=`, the ternary `?:`). Binding
//! powers encode precedence; right-associative forms (assignment, ternary) use
//! `r_bp < l_bp`.

use super::Parser;
use super::ast::{Arg, AssignOp, BinOp, Expr, NumFormat, PostfixOp, StrPart, UnOp};
use crate::diagnostics::Span;
use crate::lexer::Token;
use crate::symbol::Symbol;

/// Left/right binding powers for a `led` operator.
struct Bp {
    left: u8,
    right: u8,
}

/// Binding power a prefix unary operator (`!`/`-`) parses its operand at
/// (RFC-0027 §2 precedence): tighter than every binary operator, looser than
/// postfix/call/member so `!a.b` is `!(a.b)` and `-a * b` is `(-a) * b`.
const UNARY_BP: u8 = 17;

impl Parser<'_> {
    /// Parses an expression whose operators bind at least as tightly as
    /// `min_bp`. Always returns a node: on error it records a [`CompileError`]
    /// and yields [`Expr::Error`] so recovery can continue (multi-diagnostic).
    pub(super) fn parse_expr(&mut self, min_bp: u8) -> Expr {
        let start = self.cur_span();
        if !self.enter() {
            return Expr::Error(start);
        }
        let expr = self.parse_expr_within(min_bp);
        self.leave();
        expr
    }

    /// [`Self::parse_expr`], one level deeper.
    fn parse_expr_within(&mut self, min_bp: u8) -> Expr {
        let mut lhs = self.parse_nud();
        while let Some(bp) = self.peek_led() {
            if bp.left < min_bp {
                break;
            }
            lhs = self.parse_led(lhs, bp.right);
        }
        lhs
    }

    /// Null-denotation: parses an expression that needs no left operand.
    fn parse_nud(&mut self) -> Expr {
        let span = self.cur_span();
        match self.cur().cloned() {
            Some(Token::IntLit(n)) => {
                self.advance();
                Expr::IntLit(n, span)
            }
            Some(Token::FloatLit(f)) => {
                self.advance();
                Expr::FloatLit(f, span)
            }
            Some(Token::AngleLit(rad)) => {
                self.advance();
                Expr::AngleLit(rad, span)
            }
            // A `200ms` duration folds to a plain integer count of milliseconds
            // (RFC-0010), only read inside an `anim.*` curve call, as ms.
            Some(Token::DurationLit(ms)) => {
                self.advance();
                if self.typed_units {
                    Expr::DurationLit(i64::from(ms), span)
                } else {
                    Expr::IntLit(i64::from(ms), span)
                }
            }
            Some(Token::StrLit) => {
                self.advance();
                let parts = self.parse_string_literal(span);
                Expr::StrLit(parts, span)
            }
            Some(Token::Ident(_)) if self.at_if_statement() => self.parse_if(),
            Some(Token::Ident(_)) if self.at_match() => self.parse_match_expr(),
            Some(Token::Ident(_)) if self.at_latest_call() => self.parse_latest_call(),
            Some(Token::Ident(sym)) => {
                self.advance();
                // A bare single-parameter lambda `x => body` (RFC-0027 §5, used
                // by `map`/`filter`). `IDENT` not followed by `=>` is a plain
                // identifier reference.
                if self.eat(&Token::Arrow) {
                    let body = Box::new(self.parse_lambda_body());
                    Expr::Lambda {
                        params: vec![sym],
                        types: vec![None],
                        body,
                        slot: None,
                        span: self.span_from(span),
                    }
                } else {
                    Expr::Ident(sym, span)
                }
            }
            // `untrack(expr)`: reads without recording. Reserved, and called like
            // a name, so it is the name of the call.
            Some(Token::Untrack) if matches!(self.peek2(), Some(Token::LParen)) => {
                self.advance();
                Expr::Ident(Symbol::intern("untrack"), span)
            }
            Some(Token::Minus) => self.parse_negative(),
            Some(Token::Bang) => self.parse_not(),
            Some(Token::Style) => self.parse_style_value(),
            Some(Token::LBrack) => self.parse_array(),
            Some(Token::LParen) => self.parse_paren_or_lambda(),
            Some(Token::Pipe) => self.parse_pipe_lambda(),
            Some(Token::LBrace) => self.parse_brace_value(),
            Some(Token::Dot) => self.parse_class_ref(),
            _ => {
                self.error("an expression");
                // Do not consume: let the caller's recovery decide.
                Expr::Error(span)
            }
        }
    }

    /// A first-class style value `style { name: value, … }` (RFC-0016) in
    /// expression position (e.g. `let btn = style { … }`). Attributes are the
    /// same `name: value` / `..spread` forms as an element's `#[…]`, separated
    /// by commas or newlines. (The member-level `style { .class … }` rules
    /// block is a separate, statement-level form.)
    fn parse_style_value(&mut self) -> Expr {
        let start = self.cur_span();
        self.advance(); // `style`
        self.expect(&Token::LBrace, "'{' after `style`");
        let mut attrs = Vec::new();
        let mut states = Vec::new();
        while !matches!(self.cur(), Some(Token::RBrace) | None) {
            let before = self.pos;
            if self.at_state_block() {
                if let Some(sb) = self.parse_state_block() {
                    states.push(sb);
                }
            } else if let Some(a) = self.parse_attr() {
                attrs.push(a);
            }
            if self.pos == before {
                self.advance(); // guarantee progress on a malformed attr
            }
            // Commas are optional (newlines separate too, but aren't tokens).
            self.eat(&Token::Comma);
        }
        self.expect(&Token::RBrace, "'}' to close the style");
        Expr::StyleValue {
            attrs,
            states,
            span: self.span_from(start),
        }
    }

    /// True when the cursor is on an `if` statement. `if` is contextual, like
    /// `ok`/`err`: it is a statement only when an expression follows, so a
    /// `var if` (or `if = 1`, `if.x`, `if => …`) is still an identifier.
    fn at_if_statement(&self) -> bool {
        matches!(self.cur(), Some(Token::Ident(s)) if s.as_str() == "if")
            && !matches!(
                self.peek2(),
                None | Some(
                    Token::Arrow
                        | Token::Eq
                        | Token::PlusEq
                        | Token::MinusEq
                        | Token::Dot
                        | Token::Comma
                        | Token::RParen
                        | Token::RBrace
                        | Token::LBrace
                )
            )
    }

    /// `if cond { stmt* } (else if … | else { stmt* })?`, an action statement.
    fn parse_if(&mut self) -> Expr {
        let start = self.cur_span();
        self.advance(); // if
        if matches!(self.cur(), Some(Token::Let)) {
            return self.parse_if_let(start);
        }
        let cond = Box::new(self.parse_expr(0));
        let then = Box::new(self.parse_stmt_block("'{' to open the `if` body"));
        let els = if self.eat(&Token::Else) {
            if self.at_if_statement() {
                Some(Box::new(self.parse_if()))
            } else {
                Some(Box::new(self.parse_stmt_block("'{' after `else`")))
            }
        } else {
            None
        };
        Expr::If {
            cond,
            then,
            els,
            span: self.span_from(start),
        }
    }

    /// Whether the cursor is on the word `match` that begins a `match`: a value
    /// follows it. (`match(name)` is the call that reads an anchor's width.)
    pub(super) fn at_match(&self) -> bool {
        matches!(self.cur(), Some(Token::Ident(s)) if s.as_str() == "match")
            && matches!(
                self.peek2(),
                Some(
                    Token::Ident(_)
                        | Token::IntLit(_)
                        | Token::FloatLit(_)
                        | Token::StrLit
                        | Token::Minus
                        | Token::Bang
                )
            )
    }

    /// `latest <call>` (RFC-0070 §2): contextual word before a call, so `latest`
    /// stays an ordinary identifier everywhere else (`var latest = 1`, `latest + 1`).
    fn at_latest_call(&self) -> bool {
        matches!(self.cur(), Some(Token::Ident(s)) if s.as_str() == "latest")
            && matches!(self.peek2(), Some(Token::Ident(_)))
            && matches!(self.peek3(), Some(Token::Dot | Token::LParen))
    }

    /// Parses `latest <call> [arms]` at call precedence (20), promoting a bare
    /// [`Expr::Call`] into [`Expr::ControllerCall`] with `latest: true`.
    fn parse_latest_call(&mut self) -> Expr {
        let start = self.cur_span();
        self.advance(); // `latest`
        let inner = self.parse_expr(20);
        let span = self.span_from(start);
        match inner {
            Expr::ControllerCall {
                call,
                each,
                done,
                ok,
                err,
                ..
            } => Expr::ControllerCall {
                call,
                each,
                done,
                ok,
                err,
                latest: true,
                span,
            },
            call @ Expr::Call { .. } => Expr::ControllerCall {
                call: Box::new(call),
                each: None,
                done: None,
                ok: None,
                err: None,
                latest: true,
                span,
            },
            other => {
                self.error_at(other.span(), "expected a controller call after `latest`");
                other
            }
        }
    }

    /// `match scrutinee { pattern => expr, … }` as an expression.
    fn parse_match_expr(&mut self) -> Expr {
        let start = self.cur_span();
        self.advance(); // match
        let scrutinee = Box::new(self.parse_expr(0));
        self.expect(&Token::LBrace, "'{' to open the arms of the `match`");
        let mut arms = Vec::new();
        while !matches!(self.cur(), Some(Token::RBrace) | None) {
            let before = self.pos;
            let arm_start = self.cur_span();
            if let Some(pattern) = self.parse_pattern() {
                self.expect(&Token::Arrow, "'=>' after the pattern");
                let body = self.parse_expr(0).run_in_place();
                arms.push(super::ast::Arm {
                    pattern,
                    body,
                    span: self.span_from(arm_start),
                });
            }
            self.eat(&Token::Comma);
            if self.pos == before {
                self.advance();
            }
        }
        if arms.is_empty() && matches!(self.cur(), Some(Token::RBrace)) {
            self.error("an arm: a `match` has at least one, as in `.a => …`");
        }
        self.expect(&Token::RBrace, "'}' to close the `match`");
        Expr::Match {
            scrutinee,
            arms,
            span: self.span_from(start),
        }
    }

    /// What an arm is for: `.case`, `Enum.case`, a literal, or `else`.
    pub(super) fn parse_pattern(&mut self) -> Option<super::ast::Pattern> {
        use super::ast::Pattern;
        let start = self.cur_span();
        match self.cur().cloned() {
            Some(Token::Else) => {
                self.advance();
                Some(Pattern::Else(self.span_from(start)))
            }
            Some(Token::Dot) => {
                self.advance();
                let name = self.expect_ident("a case name after `.`")?;
                let binds = self.parse_pattern_binds();
                Some(Pattern::Case {
                    enum_name: None,
                    name,
                    binds,
                    span: self.span_from(start),
                })
            }
            Some(Token::Ident(first))
                if !matches!(first.as_str(), "true" | "false")
                    && matches!(self.peek2(), Some(Token::Dot)) =>
            {
                self.advance();
                self.advance(); // .
                let name = self.expect_ident("a case name after `.`")?;
                let binds = self.parse_pattern_binds();
                Some(Pattern::Case {
                    enum_name: Some(first),
                    name,
                    binds,
                    span: self.span_from(start),
                })
            }
            // Built-in literals are taken as they are, since a word before `=>`
            // would read as a lambda's parameter.
            Some(Token::Ident(word)) if matches!(word.as_str(), "true" | "false" | "none") => {
                self.advance();
                Some(Pattern::Literal(Expr::Ident(word, start)))
            }
            Some(
                Token::Ident(_)
                | Token::IntLit(_)
                | Token::FloatLit(_)
                | Token::StrLit
                | Token::Minus,
            ) => Some(Pattern::Literal(self.parse_expr(30))),
            _ => {
                self.error("a case (`.name`), a literal or `else`");
                None
            }
        }
    }

    /// Whether the `.` here begins the next arm of a `match`: `.case =>`, or
    /// `.case(a, b) =>` for a case that carries values.
    fn at_case_arm(&self) -> bool {
        let at = |n: usize| self.tokens.get(self.pos + n).map(|(t, _)| t);
        if !matches!(at(1), Some(Token::Ident(_))) {
            return false;
        }
        if matches!(at(2), Some(Token::Arrow)) {
            return true;
        }
        if !matches!(at(2), Some(Token::LParen)) {
            return false;
        }
        let mut n = 3;
        while matches!(at(n), Some(Token::Ident(_))) {
            n += 1;
            if matches!(at(n), Some(Token::Comma)) {
                n += 1;
            }
        }
        matches!(at(n), Some(Token::RParen)) && matches!(at(n + 1), Some(Token::Arrow))
    }

    /// The names after a case in a pattern, `(message, code)`, when it has
    /// them: what a case that carries values binds.
    fn parse_pattern_binds(&mut self) -> Vec<Symbol> {
        let mut binds = Vec::new();
        if !self.eat(&Token::LParen) {
            return binds;
        }
        while !matches!(self.cur(), Some(Token::RParen) | None) {
            let Some(name) = self.expect_ident("a name for the value") else {
                break;
            };
            binds.push(name);
            if !self.eat(&Token::Comma) {
                break;
            }
        }
        self.expect(&Token::RParen, "')'");
        binds
    }

    /// `if let name = expr { … } else { … }`, after the `if`: it is a block that
    /// holds the value in `name` and runs the first branch when there is one,
    /// the second when there is not, so nothing else has to know a new form
    /// exists. `name` is the value's own type, safe to read in the first branch.
    fn parse_if_let(&mut self, start: Span) -> Expr {
        self.advance(); // let
        let name = self
            .expect_ident("a name for the value")
            .unwrap_or_else(|| Symbol::intern(""));
        let name_span = self.span_from(start);
        self.expect(&Token::Eq, "'='");
        let value = self.parse_expr(0);
        let then = Box::new(self.parse_stmt_block("'{' to open the `if let` body"));
        let els = if self.eat(&Token::Else) {
            if self.at_if_statement() {
                Some(Box::new(self.parse_if()))
            } else {
                Some(Box::new(self.parse_stmt_block("'{' after `else`")))
            }
        } else {
            None
        };
        let span = self.span_from(start);
        let held = Expr::Let {
            name: name.clone(),
            ty: None,
            value: Box::new(value),
            span: name_span,
        };
        let is_there = Expr::Binary {
            op: BinOp::Ne,
            lhs: Box::new(Expr::Ident(name, name_span)),
            rhs: Box::new(Expr::Ident(Symbol::intern("none"), name_span)),
            span: name_span,
        };
        Expr::Block(
            vec![
                held,
                Expr::If {
                    cond: Box::new(is_there),
                    then,
                    els,
                    span,
                },
            ],
            span,
        )
    }

    /// `"{" stmt* "}"` as an [`Expr::Block`].
    pub(super) fn parse_stmt_block(&mut self, what: &str) -> Expr {
        let start = self.cur_span();
        self.expect(&Token::LBrace, what);
        let stmts = self.parse_block_stmts();
        self.expect(&Token::RBrace, "'}' to close the block");
        Expr::Block(stmts, self.span_from(start))
    }

    /// Statements up to (not including) the closing `}`.
    fn parse_block_stmts(&mut self) -> Vec<Expr> {
        let outer = std::mem::replace(&mut self.in_actions, true);
        let stmts = self.parse_stmts_to_brace();
        self.in_actions = outer;
        stmts
    }

    /// [`Self::parse_block_stmts`], inside actions.
    fn parse_stmts_to_brace(&mut self) -> Vec<Expr> {
        let mut stmts = Vec::new();
        while !matches!(self.cur(), Some(Token::RBrace) | None) {
            let before = self.pos;
            if matches!(self.cur(), Some(Token::Let)) {
                stmts.push(self.parse_let_stmt());
                continue;
            }
            if matches!(self.cur(), Some(Token::For)) {
                stmts.push(self.parse_for_stmt());
                continue;
            }
            if self.at_return_statement() {
                let span = self.cur_span();
                self.advance();
                stmts.push(Expr::Return(span));
                continue;
            }
            stmts.push(self.parse_expr(0).run_in_place());
            // Guard against a non-advancing parse (a stray token that is neither
            // a statement start nor `}`) so recovery never spins.
            if self.pos == before {
                self.advance();
            }
        }
        stmts
    }

    /// `for item in items { stmt* }` (or `for i, item in items`), a statement
    /// of an action block: the statements run once for each item.
    fn parse_for_stmt(&mut self) -> Expr {
        let start = self.cur_span();
        self.advance(); // for
        let first = self
            .expect_ident("a loop variable")
            .unwrap_or_else(|| Symbol::intern(""));
        let (index, var) = if self.eat(&Token::Comma) {
            let item = self
                .expect_ident("a loop variable")
                .unwrap_or_else(|| Symbol::intern(""));
            (Some(first), item)
        } else {
            (None, first)
        };
        self.expect(&Token::In, "'in'");
        let iter = Box::new(self.parse_expr(0));
        let body = Box::new(self.parse_stmt_block("'{' to open the `for` body"));
        Expr::ForEach {
            var,
            index,
            iter,
            body,
            span: self.span_from(start),
        }
    }

    /// True when the cursor is on a `return` that is a statement by itself:
    /// the word, then the end of the block or a line break. `return` is
    /// contextual, like `if`: a name that happens to be `return` is still one.
    fn at_return_statement(&self) -> bool {
        if !matches!(self.cur(), Some(Token::Ident(s)) if s.as_str() == "return") {
            return false;
        }
        let Some(next) = self.tokens.get(self.pos + 1) else {
            return true;
        };
        if matches!(next.0, Token::RBrace) {
            return true;
        }
        let here = self.cur_span();
        let after = next.1;
        // A line break between the word and what follows it.
        let (a, b) = (self.local_offset(here.end), self.local_offset(after.start));
        self.source
            .get(a..b)
            .is_some_and(|between| between.contains('\n'))
    }

    /// `let IDENT (":" type)? "=" expr`, a statement of an action block.
    fn parse_let_stmt(&mut self) -> Expr {
        let start = self.cur_span();
        self.advance(); // let
        let name = self
            .expect_ident("a binding name")
            .unwrap_or_else(|| Symbol::intern(""));
        let ty = if self.eat(&Token::Colon) {
            Some(self.parse_type_maybe_none())
        } else {
            None
        };
        self.expect(&Token::Eq, "'='");
        let value = self.parse_expr(0);
        Expr::Let {
            name,
            ty,
            value: Box::new(value),
            span: self.span_from(start),
        }
    }

    /// True when the cursor is on the result arm named `keyword` (RFC-0028 §4,
    /// RFC-0070 §1): the keyword, the name its payload binds to when the arm has
    /// one (`each`, `ok`, `err`), and the `=>` that opens the body. All of them
    /// are required, so a call followed by an unrelated identifier is still
    /// just a call.
    fn at_result_arm(&self, keyword: &str, binds: bool) -> bool {
        matches!(self.cur(), Some(Token::Ident(s)) if s.as_str() == keyword)
            && if binds {
                matches!(self.peek2(), Some(Token::Ident(_)))
                    && matches!(self.peek3(), Some(Token::Arrow))
            } else {
                matches!(self.peek2(), Some(Token::Arrow))
            }
    }

    /// Parses `keyword IDENT "=>" action` (`keyword "=>" action` for `done`),
    /// or returns `None` if the arm is not written (every arm is optional,
    /// RFC-0028 §4, RFC-0070 §1).
    fn parse_result_arm(&mut self, keyword: &str, binds: bool) -> Option<super::ast::ResultArm> {
        if !self.at_result_arm(keyword, binds) {
            return None;
        }
        let start = self.cur_span();
        self.advance(); // each | done | ok | err
        // `done` has no payload; the empty name can never be written, so it
        // binds nothing the arm could read.
        let binding = if binds {
            self.expect_ident("the name the result binds to")?
        } else {
            Symbol::intern("")
        };
        self.expect(&Token::Arrow, "'=>'");
        let action = self.parse_expr(0);
        Some(super::ast::ResultArm {
            binding,
            action: Box::new(action),
            span: self.span_from(start),
        })
    }

    /// True when the cursor is on an `on <state> { … }` interaction-state block
    /// (RFC-0016). `on` is a *contextual* keyword: it opens a state block only
    /// here (followed by an identifier), so nothing else that spells `on` breaks.
    pub(super) fn at_state_block(&self) -> bool {
        matches!(self.cur(), Some(Token::Ident(s)) if s.as_str() == "on")
            && matches!(self.peek2(), Some(Token::Ident(_)))
    }

    /// Parses `on <state> ("+" <state>)* { attr* }` (RFC-0016, RFC-0024 combined
    /// selectors). Each unknown state name records an
    /// [`UnknownStyleState`](crate::diagnostics::CompileError::UnknownStyleState)
    /// but the block body is still consumed so parsing recovers cleanly.
    pub(super) fn parse_state_block(&mut self) -> Option<super::ast::StateBlock> {
        use super::ast::StyleStateKind;
        let start = self.cur_span();
        self.advance(); // `on`

        // RFC-0016 responsive variant: `on width >= md { … }`. Recognised by
        // shape, an axis name followed by a comparison, so neither `width` nor
        // `height` becomes a reserved word anywhere else.
        if let Some(viewport) = self.parse_viewport_cond() {
            self.expect(&Token::LBrace, "'{' after the viewport condition");
            let attrs = self.parse_block_attrs();
            self.expect(&Token::RBrace, "'}' to close the responsive block");
            return Some(super::ast::StateBlock {
                states: Vec::new(),
                remote: Vec::new(),
                attrs,
                viewport: Some(viewport),
                span: self.span_from(start),
            });
        }

        // The `+`-joined state list. Every state must be known for the block to
        // apply; any unknown name is diagnosed (and the block dropped).
        let mut states = Vec::new();
        let mut remote = Vec::new();
        let mut all_known = true;
        loop {
            let name_span = self.cur_span();
            let mut name =
                self.expect_ident("an interaction state (e.g. hover, focused, checked)")?;
            // `field.focused` (RFC-0062): a state of the element tagged `as field`.
            let mut target = None;
            if matches!(self.cur(), Some(Token::Dot))
                && matches!(self.peek2(), Some(Token::Ident(_)))
            {
                self.advance(); // .
                target = Some(name);
                name = self.expect_ident("an interaction state after the name")?;
            }
            let name_span = if target.is_some() {
                self.span_from(name_span)
            } else {
                name_span
            };
            if let Some(kind) = StyleStateKind::from_name(name.as_str()) {
                if let Some(target) = target {
                    remote.push(super::ast::RemoteState {
                        name: target,
                        kind,
                        span: name_span,
                        target: None,
                    });
                } else {
                    states.push(kind);
                }
            } else {
                all_known = false;
                let hint = crate::util::closest_match(
                    name.as_str(),
                    StyleStateKind::NAMES.iter().copied(),
                )
                .map(str::to_string);
                self.errors
                    .push(crate::diagnostics::CompileError::UnknownStyleState {
                        span: name_span,
                        name: name.as_str().to_string(),
                        hint,
                    });
            }
            // A `+` continues the combined selector; anything else ends it.
            if matches!(self.cur(), Some(Token::Plus)) {
                self.advance();
            } else {
                break;
            }
        }

        self.expect(&Token::LBrace, "'{' after the interaction state");
        let attrs = self.parse_block_attrs();
        self.expect(&Token::RBrace, "'}' to close the state block");
        // Only yield a block when every state parsed, an unknown one is dropped
        // (the error is already recorded) rather than silently mis-applied.
        if !all_known || (states.is_empty() && remote.is_empty()) {
            return None;
        }
        // A disabled element is never hovered, pressed, focused or dragged, so a
        // block that asks for both would never apply. Said, not dropped quietly.
        if states.contains(&StyleStateKind::Disabled) {
            if let Some(other) = states.iter().find(|k| {
                matches!(
                    k,
                    StyleStateKind::Hover
                        | StyleStateKind::Pressed
                        | StyleStateKind::Focused
                        | StyleStateKind::FocusVisible
                        | StyleStateKind::Dragging
                )
            }) {
                self.errors
                    .push(crate::diagnostics::CompileError::DisabledStateNeverMet {
                        span: self.span_from(start),
                        state: other.as_str(),
                    });
                return None;
            }
        }
        Some(super::ast::StateBlock {
            states,
            remote,
            attrs,
            viewport: None,
            span: self.span_from(start),
        })
    }

    /// The attributes of an `on … { … }` block, up to (not including) its
    /// closing brace.
    fn parse_block_attrs(&mut self) -> Vec<super::ast::Attr> {
        let mut attrs = Vec::new();
        while !matches!(self.cur(), Some(Token::RBrace) | None) {
            let before = self.pos;
            if let Some(a) = self.parse_attr() {
                attrs.push(a);
            }
            if self.pos == before {
                self.advance();
            }
            self.eat(&Token::Comma);
        }
        attrs
    }

    /// `width >= md` / `height < 600` after an `on` (RFC-0016), or `None`,
    /// consuming nothing, when the cursor is not on one.
    fn parse_viewport_cond(&mut self) -> Option<super::ast::ViewportCond> {
        use super::ast::{Breakpoint, ViewportAxis, ViewportCond, ViewportOp};
        let axis = match self.cur() {
            Some(Token::Ident(s)) if s.as_str() == "width" => ViewportAxis::Width,
            Some(Token::Ident(s)) if s.as_str() == "height" => ViewportAxis::Height,
            _ => return None,
        };
        let op = match self.peek2() {
            Some(Token::GtEq) => ViewportOp::AtLeast,
            Some(Token::Lt) => ViewportOp::Below,
            _ => return None,
        };
        self.advance(); // the axis
        self.advance(); // the operator
        let span = self.cur_span();
        let breakpoint = match self.cur().cloned() {
            Some(Token::Ident(name)) => {
                self.advance();
                Breakpoint::Named(name, span)
            }
            #[allow(clippy::cast_precision_loss)]
            Some(Token::IntLit(n)) => {
                self.advance();
                Breakpoint::Px(n as f32)
            }
            #[allow(clippy::cast_possible_truncation)]
            Some(Token::FloatLit(f)) => {
                self.advance();
                Breakpoint::Px(f as f32)
            }
            _ => {
                self.errors
                    .push(crate::diagnostics::CompileError::UnexpectedToken {
                        span,
                        expected: "a breakpoint name or a width in logical pixels".to_string(),
                    });
                Breakpoint::Px(0.0)
            }
        };
        Some(ViewportCond {
            axis,
            op,
            breakpoint,
        })
    }

    /// A leading `-`: the sign of a numeric literal (`translate: (-8, 0)`,
    /// `rotate: -90deg`) folded straight into the literal, or, for any other
    /// operand, a unary negation [`Expr::Unary`] (RFC-0027 §2, `-x`, `-count`).
    fn parse_negative(&mut self) -> Expr {
        let start = self.cur_span();
        self.advance(); // '-'
        match self.cur().cloned() {
            Some(Token::IntLit(n)) => {
                self.advance();
                Expr::IntLit(-n, self.span_from(start))
            }
            Some(Token::FloatLit(f)) => {
                self.advance();
                Expr::FloatLit(-f, self.span_from(start))
            }
            Some(Token::AngleLit(rad)) => {
                self.advance();
                Expr::AngleLit(-rad, self.span_from(start))
            }
            _ => {
                let rhs = Box::new(self.parse_expr(UNARY_BP));
                Expr::Unary {
                    op: UnOp::Neg,
                    rhs,
                    span: self.span_from(start),
                }
            }
        }
    }

    /// A boolean negation `!expr` (RFC-0027 §2). Binds tighter than every binary
    /// operator, so `!a && b` is `(!a) && b`.
    fn parse_not(&mut self) -> Expr {
        let start = self.cur_span();
        self.advance(); // '!'
        let rhs = Box::new(self.parse_expr(UNARY_BP));
        Expr::Unary {
            op: UnOp::Not,
            rhs,
            span: self.span_from(start),
        }
    }

    /// Disambiguates a leading `{` between a **record literal** (RFC-0027 §6:
    /// `{ k: v, .. }` / `{ ..spread, k: v }`) and a **callback action block**
    /// (RFC-0019: `{ count++ }`, `{|x| … }`). A record is signalled by a first
    /// token of `IDENT :` or a `..spread`; everything else is a callback block.
    /// The empty `{}` stays a no-op callback block (the established default).
    fn parse_brace_value(&mut self) -> Expr {
        if self.at_record_literal() {
            self.parse_record()
        } else {
            self.parse_callback_block()
        }
    }

    /// The value of a call's argument or attribute. A `{` there may open a
    /// callback or the elements of a `Slot`, and which is up to the parameter
    /// the callee declares, which the parser cannot see (a package's views
    /// included). So the block is read both ways: as actions, and as the members
    /// of an element's body. When only one reading is valid that is the node;
    /// when both are, the actions are the expression and the elements ride along
    /// for the call to choose (RFC-0062 §2); when neither is, the error says
    /// what each expected.
    ///
    /// Only among elements. Inside actions every call is a function's or a
    /// method's, which takes a callback and never a `Slot`: only an element
    /// written as one hands a block to a view, and an action holds no
    /// elements. So there a `{` is read as actions alone. Reading it both ways
    /// there too gave nothing a program could use, and it made the actions
    /// reading of a block hold both readings of every block nested in it:
    /// nested `d` deep, `2^d` readings, and a tree as large. The fuzzer's
    /// 1.4 KB inputs took seconds to parse.
    pub(super) fn parse_arg_value(&mut self) -> Expr {
        if self.in_actions || !matches!(self.cur(), Some(Token::LBrace)) || self.at_record_literal()
        {
            return self.parse_expr(0);
        }
        let start = (self.pos, self.errors.len());
        let actions = self.parse_callback_block();
        let actions_end = self.pos;
        let actions_errors: Vec<_> = self.errors.drain(start.1..).collect();
        self.pos = start.0;
        let elements = self.parse_slot_block();
        let elements_end = self.pos;
        let elements_errors: Vec<_> = self.errors.drain(start.1..).collect();
        match (actions_errors.is_empty(), elements_errors.is_empty()) {
            (true, true) => {
                self.pos = actions_end;
                match (actions, elements) {
                    (
                        Expr::Lambda {
                            params,
                            types,
                            body,
                            span,
                            ..
                        },
                        Expr::SlotBlock { members, .. },
                    ) => Expr::Lambda {
                        params,
                        types,
                        body,
                        slot: Some(members),
                        span,
                    },
                    (actions, _) => actions,
                }
            }
            (true, false) => {
                self.pos = actions_end;
                actions
            }
            (false, true) => {
                self.pos = elements_end;
                elements
            }
            // Too deep is too deep either way: that is the error, and not that
            // the block fits neither.
            (false, false)
                if actions_errors
                    .iter()
                    .any(crate::diagnostics::CompileError::is_too_deep) =>
            {
                self.pos = actions_end.max(elements_end);
                self.errors.extend(actions_errors);
                Expr::Error(
                    self.span_from(self.tokens.get(start.0).map_or(self.cur_span(), |t| t.1)),
                )
            }
            (false, false) => {
                let first = |errors: &[crate::diagnostics::CompileError]| match errors.first() {
                    Some(crate::diagnostics::CompileError::UnexpectedToken {
                        expected, ..
                    }) => expected.clone(),
                    _ => "something else".to_string(),
                };
                let span =
                    self.span_from(self.tokens.get(start.0).map_or(self.cur_span(), |t| t.1));
                self.pos = actions_end.max(elements_end);
                self.errors
                    .push(crate::diagnostics::CompileError::BlockFitsNeither {
                        span,
                        as_actions: first(&actions_errors),
                        as_elements: first(&elements_errors),
                    });
                Expr::Error(span)
            }
        }
    }

    /// `slot_block := "{" member* "}"`, the argument form of a `Slot`
    /// parameter. The members are the ones an element's body holds, so
    /// everything below it (resolution, checking, lowering, formatting) walks
    /// what it already walks.
    fn parse_slot_block(&mut self) -> Expr {
        let start = self.cur_span();
        self.advance(); // {
        let members = self.parse_block_members();
        Expr::SlotBlock {
            members,
            span: self.span_from(start),
        }
    }

    /// True when the cursor sits on a `{` opening a record literal (as opposed
    /// to a callback block): the token after `{` is `..` (spread), or an
    /// identifier immediately followed by `:`.
    pub(super) fn at_record_literal(&self) -> bool {
        if !matches!(self.cur(), Some(Token::LBrace)) {
            return false;
        }
        match self.peek2() {
            Some(Token::DotDot) => true,
            Some(Token::Ident(_)) => matches!(self.peek3(), Some(Token::Colon)),
            _ => false,
        }
    }

    /// `record := "{" (".." expr ",")? (IDENT ":" expr ("," …)*)? "}"`
    /// (RFC-0027 §6). Fields keep written order; a single optional `..spread`
    /// base may appear anywhere and seeds the record before written fields.
    fn parse_record(&mut self) -> Expr {
        let start = self.cur_span();
        self.advance(); // {
        let mut fields = Vec::new();
        let mut spread = None;
        while !matches!(self.cur(), Some(Token::RBrace) | None) {
            let before = self.pos;
            if self.eat(&Token::DotDot) {
                let base = self.parse_expr(0);
                if spread.is_none() {
                    spread = Some(Box::new(base));
                } else {
                    self.error_at(base.span(), "a single `..spread` per record");
                }
            } else if let Some(name) = self.expect_ident("a record field name") {
                self.expect(&Token::Colon, "':' after the field name");
                let value = self.parse_expr(0);
                fields.push((name, value));
            }
            if self.pos == before {
                self.advance(); // guarantee progress on a malformed field
            }
            if !self.eat(&Token::Comma) {
                break;
            }
        }
        self.expect(&Token::RBrace, "'}' to close the record");
        Expr::Record {
            fields,
            spread,
            span: self.span_from(start),
        }
    }

    /// Peeks the binding power of the upcoming `led` operator, if any.
    ///
    /// Precedence ladder, lowest → highest (RFC-0027 §1 extends the pre-existing
    /// arithmetic band with logic/comparison):
    ///
    /// ```text
    /// assignment (= += -=)   L2  R1
    /// with                   L3  R3
    /// ||                     L4  R5
    /// ternary ?:             L6  R6      (tighter than ||; looser than comparison)
    /// &&                     L7  R8
    /// comparison             L9  R10     (== != < <= > >=)
    /// merge                  L11 R12
    /// + -                    L13 R14
    /// * /                    L15 R16
    /// (unary prefix !/-      17, in `nud`)
    /// ++ --                  L18 R19
    /// call (                 L20 R21
    /// . [ (member/index)     L22 R23
    /// ```
    fn peek_led(&self) -> Option<Bp> {
        match self.cur()? {
            // Member access, indexing, and calls bind tightest.
            // `.case =>` begins the next arm of a `match`; it is not a field read
            // of the arm before it.
            Token::Dot if self.at_case_arm() => None,
            Token::Dot | Token::QuestionDot | Token::LBrack => Some(Bp {
                left: 22,
                right: 23,
            }),
            Token::LParen => Some(Bp {
                left: 20,
                right: 21,
            }),
            // Postfix mutation.
            Token::PlusPlus | Token::MinusMinus => Some(Bp {
                left: 18,
                right: 19,
            }),
            // Binary arithmetic (RFC-0020 enabler): standard precedence,
            // `* / %` over `+ -`, both left-associative (`right = left + 1`).
            Token::Star | Token::Slash | Token::Percent => Some(Bp {
                left: 15,
                right: 16,
            }),
            Token::Plus | Token::Minus => Some(Bp {
                left: 13,
                right: 14,
            }),
            // `merge` style composition (RFC-0016): right-assoc, above arithmetic
            // is meaningless (styles never mix with `+`), so it sits just below.
            //
            // `a ?? b` shares the level: looser than arithmetic, so
            // `count ?? 0 + 1` reads as `count ?? (0 + 1)`, and tighter than
            // comparison, so `user.age ?? 0 == 0` compares the defaulted
            // value. It and `merge` never meet.
            //
            // `a..b` is there too: `0..n + 1` is `0..(n + 1)`, and `0..n == xs`
            // compares the list.
            // `value as Type` is there too, as loose as a range:
            // `res.json as Forecast` and `(v as Reply).field`.
            Token::Merge | Token::QuestionQuestion | Token::DotDot | Token::As => Some(Bp {
                left: 11,
                right: 12,
            }),
            // Comparison (RFC-0027 §1): non-chaining in practice, left-assoc.
            // Above `&&`/`||` and the ternary so `a == b ? x : y` is `(a==b)?x:y`.
            Token::EqEq | Token::BangEq | Token::Lt | Token::LtEq | Token::Gt | Token::GtEq => {
                Some(Bp { left: 9, right: 10 })
            }
            // `&&` (RFC-0027 §2): short-circuit, tighter than `||`/ternary.
            Token::AmpAmp => Some(Bp { left: 7, right: 8 }),
            // Ternary (right-assoc): tighter than `||` (RFC-0027 §1 note), looser
            // than comparison. `right: 6` keeps the else-branch one power above
            // `with` (L3) so `a ? b : c with k` groups as `(a ? b : c) with k`.
            //
            // From edition 2027 it is looser than `||` too, as in the languages
            // people come from: `a || b ? x : y` is `(a || b) ? x : y`.
            Token::Question if self.loose_ternary => Some(Bp { left: 4, right: 4 }),
            Token::Question => Some(Bp { left: 6, right: 6 }),
            // `||` (RFC-0027 §2): short-circuit, lowest of the logic band.
            Token::PipePipe if self.loose_ternary => Some(Bp { left: 5, right: 6 }),
            Token::PipePipe => Some(Bp { left: 4, right: 5 }),
            // `with` animation operator (RFC-0010): below the ternary, above
            // assignment, so `(cond ? a : b) with anim.spring()` is the value.
            Token::With => Some(Bp { left: 3, right: 3 }),
            // Assignment (right-assoc), lowest.
            Token::Eq | Token::PlusEq | Token::MinusEq => Some(Bp { left: 2, right: 1 }),
            _ => None,
        }
    }

    /// Left-denotation: extends `lhs` with the operator the parser is sitting
    /// on. `right_bp` is the right binding power for right-associative forms.
    fn parse_led(&mut self, lhs: Expr, right_bp: u8) -> Expr {
        let start = lhs.span();
        match self.cur().cloned() {
            Some(Token::QuestionDot) => {
                self.advance();
                let field = self
                    .expect_ident("a field name")
                    .unwrap_or_else(|| Symbol::intern(""));
                Expr::OptionalMember {
                    base: Box::new(lhs),
                    field,
                    span: self.span_from(start),
                }
            }
            Some(Token::Dot) => {
                self.advance();
                let field = self
                    .expect_ident("a field name")
                    .unwrap_or_else(|| Symbol::intern(""));
                Expr::Member {
                    base: Box::new(lhs),
                    field,
                    span: self.span_from(start),
                }
            }
            Some(Token::LParen) => {
                self.advance();
                let args = self.parse_arg_list(&Token::RParen);
                self.expect_close_paren();
                let call = Expr::Call {
                    callee: Box::new(lhs),
                    args,
                    span: self.span_from(start),
                };
                // RFC-0028 §4: `ok r => …` / `err e => …` immediately after a
                // call are its result arms; RFC-0070 §1 adds `each v => …`
                // and `done => …` for a stream. Contextual, like `on
                // <state>`: the trigger is a known arm word in arm shape
                // right after a call, a sequence no other production can
                // produce, so the words stay ordinary identifiers everywhere
                // else in the language.
                if self.at_result_arm("each", true)
                    || self.at_result_arm("done", false)
                    || self.at_result_arm("ok", true)
                    || self.at_result_arm("err", true)
                {
                    let each = self.parse_result_arm("each", true);
                    let done = self.parse_result_arm("done", false);
                    let ok = self.parse_result_arm("ok", true);
                    let err = self.parse_result_arm("err", true);
                    return Expr::ControllerCall {
                        call: Box::new(call),
                        each,
                        done,
                        ok,
                        err,
                        latest: false,
                        span: self.span_from(start),
                    };
                }
                call
            }
            Some(Token::PlusPlus | Token::MinusMinus) => {
                let op = if matches!(self.cur(), Some(Token::PlusPlus)) {
                    PostfixOp::Inc
                } else {
                    PostfixOp::Dec
                };
                self.advance();
                Expr::Postfix {
                    target: Box::new(lhs),
                    op,
                    span: self.span_from(start),
                }
            }
            // Indexing `base[index]` (RFC-0027 §4).
            Some(Token::LBrack) => {
                self.advance();
                let index = Box::new(self.parse_expr(0));
                self.expect(&Token::RBracket, "']' to close the index");
                Expr::Index {
                    base: Box::new(lhs),
                    index,
                    span: self.span_from(start),
                }
            }
            // Binary arithmetic (RFC-0020), comparison and logic (RFC-0027 §1/§2).
            // A `-` reaching `led` is always subtraction, the numeric-sign form
            // is consumed by `parse_negative` in `nud`, before any left operand.
            Some(
                tok @ (Token::Plus
                | Token::Minus
                | Token::Star
                | Token::Slash
                | Token::Percent
                | Token::EqEq
                | Token::BangEq
                | Token::Lt
                | Token::LtEq
                | Token::Gt
                | Token::GtEq
                | Token::AmpAmp
                | Token::PipePipe
                | Token::DotDot
                | Token::QuestionQuestion),
            ) => {
                let op = match tok {
                    Token::Plus => BinOp::Add,
                    Token::Minus => BinOp::Sub,
                    Token::Star => BinOp::Mul,
                    Token::Slash => BinOp::Div,
                    Token::Percent => BinOp::Rem,
                    Token::EqEq => BinOp::Eq,
                    Token::BangEq => BinOp::Ne,
                    Token::Lt => BinOp::Lt,
                    Token::LtEq => BinOp::Le,
                    Token::Gt => BinOp::Gt,
                    Token::GtEq => BinOp::Ge,
                    Token::AmpAmp => BinOp::And,
                    Token::QuestionQuestion => BinOp::Otherwise,
                    Token::DotDot => BinOp::Range,
                    _ => BinOp::Or,
                };
                self.advance();
                let rhs = Box::new(self.parse_expr(right_bp));
                Expr::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs,
                    span: self.span_from(start),
                }
            }
            Some(Token::As) => {
                self.advance();
                let mut ty = self.parse_type();
                // `v as T?` attaches `?` to the type when it immediately follows
                // it, leaving `v as Bool ? a : b` (with space before `?`) as a
                // ternary.
                if matches!(self.cur(), Some(Token::Question))
                    && self.cur_span().start == ty.span().end
                {
                    let q_span = self.cur_span();
                    self.advance();
                    let span = Span::new(ty.span().start, q_span.end);
                    ty = super::ast::Type::Optional {
                        inner: Box::new(ty),
                        span,
                    };
                }
                Expr::Cast {
                    value: Box::new(lhs),
                    ty,
                    span: self.span_from(start),
                }
            }
            Some(Token::Question) => {
                self.advance();
                let then = Box::new(self.parse_expr(0));
                self.expect(&Token::Colon, "':' in ternary");
                let els = Box::new(self.parse_expr(right_bp));
                Expr::Ternary {
                    cond: Box::new(lhs),
                    then,
                    els,
                    span: self.span_from(start),
                }
            }
            // `value with anim.*(…)` (RFC-0010): `lhs` is the target value; the
            // RHS is the `anim.*` curve call, resolved to a typed `Curve` at
            // lowering. Parsed at `right_bp` (3) so it stops before an assignment.
            Some(Token::With) => {
                self.advance();
                let anim = Box::new(self.parse_expr(right_bp));
                Expr::Animated {
                    value: Box::new(lhs),
                    anim,
                    span: self.span_from(start),
                }
            }
            // `left merge right` (RFC-0016): compose two styles, right wins.
            Some(Token::Merge) => {
                self.advance();
                let right = Box::new(self.parse_expr(right_bp));
                Expr::Merge {
                    left: Box::new(lhs),
                    right,
                    span: self.span_from(start),
                }
            }
            Some(tok @ (Token::Eq | Token::PlusEq | Token::MinusEq)) => {
                let op = match tok {
                    Token::Eq => AssignOp::Assign,
                    Token::PlusEq => AssignOp::Add,
                    _ => AssignOp::Sub,
                };
                self.advance();
                let value = Box::new(self.parse_expr(right_bp));
                Expr::Assign {
                    target: Box::new(lhs),
                    op,
                    value,
                    span: self.span_from(start),
                }
            }
            _ => lhs,
        }
    }

    /// `array := "[" (expr ("," expr)*)? "]"`.
    fn parse_array(&mut self) -> Expr {
        let start = self.cur_span();
        self.advance(); // [
        // `[:]`, a map with nothing in it.
        if matches!(self.cur(), Some(Token::Colon)) && matches!(self.peek2(), Some(Token::RBracket))
        {
            self.advance();
            self.advance();
            return Expr::MapLit(Vec::new(), self.span_from(start));
        }
        let mut items = Vec::new();
        let mut pairs: Vec<(Expr, Expr)> = Vec::new();
        while !matches!(self.cur(), Some(Token::RBracket) | None) {
            let item = self.parse_expr(0);
            // A `:` after the first item makes this a map: `key: value, …`.
            if (items.is_empty() || !pairs.is_empty()) && self.eat(&Token::Colon) {
                let value = self.parse_expr(0);
                pairs.push((item, value));
            } else {
                items.push(item);
            }
            if !self.eat(&Token::Comma) {
                break;
            }
        }
        self.expect(&Token::RBracket, "']'");
        if !pairs.is_empty() {
            if !items.is_empty() {
                self.error("a `key: value` for each item of a map");
            }
            return Expr::MapLit(pairs, self.span_from(start));
        }
        Expr::Array(items, self.span_from(start))
    }

    /// A leading-dot class reference `.title` (RFC-0002 `style_rule`-style use
    /// in `#[style: .title]`).
    fn parse_class_ref(&mut self) -> Expr {
        let start = self.cur_span();
        self.advance(); // .
        let class = self
            .expect_ident("a class name after '.'")
            .unwrap_or_else(|| Symbol::intern(""));
        Expr::ClassRef(class, self.span_from(start))
    }

    /// Disambiguates `(` between a grouped expression, a tuple (`Len` pair/quad),
    /// and a parenthesized lambda `(params) => body`.
    fn parse_paren_or_lambda(&mut self) -> Expr {
        let start = self.cur_span();
        self.advance(); // (

        // Empty parens: only valid as a zero-arg lambda `() => body`.
        if self.eat(&Token::RParen) {
            if self.eat(&Token::Arrow) {
                let body = Box::new(self.parse_lambda_body());
                return Expr::Lambda {
                    params: Vec::new(),
                    types: Vec::new(),
                    body,
                    slot: None,
                    span: self.span_from(start),
                };
            }
            return Expr::Tuple(Vec::new(), self.span_from(start));
        }

        // `(a, b: Str) => body`: a parenthesis an arrow follows holds lambda
        // parameters, each a name and, optionally, a type.
        if self.paren_is_lambda() {
            let mut params = Vec::new();
            let mut types = Vec::new();
            while !matches!(self.cur(), Some(Token::RParen) | None) {
                let name = self
                    .expect_ident("a lambda parameter name")
                    .unwrap_or_else(|| Symbol::intern(""));
                let ty = self
                    .eat(&Token::Colon)
                    .then(|| self.parse_type_maybe_none());
                params.push(name);
                types.push(ty);
                if !self.eat(&Token::Comma) {
                    break;
                }
            }
            self.expect(&Token::RParen, "')'");
            self.expect(&Token::Arrow, "'=>'");
            let body = Box::new(self.parse_lambda_body());
            return Expr::Lambda {
                params,
                types,
                body,
                slot: None,
                span: self.span_from(start),
            };
        }

        let args = self.parse_arg_list(&Token::RParen);
        self.expect_close_paren();

        if args.len() == 1 && args[0].name.is_none() {
            // Grouped expression, unwrap to the inner node.
            args[0].value.clone()
        } else {
            Expr::Tuple(args, self.span_from(start))
        }
    }

    /// `lambda := "|" param_list? "|" expr` (the `filter(|x| …)` form).
    fn parse_pipe_lambda(&mut self) -> Expr {
        let start = self.cur_span();
        self.advance(); // |
        let mut params = Vec::new();
        while !matches!(self.cur(), Some(Token::Pipe) | None) {
            if let Some(sym) = self.expect_ident("a lambda parameter") {
                params.push(sym);
            } else {
                break;
            }
            if !self.eat(&Token::Comma) {
                break;
            }
        }
        self.expect(&Token::Pipe, "'|'");
        let body = Box::new(self.parse_expr(0).run_in_place());
        Expr::Lambda {
            types: vec![None; params.len()],
            params,
            body,
            slot: None,
            span: self.span_from(start),
        }
    }

    /// A callback-prop literal `{ (|params|)? stmt* }` (RFC-0019). The optional
    /// `|params|` header names the callback's arguments (`{|text| … }`, `{|_|}`);
    /// the body is a sequence of self-delimiting action statements (byld has no
    /// statement separator, each `count++` / `x = e` / `f()` is its own node),
    /// run in order when the callback fires. `{}` is the no-op default.
    ///
    /// Represented as an [`Expr::Lambda`] over an [`Expr::Block`] so invocation
    /// reuses the parameterized-`fn` inlining path: the caller's block is
    /// evaluated in the caller's scope, its `var` writes routed through the
    /// reactive system by `SignalId` (RFC-0019 §2).
    fn parse_callback_block(&mut self) -> Expr {
        let start = self.cur_span();
        self.advance(); // {
        // Optional `|params|` header.
        let mut params = Vec::new();
        if self.eat(&Token::Pipe) {
            while !matches!(self.cur(), Some(Token::Pipe) | None) {
                if let Some(sym) = self.expect_ident("a callback parameter") {
                    params.push(sym);
                } else {
                    break;
                }
                if !self.eat(&Token::Comma) {
                    break;
                }
            }
            self.expect(&Token::Pipe, "'|' to close the callback parameter list");
        }
        // Body statements up to `}`.
        let stmts = self.parse_block_stmts();
        self.expect(&Token::RBrace, "'}' to close the callback block");
        let span = self.span_from(start);
        Expr::Lambda {
            types: vec![None; params.len()],
            params,
            body: Box::new(Expr::Block(stmts, span)),
            slot: None,
            span,
        }
    }

    /// `arg_list := arg ("," arg)*`,
    /// `arg := (IDENT ":")? expr | PERCENT ":" expr IDENT?`. Stops at `close`. A
    /// trailing comma is allowed.
    pub(super) fn parse_arg_list(&mut self, close: &Token) -> Vec<Arg> {
        let mut args = Vec::new();
        let mut named_before = false;
        while self.cur().is_some() && self.cur() != Some(close) {
            let start = self.cur_span();
            // A keyframe step `50%: value easeOut` (RFC-0025 §4). Any call may
            // *carry* one; only `anim.keyframes(…)` gives it meaning (D6).
            if let Some(step) = self.parse_keyframe_step() {
                args.push(Arg {
                    name: None,
                    value: step,
                    bind: false,
                    span: self.span_from(start),
                });
                if !self.eat(&Token::Comma) {
                    break;
                }
                continue;
            }
            // A binding argument `bind name: expr` (RFC-0051): two names in a
            // row can be nothing else.
            if let (Some(Token::Ident(word)), Some(Token::Ident(sym)), Some(Token::Colon)) =
                (self.cur().cloned(), self.peek2(), self.peek3())
            {
                if word.as_str() == "bind" {
                    self.advance(); // bind
                    self.advance(); // name
                    self.advance(); // :
                    named_before = true;
                    let value = self.parse_expr(0);
                    args.push(Arg {
                        name: Some(sym),
                        value,
                        bind: true,
                        span: self.span_from(start),
                    });
                    if !self.eat(&Token::Comma) {
                        break;
                    }
                    continue;
                }
            }
            // Named argument `name: expr` (two-token lookahead).
            let name = if let (Some(Token::Ident(sym)), Some(Token::Colon)) =
                (self.cur().cloned(), self.peek2())
            {
                self.advance(); // name
                self.advance(); // :
                Some(sym)
            } else {
                None
            };
            // Once an argument has a name, the rest have to: which parameter a
            // bare value is for is no longer what its position says.
            if name.is_none() && named_before {
                self.error(
                    "a name for this argument, as in `name: value`, since one before it has one",
                );
            }
            named_before |= name.is_some();
            let value = self.parse_arg_value();
            args.push(Arg {
                name,
                value,
                bind: false,
                span: self.span_from(start),
            });
            if !self.eat(&Token::Comma) {
                break;
            }
        }
        args
    }

    /// `keyframe_step := PERCENT ":" expr IDENT?` (RFC-0025 §4), one timed step
    /// of an `anim.keyframes(…)` sequence, e.g. `50%: 200 easeOut`. Returns
    /// `None` (consuming nothing) when the cursor is not on a percentage, so the
    /// ordinary argument forms parse exactly as before.
    ///
    /// The trailing easing name is unambiguous: `%` is not an operator and an
    /// identifier is never an infix continuation of a value, so the step's value
    /// expression always ends right before it.
    fn parse_keyframe_step(&mut self) -> Option<Expr> {
        let (Some(&Token::PercentLit(percent)), Some(Token::Colon)) = (self.cur(), self.peek2())
        else {
            return None;
        };
        let start = self.cur_span();
        self.advance(); // percentage
        self.advance(); // :
        let value = Box::new(self.parse_expr(0));
        let easing = match (self.cur().cloned(), self.peek2()) {
            // `easeOut`, but not `easeOut:`, which is the next named argument.
            (Some(Token::Ident(name)), next) if next != Some(Token::Colon) => {
                let span = self.cur_span();
                self.advance();
                Some((name, span))
            }
            _ => None,
        };
        Some(Expr::KeyframeStep {
            percent,
            value,
            easing,
            span: self.span_from(start),
        })
    }

    /// Splits a raw `StrLit` (whose `span` covers the quoted source) into text
    /// and interpolation parts, recursively parsing each `{ expr }` (PEP 701).
    pub(super) fn parse_string_literal(&mut self, span: Span) -> Vec<StrPart> {
        let raw = self.text(span);
        // A string over lines, `"""` to `"""`: it drops the indentation of its
        // closing quotes, and the line break after the opening ones and the one
        // before the closing ones.
        let triple = raw.len() >= 6 && raw.starts_with("\"\"\"") && raw.ends_with("\"\"\"");
        let quotes = if triple { 3 } else { 1 };
        // Strip the surrounding quotes; a malformed (unclosed) literal is
        // already reported by the lexer, so guard the slice defensively.
        let Some(inner) = raw
            .get(quotes..raw.len().saturating_sub(quotes))
            .filter(|_| raw.len() >= 2 * quotes)
        else {
            return vec![StrPart::Text(String::new())];
        };
        // Each character of the inner text, paired with its file offset, so an
        // interpolation's spans can be placed where it is written.
        let base = self.local_offset(span.start) + quotes;
        let mut cs: Vec<(char, u32)> = inner
            .char_indices()
            .map(|(i, c)| (c, self.file_offset(base + i)))
            .collect();
        let end = self.file_offset(base + inner.len());
        if triple {
            cs = dedent(cs);
        }
        self.split_interpolations(&cs, end)
    }

    /// The interpolation splitter, operating on the already-quote-stripped
    /// inner text (`end` is the file offset just past it). Text runs are
    /// unescaped; each `{ … }` becomes an [`StrPart::Interp`] parsed as an
    /// expression.
    fn split_interpolations(&mut self, cs: &[(char, u32)], end: u32) -> Vec<StrPart> {
        let mut parts = Vec::new();
        let mut text = String::new();
        let mut i = 0;
        while i < cs.len() {
            let c = cs[i].0;
            if c == '\\' && i + 1 < cs.len() {
                push_unescaped(&mut text, cs[i + 1].0);
                i += 2;
                continue;
            }
            if c == '{' {
                if !text.is_empty() {
                    parts.push(StrPart::Text(std::mem::take(&mut text)));
                }
                let (frag, mut offsets, next) = collect_interpolation(cs, i + 1, end);
                // A trailing `:.N`, `:,` or `:,.N` is not part of the
                // expression: the expression ends at the colon, and its end
                // offset is the colon's.
                let (len, spec) = split_spec(&frag);
                if spec
                    .as_ref()
                    .and_then(|s| s.decimals)
                    .is_some_and(|d| d > 9)
                {
                    let at = cs[i].1;
                    self.error_at(
                        Span::new(at, cs.get(next).map_or(end, |c| c.1)),
                        "at most nine decimals, as in `{x:.2}`",
                    );
                }
                let spec = spec.map(|mut s| {
                    s.decimals = s.decimals.map(|d| d.min(MAX_DECIMALS));
                    s
                });
                offsets.truncate(len + 1);
                let expr = self.parse_fragment_expr(&frag[..len], offsets);
                parts.push(StrPart::Interp(Box::new(expr), spec));
                i = next;
                continue;
            }
            text.push(c);
            i += 1;
        }
        if !text.is_empty() || parts.is_empty() {
            parts.push(StrPart::Text(text));
        }
        parts
    }

    /// Parses an interpolation fragment as a standalone expression on a fresh
    /// sub-parser. `offsets` places each fragment byte in the file, so the
    /// sub-parser's spans (and its diagnostics) point where the code is
    /// written, not at the file's start.
    fn parse_fragment_expr(&mut self, frag: &str, offsets: Vec<u32>) -> Expr {
        let mut sub = Parser::new_fragment(frag, offsets);
        sub.loose_ternary = self.loose_ternary;
        sub.typed_units = self.typed_units;
        sub.in_actions = self.in_actions;
        let expr = sub.parse_expr(0);
        // `{ }` holds one expression; what follows it would be dropped.
        if sub.cur().is_some() && sub.errors.is_empty() {
            sub.error("`}` after the expression: `{ }` holds one expression");
        }
        self.errors.append(&mut sub.errors);
        expr
    }
}

/// The text of a string written over lines: without the line break after the
/// opening quotes, without the last line break and the indentation before the
/// closing quotes, and with that indentation taken off the front of every
/// line.
fn dedent(cs: Vec<(char, u32)>) -> Vec<(char, u32)> {
    let mut cs = cs;
    if cs.first().is_some_and(|(c, _)| *c == '\r') && cs.get(1).is_some_and(|(c, _)| *c == '\n') {
        cs.drain(..2);
    } else if cs.first().is_some_and(|(c, _)| *c == '\n') {
        cs.remove(0);
    }
    // What is after the last line break, when it is only white space, is the
    // indentation of the closing quotes.
    let mut indent = 0usize;
    if let Some(last) = cs.iter().rposition(|(c, _)| *c == '\n') {
        if cs[last + 1..].iter().all(|(c, _)| *c == ' ' || *c == '\t') {
            indent = cs.len() - last - 1;
            let cut = if last > 0 && cs[last - 1].0 == '\r' {
                last - 1
            } else {
                last
            };
            cs.truncate(cut);
        }
    }
    if indent == 0 {
        return cs;
    }
    let mut out = Vec::with_capacity(cs.len());
    let mut at_start = true;
    let mut taken = 0usize;
    for (c, offset) in cs {
        if at_start && taken < indent && (c == ' ' || c == '\t') {
            taken += 1;
            continue;
        }
        at_start = false;
        if c == '\n' {
            at_start = true;
            taken = 0;
        }
        out.push((c, offset));
    }
    out
}

/// Finds a trailing format spec (`:.N`, `:,` or `:,.N`) in an interpolation
/// fragment and returns how many bytes of it are the expression: for
/// `temp:.0`, 4 and a spec of no grouping and no decimals; with no spec, the
/// whole length and `None`.
///
/// Only a `:` outside brackets and strings counts, and only when what follows
/// it is a `,` and/or a `.` and digits. That cannot be the tail of an
/// expression, because a float literal never starts with a dot and a comma
/// never ends one, so `a ? b : c` is never split.
fn split_spec(frag: &str) -> (usize, Option<NumFormat>) {
    let mut depth = 0i32;
    let mut in_str = false;
    // The `?` of a ternary still waiting for its `:`.
    let mut ternary = 0u32;
    let mut colon = None;
    let chars: Vec<(usize, char)> = frag.char_indices().collect();
    for (at, &(i, c)) in chars.iter().enumerate() {
        match c {
            '"' => in_str = !in_str,
            '(' | '[' | '{' if !in_str => depth += 1,
            ')' | ']' | '}' if !in_str => depth -= 1,
            '?' if !in_str && depth == 0 => {
                // `??` and `?.` are not a ternary's.
                let next = chars.get(at + 1).map(|(_, n)| *n);
                let prev = at
                    .checked_sub(1)
                    .and_then(|p| chars.get(p))
                    .map(|(_, p)| *p);
                if next != Some('?') && next != Some('.') && prev != Some('?') {
                    ternary += 1;
                }
            }
            ':' if !in_str && depth == 0 => {
                if ternary > 0 {
                    ternary -= 1;
                } else {
                    colon = Some(i);
                }
            }
            _ => {}
        }
    }
    let Some(i) = colon else {
        return (frag.len(), None);
    };
    match parse_spec(frag[i + 1..].trim()) {
        Some(spec) => (i, Some(spec)),
        None => (frag.len(), None),
    }
}

/// What follows the colon of an interpolation, `[<>^][0][width][,][.N][%]`, or
/// `None` when it is not one (so the colon was part of the expression).
fn parse_spec(spec: &str) -> Option<NumFormat> {
    if spec.is_empty() {
        return None;
    }
    let mut rest = spec;
    let mut out = NumFormat::default();
    // A character, then an alignment: the character fills the width.
    let mut chars = rest.chars();
    if let (Some(fill), Some(a)) = (chars.next(), chars.next()) {
        if matches!(a, '<' | '>' | '^') {
            out.fill = Some(fill);
            out.align = Some(a);
            rest = &rest[fill.len_utf8() + 1..];
        }
    }
    if out.align.is_none() {
        if let Some(a) = rest.chars().next().filter(|c| matches!(c, '<' | '>' | '^')) {
            out.align = Some(a);
            rest = &rest[1..];
        }
    }
    // A leading zero with more digits after it fills with zeros.
    if rest.starts_with('0') && rest[1..].starts_with(|c: char| c.is_ascii_digit()) {
        out.zero = true;
        rest = &rest[1..];
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        out.width = Some(rest[..digits].parse::<u16>().ok()?.min(MAX_WIDTH));
        rest = &rest[digits..];
    }
    if let Some(r) = rest.strip_prefix(',') {
        out.group = true;
        rest = r;
    }
    if let Some(r) = rest.strip_prefix('.') {
        let d = r.bytes().take_while(u8::is_ascii_digit).count();
        if d == 0 {
            return None;
        }
        out.decimals = Some(r[..d].parse::<u8>().ok()?);
        rest = &r[d..];
    }
    if let Some(r) = rest.strip_prefix('%') {
        out.percent = true;
        rest = r;
    }
    (rest.is_empty() && out != NumFormat::default()).then_some(out)
}

/// The widest a `{x:N}` spec makes a text; more is a mistake, not layout.
const MAX_WIDTH: u16 = 200;

/// The most decimals a `{x:.N}` spec shows; more is noise, not precision.
const MAX_DECIMALS: u8 = 9;

/// Appends the unescaped form of the character after a `\` to `text`.
fn push_unescaped(text: &mut String, escaped: char) {
    match escaped {
        '"' => text.push('"'),
        '\\' => text.push('\\'),
        'n' => text.push('\n'),
        't' => text.push('\t'),
        '{' => text.push('{'),
        '}' => text.push('}'),
        other => {
            text.push('\\');
            text.push(other);
        }
    }
}

/// Collects the source of an interpolation starting at `cs[from]` (just after
/// the opening `{`), up to the matching `}`. Returns the fragment, the file
/// offset of each of its bytes (plus one for its end, the closing `}`, or
/// `end` when the interpolation is unclosed), and the index just past the
/// closing `}`.
///
/// Because the interpolation lives inside the outer string literal, every quote
/// that delimits a *nested* string was escaped as `\"` in the source. Those
/// escapes are removed here so the fragment can be re-lexed as ordinary code:
/// an un-escaped `\"` becomes a real `"` and toggles in-string tracking, while
/// `{`/`}` outside a nested string balance the interpolation depth. A byte an
/// escape produces is placed at the escape's backslash.
fn collect_interpolation(cs: &[(char, u32)], from: usize, end: u32) -> (String, Vec<u32>, usize) {
    let mut frag = String::new();
    let mut offsets = Vec::new();
    let mut push = |c: char, at: u32| {
        frag.push(c);
        offsets.extend((0..c.len_utf8() as u32).map(|k| at + k));
    };
    let mut depth = 1usize;
    let mut in_str = false;
    let mut j = from;
    while j < cs.len() {
        let (d, at) = cs[j];
        if d == '\\' && j + 1 < cs.len() {
            let (n, n_at) = cs[j + 1];
            match n {
                // An escaped quote is a nested-string delimiter: un-escape and
                // toggle string state.
                '"' => {
                    push('"', at);
                    in_str = !in_str;
                }
                '\\' => push('\\', at),
                other => {
                    push('\\', at);
                    push(other, n_at);
                }
            }
            j += 2;
            continue;
        }
        if !in_str && d == '{' {
            depth += 1;
        } else if !in_str && d == '}' {
            depth -= 1;
            if depth == 0 {
                offsets.push(at);
                return (frag, offsets, j + 1);
            }
        }
        push(d, at);
        j += 1;
    }
    offsets.push(end);
    (frag, offsets, j)
}
