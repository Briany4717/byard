//! What things are called, and what is said twice (roadmap step 8).
//!
//! One pass over each view's syntax tree, run with the type checks, that finds
//! the mistakes which are about a *name* or a *repeat* and need no types:
//!
//! - two declarations of one name in a body, or one over a parameter
//!   ([`NameCollision`](CompileError::NameCollision)), and a parameter declared
//!   twice ([`DuplicateParam`](CompileError::DuplicateParam));
//! - `let`s that read each other in a circle
//!   ([`ConstantCycle`](CompileError::ConstantCycle));
//! - an attribute written twice in one `#[ … ]`
//!   ([`DuplicateAttribute`](CompileError::DuplicateAttribute)), and the same
//!   `on <state>` block twice in one element
//!   ([`DuplicateStateBlock`](CompileError::DuplicateStateBlock));
//! - a `with` curve anywhere but on an attribute's value
//!   ([`NotAnimatable`](CompileError::NotAnimatable));
//! - the lints, warnings that `[lints]` in `byard.toml` can turn off: a
//!   `var`, a `let` or a name a pattern binds that nothing reads, a parameter
//!   its view never reads, a `private View` nothing draws, and a field read of
//!   a reply with no type.
//!
//! A scope is one body: the view's, or that of a `when`, a `for` or a `route`.
//! A name declared in an inner body may reuse one of an outer body, which is
//! how a loop's `let` can be called what the view's is; only a repeat in *one*
//! body is a mistake.

use std::collections::{HashMap, HashSet};

use crate::consts::names_read;
use crate::diagnostics::{CompileError, Span};
use crate::parser::ast::{
    Arm, AttrKind, ConstDecl, ElementNode, Expr, FnDecl, Member, Pattern, StateBlock, Type,
    ViewDecl,
};
use crate::resolve::walk;
use crate::symbol::Symbol;

/// Checks every view of the program for the mistakes above, appending what it
/// finds to `out`.
pub(crate) fn check(views: &[ViewDecl], out: &mut Vec<CompileError>) -> HashSet<Span> {
    let mut unused_cycles = HashSet::new();
    for view in views {
        check_view(view, out, &mut unused_cycles);
    }
    unused_cycles
}

/// The lints of a program as it was written, before `match` is made into the
/// chain it means: warnings, so they are not part of what makes a program
/// wrong, and left for the caller to ask for (and to filter by what the
/// project's `[lints]` allows).
///
/// A package's own views, functions and constants are skipped: a name that is
/// never read in a dependency is not something this project can fix.
pub(crate) fn lints(
    views: &[ViewDecl],
    helpers: &[FnDecl],
    consts: &[ConstDecl],
    typed_replies: &HashSet<u32>,
) -> Vec<CompileError> {
    let drawn = views_drawn(views);
    let ours = |name: &Symbol| !name.as_str().contains('.');
    let mut out = Vec::new();
    for view in views.iter().filter(|v| ours(&v.name)) {
        lint_view(view, &drawn, typed_replies, &mut out);
    }
    for helper in helpers.iter().filter(|f| ours(&f.name)) {
        let defaults = helper.params.iter().filter_map(|p| p.default.as_ref());
        for expr in defaults.chain([&helper.body]) {
            unread_within(expr, &mut out);
        }
    }
    for constant in consts.iter().filter(|c| ours(&c.name)) {
        unread_within(&constant.init, &mut out);
    }
    out
}

/// The kinds of the lints, the names `[lints]` in `byard.toml` switches, each
/// with the diagnostic it is for.
pub const LINTS: &[(&str, &str)] = &[
    ("unused-variable", "UnusedVariable"),
    ("unused-parameter", "UnusedParam"),
    ("unused-view", "UnusedView"),
    ("untyped-reply", "UntypedReply"),
    ("shadowed-shortcut", "ShortcutShadowedByTextEditing"),
];

