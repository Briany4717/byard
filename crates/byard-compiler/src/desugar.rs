//! `match`, written as what the interpreter already runs (the one pass after
//! the checks, so that the checker sees what was written and nothing else does
//! have to know a new form exists).
//!
//! A `match` over a value is a chain of comparisons with it: as a view member a
//! chain of `when … else when …`, as an expression a chain of `? :`. An enum
//! case is the text of its name at run time, so `.idle` is a comparison with
//! `"idle"`. What the chain does when no arm holds is nothing, which the
//! checker has already said is not so for an enum (`NonExhaustive`).
//!
//! A case that carries values is a record at run time: its own name under
//! `case`, then each value under the name it was declared with. Built with
//! `Load.failed(message: "offline")` it is that record literal; matched with
//! `.failed(message)` it is `s.case == "failed"`, and the arm reads `message`
//! as `s.message`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::diagnostics::Span;
use crate::infer::{Inference, Shown};
use crate::parser::ast::{
    Arm, Attr, AttrKind, BinOp, ConstDecl, EnumDecl, Expr, FnDecl, Member, Pattern, StrPart,
    ViewDecl,
};
use crate::resolve::walk;
use crate::symbol::Symbol;

/// Side-table of source forms rewritten by [`matches`] so native lowering can
/// recover nominal enum constructors, enum pattern tests, and exhaustive
/// `match` expressions without copying the AST.
#[derive(Debug, Default)]
pub struct Desugared {
    /// Cyclic let declarations that the interpreter never forces.
    pub unused_cycles: HashSet<Span>,
    /// Span of a payload enum constructor rewritten to a record literal ->
    /// `(enum_name, case_name)`.
    pub enum_ctors: HashMap<(u32, u32), (Symbol, Symbol)>,
    /// Span of a condition rewritten from a case pattern and the tested case.
    pub case_tests: HashMap<(u32, u32), Symbol>,
    /// Spans of source match expressions.
    pub matches: HashSet<(u32, u32)>,
    /// Spans of matches the checker proved total without an else arm.
    pub exhaustive_matches: HashSet<(u32, u32)>,
}

/// Rewrites every `match` of `views`, and of the functions, constants and
/// types they share, as the chain it means, and writes in what else the checks
/// found that running has to know.
pub(crate) fn matches(views: &mut [ViewDecl], checked: &Inference) -> Desugared {
    let mut enums = Enums::of(views.first().map(|v| &v.enums[..]).unwrap_or_default());
    enums.info.unused_cycles = checked.unused_cycles.iter().copied().collect();
    enums.info.exhaustive_matches = checked
        .exhaustive_matches
        .iter()
        .map(|span| (span.start, span.end))
        .collect();
    enums.map_loops = checked.map_loops.iter().map(|s| (s.start, s.end)).collect();
    enums.shown = checked
        .shown
        .iter()
        .map(|(s, k)| ((s.start, s.end), *k))
        .collect();
    enums.decimal = checked.decimal.iter().map(|s| (s.start, s.end)).collect();
    enums.whole = checked.whole.iter().map(|s| (s.start, s.end)).collect();
    let (mut helpers, mut consts): (Vec<FnDecl>, Vec<ConstDecl>) = views
        .first()
        .map(|v| ((*v.helpers).clone(), (*v.consts).clone()))
        .unwrap_or_default();
    for decl in &mut helpers {
        in_expr(&mut decl.body, &mut enums);
        for p in &mut decl.params {
            if let Some(d) = &mut p.default {
                in_expr(d, &mut enums);
            }
        }
    }
    for decl in &mut consts {
        in_expr(&mut decl.init, &mut enums);
    }
    let mut records = views
        .first()
        .map(|v| (*v.records).clone())
        .unwrap_or_default();
    for default in records
        .iter_mut()
        .flat_map(|r| &mut r.fields)
        .filter_map(|f| f.default.as_mut())
    {
        in_expr(default, &mut enums);
    }
    let helpers = Arc::new(helpers);
    let consts = Arc::new(consts);
    let records = Arc::new(records);
    for view in views {
        enums.classes.clear();
        for member in &view.body {
            if let Member::Style { rules, .. } = member {
                for rule in rules {
                    enums
                        .classes
                        .insert(rule.class.to_owned(), rule.attrs.to_vec());
                }
            }
        }
        in_members(&mut view.body, &mut enums);
        for p in &mut view.params {
            if let Some(d) = &mut p.default {
                in_expr(d, &mut enums);
            }
        }
        view.helpers = Arc::clone(&helpers);
        view.consts = Arc::clone(&consts);
        view.records = Arc::clone(&records);
    }
    enums.info
}

