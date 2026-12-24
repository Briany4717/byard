//! Span rebasing: shifts every [`Span`] in a parsed AST by a fixed byte
//! delta, so per-file spans become offsets into the program-wide
//! [`SourceMap`](super::SourceMap) (RFC-0008 Pillar A).
//!
//! Each file is parsed in isolation (spans start at 0); the resolver then
//! rebases the whole tree by the file's base offset. Every match here is
//! **exhaustive on purpose**, when the AST grows a new node the compiler
//! forces this walker to acknowledge it, so a span can never silently stay
//! file-relative and point diagnostics at the wrong file.

use crate::diagnostics::Span;
use crate::parser::ast::{
    AnswerPattern, Arg, Attr, AttrKind, Breakpoint, ConstDecl, ElementNode, ElementSpans, EnumDecl,
    Expr, FnDecl, Member, Param, PreviewDecl, StateBlock, StrPart, StyleRule, Type, UseDecl,
    ViewDecl, ViewportCond,
};

/// Where a span goes.
#[derive(Clone, Copy)]
pub(super) enum Move {
    /// That many bytes later: a file's tree to the file's place.
    By(u32),
    /// Onto one place: a tree written by the resolver, which has no text.
    Onto(Span),
}

pub(super) fn shift(span: &mut Span, delta: Move) {
    match delta {
        Move::By(bytes) => {
            span.start += bytes;
            span.end += bytes;
        }
        Move::Onto(place) => *span = place,
    }
}

/// Puts the whole of a `View` the resolver wrote at `place`.
pub(super) fn place_view(view: &mut ViewDecl, place: Span) {
    shift_view(view, Move::Onto(place));
}

/// Rebases a whole `View` declaration (params, body, every expression) by
/// `delta` bytes.
pub(super) fn shift_view(view: &mut ViewDecl, delta: Move) {
    shift(&mut view.span, delta);
    for param in &mut view.params {
        shift_param(param, delta);
    }
    for member in &mut view.body {
        shift_member(member, delta);
    }
}

/// Rebases a top-level `fn` (params, return type, body) by `delta` bytes.
pub(super) fn shift_fn(decl: &mut FnDecl, delta: Move) {
    shift(&mut decl.span, delta);
    for param in &mut decl.params {
        shift_param(param, delta);
    }
    if let Some(ret) = &mut decl.ret {
        shift_type(ret, delta);
    }
    shift_expr(&mut decl.body, delta);
}

/// Rebases a top-level constant (type and value) by `delta` bytes.
pub(super) fn shift_const(decl: &mut ConstDecl, delta: Move) {
    shift(&mut decl.span, delta);
    if let Some(ty) = &mut decl.ty {
        shift_type(ty, delta);
    }
    shift_expr(&mut decl.init, delta);
}

/// Rebases a record type or a context (field types and defaults) by `delta`
/// bytes.
pub(super) fn shift_record(decl: &mut crate::parser::ast::RecordDecl, delta: Move) {
    shift(&mut decl.span, delta);
    for field in &mut decl.fields {
        shift_type(&mut field.ty, delta);
        if let Some(default) = &mut field.default {
            shift_expr(default, delta);
        }
    }
}

/// Rebases an enum and its cases by `delta` bytes.
pub(super) fn shift_enum(decl: &mut EnumDecl, delta: Move) {
    shift(&mut decl.span, delta);
    for (_, span) in &mut decl.cases {
        shift(span, delta);
    }
    for (_, fields) in &mut decl.fields {
        for (_, ty) in fields {
            shift_type(ty, delta);
        }
    }
}

/// Rebases a `use` declaration by `delta` bytes.
pub(super) fn shift_use(decl: &mut UseDecl, delta: Move) {
    shift(&mut decl.span, delta);
    if let Some(symbols) = &mut decl.symbols {
        for (_, span) in symbols {
            shift(span, delta);
        }
    }
}

/// Rebases a `preview` (its options, answers and call) by `delta` bytes.
pub(super) fn shift_preview(decl: &mut PreviewDecl, delta: Move) {
    shift(&mut decl.span, delta);
    shift(&mut decl.name_span, delta);
    shift(&mut decl.body_span, delta);
    for attr in &mut decl.attrs {
        shift_attr(attr, delta);
    }
    for answer in &mut decl.answers {
        shift(&mut answer.span, delta);
        shift(&mut answer.target_span, delta);
        for pattern in &mut answer.patterns {
            match pattern {
                AnswerPattern::Any(span) => shift(span, delta),
                AnswerPattern::Value(value) => shift_expr(value, delta),
            }
        }
        shift_expr(answer.result.value_mut(), delta);
    }
    shift_element(&mut decl.call, delta);
}

