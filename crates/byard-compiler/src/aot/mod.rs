//! Strict lowering from checked Byld to a standalone native view.
//! All names in generated Rust come from numeric slots, never user identifiers.

mod action;
mod expr;
mod layout;
mod rust;

use crate::Span;
use crate::infer::member_span;
use crate::parser::ast::{ElementNode, Expr, Member, StrPart, Type, ViewDecl};
use crate::resolve::{ResolvedProgram, line_col};
use crate::symbol::Symbol;
use expr::{Expressions, Kind, Lists, Scope, Value};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

type Failure = (Span, &'static str);

#[derive(Default, Clone)]
struct Bindings<'a> {
    values: Scope<'a>,
    writable: HashSet<Symbol>,
    lists: Lists<'a>,
    list_literals: HashMap<usize, &'a [Expr]>,
    callbacks: HashMap<Symbol, &'a Expr>,
}

enum FieldInit {
    Code(String),
    Value(usize),
}

#[derive(Default)]
struct Model {
    integers: Vec<usize>,
    fields: Vec<(String, String, FieldInit)>,
    actions: Vec<String>,
    statics: Vec<String>,
    methods: String,
    visit: String,
    layout: Option<(f32, f32)>,
    sites: Vec<(&'static str, Span)>,
}

struct Lower<'a> {
    program: &'a ResolvedProgram,
    expressions: Expressions<'a>,
    model: Model,
    stack: Vec<Symbol>,
    dynamic: usize,
    row: Option<(usize, String)>,
    site: usize,
}

/// Emit a standalone model and visitor with no platform dependency.
pub fn emit_rust(program: &ResolvedProgram) -> Result<String, String> {
    Ok(compile(program)?.module())
}

/// Emit a native entry point linked against the platform host.
pub fn emit_window(program: &ResolvedProgram) -> Result<String, String> {
    Ok(compile(program)?.window())
}

/// A checked native view shared by the emitter and the debug map writer.
pub struct CompiledView<'a>(Lower<'a>);

/// Resolve the native slots and actions once for all requested outputs.
pub fn compile(program: &ResolvedProgram) -> Result<CompiledView<'_>, String> {
    lower(program).map(CompiledView)
}

impl CompiledView<'_> {
    /// Generate the platform-independent Rust model.
    #[must_use]
    pub fn module(&self) -> String {
        rust::emit(&self.0, false)
    }
    /// Generate a complete Rust entry point for the platform host.
    #[must_use]
    pub fn window(&self) -> String {
        rust::emit(&self.0, true)
    }
    /// Build a tab-delimited index of program byte ranges and source locations.
    #[must_use]
    pub fn source_map(&self) -> String {
        let lower = &self.0;
        let program = lower.program;
        let mut result = format!("byard-aot\t{}\t{}\n", rust::SCHEMA, lower.edition());
        for package in &program.packages {
            let _ = writeln!(result, "package\t{package:?}");
        }
        for &(kind, span) in &lower.model.sites {
            if let Some((file, local)) = program.source_map.locate(span) {
                let (line, col) = line_col(&file.source, local.start as usize);
                let _ = writeln!(
                    result,
                    "{kind}\t{}\t{}\t{:?}\t{line}\t{col}",
                    span.start, span.end, file.file
                );
            }
        }
        result
    }
}

fn lower(program: &ResolvedProgram) -> Result<Lower<'_>, String> {
    if let Some(error) = program.errors.iter().find(|e| !e.is_warning()) {
        return Err(program.source_map.render_line(error));
    }
    let root = program
        .views
        .first()
        .ok_or("project: error[aot]: missing entry view")?;
    let mut lower = Lower {
        program,
        expressions: Expressions::new(root),
        model: Model::default(),
        stack: Vec::new(),
        dynamic: 0,
        row: None,
        site: 0,
    };
    lower
        .component(root, None, &Bindings::default())
        .and_then(|()| lower.expressions.finish_checks())
        .map_err(|(span, reason)| {
            let location = program.source_map.locate(span).map_or_else(
                || "project".to_owned(),
                |(file, local)| {
                    let (line, column) = line_col(&file.source, local.start as usize);
                    format!("{}:{line}:{column}", file.file)
                },
            );
            format!("{location}: error[aot]: {reason}")
        })?;
    Ok(lower)
}

