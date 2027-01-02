//! A visit of every expression in a view, for rewrites the resolver makes
//! after parsing (a package's function calls to their canonical names).
//!
//! Exhaustive on purpose, with no wildcard arm, like the span rebase next to
//! it: a new expression form has to say how it is walked, or it does not
//! compile, so a call written inside it can never be skipped in silence.

use crate::parser::ast::{
    Arg, Attr, AttrKind, ElementNode, Expr, Member, Param, Pattern, StrPart, Type, ViewDecl,
};

/// Calls `f` on every expression of `member`, children before parents (a
/// call's arguments are visited before the call itself).
pub(crate) fn member_exprs(member: &mut Member, f: &mut dyn FnMut(&mut Expr)) {
    member_in(member, f, true);
}

/// Calls `f` on the expressions `member` holds itself, and not on those of
/// the members nested in it: an element's children, the body of a `for`, a
/// `when`, a `match` or a route, and the members of a slot block inside one of
/// its expressions. For a pass that goes on to each nested list of members
/// itself, which would otherwise visit them twice at each level.
pub(crate) fn own_member_exprs(member: &mut Member, f: &mut dyn FnMut(&mut Expr)) {
    member_in(member, f, false);
}

/// Calls `f` on `e` and every expression inside it, children first.
pub(crate) fn expr(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    expr_in(e, f, true);
}

/// [`expr`] short of the members of a slot block, as [`own_member_exprs`].
pub(crate) fn own_expr(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    expr_in(e, f, false);
}

/// A member nested in another, walked when the walk is `deep`.
fn nested(member: &mut Member, f: &mut dyn FnMut(&mut Expr), deep: bool) {
    if deep {
        member_in(member, f, true);
    }
}

fn member_in(member: &mut Member, f: &mut dyn FnMut(&mut Expr), deep: bool) {
    match member {
        Member::Var { init, .. } | Member::Let { init, .. } => expr_in(init, f, deep),
        Member::Fn { params, body, .. } => {
            for p in params {
                if let Some(default) = &mut p.default {
                    expr_in(default, f, deep);
                }
            }
            expr_in(body, f, deep);
        }
        Member::Inject { .. } => {}
        Member::Provide { fields, .. } => {
            for arg in fields {
                expr_in(&mut arg.value, f, deep);
            }
        }
        Member::Element(el) => element(el, f, deep),
        Member::For {
            iter, key, body, ..
        } => {
            expr_in(iter, f, deep);
            if let Some(key) = key {
                expr_in(key, f, deep);
            }
            for m in body {
                nested(m, f, deep);
            }
        }
        Member::Match {
            scrutinee, arms, ..
        } => {
            expr_in(scrutinee, f, deep);
            for arm in arms {
                if let Pattern::Literal(e) = &mut arm.pattern {
                    expr_in(e, f, deep);
                }
                for m in &mut arm.body {
                    nested(m, f, deep);
                }
            }
        }
        Member::When {
            cond, then, els, ..
        } => {
            expr_in(cond, f, deep);
            for m in then {
                nested(m, f, deep);
            }
            if let Some(els) = els {
                for m in els {
                    nested(m, f, deep);
                }
            }
        }
        Member::Route { body, .. } => {
            for m in body {
                nested(m, f, deep);
            }
        }
        Member::Style { rules, .. } => {
            for rule in rules {
                for a in &mut rule.attrs {
                    attr(a, f, deep);
                }
            }
        }
        Member::Timer { dur, action, .. } => {
            expr_in(dur, f, deep);
            expr_in(action, f, deep);
        }
        Member::Lifecycle { action, .. }
        | Member::Measure { action, .. }
        | Member::MemoryPressure { action, .. } => {
            expr_in(action, f, deep);
        }
        Member::Shortcut { attrs, action, .. } => {
            for a in attrs {
                attr(a, f, deep);
            }
            expr_in(action, f, deep);
        }
        Member::Change {
            watched, action, ..
        } => {
            for value in watched {
                expr_in(value, f, deep);
            }
            expr_in(action, f, deep);
        }
        Member::Expr(e) => expr_in(e, f, deep),
    }
}

