//! Previews in the resolver (RFC-0077 §7).
//!
//! A preview's call and the values of its answers are written with the names
//! of the file they are in, so they go through every pass a view's body goes
//! through: names made canonical, type uses instantiated, enum shorthand,
//! the type checks, `match` lowered. Each pass works on views, so a preview
//! goes through them as a *carrier*: a view with no parameters, named with a
//! text no program can write, whose body is a `let` for each answer's value
//! and the call. After the passes the carrier is taken apart again.
//!
//! Then what only a preview has is checked here: its attributes, its address,
//! and what its answers name.

use std::collections::HashSet;
use std::sync::Arc;

use crate::diagnostics::{CompileError, Span};
use crate::parser::ast::{
    AnswerPattern, AttrKind, ElementNode, Expr, Member, PreviewDecl, RecordDecl, ViewDecl,
};
use crate::preview::{ATTRIBUTES, DEFAULT_SIZE, Preview, Scheme};
use crate::symbol::Symbol;

/// The name of the `let` that carries answer `index`'s value. Two leading
/// underscores, as the dev runner names its own views, so no program's names
/// are in the way.
pub(crate) fn answer_name(index: usize) -> Symbol {
    Symbol::intern(&format!("{ANSWER}{index}"))
}

/// The name of the `let` that carries pattern `pattern` of answer `answer`.
pub(crate) fn pattern_name(answer: usize, pattern: usize) -> Symbol {
    Symbol::intern(&format!("{PATTERN}{answer}_{pattern}"))
}

/// What the name of an answer's `let` starts with.
const ANSWER: &str = "__preview_answer_";
/// What the name of a pattern's `let` starts with.
const PATTERN: &str = "__preview_pattern_";

/// The carrier of preview `index` of module `module`: its answers' values and
/// its call are moved into it, and `decl` keeps a stand-in for each until
/// [`restore`] puts them back. Named with quotes and a space, which no view
/// name a program writes has, and by its place, so no two carriers of a
/// program share a name.
pub(super) fn carrier(decl: &mut PreviewDecl, module: usize, index: usize) -> ViewDecl {
    let mut body: Vec<Member> = Vec::new();
    for (at, answer) in decl.answers.iter_mut().enumerate() {
        for (place, pattern) in answer.patterns.iter_mut().enumerate() {
            if let AnswerPattern::Value(value) = pattern {
                let span = value.span();
                body.push(Member::Let {
                    name: pattern_name(at, place),
                    ty: None,
                    span,
                    init: std::mem::replace(value, Expr::Error(span)),
                });
            }
        }
        let value = answer.result.value_mut();
        let span = value.span();
        body.push(Member::Let {
            name: answer_name(at),
            ty: None,
            span,
            init: std::mem::replace(value, Expr::Error(span)),
        });
    }
    let stand_in = ElementNode {
        declaration: None,
        name: decl.call.name.clone(),
        content: Vec::new(),
        attrs: Vec::new(),
        action: None,
        children: Vec::new(),
        anchor_name: None,
        spans: decl.call.spans,
        span: decl.call.span,
    };
    body.push(Member::Element(std::mem::replace(&mut decl.call, stand_in)));
    ViewDecl {
        name: Symbol::intern(&format!("preview \"{module}:{index}\"")),
        params: Vec::new(),
        body,
        span: decl.span,
        helpers: std::sync::Arc::default(),
        records: std::sync::Arc::default(),
        consts: std::sync::Arc::default(),
        enums: std::sync::Arc::default(),
        private: false,
        editions: std::sync::Arc::default(),
    }
}

/// Moves what the passes made of `carrier`'s members back into `decl`: each
/// answer's value and pattern, and the call. The members the passes added
/// around them are dropped; the call does not read them.
fn restore(decl: &mut PreviewDecl, carrier: &mut ViewDecl) {
    for member in std::mem::take(&mut carrier.body) {
        match member {
            Member::Let { name, init, .. } => {
                let name = name.as_str();
                if let Some(index) = name.strip_prefix(ANSWER) {
                    let answer = index.parse::<usize>().ok();
                    if let Some(answer) = answer.and_then(|i| decl.answers.get_mut(i)) {
                        *answer.result.value_mut() = init;
                    }
                } else if let Some(at) = name.strip_prefix(PATTERN) {
                    let place = at.split_once('_').and_then(|(a, p)| {
                        Some((a.parse::<usize>().ok()?, p.parse::<usize>().ok()?))
                    });
                    let slot = place.and_then(|(a, p)| {
                        decl.answers
                            .get_mut(a)
                            .and_then(|answer| answer.patterns.get_mut(p))
                    });
                    if let Some(AnswerPattern::Value(value)) = slot {
                        *value = init;
                    }
                }
            }
            Member::Element(call) => decl.call = call,
            _ => {}
        }
    }
}