fn check_view(view: &ViewDecl, out: &mut Vec<CompileError>, unused_cycles: &mut HashSet<Span>) {
    let mut seen: HashMap<Symbol, &'static str> = HashMap::new();
    for param in &view.params {
        if seen.insert(param.name.clone(), "a parameter").is_some() {
            out.push(CompileError::DuplicateParam {
                function: false,
                span: param.span,
                name: param.name.as_str().to_string(),
                callee: view.name.as_str().to_string(),
                declared: true,
            });
        }
    }
    // Only the view's own body: a `let` may read one written below it there,
    // which is how a circle can be written at all. In a `when` or a `for` it
    // reads what is above it, and a name below is `UnknownName`, once.
    cycles(&view.body, out, unused_cycles);
    scope(&view.body, seen, true, out);
}

/// Checks one body. `declares` is false for an element's children, where a
/// `let` or a `var` is its own mistake and a collision would be a second one.
fn scope(
    members: &[Member],
    mut seen: HashMap<Symbol, &'static str>,
    declares: bool,
    out: &mut Vec<CompileError>,
) {
    if declares {
        for member in members {
            let (name, origin, span) = match member {
                Member::Var { name, span, .. } => (name, "a `var`", *span),
                Member::Let { name, span, .. } => (name, "a `let`", *span),
                Member::Fn { name, span, .. } => (name, "a `fn`", *span),
                Member::Inject { name, span, .. } => (name, "an `inject`", *span),
                _ => continue,
            };
            match seen.get(name) {
                Some(first) => out.push(CompileError::NameCollision {
                    span,
                    name: name.as_str().to_string(),
                    first: (*first).to_string(),
                    second: origin.to_string(),
                    local: true,
                }),
                None => {
                    seen.insert(name.clone(), origin);
                }
            }
        }
    }
    animated_outside_an_attribute(members, out);
    for member in members {
        inside(member, out);
    }
}

/// The bodies and elements inside `member`, each checked in turn.
fn inside(member: &Member, out: &mut Vec<CompileError>) {
    match member {
        Member::Element(el) => element(el, out),
        Member::For { body, .. } | Member::Route { body, .. } => {
            scope(body, HashMap::new(), true, out);
        }
        Member::Match { arms, .. } => {
            for arm in arms {
                scope(&arm.body, HashMap::new(), true, out);
            }
        }
        Member::When {
            binding, then, els, ..
        } => {
            let mut seen = HashMap::new();
            if let Some((name, _)) = binding {
                seen.insert(name.clone(), "a `when let`");
            }
            scope(then, seen, true, out);
            if let Some(els) = els {
                scope(els, HashMap::new(), true, out);
            }
        }
        _ => {}
    }
}

fn element(el: &ElementNode, out: &mut Vec<CompileError>) {
    let mut seen: HashSet<(Symbol, Option<Symbol>, bool)> = HashSet::new();
    for attr in &el.attrs {
        if matches!(attr.kind, AttrKind::Spread { .. }) {
            continue;
        }
        let is_event = matches!(attr.kind, AttrKind::Event { .. });
        if !seen.insert((attr.name.clone(), attr.axis.clone(), is_event)) {
            let name = match &attr.axis {
                Some(axis) => format!("{}.{}", attr.name.as_str(), axis.as_str()),
                None => attr.name.as_str().to_string(),
            };
            out.push(CompileError::DuplicateAttribute {
                span: attr.span,
                name,
            });
        }
    }
    for attr in &el.attrs {
        if let AttrKind::Spread {
            value: Expr::StyleValue { states, .. },
        } = &attr.kind
        {
            repeated_state_blocks(states, out);
        }
    }
    scope(&el.children, HashMap::new(), false, out);
    for slot in el.slot_members() {
        scope(slot, HashMap::new(), true, out);
    }
}

