//! List methods that take a lambda.
//!
//! A lambda is never a value in native code: its body is compiled in place,
//! inside the loop that walks the list, and its parameter is a reference to
//! the item it stands for. The list is read where it is, through the `filter`s
//! written before the method, and only what the result holds is copied.

use super::{
    ElemKind, Expressions, Failure, HELPER_FILTER, HELPER_SORT_BY, Kind, Scope, ValType, Value,
    runs_action,
};
use crate::Span;
use crate::parser::ast::{Arg, Expr};
use crate::symbol::Symbol;
use std::borrow::Cow;
use std::fmt::Write as _;

/// Keeps the items a predicate holds for: in the list's own storage when the
/// list is a temporary, and copying those alone when it is read in place.
const FILTER: &str = r"#[allow(dead_code)]
fn byld_filter<T: ByldCopy + Clone + 'static>(xs: std::borrow::Cow<'_, [T]>, mut keep: impl FnMut(&T) -> bool) -> std::borrow::Cow<'static, [T]> {
    std::borrow::Cow::Owned(match xs {
        std::borrow::Cow::Borrowed(xs) => xs.iter().filter(|x| keep(x)).map(ByldCopy::byld_copy).collect(),
        std::borrow::Cow::Owned(mut xs) => { xs.retain(|x| keep(x)); xs }
    })
}
";

/// Computes each key once, in order, then sorts by it keeping ties in place.
const SORT_BY: &str = r"#[allow(dead_code)]
fn byld_sort_by<T: ByldCopy + Clone + 'static, K>(xs: std::borrow::Cow<'_, [T]>, mut key: impl FnMut(&T) -> K, mut order: impl FnMut(&K, &K) -> std::cmp::Ordering) -> std::borrow::Cow<'static, [T]> {
    let mut keyed: Vec<(K, T)> = match xs {
        std::borrow::Cow::Borrowed(xs) => xs.iter().map(|x| (key(x), x.byld_copy())).collect(),
        std::borrow::Cow::Owned(xs) => xs.into_iter().map(|x| (key(&x), x)).collect(),
    };
    keyed.sort_by(|a, b| order(&a.0, &b.0));
    std::borrow::Cow::Owned(keyed.into_iter().map(|(_, x)| x).collect())
}
";

/// `base.method(…, lambda)`, a list method given a lambda.
#[derive(Clone, Copy)]
pub(super) struct LambdaCall<'e> {
    base: &'e Expr,
    method: &'e str,
    /// What `reduce` starts from.
    start: Option<&'e Expr>,
    lambda: &'e Arg,
    span: Span,
}

impl<'e> LambdaCall<'e> {
    /// `expr` taken apart, when it is one.
    pub fn of(expr: &'e Expr) -> Option<Self> {
        let Expr::Call { callee, args, span } = expr else {
            return None;
        };
        let Expr::Member { base, field, .. } = callee.as_ref() else {
            return None;
        };
        Self::on(base, field.as_str(), args, *span)
    }

    pub fn on(base: &'e Expr, method: &'e str, args: &'e [Arg], span: Span) -> Option<Self> {
        let (start, lambda) = match (method, args) {
            (
                "map" | "filter" | "find" | "any" | "all" | "count" | "sortBy" | "flatMap"
                | "groupBy",
                [lambda],
            ) => (None, lambda),
            ("reduce", [start, lambda]) => (Some(&start.value), lambda),
            _ => return None,
        };
        matches!(lambda.value, Expr::Lambda { .. }).then_some(Self {
            base,
            method,
            start,
            lambda,
            span,
        })
    }

    /// The parameters of the lambda, and its body.
    fn lambda(self) -> Result<(&'e [Symbol], &'e Expr), Failure> {
        let Expr::Lambda { params, body, .. } = &self.lambda.value else {
            return Err((self.span, "expected a lambda"));
        };
        if self.lambda.name.is_some() || self.lambda.bind {
            return Err((self.span, "unsupported method argument"));
        }
        if runs_action(body) {
            return Err((
                body.span(),
                "the lambda of a list method must give a value, not run an action",
            ));
        }
        Ok((params, body))
    }