fn element(el: &mut ElementNode, f: &mut dyn FnMut(&mut Expr), deep: bool) {
    for a in &mut el.content {
        arg(a, f, deep);
    }
    for a in &mut el.attrs {
        attr(a, f, deep);
    }
    if let Some(action) = &mut el.action {
        expr_in(action, f, deep);
    }
    for child in &mut el.children {
        nested(child, f, deep);
    }
}

fn attr(a: &mut Attr, f: &mut dyn FnMut(&mut Expr), deep: bool) {
    match &mut a.kind {
        AttrKind::Prop { value } | AttrKind::Spread { value } => expr_in(value, f, deep),
        AttrKind::Event { action, .. } => expr_in(action, f, deep),
    }
}

fn arg(a: &mut Arg, f: &mut dyn FnMut(&mut Expr), deep: bool) {
    expr_in(&mut a.value, f, deep);
}

fn expr_in(e: &mut Expr, f: &mut dyn FnMut(&mut Expr), deep: bool) {
    match e {
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::AngleLit(..)
        | Expr::DurationLit(..)
        | Expr::Ident(..)
        | Expr::ClassRef(..)
        | Expr::Return(_)
        | Expr::Error(_) => {}
        Expr::StrLit(parts, _) => {
            for part in parts {
                if let StrPart::Interp(inner, _) = part {
                    expr_in(inner, f, deep);
                }
            }
        }
        Expr::Array(items, _) | Expr::Block(items, _) => {
            for item in items {
                expr_in(item, f, deep);
            }
        }
        Expr::Tuple(args, _) => {
            for a in args {
                arg(a, f, deep);
            }
        }
        Expr::SlotBlock { members, .. } => {
            for m in members {
                nested(m, f, deep);
            }
        }
        Expr::Member { base, .. } | Expr::OptionalMember { base, .. } => expr_in(base, f, deep),
        Expr::Call { callee, args, .. } => {
            expr_in(callee, f, deep);
            for a in args {
                arg(a, f, deep);
            }
        }
        Expr::Lambda { body, slot, .. } => {
            for m in slot.iter_mut().flatten() {
                nested(m, f, deep);
            }
            expr_in(body, f, deep);
        }
        Expr::Assign { target, value, .. } => {
            expr_in(target, f, deep);
            expr_in(value, f, deep);
        }
        Expr::Postfix { target, .. } => expr_in(target, f, deep),
        Expr::Binary { lhs, rhs, .. } => {
            expr_in(lhs, f, deep);
            expr_in(rhs, f, deep);
        }
        Expr::Unary { rhs, .. } => expr_in(rhs, f, deep),
        Expr::Index { base, index, .. } => {
            expr_in(base, f, deep);
            expr_in(index, f, deep);
        }
        Expr::Record { fields, spread, .. } => {
            for (_, value) in fields {
                expr_in(value, f, deep);
            }
            if let Some(spread) = spread {
                expr_in(spread, f, deep);
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_in(scrutinee, f, deep);
            for arm in arms {
                if let Pattern::Literal(e) = &mut arm.pattern {
                    expr_in(e, f, deep);
                }
                expr_in(&mut arm.body, f, deep);
            }
        }
        Expr::MapLit(pairs, _) => {
            for (k, v) in pairs {
                expr_in(k, f, deep);
                expr_in(v, f, deep);
            }
        }
        Expr::ForEach { iter, body, .. } => {
            expr_in(iter, f, deep);
            expr_in(body, f, deep);
        }
        Expr::If {
            cond, then, els, ..
        } => {
            expr_in(cond, f, deep);
            expr_in(then, f, deep);
            if let Some(els) = els {
                expr_in(els, f, deep);
            }
        }
        Expr::Ternary {
            cond, then, els, ..
        } => {
            expr_in(cond, f, deep);
            expr_in(then, f, deep);
            expr_in(els, f, deep);
        }
        Expr::Animated { value, anim, .. } => {
            expr_in(value, f, deep);
            expr_in(anim, f, deep);
        }
        Expr::StyleValue { attrs, states, .. } => {
            for a in attrs {
                attr(a, f, deep);
            }
            for state in states {
                for a in &mut state.attrs {
                    attr(a, f, deep);
                }
            }
        }
        Expr::Merge { left, right, .. } => {
            expr_in(left, f, deep);
            expr_in(right, f, deep);
        }
        Expr::KeyframeStep { value, .. } | Expr::Let { value, .. } | Expr::Cast { value, .. } => {
            expr_in(value, f, deep);
        }
        Expr::ControllerCall {
            call,
            each,
            done,
            ok,
            err,
            ..
        } => {
            expr_in(call, f, deep);
            for a in [each, done, ok, err].into_iter().flatten() {
                expr_in(&mut a.action, f, deep);
            }
        }
    }
    f(e);
}

/// Calls `f` on every type annotation of `view` (a type's own arguments are
/// visited after it): parameters, `var`/`let`/`fn`/`inject` declarations at any
/// depth, and the lambda parameters and `let` statements inside expressions.
pub(crate) fn view_types(view: &mut ViewDecl, f: &mut dyn FnMut(&mut Type)) {
    for p in &mut view.params {
        param_types(p, f);
    }
    for m in &mut view.body {
        member_types(m, f);
    }
}

/// [`view_types`] for one parameter, including its default's expression.
pub(crate) fn param_types(p: &mut Param, f: &mut dyn FnMut(&mut Type)) {
    if let Some(t) = &mut p.ty {
        ty(t, f);
    }
    if let Some(default) = &mut p.default {
        expr(default, &mut |e| expr_types(e, f));
    }
}

/// Calls `f` on the types written inside one expression node (not its
/// children, which a walk of the expression reaches itself).
pub(crate) fn expr_types(e: &mut Expr, f: &mut dyn FnMut(&mut Type)) {
    // The expression walker visits the expressions inside a slot, but its
    // member declarations are outside the enclosing view's member tree.
    if let Expr::SlotBlock { members, .. }
    | Expr::Lambda {
        slot: Some(members),
        ..
    } = e
    {
        for member in members {
            declared_types(member, f);
        }
    }
    match e {
        Expr::Lambda { types, .. } => {
            for t in types.iter_mut().flatten() {
                ty(t, f);
            }
        }
        Expr::Let { ty: Some(t), .. } | Expr::Cast { ty: t, .. } => ty(t, f),
        _ => {}
    }
}

/// Calls `f` on `t` and the types inside it.
pub(crate) fn ty(t: &mut Type, f: &mut dyn FnMut(&mut Type)) {
    f(t);
    match t {
        Type::Named { args, .. } => {
            for a in args {
                ty(a, f);
            }
        }
        Type::Optional { inner, .. } => ty(inner, f),
        Type::Function { params, ret, .. } => {
            for p in params {
                ty(p, f);
            }
            if let Some(r) = ret {
                ty(r, f);
            }
        }
    }
}

fn member_types(m: &mut Member, f: &mut dyn FnMut(&mut Type)) {
    member_exprs(m, &mut |e| expr_types(e, f));
    declared_types(m, f);
}

fn declared_types(m: &mut Member, f: &mut dyn FnMut(&mut Type)) {
    match m {
        Member::Var { ty: Some(t), .. }
        | Member::Let { ty: Some(t), .. }
        | Member::Inject { ty: t, .. }
        | Member::Provide { ty: t, .. } => ty(t, f),
        Member::Fn { params, ret, .. } => {
            for p in params {
                if let Some(t) = &mut p.ty {
                    ty(t, f);
                }
            }
            if let Some(t) = ret {
                ty(t, f);
            }
        }
        Member::Element(el) => {
            for c in &mut el.children {
                declared_types(c, f);
            }
        }
        Member::For { body, .. } | Member::Route { body, .. } => {
            for c in body {
                declared_types(c, f);
            }
        }
        Member::Match { arms, .. } => {
            for arm in arms {
                for c in &mut arm.body {
                    declared_types(c, f);
                }
            }
        }
        Member::When { then, els, .. } => {
            for c in then {
                declared_types(c, f);
            }
            if let Some(els) = els {
                for c in els {
                    declared_types(c, f);
                }
            }
        }
        _ => {}
    }
}