impl<'a> Lower<'a> {
    fn edition(&self) -> &'static str {
        let root = &self.program.views[0];
        root.editions.at(root.span).as_str()
    }

    fn component(
        &mut self,
        view: &'a ViewDecl,
        call: Option<&'a ElementNode>,
        parent: &Bindings<'a>,
    ) -> Result<(), Failure> {
        if self.stack.len() >= 64 || self.stack.contains(&view.name) {
            return Err((view.span, "recursive or excessively nested view"));
        }
        self.stack.push(view.name.clone());
        self.model.sites.push(("view", view.span));
        let mut env = Bindings::default();
        let args = call.map_or(&[][..], |el| el.content.as_slice());
        if args.len() > view.params.len() {
            return Err((view.span, "too many component arguments"));
        }
        for (i, param) in view.params.iter().enumerate() {
            let arg = args
                .iter()
                .find(|a| a.name.as_ref() == Some(&param.name))
                .or_else(|| args.get(i).filter(|a| a.name.is_none()));
            let expected = param
                .ty
                .as_ref()
                .map(|ty| self.expressions.kind_from_type(ty))
                .transpose()?;
            let value = if let Some(arg) = arg {
                if param.bind {
                    let Expr::Ident(name, _) = &arg.value else {
                        return Err((param.span, "expected a state binding"));
                    };
                    if !arg.bind || !parent.writable.contains(name) {
                        return Err((param.span, "expected a writable binding"));
                    }
                    env.writable.insert(param.name.clone());
                }
                self.expressions
                    .compile_in(&arg.value, &parent.values, &parent.lists, expected)?
            } else if let Some(default) = &param.default {
                self.expressions
                    .compile_in(default, &env.values, &env.lists, expected)?
            } else {
                return Err((param.span, "missing component argument"));
            };
            if param.optional {
                return Err((
                    param.span,
                    "optional parameters need an optional native value",
                ));
            }
            self.expressions.check_type(value.kind, param.ty.as_ref())?;
            env.values.insert(Cow::Borrowed(&param.name), value);
        }
        for member in &view.body {
            match member {
                Member::Var { name, init, ty, .. } => {
                    self.state(name, init, ty.as_ref(), &mut env)?;
                }
                Member::Let {
                    name,
                    init:
                        Expr::Lambda {
                            params,
                            body,
                            slot: None,
                            ..
                        },
                    ..
                } if params.is_empty() => {
                    env.callbacks.insert(name.clone(), body);
                }
                Member::Let { name, init, ty, .. } => {
                    let expected = ty
                        .as_ref()
                        .map(|t| self.expressions.kind_from_type(t))
                        .transpose()?;
                    let mut value =
                        self.expressions
                            .compile_in(init, &env.values, &env.lists, expected)?;
                    self.expressions.check_type(value.kind, ty.as_ref())?;
                    if self.row.is_none() {
                        let id = self.model.methods.len();
                        let ty = self.expressions.rust_type(value.kind);
                        let _ = writeln!(
                            self.model.methods,
                            "#[allow(dead_code)] fn computed_{id}(&self) -> {ty} {{ {} }}",
                            self.expressions.owned(value)
                        );
                        value = self
                            .expressions
                            .value(value.kind, format!("self.computed_{id}()"));
                    }
                    env.values.insert(Cow::Borrowed(name), value);
                }
                _ => self.member(member, &env, self.stack.len() == 1)?,
            }
        }
        self.stack.pop();
        Ok(())
    }

    fn state(
        &mut self,
        name: &'a Symbol,
        init: &'a Expr,
        ty: Option<&Type>,
        env: &mut Bindings<'a>,
    ) -> Result<(), Failure> {
        if self.dynamic != 0 {
            return Err((init.span(), "stateful components need a stable mount site"));
        }
        self.model.sites.push(("state", init.span()));
        let id = self.model.fields.len();
        if let Expr::Array(items, _) = init {
            let elem_kind = if let Some(ty) = ty {
                self.expressions.list_elem_from_type(ty)?
            } else {
                match items.first() {
                    Some(first_expr @ Expr::Record { .. }) => {
                        self.expressions.compile(first_expr, &Scope::new())?.kind
                    }
                    Some(Expr::StrLit(..)) => Kind::Str,
                    Some(other) => {
                        return Err((other.span(), "expected a list of strings or records"));
                    }
                    None => return Err((init.span(), "empty list needs a type annotation")),
                }
            };
            let (field_ty, field_init) = if elem_kind == Kind::Str {
                let list_name = self.literal_list(items)?;
                (
                    "std::borrow::Cow<'static, [Str]>".to_owned(),
                    format!("std::borrow::Cow::Borrowed(&{list_name})"),
                )
            } else {
                let rec_ty = self.expressions.rust_type(elem_kind);
                let init_code = self.record_list(items, elem_kind)?;
                (format!("std::borrow::Cow<'static, [{rec_ty}]>"), init_code)
            };
            self.model
                .fields
                .push((format!("list_{id}"), field_ty, FieldInit::Code(field_init)));
            env.lists.insert(name, (id, elem_kind));
            env.list_literals.insert(id, items.as_slice());
            let len_val = self
                .expressions
                .value(Kind::Int, format!("(self.list_{id}.len() as i64)"));
            env.values.insert(
                Cow::Owned(Symbol::intern(&format!("{}.len", name.as_str()))),
                len_val,
            );
            return Ok(());
        }
        let expected = ty.map(|t| self.expressions.kind_from_type(t)).transpose()?;
        let value = self
            .expressions
            .compile_in(init, &Scope::new(), &Lists::new(), expected)?;
        self.expressions.check_type(value.kind, ty)?;
        let place = if value.kind == Kind::Int {
            let slot = self.model.integers.len();
            self.model.integers.push(value.code);
            format!("self.state[{slot}]")
        } else {
            debug_assert!(!value.place);
            self.model.fields.push((
                format!("slot_{id}"),
                self.expressions.rust_type(value.kind),
                FieldInit::Value(value.code),
            ));
            format!("self.slot_{id}")
        };
        env.writable.insert(name.clone());
        let slot_val = self.expressions.place(value.kind, place);
        env.values.insert(Cow::Borrowed(name), slot_val);
        Ok(())
    }

    fn member(
        &mut self,
        member: &'a Member,
        env: &Bindings<'a>,
        root: bool,
    ) -> Result<(), Failure> {
        if self.model.sites.len() > 65536 || self.model.visit.len() > 8 * 1024 * 1024 {
            return Err((member_span(member), "compiled view exceeds expansion limit"));
        }
        self.model.sites.push(("node", member_span(member)));
        match member {
            Member::Element(el) if el.name.as_str() == "Row" => {
                self.horizontal(el, env)?;
            }
            Member::Element(el) if el.name.as_str() == "Column" => {
                if !el.content.is_empty()
                    || el.action.is_some()
                    || el.anchor_name.is_some()
                    || el.children.is_empty()
                {
                    return Err((el.span, "expected a nonempty Column"));
                }
                if !el.attrs.is_empty() {
                    if !root || self.model.layout.is_some() || self.site != 0 {
                        return Err((el.span, "only the root Column may set layout"));
                    }
                    self.model.layout = Some(layout::column(el)?);
                }
                for child in &el.children {
                    self.member(child, env, false)?;
                }
            }
            Member::Element(el) if matches!(el.name.as_str(), "Text" | "Button") => {
                self.label(el, env, (0, 1, 0.0))?;
            }
            Member::Element(el)
                if el.attrs.is_empty()
                    && el.children.is_empty()
                    && el.anchor_name.is_none()
                    && el.action.is_none() =>
            {
                let view = self
                    .program
                    .views
                    .iter()
                    .find(|v| v.name == el.name)
                    .ok_or((el.span, "unsupported native element"))?;
                self.component(view, Some(el), env)?;
            }
            Member::When {
                binding: None,
                cond,
                then,
                els,
                ..
            } => {
                let test = self
                    .expressions
                    .compile_in(cond, &env.values, &env.lists, None)?;
                if test.kind != Kind::Bool {
                    return Err((cond.span(), "expected a Boolean condition"));
                }
                let _ = writeln!(self.model.visit, "if {} {{", self.expressions.code(test));
                self.dynamic += 1;
                for child in then {
                    self.member(child, env, false)?;
                }
                if let Some(other) = els {
                    self.model.visit.push_str("} else {\n");
                    for child in other {
                        self.member(child, env, false)?;
                    }
                }
                self.dynamic -= 1;
                self.model.visit.push_str("}\n");
            }
            Member::For {
                var,
                index,
                iter,
                key: Some(key_expr),
                body,
                ..
            } if self.row.is_none() => {
                let (source, elem_kind, literal_items) = match iter {
                    Expr::Array(items, _) => match items.first() {
                        Some(first_expr @ Expr::Record { .. }) => {
                            let first = self.expressions.compile(first_expr, &Scope::new())?;
                            let Kind::Record(rec_id) = first.kind else {
                                return Err((iter.span(), "expected a string or record list"));
                            };
                            let init_code = self.record_list(items, Kind::Record(rec_id))?;
                            (
                                format!("{init_code}.iter()"),
                                Kind::Record(rec_id),
                                Some(items.as_slice()),
                            )
                        }
                        _ => (
                            format!("{}.iter()", self.literal_list(items)?),
                            Kind::Str,
                            None,
                        ),
                    },
                    Expr::Ident(name, _) if env.lists.contains_key(name) => {
                        let (id, kind) = env.lists[name];
                        let lits = env.list_literals.get(&id).copied();
                        (format!("self.list_{id}.iter()"), kind, lits)
                    }
                    _ => return Err((iter.span(), "expected a string or record list")),
                };
                let (loop_var, row_key) = match (elem_kind, key_expr) {
                    (Kind::Str, Expr::Ident(key, _)) if key == var => {
                        ("key", "Key::Str(key)".to_owned())
                    }
                    (Kind::Record(rec_id), _) => {
                        let path = field_path(key_expr, var)
                            .ok_or((key_expr.span(), "expected a key field on the loop item"))?;
                        let mut cur = Kind::Record(rec_id);
                        let mut access = String::from("(*_item)");
                        for segment in &path {
                            let Kind::Record(cur_id) = cur else {
                                return Err((
                                    key_expr.span(),
                                    "expected a key field on the loop item",
                                ));
                            };
                            let (idx, next) = self
                                .expressions
                                .record_field(cur_id, segment)
                                .ok_or((key_expr.span(), "unknown record field"))?;
                            let _ = write!(access, ".f{idx}");
                            cur = next;
                        }
                        let row_key = match cur {
                            Kind::Str => format!("Key::Str(&({access}))"),
                            Kind::Int => format!("Key::Int({access})"),
                            _ => {
                                return Err((
                                    key_expr.span(),
                                    "loop key must be a Str or Int field",
                                ));
                            }
                        };
                        if let Some(items) = literal_items {
                            check_record_literal_keys(items, &path, cur)?;
                        }
                        ("_item", row_key)
                    }
                    _ => {
                        return Err((
                            key_expr.span(),
                            "expected a native element, when or for item in list key item",
                        ));
                    }
                };
                let mut nested = env.clone();
                let item_place = self.expressions.place(elem_kind, format!("*{loop_var}"));
                nested.values.insert(Cow::Borrowed(var), item_place);
                let pattern = if let Some(index) = index {
                    let idx_val = self.expressions.value(Kind::Int, "(_index as i64)");
                    nested.values.insert(Cow::Borrowed(index), idx_val);
                    format!("(_index,{loop_var}) in {source}.enumerate()")
                } else {
                    format!("{loop_var} in {source}")
                };
                let _ = writeln!(self.model.visit, "for {pattern} {{");
                self.row = Some((self.site, row_key));
                self.dynamic += 1;
                for child in body {
                    self.member(child, &nested, false)?;
                }
                self.dynamic -= 1;
                self.row = None;
                self.model.visit.push_str("}\n");
            }
            _ => {
                return Err((
                    member_span(member),
                    "expected a native element, when or for item in [strings] key item",
                ));
            }
        }
        Ok(())
    }

    fn horizontal(&mut self, el: &'a ElementNode, env: &Bindings<'a>) -> Result<(), Failure> {
        let error = (
            el.span,
            "expected a Row of Text and Button elements with optional gap",
        );
        let count = u16::try_from(el.children.len()).map_err(|_| error)?;
        if count == 0
            || !el.content.is_empty()
            || el.action.is_some()
            || el.anchor_name.is_some()
            || el.attrs.iter().any(|attr| attr.name.as_str() != "gap")
        {
            return Err(error);
        }
        let (_, gap) = layout::column(el)?;
        for (i, child) in (0..count).zip(&el.children) {
            let Member::Element(cell) = child else {
                return Err(error);
            };
            self.model.sites.push(("node", cell.span));
            self.label(cell, env, (i, count, gap))?;
        }
        Ok(())
    }

    fn label(
        &mut self,
        el: &'a ElementNode,
        env: &Bindings<'a>,
        cell: (u16, u16, f32),
    ) -> Result<(), Failure> {
        let error = (
            el.span,
            "expected a single label without anchors or children",
        );
        let [arg] = el.content.as_slice() else {
            return Err(error);
        };
        if arg.name.is_some() || arg.bind || el.anchor_name.is_some() || !el.children.is_empty() {
            return Err(error);
        }
        let style = layout::style(el)?;
        let mut args = String::new();
        let mut count = 0usize;
        if let Expr::StrLit(items, _) = &arg.value {
            for item in items {
                if count > 0 {
                    args.push_str(", ");
                }
                match item {
                    StrPart::Text(text) => {
                        let _ = write!(args, "{text:?}");
                    }
                    StrPart::Interp(expr, spec) => {
                        self.expressions.compile_interp(
                            expr,
                            *spec,
                            &env.values,
                            &env.lists,
                            &mut args,
                        )?;
                    }
                }
                count += 1;
            }
        } else {
            let value = self
                .expressions
                .compile_in(&arg.value, &env.values, &env.lists, None)?;
            if value.kind != Kind::Str {
                return Err(error);
            }
            args.push_str(self.expressions.code(value));
            count = 1;
        }
        let label = format!("format_args!({:?}, {args})", "{}".repeat(count));
        let node = match (el.name.as_str(), &el.action) {
            ("Text", None) => {
                let row = self
                    .row
                    .as_ref()
                    .map_or_else(|| "None".into(), |(id, key)| format!("Some(({id},{key}))"));
                format!("Node::Text {{ label: {label}, row: {row} }}")
            }
            ("Button", Some(action)) if self.row.is_none() => {
                let id = self.model.actions.len();
                let code = self.action(action, env, 0)?;
                self.model.actions.push(code);
                format!("Node::Button {{ label: {label}, action: {id} }}")
            }
            _ => {
                return Err((
                    el.span,
                    "expected a Button action outside a repeated row or a passive Text",
                ));
            }
        };
        let _ = writeln!(self.model.visit, "send({node}, {style}, {cell:?});");
        self.site += 1;
        Ok(())
    }

    /// Place literal list items in a static array, so mounting a list borrows
    /// it without allocating.
    fn literal_list(&mut self, items: &[Expr]) -> Result<String, Failure> {
        let keys = keys(items)?;
        let id = self.model.statics.len();
        let items = keys
            .iter()
            .map(|key| format!("Str::Borrowed({key:?})"))
            .collect::<Vec<_>>()
            .join(", ");
        self.model.statics.push(format!(
            "static LIST_{id}: [Str; {}] = [{items}];\n",
            keys.len()
        ));
        Ok(format!("LIST_{id}"))
    }

    /// Place constant record list items in a static array, falling back to an
    /// owned vector only when an element contains a non-constant expression.
    fn record_list(&mut self, items: &[Expr], elem_kind: Kind) -> Result<String, Failure> {
        let mut joined = String::new();
        let all_const = items.iter().all(expr::is_const_record_item);
        for (i, item) in items.iter().enumerate() {
            let val =
                self.expressions
                    .compile_in(item, &Scope::new(), &Lists::new(), Some(elem_kind))?;
            if val.kind != elem_kind {
                return Err((item.span(), "record list item type mismatch"));
            }
            if i > 0 {
                joined.push_str(", ");
            }
            joined.push_str(&self.expressions.owned(val));
        }
        if all_const {
            let id = self.model.statics.len();
            let rec_ty = self.expressions.rust_type(elem_kind);
            self.model.statics.push(format!(
                "static LIST_{id}: [{rec_ty}; {}] = [{joined}];\n",
                items.len()
            ));
            Ok(format!("std::borrow::Cow::Borrowed(&LIST_{id})"))
        } else {
            Ok(format!("std::borrow::Cow::Owned(vec![{joined}])"))
        }
    }
}

