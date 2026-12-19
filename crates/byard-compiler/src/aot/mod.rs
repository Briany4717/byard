//! Strict lowering from checked Byld to a standalone native view.
//! All names in generated Rust come from numeric slots, never user identifiers.

mod action;
mod expr;
mod layout;
mod rust;
mod types;

use crate::Span;
use crate::infer::member_span;
use crate::parser::ast::{ElementNode, Expr, Member, StrPart, Type, ViewDecl};
use crate::resolve::{ResolvedProgram, line_col};
use crate::symbol::Symbol;
use expr::{ElemKind, Expressions, Kind, ScalarKind, Scope, Value};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

type Failure = (Span, &'static str);

#[derive(Default)]
struct Bindings<'a> {
    values: Scope<'a>,
    writable: HashSet<&'a Symbol>,
    list_literals: HashMap<usize, &'a [Expr]>,
    callbacks: HashMap<&'a Symbol, &'a Expr>,
}

impl<'a> Bindings<'a> {
    fn child(&self) -> Self {
        Self {
            values: self
                .values
                .iter()
                .map(|(&name, &value)| (name, value))
                .collect(),
            writable: self.writable.iter().copied().collect(),
            list_literals: self
                .list_literals
                .iter()
                .map(|(&slot, &items)| (slot, items))
                .collect(),
            callbacks: self
                .callbacks
                .iter()
                .map(|(&name, &body)| (name, body))
                .collect(),
        }
    }
}