fn shift_param(param: &mut Param, delta: Move) {
    shift(&mut param.span, delta);
    if let Some(ty) = &mut param.ty {
        shift_type(ty, delta);
    }
    if let Some(default) = &mut param.default {
        shift_expr(default, delta);
    }
}

fn shift_pattern(pattern: &mut crate::parser::ast::Pattern, delta: Move) {
    use crate::parser::ast::Pattern;
    match pattern {
        Pattern::Case { span, .. } | Pattern::Else(span) => shift(span, delta),
        Pattern::Literal(e) => shift_expr(e, delta),
    }
}

pub(super) fn shift_type(ty: &mut Type, delta: Move) {
    match ty {
        Type::Named { args, span, .. } => {
            shift(span, delta);
            for arg in args {
                shift_type(arg, delta);
            }
        }
        Type::Optional { inner, span } => {
            shift(span, delta);
            shift_type(inner, delta);
        }
        Type::Function { params, ret, span } => {
            shift(span, delta);
            for p in params {
                shift_type(p, delta);
            }
            if let Some(r) = ret {
                shift_type(r, delta);
            }
        }
    }
}

fn shift_member(member: &mut Member, delta: Move) {
    match member {
        Member::Var { ty, init, span, .. } | Member::Let { ty, init, span, .. } => {
            shift(span, delta);
            if let Some(ty) = ty {
                shift_type(ty, delta);
            }
            shift_expr(init, delta);
        }
        Member::Fn {
            params,
            ret,
            body,
            span,
            ..
        } => {
            shift(span, delta);
            for p in params {
                shift_param(p, delta);
            }
            if let Some(r) = ret {
                shift_type(r, delta);
            }
            shift_expr(body, delta);
        }
        Member::Inject { ty, span, .. } => {
            shift(span, delta);
            shift_type(ty, delta);
        }
        Member::Provide { ty, fields, span } => {
            shift(span, delta);
            shift_type(ty, delta);
            for arg in fields {
                shift_arg(arg, delta);
            }
        }
        Member::Element(el) => shift_element(el, delta),
        Member::For {
            iter,
            key,
            body,
            span,
            ..
        } => {
            shift(span, delta);
            shift_expr(iter, delta);
            if let Some(key) = key {
                shift_expr(key, delta);
            }
            for m in body {
                shift_member(m, delta);
            }
        }
        Member::Match {
            scrutinee,
            arms,
            span,
        } => {
            shift(span, delta);
            shift_expr(scrutinee, delta);
            for arm in arms {
                shift(&mut arm.span, delta);
                shift_pattern(&mut arm.pattern, delta);
                for m in &mut arm.body {
                    shift_member(m, delta);
                }
            }
        }
        Member::When {
            binding,
            cond,
            then,
            els,
            span,
        } => {
            shift(span, delta);
            if let Some((_, name_span)) = binding {
                shift(name_span, delta);
            }
            shift_expr(cond, delta);
            for m in then {
                shift_member(m, delta);
            }
            if let Some(els) = els {
                for m in els {
                    shift_member(m, delta);
                }
            }
        }
        Member::Route {
            body,
            pattern_span,
            span,
            ..
        } => {
            shift(span, delta);
            shift(pattern_span, delta);
            for m in body {
                shift_member(m, delta);
            }
        }
        Member::Style { rules, span } => {
            shift(span, delta);
            for rule in rules {
                shift_style_rule(rule, delta);
            }
        }
        Member::Timer {
            dur, action, span, ..
        } => {
            shift(span, delta);
            shift_expr(dur, delta);
            shift_expr(action, delta);
        }
        Member::Lifecycle { action, span, .. } | Member::Measure { action, span } => {
            shift(span, delta);
            shift_expr(action, delta);
        }
        Member::Shortcut {
            chord_span,
            attrs,
            action,
            span,
            ..
        } => {
            shift(span, delta);
            shift(chord_span, delta);
            for attr in attrs {
                shift_attr(attr, delta);
            }
            shift_expr(action, delta);
        }
        Member::MemoryPressure {
            param_span,
            action,
            span,
            ..
        } => {
            shift(span, delta);
            shift(param_span, delta);
            shift_expr(action, delta);
        }
        Member::Change {
            watched,
            action,
            span,
        } => {
            shift(span, delta);
            for value in watched {
                shift_expr(value, delta);
            }
            shift_expr(action, delta);
        }
        Member::Expr(expr) => shift_expr(expr, delta),
    }
}