/// A call to the hidden built-in `name`, which no program can write.
fn builtin(name: &str, value: Expr, at: Span) -> Expr {
    Expr::Call {
        callee: Box::new(Expr::Ident(Symbol::intern(name), at)),
        args: vec![crate::parser::ast::Arg {
            name: None,
            value,
            bind: false,
            span: at,
        }],
        span: at,
    }
}

/// Every `match` expression inside `expr`, and every list of members a slot
/// block holds.
fn in_expr(expr: &mut Expr, enums: &mut Enums) {
    walk::own_expr(expr, &mut |e| rewrite(e, enums));
}

fn rewrite(e: &mut Expr, enums: &mut Enums) {
    // `200ms` is its count of milliseconds from here on.
    if let Expr::DurationLit(ms, span) = e {
        *e = Expr::IntLit(*ms, *span);
        return;
    }
    // What a text shows of a colour, a length of time or an angle is made by
    // the conversion that knows what it is.
    if let Expr::StrLit(parts, _) = e {
        for part in parts.iter_mut() {
            let StrPart::Interp(inner, _) = part else {
                continue;
            };
            let at = inner.span();
            let Some(kind) = enums.shown.get(&(at.start, at.end)) else {
                continue;
            };
            let name = match kind {
                Shown::Color => "__color",
                Shown::Duration => "__duration",
                Shown::Angle => "__angle",
            };
            let value = std::mem::replace(&mut **inner, Expr::Error(at));
            **inner = builtin(name, value, at);
        }
        return;
    }
    // An `Int` may be kept where a `Float` is declared, and shows as one: it
    // is in arithmetic that the two differ, so the arithmetic of a `Float` or
    // an `Angle` makes its left side one, which the right then follows.
    if let Expr::Binary { lhs, span, .. } = e {
        if enums.whole.contains(&(span.start, span.end)) {
            let at = *span;
            let value = std::mem::replace(e, Expr::Error(at));
            *e = builtin("__whole", value, at);
            return;
        }
        if enums.decimal.contains(&(span.start, span.end))
            && !matches!(**lhs, Expr::FloatLit(..) | Expr::AngleLit(..))
        {
            let at = lhs.span();
            let value = std::mem::replace(&mut **lhs, Expr::Error(at));
            **lhs = builtin("__float", value, at);
        }
        return;
    }
    if let Some(record) = enums.built(e) {
        *e = record;
        return;
    }
    // `for k, v in map { … }` as an action.
    if let Expr::ForEach {
        var,
        index,
        body,
        span,
        ..
    } = e
    {
        if enums.goes_over_a_map(*span) {
            let (entry, lets) = Enums::entry_lets(*span, var, index.as_ref());
            let mut stmts: Vec<Expr> = lets
                .into_iter()
                .map(|(name, value)| Expr::Let {
                    name,
                    ty: None,
                    value: Box::new(value),
                    span: *span,
                })
                .collect();
            match std::mem::replace(&mut **body, Expr::Error(*span)) {
                Expr::Block(inner, _) => stmts.extend(inner),
                other => stmts.push(other),
            }
            **body = Expr::Block(stmts, *span);
            *var = entry;
            *index = None;
        }
        return;
    }
    if matches!(e, Expr::Match { .. }) {
        let whole = std::mem::replace(e, Expr::Error(Span::new(0, 0)));
        if let Expr::Match {
            scrutinee,
            arms,
            span,
        } = whole
        {
            *e = chain_expr(&scrutinee, arms, span, enums);
        }
        return;
    }
    match e {
        Expr::SlotBlock { members, .. }
        | Expr::Lambda {
            slot: Some(members),
            ..
        } => in_members(members, enums),
        _ => {}
    }
}