/// An element has one block for each set of states: `on hover` twice is the
/// second one never being read.
fn repeated_state_blocks(blocks: &[StateBlock], out: &mut Vec<CompileError>) {
    for (at, block) in blocks.iter().enumerate() {
        let same = |earlier: &StateBlock| {
            earlier.states.len() == block.states.len()
                && earlier.states.iter().all(|s| block.states.contains(s))
                && earlier.remote.len() == block.remote.len()
                && earlier.remote.iter().all(|r| {
                    block
                        .remote
                        .iter()
                        .any(|o| o.name == r.name && o.kind == r.kind)
                })
                && earlier.viewport == block.viewport
        };
        if blocks[..at].iter().any(same) {
            let mut written: Vec<String> = block
                .remote
                .iter()
                .map(|r| format!("{}.{}", r.name.as_str(), r.kind.as_str()))
                .collect();
            written.extend(block.states.iter().map(|s| s.as_str().to_string()));
            out.push(CompileError::DuplicateStateBlock {
                span: block.span,
                state: written.join("+"),
            });
        }
    }
}

/// Where a depth-first walk over the `let`s is with each of them.
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Open,
    Done,
}

/// Walks from `at` along what each `let` reads, noting each circle it closes.
fn visit(
    at: usize,
    reads: &[Vec<usize>],
    marks: &mut Vec<Option<Mark>>,
    path: &mut Vec<usize>,
    found: &mut Vec<Vec<usize>>,
) {
    marks[at] = Some(Mark::Open);
    path.push(at);
    for &next in &reads[at] {
        match marks[next] {
            None => visit(next, reads, marks, path, found),
            Some(Mark::Open) => {
                let from = path.iter().position(|&n| n == next).unwrap_or(0);
                let mut circle = path[from..].to_vec();
                circle.push(next);
                found.push(circle);
            }
            Some(Mark::Done) => {}
        }
    }
    path.pop();
    marks[at] = Some(Mark::Done);
}

/// `let`s of one body that read each other in a circle: each circle once, the
/// way a circle of top-level constants is.
fn cycles(members: &[Member], out: &mut Vec<CompileError>, unused_cycles: &mut HashSet<Span>) {
    let lets: Vec<(&Symbol, &Expr, Span)> = members
        .iter()
        .filter_map(|m| match m {
            Member::Let {
                name, init, span, ..
            } => Some((name, init, *span)),
            _ => None,
        })
        .collect();
    if lets.is_empty() {
        return;
    }
    let index: HashMap<&Symbol, usize> = lets.iter().enumerate().map(|(i, l)| (l.0, i)).collect();
    let reads: Vec<Vec<usize>> = lets
        .iter()
        .map(|(_, init, _)| {
            names_read(init, &HashSet::new())
                .iter()
                .filter_map(|n| index.get(n).copied())
                .collect()
        })
        .collect();

    let mut marks = vec![None; lets.len()];
    let mut found: Vec<Vec<usize>> = Vec::new();
    for start in 0..lets.len() {
        if marks[start].is_none() {
            visit(start, &reads, &mut marks, &mut Vec::new(), &mut found);
        }
    }
    // Avoid copying the body to find outside reads in acyclic views.
    if found.is_empty() {
        return;
    }
    // Every identifier of the body, with where it is, for telling whether
    // anything outside a circle reads it.
    let mut idents: Vec<(Symbol, Span)> = Vec::new();
    for member in members {
        let mut copy = member.clone();
        walk::member_exprs(&mut copy, &mut |e| {
            if let Expr::Ident(name, span) = e {
                idents.push((name.clone(), *span));
            }
        });
    }
    for circle in found {
        // A circle that nothing reads is never evaluated, so it cannot hang
        // or draw anything wrong; one that is read is an error.
        let inits: Vec<Span> = circle.iter().map(|&i| lets[i].1.span()).collect();
        let read_outside = idents.iter().any(|(name, at)| {
            circle.iter().any(|&i| lets[i].0 == name)
                && !inits
                    .iter()
                    .any(|init| init.start <= at.start && at.end <= init.end)
        });
        if !read_outside {
            unused_cycles.extend(circle.iter().map(|&i| lets[i].2));
            continue;
        }
        out.push(CompileError::ConstantCycle {
            span: lets[circle[0]].2,
            path: circle
                .iter()
                .map(|&i| lets[i].0.as_str())
                .collect::<Vec<_>>()
                .join(" → "),
        });
    }
}

// ---- `with` outside an attribute ----------------------------------------