    /// The parameter and the body of a lambda that takes the item alone.
    fn of_item(self) -> Result<(&'e Symbol, &'e Expr), Failure> {
        match self.lambda()? {
            ([param], body) => Ok((param, body)),
            _ => Err((self.lambda.value.span(), "expected one lambda parameter")),
        }
    }
}

/// A list a method walks, seen through the `filter`s written right before the
/// method: what they drop is passed over, and what they keep is not copied.
struct Source {
    list: Value,
    elem: ElemKind,
    /// The name the item goes by in every lambda of the chain.
    item: String,
    /// The item as a value.
    place: Value,
    /// Whether the filters keep the item, when there are any.
    kept: String,
}

impl Source {
    /// Writes the references to the items the filters keep, in order.
    fn push_iter(&self, out: &mut String) {
        out.push_str("_xs.iter()");
        if !self.kept.is_empty() {
            let _ = write!(out, ".filter(|&{}| {})", self.item, self.kept);
        }
    }
}

/// The scope of a lambda's body: `scope` with `name` standing for `value`,
/// whatever it stood for outside.
fn within<'s>(scope: &Scope<'s>, name: &'s Symbol, value: Value) -> Scope<'s> {
    let mut inner = scope.child();
    inner.insert(name, value);
    inner
}

/// Whether `expr` writes a list, so an empty one takes the type wanted of it.
fn writes_a_list(expr: &Expr) -> bool {
    match expr {
        Expr::Array(..) => true,
        Expr::Ternary { then, els, .. } => writes_a_list(then) || writes_a_list(els),
        Expr::Block(stmts, _) => stmts.last().is_some_and(writes_a_list),
        _ => false,
    }
}