/// Every `match` of a list of members, at any depth.
fn in_members(members: &mut Vec<Member>, enums: &mut Enums) {
    for member in members.iter_mut() {
        // `for k, v in map { … }` in a view.
        if let Member::For {
            var,
            index,
            body,
            span,
            ..
        } = member
        {
            if enums.goes_over_a_map(*span) {
                let (entry, lets) = Enums::entry_lets(*span, var, index.as_ref());
                let mut inner: Vec<Member> = lets
                    .into_iter()
                    .map(|(name, init)| Member::Let {
                        name,
                        ty: None,
                        init,
                        span: *span,
                    })
                    .collect();
                inner.append(body);
                *body = inner;
                *var = entry;
                *index = None;
            }
        }
        // Class selectors use the same precedence as a style spread. Both
        // backends then apply inline attributes after all referenced classes.
        if let Member::Element(el) = member
            && !enums.classes.is_empty()
        {
            for attr in &mut el.attrs {
                if attr.name.as_str() == "style"
                    && let AttrKind::Prop {
                        value: Expr::ClassRef(class, span),
                    } = &attr.kind
                    && let Some(attrs) = enums.classes.get(class)
                {
                    attr.kind = AttrKind::Spread {
                        value: Expr::StyleValue {
                            attrs: attrs.to_vec(),
                            states: Vec::new(),
                            span: *span,
                        },
                    };
                }
            }
        }
        // Only the member's own expressions: the members nested in it are
        // reached below, and those of a slot block by `rewrite`, so each is
        // rewritten once and not once more for every block around it.
        walk::own_member_exprs(member, &mut |e| rewrite(e, enums));
        match member {
            Member::Element(el) => in_members(&mut el.children, enums),
            Member::For { body, .. } | Member::Route { body, .. } => in_members(body, enums),
            Member::When { then, els, .. } => {
                in_members(then, enums);
                if let Some(els) = els {
                    in_members(els, enums);
                }
            }
            Member::Match { arms, .. } => {
                for arm in arms {
                    in_members(&mut arm.body, enums);
                }
            }
            _ => {}
        }
    }
    for member in std::mem::take(members) {
        members.push(match member {
            Member::Match {
                scrutinee,
                arms,
                span,
            } => chain_member(&scrutinee, arms, span, enums),
            Member::When {
                binding: Some((name, name_span)),
                cond,
                then,
                els,
                span,
            } => {
                let mut body = Vec::with_capacity(then.len() + 1);
                body.push(Member::Let {
                    name,
                    ty: None,
                    init: cond.clone(),
                    span: name_span,
                });
                body.extend(then);
                let check = Expr::Binary {
                    op: BinOp::Ne,
                    lhs: Box::new(cond),
                    rhs: Box::new(Expr::Ident(Symbol::intern("none"), name_span)),
                    span: name_span,
                };
                Member::When {
                    binding: None,
                    cond: check,
                    then: body,
                    els,
                    span,
                }
            }
            other => other,
        });
    }
}

/// What the program's enums say about the cases that carry values.
pub(crate) struct Enums {
    /// Static classes are local to the view declaring them.
    classes: HashMap<Symbol, Vec<Attr>>,
    /// For each enum, each case with the names of its fields (empty for a
    /// case that is its name alone).
    by_enum: HashMap<Symbol, HashMap<Symbol, Vec<Symbol>>>,
    /// The spans of the `for` loops that go over a map.
    map_loops: std::collections::HashSet<(u32, u32)>,
    /// The expressions in a text's `{ }` that are a `Color`, a `Duration` or an
    /// `Angle`, by span.
    shown: HashMap<(u32, u32), Shown>,
    /// The arithmetic done with decimals, by span.
    decimal: std::collections::HashSet<(u32, u32)>,
    /// The arithmetic whose result is rounded to a whole number, by span.
    whole: std::collections::HashSet<(u32, u32)>,
    /// Metadata recorded for native lowering.
    info: Desugared,
}