/// The name of the carrier of the preview at `address` once it is checked:
/// quotes and a space, which no view name has.
fn carrier_name(address: &str) -> Symbol {
    Symbol::intern(&format!("preview \"{address}\""))
}

/// `View/name` for a preview whose call is `call`.
fn address_of(decl: &PreviewDecl) -> String {
    format!("{}/{}", decl.call.name.as_str(), decl.name)
}

/// Every `inject` of the views that is no context or store (nor the engine's
/// `Theme`): the name it asks for, and where.
pub(super) fn injected<'a>(
    views: &'a [ViewDecl],
    records: &[RecordDecl],
) -> Vec<(&'a Symbol, Span)> {
    fn within<'a>(members: &'a [Member], out: &mut Vec<(&'a Symbol, Span)>) {
        for member in members {
            match member {
                Member::Inject {
                    ty: crate::parser::ast::Type::Named { name, .. },
                    span,
                    ..
                } => out.push((name, *span)),
                Member::Element(el) => element(el, out),
                Member::For { body, .. } | Member::Route { body, .. } => within(body, out),
                Member::When { then, els, .. } => {
                    within(then, out);
                    if let Some(els) = els {
                        within(els, out);
                    }
                }
                Member::Match { arms, .. } => {
                    for arm in arms {
                        within(&arm.body, out);
                    }
                }
                _ => {}
            }
        }
    }
    fn element<'a>(el: &'a ElementNode, out: &mut Vec<(&'a Symbol, Span)>) {
        within(&el.children, out);
        for slot in el.slot_members() {
            within(slot, out);
        }
    }
    let mut out = Vec::new();
    for view in views {
        within(&view.body, &mut out);
    }
    // The engine's own context: no controller is behind it.
    let theme = Symbol::intern("Theme");
    let ambient: HashSet<&Symbol> = records.iter().map(|r| &r.name).chain([&theme]).collect();
    out.retain(|(name, _)| !ambient.contains(name));
    out
}

/// What a preview's answers may name: what the program's views inject, and the
/// capabilities.
pub(crate) fn controllers(views: &[ViewDecl], records: &[RecordDecl]) -> HashSet<Symbol> {
    let mut out: HashSet<Symbol> = injected(views, records)
        .into_iter()
        .map(|(name, _)| Symbol::intern(name.as_str()))
        .collect();
    for name in byard_core::cap::RESERVED_NAMES {
        if !byard_core::cap::methods_of(name).is_empty() {
            out.insert(Symbol::intern(name));
        }
    }
    out
}

/// `names` in the order of their text, so that what is made of them is the
/// same on every run.
pub(crate) fn sorted(names: &HashSet<Symbol>) -> Vec<Symbol> {
    let mut texts: Vec<&str> = names.iter().map(Symbol::as_str).collect();
    texts.sort_unstable();
    texts.into_iter().map(Symbol::intern).collect()
}

/// Checks each preview's attributes, address and answers, and makes the
/// [`Preview`]s of those that hold. `carriers` are the carriers of `decls`,
/// in order, after every pass.
pub(super) fn finish(
    decls: Vec<PreviewDecl>,
    carriers: Vec<ViewDecl>,
    controllers: &HashSet<Symbol>,
    errors: &mut Vec<CompileError>,
) -> Vec<Preview> {
    let known: Arc<[Symbol]> = sorted(controllers).into();
    let mut out: Vec<Preview> = Vec::with_capacity(decls.len());
    for (mut decl, mut root) in decls.into_iter().zip(carriers) {
        restore(&mut decl, &mut root);
        let address = address_of(&decl);
        // A file holds a handful of previews, so the ones before are looked
        // through rather than kept in a table.
        if let Some(first) = out.iter().find(|p| p.address == address) {
            errors.push(CompileError::DuplicatePreview {
                span: decl.name_span,
                address,
                first: first.name_span,
            });
            continue;
        }
        let (size, scheme) = options(&decl, errors);
        check_answers(&decl, controllers, errors);
        root.name = carrier_name(&address);
        let view = decl.call.name.clone();
        // What is drawn is the call: the answers' values are the runtime's.
        root.body = vec![Member::Element(decl.call)];
        out.push(Preview {
            name: decl.name,
            address,
            view,
            size,
            scheme,
            answers: decl.answers,
            root,
            span: decl.span,
            name_span: decl.name_span,
            controllers: Arc::clone(&known),
        });
    }
    out
}

