//! Checking calls and preview clauses against the package's controller files.
use super::{
    Checker, CompileError, Expr, Span, StrPart, Symbol, Ty, UnOp, ViewDecl, is_none, plain_ty,
    seen_at, ty_name, typed_units,
};
use crate::parser::ast::{AnswerResult, Arg, Member, PreviewDecl, ResultArm};
use crate::resolve::previews::{answer_name, pattern_name};
use crate::util::closest_match;
use byard_core::bridge::contract::{Answer, Case, Interface, Method, Shape, Type};

pub(super) enum Scope<'a> {
    Package(Option<&'a crate::resolve::Controllers>),
    Legacy,
}

pub(super) struct Reply<'a> {
    error: bool,
    scope: usize,
    cases: &'a [Case],
    failed: bool,
}

fn cases<'a>(api: &'a Interface, m: &Method) -> &'a [Case] {
    if let Some(Type::Named(i)) = m.err
        && let Shape::Error(cases) = &api.types[i].1
    {
        cases
    } else {
        &[]
    }
}

fn value_type(api: &Interface, t: &Type) -> Ty {
    fn expand(api: &Interface, t: &Type, path: &mut Vec<usize>, budget: &mut usize) -> Ty {
        if *budget == 0 || path.len() > 64 {
            return Ty::Unknown;
        }
        *budget -= 1;
        match t {
            Type::Any | Type::Nothing => Ty::Unknown,
            Type::Int(_) => Ty::Int,
            Type::Float => Ty::Float,
            Type::Bool => Ty::Bool,
            Type::Str => Ty::Str,
            Type::Duration => Ty::Duration,
            Type::List(v) => Ty::List(Box::new(expand(api, v, path, budget))),
            Type::Set(v) => Ty::Set(Box::new(expand(api, v, path, budget))),
            Type::Optional(v) => Ty::Optional(Box::new(expand(api, v, path, budget))),
            Type::Map(k, v) => Ty::Map(
                Box::new(expand(api, k, path, budget)),
                Box::new(expand(api, v, path, budget)),
            ),
            Type::Named(i) => {
                if path.contains(i) {
                    return Ty::Unknown;
                }
                path.push(*i);
                let result = match &api.types[*i].1 {
                    Shape::Record(fields) => Ty::Shape(
                        fields
                            .iter()
                            .map(|f| (Symbol::intern(&f.name), expand(api, &f.ty, path, budget)))
                            .collect(),
                    ),
                    Shape::Enum(_) => Ty::Named(Symbol::intern(&api.types[*i].0)),
                    Shape::Error(_) => Ty::Unknown,
                };
                path.pop();
                result
            }
        }
    }
    expand(api, t, &mut Vec::new(), &mut 4096)
}

fn error_type(api: &Interface, m: &Method, span: Span) -> Ty {
    if m.err == Some(Type::Str) && !typed_units(span) {
        return Ty::Str;
    }
    let mut fields = vec![
        (Symbol::intern("kind"), Ty::Str),
        (Symbol::intern("message"), Ty::Str),
    ];
    for field in cases(api, m).iter().flat_map(|case| &case.fields) {
        if fields.iter().any(|(name, _)| name.as_str() == field.name) {
            continue;
        }
        let ty = match value_type(api, &field.ty) {
            ty @ Ty::Optional(_) => ty,
            ty => Ty::Optional(Box::new(ty)),
        };
        fields.push((Symbol::intern(&field.name), ty));
    }
    // Boundary failures such as bad_argument may carry a field path.
    if !fields.iter().any(|(name, _)| name.as_str() == "path") {
        fields.push((Symbol::intern("path"), Ty::Optional(Box::new(Ty::Str))));
    }
    Ty::Shape(fields)
}

fn report(errors: &mut Vec<CompileError>, diagnostic: CompileError) {
    errors.push(if typed_units(diagnostic.span()) {
        diagnostic
    } else {
        CompileError::ControllerWarning {
            diagnostic: Box::new(diagnostic),
        }
    });
}