fn shift_element(el: &mut ElementNode, delta: Move) {
    shift(&mut el.span, delta);
    let ElementSpans {
        name,
        content,
        attrs,
        children,
    } = &mut el.spans;
    shift(name, delta);
    for part in [content, attrs, children].into_iter().flatten() {
        shift(part, delta);
    }
    for arg in &mut el.content {
        shift_arg(arg, delta);
    }
    for attr in &mut el.attrs {
        shift_attr(attr, delta);
    }
    if let Some(action) = &mut el.action {
        shift_expr(action, delta);
    }
    for child in &mut el.children {
        shift_member(child, delta);
    }
}

fn shift_attr(attr: &mut Attr, delta: Move) {
    shift(&mut attr.span, delta);
    match &mut attr.kind {
        AttrKind::Prop { value } | AttrKind::Spread { value } => shift_expr(value, delta),
        AttrKind::Event { action, .. } => shift_expr(action, delta),
    }
}

fn shift_state_block(block: &mut StateBlock, delta: Move) {
    let StateBlock {
        states: _,
        remote,
        attrs,
        viewport,
        span,
    } = block;
    shift(span, delta);
    for state in remote {
        shift(&mut state.span, delta);
    }
    if let Some(ViewportCond {
        breakpoint: Breakpoint::Named(_, name),
        ..
    }) = viewport
    {
        shift(name, delta);
    }
    for attr in attrs {
        shift_attr(attr, delta);
    }
}

fn shift_style_rule(rule: &mut StyleRule, delta: Move) {
    shift(&mut rule.span, delta);
    for attr in &mut rule.attrs {
        shift_attr(attr, delta);
    }
}

fn shift_arg(arg: &mut Arg, delta: Move) {
    shift(&mut arg.span, delta);
    shift_expr(&mut arg.value, delta);
}