/// `x with anim.spring()` animates what an attribute shows, so it belongs on
/// an attribute's value. Anywhere else (a `let`, a condition, an action) it
/// would compile and do nothing.
fn animated_outside_an_attribute(members: &[Member], out: &mut Vec<CompileError>) {
    for member in members {
        match member {
            Member::Var { name, init, .. } | Member::Let { name, init, .. } => {
                animated_in(init, name.as_str(), out);
            }
            Member::Fn { name, body, .. } => animated_in(body, name.as_str(), out),
            Member::When { cond, .. } => animated_in(cond, "value", out),
            Member::Match { scrutinee, .. } => animated_in(scrutinee, "value", out),
            Member::For { iter, key, .. } => {
                animated_in(iter, "value", out);
                if let Some(key) = key {
                    animated_in(key, "value", out);
                }
            }
            Member::Lifecycle { action, .. }
            | Member::Measure { action, .. }
            | Member::MemoryPressure { action, .. }
            | Member::Timer { action, .. } => animated_in(action, "value", out),
            Member::Change {
                watched, action, ..
            } => {
                for value in watched {
                    animated_in(value, "value", out);
                }
                animated_in(action, "value", out);
            }
            Member::Provide { fields, .. } => {
                for field in fields {
                    animated_in(&field.value, "value", out);
                }
            }
            // An element's own `( … )` is not checked: a shape of a `Canvas`
            // takes its parameters there, and animates them.
            Member::Element(el) => {
                if let Some(action) = &el.action {
                    animated_in(action, "value", out);
                }
                for attr in &el.attrs {
                    if let AttrKind::Event { action, .. } = &attr.kind {
                        animated_in(action, "value", out);
                    }
                }
            }
            Member::Expr(e) => animated_in(e, "value", out),
            _ => {}
        }
    }
}

/// Reports each outermost `with` in `expr`, except inside a `style { … }`,
/// whose values are attributes' own.
fn animated_in(expr: &Expr, what: &str, out: &mut Vec<CompileError>) {
    let mut copy = expr.clone();
    let mut animated: Vec<Span> = Vec::new();
    let mut styles: Vec<Span> = Vec::new();
    walk::expr(&mut copy, &mut |e| match e {
        Expr::Animated { span, .. } => animated.push(*span),
        Expr::StyleValue { span, .. } => styles.push(*span),
        _ => {}
    });
    let inside = |outer: &Span, inner: &Span| {
        outer.start <= inner.start && inner.end <= outer.end && outer != inner
    };
    for span in &animated {
        let in_style = styles.iter().any(|s| inside(s, span));
        let in_other = animated.iter().any(|a| inside(a, span));
        if !in_style && !in_other {
            out.push(CompileError::NotAnimatable {
                span: *span,
                prop: what.to_string(),
                use_instead: String::new(),
            });
        }
    }
}

// ---- lints ---------------------------------------------------------------

/// Every view some view draws, by the name it is written with.
fn views_drawn(views: &[ViewDecl]) -> HashSet<Symbol> {
    let mut drawn = HashSet::new();
    for view in views {
        views_drawn_in(&view.body, &mut drawn);
    }
    drawn
}

/// Adds to `drawn` the name of every element in `list`, at any depth.
fn views_drawn_in(list: &[Member], drawn: &mut HashSet<Symbol>) {
    for member in list {
        match member {
            Member::Element(el) => {
                drawn.insert(el.name.clone());
                views_drawn_in(&el.children, drawn);
                for slot in el.slot_members() {
                    views_drawn_in(slot, drawn);
                }
            }
            Member::For { body, .. } | Member::Route { body, .. } => views_drawn_in(body, drawn),
            Member::Match { arms, .. } => {
                for arm in arms {
                    views_drawn_in(&arm.body, drawn);
                }
            }
            Member::When { then, els, .. } => {
                views_drawn_in(then, drawn);
                if let Some(els) = els {
                    views_drawn_in(els, drawn);
                }
            }
            _ => {}
        }
    }
}