fn field_path<'a>(mut expr: &'a Expr, var: &Symbol) -> Option<Vec<&'a str>> {
    let mut path = Vec::new();
    while let Expr::Member { base, field, .. } = expr {
        path.push(field.as_str());
        expr = base;
    }
    if path.is_empty() {
        return None;
    }
    let Expr::Ident(root, _) = expr else {
        return None;
    };
    if root != var {
        return None;
    }
    path.reverse();
    Some(path)
}

fn literal_field<'a>(mut expr: &'a Expr, path: &[&str]) -> Option<&'a Expr> {
    for segment in path {
        let Expr::Record {
            fields,
            spread: None,
            ..
        } = expr
        else {
            return None;
        };
        expr = &fields.iter().find(|(k, _)| k.as_str() == *segment)?.1;
    }
    Some(expr)
}

fn check_record_literal_keys(items: &[Expr], path: &[&str], key_kind: Kind) -> Result<(), Failure> {
    let mut seen_str = HashSet::new();
    let mut seen_int = HashSet::new();
    for item in items {
        let Some(key_expr) = literal_field(item, path) else {
            continue;
        };
        match key_kind {
            Kind::Str => {
                let Expr::StrLit(parts, _) = key_expr else {
                    continue;
                };
                let key = match parts.as_slice() {
                    [] => "",
                    [StrPart::Text(s)] => s.as_str(),
                    _ => continue,
                };
                if !seen_str.insert(key) {
                    return Err((item.span(), "duplicate row key"));
                }
            }
            Kind::Int => {
                let key = match key_expr {
                    Expr::IntLit(n, _) => *n,
                    Expr::Unary {
                        op: crate::parser::ast::UnOp::Neg,
                        rhs,
                        ..
                    } => {
                        let Expr::IntLit(n, _) = rhs.as_ref() else {
                            continue;
                        };
                        n.wrapping_neg()
                    }
                    _ => continue,
                };
                if !seen_int.insert(key) {
                    return Err((item.span(), "duplicate row key"));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn keys(items: &[Expr]) -> Result<Vec<&str>, Failure> {
    let mut seen = HashSet::new();
    items
        .iter()
        .map(|item| {
            let err = (item.span(), "expected literal string keys");
            let Expr::StrLit(parts, _) = item else {
                return Err(err);
            };
            let key = match parts.as_slice() {
                [] => "",
                [StrPart::Text(s)] => s.as_str(),
                _ => return Err(err),
            };
            if !seen.insert(key) {
                return Err((item.span(), "duplicate row key"));
            }
            Ok(key)
        })
        .collect()
}