fn shift_expr(expr: &mut Expr, delta: Move) {
    match expr {
        Expr::IntLit(_, span)
        | Expr::FloatLit(_, span)
        | Expr::AngleLit(_, span)
        | Expr::DurationLit(_, span)
        | Expr::Ident(_, span)
        | Expr::ClassRef(_, span)
        | Expr::Return(span)
        | Expr::Error(span) => shift(span, delta),
        Expr::StrLit(parts, span) => {
            shift(span, delta);
            for part in parts {
                if let StrPart::Interp(inner, _) = part {
                    shift_expr(inner, delta);
                }
            }
        }
        Expr::Array(items, span) => {
            shift(span, delta);
            for item in items {
                shift_expr(item, delta);
            }
        }
        Expr::Tuple(args, span) => {
            shift(span, delta);
            for arg in args {
                shift_arg(arg, delta);
            }
        }
        Expr::Member { base, span, .. } | Expr::OptionalMember { base, span, .. } => {
            shift(span, delta);
            shift_expr(base, delta);
        }
        Expr::Call { callee, args, span } => {
            shift(span, delta);
            shift_expr(callee, delta);
            for arg in args {
                shift_arg(arg, delta);
            }
        }
        Expr::Lambda {
            params: _,
            types,
            body,
            span,
            slot,
        } => {
            shift(span, delta);
            for ty in types.iter_mut().flatten() {
                shift_type(ty, delta);
            }
            for m in slot.iter_mut().flatten() {
                shift_member(m, delta);
            }
            shift_expr(body, delta);
        }
        Expr::SlotBlock { members, span } => {
            shift(span, delta);
            for m in members {
                shift_member(m, delta);
            }
        }
        Expr::Block(stmts, span) => {
            shift(span, delta);
            for stmt in stmts {
                shift_expr(stmt, delta);
            }
        }
        Expr::Assign {
            target,
            value,
            span,
            ..
        } => {
            shift(span, delta);
            shift_expr(target, delta);
            shift_expr(value, delta);
        }
        Expr::Postfix { target, span, .. } => {
            shift(span, delta);
            shift_expr(target, delta);
        }
        Expr::Binary { lhs, rhs, span, .. } => {
            shift(span, delta);
            shift_expr(lhs, delta);
            shift_expr(rhs, delta);
        }
        Expr::Unary { rhs, span, .. } => {
            shift(span, delta);
            shift_expr(rhs, delta);
        }
        Expr::Index { base, index, span } => {
            shift(span, delta);
            shift_expr(base, delta);
            shift_expr(index, delta);
        }
        Expr::Record {
            fields,
            spread,
            span,
        } => {
            shift(span, delta);
            for (_, value) in fields {
                shift_expr(value, delta);
            }
            if let Some(spread) = spread {
                shift_expr(spread, delta);
            }
        }
        Expr::Match {
            scrutinee,
            arms,
            span,
        } => {
            shift(span, delta);
            shift_expr(scrutinee, delta);
            for arm in arms {
                shift(&mut arm.span, delta);
                shift_pattern(&mut arm.pattern, delta);
                shift_expr(&mut arm.body, delta);
            }
        }
        Expr::Cast { value, ty, span } => {
            shift(span, delta);
            shift_expr(value, delta);
            shift_type(ty, delta);
        }
        Expr::MapLit(pairs, span) => {
            shift(span, delta);
            for (k, v) in pairs {
                shift_expr(k, delta);
                shift_expr(v, delta);
            }
        }
        Expr::ForEach {
            iter, body, span, ..
        } => {
            shift(span, delta);
            shift_expr(iter, delta);
            shift_expr(body, delta);
        }
        Expr::If {
            cond,
            then,
            els,
            span,
        } => {
            shift(span, delta);
            shift_expr(cond, delta);
            shift_expr(then, delta);
            if let Some(els) = els {
                shift_expr(els, delta);
            }
        }
        Expr::Ternary {
            cond,
            then,
            els,
            span,
        } => {
            shift(span, delta);
            shift_expr(cond, delta);
            shift_expr(then, delta);
            shift_expr(els, delta);
        }
        Expr::Animated { value, anim, span } => {
            shift(span, delta);
            shift_expr(value, delta);
            shift_expr(anim, delta);
        }
        Expr::StyleValue {
            attrs,
            states,
            span,
        } => {
            shift(span, delta);
            for attr in attrs {
                shift_attr(attr, delta);
            }
            for state in states {
                shift_state_block(state, delta);
            }
        }
        Expr::Merge { left, right, span } => {
            shift(span, delta);
            shift_expr(left, delta);
            shift_expr(right, delta);
        }
        Expr::Let {
            ty, value, span, ..
        } => {
            shift(span, delta);
            if let Some(ty) = ty {
                shift_type(ty, delta);
            }
            shift_expr(value, delta);
        }
        Expr::KeyframeStep {
            value,
            easing,
            span,
            ..
        } => {
            shift(span, delta);
            shift_expr(value, delta);
            if let Some((_, easing_span)) = easing {
                shift(easing_span, delta);
            }
        }
        Expr::ControllerCall {
            call,
            each,
            done,
            ok,
            err,
            latest: _,
            span,
        } => {
            shift(span, delta);
            shift_expr(call, delta);
            for arm in [each, done, ok, err].into_iter().flatten() {
                shift(&mut arm.span, delta);
                shift_expr(&mut arm.action, delta);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    #[test]
    fn every_span_in_a_rich_view_moves_by_the_delta() {
        let src = "View A(x: Int = 1) {\n  var n = 0\n  style { .card #[bg: 0xFF0000] }\n  \
                   when n { Text(\"hi {n}\") #[size: 12] } else { B() }\n  \
                   for i in items { Box #[..s, translate.y: 2] => n++ }\n}";
        let parsed = parse(src);
        let mut moved = parsed.views[0].clone();
        shift_view(&mut moved, Move::By(100));
        assert_eq!(moved.span.start, parsed.views[0].span.start + 100);
        assert_eq!(
            moved.params[0].span.start,
            parsed.views[0].params[0].span.start + 100
        );
        // Spot-check a deeply nested span: the `when` member.
        let (Member::When { span: old, .. }, Member::When { span: new, .. }) =
            (&parsed.views[0].body[2], &moved.body[2])
        else {
            panic!("expected when at body[2]");
        };
        assert_eq!(new.start, old.start + 100);
    }

    /// A tree that was moved is the tree of the same text further down its file,
    /// position by position.
    #[test]
    fn a_moved_view_is_the_same_view_read_further_down() {
        let src = "View A(on_pick: Fn(Int) = (i: Int) => {}) {\n  provide Lamp(own: 0xFF0000)\n  \
                   let card = style {\n    p: 4\n    on width >= md { p: 8 }\n    \
                   on field.focused+hover { p: 9 }\n  }\n  \
                   TextField #[..card, bind: name] as field\n  \
                   k.Card(\"x\", wide: true) #[p: 2] {\n    \
                   match n { 0 => { Text(\"a\") } else => { Text(\"b\") } }\n    \
                   Box #[width: 4 with anim.keyframes(0%: 1, 100%: 2 easeOut, duration: 2s)]\n    \
                   Box #[tap => api.save(n) ok r => { n = r.id } err e => { n = 0 }]\n    \
                   for row in rows.map((x: Int) => x + 1) key row { Text(\"{row:.2}\") }\n  }\n}";
        let near = parse(src);
        assert!(near.errors.is_empty(), "{:?}", near.errors);
        let far = parse(&format!("{}{src}", " ".repeat(100)));
        let mut views = near.views;
        for view in &mut views {
            shift_view(view, Move::By(100));
        }
        assert_eq!(views, far.views);
    }
}