/// A field read of what an `ok` arm was handed, with nothing between that
/// says what shape it has (`res.x`, and not `(res as Forecast).x`).
///
/// An `Http` answer is a record the framework builds, `status`, `ok`, `body`
/// and `json`, so those four are known and only what is read out of `json`
/// is unchecked (`res.json.x`, and not `(res.json as Forecast).x`).
fn untyped_reads(binding: &Symbol, http: bool, action: &Expr, out: &mut Vec<CompileError>) {
    let mut copy = action.clone();
    // The reads that are the operand of a cast are the reads the cast is for.
    let mut typed: HashSet<(u32, u32)> = HashSet::new();
    walk::expr(&mut copy, &mut |e| {
        if let Expr::Cast { value, .. } = e {
            let mut at: &Expr = value;
            while let Expr::Member { base, span, .. } = at {
                typed.insert((span.start, span.end));
                at = base;
            }
        }
    });
    let is_the_reply = |e: &Expr| matches!(e, Expr::Ident(name, _) if name == binding);
    walk::expr(&mut copy, &mut |e| {
        let Expr::Member { base, field, span } = e else {
            return;
        };
        if field.as_str() == "len" || typed.contains(&(span.start, span.end)) {
            return;
        }
        let reply = if http {
            match &**base {
                Expr::Member {
                    base: inner,
                    field: json,
                    ..
                } if json.as_str() == "json" && is_the_reply(inner) => {
                    format!("{}.json", binding.as_str())
                }
                _ => return,
            }
        } else if is_the_reply(base) {
            binding.as_str().to_string()
        } else {
            return;
        };
        out.push(CompileError::UntypedReply {
            span: *span,
            reply,
            field: field.as_str().to_string(),
        });
    });
}

/// The names a view binds an `Http` to (`inject Http as http`).
fn http_handles(body: &[Member]) -> HashSet<Symbol> {
    body.iter()
        .filter_map(|m| match m {
            Member::Inject {
                ty: Type::Named { name: ty, .. },
                name,
                ..
            } if ty.as_str() == "Http" => Some(name.clone()),
            _ => None,
        })
        .collect()
}

/// The names a view binds a `System` to (`inject System as system`).
fn system_handles(body: &[Member]) -> HashSet<Symbol> {
    body.iter()
        .filter_map(|m| match m {
            Member::Inject {
                ty: Type::Named { name: ty, .. },
                name,
                ..
            } if ty.as_str() == "System" => Some(name.clone()),
            _ => None,
        })
        .collect()
}

/// The handle a controller call is made on: `http` in `http.get(url)`.
fn handle_of(call: &Expr) -> Option<&Symbol> {
    let Expr::Call { callee, .. } = call else {
        return None;
    };
    let Expr::Member { base, .. } = &**callee else {
        return None;
    };
    match &**base {
        Expr::Ident(name, _) => Some(name),
        _ => None,
    }
}