fn lookup<'a>(
    errors: &mut Vec<CompileError>,
    api: &'a Interface,
    name: &str,
    span: Span,
    count: usize,
) -> Option<&'a Method> {
    let Some(method) = api.method(name) else {
        let hint =
            closest_match(name, api.methods.iter().map(|m| m.name.as_ref())).map(str::to_string);
        report(
            errors,
            CompileError::UnknownControllerMethod {
                span,
                controller: api.name.to_string(),
                name: name.into(),
                hint,
            },
        );
        return None;
    };
    let most = method.params.len();
    let least = most
        - usize::from(
            method
                .params
                .last()
                .is_some_and(|p| matches!(p.ty, Type::Optional(_))),
        );
    if !(least..=most).contains(&count) {
        report(
            errors,
            CompileError::ArityMismatch {
                span,
                name: name.into(),
                expected: count.clamp(least, most),
                found: count,
            },
        );
    }
    Some(method)
}

fn in_range(api: &Interface, t: &Type, e: &Expr) -> bool {
    match (t, e) {
        (Type::Optional(inner), _) => in_range(api, inner, e),
        (Type::Int(r), Expr::IntLit(n, _)) => (r.min..=r.max).contains(n),
        (
            Type::Int(r),
            Expr::Unary {
                op: UnOp::Neg, rhs, ..
            },
        ) => {
            !matches!(rhs.as_ref(),Expr::IntLit(n,_) if !n.checked_neg().is_some_and(|v|(r.min..=r.max).contains(&v)))
        }
        (Type::List(t), Expr::Array(items, _)) => items.iter().all(|e| in_range(api, t, e)),
        (Type::Named(index), Expr::Record { fields, .. }) => {
            let Shape::Record(declared) = &api.types[*index].1 else {
                return true;
            };
            fields.iter().all(|(name, value)| {
                declared
                    .iter()
                    .find(|f| f.name == name.as_str())
                    .is_none_or(|f| in_range(api, &f.ty, value))
            })
        }
        _ => true,
    }
}