#[derive(Default)]
struct Model {
    integers: Vec<usize>,
    fields: Vec<(String, String, usize)>,
    actions: Vec<(Option<usize>, String)>,
    rows: Vec<(usize, String)>,
    sync_rows: String,
    methods: String,
    visit: String,
    layout: Option<(f32, f32)>,
    sites: Vec<(&'static str, Span)>,
}

struct Row {
    site: usize,
    key: String,
    label_site: usize,
    source: Value,
    elem: Kind,
    slots: Vec<(String, usize)>,
    interactive: bool,
}

struct Lower<'a> {
    program: &'a ResolvedProgram,
    expressions: Expressions<'a>,
    model: Model,
    stack: Vec<&'a Symbol>,
    dynamic: usize,
    row: Option<Row>,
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
        expressions: Expressions::new(root, &program.desugared),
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
        if self.stack.len() >= 64 || self.stack.contains(&&view.name) {
            return Err((view.span, "recursive or excessively nested view"));
        }
        self.stack.push(&view.name);
        self.model.sites.push(("view", view.span));
        let mut env = Bindings::default();
        let args = call.map_or(&[][..], |el| el.content.as_slice());
        if args.len() > view.params.len() {
            return Err((view.span, "too many component arguments"));
        }
        let sole_bind = view.params.iter().filter(|param| param.bind).count() == 1;
        let mut positional = args.iter().filter(|arg| arg.name.is_none());
        for param in &view.params {
            let position = if param.bind { None } else { positional.next() };
            let arg = args
                .iter()
                .find(|a| {
                    a.name.as_ref() == Some(&param.name)
                        || (sole_bind
                            && param.bind
                            && a.name.as_ref().is_some_and(|name| name.as_str() == "bind"))
                })
                .or(position);
            let mut expected = param
                .ty
                .as_ref()
                .map(|ty| self.expressions.val_type_from_type(ty))
                .transpose()?;
            if param.optional
                && let Some(ty) = &mut expected
            {
                ty.optional = true;
            }
            let value = if let Some(arg) = arg {
                if param.bind {
                    let Expr::Ident(name, _) = &arg.value else {
                        return Err((param.span, "expected a state binding"));
                    };
                    let binding = arg.bind
                        || (sole_bind && arg.name.as_ref().is_some_and(|n| n.as_str() == "bind"));
                    if !binding || !parent.writable.contains(name) {
                        return Err((param.span, "expected a writable binding"));
                    }
                    env.writable.insert(&param.name);
                }
                let val = self
                    .expressions
                    .compile_in(&arg.value, &parent.values, expected)?;
                let val = self.expressions.coerce(val, expected);
                if param.bind && !val.place {
                    return Err((param.span, "writable binding must preserve the state type"));
                }
                if param.bind
                    && let Some(&items) = parent.list_literals.get(&val.code)
                {
                    env.list_literals.insert(val.code, items);
                }
                val
            } else if let Some(default) = &param.default {
                let val = self
                    .expressions
                    .compile_in(default, &env.values, expected)?;
                self.expressions.coerce(val, expected)
            } else if param.optional
                && let Some(ty) = expected
            {
                self.expressions.none(ty.kind)
            } else {
                return Err((param.span, "missing component argument"));
            };
            self.expressions
                .check_val_type(value, param.ty.as_ref(), param.optional)?;
            env.values.insert(&param.name, value);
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
                    env.callbacks.insert(name, body);
                }
                Member::Let { name, init, ty, .. } => {
                    let expected = ty
                        .as_ref()
                        .map(|t| self.expressions.val_type_from_type(t))
                        .transpose()?;
                    let value = self.expressions.compile_in(init, &env.values, expected)?;
                    let mut value = self.expressions.coerce(value, expected);
                    self.expressions.check_val_type(value, ty.as_ref(), false)?;
                    if self.row.is_none() {
                        let id = self.model.methods.len();
                        let ret_ty = self.expressions.rust_value_type(value.kind, value.optional);
                        let is_opt = value.optional;
                        let _ = writeln!(
                            self.model.methods,
                            "#[allow(dead_code)] fn computed_{id}(&self) -> {ret_ty} {{ {} }}",
                            self.expressions.owned(value)
                        );
                        value = if is_opt {
                            self.expressions
                                .value_opt(value.kind, format!("self.computed_{id}()"))
                        } else {
                            self.expressions
                                .value(value.kind, format!("self.computed_{id}()"))
                        };
                    }
                    env.values.insert(name, value);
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
        if self.dynamic != usize::from(self.row.is_some()) {
            return Err((init.span(), "stateful components need a stable mount site"));
        }
        self.model.sites.push(("state", init.span()));
        let id = self.model.fields.len();
        let expected = ty
            .map(|t| self.expressions.val_type_from_type(t))
            .transpose()?;
        let value = self.expressions.compile_in(init, &Scope::new(), expected)?;
        let value = self.expressions.coerce(value, expected);
        if value.kind == Kind::None {
            return Err((init.span(), "none state requires an optional type"));
        }
        self.expressions.check_val_type(value, ty, false)?;
        let slot_val = if let Some(row) = &mut self.row {
            let slot = row.slots.len();
            row.slots.push((
                self.expressions.rust_value_type(value.kind, value.optional),
                value.code,
            ));
            let place = format!("self.rows_{}.state[row_index].{slot}", row.site);
            if value.optional {
                self.expressions.place_opt(value.kind, place)
            } else {
                self.expressions.place(value.kind, place)
            }
        } else if value.kind == Kind::Int && !value.optional {
            let slot = self.model.integers.len();
            self.model.integers.push(value.code);
            self.expressions
                .place(value.kind, format!("self.state[{slot}]"))
        } else if matches!(value.kind, Kind::List(_)) && !value.optional {
            let field_name = format!("list_{id}");
            let place = format!("self.{field_name}");
            self.model.fields.push((
                field_name,
                self.expressions.rust_type(value.kind),
                value.code,
            ));
            let slot_val = self.expressions.place(value.kind, place);
            if let Expr::Array(items, _) = init {
                env.list_literals.insert(slot_val.code, items.as_slice());
            }
            slot_val
        } else {
            debug_assert!(!value.place);
            self.model.fields.push((
                format!("slot_{id}"),
                self.expressions.rust_value_type(value.kind, value.optional),
                value.code,
            ));
            let place = format!("self.slot_{id}");
            if value.optional {
                self.expressions.place_opt(value.kind, place)
            } else {
                self.expressions.place(value.kind, place)
            }
        };
        env.writable.insert(name);
        env.values.insert(name, slot_val);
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
                let test = self.expressions.compile_in(cond, &env.values, None)?;
                if test.kind != Kind::Bool {
                    return Err((cond.span(), "expected a Boolean condition"));
                }
                let test_code = self.expressions.code(test);
                if test.optional {
                    let _ = writeln!(self.model.visit, "if matches!({test_code}, Some(true)) {{");
                } else {
                    let _ = writeln!(self.model.visit, "if {test_code} {{");
                }
                self.dynamic += 1;
                self.branch(then, env, Some(cond))?;
                if let Some(other) = els {
                    self.model.visit.push_str("} else {\n");
                    self.branch(other, env, None)?;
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
                let iter_val = self.expressions.compile_in(iter, &env.values, None)?;
                if iter_val.optional {
                    return Err((iter.span(), "cannot iterate over an optional list"));
                }
                let Kind::List(elem_kind) = iter_val.kind else {
                    return Err((iter.span(), "expected a list"));
                };
                let literal_items = if iter_val.place {
                    env.list_literals.get(&iter_val.code).copied()
                } else if let Expr::Array(items, _) = iter {
                    Some(items.as_slice())
                } else {
                    None
                };
                let source = format!("({}).iter()", self.expressions.code(iter_val));
                let row_key = match (elem_kind, key_expr) {
                    (ElemKind::STR, Expr::Ident(key, _)) if key == var => {
                        if let Some(items) = literal_items {
                            check_scalar_literal_keys(items, elem_kind)?;
                        }
                        "Key::Str(item)".to_owned()
                    }
                    (ElemKind::INT, Expr::Ident(key, _)) if key == var => {
                        if let Some(items) = literal_items {
                            check_scalar_literal_keys(items, elem_kind)?;
                        }
                        "Key::Int(*item)".to_owned()
                    }
                    (
                        ElemKind {
                            base: ScalarKind::Record(rec_id),
                            optional: false,
                        },
                        _,
                    ) => {
                        let path = field_path(key_expr, var)
                            .ok_or((key_expr.span(), "expected a key field on the loop item"))?;
                        let mut cur = Kind::Record(rec_id);
                        let mut access = String::from("(*item)");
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
                            if next.optional {
                                return Err((key_expr.span(), "loop key cannot be optional"));
                            }
                            cur = next.kind;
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
                        row_key
                    }
                    _ => {
                        return Err((
                            key_expr.span(),
                            "loop key must be a Str or Int item or field",
                        ));
                    }
                };
                let mut nested = env.child();
                let item_place = self.expressions.place(elem_kind.to_kind(), "*item");
                nested.values.insert(var, item_place);
                nested.writable.remove(var);
                if let Some(index) = index {
                    let idx_val = self.expressions.value(Kind::Int, "(index as i64)");
                    nested.values.insert(index, idx_val);
                    nested.writable.remove(index);
                }
                let site = self.model.sites.len();
                let mut outer_visit = std::mem::take(&mut self.model.visit);
                self.row = Some(Row {
                    site,
                    key: row_key,
                    label_site: self.site,
                    source: iter_val,
                    elem: elem_kind.to_kind(),
                    slots: Vec::new(),
                    interactive: false,
                });
                self.dynamic += 1;
                for child in body {
                    self.member(child, &nested, false)?;
                }
                self.dynamic -= 1;
                let Some(row) = self.row.take() else {
                    unreachable!()
                };
                if row.interactive || !row.slots.is_empty() {
                    self.mount_rows(&row);
                    let _ = writeln!(
                        outer_visit,
                        "let _items_{site} = &({}); for (row_index, &(item_index, row_token)) in self.rows_{site}.visible.iter().enumerate() {{ let index = row_index; let item = &_items_{site}[item_index];",
                        self.expressions.code(iter_val)
                    );
                } else if index.is_some() {
                    let _ = writeln!(outer_visit, "for (index,item) in {source}.enumerate() {{");
                } else {
                    let _ = writeln!(outer_visit, "for item in {source} {{");
                }
                outer_visit.push_str(&self.model.visit);
                outer_visit.push_str("}\n");
                self.model.visit = outer_visit;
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

    fn mount_rows(&mut self, row: &Row) {
        let mut ty = String::from("(");
        let mut init = String::from("(");
        for (field, code) in &row.slots {
            let _ = write!(ty, "{field},");
            let _ = write!(init, "{},", self.expressions.code_by_id(*code));
        }
        ty.push(')');
        init.push(')');
        self.model.rows.push((row.site, ty));
        let _ = writeln!(
            self.model.sync_rows,
            "self.rows_{}.sync(&({}), |item| {}, || {init});",
            row.site,
            self.expressions.code(row.source),
            row.key,
        );
    }

    fn branch(
        &mut self,
        members: &'a [Member],
        env: &Bindings<'a>,
        guard: Option<&Expr>,
    ) -> Result<(), Failure> {
        let mut local = env.child();
        for child in members {
            let Member::Let {
                name,
                init,
                ty,
                span,
            } = child
            else {
                self.member(child, &local, false)?;
                continue;
            };
            let expected = ty
                .as_ref()
                .map(|ty| self.expressions.val_type_from_type(ty))
                .transpose()?;
            let value = self.expressions.compile_in(init, &local.values, expected)?;
            let value = self.expressions.coerce(value, expected);
            self.expressions.check_val_type(value, ty.as_ref(), false)?;
            if value.kind == Kind::None {
                return Err((init.span(), "none binding requires an optional type"));
            }
            let name_code = format!("_branch_{}", self.model.visit.len());
            let narrowed = value.optional
                && matches!(guard,
                    Some(Expr::Binary { op: crate::parser::ast::BinOp::Ne, lhs, rhs, span: at })
                        if at == span && lhs.span() == init.span()
                            && matches!(rhs.as_ref(), Expr::Ident(word, _) if word.as_str() == "none")
                );
            let owned = self.expressions.owned(value);
            if narrowed {
                let _ = writeln!(
                    self.model.visit,
                    "let Some({name_code}) = {owned} else {{ unreachable!() }};"
                );
            } else {
                let _ = writeln!(self.model.visit, "let {name_code} = {owned};");
            }
            let value = if value.optional && !narrowed {
                self.expressions.place_opt(value.kind, name_code)
            } else {
                self.expressions.place(value.kind, name_code)
            };
            local.writable.remove(name);
            local.values.insert(name, value);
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
                        self.expressions
                            .compile_interp(expr, *spec, &env.values, &mut args)?;
                    }
                }
                count += 1;
            }
        } else {
            let value = self.expressions.compile_in(&arg.value, &env.values, None)?;
            if value.kind != Kind::Str {
                return Err(error);
            }
            if value.optional {
                self.expressions.mark_traits();
                let _ = write!(args, "ByldShown(&({}))", self.expressions.code(value));
            } else {
                args.push_str(self.expressions.code(value));
            }
            count = 1;
        }
        let label = format!("format_args!({:?}, {args})", "{}".repeat(count));
        let node = match (el.name.as_str(), &el.action) {
            ("Text", None) => {
                let row = self.row.as_ref().map_or_else(
                    || "None".into(),
                    |row| format!("Some(({},{}))", row.label_site, row.key),
                );
                format!("Node::Text {{ label: {label}, row: {row} }}")
            }
            ("Button", Some(action)) => {
                let id = self.model.actions.len();
                if self.row.is_some() && self.dynamic != 1 {
                    return Err((el.span, "row actions need an unconditional mount site"));
                }
                let mut code = self.action(action, env, 0)?;
                let row = self.row.as_mut().map(|row| {
                    row.interactive = true;
                    row.site
                });
                // The interpreter keeps the action's row input stable until
                // reconciliation, even if the action writes the backing list.
                if let Some(row) = &self.row
                    && code.contains("*item")
                {
                    let source = self.expressions.code(row.source);
                    let item = if self.expressions.needs_copy(row.elem) {
                        self.expressions.mark_traits();
                        format!(
                            "ByldCopy::byld_copy(&({})[item_index])",
                            self.expressions.code(row.source)
                        )
                    } else {
                        format!("({source})[item_index]")
                    };
                    code = format!("let item = &({item}); {code}");
                }
                self.model.actions.push((row, code));
                let action_id = if row.is_some() {
                    format!("{id} + row_token * ACTION_COUNT")
                } else {
                    format!("{id}")
                };
                format!("Node::Button {{ label: {label}, action: {action_id} }}")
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

fn check_scalar_literal_keys(items: &[Expr], elem: ElemKind) -> Result<(), Failure> {
    let mut seen_str = HashSet::new();
    let mut seen_int = HashSet::new();
    for item in items {
        match elem {
            ElemKind::STR => {
                let Expr::StrLit(parts, _) = item else {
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
            ElemKind::INT => {
                let key = match item {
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