fn lint_view(
    view: &ViewDecl,
    drawn: &HashSet<Symbol>,
    typed_replies: &HashSet<u32>,
    out: &mut Vec<CompileError>,
) {
    let http = http_handles(&view.body);
    let system = system_handles(&view.body);
    for member in &view.body {
        let mut copy = member.clone();
        walk::member_exprs(&mut copy, &mut |e| {
            if let Expr::ControllerCall {
                call,
                ok: Some(arm),
                ..
            } = e
            {
                if typed_replies.contains(&call.span().start) {
                    return;
                }
                let handle = handle_of(call);
                // A `System` reply is a list of paths or one path, both built
                // by the framework, so there is no untyped field to warn about.
                if handle.is_some_and(|h| system.contains(h)) {
                    return;
                }
                let on_http = handle.is_some_and(|h| http.contains(h));
                untyped_reads(&arm.binding, on_http, &arm.action, out);
            }
        });
    }
    if view.private && !drawn.contains(&view.name) {
        out.push(CompileError::UnusedView {
            span: view.span,
            name: view.name.as_str().to_string(),
        });
    }

    // A name is used where it is read. The name an assignment or a `++`
    // writes to is not a read, and neither is reading that same name only to
    // compute its own next value (`n = n + 1`, `xs = xs.push(1)`, `u.x = u.x + 1`):
    // a `var` that is only ever updated holds a value nothing shows or passes on.
    let mut written: HashSet<(u32, u32)> = HashSet::new();
    let mut targets = |e: &mut Expr| match e {
        Expr::Assign { target, value, .. } => {
            if let Some((root, root_span)) = assign_root(target) {
                let root = root.clone();
                written.insert((root_span.start, root_span.end));
                let mut mark_self = |inner: &mut Expr| {
                    if let Expr::Ident(name, span) = inner {
                        if *name == root {
                            written.insert((span.start, span.end));
                        }
                    }
                };
                let mut t = (**target).clone();
                walk::expr(&mut t, &mut mark_self);
                let mut v = (**value).clone();
                walk::expr(&mut v, &mut mark_self);
            }
        }
        Expr::Postfix { target, .. } => {
            if let Some((root, root_span)) = assign_root(target) {
                let root = root.clone();
                written.insert((root_span.start, root_span.end));
                let mut t = (**target).clone();
                walk::expr(&mut t, &mut |inner| {
                    if let Expr::Ident(name, span) = inner {
                        if *name == root {
                            written.insert((span.start, span.end));
                        }
                    }
                });
            }
        }
        _ => {}
    };
    for member in &view.body {
        let mut copy = member.clone();
        walk::member_exprs(&mut copy, &mut targets);
    }
    let mut seen: HashSet<Symbol> = HashSet::new();
    let mut count = |e: &mut Expr| {
        if let Expr::Ident(name, span) = e {
            if !written.contains(&(span.start, span.end)) {
                seen.insert(name.clone());
            }
        }
    };
    for param in &view.params {
        if let Some(default) = &param.default {
            let mut copy = default.clone();
            walk::expr(&mut copy, &mut count);
        }
    }
    for member in &view.body {
        let mut copy = member.clone();
        walk::member_exprs(&mut copy, &mut count);
    }
    // A slot parameter is placed by writing its name where an element goes.
    views_drawn_in(&view.body, &mut seen);
    let read = |name: &Symbol| seen.contains(name);

    for param in &view.params {
        if !param.bind && !param.name.as_str().starts_with('_') && !read(&param.name) {
            out.push(CompileError::UnusedParam {
                span: param.span,
                name: param.name.as_str().to_string(),
                view: view.name.as_str().to_string(),
            });
        }
    }
    each_body(&view.body, &mut |members| {
        for member in members {
            let (keyword, name, span) = match member {
                Member::Var { name, span, .. } => ("var", name, *span),
                Member::Let { name, span, .. } => ("let", name, *span),
                Member::Match { arms, .. } => {
                    unread_in_members(arms, out);
                    continue;
                }
                Member::When {
                    binding: Some((name, span)),
                    then,
                    ..
                } => {
                    if !name.as_str().starts_with('_')
                        && !names_read_in_members(then).contains(name)
                    {
                        out.push(unread("let", name, *span));
                    }
                    continue;
                }
                _ => continue,
            };
            if !name.as_str().starts_with('_') && !read(name) {
                out.push(unread(keyword, name, span));
            }
        }
    });
    for param in &view.params {
        if let Some(default) = &param.default {
            unread_within(default, out);
        }
    }
    for member in &view.body {
        let mut copy = member.clone();
        walk::member_exprs(&mut copy, &mut |e| unread_here(e, out));
    }
}

fn unread(keyword: &str, name: &Symbol, span: Span) -> CompileError {
    CompileError::UnusedVariable {
        span,
        name: name.as_str().to_string(),
        keyword: keyword.to_string(),
    }
}

/// The root variable named by an assignment or postfix target: `n` in `n = 1`,
/// `u` in `u.x = 1`, `xs` in `xs[i] = 1`.
fn assign_root(mut expr: &Expr) -> Option<(&Symbol, Span)> {
    loop {
        match expr {
            Expr::Ident(name, span) => return Some((name, *span)),
            Expr::Member { base, .. } | Expr::Index { base, .. } => expr = base,
            _ => return None,
        }
    }
}