impl Enums {
    fn of(decls: &[EnumDecl]) -> Self {
        let by_enum = decls
            .iter()
            .map(|d| {
                let cases = d
                    .cases
                    .iter()
                    .map(|(case, _)| {
                        let fields = d
                            .fields
                            .iter()
                            .find(|(c, _)| c == case)
                            .map(|(_, f)| f.iter().map(|(n, _)| n.clone()).collect())
                            .unwrap_or_default();
                        (case.clone(), fields)
                    })
                    .collect();
                (d.name.clone(), cases)
            })
            .collect();
        Self {
            classes: HashMap::new(),
            by_enum,
            map_loops: std::collections::HashSet::new(),
            shown: HashMap::new(),
            decimal: std::collections::HashSet::new(),
            whole: std::collections::HashSet::new(),
            info: Desugared::default(),
        }
    }

    /// Whether the `for` at `span` goes over a map.
    fn goes_over_a_map(&self, span: Span) -> bool {
        self.map_loops.contains(&(span.start, span.end))
    }

    /// The name a map loop reads each entry as, and the names it binds from
    /// it: `for k, v in m` runs for each entry `e` with `k = e.key` and
    /// `v = e.value`.
    fn entry_lets(
        span: Span,
        var: &Symbol,
        index: Option<&Symbol>,
    ) -> (Symbol, Vec<(Symbol, Expr)>) {
        let entry = Symbol::intern(&format!("__entry_{}", span.start));
        let read = |field: &str| Expr::Member {
            base: Box::new(Expr::Ident(entry.clone(), span)),
            field: Symbol::intern(field),
            span,
        };
        let mut lets = Vec::new();
        if let Some(index) = index {
            lets.push((index.clone(), read("key")));
        }
        lets.push((var.clone(), read("value")));
        (entry, lets)
    }

    /// `Load.failed(message: "offline")` as the record it is at run time.
    fn built(&mut self, e: &Expr) -> Option<Expr> {
        let Expr::Call { callee, args, span } = e else {
            return None;
        };
        let Expr::Member { base, field, .. } = &**callee else {
            return None;
        };
        let Expr::Ident(name, _) = &**base else {
            return None;
        };
        if self.by_enum.get(name)?.get(field)?.is_empty() {
            return None;
        }
        self.info.enum_ctors.insert(
            (span.start, span.end),
            (
                Symbol::intern(name.as_str()),
                Symbol::intern(field.as_str()),
            ),
        );
        let mut fields = vec![(Symbol::intern("case"), text(field, *span))];
        fields.extend(
            args.iter()
                .filter_map(|a| a.name.clone().map(|n| (n, a.value.clone()))),
        );
        Some(Expr::Record {
            fields,
            spread: None,
            span: *span,
        })
    }

    /// The fields a pattern binds, as the names the case declares them with,
    /// and whether the case is a record (it carries values) at run time.
    fn carried(&self, enum_name: Option<&Symbol>, case: &Symbol) -> Option<&Vec<Symbol>> {
        let mut found = self
            .by_enum
            .iter()
            .filter(|(name, _)| enum_name.is_none_or(|w| w == *name))
            .filter_map(|(_, cases)| cases.get(case));
        found.find(|fields| !fields.is_empty())
    }

    /// Whether a case of that name is written as its name alone in some enum
    /// the pattern may mean.
    fn plain(&self, enum_name: Option<&Symbol>, case: &Symbol) -> bool {
        self.by_enum
            .iter()
            .filter(|(name, _)| enum_name.is_none_or(|w| w == *name))
            .filter_map(|(_, cases)| cases.get(case))
            .any(Vec::is_empty)
    }
}

fn text(name: &Symbol, span: Span) -> Expr {
    Expr::StrLit(vec![StrPart::Text(name.as_str().to_string())], span)
}

