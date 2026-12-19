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
use expr::{Expressions, Kind, Scope, Value};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

type Failure = (Span, &'static str);

#[derive(Default, Clone)]
struct Bindings<'a> {
    values: Scope,
    writable: HashSet<Symbol>,
    lists: HashMap<Symbol, usize>,
    callbacks: HashMap<Symbol, &'a Expr>,
}

#[derive(Default)]
struct Model {
    integers: Vec<String>,
    fields: Vec<(String, &'static str, String)>,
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
    row: Option<usize>,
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
                self.expressions.compile(&arg.value, &parent.values)?
            } else if let Some(default) = &param.default {
                self.expressions.compile(default, &env.values)?
            } else {
                return Err((param.span, "missing component argument"));
            };
            if param.optional {
                return Err((
                    param.span,
                    "optional parameters need an optional native value",
                ));
            }
            value.kind.check(param.ty.as_ref())?;
            env.values.insert(param.name.clone(), value);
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
                    let mut value = self.expressions.compile(init, &env.values)?;
                    value.kind.check(ty.as_ref())?;
                    if self.row.is_none() {
                        let id = self.model.methods.len();
                        let ty = value.kind.rust();
                        let _ = writeln!(
                            self.model.methods,
                            "#[allow(dead_code)] fn computed_{id}(&self) -> {ty} {{ {} }}",
                            value.owned()
                        );
                        value = Value::new(value.kind, format!("self.computed_{id}()"));
                    }
                    env.values.insert(name.clone(), value);
                }
                _ => self.member(member, &env, self.stack.len() == 1)?,
            }
        }
        self.stack.pop();
        Ok(())
    }

    fn state(
        &mut self,
        name: &Symbol,
        init: &Expr,
        ty: Option<&Type>,
        env: &mut Bindings<'a>,
    ) -> Result<(), Failure> {
        if self.dynamic != 0 {
            return Err((init.span(), "stateful components need a stable mount site"));
        }
        self.model.sites.push(("state", init.span()));
        let id = self.model.fields.len();
        if let Expr::Array(items, _) = init {
            if let Some(ty) = ty
                && !matches!(ty,Type::Named{name,args,..} if name.as_str()=="List" && args.len()==1 && Kind::from_type(&args[0])==Some(Kind::Str))
            {
                return Err((ty.span(), "expected a list of strings"));
            }
            let items = self.literal_list(items)?;
            self.model.fields.push((
                format!("list_{id}"),
                "std::borrow::Cow<'static, [Str]>",
                format!("std::borrow::Cow::Borrowed(&{items})"),
            ));
            env.lists.insert(name.clone(), id);
            env.values.insert(
                Symbol::intern(&format!("{}.len", name.as_str())),
                Value::new(Kind::Int, format!("(self.list_{id}.len() as i64)")),
            );
            return Ok(());
        }
        let value = self.expressions.compile(init, &Scope::new())?;
        value.kind.check(ty)?;
        let place = if value.kind == Kind::Int {
            let slot = self.model.integers.len();
            self.model.integers.push(value.code);
            format!("self.state[{slot}]")
        } else {
            self.model
                .fields
                .push((format!("slot_{id}"), value.kind.rust(), value.owned()));
            format!("self.slot_{id}")
        };
        env.writable.insert(name.clone());
        env.values
            .insert(name.clone(), Value::place(value.kind, place));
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
                let test = self.expressions.compile(cond, &env.values)?;
                if test.kind != Kind::Bool {
                    return Err((cond.span(), "expected a Boolean condition"));
                }
                let _ = writeln!(self.model.visit, "if {} {{", test.code);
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
                key: Some(Expr::Ident(key, _)),
                body,
                ..
            } if key == var && self.row.is_none() => {
                let source = match iter {
                    Expr::Array(items, _) => format!("{}.iter()", self.literal_list(items)?),
                    Expr::Ident(name, _) if env.lists.contains_key(name) => {
                        format!("self.list_{}.iter()", env.lists[name])
                    }
                    _ => return Err((iter.span(), "expected a string list")),
                };
                let mut nested = env.clone();
                nested
                    .values
                    .insert(var.clone(), Value::place(Kind::Str, "*key"));
                let pattern = if let Some(index) = index {
                    nested
                        .values
                        .insert(index.clone(), Value::new(Kind::Int, "(_index as i64)"));
                    format!("(_index,key) in {source}.enumerate()")
                } else {
                    format!("key in {source}")
                };
                let _ = writeln!(self.model.visit, "for {pattern} {{");
                self.row = Some(self.site);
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

    fn horizontal(&mut self, el: &ElementNode, env: &Bindings<'a>) -> Result<(), Failure> {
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
        el: &ElementNode,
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
        let mut parts = Vec::new();
        if let Expr::StrLit(items, _) = &arg.value {
            for item in items {
                parts.push(match item {
                    StrPart::Text(text) => format!("{text:?}"),
                    StrPart::Interp(expr, None) => {
                        self.expressions.compile(expr, &env.values)?.code
                    }
                    StrPart::Interp(expr, Some(spec)) => {
                        let value = self.expressions.compile(expr, &env.values)?;
                        self.expressions.format_arg(&value, *spec)
                    }
                });
            }
        } else {
            let value = self.expressions.compile(&arg.value, &env.values)?;
            if value.kind != Kind::Str {
                return Err(error);
            }
            parts.push(value.code);
        }
        let label = format!(
            "format_args!({:?}, {})",
            "{}".repeat(parts.len()),
            parts.join(", ")
        );
        let node = match (el.name.as_str(), &el.action) {
            ("Text", None) => {
                let row = self
                    .row
                    .map_or_else(|| "None".into(), |id| format!("Some(({id},&**key))"));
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