/// The names bound inside `expr`, at any depth, that nothing reads.
fn unread_within(expr: &Expr, out: &mut Vec<CompileError>) {
    let mut copy = expr.clone();
    walk::expr(&mut copy, &mut |e| unread_here(e, out));
}

/// The names `expr` itself binds that nothing reads: what the patterns of a
/// `match` bind, and the `let`s of a block, an action's or a function's.
fn unread_here(expr: &Expr, out: &mut Vec<CompileError>) {
    match expr {
        Expr::Match { arms, .. } => {
            for arm in arms {
                let read = names_read(&arm.body, &HashSet::new());
                unread_binds(&arm.pattern, &|name| read.contains(name), out);
            }
        }
        Expr::Block(statements, _) => {
            for (at, statement) in statements.iter().enumerate() {
                let Expr::Let { name, span, .. } = statement else {
                    continue;
                };
                if !name.as_str().starts_with('_')
                    && !statements[at + 1..]
                        .iter()
                        .any(|later| names_read(later, &HashSet::new()).contains(name))
                {
                    out.push(unread("let", name, *span));
                }
            }
        }
        _ => {}
    }
}

/// Every name read inside a member list, including slot views drawn as
/// elements.
fn names_read_in_members(members: &[Member]) -> HashSet<Symbol> {
    let mut read: HashSet<Symbol> = HashSet::new();
    for member in members {
        let mut copy = member.clone();
        walk::member_exprs(&mut copy, &mut |e| {
            if let Expr::Ident(name, _) = e {
                read.insert(name.clone());
            }
        });
    }
    views_drawn_in(members, &mut read);
    read
}

/// What the patterns of a `match` among a view's members bind and the arm
/// never reads.
fn unread_in_members(arms: &[Arm<Vec<Member>>], out: &mut Vec<CompileError>) {
    for arm in arms {
        let read = names_read_in_members(&arm.body);
        unread_binds(&arm.pattern, &|name| read.contains(name), out);
    }
}

fn unread_binds(pattern: &Pattern, read: &dyn Fn(&Symbol) -> bool, out: &mut Vec<CompileError>) {
    let Pattern::Case { binds, span, .. } = pattern else {
        return;
    };
    for name in binds {
        if !name.as_str().starts_with('_') && !read(name) {
            out.push(unread("pattern", name, *span));
        }
    }
}

/// Calls `f` on a body and on every body written inside it: those of its
/// `when`s, `for`s, routes and `match`es, of an element's children and of the
/// blocks it is passed.
fn each_body(members: &[Member], f: &mut dyn FnMut(&[Member])) {
    f(members);
    for member in members {
        match member {
            Member::Element(el) => {
                each_body(&el.children, f);
                for slot in el.slot_members() {
                    each_body(slot, f);
                }
            }
            Member::For { body, .. } | Member::Route { body, .. } => each_body(body, f),
            Member::Match { arms, .. } => {
                for arm in arms {
                    each_body(&arm.body, f);
                }
            }
            Member::When { then, els, .. } => {
                each_body(then, f);
                if let Some(els) = els {
                    each_body(els, f);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    #[test]
    fn a_dependencys_views_are_not_linted() {
        let mut parsed = parse("View Card(a: Int) { Text(\"x\") }");
        assert_eq!(lints(&parsed.views, &[], &[], &HashSet::new()).len(), 1);
        parsed.views[0].name = Symbol::intern("kit.Card");
        assert_eq!(lints(&parsed.views, &[], &[], &HashSet::new()).len(), 0);
    }

    #[test]
    fn a_circle_of_lets_is_named_in_the_order_it_is_read() {
        let parsed = parse("View Main() { let a = b + 1 let b = a + 1 Text(\"{a}\") }");
        let mut out = Vec::new();
        check(&parsed.views, &mut out);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(
            out[0].headline(),
            "constants and `let`s cannot read each other in a circle: a → b → a"
        );
    }
}
