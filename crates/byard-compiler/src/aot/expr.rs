//! Scalar expressions and pure helpers for native lowering.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use super::Failure;
use crate::Span;
use crate::parser::ast::{BinOp, Expr, NumFormat, StrPart, Type, UnOp, ViewDecl};
use crate::symbol::Symbol;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ElemKind {
    Int,
    Float,
    Bool,
    Str,
    Record(usize),
}

impl ElemKind {
    pub(super) fn to_kind(self) -> Kind {
        match self {
            Self::Int => Kind::Int,
            Self::Float => Kind::Float,
            Self::Bool => Kind::Bool,
            Self::Str => Kind::Str,
            Self::Record(id) => Kind::Record(id),
        }
    }

    pub(super) fn from_kind(kind: Kind) -> Option<Self> {
        match kind {
            Kind::Int => Some(Self::Int),
            Kind::Float => Some(Self::Float),
            Kind::Bool => Some(Self::Bool),
            Kind::Str => Some(Self::Str),
            Kind::Record(id) => Some(Self::Record(id)),
            Kind::List(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    Int,
    Float,
    Bool,
    Str,
    Record(usize),
    List(ElemKind),
}

impl Kind {
    pub(super) fn is_scalar(self) -> bool {
        matches!(self, Self::Int | Self::Float | Self::Bool | Self::Str)
    }

    pub(super) fn is_numeric(self) -> bool {
        matches!(self, Self::Int | Self::Float)
    }

    pub(super) fn from_scalar_type(ty: &Type) -> Option<Self> {
        match ty {
            Type::Named { name, args, .. } if args.is_empty() => match name.as_str() {
                "Int" => Some(Self::Int),
                "Float" => Some(Self::Float),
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
    /// The code evaluates to `Option<T>` (e.g. a dynamic list index, `get`,
    /// `first`, `last`, `min`, `max`), matching the interpreter's `Value::Unit`
    /// fallback when absent.
    pub optional: bool,
}

#[derive(Clone, Copy)]
enum Slot {
    Value(Value),
    Local(usize),
}

pub(super) type Scope<'a> = HashMap<Cow<'a, Symbol>, Value>;

const HELPER_FORMAT: u16 = 1 << 0;
const HELPER_COPY_STR: u16 = 1 << 1;
const HELPER_SHOW_OPT: u16 = 1 << 2;
const HELPER_FLOAT_EQ: u16 = 1 << 3;
const HELPER_LIST_FLOAT_EQ: u16 = 1 << 4;
const HELPER_LIST_FLOAT_SAME_BITS: u16 = 1 << 5;
const HELPER_FLOAT_TO_INT: u16 = 1 << 6;
const HELPER_TEXT_TO_INT: u16 = 1 << 7;
const HELPER_TEXT_TO_FLOAT: u16 = 1 << 8;

pub(super) struct Expressions<'a> {
    root: &'a ViewDecl,
    codes: Vec<String>,
    // A helper is specialized once for each set of argument types.
    emitted: Vec<(Kind, bool, String)>,
    cache: HashMap<(bool, usize, Vec<Kind>), usize>,
    active: HashSet<(bool, usize)>,
    records: Vec<RecordInfo<'a>>,
    record_names: HashMap<&'a str, usize>,
    active_records: HashSet<&'a str>,
    reordered_records: HashSet<usize>,
    shown_records: HashSet<usize>,
    shown_lists: HashSet<ElemKind>,
    shown_record_spans: Vec<(usize, Span)>,
    copied_records: HashSet<usize>,
    copied_lists: HashSet<ElemKind>,
    statics: Vec<String>,
    depth: usize,
    nodes: usize,
    generated_bytes: usize,
    helpers: u16,
    same_bits_records: HashSet<usize>,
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
            copied_lists: HashSet::new(),
            statics: Vec::new(),
            depth: 0,
            nodes: 0,
            generated_bytes: 0,
            helpers: 0,
            same_bits_records: HashSet::new(),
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
            optional: false,
        }
    }

    pub fn value_opt(&mut self, kind: Kind, code: impl Into<String>) -> Value {
        let id = self.codes.len();
        self.codes.push(code.into());
        Value {
            kind,
            code: id,
            place: false,
            optional: true,
        }
    }

    pub fn place(&mut self, kind: Kind, code: impl Into<String>) -> Value {
        let id = self.codes.len();
        self.codes.push(code.into());
        Value {
            kind,
            code: id,
            place: true,
            optional: false,
        }
    }

    pub fn place_opt(&mut self, kind: Kind, code: impl Into<String>) -> Value {
        let id = self.codes.len();
        self.codes.push(code.into());
        Value {
            kind,
            code: id,
            place: true,
            optional: true,
        }
    }

    /// Code that yields an owned value. Reading text, records, or lists from a
    /// place uses the generated copy helper so borrowed storage never allocates.
    pub fn owned(&mut self, value: Value) -> Cow<'_, str> {
        if value.place {
            if value.optional {
                match value.kind {
                    Kind::Str => {
                        self.helpers |= HELPER_COPY_STR;
                        let code = &self.codes[value.code];
                        return Cow::Owned(format!("({code}).as_ref().map(byld_copy_str)"));
                    }
                    Kind::Record(rec_id) => {
                        self.mark_copied_record(rec_id);
                        let code = &self.codes[value.code];
                        return Cow::Owned(format!("({code}).as_ref().map(byld_copy_rec{rec_id})"));
                    }
                    Kind::List(elem) => {
                        self.mark_copied_list(elem);
                        let helper = list_copy_name(elem);
                        let code = &self.codes[value.code];
                        return Cow::Owned(format!("({code}).as_ref().map({helper})"));
                    }
                    Kind::Int | Kind::Float | Kind::Bool => {}
                }
            } else {
                match value.kind {
                    Kind::Str => {
                        self.helpers |= HELPER_COPY_STR;
                        let code = &self.codes[value.code];
                        return Cow::Owned(format!("byld_copy_str(&({code}))"));
                    }
                    Kind::Record(rec_id) => {
                        self.mark_copied_record(rec_id);
                        let code = &self.codes[value.code];
                        return Cow::Owned(format!("byld_copy_rec{rec_id}(&({code}))"));
                    }
                    Kind::List(elem) => {
                        self.mark_copied_list(elem);
                        let helper = list_copy_name(elem);
                        let code = &self.codes[value.code];
                        return Cow::Owned(format!("{helper}(&({code}))"));
                    }
                    Kind::Int | Kind::Float | Kind::Bool => {}
                }
            }
        }
        Cow::Borrowed(&self.codes[value.code])
    }

    pub fn widen(&mut self, value: Value, expected: Option<Kind>) -> Value {
        if expected == Some(Kind::Float) && value.kind == Kind::Int {
            let code = &self.codes[value.code];
            if value.optional {
                let text = format!("({code}).map(|_v| _v as f64)");
                self.value_opt(Kind::Float, text)
            } else {
                let text = format!("(({code}) as f64)");
                self.value(Kind::Float, text)
            }
        } else {
            value
        }
    }

    pub fn uses_format(&self) -> bool {
        self.helpers & HELPER_FORMAT != 0
    }

    pub fn uses_copy_str(&self) -> bool {
        self.helpers & HELPER_COPY_STR != 0
    }

    pub fn uses_show_opt(&self) -> bool {
        self.helpers & HELPER_SHOW_OPT != 0
    }

    pub fn uses_float_eq(&self) -> bool {
        self.helpers & HELPER_FLOAT_EQ != 0
    }

    pub fn uses_list_float_eq(&self) -> bool {
        self.helpers & HELPER_LIST_FLOAT_EQ != 0
    }

    pub fn uses_list_float_same_bits(&self) -> bool {
        self.helpers & HELPER_LIST_FLOAT_SAME_BITS != 0
    }

    pub fn uses_float_to_int(&self) -> bool {
        self.helpers & HELPER_FLOAT_TO_INT != 0
    }

    pub fn uses_text_to_int(&self) -> bool {
        self.helpers & HELPER_TEXT_TO_INT != 0
    }

    pub fn uses_text_to_float(&self) -> bool {
        self.helpers & HELPER_TEXT_TO_FLOAT != 0
    }

    pub fn mark_list_float_same_bits(&mut self) {
        self.helpers |= HELPER_LIST_FLOAT_SAME_BITS;
    }

    pub fn same_bits_records(&self) -> &HashSet<usize> {
        &self.same_bits_records
    }

    pub fn mark_same_bits_record(&mut self, rec_id: usize) {
        if self.same_bits_records.insert(rec_id) {
            let kinds: Vec<Kind> = self.records[rec_id]
                .fields
                .iter()
                .map(|(_, k)| *k)
                .collect();
            for kind in kinds {
                match kind {
                    Kind::List(ElemKind::Float) => self.helpers |= HELPER_LIST_FLOAT_SAME_BITS,
                    Kind::Record(inner) | Kind::List(ElemKind::Record(inner))
                        if self.record_has_float(inner) =>
                    {
                        self.mark_same_bits_record(inner);
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn record_has_float(&self, rec_id: usize) -> bool {
        self.record_has_float_at(rec_id, 0)
    }

    fn record_has_float_at(&self, rec_id: usize, depth: usize) -> bool {
        if depth > 64 {
            return false;
        }
        self.records[rec_id]
            .fields
            .iter()
            .any(|(_, kind)| match kind {
                Kind::Float | Kind::List(ElemKind::Float) => true,
                Kind::Record(inner) | Kind::List(ElemKind::Record(inner)) => {
                    self.record_has_float_at(*inner, depth + 1)
                }
                _ => false,
            })
    }

    pub fn mark_show_opt(&mut self) {
        self.helpers |= HELPER_SHOW_OPT;
    }

    pub fn copied_records(&self) -> &HashSet<usize> {
        &self.copied_records
    }

    pub fn copied_lists(&self) -> &HashSet<ElemKind> {
        &self.copied_lists
    }

    pub fn statics(&self) -> &[String] {
        &self.statics
    }

    pub fn records(&self) -> &[RecordInfo<'a>] {
        &self.records
    }

    pub fn shown_records(&self) -> &HashSet<usize> {
        &self.shown_records
    }

    pub fn shown_lists(&self) -> &HashSet<ElemKind> {
        &self.shown_lists
    }

    pub fn rust_elem_type(&self, elem: ElemKind) -> String {
        match elem {
            ElemKind::Int => "i64".to_owned(),
            ElemKind::Float => "f64".to_owned(),
            ElemKind::Bool => "bool".to_owned(),
            ElemKind::Str => "Str".to_owned(),
            ElemKind::Record(id) => format!("ByldRec{id}"),
        }
    }

    pub fn rust_type(&self, kind: Kind) -> String {
        match kind {
            Kind::Int => "i64".to_owned(),
            Kind::Float => "f64".to_owned(),
            Kind::Bool => "bool".to_owned(),
            Kind::Str => "Str".to_owned(),
            Kind::Record(id) => format!("ByldRec{id}"),
            Kind::List(elem) => {
                format!("std::borrow::Cow<'static, [{}]>", self.rust_elem_type(elem))
            }
        }
    }

    pub fn rust_value_type(&self, kind: Kind, optional: bool) -> String {
        let base = self.rust_type(kind);
        if optional {
            format!("Option<{base}>")
        } else {
            base
        }
    }

    pub fn add_static_list(&mut self, elem: ElemKind, joined: &str, len: usize) -> String {
        let id = self.statics.len();
        let elem_ty = self.rust_elem_type(elem);
        self.statics.push(format!(
            "#[allow(dead_code)]\nstatic LIST_{id}: [{elem_ty}; {len}] = [{joined}];\n"
        ));
        format!("LIST_{id}")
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
        if name.as_str() == "List" {
            let elem = self.list_elem_from_type(ty)?;
            return Ok(Kind::List(elem));
        }
        if !args.is_empty() {
            return Err((*span, "unsupported native type"));
        }
        self.resolve_record_name(name.as_str(), *span)
            .map(Kind::Record)
    }

    pub fn list_elem_from_type(&mut self, ty: &Type) -> Result<ElemKind, Failure> {
        let Type::Named { name, args, span } = ty else {
            return Err((
                ty.span(),
                "expected a list of integers, booleans, strings or records",
            ));
        };
        if name.as_str() != "List" || args.len() != 1 {
            return Err((
                *span,
                "expected a list of integers, booleans, strings or records",
            ));
        }
        let elem = self.kind_from_type(&args[0])?;
        ElemKind::from_kind(elem).ok_or((args[0].span(), "nested lists are not supported"))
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
        if self.record_has_float(id) {
            let field_kinds: Vec<Kind> = self.records[id].fields.iter().map(|(_, k)| *k).collect();
            for kind in field_kinds {
                match kind {
                    Kind::Float => self.helpers |= HELPER_FLOAT_EQ,
                    Kind::List(ElemKind::Float) => {
                        self.helpers |= HELPER_FLOAT_EQ | HELPER_LIST_FLOAT_EQ;
                    }
                    _ => {}
                }
            }
        }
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
                Kind::Record(inner) | Kind::List(ElemKind::Record(inner)) => {
                    self.contains_reordered(*inner, depth + 1)
                }
                _ => false,
            })
    }

    pub fn functions(&self) -> String {
        self.emitted
            .iter()
            .map(|(_, _, code)| code.as_str())
            .collect()
    }

    #[cfg(test)]
    pub fn compile(&mut self, expr: &Expr, scope: &Scope<'_>) -> Result<Value, Failure> {
        self.compile_in(expr, scope, None)
    }

    pub fn compile_in(
        &mut self,
        expr: &Expr,
        scope: &Scope<'_>,
        expected: Option<Kind>,
    ) -> Result<Value, Failure> {
        if self.depth >= 128 || self.nodes >= 100_000 {
            return Err((expr.span(), "expression exceeds the compilation limit"));
        }
        self.depth += 1;
        self.nodes += 1;
        let result = self.compile_inner(expr, scope, expected).and_then(|value| {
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
        expected: Option<Kind>,
    ) -> Result<Value, Failure> {
        let error = (expr.span(), "unsupported native expression");
        match expr {
            Expr::IntLit(n, _) => Ok(self.value(Kind::Int, format!("({n}_i64)"))),
            Expr::FloatLit(f, _) => Ok(self.value(Kind::Float, float_literal(*f))),
            Expr::StrLit(parts, _) => self.text(parts, scope),
            Expr::Array(items, span) => self.compile_array(items, *span, scope, expected),
            Expr::Index { base, index, span } => self.compile_index(base, index, *span, scope),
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
                let base_val = self.compile_in(base, scope, None)?;
                self.field_access(base_val, field.as_str(), *span)
            }
            Expr::Record {
                fields,
                spread,
                span,
            } => self.compile_record(fields, spread.as_deref(), *span, scope, expected),
            Expr::Unary { op, rhs, .. } => {
                let value = self.compile_in(rhs, scope, None)?;
                let code = self.code(value);
                match (op, value.kind) {
                    (UnOp::Not, Kind::Bool) => {
                        if value.optional {
                            Ok(self.value_opt(Kind::Bool, format!("({code}).map(|_v| !_v)")))
                        } else {
                            Ok(self.value(Kind::Bool, format!("(!({code}))")))
                        }
                    }
                    (UnOp::Neg, Kind::Int) => {
                        let method = if self.root.editions.at(expr.span()).saturates() {
                            "saturating_neg"
                        } else {
                            "wrapping_neg"
                        };
                        if value.optional {
                            Ok(self
                                .value_opt(Kind::Int, format!("({code}).map(|_v| _v.{method}())")))
                        } else {
                            Ok(self.value(Kind::Int, format!("({code}).{method}()")))
                        }
                    }
                    (UnOp::Neg, Kind::Float) => {
                        if value.optional {
                            Ok(self.value_opt(Kind::Float, format!("({code}).map(|_v| -_v)")))
                        } else {
                            Ok(self.value(Kind::Float, format!("(-({code}))")))
                        }
                    }
                    _ => Err(error),
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                self.compile_binary(*op, lhs, rhs, expr.span(), scope, expected)
            }
            Expr::Ternary {
                cond, then, els, ..
            } => {
                let cond = self.compile_in(cond, scope, None)?;
                let mut yes = self.compile_in(then, scope, expected)?;
                let mut no = self.compile_in(els, scope, expected.or(Some(yes.kind)))?;
                if cond.kind != Kind::Bool {
                    return Err(error);
                }
                if yes.kind.is_numeric() && no.kind.is_numeric() && yes.kind != no.kind {
                    yes = self.widen(yes, Some(Kind::Float));
                    no = self.widen(no, Some(Kind::Float));
                }
                if yes.kind != no.kind {
                    return Err(error);
                }
                let any_opt = yes.optional || no.optional;
                let mut text = String::from("(if ");
                if cond.optional {
                    let _ = write!(text, "matches!({}, Some(true))", self.code(cond));
                } else {
                    text.push_str(self.code(cond));
                }
                text.push_str(" { ");
                if any_opt && !yes.optional {
                    text.push_str("Some(");
                    text.push_str(&self.owned(yes));
                    text.push(')');
                } else {
                    text.push_str(&self.owned(yes));
                }
                text.push_str(" } else { ");
                if any_opt && !no.optional {
                    text.push_str("Some(");
                    text.push_str(&self.owned(no));
                    text.push(')');
                } else {
                    text.push_str(&self.owned(no));
                }
                text.push_str(" })");
                if any_opt {
                    Ok(self.value_opt(yes.kind, text))
                } else {
                    Ok(self.value(yes.kind, text))
                }
            }
            Expr::Call { callee, args, span } => {
                if let Expr::Member { base, field, .. } = callee.as_ref()
                    && let Some(result) =
                        self.compile_method(base, field.as_str(), args, *span, scope)?
                {
                    return Ok(result);
                }
                let name = qualified(callee).ok_or(error)?;
                if name == "__float" {
                    let [arg] = args.as_slice() else {
                        return Err(error);
                    };
                    let val = self.compile_in(&arg.value, scope, None)?;
                    return if val.kind.is_numeric() {
                        Ok(self.widen(val, Some(Kind::Float)))
                    } else {
                        Err(error)
                    };
                }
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
                    let val = self.compile_in(&arg.value, scope, param_expected)?;
                    let val = self.widen(val, param_expected);
                    if val.optional {
                        return Err((
                            arg.value.span(),
                            "optional or indexed value cannot be passed to a non-optional helper parameter",
                        ));
                    }
                    values.push(val);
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
                let (ret_kind, ret_opt, _) = self.emitted[id];
                if ret_opt {
                    Ok(self.value_opt(ret_kind, text))
                } else {
                    Ok(self.value(ret_kind, text))
                }
            }
            _ => Err(error),
        }
    }

    fn compile_binary(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        span: Span,
        scope: &Scope<'_>,
        expected: Option<Kind>,
    ) -> Result<Value, Failure> {
        let error = (span, "unsupported native expression");
        if op == BinOp::Otherwise {
            let mut left = self.compile_in(lhs, scope, expected)?;
            if !left.optional {
                return Ok(left);
            }
            let mut right = self.compile_in(rhs, scope, expected.or(Some(left.kind)))?;
            if left.kind.is_numeric() && right.kind.is_numeric() && left.kind != right.kind {
                left = self.widen(left, Some(Kind::Float));
                right = self.widen(right, Some(Kind::Float));
            }
            if left.kind != right.kind {
                return Err(error);
            }
            let mut text = String::from("(");
            text.push_str(&self.owned(left));
            if right.optional {
                text.push_str(").or_else(|| ");
            } else {
                text.push_str(").unwrap_or_else(|| ");
            }
            text.push_str(&self.owned(right));
            text.push(')');
            return if right.optional {
                Ok(self.value_opt(left.kind, text))
            } else {
                Ok(self.value(left.kind, text))
            };
        }
        let mut left = self.compile_in(lhs, scope, None)?;
        let mut right = self.compile_in(rhs, scope, None)?;
        // `Str + x` and `x + Str` format the scalar side, as the interpreter's
        // concatenation does.
        if op == BinOp::Add
            && (left.kind == Kind::Str || right.kind == Kind::Str)
            && left.kind.is_scalar()
            && right.kind.is_scalar()
        {
            if left.optional || right.optional {
                let mut text = String::from("match (");
                if left.optional {
                    text.push_str(&self.owned(left));
                } else {
                    text.push_str(self.code(left));
                }
                text.push_str(", ");
                if right.optional {
                    text.push_str(&self.owned(right));
                } else {
                    text.push_str(self.code(right));
                }
                let pattern = if left.optional && right.optional {
                    "(Some(_a), Some(_b))"
                } else if left.optional {
                    "(Some(_a), _b)"
                } else {
                    "(_a, Some(_b))"
                };
                let _ = write!(
                    text,
                    ") {{ {pattern} => Some(Str::Owned(format!(\"{{}}{{}}\", _a, _b))), _ => None }}"
                );
                return Ok(self.value_opt(Kind::Str, text));
            }
            let text = format!(
                "Str::Owned(format!(\"{{}}{{}}\", {}, {}))",
                self.code(left),
                self.code(right)
            );
            return Ok(self.value(Kind::Str, text));
        }
        // Mixed numeric promotion (Int <-> Float -> Float) for arithmetic and comparisons.
        if left.kind.is_numeric()
            && right.kind.is_numeric()
            && (left.kind == Kind::Float || right.kind == Kind::Float)
        {
            left = self.widen(left, Some(Kind::Float));
            right = self.widen(right, Some(Kind::Float));
            if matches!(
                op,
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem
            ) {
                let sym = match op {
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                    BinOp::Rem => "%",
                    _ => unreachable!(),
                };
                let body = if matches!(op, BinOp::Div | BinOp::Rem) {
                    format!("if _b == 0.0 {{ 0.0 }} else {{ _a {sym} _b }}")
                } else {
                    format!("(_a {sym} _b)")
                };
                if left.optional || right.optional {
                    let (a_pre, a_post) = if left.optional {
                        ("", "")
                    } else {
                        ("Some(", ")")
                    };
                    let (b_pre, b_post) = if right.optional {
                        ("", "")
                    } else {
                        ("Some(", ")")
                    };
                    return Ok(self.value_opt(
                        Kind::Float,
                        format!(
                            "match ({a_pre}{}{a_post}, {b_pre}{}{b_post}) {{ (Some(_a), Some(_b)) => Some({body}), _ => None }}",
                            self.code(left),
                            self.code(right),
                        ),
                    ));
                }
                let text = format!(
                    "{{ let _a: f64 = {}; let _b: f64 = {}; {body} }}",
                    self.code(left),
                    self.code(right)
                );
                return Ok(self.value(Kind::Float, text));
            }
            if matches!(
                op,
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
            ) {
                // Match interpreter eval_compare: when partial_cmp returns None (NaN),
                // every comparison including `!=` yields false.
                let cmp_expr = match op {
                    BinOp::Eq => "_a == _b",
                    BinOp::Ne => "!_a.is_nan() && !_b.is_nan() && _a != _b",
                    BinOp::Lt => "_a < _b",
                    BinOp::Le => "_a <= _b",
                    BinOp::Gt => "_a > _b",
                    BinOp::Ge => "_a >= _b",
                    _ => unreachable!(),
                };
                if left.optional || right.optional {
                    let (a_pre, a_post) = if left.optional {
                        ("", "")
                    } else {
                        ("Some(", ")")
                    };
                    let (b_pre, b_post) = if right.optional {
                        ("", "")
                    } else {
                        ("Some(", ")")
                    };
                    let none_arm = match op {
                        BinOp::Eq => "(None, None) => true, _ => false",
                        BinOp::Ne => "(None, None) => false, _ => true",
                        _ => "_ => false",
                    };
                    return Ok(self.value(
                        Kind::Bool,
                        format!(
                            "match ({a_pre}{}{a_post}, {b_pre}{}{b_post}) {{ (Some(_a), Some(_b)) => {cmp_expr}, {none_arm} }}",
                            self.code(left),
                            self.code(right),
                        ),
                    ));
                }
                let text = format!(
                    "{{ let _a: f64 = {}; let _b: f64 = {}; {cmp_expr} }}",
                    self.code(left),
                    self.code(right)
                );
                return Ok(self.value(Kind::Bool, text));
            }
            return Err(error);
        }
        if left.kind != right.kind {
            return Err(error);
        }
        let kind = left.kind;
        if matches!(op, BinOp::Eq | BinOp::Ne) && kind == Kind::List(ElemKind::Float) {
            self.helpers |= HELPER_FLOAT_EQ | HELPER_LIST_FLOAT_EQ;
            let neg = if op == BinOp::Ne { "!" } else { "" };
            if left.optional || right.optional {
                let mut text = String::from("match (");
                if left.optional {
                    text.push_str(&self.owned(left));
                } else {
                    text.push_str("Some(");
                    text.push_str(&self.owned(left));
                    text.push(')');
                }
                text.push_str(", ");
                if right.optional {
                    text.push_str(&self.owned(right));
                } else {
                    text.push_str("Some(");
                    text.push_str(&self.owned(right));
                    text.push(')');
                }
                let (nn, other) = if op == BinOp::Ne {
                    ("false", "true")
                } else {
                    ("true", "false")
                };
                let _ = write!(
                    text,
                    ") {{ (Some(ref _a), Some(ref _b)) => {neg}byld_list_float_eq(_a, _b), (None, None) => {nn}, _ => {other} }}"
                );
                return Ok(self.value(Kind::Bool, text));
            }
            let l_bind = if left.place {
                format!(
                    "let _a: &std::borrow::Cow<'static, [f64]> = &({});",
                    self.code(left)
                )
            } else {
                format!(
                    "let _a: std::borrow::Cow<'static, [f64]> = {}; let _a = &_a;",
                    self.code(left)
                )
            };
            let r_bind = if right.place {
                format!(
                    "let _b: &std::borrow::Cow<'static, [f64]> = &({});",
                    self.code(right)
                )
            } else {
                format!(
                    "let _b: std::borrow::Cow<'static, [f64]> = {}; let _b = &_b;",
                    self.code(right)
                )
            };
            let text = format!("{{ {l_bind} {r_bind} {neg}byld_list_float_eq(_a, _b) }}");
            return Ok(self.value(Kind::Bool, text));
        }
        if op == BinOp::Add
            && let Kind::List(elem) = kind
        {
            if left.optional || right.optional {
                return Err(error);
            }
            let left_vec = self.vec_from_list(left, elem);
            let right_extend = if right.place {
                let iter = self.iter_copy_items(elem, right);
                format!("_v.extend({iter});")
            } else {
                format!("_v.extend(({}).into_owned());", self.code(right))
            };
            let elem_ty = self.rust_elem_type(elem);
            return Ok(self.value(
                kind,
                format!(
                    "{{ let mut _v = {left_vec}; {right_extend} std::borrow::Cow::<[{elem_ty}]>::Owned(_v) }}"
                ),
            ));
        }
        let saturates = self.root.editions.at(span).saturates();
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
            if left.optional || right.optional {
                let (a_pre, a_post) = if left.optional {
                    ("", "")
                } else {
                    ("Some(", ")")
                };
                let (b_pre, b_post) = if right.optional {
                    ("", "")
                } else {
                    ("Some(", ")")
                };
                return Ok(self.value_opt(
                    Kind::Int,
                    format!(
                        "match ({a_pre}{}{a_post}, {b_pre}{}{b_post}) {{ (Some(_a), Some(_b)) => Some(_a.{method}(_b)), _ => None }}",
                        self.code(left),
                        self.code(right),
                    ),
                ));
            }
            let text = format!("({}).{method}({})", self.code(left), self.code(right));
            return Ok(self.value(kind, text));
        }
        if matches!(op, BinOp::Div | BinOp::Rem) && kind == Kind::Int {
            let method = match op {
                BinOp::Div if saturates => "saturating_div",
                BinOp::Div => "wrapping_div",
                _ => "wrapping_rem",
            };
            if left.optional || right.optional {
                let (a_pre, a_post) = if left.optional {
                    ("", "")
                } else {
                    ("Some(", ")")
                };
                let (b_pre, b_post) = if right.optional {
                    ("", "")
                } else {
                    ("Some(", ")")
                };
                return Ok(self.value_opt(
                    Kind::Int,
                    format!(
                        "match ({a_pre}{}{a_post}, {b_pre}{}{b_post}) {{ (Some(_a), Some(_b)) => Some(if _b == 0 {{ 0 }} else {{ _a.{method}(_b) }}), _ => None }}",
                        self.code(left),
                        self.code(right),
                    ),
                ));
            }
            let text = format!(
                "{{ let lhs: i64 = {}; let rhs: i64 = {}; if rhs == 0 {{ 0 }} else {{ lhs.{method}(rhs) }} }}",
                self.code(left),
                self.code(right)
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
            BinOp::And if kind == Kind::Bool && !left.optional && !right.optional => "&&",
            BinOp::Or if kind == Kind::Bool && !left.optional && !right.optional => "||",
            _ => return Err(error),
        };
        if left.optional || right.optional {
            let eq = matches!(op, BinOp::Eq | BinOp::Ne);
            let mut text = if eq {
                String::from("((")
            } else {
                String::from("matches!((")
            };
            if left.optional {
                text.push_str(&self.owned(left));
            } else {
                text.push_str("Some(");
                text.push_str(&self.owned(left));
                text.push(')');
            }
            if eq {
                let _ = write!(text, ") {operator} (");
            } else {
                text.push_str(", ");
            }
            if right.optional {
                text.push_str(&self.owned(right));
            } else {
                text.push_str("Some(");
                text.push_str(&self.owned(right));
                text.push(')');
            }
            if eq {
                text.push_str("))");
            } else {
                // In the interpreter, ordering against `Unit` is always `false`.
                let _ = write!(text, "), (Some(_a), Some(_b)) if _a {operator} _b)");
            }
            return Ok(self.value(Kind::Bool, text));
        }
        let text = format!("(({}) {operator} ({}))", self.code(left), self.code(right));
        Ok(self.value(Kind::Bool, text))
    }

    pub(super) fn compile_array(
        &mut self,
        items: &[Expr],
        span: Span,
        scope: &Scope<'_>,
        expected: Option<Kind>,
    ) -> Result<Value, Failure> {
        let all_const = items.iter().all(is_const_item);
        let elem = match expected {
            Some(Kind::List(elem)) => elem,
            Some(_) => return Err((span, "expected a different native type")),
            None => {
                let Some(first) = items.first() else {
                    return Err((span, "empty list needs a type annotation"));
                };
                let first_val = self.compile_in(first, scope, None)?;
                if first_val.optional {
                    return Err((first.span(), "lists of optional values are not supported"));
                }
                if first_val.kind == Kind::Int {
                    let mut compiled = Vec::with_capacity(items.len());
                    compiled.push(first_val);
                    let mut has_float = false;
                    for item in &items[1..] {
                        let val = self.compile_in(item, scope, None)?;
                        if val.optional {
                            return Err((
                                item.span(),
                                "lists of optional values are not supported",
                            ));
                        }
                        if val.kind == Kind::Float {
                            has_float = true;
                        } else if val.kind != Kind::Int {
                            return Err((item.span(), "list elements must have the same type"));
                        }
                        compiled.push(val);
                    }
                    let elem = if has_float {
                        ElemKind::Float
                    } else {
                        ElemKind::Int
                    };
                    let elem_kind = elem.to_kind();
                    let mut joined = String::new();
                    for (i, val) in compiled.into_iter().enumerate() {
                        let val = self.widen(val, Some(elem_kind));
                        if i > 0 {
                            joined.push_str(", ");
                        }
                        joined.push_str(&self.owned(val));
                    }
                    return if all_const {
                        let list_name = self.add_static_list(elem, &joined, items.len());
                        Ok(self.value(
                            Kind::List(elem),
                            format!("std::borrow::Cow::Borrowed(&{list_name})"),
                        ))
                    } else {
                        let elem_ty = self.rust_elem_type(elem);
                        Ok(self.value(
                            Kind::List(elem),
                            format!("std::borrow::Cow::<[{elem_ty}]>::Owned(vec![{joined}])"),
                        ))
                    };
                }
                ElemKind::from_kind(first_val.kind)
                    .ok_or((first.span(), "nested lists are not supported"))?
            }
        };
        let elem_kind = elem.to_kind();
        if items.is_empty() {
            let elem_ty = self.rust_elem_type(elem);
            return Ok(self.value(
                Kind::List(elem),
                format!("std::borrow::Cow::<[{elem_ty}]>::Borrowed(&[])"),
            ));
        }
        let mut joined = String::new();
        for (i, item) in items.iter().enumerate() {
            let val = self.compile_in(item, scope, Some(elem_kind))?;
            let val = self.widen(val, Some(elem_kind));
            if val.kind != elem_kind {
                return Err((item.span(), "list elements must have the same type"));
            }
            if val.optional {
                return Err((item.span(), "lists of optional values are not supported"));
            }
            if i > 0 {
                joined.push_str(", ");
            }
            joined.push_str(&self.owned(val));
        }
        if all_const {
            let list_name = self.add_static_list(elem, &joined, items.len());
            Ok(self.value(
                Kind::List(elem),
                format!("std::borrow::Cow::Borrowed(&{list_name})"),
            ))
        } else {
            let elem_ty = self.rust_elem_type(elem);
            Ok(self.value(
                Kind::List(elem),
                format!("std::borrow::Cow::<[{elem_ty}]>::Owned(vec![{joined}])"),
            ))
        }
    }

    fn compile_index(
        &mut self,
        base: &Expr,
        index: &Expr,
        span: Span,
        scope: &Scope<'_>,
    ) -> Result<Value, Failure> {
        let base_val = self.compile_in(base, scope, None)?;
        let Kind::List(elem) = base_val.kind else {
            return Err((span, "expected a list to index"));
        };
        let idx = self.compile_in(index, scope, Some(Kind::Int))?;
        if idx.kind != Kind::Int || idx.optional {
            return Err((index.span(), "expected an integer list index"));
        }
        let copy_item = self.copy_item_expr(elem, "_v");
        let code = if base_val.optional {
            format!(
                "({base}).as_ref().and_then(|_l| usize::try_from({idx}).ok().and_then(|_i| _l.get(_i).map(|_v| {copy_item})))",
                base = self.code(base_val),
                idx = self.code(idx),
            )
        } else if base_val.place {
            format!(
                "usize::try_from({idx}).ok().and_then(|_i| ({base}).get(_i).map(|_v| {copy_item}))",
                base = self.code(base_val),
                idx = self.code(idx),
            )
        } else {
            format!(
                "{{ let _l = {base}; usize::try_from({idx}).ok().and_then(|_i| _l.get(_i).map(|_v| {copy_item})) }}",
                base = self.code(base_val),
                idx = self.code(idx),
            )
        };
        Ok(self.value_opt(elem.to_kind(), code))
    }

    fn compile_method(
        &mut self,
        base: &Expr,
        method: &str,
        args: &[crate::parser::ast::Arg],
        span: Span,
        scope: &Scope<'_>,
    ) -> Result<Option<Value>, Failure> {
        let is_scalar_method = matches!(
            method,
            "abs"
                | "round"
                | "floor"
                | "ceil"
                | "sin"
                | "cos"
                | "sqrt"
                | "atan2"
                | "toFloat"
                | "toInt"
        );
        let is_list_method = matches!(
            method,
            "push"
                | "removeAt"
                | "insertAt"
                | "updateAt"
                | "reverse"
                | "take"
                | "skip"
                | "slice"
                | "sort"
                | "unique"
                | "contains"
                | "indexOf"
                | "sum"
                | "join"
                | "get"
                | "first"
                | "last"
                | "min"
                | "max"
        );
        if !is_scalar_method && !is_list_method {
            return Ok(None);
        }
        if args.iter().any(|arg| arg.name.is_some() || arg.bind) {
            return Err((span, "unsupported method argument"));
        }
        let base_val = self.compile_in(base, scope, None)?;
        if is_scalar_method || (matches!(method, "min" | "max") && !args.is_empty()) {
            return self.compile_scalar_method(base_val, method, args, span, scope);
        }
        let Kind::List(elem) = base_val.kind else {
            return Err((span, "unsupported native method"));
        };
        if base_val.optional {
            return Err((base.span(), "cannot call method on an optional list"));
        }
        let elem_kind = elem.to_kind();
        let elem_ty = self.rust_elem_type(elem);
        let err = (span, "unsupported list method call");
        let need_concrete = |v: Value, s: Span| {
            if v.optional {
                Err((s, "optional value is not supported as a method argument"))
            } else {
                Ok(v)
            }
        };
        let value = match method {
            "push" => {
                let [arg] = args else { return Err(err) };
                let item = self.compile_in(&arg.value, scope, Some(elem_kind))?;
                let item = need_concrete(self.widen(item, Some(elem_kind)), arg.value.span())?;
                if item.kind != elem_kind {
                    return Err(err);
                }
                let mut text = String::from("{ let _item = ");
                text.push_str(&self.owned(item));
                let vec_code = self.vec_from_list(base_val, elem);
                let _ = write!(
                    text,
                    "; let mut _v = {vec_code}; _v.push(_item); std::borrow::Cow::<[{elem_ty}]>::Owned(_v) }}"
                );
                self.value(Kind::List(elem), text)
            }
            "removeAt" => {
                let [arg] = args else { return Err(err) };
                let idx = need_concrete(
                    self.compile_in(&arg.value, scope, Some(Kind::Int))?,
                    arg.value.span(),
                )?;
                if idx.kind != Kind::Int {
                    return Err(err);
                }
                let vec_code = self.vec_from_list(base_val, elem);
                self.value(
                    Kind::List(elem),
                    format!(
                        "{{ let _i = {}; let mut _v = {vec_code}; if let Ok(_i) = usize::try_from(_i) && _i < _v.len() {{ _v.remove(_i); }} std::borrow::Cow::<[{elem_ty}]>::Owned(_v) }}",
                        self.code(idx)
                    ),
                )
            }
            "insertAt" => {
                let [idx_arg, item_arg] = args else {
                    return Err(err);
                };
                let idx = need_concrete(
                    self.compile_in(&idx_arg.value, scope, Some(Kind::Int))?,
                    idx_arg.value.span(),
                )?;
                let item = self.compile_in(&item_arg.value, scope, Some(elem_kind))?;
                let item = need_concrete(self.widen(item, Some(elem_kind)), item_arg.value.span())?;
                if idx.kind != Kind::Int || item.kind != elem_kind {
                    return Err(err);
                }
                let mut text = format!("{{ let _i = {}; let _item = ", self.code(idx));
                text.push_str(&self.owned(item));
                let vec_code = self.vec_from_list(base_val, elem);
                let _ = write!(
                    text,
                    "; let mut _v = {vec_code}; if let Ok(_i) = usize::try_from(_i) && _i <= _v.len() {{ _v.insert(_i, _item); }} std::borrow::Cow::<[{elem_ty}]>::Owned(_v) }}"
                );
                self.value(Kind::List(elem), text)
            }
            "updateAt" => {
                let [idx_arg, item_arg] = args else {
                    return Err(err);
                };
                let idx = need_concrete(
                    self.compile_in(&idx_arg.value, scope, Some(Kind::Int))?,
                    idx_arg.value.span(),
                )?;
                let item = self.compile_in(&item_arg.value, scope, Some(elem_kind))?;
                let item = need_concrete(self.widen(item, Some(elem_kind)), item_arg.value.span())?;
                if idx.kind != Kind::Int || item.kind != elem_kind {
                    return Err(err);
                }
                let mut text = format!("{{ let _i = {}; let _item = ", self.code(idx));
                text.push_str(&self.owned(item));
                let vec_code = self.vec_from_list(base_val, elem);
                let _ = write!(
                    text,
                    "; let mut _v = {vec_code}; if let Ok(_i) = usize::try_from(_i) && _i < _v.len() {{ _v[_i] = _item; }} std::borrow::Cow::<[{elem_ty}]>::Owned(_v) }}"
                );
                self.value(Kind::List(elem), text)
            }
            "reverse" => {
                if !args.is_empty() {
                    return Err(err);
                }
                let vec_code = self.vec_from_list(base_val, elem);
                self.value(
                    Kind::List(elem),
                    format!(
                        "{{ let mut _v = {vec_code}; _v.reverse(); std::borrow::Cow::<[{elem_ty}]>::Owned(_v) }}"
                    ),
                )
            }
            "sort" => {
                if !args.is_empty() {
                    return Err(err);
                }
                let vec_code = self.vec_from_list(base_val, elem);
                let cmp = match elem {
                    ElemKind::Record(_) => "std::cmp::Ordering::Equal",
                    ElemKind::Float => "_a.total_cmp(_b)",
                    _ => "_a.cmp(_b)",
                };
                self.value(
                    Kind::List(elem),
                    format!(
                        "{{ let mut _v = {vec_code}; _v.sort_by(|_a, _b| {cmp}); std::borrow::Cow::<[{elem_ty}]>::Owned(_v) }}"
                    ),
                )
            }
            "take" | "skip" => {
                let [arg] = args else { return Err(err) };
                let n = need_concrete(
                    self.compile_in(&arg.value, scope, Some(Kind::Int))?,
                    arg.value.span(),
                )?;
                if n.kind != Kind::Int {
                    return Err(err);
                }
                let copy_item = self.copy_item_expr(elem, "_v");
                let bind = self.bind_borrowed_list(base_val);
                let iter_method = if method == "take" { "take" } else { "skip" };
                self.value(
                    Kind::List(elem),
                    format!(
                        "{{ let _n = usize::try_from(({}).max(0)).unwrap_or(usize::MAX); {bind} std::borrow::Cow::<[{elem_ty}]>::Owned(_xs.iter().{iter_method}(_n).map(|_v| {copy_item}).collect()) }}",
                        self.code(n)
                    ),
                )
            }
            "slice" => {
                let (start_arg, end_arg) = match args {
                    [a] => (a, None),
                    [a, b] => (a, Some(b)),
                    _ => return Err(err),
                };
                let start = need_concrete(
                    self.compile_in(&start_arg.value, scope, Some(Kind::Int))?,
                    start_arg.value.span(),
                )?;
                if start.kind != Kind::Int {
                    return Err(err);
                }
                let end_val = if let Some(b) = end_arg {
                    let end = need_concrete(
                        self.compile_in(&b.value, scope, Some(Kind::Int))?,
                        b.value.span(),
                    )?;
                    if end.kind != Kind::Int {
                        return Err(err);
                    }
                    Some(end)
                } else {
                    None
                };
                let copy_item = self.copy_item_expr(elem, "_v");
                let bind = self.bind_borrowed_list(base_val);
                let end_stmt = match end_val {
                    Some(end) => format!(
                        "let _b = usize::try_from(({}).max(0)).unwrap_or(_len).min(_len).max(_a);",
                        self.code(end)
                    ),
                    None => "let _b = _len;".to_owned(),
                };
                self.value(
                    Kind::List(elem),
                    format!(
                        "{{ {bind} let _len = _xs.len(); let _a = usize::try_from(({}).max(0)).unwrap_or(_len).min(_len); {end_stmt} std::borrow::Cow::<[{elem_ty}]>::Owned(_xs[_a.._b].iter().map(|_v| {copy_item}).collect()) }}",
                        self.code(start)
                    ),
                )
            }
            "unique" => {
                if !args.is_empty() {
                    return Err(err);
                }
                let bind = self.bind_borrowed_list(base_val);
                let copy_item = self.copy_item_expr(elem, "_v");
                let eq_check = if elem == ElemKind::Float {
                    self.helpers |= HELPER_FLOAT_EQ;
                    "byld_float_eq(*_y, *_v)"
                } else {
                    "_y == _v"
                };
                self.value(
                    Kind::List(elem),
                    format!(
                        "{{ {bind} let mut _out = Vec::new(); for _v in _xs.iter() {{ if !_out.iter().any(|_y| {eq_check}) {{ _out.push({copy_item}); }} }} std::borrow::Cow::<[{elem_ty}]>::Owned(_out) }}"
                    ),
                )
            }
            "contains" => {
                let [arg] = args else { return Err(err) };
                let needle = self.compile_in(&arg.value, scope, Some(elem_kind))?;
                let needle = need_concrete(self.widen(needle, Some(elem_kind)), arg.value.span())?;
                if needle.kind != elem_kind {
                    return Err(err);
                }
                let mut text = String::from("{ let _needle = ");
                text.push_str(&self.owned(needle));
                let bind = self.bind_borrowed_list(base_val);
                let pred = if elem == ElemKind::Float {
                    self.helpers |= HELPER_FLOAT_EQ;
                    "|&_x| byld_float_eq(_x, _needle)"
                } else {
                    "|_x| _x == &_needle"
                };
                let _ = write!(text, "; {bind} _xs.iter().any({pred}) }}");
                self.value(Kind::Bool, text)
            }
            "indexOf" => {
                let [arg] = args else { return Err(err) };
                let needle = self.compile_in(&arg.value, scope, Some(elem_kind))?;
                let needle = need_concrete(self.widen(needle, Some(elem_kind)), arg.value.span())?;
                if needle.kind != elem_kind {
                    return Err(err);
                }
                let mut text = String::from("{ let _needle = ");
                text.push_str(&self.owned(needle));
                let bind = self.bind_borrowed_list(base_val);
                let pred = if elem == ElemKind::Float {
                    self.helpers |= HELPER_FLOAT_EQ;
                    "|&_x| byld_float_eq(_x, _needle)"
                } else {
                    "|_x| _x == &_needle"
                };
                let _ = write!(
                    text,
                    "; {bind} _xs.iter().position({pred}).and_then(|_i| i64::try_from(_i).ok()).unwrap_or(-1) }}"
                );
                self.value(Kind::Int, text)
            }
            "sum" => {
                if !args.is_empty() {
                    return Err((span, "sum takes no arguments"));
                }
                match elem {
                    ElemKind::Int => {
                        let add = if self.root.editions.at(span).saturates() {
                            "saturating_add"
                        } else {
                            "wrapping_add"
                        };
                        let bind = self.bind_borrowed_list(base_val);
                        self.value(
                            Kind::Int,
                            format!(
                                "{{ {bind} let mut _acc = 0_i64; for &_x in _xs.iter() {{ _acc = _acc.{add}(_x); }} _acc }}"
                            ),
                        )
                    }
                    ElemKind::Float => {
                        let bind = self.bind_borrowed_list(base_val);
                        self.value(
                            Kind::Float,
                            format!(
                                "{{ {bind} let mut _acc = 0.0_f64; for &_x in _xs.iter() {{ _acc += _x; }} _acc }}"
                            ),
                        )
                    }
                    _ => return Err((span, "sum requires a list of numbers")),
                }
            }
            "join" => {
                let [arg] = args else { return Err(err) };
                let sep = need_concrete(
                    self.compile_in(&arg.value, scope, Some(Kind::Str))?,
                    arg.value.span(),
                )?;
                if sep.kind != Kind::Str {
                    return Err(err);
                }
                let mut text = String::from("{ let _sep = ");
                text.push_str(&self.owned(sep));
                let bind = self.bind_borrowed_list(base_val);
                let push_item = match elem {
                    ElemKind::Int | ElemKind::Float => {
                        "let _ = std::fmt::Write::write_fmt(&mut _out, format_args!(\"{}\", _x));"
                    }
                    ElemKind::Bool => "_out.push_str(if *_x { \"true\" } else { \"false\" });",
                    ElemKind::Str => "_out.push_str(_x);",
                    ElemKind::Record(_) => "",
                };
                let _ = write!(
                    text,
                    "; {bind} let mut _out = String::new(); for (_i, _x) in _xs.iter().enumerate() {{ if _i > 0 {{ _out.push_str(&_sep); }} {push_item} }} Str::Owned(_out) }}"
                );
                self.value(Kind::Str, text)
            }
            "get" => {
                let [arg] = args else { return Err(err) };
                let idx = need_concrete(
                    self.compile_in(&arg.value, scope, Some(Kind::Int))?,
                    arg.value.span(),
                )?;
                if idx.kind != Kind::Int {
                    return Err(err);
                }
                let copy_item = self.copy_item_expr(elem, "_v");
                let bind = self.bind_borrowed_list(base_val);
                self.value_opt(
                    elem_kind,
                    format!(
                        "{{ let _i = {}; {bind} usize::try_from(_i).ok().and_then(|_i| _xs.get(_i).map(|_v| {copy_item})) }}",
                        self.code(idx)
                    ),
                )
            }
            "first" | "last" => {
                if !args.is_empty() {
                    return Err(err);
                }
                let bind = self.bind_borrowed_list(base_val);
                let copy_item = self.copy_item_expr(elem, "_v");
                let end = if method == "last" { "last" } else { "first" };
                self.value_opt(
                    elem_kind,
                    format!("{{ {bind} _xs.{end}().map(|_v| {copy_item}) }}"),
                )
            }
            "min" | "max" => {
                if !args.is_empty() {
                    return Err(err);
                }
                let bind = self.bind_borrowed_list(base_val);
                let copy_item = self.copy_item_expr(elem, "_v");
                let pick = if method == "max" { "max_by" } else { "min_by" };
                let cmp = match elem {
                    ElemKind::Record(_) => "std::cmp::Ordering::Equal",
                    ElemKind::Float => "_a.total_cmp(_b)",
                    _ => "_a.cmp(_b)",
                };
                self.value_opt(
                    elem_kind,
                    format!("{{ {bind} _xs.iter().{pick}(|_a, _b| {cmp}).map(|_v| {copy_item}) }}"),
                )
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }

    fn compile_scalar_method(
        &mut self,
        base: Value,
        method: &str,
        args: &[crate::parser::ast::Arg],
        span: Span,
        scope: &Scope<'_>,
    ) -> Result<Option<Value>, Failure> {
        let err = (span, "unsupported native method");
        let code = &self.codes[base.code];
        let val = match (base.kind, method) {
            (Kind::Int, "toFloat") => {
                if !args.is_empty() {
                    return Err(err);
                }
                self.widen(base, Some(Kind::Float))
            }
            (Kind::Str, "toInt") => {
                if !args.is_empty() {
                    return Err(err);
                }
                self.helpers |= HELPER_TEXT_TO_INT;
                if base.optional {
                    let text = format!("({code}).as_ref().and_then(|_v| byld_text_to_int(_v))");
                    self.value_opt(Kind::Int, text)
                } else {
                    let text = format!("byld_text_to_int(&({code}))");
                    self.value_opt(Kind::Int, text)
                }
            }
            (Kind::Str, "toFloat") => {
                if !args.is_empty() {
                    return Err(err);
                }
                self.helpers |= HELPER_TEXT_TO_FLOAT;
                if base.optional {
                    let text = format!("({code}).as_ref().and_then(|_v| byld_text_to_float(_v))");
                    self.value_opt(Kind::Float, text)
                } else {
                    let text = format!("byld_text_to_float(&({code}))");
                    self.value_opt(Kind::Float, text)
                }
            }
            (Kind::Float, "round" | "floor" | "ceil") => {
                if !args.is_empty() {
                    return Err(err);
                }
                self.helpers |= HELPER_FLOAT_TO_INT;
                if base.optional {
                    let text = format!("({code}).and_then(|_v| byld_float_to_int(_v.{method}()))");
                    self.value_opt(Kind::Int, text)
                } else {
                    let text = format!("byld_float_to_int(({code}).{method}())");
                    self.value_opt(Kind::Int, text)
                }
            }
            (Kind::Int, "abs") => {
                if !args.is_empty() {
                    return Err(err);
                }
                let op = if self.root.editions.at(span).saturates() {
                    "saturating_abs"
                } else {
                    "wrapping_abs"
                };
                if base.optional {
                    let text = format!("({code}).map(|_v| _v.{op}())");
                    self.value_opt(Kind::Int, text)
                } else {
                    let text = format!("({code}).{op}()");
                    self.value(Kind::Int, text)
                }
            }
            (Kind::Float, "abs") => {
                if !args.is_empty() {
                    return Err(err);
                }
                if base.optional {
                    let text = format!("({code}).map(|_v| _v.abs())");
                    self.value_opt(Kind::Float, text)
                } else {
                    let text = format!("({code}).abs()");
                    self.value(Kind::Float, text)
                }
            }
            (Kind::Int | Kind::Float, "sin" | "cos" | "sqrt") => {
                if !args.is_empty() {
                    return Err(err);
                }
                let widened = self.widen(base, Some(Kind::Float));
                let wcode = &self.codes[widened.code];
                if widened.optional {
                    let text = format!("({wcode}).map(|_v| _v.{method}())");
                    self.value_opt(Kind::Float, text)
                } else {
                    let text = format!("({wcode}).{method}()");
                    self.value(Kind::Float, text)
                }
            }
            (Kind::Int | Kind::Float, "atan2") => {
                let [arg] = args else { return Err(err) };
                let other = self.compile_in(&arg.value, scope, None)?;
                if !other.kind.is_numeric() || base.optional || other.optional {
                    return Err(err);
                }
                let lhs = self.widen(base, Some(Kind::Float));
                let rhs = self.widen(other, Some(Kind::Float));
                let text = format!("({}).atan2({})", self.codes[lhs.code], self.codes[rhs.code]);
                self.value(Kind::Float, text)
            }
            (Kind::Int | Kind::Float, "min" | "max") => {
                let [arg] = args else { return Err(err) };
                let other = self.compile_in(&arg.value, scope, None)?;
                if !other.kind.is_numeric() || base.optional || other.optional {
                    return Err(err);
                }
                if base.kind == Kind::Int && other.kind == Kind::Int {
                    let text = format!(
                        "({}).{method}({})",
                        self.codes[base.code], self.codes[other.code]
                    );
                    self.value(Kind::Int, text)
                } else {
                    let lhs = self.widen(base, Some(Kind::Float));
                    let rhs = self.widen(other, Some(Kind::Float));
                    let text = format!(
                        "({}).{method}({})",
                        self.codes[lhs.code], self.codes[rhs.code]
                    );
                    self.value(Kind::Float, text)
                }
            }
            _ => return Err(err),
        };
        Ok(Some(val))
    }

    fn bind_borrowed_list(&self, list: Value) -> String {
        let code = self.code(list);
        if list.place {
            format!("let _xs = &({code});")
        } else {
            format!("let _xs = {code};")
        }
    }

    fn copy_item_expr(&mut self, elem: ElemKind, var: &str) -> String {
        match elem {
            ElemKind::Int | ElemKind::Float | ElemKind::Bool => format!("*{var}"),
            ElemKind::Str => {
                self.helpers |= HELPER_COPY_STR;
                format!("byld_copy_str({var})")
            }
            ElemKind::Record(id) => {
                self.mark_copied_record(id);
                format!("byld_copy_rec{id}({var})")
            }
        }
    }

    fn iter_copy_items(&mut self, elem: ElemKind, list: Value) -> String {
        match elem {
            ElemKind::Int | ElemKind::Float | ElemKind::Bool => {
                format!("({}).iter().copied()", self.codes[list.code])
            }
            ElemKind::Str => {
                self.helpers |= HELPER_COPY_STR;
                format!("({}).iter().map(byld_copy_str)", self.codes[list.code])
            }
            ElemKind::Record(id) => {
                self.mark_copied_record(id);
                format!("({}).iter().map(byld_copy_rec{id})", self.codes[list.code])
            }
        }
    }

    fn vec_from_list(&mut self, list: Value, elem: ElemKind) -> String {
        if !list.place {
            return format!("({}).into_owned()", self.codes[list.code]);
        }
        match elem {
            ElemKind::Int | ElemKind::Float | ElemKind::Bool => {
                format!("({}).to_vec()", self.codes[list.code])
            }
            ElemKind::Str => {
                self.helpers |= HELPER_COPY_STR;
                format!(
                    "({}).iter().map(byld_copy_str).collect::<Vec<_>>()",
                    self.codes[list.code]
                )
            }
            ElemKind::Record(id) => {
                self.mark_copied_record(id);
                format!(
                    "({}).iter().map(byld_copy_rec{id}).collect::<Vec<_>>()",
                    self.codes[list.code]
                )
            }
        }
    }

    fn field_access(&mut self, base: Value, field: &str, span: Span) -> Result<Value, Failure> {
        if let Kind::List(_) = base.kind
            && field == "len"
        {
            let code = self.code(base);
            return if base.optional {
                Ok(self.value_opt(
                    Kind::Int,
                    format!("({code}).as_ref().map(|_l| _l.len() as i64)"),
                ))
            } else {
                Ok(self.value(Kind::Int, format!("(({code}).len() as i64)")))
            };
        }
        let Kind::Record(rec_id) = base.kind else {
            return Err((span, "unsupported native expression"));
        };
        let (idx, kind) = self
            .record_field(rec_id, field)
            .ok_or((span, "unknown record field"))?;
        if base.optional {
            let text = format!("({}).map(|_r| _r.f{idx})", self.code(base));
            return Ok(self.value_opt(kind, text));
        }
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
        expected: Option<Kind>,
    ) -> Result<Value, Failure> {
        let mut seen = HashSet::new();
        for (name, _) in fields {
            if !seen.insert(name.as_str()) {
                return Err((span, "duplicate record field"));
            }
        }
        if let Some(base_expr) = spread {
            let base = self.compile_in(base_expr, scope, expected)?;
            if base.optional {
                return Err((base_expr.span(), "expected a non-optional record in spread"));
            }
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
                let val = self.compile_in(value_expr, scope, Some(field_kind))?;
                let val = self.widen(val, Some(field_kind));
                if val.kind != field_kind || val.optional {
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
                            self.helpers |= HELPER_COPY_STR;
                            let _ = write!(init, "f{idx}: byld_copy_str(&_base.f{idx})");
                        }
                        Kind::Record(inner) => {
                            self.mark_copied_record(inner);
                            let _ = write!(init, "f{idx}: byld_copy_rec{inner}(&_base.f{idx})");
                        }
                        Kind::List(elem) => {
                            self.mark_copied_list(elem);
                            let helper = list_copy_name(elem);
                            let _ = write!(init, "f{idx}: {helper}(&_base.f{idx})");
                        }
                        Kind::Int | Kind::Float | Kind::Bool => {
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
            let is_const = fields.iter().all(|(_, v)| is_const_item(v));
            let mut by_slot = vec![Slot::Local(0); field_count];
            let mut bindings = String::new();
            for (step, (name, value_expr)) in fields.iter().enumerate() {
                let (idx, field_kind) = self
                    .record_field(rec_id, name.as_str())
                    .ok_or((value_expr.span(), "unknown record field"))?;
                let val = self.compile_in(value_expr, scope, Some(field_kind))?;
                let val = self.widen(val, Some(field_kind));
                if val.kind != field_kind || val.optional {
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
        let is_const = fields.iter().all(|(_, v)| is_const_item(v));
        for (name, value_expr) in fields {
            let val = self.compile_in(value_expr, scope, None)?;
            if val.optional {
                return Err((
                    value_expr.span(),
                    "optional record fields are not supported",
                ));
            }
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
        let (kind, optional, _) = self.emitted[id];
        let code = format!("byld_scalar_{id}()");
        if optional {
            Ok(self.value_opt(kind, code))
        } else {
            Ok(self.value(kind, code))
        }
    }

    /// A string literal borrows its text; one with interpolations formats a
    /// new string, borrowing each unformatted part and formatting specified
    /// parts with the generated std-only helper.
    pub(super) fn text(&mut self, parts: &[StrPart], scope: &Scope<'_>) -> Result<Value, Failure> {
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
                    self.compile_interp(expr, *spec, scope, &mut args)?;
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
        out: &mut String,
    ) -> Result<(), Failure> {
        let shows_collections = self.root.editions.at(expr.span()).saturates();
        let value = self.compile_in(expr, scope, None)?;
        if let Some(spec) = spec {
            self.write_format_arg(value, spec, out);
            return Ok(());
        }
        if value.optional {
            match value.kind {
                Kind::Record(rec_id) => {
                    if !shows_collections {
                        out.push_str("\"\"");
                        return Ok(());
                    }
                    self.mark_shown_record(rec_id, expr.span());
                    let _ = write!(
                        out,
                        "match ({}) {{ Some(ref _v) => format!(\"{{}}\", ByldShowRec{rec_id}(_v)), None => String::new() }}",
                        self.code(value)
                    );
                }
                Kind::List(elem) => {
                    if !shows_collections {
                        out.push_str("\"\"");
                        return Ok(());
                    }
                    if let ElemKind::Record(rec_id) = elem {
                        self.mark_shown_record(rec_id, expr.span());
                    }
                    self.shown_lists.insert(elem);
                    let show_id = list_show_name(elem);
                    let _ = write!(
                        out,
                        "match ({}) {{ Some(ref _v) => format!(\"{{}}\", {show_id}(&**_v)), None => String::new() }}",
                        self.code(value)
                    );
                }
                Kind::Int | Kind::Float | Kind::Bool | Kind::Str => {
                    self.helpers |= HELPER_SHOW_OPT;
                    let code = self.owned(value);
                    let _ = write!(out, "ByldShowOpt({code})");
                }
            }
            return Ok(());
        }
        match value.kind {
            Kind::List(elem) => {
                if !shows_collections {
                    out.push_str("\"\"");
                    return Ok(());
                }
                if let ElemKind::Record(rec_id) = elem {
                    self.mark_shown_record(rec_id, expr.span());
                }
                self.shown_lists.insert(elem);
                let show_id = list_show_name(elem);
                let _ = write!(out, "{show_id}(&*({}))", self.code(value));
            }
            Kind::Record(rec_id) => {
                if !shows_collections {
                    out.push_str("\"\"");
                    return Ok(());
                }
                self.mark_shown_record(rec_id, expr.span());
                let _ = write!(out, "ByldShowRec{rec_id}(&({}))", self.code(value));
            }
            Kind::Int | Kind::Float | Kind::Bool | Kind::Str => {
                out.push_str(self.code(value));
            }
        }
        Ok(())
    }

    fn mark_copied_list(&mut self, elem: ElemKind) {
        if self.copied_lists.insert(elem) {
            match elem {
                ElemKind::Str => self.helpers |= HELPER_COPY_STR,
                ElemKind::Record(rec_id) => self.mark_copied_record(rec_id),
                ElemKind::Int | ElemKind::Float | ElemKind::Bool => {}
            }
        }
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
                    Kind::Str => self.helpers |= HELPER_COPY_STR,
                    Kind::Record(inner) => self.mark_copied_record(inner),
                    Kind::List(elem) => self.mark_copied_list(elem),
                    Kind::Int | Kind::Float | Kind::Bool => {}
                }
            }
        }
    }

    fn mark_shown_record(&mut self, rec_id: usize, span: Span) {
        self.shown_record_spans.push((rec_id, span));
        if self.shown_records.insert(rec_id) {
            let kinds: Vec<Kind> = self.records[rec_id]
                .fields
                .iter()
                .map(|(_, k)| *k)
                .collect();
            for kind in kinds {
                match kind {
                    Kind::Record(inner) => self.mark_shown_record(inner, span),
                    Kind::List(elem) => {
                        self.shown_lists.insert(elem);
                        if let ElemKind::Record(inner) = elem {
                            self.mark_shown_record(inner, span);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Format a typed scalar value with an interpolation spec via the shared
    /// private helper, emitting that helper only when used.
    fn write_format_arg(&mut self, value: Value, spec: NumFormat, out: &mut String) {
        self.helpers |= HELPER_FORMAT;
        let spec_code = format!(
            "ByldSpec {{ group: {}, decimals: {:?}, width: {:?}, zero: {}, align: {:?}, fill: {:?}, percent: {} }}",
            spec.group, spec.decimals, spec.width, spec.zero, spec.align, spec.fill, spec.percent
        );
        let code = &self.codes[value.code];
        if value.optional {
            match value.kind {
                Kind::Int => {
                    let _ = write!(
                        out,
                        "byld_format(match ({code}) {{ Some(_v) => ByldArg::Int(_v), None => ByldArg::None }}, {spec_code})"
                    );
                }
                Kind::Float => {
                    let _ = write!(
                        out,
                        "byld_format(match ({code}) {{ Some(_v) => ByldArg::Float(_v), None => ByldArg::None }}, {spec_code})"
                    );
                }
                Kind::Bool => {
                    let _ = write!(
                        out,
                        "byld_format(match ({code}) {{ Some(_v) => ByldArg::Bool(_v), None => ByldArg::None }}, {spec_code})"
                    );
                }
                Kind::Str => {
                    let _ = write!(
                        out,
                        "byld_format(match ({code}).as_ref() {{ Some(_v) => ByldArg::Str(_v), None => ByldArg::None }}, {spec_code})"
                    );
                }
                Kind::Record(_) | Kind::List(_) => {
                    let _ = write!(out, "byld_format(ByldArg::None, {spec_code})");
                }
            }
            return;
        }
        let _ = write!(out, "byld_format(");
        match value.kind {
            Kind::Int => {
                let _ = write!(out, "ByldArg::Int({code})");
            }
            Kind::Float => {
                let _ = write!(out, "ByldArg::Float({code})");
            }
            Kind::Bool => {
                let _ = write!(out, "ByldArg::Bool({code})");
            }
            Kind::Str => {
                let _ = write!(out, "ByldArg::Str(&{code})");
            }
            Kind::Record(_) | Kind::List(_) => {
                out.push_str("ByldArg::Str(\"\")");
            }
        }
        let _ = write!(out, ", {spec_code})");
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
        let ret_ty = self.rust_value_type(kind, body_val.optional);
        let mut code = format!(
            "#[allow(dead_code, unused_parens)]\nfn byld_scalar_{id}({params}) -> {ret_ty} {{ "
        );
        code.push_str(&self.owned(body_val));
        code.push_str(" }\n");
        self.emitted.push((kind, body_val.optional, code));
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
        let value = self.compile_in(body, &scope, expected)?;
        let value = self.widen(value, expected);
        if let Some(expected_kind) = expected
            && (expected_kind != value.kind || value.optional)
        {
            return Err(error);
        }
        Ok((value.kind, value, params.join(", ")))
    }
}

fn float_literal(f: f64) -> String {
    if f.is_nan() {
        "f64::NAN".to_owned()
    } else if f.is_infinite() {
        if f.is_sign_negative() {
            "f64::NEG_INFINITY".to_owned()
        } else {
            "f64::INFINITY".to_owned()
        }
    } else {
        format!("({f:?}_f64)")
    }
}

pub(super) fn list_show_name(elem: ElemKind) -> String {
    match elem {
        ElemKind::Str => "ByldShowListStr".to_owned(),
        ElemKind::Record(id) => format!("ByldShowListRec{id}"),
        ElemKind::Int => "ByldShowListInt".to_owned(),
        ElemKind::Float => "ByldShowListFloat".to_owned(),
        ElemKind::Bool => "ByldShowListBool".to_owned(),
    }
}

pub(super) fn list_copy_name(elem: ElemKind) -> String {
    match elem {
        ElemKind::Str => "byld_copy_list_str".to_owned(),
        ElemKind::Record(id) => format!("byld_copy_list_rec{id}"),
        ElemKind::Int => "byld_copy_list_int".to_owned(),
        ElemKind::Float => "byld_copy_list_float".to_owned(),
        ElemKind::Bool => "byld_copy_list_bool".to_owned(),
    }
}

pub(super) fn is_const_item(expr: &Expr) -> bool {
    match expr {
        Expr::IntLit(..) | Expr::FloatLit(..) => true,
        Expr::Ident(name, _) => matches!(name.as_str(), "true" | "false"),
        Expr::Unary {
            op: UnOp::Neg, rhs, ..
        } => matches!(rhs.as_ref(), Expr::IntLit(..) | Expr::FloatLit(..)),
        Expr::Unary {
            op: UnOp::Not, rhs, ..
        } => is_const_item(rhs),
        Expr::StrLit(parts, _) => parts.iter().all(|p| matches!(p, StrPart::Text(_))),
        Expr::Record {
            fields,
            spread: None,
            ..
        } => fields.iter().all(|(_, v)| is_const_item(v)),
        Expr::Array(items, _) => items.iter().all(is_const_item),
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