/// The size and scheme `decl` asks for, each attribute it gets wrong told.
fn options(decl: &PreviewDecl, errors: &mut Vec<CompileError>) -> ((u32, u32), Option<Scheme>) {
    let mut size = DEFAULT_SIZE;
    let mut scheme = None;
    let mut written: Vec<&str> = Vec::new();
    for attr in &decl.attrs {
        let name = attr.name.as_str();
        let AttrKind::Prop { value } = &attr.kind else {
            errors.push(CompileError::UnknownPreviewAttribute {
                span: attr.span,
                name: name.to_string(),
                hint: crate::util::closest_match(name, ATTRIBUTES.iter().copied())
                    .map(str::to_string),
            });
            continue;
        };
        if attr.axis.is_some() || !ATTRIBUTES.contains(&name) {
            errors.push(CompileError::UnknownPreviewAttribute {
                span: attr.span,
                name: name.to_string(),
                hint: crate::util::closest_match(name, ATTRIBUTES.iter().copied())
                    .map(str::to_string),
            });
            continue;
        }
        if written.contains(&name) {
            errors.push(CompileError::DuplicateAttribute {
                span: attr.span,
                name: name.to_string(),
            });
            continue;
        }
        written.push(name);
        let invalid = |expected: &str| CompileError::InvalidPreviewAttribute {
            span: attr.span,
            name: name.to_string(),
            expected: expected.to_string(),
        };
        match name {
            "size" => match size_of(value) {
                Some(s) => size = s,
                None => errors.push(invalid(
                    "`size: (width, height)`, two whole numbers of logical pixels from 1 to 16384",
                )),
            },
            _ => match value {
                Expr::Ident(word, _) if word.as_str() == "dark" => scheme = Some(Scheme::Dark),
                Expr::Ident(word, _) if word.as_str() == "light" => scheme = Some(Scheme::Light),
                _ => errors.push(invalid("`scheme: light` or `scheme: dark`")),
            },
        }
    }
    (size, scheme)
}

/// The largest side a preview may ask for, logical pixels: a picture past it
/// is not a preview of a screen.
const MAX_SIDE: i64 = 16_384;

/// `(width, height)`, each a whole number from 1 to [`MAX_SIDE`].
fn size_of(value: &Expr) -> Option<(u32, u32)> {
    let Expr::Tuple(items, _) = value else {
        return None;
    };
    let [w, h] = items.as_slice() else {
        return None;
    };
    let side = |arg: &crate::parser::ast::Arg| match (&arg.name, &arg.value) {
        (None, Expr::IntLit(n, _)) if (1..=MAX_SIDE).contains(n) => u32::try_from(*n).ok(),
        _ => None,
    };
    Some((side(w)?, side(h)?))
}

/// Tells each answer that names a controller the program does not have, or a
/// method a capability does not have.
fn check_answers(
    decl: &PreviewDecl,
    controllers: &HashSet<Symbol>,
    errors: &mut Vec<CompileError>,
) {
    for answer in &decl.answers {
        let name = answer.controller.as_str();
        if !controllers.contains(&answer.controller) {
            let mut known: Vec<&str> = controllers.iter().map(Symbol::as_str).collect();
            known.sort_unstable();
            errors.push(CompileError::UnknownAnswerController {
                span: answer.target_span,
                name: name.to_string(),
                hint: crate::util::closest_match(name, known).map(str::to_string),
            });
            continue;
        }
        if let Some(methods) = crate::preview::capability_methods(name) {
            let method = answer.method.as_str();
            if !methods.contains(&method) {
                errors.push(CompileError::UnknownAnswerMethod {
                    span: answer.target_span,
                    controller: name.to_string(),
                    method: method.to_string(),
                    hint: crate::util::closest_match(method, methods).map(str::to_string),
                });
            }
        }
    }
}