impl Expressions<'_> {
    /// The functions the compiled list methods call.
    pub fn emit_lambda_helpers(&self, out: &mut String) {
        if self.helpers & HELPER_FILTER != 0 {
            out.push_str(FILTER);
        }
        if self.helpers & HELPER_SORT_BY != 0 {
            out.push_str(SORT_BY);
        }
    }

    /// The value of `call`, whose lambdas are pure: what the interpreter gets
    /// from one pass over the list for each method of a chain.
    pub(super) fn compile_lambda_method(
        &mut self,
        call: LambdaCall<'_>,
        scope: &Scope<'_>,
        expected: Option<ValType>,
    ) -> Result<Value, Failure> {
        match call.method {
            "groupBy" => self.compile_group_by(call, scope, expected),
            "filter" => {
                let source = self.compile_source(Some(call), call.base, scope)?;
                self.mark_traits();
                self.helpers |= HELPER_FILTER;
                let list = self.lent_list(source.list);
                let text = format!("byld_filter({list}, |{}| {})", source.item, source.kept);
                Ok(self.value(Kind::List(source.elem), text))
            }
            "sortBy" => self.compile_sort_by(call, scope),
            "map" | "flatMap" => self.compile_map(call, scope, expected),
            "reduce" => self.compile_reduce(call, scope, expected),
            _ => self.compile_search(call, scope),
        }
    }

    /// How many items `call`, a `filter`, keeps: `xs.filter(…).len`.
    pub(super) fn compile_kept_len(
        &mut self,
        call: LambdaCall<'_>,
        scope: &Scope<'_>,
    ) -> Result<Option<Value>, Failure> {
        if call.method != "filter" {
            return Ok(None);
        }
        let source = self.compile_source(Some(call), call.base, scope)?;
        let mut text = format!("{{ {} ", self.bind_borrowed_list(source.list));
        source.push_iter(&mut text);
        text.push_str(".count() as i64 }");
        Ok(Some(self.value(Kind::Int, text)))
    }

    /// `base` up to the `filter`s it ends in, with `call`, when it is one, as
    /// the last of them.
    fn compile_source<'e>(
        &mut self,
        call: Option<LambdaCall<'e>>,
        base: &'e Expr,
        scope: &Scope<'_>,
    ) -> Result<Source, Failure> {
        let mut filters: Vec<LambdaCall<'e>> = call.into_iter().collect();
        let mut base = base;
        while let Some(call) = LambdaCall::of(base).filter(|call| call.method == "filter") {
            filters.push(call);
            base = call.base;
        }
        let (list, elem) = self.compile_list(base, scope)?;
        let (item, place) = self.lambda_item(elem);
        let mut kept = String::new();
        for call in filters.into_iter().rev() {
            let (param, body) = call.of_item()?;
            let holds = self.compile_predicate(body, &within(scope, param, place))?;
            if !kept.is_empty() {
                kept.push_str(" && ");
            }
            self.push_condition(&mut kept, holds);
        }
        Ok(Source {
            list,
            elem,
            item,
            place,
            kept,
        })
    }

    fn compile_list(
        &mut self,
        base: &Expr,
        scope: &Scope<'_>,
    ) -> Result<(Value, ElemKind), Failure> {
        let list = self.compile_in(base, scope, None)?;
        match list.kind {
            Kind::List(_) if list.optional => {
                Err((base.span(), "cannot call method on an optional list"))
            }
            Kind::List(elem) => Ok((list, elem)),
            _ => Err((base.span(), "a lambda is only supported in a list method")),
        }
    }

    /// What a lambda that answers yes or no gives.
    fn compile_predicate(&mut self, body: &Expr, scope: &Scope<'_>) -> Result<Value, Failure> {
        let holds = self.compile_in(body, scope, None)?;
        if holds.kind == Kind::Bool {
            Ok(holds)
        } else {
            Err((body.span(), "expected a Bool from this lambda"))
        }
    }

    /// Writes whether `holds` is `true`, which nothing is not, as one operand.
    fn push_condition(&self, out: &mut String, holds: Value) {
        let code = self.code(holds);
        let _ = if holds.optional {
            write!(out, "matches!({code}, Some(true))")
        } else {
            write!(out, "({code})")
        };
    }

    /// A fresh name for the item of a lambda, and the item as a value.
    fn lambda_item(&mut self, elem: ElemKind) -> (String, Value) {
        let name = format!("_it{}", self.codes.len());
        let code = format!("(*{name})");
        let kind = self.elem_to_kind(elem);
        let place = if elem.optional {
            self.place_opt(kind, code)
        } else {
            self.place(kind, code)
        };
        (name, place)
    }

    /// `list` as an argument of the generated helpers: a place is lent and a
    /// temporary handed over.
    fn lent_list(&self, list: Value) -> Cow<'_, str> {
        let code = self.code(list);
        if list.place {
            Cow::Owned(format!("std::borrow::Cow::Borrowed(&({code})[..])"))
        } else {
            Cow::Borrowed(code)
        }
    }

    /// `find`, `any` and `all`, which stop at the item that settles the
    /// answer, and `count`, which asks of every one.
    fn compile_search(
        &mut self,
        call: LambdaCall<'_>,
        scope: &Scope<'_>,
    ) -> Result<Value, Failure> {
        let (param, body) = call.of_item()?;
        let source = self.compile_source(None, call.base, scope)?;
        let holds = self.compile_predicate(body, &within(scope, param, source.place))?;
        let elem = source.elem;
        let elem_kind = self.elem_to_kind(elem);
        // `all` holds when no item kept by the filters fails.
        let (start, not, end) = match call.method {
            "find" => match (elem.optional, self.needs_copy(elem_kind)) {
                (true, _) => ("_xs.iter().find(|&", "", ".and_then(ByldCopy::byld_copy)"),
                (false, true) => ("_xs.iter().find(|&", "", ".map(ByldCopy::byld_copy)"),
                (false, false) => ("_xs.iter().find(|&", "", ".copied()"),
            },
            "any" => ("_xs.iter().any(|", "", ""),
            "all" => ("!_xs.iter().any(|", "!", ""),
            _ => ("_xs.iter().filter(|&", "", ".count() as i64"),
        };
        let mut text = format!(
            "{{ {} {start}{}| ",
            self.bind_borrowed_list(source.list),
            source.item
        );
        if !source.kept.is_empty() {
            text.push_str(&source.kept);
            text.push_str(" && ");
        }
        text.push_str(not);
        self.push_condition(&mut text, holds);
        let _ = write!(text, "){end} }}");
        Ok(match call.method {
            "find" => {
                if elem.optional || self.needs_copy(elem_kind) {
                    self.mark_traits();
                }
                self.value_opt(elem_kind, text)
            }
            "any" | "all" => self.value(Kind::Bool, text),
            _ => self.value(Kind::Int, text),
        })
    }

    /// `map`, and `flatMap`, which puts the items of a list the lambda gives
    /// one after another and anything else in as it is.
    fn compile_map(
        &mut self,
        call: LambdaCall<'_>,
        scope: &Scope<'_>,
        expected: Option<ValType>,
    ) -> Result<Value, Failure> {
        let (param, body) = call.of_item()?;
        let flat = call.method == "flatMap";
        // The type wanted of the whole list says what an item is.
        let wanted = match expected.map(|ty| ty.kind) {
            Some(Kind::List(_)) if flat && writes_a_list(body) => expected,
            Some(Kind::List(elem)) => Some(self.elem_to_val(elem)),
            _ => None,
        };
        let source = self.compile_source(None, call.base, scope)?;
        let given = self.compile_in(body, &within(scope, param, source.place), wanted)?;
        let given = self.coerce(given, wanted);
        let item = &source.item;
        let mut text = format!("{{ {} ", self.bind_borrowed_list(source.list));
        if flat && let Kind::List(elem) = given.kind {
            if given.optional {
                return Err((
                    body.span(),
                    "an optional list from this lambda is not supported",
                ));
            }
            let _ = write!(text, "let mut _out = Vec::new(); for {item} in ");
            source.push_iter(&mut text);
            text.push_str(" { _out.extend(");
            if given.place {
                text.push_str(&self.iter_copy_items(elem, given));
            } else {
                let _ = write!(text, "({}).into_owned()", self.code(given));
            }
            let _ = write!(
                text,
                "); }} std::borrow::Cow::<[{}]>::Owned(_out) }}",
                self.rust_elem_type(elem)
            );
            return Ok(self.value(Kind::List(elem), text));
        }
        if given.kind == Kind::None {
            return Err((body.span(), "list of only none needs a type annotation"));
        }
        let elem = self
            .list_elem_from_val(given.kind, given.optional)
            .ok_or((body.span(), "unsupported list element type"))?;
        let _ = write!(
            text,
            "std::borrow::Cow::<[{}]>::Owned(",
            self.rust_elem_type(elem)
        );
        source.push_iter(&mut text);
        let _ = write!(text, ".map(|{item}| ");
        text.push_str(&self.owned(given));
        text.push_str(").collect()) }");
        Ok(self.value(Kind::List(elem), text))
    }

    /// Groups items under their first matching key, retaining the order of
    /// both the keys and the items in each group.
    fn compile_group_by(
        &mut self,
        call: LambdaCall<'_>,
        scope: &Scope<'_>,
        expected: Option<ValType>,
    ) -> Result<Value, Failure> {
        let (param, body) = call.of_item()?;
        let wanted_key = expected.and_then(|ty| match ty.kind {
            Kind::Map(id) => Some(self.collections.map_type(id).key),
            _ => None,
        });
        let source = self.compile_source(None, call.base, scope)?;
        let key = self.compile_in(body, &within(scope, param, source.place), wanted_key)?;
        let key = self.coerce(key, wanted_key);
        let key_ty = ValType {
            kind: key.kind,
            optional: key.optional,
        };
        if wanted_key.is_some_and(|wanted| wanted != key_ty) {
            return Err((body.span(), "groupBy key type does not match"));
        }
        if matches!(
            key.kind,
            Kind::None | Kind::Theme | Kind::Window | Kind::Details(_)
        ) {
            return Err((body.span(), "unsupported groupBy key type"));
        }
        let val_ty = ValType::plain(Kind::List(source.elem));
        let id = self.collections.intern_map(key_ty, val_ty);
        self.mark_traits();
        let key_rust = self.rust_value_type(key_ty.kind, key_ty.optional);
        let elem_rust = self.rust_elem_type(source.elem);
        let val_rust = self.rust_value_type(val_ty.kind, val_ty.optional);
        let mut text = format!(
            "{{ {} let mut _groups: Vec<({key_rust}, Vec<{elem_rust}>)> = Vec::new(); \
             let mut _index = std::collections::HashMap::new(); for {} in ",
            self.bind_borrowed_list(source.list),
            source.item,
        );
        source.push_iter(&mut text);
        let _ = write!(text, " {{ let _key = {}; ", self.owned(key));
        let _ = write!(
            text,
            "if let Some(_i) = ByldMap::<{key_rust}, Vec<{elem_rust}>>::find_in(&_groups, &_index, &_key) {{ \
             _groups[_i].1.push(ByldCopy::byld_copy({})); \
             }} else {{ _index.entry(ByldHash::byld_primary_bucket(&_key)).or_default().push(_groups.len()); \
             _groups.push((_key, vec![ByldCopy::byld_copy({})])); }} }} ",
            source.item, source.item,
        );
        let _ = write!(
            text,
            "ByldMap::<{key_rust}, {val_rust}>::from_pairs(_groups.into_iter().map(|(_k, _v)| \
             (_k, std::borrow::Cow::Owned(_v))).collect()) }}"
        );
        Ok(self.value(Kind::Map(id), text))
    }

    fn compile_sort_by(
        &mut self,
        call: LambdaCall<'_>,
        scope: &Scope<'_>,
    ) -> Result<Value, Failure> {
        let (param, body) = call.of_item()?;
        let (list, elem) = self.compile_list(call.base, scope)?;
        let (item, place) = self.lambda_item(elem);
        let key = self.compile_in(body, &within(scope, param, place), None)?;
        // The interpreter takes nothing to tie with every key, and a case with
        // fields to tie with one without: no order a sort can keep to.
        if key.optional {
            return Err((body.span(), "sortBy needs a key that is never none"));
        }
        let order = match key.kind {
            Kind::Int | Kind::Bool | Kind::Str => "_a.cmp(_b)",
            Kind::Float => "_a.total_cmp(_b)",
            Kind::Enum(id) if self.enums[id].is_plain() => "_a.byld_text().cmp(_b.byld_text())",
            Kind::Enum(id) if self.enums[id].variants.iter().any(|v| v.fields.is_empty()) => {
                return Err((
                    body.span(),
                    "sortBy cannot order an enum with fields in some cases only",
                ));
            }
            // Records and lists all tie, which leaves the list as it was.
            Kind::Enum(_)
            | Kind::Record(_)
            | Kind::List(_)
            | Kind::Map(_)
            | Kind::Set(_)
            | Kind::Theme
            | Kind::Window
            | Kind::Details(_) => {
                return Ok(list);
            }
            Kind::None => return Err((body.span(), "sortBy needs a key that is never none")),
        };
        self.mark_traits();
        self.helpers |= HELPER_SORT_BY;
        let mut text = format!("byld_sort_by({}, |{item}| ", self.lent_list(list));
        text.push_str(&self.owned(key));
        let _ = write!(text, ", |_a, _b| {order})");
        Ok(self.value(Kind::List(elem), text))
    }

    /// `xs.reduce(start, (acc, item) => …)`. What the lambda gives says more
    /// of the accumulator than `start` does, and is itself compiled knowing
    /// it, so the accumulator starts as what `start` is and widens to a
    /// decimal, or to a value that may be nothing, when the lambda gives one.
    fn compile_reduce(
        &mut self,
        call: LambdaCall<'_>,
        scope: &Scope<'_>,
        expected: Option<ValType>,
    ) -> Result<Value, Failure> {
        let ([acc, param], body) = call.lambda()? else {
            return Err((call.lambda.value.span(), "expected two lambda parameters"));
        };
        let Some(start) = call.start else {
            return Err((call.span, "reduce needs a value to start from"));
        };
        let first = self.compile_token(start, scope, expected)?;
        if first.kind == Kind::None {
            return Err((start.span(), "reduce needs a value to start from"));
        }
        let source = self.compile_source(None, call.base, scope)?;
        let mut held = ValType {
            kind: first.kind,
            optional: first.optional,
        };
        let mut decimal = first.decimal;
        let acc_name = format!("_acc{}", self.codes.len());
        let given = loop {
            let place = if held.optional {
                self.place_opt(held.kind, acc_name.as_str())
            } else {
                self.place(held.kind, acc_name.as_str())
            };
            let outer = within(scope, acc, place.with_decimal(decimal));
            let inner = within(&outer, param, source.place);
            let given = self.compile_token(body, &inner, Some(held))?;
            if held.kind == Kind::Int && given.kind == Kind::Float {
                held.kind = Kind::Float;
                continue;
            }
            if !held.optional && (given.optional || given.kind == Kind::None) {
                held.optional = true;
                continue;
            }
            let given = self.coerce(given, Some(held));
            if given.kind != held.kind {
                return Err((
                    body.span(),
                    "the lambda of reduce must give a value of the type it starts from",
                ));
            }
            if decimal && !given.decimal {
                decimal = false;
                continue;
            }
            break given;
        };
        let first = self.coerce(first, Some(held));
        let acc_ty = self.rust_value_type(held.kind, held.optional);
        let mut text = format!("{{ let mut {acc_name}: {acc_ty} = ");
        text.push_str(&self.owned(first));
        let bind = self.bind_borrowed_list(source.list);
        let _ = write!(text, "; {bind} for {} in ", source.item);
        source.push_iter(&mut text);
        let _ = write!(text, " {{ {acc_name} = ");
        text.push_str(&self.owned(given));
        let _ = write!(text, "; }} {acc_name} }}");
        let value = if held.optional {
            self.value_opt(held.kind, text)
        } else {
            self.value(held.kind, text)
        };
        Ok(value.with_decimal(decimal))
    }
}

