//! Scalar expressions and pure helpers for native lowering.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use super::Failure;
use crate::Span;
use crate::parser::ast::{BinOp, Expr, NumFormat, StrPart, Type, UnOp, ViewDecl};
use crate::symbol::Symbol;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    Int,
    Bool,
    Str,
    Record(usize),
}

impl Kind {
    pub(super) fn is_scalar(self) -> bool {
        matches!(self, Self::Int | Self::Bool | Self::Str)
    }

    pub(super) fn from_scalar_type(ty: &Type) -> Option<Self> {
        match ty {
            Type::Named { name, args, .. } if args.is_empty() => match name.as_str() {
                "Int" => Some(Self::Int),
                "Bool" => Some(Self::Bool),
                "Str" => Some(Self::Str),
                _ => None,
            },
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct RecordInfo<'a> {
    pub fields: Vec<(&'a str, Kind)>,
}

/// A typed Rust expression whose code lives in [`Expressions`]. Every text
/// value has the generated `Str` type, a copy-on-write string that borrows
/// literals and owns computed text.
#[derive(Clone, Copy, Debug)]
pub(super) struct Value {
    pub kind: Kind,
    pub code: usize,
    /// The code names a field or local that must not be moved out.
    pub place: bool,
}

#[derive(Clone, Copy)]
enum Slot {
    Value(Value),
    Local(usize),
}

pub(super) type Scope<'a> = HashMap<Cow<'a, Symbol>, Value>;
pub(super) type Lists<'a> = HashMap<&'a Symbol, (usize, Kind)>;

pub(super) struct Expressions<'a> {
    root: &'a ViewDecl,
    codes: Vec<String>,
    // A helper is specialized once for each set of argument types.
    emitted: Vec<(Kind, String)>,
    cache: HashMap<(bool, usize, Vec<Kind>), usize>,
    active: HashSet<(bool, usize)>,
    records: Vec<RecordInfo<'a>>,
    record_names: HashMap<&'a str, usize>,
    active_records: HashSet<&'a str>,
    reordered_records: HashSet<usize>,
    shown_records: HashSet<usize>,
    shown_lists: HashSet<Kind>,
    shown_record_spans: Vec<(usize, Span)>,
    copied_records: HashSet<usize>,
    depth: usize,
    nodes: usize,
    generated_bytes: usize,
    uses_format: bool,
    uses_copy_str: bool,
}

impl<'a> Expressions<'a> {
    pub fn new(root: &'a ViewDecl) -> Self {
        Self {
            root,
            codes: Vec::new(),
            emitted: Vec::new(),
            cache: HashMap::new(),
            active: HashSet::new(),
            records: Vec::new(),
            record_names: HashMap::new(),
            active_records: HashSet::new(),
            reordered_records: HashSet::new(),
            shown_records: HashSet::new(),
            shown_lists: HashSet::new(),
            shown_record_spans: Vec::new(),
            copied_records: HashSet::new(),
            depth: 0,
            nodes: 0,
            generated_bytes: 0,
            uses_format: false,
            uses_copy_str: false,
        }
    }

    pub fn code(&self, value: Value) -> &str {
        &self.codes[value.code]
    }

    pub fn code_by_id(&self, id: usize) -> &str {
        &self.codes[id]
    }

    pub fn value(&mut self, kind: Kind, code: impl Into<String>) -> Value {
        let id = self.codes.len();
        self.codes.push(code.into());
        Value {
            kind,
            code: id,
            place: false,
        }
    }

    pub fn place(&mut self, kind: Kind, code: impl Into<String>) -> Value {
        let id = self.codes.len();
        self.codes.push(code.into());
        Value {
            kind,
            code: id,
            place: true,
        }
    }

    /// Code that yields an owned value. Reading text or records from a place
    /// uses the generated copy helper so borrowed text never allocates.
    pub fn owned(&mut self, value: Value) -> Cow<'_, str> {
        if value.place {
            match value.kind {
                Kind::Str => {
                    self.uses_copy_str = true;
                    let code = &self.codes[value.code];
                    return Cow::Owned(format!("byld_copy_str(&({code}))"));
                }
                Kind::Record(rec_id) => {
                    self.mark_copied_record(rec_id);
                    let code = &self.codes[value.code];
                    return Cow::Owned(format!("byld_copy_rec{rec_id}(&({code}))"));
                }
                Kind::Int | Kind::Bool => {}
            }
        }
        Cow::Borrowed(&self.codes[value.code])
    }

    pub fn uses_format(&self) -> bool {
        self.uses_format
    }

    pub fn uses_copy_str(&self) -> bool {
        self.uses_copy_str
    }

    pub fn copied_records(&self) -> &HashSet<usize> {
        &self.copied_records
    }

    pub fn records(&self) -> &[RecordInfo<'a>] {
        &self.records
    }

    pub fn shown_records(&self) -> &HashSet<usize> {
        &self.shown_records
    }

    pub fn shown_lists(&self) -> &HashSet<Kind> {
        &self.shown_lists
    }

    pub fn rust_type(&self, kind: Kind) -> String {
        match kind {
            Kind::Int => "i64".to_owned(),
            Kind::Bool => "bool".to_owned(),
            Kind::Str => "Str".to_owned(),
            Kind::Record(id) => format!("ByldRec{id}"),
        }
    }

    pub fn record_field(&self, rec_id: usize, field: &str) -> Option<(usize, Kind)> {
        self.records[rec_id]
            .fields
            .iter()
            .enumerate()
            .find(|(_, (name, _))| *name == field)
            .map(|(i, (_, kind))| (i, *kind))
    }

    pub fn check_type(&mut self, kind: Kind, ty: Option<&Type>) -> Result<(), Failure> {
        if let Some(ty) = ty {
            let expected = self.kind_from_type(ty)?;
            if expected != kind {
                return Err((ty.span(), "unsupported type conversion"));
            }
        }
        Ok(())
    }

    pub fn kind_from_type(&mut self, ty: &Type) -> Result<Kind, Failure> {
        if let Some(scalar) = Kind::from_scalar_type(ty) {
            return Ok(scalar);
        }
        let Type::Named { name, args, span } = ty else {
            return Err((ty.span(), "unsupported native type"));
        };
        if !args.is_empty() {
            return Err((*span, "unsupported native type"));
        }
        self.resolve_record_name(name.as_str(), *span)
            .map(Kind::Record)
    }

    pub fn list_elem_from_type(&mut self, ty: &Type) -> Result<Kind, Failure> {
        let Type::Named { name, args, span } = ty else {
            return Err((ty.span(), "expected a list of strings or records"));
        };
        if name.as_str() != "List" || args.len() != 1 {
            return Err((*span, "expected a list of strings or records"));
        }
        let elem = self.kind_from_type(&args[0])?;
        if matches!(elem, Kind::Str | Kind::Record(_)) {
            Ok(elem)
        } else {
            Err((args[0].span(), "expected a list of strings or records"))
        }
    }

    fn resolve_record_name(&mut self, name: &str, span: Span) -> Result<usize, Failure> {
        if let Some(&id) = self.record_names.get(name) {
            return Ok(id);
        }
        let decl_index = self
            .root
            .records
            .iter()
            .position(|r| r.name.as_str() == name)
            .ok_or((span, "unsupported native type"))?;
        self.register_record_index(decl_index, span)
    }

    fn register_record_index(&mut self, decl_index: usize, span: Span) -> Result<usize, Failure> {
        let decl = &self.root.records[decl_index];
        let name = decl.name.as_str();
        if let Some(&id) = self.record_names.get(name) {
            return Ok(id);
        }
        if decl.context || decl.store {
            return Err((span, "context and store declarations are not supported"));
        }
        if !decl.type_params.is_empty() {
            return Err((span, "generic record types are not supported"));
        }
        if !self.active_records.insert(name) {
            return Err((span, "recursive record types are not supported"));
        }
        let mut fields = Vec::with_capacity(decl.fields.len());
        let mut seen = HashSet::new();
        let mut error = None;
        for field in &decl.fields {
            if field.optional || field.default.is_some() {
                error = Some((
                    span,
                    "optional or defaulted record fields are not supported",
                ));
                break;
            }
            if !seen.insert(field.name.as_str()) {
                error = Some((span, "duplicate record field"));
                break;
            }
            match self.kind_from_type(&field.ty) {
                Ok(kind) => fields.push((field.name.as_str(), kind)),
                Err(err) => {
                    error = Some(err);
                    break;
                }
            }
        }
        self.active_records.remove(name);
        if let Some(err) = error {
            return Err(err);
        }
        let id = self
            .records
            .iter()
            .position(|existing| existing.fields == fields)
            .unwrap_or_else(|| {
                let next = self.records.len();
                self.records.push(RecordInfo { fields });
                next
            });
        self.record_names.insert(name, id);
        Ok(id)
    }

    pub fn finish_checks(&self) -> Result<(), Failure> {
        for &(rec_id, span) in &self.shown_record_spans {
            if self.contains_reordered(rec_id, 0) {
                return Err((
                    span,
                    "record field order does not match declaration order for interpolation",
                ));
            }
        }
        Ok(())
    }

    fn contains_reordered(&self, rec_id: usize, depth: usize) -> bool {
        if depth > 64 {
            return true;
        }
        if self.reordered_records.contains(&rec_id) {
            return true;
        }
        self.records[rec_id]
            .fields
            .iter()
            .any(|(_, kind)| match kind {
                Kind::Record(inner) => self.contains_reordered(*inner, depth + 1),
                _ => false,
            })
    }

    pub fn functions(&self) -> String {
        self.emitted.iter().map(|(_, code)| code.as_str()).collect()
    }

    pub fn compile(&mut self, expr: &Expr, scope: &Scope<'_>) -> Result<Value, Failure> {
        self.compile_in(expr, scope, &Lists::new(), None)
    }

    pub fn compile_in(
        &mut self,
        expr: &Expr,
        scope: &Scope<'_>,
        lists: &Lists<'_>,
        expected: Option<Kind>,
    ) -> Result<Value, Failure> {
        if self.depth >= 128 || self.nodes >= 100_000 {
            return Err((expr.span(), "expression exceeds the compilation limit"));
        }
        self.depth += 1;
        self.nodes += 1;
        let result = self
            .compile_inner(expr, scope, lists, expected)
            .and_then(|value| {
                self.generated_bytes = self
                    .generated_bytes
                    .saturating_add(self.codes[value.code].len());
                if self.generated_bytes > 16 * 1024 * 1024 {
                    Err((expr.span(), "expressions exceed the compilation limit"))
                } else {
                    Ok(value)
                }
            });
        self.depth -= 1;
        result
    }

    fn compile_inner(
        &mut self,
        expr: &Expr,
        scope: &Scope<'_>,
        lists: &Lists<'_>,
        expected: Option<Kind>,
    ) -> Result<Value, Failure> {
        let error = (expr.span(), "unsupported native expression");
        match expr {
            Expr::IntLit(n, _) => Ok(self.value(Kind::Int, format!("({n}_i64)"))),
            Expr::StrLit(parts, _) => self.text(parts, scope, lists),
            Expr::Ident(name, _) => {
                if let Some(&value) = scope.get(name) {
                    return Ok(value);
                }
                match name.as_str() {
                    "true" | "false" => {
                        return Ok(self.value(Kind::Bool, name.as_str()));
                    }
                    _ => {}
                }
                self.constant(name.as_str(), expr)
            }
            Expr::Member { base, field, span } => {
                if let Some(name) = qualified(expr) {
                    if let Some(&value) = scope.get(&Symbol::intern(&name)) {
                        return Ok(value);
                    }
                    if self.root.consts.iter().any(|c| c.name.as_str() == name) {
                        return self.constant(&name, expr);
                    }
                }
                let base_val = self.compile_in(base, scope, lists, None)?;
                self.field_access(base_val, field.as_str(), *span)
            }
            Expr::Record {
                fields,
                spread,
                span,
            } => self.compile_record(fields, spread.as_deref(), *span, scope, lists, expected),
            Expr::Unary { op, rhs, .. } => {
                let value = self.compile_in(rhs, scope, lists, None)?;
                let code = self.code(value);
                let text = match (op, value.kind) {
                    (UnOp::Not, Kind::Bool) => (Kind::Bool, format!("(!({code}))")),
                    (UnOp::Neg, Kind::Int) => {
                        let method = if self.root.editions.at(expr.span()).saturates() {
                            "saturating_neg"
                        } else {
                            "wrapping_neg"
                        };
                        (Kind::Int, format!("({code}).{method}()"))
                    }
                    _ => return Err(error),
                };
                Ok(self.value(text.0, text.1))
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                let left = self.compile_in(lhs, scope, lists, None)?;
                let right = self.compile_in(rhs, scope, lists, None)?;
                // `Str + x` and `x + Str` format the scalar side, as the
                // interpreter's concatenation does. Both operands are borrowed.
                if *op == BinOp::Add
                    && (left.kind == Kind::Str || right.kind == Kind::Str)
                    && left.kind.is_scalar()
                    && right.kind.is_scalar()
                {
                    let text = format!(
                        "Str::Owned(format!(\"{{}}{{}}\", {}, {}))",
                        self.code(left),
                        self.code(right)
                    );
                    return Ok(self.value(Kind::Str, text));
                }
                if left.kind != right.kind {
                    return Err(error);
                }
                let kind = left.kind;
                let a = self.code(left);
                let b = self.code(right);
                let saturates = self.root.editions.at(expr.span()).saturates();
                let arithmetic = match op {
                    BinOp::Add => Some(if saturates {
                        "saturating_add"
                    } else {
                        "wrapping_add"
                    }),
                    BinOp::Sub => Some(if saturates {
                        "saturating_sub"
                    } else {
                        "wrapping_sub"
                    }),
                    BinOp::Mul => Some(if saturates {
                        "saturating_mul"
                    } else {
                        "wrapping_mul"
                    }),
                    _ => None,
                };
                if let Some(method) = arithmetic {
                    if kind != Kind::Int {
                        return Err(error);
                    }
                    let text = format!("({a}).{method}({b})");
                    return Ok(self.value(kind, text));
                }
                if matches!(op, BinOp::Div | BinOp::Rem) && kind == Kind::Int {
                    let method = match op {
                        BinOp::Div if saturates => "saturating_div",
                        BinOp::Div => "wrapping_div",
                        _ => "wrapping_rem",
                    };
                    let text = format!(
                        "{{ let lhs: i64 = {a}; let rhs: i64 = {b}; if rhs == 0 {{ 0 }} else {{ lhs.{method}(rhs) }} }}"
                    );
                    return Ok(self.value(kind, text));
                }
                let operator = match op {
                    BinOp::Eq => "==",
                    BinOp::Ne => "!=",
                    BinOp::Lt if matches!(kind, Kind::Int | Kind::Str) => "<",
                    BinOp::Le if matches!(kind, Kind::Int | Kind::Str) => "<=",
                    BinOp::Gt if matches!(kind, Kind::Int | Kind::Str) => ">",
                    BinOp::Ge if matches!(kind, Kind::Int | Kind::Str) => ">=",
                    BinOp::And if kind == Kind::Bool => "&&",
                    BinOp::Or if kind == Kind::Bool => "||",
                    _ => return Err(error),
                };
                let text = format!("(({a}) {operator} ({b}))");
                Ok(self.value(Kind::Bool, text))
            }
            Expr::Ternary {
                cond, then, els, ..
            } => {
                let cond = self.compile_in(cond, scope, lists, None)?;
                let yes = self.compile_in(then, scope, lists, expected)?;
                let no = self.compile_in(els, scope, lists, expected.or(Some(yes.kind)))?;
                if cond.kind != Kind::Bool || yes.kind != no.kind {
                    return Err(error);
                }
                let mut text = String::from("(if ");
                text.push_str(self.code(cond));
                text.push_str(" { ");
                text.push_str(&self.owned(yes));
                text.push_str(" } else { ");
                text.push_str(&self.owned(no));
                text.push_str(" })");
                Ok(self.value(yes.kind, text))
            }
            Expr::Call { callee, args, .. } => {
                let name = qualified(callee).ok_or(error)?;
                if args.iter().any(|arg| arg.name.is_some() || arg.bind) {
                    return Err(error);
                }
                let index = self
                    .root
                    .helpers
                    .iter()
                    .position(|f| f.name.as_str() == name)
                    .ok_or(error)?;
                let mut values = Vec::with_capacity(args.len());
                for (i, arg) in args.iter().enumerate() {
                    let param_ty = self.root.helpers[index]
                        .params
                        .get(i)
                        .and_then(|p| p.ty.as_ref());
                    let param_expected = param_ty.map(|ty| self.kind_from_type(ty)).transpose()?;
                    values.push(self.compile_in(&arg.value, scope, lists, param_expected)?);
                }
                let kinds = values.iter().map(|v| v.kind).collect::<Vec<_>>();
                let id = self.specialize(false, index, kinds, expr)?;
                let mut arg_code = String::new();
                for (i, &val) in values.iter().enumerate() {
                    if i > 0 {
                        arg_code.push_str(", ");
                    }
                    arg_code.push_str(&self.owned(val));
                }
                let text = format!("byld_scalar_{id}({arg_code})");
                Ok(self.value(self.emitted[id].0, text))
            }
            _ => Err(error),
        }
    }

    fn field_access(&mut self, base: Value, field: &str, span: Span) -> Result<Value, Failure> {
        let Kind::Record(rec_id) = base.kind else {
            return Err((span, "unsupported native expression"));
        };
        let (idx, kind) = self
            .record_field(rec_id, field)
            .ok_or((span, "unknown record field"))?;
        let text = format!("({}).f{idx}", self.code(base));
        Ok(if base.place {
            self.place(kind, text)
        } else {
            self.value(kind, text)
        })
    }

    fn compile_record(
        &mut self,
        fields: &[(Symbol, Expr)],
        spread: Option<&Expr>,
        span: Span,
        scope: &Scope<'_>,
        lists: &Lists<'_>,
        expected: Option<Kind>,
    ) -> Result<Value, Failure> {
        let mut seen = HashSet::new();
        for (name, _) in fields {
            if !seen.insert(name.as_str()) {
                return Err((span, "duplicate record field"));
            }
        }
        if let Some(base_expr) = spread {
            let base = self.compile_in(base_expr, scope, lists, expected)?;
            let Kind::Record(rec_id) = base.kind else {
                return Err((base_expr.span(), "expected a record value in spread"));
            };
            if let Some(expected_kind) = expected
                && expected_kind != base.kind
            {
                return Err((span, "record type mismatch"));
            }
            if fields.is_empty() {
                return Ok(base);
            }
            let mut overrides: HashMap<usize, usize> = HashMap::new();
            let mut bindings = String::new();
            if base.place {
                let _ = writeln!(bindings, "let _base = &({});", self.code(base));
            } else {
                let _ = writeln!(bindings, "let _base = {};", self.code(base));
            }
            for (step, (name, value_expr)) in fields.iter().enumerate() {
                let (idx, field_kind) = self
                    .record_field(rec_id, name.as_str())
                    .ok_or((value_expr.span(), "unknown record field"))?;
                let val = self.compile_in(value_expr, scope, lists, Some(field_kind))?;
                if val.kind != field_kind {
                    return Err((value_expr.span(), "record field type mismatch"));
                }
                let _ = writeln!(bindings, "let _f{step} = {};", self.owned(val));
                overrides.insert(idx, step);
            }
            let field_count = self.records[rec_id].fields.len();
            let mut init = String::new();
            for idx in 0..field_count {
                if idx > 0 {
                    init.push_str(", ");
                }
                let field_kind = self.records[rec_id].fields[idx].1;
                if let Some(step) = overrides.get(&idx) {
                    let _ = write!(init, "f{idx}: _f{step}");
                } else if base.place {
                    match field_kind {
                        Kind::Str => {
                            self.uses_copy_str = true;
                            let _ = write!(init, "f{idx}: byld_copy_str(&_base.f{idx})");
                        }
                        Kind::Record(inner) => {
                            self.mark_copied_record(inner);
                            let _ = write!(init, "f{idx}: byld_copy_rec{inner}(&_base.f{idx})");
                        }
                        Kind::Int | Kind::Bool => {
                            let _ = write!(init, "f{idx}: _base.f{idx}");
                        }
                    }
                } else {
                    let _ = write!(init, "f{idx}: _base.f{idx}");
                }
            }
            let text = format!("{{ {bindings} ByldRec{rec_id} {{ {init} }} }}");
            return Ok(self.value(Kind::Record(rec_id), text));
        }

        if let Some(expected_kind) = expected {
            let Kind::Record(rec_id) = expected_kind else {
                return Err((span, "expected a different native type"));
            };
            let field_count = self.records[rec_id].fields.len();
            if fields.len() != field_count {
                return Err((span, "record literal does not match expected type"));
            }
            let in_order = fields
                .iter()
                .zip(&self.records[rec_id].fields)
                .all(|((n, _), (dn, _))| n.as_str() == *dn);
            if !in_order {
                self.reordered_records.insert(rec_id);
            }
            let is_const = fields.iter().all(|(_, v)| is_const_record_item(v));
            let mut by_slot = vec![Slot::Local(0); field_count];
            let mut bindings = String::new();
            for (step, (name, value_expr)) in fields.iter().enumerate() {
                let (idx, field_kind) = self
                    .record_field(rec_id, name.as_str())
                    .ok_or((value_expr.span(), "unknown record field"))?;
                let val = self.compile_in(value_expr, scope, lists, Some(field_kind))?;
                if val.kind != field_kind {
                    return Err((value_expr.span(), "record field type mismatch"));
                }
                if in_order || is_const {
                    by_slot[idx] = Slot::Value(val);
                } else {
                    let _ = writeln!(bindings, "let _f{step} = {};", self.owned(val));
                    by_slot[idx] = Slot::Local(step);
                }
            }
            let mut init = String::new();
            for (idx, slot) in by_slot.into_iter().enumerate() {
                if idx > 0 {
                    init.push_str(", ");
                }
                match slot {
                    Slot::Value(val) => {
                        let _ = write!(init, "f{idx}: {}", self.owned(val));
                    }
                    Slot::Local(step) => {
                        let _ = write!(init, "f{idx}: _f{step}");
                    }
                }
            }
            let code = if bindings.is_empty() {
                format!("ByldRec{rec_id} {{ {init} }}")
            } else {
                format!("{{ {bindings} ByldRec{rec_id} {{ {init} }} }}")
            };
            return Ok(self.value(Kind::Record(rec_id), code));
        }

        // Unannotated record literal: compile fields and match a declared type.
        let mut compiled = Vec::with_capacity(fields.len());
        let is_const = fields.iter().all(|(_, v)| is_const_record_item(v));
        for (name, value_expr) in fields {
            let val = self.compile_in(value_expr, scope, lists, None)?;
            compiled.push((name.as_str(), val));
        }
        let shape: Vec<(&str, Kind)> = compiled.iter().map(|(n, v)| (*n, v.kind)).collect();
        let (rec_id, in_order) = self.match_record_shape(&shape, span)?;
        if !in_order {
            self.reordered_records.insert(rec_id);
        }
        let mut by_slot = vec![Slot::Local(0); compiled.len()];
        let mut bindings = String::new();
        for (step, (name, val)) in compiled.iter().enumerate() {
            let (idx, _) = self
                .record_field(rec_id, name)
                .ok_or((span, "unknown record field"))?;
            if in_order || is_const {
                by_slot[idx] = Slot::Value(*val);
            } else {
                let _ = writeln!(bindings, "let _f{step} = {};", self.owned(*val));
                by_slot[idx] = Slot::Local(step);
            }
        }
        let mut init = String::new();
        for (idx, slot) in by_slot.into_iter().enumerate() {
            if idx > 0 {
                init.push_str(", ");
            }
            match slot {
                Slot::Value(val) => {
                    let _ = write!(init, "f{idx}: {}", self.owned(val));
                }
                Slot::Local(step) => {
                    let _ = write!(init, "f{idx}: _f{step}");
                }
            }
        }
        let code = if bindings.is_empty() {
            format!("ByldRec{rec_id} {{ {init} }}")
        } else {
            format!("{{ {bindings} ByldRec{rec_id} {{ {init} }} }}")
        };
        Ok(self.value(Kind::Record(rec_id), code))
    }

    fn match_record_shape(
        &mut self,
        shape: &[(&str, Kind)],
        span: Span,
    ) -> Result<(usize, bool), Failure> {
        // First look for an exact declaration-order match.
        let mut exact: Option<usize> = None;
        let mut unordered: Vec<usize> = Vec::new();
        for idx in 0..self.root.records.len() {
            let decl = &self.root.records[idx];
            if decl.context || decl.store || !decl.type_params.is_empty() {
                continue;
            }
            if decl.fields.len() != shape.len() {
                continue;
            }
            let same_names_order = decl
                .fields
                .iter()
                .zip(shape)
                .all(|(df, (sn, _))| df.name.as_str() == *sn);
            let same_name_set = decl
                .fields
                .iter()
                .all(|df| shape.iter().any(|(sn, _)| *sn == df.name.as_str()));
            if !same_name_set {
                continue;
            }
            let Ok(rec_id) = self.register_record_index(idx, span) else {
                continue;
            };
            let rec_fields = &self.records[rec_id].fields;
            let types_match = shape.iter().all(|(sn, sk)| {
                rec_fields
                    .iter()
                    .find(|(rn, _)| rn == sn)
                    .is_some_and(|(_, rk)| rk == sk)
            });
            if !types_match {
                continue;
            }
            if same_names_order {
                if exact.is_none() {
                    exact = Some(rec_id);
                }
            } else if !unordered.contains(&rec_id) {
                unordered.push(rec_id);
            }
        }
        if let Some(rec_id) = exact {
            return Ok((rec_id, true));
        }
        match unordered.as_slice() {
            [rec_id] => Ok((*rec_id, false)),
            [] => Err((
                span,
                "unsupported record literal: no matching type declaration",
            )),
            _ => Err((span, "ambiguous record literal: add a type annotation")),
        }
    }

    fn constant(&mut self, name: &str, expr: &Expr) -> Result<Value, Failure> {
        let index = self
            .root
            .consts
            .iter()
            .position(|c| c.name.as_str() == name)
            .ok_or((expr.span(), "unknown native binding"))?;
        let id = self.specialize(true, index, Vec::new(), expr)?;
        Ok(self.value(self.emitted[id].0, format!("byld_scalar_{id}()")))
    }

    /// A string literal borrows its text; one with interpolations formats a
    /// new string, borrowing each unformatted part and formatting specified
    /// parts with the generated std-only helper.
    pub(super) fn text(
        &mut self,
        parts: &[StrPart],
        scope: &Scope<'_>,
        lists: &Lists<'_>,
    ) -> Result<Value, Failure> {
        let (mut raw, mut pattern, mut args) = (String::new(), String::new(), String::new());
        let mut count = 0usize;
        for part in parts {
            match part {
                StrPart::Text(text) => {
                    raw.push_str(text);
                    pattern.push_str(&text.replace('{', "{{").replace('}', "}}"));
                }
                StrPart::Interp(expr, spec) => {
                    pattern.push_str("{}");
                    if count > 0 {
                        args.push_str(", ");
                    }
                    self.compile_interp(expr, *spec, scope, lists, &mut args)?;
                    count += 1;
                }
            }
        }
        if count == 0 {
            return Ok(self.value(Kind::Str, format!("Str::Borrowed({raw:?})")));
        }
        Ok(self.value(
            Kind::Str,
            format!("Str::Owned(format!({pattern:?}, {args}))"),
        ))
    }

    pub(super) fn compile_interp(
        &mut self,
        expr: &Expr,
        spec: Option<NumFormat>,
        scope: &Scope<'_>,
        lists: &Lists<'_>,
        out: &mut String,
    ) -> Result<(), Failure> {
        let shows_collections = self.root.editions.at(expr.span()).saturates();
        if let Expr::Ident(name, _) = expr
            && let Some(&(id, elem_kind)) = lists.get(name)
        {
            if let Some(spec) = spec {
                let empty = self.value(Kind::Str, "Str::Borrowed(\"\")");
                self.write_format_arg(empty, spec, out);
                return Ok(());
            }
            if !shows_collections {
                out.push_str("\"\"");
                return Ok(());
            }
            if let Kind::Record(rec_id) = elem_kind {
                self.mark_shown_record(rec_id, expr.span());
            }
            self.shown_lists.insert(elem_kind);
            let show_id = list_show_name(elem_kind);
            let _ = write!(out, "{show_id}(&*self.list_{id})");
            return Ok(());
        }
        let value = self.compile_in(expr, scope, lists, None)?;
        if let Some(spec) = spec {
            self.write_format_arg(value, spec, out);
            return Ok(());
        }
        if let Kind::Record(rec_id) = value.kind {
            if !shows_collections {
                out.push_str("\"\"");
                return Ok(());
            }
            self.mark_shown_record(rec_id, expr.span());
            let _ = write!(out, "ByldShowRec{rec_id}(&({}))", self.code(value));
            return Ok(());
        }
        out.push_str(self.code(value));
        Ok(())
    }

    fn mark_copied_record(&mut self, rec_id: usize) {
        if self.copied_records.insert(rec_id) {
            let fields: Vec<Kind> = self.records[rec_id]
                .fields
                .iter()
                .map(|(_, k)| *k)
                .collect();
            for kind in fields {
                match kind {
                    Kind::Str => self.uses_copy_str = true,
                    Kind::Record(inner) => self.mark_copied_record(inner),
                    Kind::Int | Kind::Bool => {}
                }
            }
        }
    }

    fn mark_shown_record(&mut self, rec_id: usize, span: Span) {
        self.shown_record_spans.push((rec_id, span));
        if self.shown_records.insert(rec_id) {
            let nested: Vec<usize> = self.records[rec_id]
                .fields
                .iter()
                .filter_map(|(_, k)| match k {
                    Kind::Record(inner) => Some(*inner),
                    _ => None,
                })
                .collect();
            for inner in nested {
                self.mark_shown_record(inner, span);
            }
        }
    }

    /// Format a typed scalar value with an interpolation spec via the shared
    /// private helper, emitting that helper only when used.
    fn write_format_arg(&mut self, value: Value, spec: NumFormat, out: &mut String) {
        self.uses_format = true;
        let code = &self.codes[value.code];
        let _ = write!(out, "byld_format(");
        match value.kind {
            Kind::Int => {
                let _ = write!(out, "ByldArg::Int({code})");
            }
            Kind::Bool => {
                let _ = write!(out, "ByldArg::Bool({code})");
            }
            Kind::Str => {
                let _ = write!(out, "ByldArg::Str(&{code})");
            }
            Kind::Record(_) => {
                out.push_str("ByldArg::Str(\"\")");
            }
        }
        let _ = write!(
            out,
            ", ByldSpec {{ group: {}, decimals: {:?}, width: {:?}, zero: {}, align: {:?}, fill: {:?}, percent: {} }})",
            spec.group, spec.decimals, spec.width, spec.zero, spec.align, spec.fill, spec.percent
        );
    }

    fn specialize(
        &mut self,
        constant: bool,
        index: usize,
        kinds: Vec<Kind>,
        expr: &Expr,
    ) -> Result<usize, Failure> {
        let key = (constant, index, kinds);
        if let Some(id) = self.cache.get(&key) {
            return Ok(*id);
        }
        let error = (expr.span(), "unsupported or recursive helper");
        if !self.active.insert((constant, index)) {
            return Err(error);
        }
        let result = self.emit_helper(constant, index, &key.2, expr);
        self.active.remove(&(constant, index));
        let (kind, body_val, params) = result?;
        let id = self.emitted.len();
        let mut code = format!(
            "#[allow(dead_code, unused_parens)]\nfn byld_scalar_{id}({params}) -> {} {{ ",
            self.rust_type(kind)
        );
        code.push_str(&self.owned(body_val));
        code.push_str(" }\n");
        self.emitted.push((kind, code));
        self.cache.insert(key, id);
        Ok(id)
    }

    fn emit_helper(
        &mut self,
        constant: bool,
        index: usize,
        kinds: &[Kind],
        expr: &Expr,
    ) -> Result<(Kind, Value, String), Failure> {
        let error = (expr.span(), "unsupported helper signature");
        let mut scope = Scope::new();
        let mut params = Vec::new();
        let (body, ret) = if constant {
            let decl = &self.root.consts[index];
            (&decl.init, decl.ty.as_ref())
        } else {
            let decl = &self.root.helpers[index];
            if decl.params.len() != kinds.len() {
                return Err(error);
            }
            for (i, (param, kind)) in decl.params.iter().zip(kinds).enumerate() {
                if param.bind || param.optional {
                    return Err(error);
                }
                if let Some(ty) = param.ty.as_ref()
                    && self.kind_from_type(ty)? != *kind
                {
                    return Err(error);
                }
                let code = format!("_arg_{i}");
                params.push(format!("{code}: {}", self.rust_type(*kind)));
                let val = self.place(*kind, code);
                scope.insert(Cow::Borrowed(&param.name), val);
            }
            (&decl.body, decl.ret.as_ref())
        };
        let expected = ret.map(|ty| self.kind_from_type(ty)).transpose()?;
        let value = self.compile_in(body, &scope, &Lists::new(), expected)?;
        if let Some(expected_kind) = expected
            && expected_kind != value.kind
        {
            return Err(error);
        }
        Ok((value.kind, value, params.join(", ")))
    }
}

pub(super) fn list_show_name(elem: Kind) -> String {
    match elem {
        Kind::Str => "ByldShowListStr".to_owned(),
        Kind::Record(id) => format!("ByldShowListRec{id}"),
        Kind::Int => "ByldShowListInt".to_owned(),
        Kind::Bool => "ByldShowListBool".to_owned(),
    }
}

pub(super) fn is_const_record_item(expr: &Expr) -> bool {
    match expr {
        Expr::IntLit(..) => true,
        Expr::Ident(name, _) => matches!(name.as_str(), "true" | "false"),
        Expr::Unary {
            op: UnOp::Neg, rhs, ..
        } => matches!(rhs.as_ref(), Expr::IntLit(..)),
        Expr::Unary {
            op: UnOp::Not, rhs, ..
        } => is_const_record_item(rhs),
        Expr::StrLit(parts, _) => parts.iter().all(|p| matches!(p, StrPart::Text(_))),
        Expr::Record {
            fields,
            spread: None,
            ..
        } => fields.iter().all(|(_, v)| is_const_record_item(v)),
        _ => false,
    }
}

fn qualified(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Ident(name, _) => Some(name.as_str().to_owned()),
        Expr::Member { base, field, .. } => {
            Some(format!("{}.{}", qualified(base)?, field.as_str()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::ast::Member;

    fn view(source: &str) -> ViewDecl {
        let parsed = crate::parser::parse(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        parsed.views.into_iter().next().expect("view")
    }

    fn initializer(view: &ViewDecl) -> &Expr {
        match &view.body[0] {
            Member::Let { init, .. } => init,
            other => panic!("expected let, got {other:?}"),
        }
    }

    #[test]
    fn boolean_and_ternary_are_typed() {
        let view = view("View Main() { let result = (true && !false) ? 1 : 2 }");
        let mut expressions = Expressions::new(&view);
        let value = expressions
            .compile(initializer(&view), &Scope::new())
            .expect("scalar");
        assert_eq!(value.kind, Kind::Int);
        assert!(expressions.code(value).contains("&&"));
        assert!(expressions.code(value).contains("if "));
    }

    #[test]
    fn integer_division_handles_zero() {
        let view = view("View Main() { let result = 7 / 0 }");
        let mut expressions = Expressions::new(&view);
        let value = expressions
            .compile(initializer(&view), &Scope::new())
            .expect("scalar");
        assert!(expressions.code(value).contains("if rhs == 0"));
    }

    #[test]
    fn scoped_names_do_not_become_rust_identifiers() {
        let view = view("View Main() { let result = count + 1 }");
        let mut scope = Scope::new();
        let mut expressions = Expressions::new(&view);
        let slot = expressions.place(Kind::Int, "state[0]");
        scope.insert(Cow::Owned(Symbol::intern("count")), slot);
        let value = expressions
            .compile(initializer(&view), &scope)
            .expect("scalar");
        assert!(expressions.code(value).contains("state[0]"));
        assert!(!expressions.code(value).contains("count"));
    }

    #[test]
    fn helpers_are_shared() {
        let view = view(
            "fn twice(n: Int) -> Int => n * 2\nView Main() { let result = twice(1) + twice(2) }",
        );
        let mut expressions = Expressions::new(&view);
        let value = expressions
            .compile(initializer(&view), &Scope::new())
            .expect("scalar");
        assert_eq!(expressions.code(value).matches("byld_scalar_0(").count(), 2);
        assert_eq!(
            expressions.functions().matches("fn byld_scalar_0(").count(),
            1
        );
    }

    #[test]
    fn format_helper_is_requested_only_for_formatted_interpolations() {
        let plain = view(r#"View Main() { let result = "x={1}" }"#);
        let mut expressions = Expressions::new(&plain);
        expressions
            .compile(initializer(&plain), &Scope::new())
            .expect("plain");
        assert!(!expressions.uses_format());

        let formatted = view(r#"View Main() { let result = "x={1:.2}" }"#);
        let mut expressions = Expressions::new(&formatted);
        let value = expressions
            .compile(initializer(&formatted), &Scope::new())
            .expect("formatted");
        assert!(expressions.uses_format());
        assert!(expressions.code(value).contains("byld_format("));
    }
}