/// The condition that makes `pattern` the arm to take, `None` for `else`.
fn test(scrutinee: &Expr, pattern: &Pattern, enums: &mut Enums) -> Option<Expr> {
    let eq = |lhs: Expr, rhs: Expr, span: Span| Expr::Binary {
        op: BinOp::Eq,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
        span,
    };
    match pattern {
        Pattern::Else(_) => None,
        Pattern::Case {
            enum_name,
            name,
            span,
            ..
        } => {
            let has_payload = enums.carried(enum_name.as_ref(), name).is_some();
            enums
                .info
                .case_tests
                .insert((span.start, span.end), Symbol::intern(name.as_str()));
            let name_of = |s: &Expr| Expr::Member {
                base: Box::new(s.clone()),
                field: Symbol::intern("case"),
                span: *span,
            };
            let by_value = eq(scrutinee.clone(), text(name, *span), *span);
            if !has_payload {
                return Some(by_value);
            }
            let by_case = eq(name_of(scrutinee), text(name, *span), *span);
            // The same name is a plain case of another enum: either holds.
            Some(if enums.plain(enum_name.as_ref(), name) {
                Expr::Binary {
                    op: BinOp::Or,
                    lhs: Box::new(by_value),
                    rhs: Box::new(by_case),
                    span: *span,
                }
            } else {
                by_case
            })
        }
        Pattern::Literal(e) => Some(eq(scrutinee.clone(), e.clone(), e.span())),
    }
}

/// The values a pattern binds, as `name = scrutinee.field` in the order the
/// case declares its fields.
fn bound(scrutinee: &Expr, pattern: &Pattern, enums: &Enums) -> Vec<(Symbol, Expr, Span)> {
    let Pattern::Case {
        enum_name,
        name,
        binds,
        span,
    } = pattern
    else {
        return Vec::new();
    };
    let Some(fields) = enums.carried(enum_name.as_ref(), name) else {
        return Vec::new();
    };
    binds
        .iter()
        .zip(fields)
        .map(|(bind, field)| {
            let read = Expr::Member {
                base: Box::new(scrutinee.clone()),
                field: field.clone(),
                span: *span,
            };
            (bind.clone(), read, *span)
        })
        .collect()
}

/// `match` as an expression: `c1 ? v1 : c2 ? v2 : … : else-or-nothing`.
fn chain_expr(scrutinee: &Expr, arms: Vec<Arm<Expr>>, span: Span, enums: &mut Enums) -> Expr {
    enums.info.matches.insert((span.start, span.end));
    let nothing = Expr::Ident(Symbol::intern("none"), span);
    let mut out = nothing;
    for arm in arms.into_iter().rev() {
        let lets = bound(scrutinee, &arm.pattern, enums);
        let body = if lets.is_empty() {
            arm.body
        } else {
            let mut stmts: Vec<Expr> = lets
                .into_iter()
                .map(|(name, value, at)| Expr::Let {
                    name,
                    ty: None,
                    value: Box::new(value),
                    span: at,
                })
                .collect();
            stmts.push(arm.body);
            Expr::Block(stmts, span)
        };
        out = match test(scrutinee, &arm.pattern, enums) {
            None => body,
            Some(cond) => Expr::Ternary {
                cond: Box::new(cond),
                then: Box::new(body),
                els: Box::new(out),
                span,
            },
        };
    }
    out
}

/// `match` as a view member: `when c1 { … } else when c2 { … } else { … }`.
fn chain_member(
    scrutinee: &Expr,
    arms: Vec<Arm<Vec<Member>>>,
    span: Span,
    enums: &mut Enums,
) -> Member {
    let mut out: Option<Vec<Member>> = None;
    for arm in arms.into_iter().rev() {
        let mut body: Vec<Member> = bound(scrutinee, &arm.pattern, enums)
            .into_iter()
            .map(|(name, init, at)| Member::Let {
                name,
                ty: None,
                init,
                span: at,
            })
            .collect();
        body.extend(arm.body);
        out = Some(match test(scrutinee, &arm.pattern, enums) {
            None => body,
            Some(cond) => vec![Member::When {
                binding: None,
                cond,
                then: body,
                els: out,
                span,
            }],
        });
    }
    // A single member: the chain, or nothing to draw for a `match` with no arm.
    match out {
        Some(mut members) if members.len() == 1 => members.remove(0),
        Some(members) => Member::When {
            binding: None,
            cond: Expr::Ident(Symbol::intern("true"), span),
            then: members,
            els: None,
            span,
        },
        None => Member::When {
            binding: None,
            cond: Expr::Ident(Symbol::intern("false"), span),
            then: Vec::new(),
            els: None,
            span,
        },
    }
}