#[cfg(test)]
mod tests {
    use crate::aot::compile;
    use crate::edition::Edition;
    use crate::interp::theme::Theme;
    use crate::resolve::{PackageProvider, SourceFile, resolve_program_in};

    struct NoPackages;

    impl PackageProvider for NoPackages {
        fn package_files(
            &mut self,
            _dependent: &str,
            _package: &str,
        ) -> Result<Vec<SourceFile>, String> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn group_by_lowers_filtered_items_to_an_ordered_map() {
        let source = r#"
View Main() {
    var xs = [1, 2, 3, 4]
    var groups: Map<Int, List<Int>> = xs.filter(x => x > 1).groupBy(x => x % 2)
    Text("{groups.len}")
    for key, items in groups {
        Text("{key}: {items.len}")
    }
}
"#;
        let program = resolve_program_in(
            vec![SourceFile {
                name: "main.byd".to_owned(),
                source: source.to_owned(),
            }],
            &mut NoPackages,
            Edition::BASELINE,
        );
        let theme = Theme::byard_base();
        let view = match compile(&program, &theme) {
            Ok(view) => view,
            Err(err) => panic!("aot::compile failed: {err}"),
        };
        let code = view.module();
        assert!(code.contains("ByldMap::<i64, Vec<i64>>::find_in"));
        assert!(code.contains("ByldMap::<i64, std::borrow::Cow<'static, [i64]>>::from_pairs"));
        assert!(code.contains("ByldCopy::byld_copy("));
    }
}