impl<'a> Checker<'a> {
    pub(super) fn interface(&self, name: &Symbol) -> Option<&'a Interface> {
        let Scope::Package(table) = self.contracts else {
            return None;
        };
        if self.type_names.contains(name) {
            return None;
        }
        table
            .and_then(|table| table.get(name.as_str()))
            .or_else(|| {
                byard_core::cap::interfaces()
                    .iter()
                    .find(|api| api.name == name.as_str())
            })
    }

    pub(super) fn armed_method(&self, call: &Expr) -> Option<(&'a Interface, &'a Method)> {
        let Expr::Call { callee, .. } = call else {
            return None;
        };
        let Expr::Member { base, field, .. } = callee.as_ref() else {
            return None;
        };
        let Expr::Ident(receiver, _) = base.as_ref() else {
            return None;
        };
        let Ty::Named(name) = self.env.get(receiver)? else {
            return None;
        };
        let api = self.interface(name)?;
        Some((api, api.method(field.as_str())?))
    }

    pub(super) fn contract_call(
        &mut self,
        api: &Interface,
        name: &Symbol,
        span: Span,
        args: &[Arg],
    ) {
        let method = if byard_core::cap::is_reserved(&api.name) {
            let Some(m) = api.method(name.as_str()) else {
                self.check_method(&Ty::Named(Symbol::intern(&api.name)), name, span, args);
                return;
            };
            let count = args.len();
            if let Some(arity) = byard_core::cap::methods_of(&api.name)
                .iter()
                .find(|a| a.name == m.name)
                && !(arity.least..=arity.most).contains(&count)
            {
                self.errors.push(CompileError::ArityMismatch {
                    span,
                    name: m.name.to_string(),
                    expected: count.clamp(arity.least, arity.most),
                    found: count,
                });
            }
            Some(m)
        } else {
            lookup(self.errors, api, name.as_str(), span, args.len())
        };
        for (i, arg) in args.iter().enumerate() {
            let param = method.and_then(|m| m.params.get(i));
            if is_none(&arg.value)
                && param.is_some_and(|p| matches!(p.ty, Type::Optional(_) | Type::Any))
            {
                continue;
            }
            let found = match param {
                Some(p) if matches!(p.ty, Type::Optional(_) | Type::List(_) | Type::Named(_)) => {
                    self.value_passed_on(&arg.value, Some(&value_type(api, &p.ty)))
                }
                _ => self.value(&arg.value),
            };
            if let Some(p) = param {
                self.argument(api, name, &p.name, &p.ty, &arg.value, &found);
            }
        }
    }

    fn argument(
        &mut self,
        api: &Interface,
        name: &Symbol,
        path: &str,
        t: &Type,
        e: &Expr,
        found: &Ty,
    ) {
        if let Type::Optional(inner) = t
            && !matches!(found, Ty::Optional(_))
            && !is_none(e)
        {
            self.argument(api, name, path, inner, e, found);
            return;
        }
        if let (Type::List(item), Ty::List(held)) = (t, found) {
            if let Expr::Array(items, _) = e {
                for (at, element) in items.iter().enumerate() {
                    let actual = self.silent_type(element);
                    self.argument(api, name, &format!("{path}[{at}]"), item, element, &actual);
                }
            } else {
                self.argument(api, name, path, item, e, held);
            }
            return;
        }
        if let Type::Named(i) = t
            && let Shape::Record(fields) = &api.types[*i].1
            && matches!(found, Ty::Shape(_) | Ty::Named(_))
        {
            for f in fields {
                let key = Symbol::intern(&f.name);
                let actual = match found {
                    Ty::Shape(shape) => shape
                        .iter()
                        .find(|(n, _)| n == &key)
                        .map(|(_, t)| std::borrow::Cow::Borrowed(t)),
                    Ty::Named(n) => self
                        .records
                        .get(n)
                        .and_then(|record| record.iter().find(|(n, _)| n == &key))
                        .map(|(_, t)| std::borrow::Cow::Owned(plain_ty(t))),
                    _ => None,
                };
                let field = if let Expr::Record { fields, .. } = e {
                    fields.iter().find(|(n, _)| n == &key).map_or(e, |(_, v)| v)
                } else {
                    e
                };
                let path = format!("{path}.{}", f.name);
                if let Some(ty) = actual {
                    self.argument(api, name, &path, &f.ty, field, &ty);
                } else if !matches!(f.ty, Type::Optional(_)) {
                    report(
                        self.errors,
                        CompileError::ArgumentTypeMismatch {
                            span: e.span(),
                            callee: format!("{}.{name}", api.name),
                            name: path,
                            expected: api.text(&f.ty),
                            found: "missing".into(),
                        },
                    );
                }
            }
            return;
        }
        let expected = seen_at(value_type(api, t), e.span());
        let range = in_range(api, t, e);
        if !range
            || !self.assignable_ty(&expected, found, e.span())
            || matches!(found, Ty::Angle)
            || matches!(e, Expr::Tuple(..))
            || (is_none(e) && !matches!(t, Type::Optional(_) | Type::Any))
        {
            report(
                self.errors,
                CompileError::ArgumentTypeMismatch {
                    span: e.span(),
                    callee: format!("{}.{name}", api.name),
                    name: path.into(),
                    expected: match t {
                        Type::Int(r) if !range => format!("Int in {}..={}", r.min, r.max),
                        _ => api.text(t),
                    },
                    found: if matches!(e, Expr::Tuple(..)) {
                        "a tuple (use a record)".into()
                    } else if range {
                        ty_name(found)
                    } else {
                        "an integer outside the permitted range".into()
                    },
                },
            );
        }
    }

    pub(super) fn check_arms(
        &mut self,
        api: &'a Interface,
        m: &'a Method,
        arms: [&Option<ResultArm>; 4],
        span: Span,
    ) {
        let answer = match &m.answer {
            Answer::Once(t) => {
                if arms[0].is_some() || arms[1].is_some() {
                    report(
                        self.errors,
                        CompileError::NotAStream {
                            span,
                            method: m.name.to_string(),
                        },
                    );
                }
                t
            }
            Answer::Each(t) => {
                if arms[2].is_some() {
                    report(
                        self.errors,
                        CompileError::StreamNeedsEach {
                            span,
                            method: m.name.to_string(),
                        },
                    );
                }
                t
            }
        };
        if !matches!(answer, Type::Any) && api.name != "Http" {
            self.typed_replies.insert(span.start);
        }
        for (i, arm) in arms.into_iter().enumerate() {
            let Some(arm) = arm else {
                continue;
            };
            let mark = self.undo.len();
            let ty = match i {
                3 => error_type(api, m, span),
                1 => Ty::Unknown,
                _ => value_type(api, answer),
            };
            let start = self.errors.len();
            self.bind(Symbol::intern(arm.binding.as_str()), seen_at(ty, span));
            self.replies.push(Reply {
                error: i == 3,
                scope: mark,
                cases: cases(api, m),
                failed: m.err == Some(Type::Str),
            });
            self.value(&arm.action);
            self.replies.pop();
            self.leave(mark);
            if !typed_units(span) && self.errors[start..].iter().any(|d| !d.is_warning()) {
                // Keep errors the same action already had with an unknown binding.
                // Only a failing legacy arm needs this second pass. The tables
                // used by lowering come exclusively from the first pass.
                let typed = self.errors.split_off(start);
                let saved = (
                    self.map_loops.len(),
                    self.decimal.len(),
                    self.whole.len(),
                    self.exhaustive_matches.len(),
                    self.shown.len(),
                    self.nothings.len(),
                );
                let scope = std::mem::replace(&mut self.contracts, Scope::Legacy);
                self.check_shadowed(&arm.action, &[&arm.binding]);
                self.contracts = scope;
                self.map_loops.truncate(saved.0);
                self.decimal.truncate(saved.1);
                self.whole.truncate(saved.2);
                self.exhaustive_matches.truncate(saved.3);
                self.shown.truncate(saved.4);
                self.nothings.truncate(saved.5);
                let before = self.errors.split_off(start);
                for diagnostic in typed {
                    if diagnostic.is_warning()
                        || before.iter().any(|old| {
                            old.span() == diagnostic.span() && old.kind() == diagnostic.kind()
                        })
                    {
                        self.errors.push(diagnostic);
                    } else {
                        report(self.errors, diagnostic);
                    }
                }
            }
        }
    }

    pub(super) fn reads_reply(&self, mut value: &Expr) -> bool {
        while let Expr::Member { base, .. }
        | Expr::OptionalMember { base, .. }
        | Expr::Index { base, .. } = value
        {
            value = base;
        }
        let Expr::Ident(name, _) = value else {
            return false;
        };
        self.replies.iter().rev().any(|reply| {
            &self.undo[reply.scope].0 == name
                && !self.undo[reply.scope + 1..]
                    .iter()
                    .any(|(n, _, _)| n == name)
        })
    }

    pub(super) fn error_kind(&mut self, lhs: &Expr, rhs: &Expr) {
        let Expr::Member { base, field, .. } = lhs else {
            return;
        };
        let Expr::Ident(name, _) = base.as_ref() else {
            return;
        };
        let Some(reply) = self
            .replies
            .iter()
            .rev()
            .find(|r| r.error && &self.undo[r.scope].0 == name)
        else {
            return;
        };
        if field.as_str() != "kind"
            || self.undo[reply.scope + 1..]
                .iter()
                .any(|(n, _, _)| n == name)
            || !matches!(self.env.get(name), Some(Ty::Shape(_)))
        {
            return;
        }
        let Expr::StrLit(parts, span) = rhs else {
            return;
        };
        let [StrPart::Text(kind)] = parts.as_slice() else {
            return;
        };
        let boundary = matches!(
            kind.as_str(),
            "unregistered"
                | "not_a_stream"
                | "not_a_future"
                | "shape"
                | "unknown_method"
                | "bad_argument"
                | "bad_reply"
                | "too_large"
                | "busy"
                | "panicked"
                | "timed_out"
                | "disconnected"
                | "incompatible"
        );
        if !(boundary
            || kind.as_str() == "failed" && reply.failed
            || reply.cases.iter().any(|c| c.name == kind.as_str()))
        {
            self.errors.push(CompileError::UnknownErrorKind {
                span: *span,
                name: kind.as_str().into(),
            });
        }
    }

    // Descriptor records are structural. A producer may supply extra fields
    // and leave out any optional field, regardless of declaration order.
    fn answer_fits(&self, expected: &Ty, found: &Ty, span: Span) -> bool {
        match (expected, found) {
            (Ty::Shape(fields), Ty::Shape(values)) => fields.iter().all(|(field, ty)| match values
                .iter()
                .find(|(name, _)| name == field)
            {
                Some((_, actual)) => self.answer_fits(ty, actual, span),
                None => matches!(ty, Ty::Optional(_)),
            }),
            (Ty::List(e), Ty::List(f))
            | (Ty::Set(e), Ty::Set(f))
            | (Ty::Optional(e), Ty::Optional(f)) => self.answer_fits(e, f, span),
            (Ty::Optional(e), f) => self.answer_fits(e, f, span),
            _ => self.assignable_ty(expected, found, span),
        }
    }

    pub(super) fn check_answers(&mut self, view: &ViewDecl, preview: &PreviewDecl) {
        let lookup_value = |key: &Symbol| {
            view.body.iter().find_map(|member| match member {
                Member::Let { name, init, .. } if name == key => Some(init),
                _ => None,
            })
        };
        for (i, a) in preview.answers.iter().enumerate() {
            let Some(api) = self.interface(&a.controller) else {
                continue;
            };
            if byard_core::cap::is_reserved(&api.name) && api.method(a.method.as_str()).is_none() {
                continue;
            }
            let Some(m) = lookup(
                self.errors,
                api,
                a.method.as_str(),
                a.target_span,
                a.patterns.len(),
            ) else {
                continue;
            };
            for (j, p) in m.params.iter().enumerate() {
                let key = pattern_name(i, j);
                if let Some(e) = lookup_value(&key)
                    && let Some(ty) = self.env.remove(&key)
                {
                    self.argument(api, &a.method, &p.name, &p.ty, e, &ty);
                }
            }
            let key = answer_name(i);
            let Some(e) = lookup_value(&key) else {
                continue;
            };
            let Some(found) = self.env.get(&key) else {
                continue;
            };
            let span = e.span();
            let expected = match (&m.answer, &a.result) {
                (_, AnswerResult::Err(_)) => error_type(api, m, span),
                (Answer::Once(t), AnswerResult::Ok(_)) => value_type(api, t),
                (Answer::Each(t), AnswerResult::Items { .. }) => {
                    Ty::List(Box::new(value_type(api, t)))
                }
                (Answer::Each(_), _) => {
                    report(
                        self.errors,
                        CompileError::StreamNeedsEach {
                            span,
                            method: m.name.to_string(),
                        },
                    );
                    continue;
                }
                _ => {
                    report(
                        self.errors,
                        CompileError::NotAStream {
                            span,
                            method: m.name.to_string(),
                        },
                    );
                    continue;
                }
            };
            let range = match (&m.answer, &a.result) {
                (Answer::Once(t), AnswerResult::Ok(_)) => in_range(api, t, e),
                (Answer::Each(t), AnswerResult::Items { .. }) => {
                    !matches!(e,Expr::Array(items,_) if items.iter().any(|item| !in_range(api, t,item)))
                }
                _ => true,
            };
            if !range
                || (is_none(e) && !matches!(expected, Ty::Optional(_) | Ty::Unknown))
                || !self.answer_fits(&expected, found, span)
            {
                report(
                    self.errors,
                    CompileError::TypeMismatch {
                        span,
                        op: "answer".into(),
                        lhs_ty: ty_name(&expected),
                        rhs_ty: ty_name(found),
                    },
                );
            }
        }
    }
}
