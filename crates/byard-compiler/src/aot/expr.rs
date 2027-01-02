//! Scalar expressions and pure helpers for native lowering.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

mod lambda;
mod pick;

use self::lambda::LambdaCall;
use super::callback::{Callback, Runs};
use super::{Bindings, Failure};
use crate::Span;
use crate::desugar::Desugared;
use crate::edition::Edition;
use crate::interp::theme::Theme;
use crate::parser::ast::{Arg, BinOp, Expr, NumFormat, StrPart, Type, UnOp, ViewDecl};
use crate::symbol::Symbol;

/// The most whole numbers a range has for them to be written out.
const MAX_FIXED_RANGE: i64 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ScalarKind {
    Int,
    Float,
    Bool,
    Str,
    Record(usize),
    Enum(usize),
    /// Nested list element; the inner element type is interned in `Expressions`.
    List(usize),
}

impl ScalarKind {
    pub(super) fn from_kind(kind: Kind) -> Option<Self> {
        match kind {
            Kind::Int => Some(Self::Int),
            Kind::Float => Some(Self::Float),
            Kind::Bool => Some(Self::Bool),
            Kind::Str => Some(Self::Str),
            Kind::Record(id) => Some(Self::Record(id)),
            Kind::Enum(id) => Some(Self::Enum(id)),
            Kind::List(_)
            | Kind::Map(_)
            | Kind::Set(_)
            | Kind::Theme
            | Kind::Window
            | Kind::Details(_)
            | Kind::None => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct ElemKind {
    pub base: ScalarKind,
    pub optional: bool,
}

impl ElemKind {
    pub(super) const INT: Self = Self {
        base: ScalarKind::Int,
        optional: false,
    };
    pub(super) const FLOAT: Self = Self {
        base: ScalarKind::Float,
        optional: false,
    };
    pub(super) const BOOL: Self = Self {
        base: ScalarKind::Bool,
        optional: false,
    };
    pub(super) const STR: Self = Self {
        base: ScalarKind::Str,
        optional: false,
    };

    pub(super) fn from_val(kind: Kind, optional: bool) -> Option<Self> {
        ScalarKind::from_kind(kind).map(|base| Self { base, optional })
    }
}

/// Returns whether `ty` is an unparameterized `List` or `List?`, yielding
/// whether it is optional.
pub(super) fn bare_list_optional(ty: &Type) -> Option<bool> {
    match ty {
        Type::Named { name, args, .. } if name.as_str() == "List" && args.is_empty() => Some(false),
        Type::Optional { inner, .. } => match inner.as_ref() {
            Type::Named { name, args, .. } if name.as_str() == "List" && args.is_empty() => {
                Some(true)
            }
            _ => None,
        },
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    Int,
    Float,
    Bool,
    Str,
    Record(usize),
    Enum(usize),
    List(ElemKind),
    /// An interned `Map<K, V>` shape in `Expressions::collections`.
    Map(usize),
    /// An interned `Set<T>` shape in `Expressions::collections`.
    Set(usize),
    /// The theme of the project, which no program can name the type of.
    Theme,
    /// The window the view is in, which none can either.
    Window,
    /// What an event hands over.
    Details(super::area::Hands),
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct ValType {
    pub kind: Kind,
    pub optional: bool,
}

impl ValType {
    pub(super) fn plain(kind: Kind) -> Self {
        Self {
            kind,
            optional: false,
        }
    }

    pub(super) fn opt(kind: Kind) -> Self {
        Self {
            kind,
            optional: true,
        }
    }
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
                // A colour and a length of time are the numbers they are written
                // with, and an angle its degrees.
                "Int" | "Color" | "Duration" => Some(Self::Int),
                "Float" | "Angle" => Some(Self::Float),
                "Bool" => Some(Self::Bool),
                "Str" => Some(Self::Str),
                _ => None,
            },
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RecordFieldInfo<'a> {
    pub name: Cow<'a, str>,
    pub kind: Kind,
    pub optional: bool,
}

#[derive(Clone, Debug)]
pub(super) struct RecordInfo<'a> {
    pub fields: Vec<RecordFieldInfo<'a>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct EnumFieldInfo<'a> {
    pub name: &'a str,
    pub kind: Kind,
    pub optional: bool,
}

#[derive(Clone, Debug)]
pub(super) struct EnumVariantInfo<'a> {
    pub name: &'a str,
    pub fields: Vec<EnumFieldInfo<'a>>,
}

#[derive(Clone, Debug)]
pub(super) struct EnumInfo<'a> {
    pub variants: Vec<EnumVariantInfo<'a>>,
}

impl EnumInfo<'_> {
    pub(super) fn is_plain(&self) -> bool {
        self.variants.iter().all(|v| v.fields.is_empty())
    }

    pub(super) fn variant_index(&self, name: &str) -> Option<usize> {
        self.variants.iter().position(|v| v.name == name)
    }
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
    /// The interpreter surely holds a decimal here. A `Float` without it may
    /// be a whole number kept where a decimal is declared, whose arithmetic is
    /// that of an `Int` unless the checker marked it as decimal.
    pub decimal: bool,
}

impl Value {
    pub fn with_decimal(self, decimal: bool) -> Self {
        Self { decimal, ..self }
    }
}

#[derive(Clone, Copy)]
enum Slot {
    Missing,
    Value(Value),
    Local(usize),
}

/// What the names in sight stand for.
#[derive(Default)]
pub(super) struct Scope<'a> {
    stack: Vec<&'a Symbol>,
    values: HashMap<&'a Symbol, Value>,
    /// The names that are run instead of read. No name is in both tables.
    callbacks: HashMap<&'a Symbol, Runs>,
    /// The `Fn` fields of injected contexts, keyed by context alias.
    context_callbacks: HashMap<&'a Symbol, Vec<(&'a Symbol, Runs)>>,
    slots: HashMap<&'a Symbol, bool>,
    /// Narrowed first element (`xs[0]`) inside a non-empty list guard.
    first_items: HashMap<&'a Symbol, Value>,
}

impl<'a> Scope<'a> {
    pub fn child(&self) -> Self {
        let mut stack = Vec::with_capacity(self.stack.len());
        stack.extend_from_slice(&self.stack);
        Self {
            stack,
            values: self.values.iter().map(|(&k, &v)| (k, v)).collect(),
            slots: self.slots.iter().map(|(&k, &v)| (k, v)).collect(),
            callbacks: self.callbacks.iter().map(|(&k, &v)| (k, v)).collect(),
            context_callbacks: self
                .context_callbacks
                .iter()
                .map(|(&k, v)| (k, v.clone()))
                .collect(),
            first_items: self.first_items.iter().map(|(&k, &v)| (k, v)).collect(),
        }
    }

    pub fn push_first(&mut self, name: &'a Symbol, value: Value) {
        self.first_items.insert(name, value);
    }

    pub fn first(&self, name: &Symbol) -> Option<Value> {
        self.first_items.get(name).copied()
    }

    pub(super) fn binding(&self, name: &Symbol) -> Option<(&&'a Symbol, &Value)> {
        self.values.get_key_value(name)
    }

    pub fn get(&self, name: &Symbol) -> Option<&Value> {
        self.values.get(name)
    }

    pub fn callback(&self, name: &Symbol) -> Option<Runs> {
        self.callbacks.get(name).copied()
    }

    pub fn context_callback(&self, name: &Symbol, field: &Symbol) -> Option<Runs> {
        self.context_callbacks
            .get(name)?
            .iter()
            .find_map(|&(key, runs)| (key == field).then_some(runs))
    }

    pub fn insert_context_callbacks(
        &mut self,
        name: &'a Symbol,
        callbacks: Vec<(&'a Symbol, Runs)>,
    ) {
        if callbacks.is_empty() {
            self.context_callbacks.remove(name);
        } else {
            self.context_callbacks.insert(name, callbacks);
        }
    }

    pub fn contains_key(&self, name: &Symbol) -> bool {
        self.values.contains_key(name)
            || self.callbacks.contains_key(name)
            || self.slots.contains_key(name)
    }

    pub fn stack_values(&self) -> impl Iterator<Item = (&'a Symbol, Value)> + '_ {
        self.stack
            .iter()
            .filter_map(|&name| self.get(name).map(|&v| (name, v)))
    }

    pub fn push_local(&mut self, name: &'a Symbol, value: Value) {
        self.insert(name, value);
        self.stack.push(name);
    }

    pub fn insert(&mut self, name: &'a Symbol, value: Value) {
        self.stack.retain(|&n| n != name);
        self.callbacks.remove(name);
        self.context_callbacks.remove(name);
        self.slots.remove(name);
        self.values.insert(name, value);
    }

    pub fn insert_slot(&mut self, name: &'a Symbol, given: bool) {
        self.values.remove(name);
        self.callbacks.remove(name);
        self.context_callbacks.remove(name);
        self.slots.insert(name, given);
    }

    pub fn insert_callback(&mut self, name: &'a Symbol, runs: Runs) {
        self.slots.remove(name);
        self.values.remove(name);
        self.context_callbacks.remove(name);
        self.callbacks.insert(name, runs);
    }
}

const HELPER_FORMAT: u16 = 1 << 0;
const HELPER_TRAITS: u16 = 1 << 1;
const HELPER_FLOAT_EQ: u16 = 1 << 2;
const HELPER_FLOAT_TO_INT: u16 = 1 << 3;
const HELPER_TEXT_TO_INT: u16 = 1 << 4;
const HELPER_TEXT_TO_FLOAT: u16 = 1 << 5;
const HELPER_FILTER: u16 = 1 << 6;
const HELPER_SORT_BY: u16 = 1 << 7;
const HELPER_REPLACE: u16 = 1 << 8;
const HELPER_SPLIT: u16 = 1 << 9;
const HELPER_URL: u16 = 1 << 10;
const HELPER_DATES: u16 = 1 << 11;
const HELPER_INDEX_OF: u16 = 1 << 12;
const HELPER_GRAPHEMES: u16 = 1 << 13;
const HELPER_SLICE: u16 = 1 << 14;

const CUT: &str = r"
#[allow(dead_code)]
fn byld_cut<'t>(units: impl Iterator<Item = &'t str>, from: i64, to: Option<i64>) -> Str {
    let place = |at: i64| usize::try_from(at.max(0)).unwrap_or(usize::MAX);
    let from = place(from);
    let count = to.map_or(usize::MAX, place).saturating_sub(from);
    Str::Owned(units.skip(from).take(count).collect())
}
";

/// A text cut by code points, which is what edition 2026 counts.
const SCALARS: &str = r"
#[allow(dead_code)]
fn byld_scalars(text: &str) -> impl Iterator<Item = &str> {
    text.char_indices().map(|(at, c)| &text[at..at + c.len_utf8()])
}
";

const INDEX_OF: &str = r"
fn byld_index_of(text: &str, needle: &str, count: impl Fn(&str) -> usize) -> i64 {
    let at = text.find(needle);
    at.map_or(-1, |at| i64::try_from(count(&text[..at])).unwrap_or(-1))
}
";

/// Every occurrence, left to right. Nothing is found where nothing is looked for.
const REPLACE: &str = r"
fn byld_replace(text: &str, from: &str, to: &str) -> Str {
    Str::Owned(if from.is_empty() { text.to_owned() } else { text.replace(from, to) })
}
";

/// Every piece between two of `sep`, or each of `units` when there is none.
const SPLIT: &str = r"
fn byld_split<'t>(
    text: &'t str,
    sep: &str,
    units: impl Iterator<Item = &'t str>,
) -> std::borrow::Cow<'static, [Str]> {
    std::borrow::Cow::Owned(if sep.is_empty() {
        units.map(|unit| Str::Owned(unit.to_owned())).collect()
    } else {
        text.split(sep).map(|part| Str::Owned(part.to_owned())).collect()
    })
}
";

const URL: &str = r#"
fn byld_url(text: &str) -> Str {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    Str::Owned(out)
}
"#;

pub(super) struct Expressions<'a> {
    pub(super) root: &'a ViewDecl,
    pub(super) theme: &'a Theme,
    pub(super) palette_types: [Option<usize>; 2],
    pub(super) tokens: std::cell::OnceCell<Vec<&'a str>>,
    /// What a refusal says when it names something of the program's.
    pub(super) reason: Option<String>,
    pub(super) colors: super::color::Used,
    pub(super) window: super::window::Reads,
    pub(super) collections: super::collections::Registry,
    /// What is known of the integers with a name, by their code.
    bounds: HashMap<usize, pick::Bounds>,
    desugared: &'a Desugared,
    pub(super) display_fields: HashMap<usize, usize>,
    pub(super) checked_reply: Option<(Span, Value)>,
    codes: Vec<String>,
    // A helper is specialized once for each set of argument types.
    emitted: Vec<(Kind, bool, String)>,
    cache: HashMap<(bool, usize, Vec<Option<ValType>>), usize>,
    active: HashSet<(bool, usize)>,
    records: Vec<RecordInfo<'a>>,
    synthetic_records: Vec<usize>,
    /// Literal discriminants of immutable record bindings, keyed by value.
    record_tags: HashMap<usize, &'a str>,
    pub(super) screens: Option<usize>,
    source_map: Option<&'a crate::resolve::SourceMap>,
    plain_strings: bool,
    record_names: HashMap<&'a str, usize>,
    active_records: HashSet<&'a str>,
    enums: Vec<EnumInfo<'a>>,
    enum_names: HashMap<&'a str, usize>,
    active_enums: HashSet<&'a str>,
    reordered_records: HashSet<usize>,
    reordered_enums: HashSet<usize>,
    nested_lists: Vec<ElemKind>,
    shown_kinds: Vec<(Kind, Span)>,
    statics: Vec<String>,
    depth: usize,
    nodes: usize,
    generated_bytes: usize,
    expression_start: (usize, usize),
    budget_units: usize,
    helpers: u16,
    in_action: bool,
    uses_clock: bool,
    pub(super) callbacks: Vec<Callback<'a>>,
    /// The names callbacks were written among.
    pub(super) frames: Vec<Bindings<'a>>,
    /// The callbacks whose bodies are being compiled, the innermost last.
    pub(super) running: Vec<usize>,
}

impl<'a> Expressions<'a> {
    pub fn new(root: &'a ViewDecl, desugared: &'a Desugared, theme: &'a Theme) -> Self {
        Self {
            root,
            theme,
            tokens: std::cell::OnceCell::new(),
            palette_types: [None; 2],
            reason: None,
            colors: super::color::Used::default(),
            window: super::window::Reads::default(),
            collections: super::collections::Registry::default(),
            bounds: HashMap::new(),
            desugared,
            display_fields: HashMap::new(),
            checked_reply: None,
            codes: Vec::new(),
            emitted: Vec::new(),
            cache: HashMap::new(),
            active: HashSet::new(),
            records: Vec::new(),
            synthetic_records: Vec::new(),
            record_tags: HashMap::new(),
            screens: None,
            source_map: None,
            plain_strings: false,
            record_names: HashMap::new(),
            active_records: HashSet::new(),
            enums: Vec::new(),
            enum_names: HashMap::new(),
            active_enums: HashSet::new(),
            reordered_records: HashSet::new(),
            reordered_enums: HashSet::new(),
            nested_lists: Vec::new(),
            shown_kinds: Vec::new(),
            statics: Vec::new(),
            depth: 0,
            nodes: 0,
            generated_bytes: 0,
            expression_start: (0, 0),
            budget_units: 1,
            helpers: 0,
            in_action: false,
            uses_clock: false,
            callbacks: Vec::new(),
            frames: Vec::new(),
            running: Vec::new(),
        }
    }

    // Reserve one expansion budget per 64 KiB of Byld, up to eight.
    // A single expression always retains the original limits.
    pub(super) fn with_source_size(mut self, bytes: usize) -> Self {
        self.budget_units = bytes.div_ceil(64 * 1024).clamp(1, 8);
        self
    }

    pub(super) fn with_source_map(mut self, source_map: &'a crate::resolve::SourceMap) -> Self {
        self.source_map = Some(source_map);
        self
    }

    pub(super) fn has_words(&self) -> bool {
        self.source_map.is_some()
    }

    /// Compile an expression whose string literals must stay untranslated
    /// static borrows (for syntax attributes such as Grid templates).
    pub(super) fn compile_plain(
        &mut self,
        expr: &Expr,
        scope: &Scope<'_>,
    ) -> Result<Value, Failure> {
        let was = std::mem::replace(&mut self.plain_strings, true);
        let result = self.compile_in(expr, scope, None);
        self.plain_strings = was;
        result
    }

    /// Raw text between quotes of a root-package string literal at `span`.
    /// Package literals and synthetic spans return `None`, matching `byard-project`.
    pub(super) fn source_text_literal(&self, span: Span) -> Option<&'a str> {
        if self.plain_strings {
            return None;
        }
        let map = self.source_map?;
        let (entry, local) = map.locate(span)?;
        if entry.package != crate::resolve::ROOT_PACKAGE {
            return None;
        }
        let slice = entry.source.get(local.start as usize..local.end as usize)?;
        if slice.len() >= 6 && slice.starts_with("\"\"\"") && slice.ends_with("\"\"\"") {
            Some(&slice[3..slice.len() - 3])
        } else if slice.len() >= 2 && slice.starts_with('"') && slice.ends_with('"') {
            Some(&slice[1..slice.len() - 1])
        } else {
            None
        }
    }

    pub fn in_action(&self) -> bool {
        self.in_action
    }

    pub fn add_frame(&mut self, names: Bindings<'a>) -> usize {
        self.frames.push(names);
        self.frames.len() - 1
    }

    pub fn set_in_action(&mut self, on: bool) -> bool {
        let prev = self.in_action;
        self.in_action = on;
        prev
    }

    pub fn uses_clock(&self) -> bool {
        self.uses_clock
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
            decimal: false,
        }
    }

    /// `value` worked out by `code`.
    pub fn rewritten(&mut self, value: Value, code: String) -> Value {
        let id = self.codes.len();
        self.codes.push(code);
        Value { code: id, ..value }
    }

    pub fn value_opt(&mut self, kind: Kind, code: impl Into<String>) -> Value {
        let id = self.codes.len();
        self.codes.push(code.into());
        Value {
            kind,
            code: id,
            place: false,
            optional: true,
            decimal: false,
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
            decimal: false,
        }
    }

    /// What a condition answers, when that is known here: whether a callback
    /// was given is.
    pub fn known(&self, test: Value) -> Option<bool> {
        match self.code(test) {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }

    /// The constants of the program.
    pub(super) fn consts(&self) -> &[crate::parser::ast::ConstDecl] {
        &self.root.consts
    }

    /// The id the next code gets, for a name no other code has.
    pub fn next_code(&self) -> usize {
        self.codes.len()
    }

    /// `value` read from the place `code`, which holds it or lends it.
    pub fn stand_in(&mut self, value: Value, code: impl Into<String>) -> Value {
        let place = self.place(value.kind, code);
        Value {
            code: place.code,
            place: true,
            ..value
        }
    }

    /// `value` as `code` works it out.
    pub fn retold(&mut self, value: Value, code: impl Into<String>) -> Value {
        Value {
            place: false,
            ..self.stand_in(value, code)
        }
    }

    pub fn none(&mut self, kind: Kind) -> Value {
        self.value_opt(kind, format!("None::<{}>", self.rust_type(kind)))
    }

    pub fn place_opt(&mut self, kind: Kind, code: impl Into<String>) -> Value {
        let id = self.codes.len();
        self.codes.push(code.into());
        Value {
            kind,
            code: id,
            place: true,
            optional: true,
            decimal: false,
        }
    }

    /// Code that yields an owned value. Reading text, records, lists, or
    /// payload enums from a place uses the generated copy trait so borrowed
    /// storage never allocates.
    pub fn owned(&mut self, value: Value) -> Cow<'_, str> {
        if value.place && self.needs_copy(value.kind) {
            self.helpers |= HELPER_TRAITS;
            let code = &self.codes[value.code];
            return Cow::Owned(format!("ByldCopy::byld_copy(&({code}))"));
        }
        Cow::Borrowed(&self.codes[value.code])
    }

    /// Whether reading a place of `kind` has to copy it.
    pub fn needs_copy(&self, kind: Kind) -> bool {
        match kind {
            Kind::Str | Kind::Record(_) | Kind::List(_) | Kind::Map(_) | Kind::Set(_) => true,
            Kind::Enum(id) => !self.enums[id].is_plain(),
            Kind::Int
            | Kind::Float
            | Kind::Bool
            | Kind::Theme
            | Kind::Window
            | Kind::Details(_)
            | Kind::None => false,
        }
    }

    pub fn mark_traits(&mut self) {
        self.helpers |= HELPER_TRAITS;
    }

    pub fn uses_traits(&self) -> bool {
        self.helpers & HELPER_TRAITS != 0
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

    /// Widen `Int -> Float`, wrap `T -> Option<T>`, or specialize `none -> None`
    /// when `expected` calls for it.
    pub fn coerce(&mut self, value: Value, expected: Option<ValType>) -> Value {
        let Some(exp) = expected else {
            return value;
        };
        if value.kind == Kind::None {
            if exp.optional && exp.kind != Kind::None {
                return self.none(exp.kind);
            }
            return value;
        }
        let value = if exp.kind == Kind::Float && value.kind == Kind::Int {
            self.widen(value, Some(Kind::Float))
        } else {
            value
        };
        if exp.optional && !value.optional && value.kind == exp.kind {
            let owned = self.owned(value);
            let text = format!("Some({owned})");
            return self.value_opt(value.kind, text).with_decimal(value.decimal);
        }
        value
    }

    pub fn enum_id_by_name(&self, name: &str) -> Option<usize> {
        self.enum_names.get(name).copied()
    }

    pub fn enum_variant_index(&self, enum_id: usize, name: &str) -> Option<usize> {
        self.enums[enum_id].variant_index(name)
    }

    pub fn enums(&self) -> &[EnumInfo<'a>] {
        &self.enums
    }

    pub fn uses_format(&self) -> bool {
        self.helpers & HELPER_FORMAT != 0
    }

    pub fn uses_float_eq(&self) -> bool {
        self.helpers & HELPER_FLOAT_EQ != 0
    }

    pub fn uses_float_to_int(&self) -> bool {
        self.helpers & HELPER_FLOAT_TO_INT != 0
    }

    pub(super) fn is_exhaustive_match(&self, span: Span) -> bool {
        self.desugared
            .exhaustive_matches
            .contains(&(span.start, span.end))
    }

    pub fn uses_text_to_int(&self) -> bool {
        self.helpers & HELPER_TEXT_TO_INT != 0
    }

    pub fn uses_text_to_float(&self) -> bool {
        self.helpers & HELPER_TEXT_TO_FLOAT != 0
    }

    pub(super) fn intern_list_elem(&mut self, inner: ElemKind) -> usize {
        if let Some(id) = self.nested_lists.iter().position(|&e| e == inner) {
            return id;
        }
        let id = self.nested_lists.len();
        self.nested_lists.push(inner);
        id
    }

    pub(super) fn list_elem_from_val(&mut self, kind: Kind, optional: bool) -> Option<ElemKind> {
        match kind {
            Kind::List(inner) => {
                let id = self.intern_list_elem(inner);
                Some(ElemKind {
                    base: ScalarKind::List(id),
                    optional,
                })
            }
            other => ElemKind::from_val(other, optional),
        }
    }

    pub(super) fn elem_to_kind(&self, elem: ElemKind) -> Kind {
        match elem.base {
            ScalarKind::Int => Kind::Int,
            ScalarKind::Float => Kind::Float,
            ScalarKind::Bool => Kind::Bool,
            ScalarKind::Str => Kind::Str,
            ScalarKind::Record(id) => Kind::Record(id),
            ScalarKind::Enum(id) => Kind::Enum(id),
            ScalarKind::List(id) => Kind::List(self.nested_lists[id]),
        }
    }

    pub(super) fn elem_to_val(&self, elem: ElemKind) -> ValType {
        ValType {
            kind: self.elem_to_kind(elem),
            optional: elem.optional,
        }
    }

    fn has_float_at(&self, kind: Kind, depth: usize) -> bool {
        if depth > 64 {
            return false;
        }
        match kind {
            Kind::Float => true,
            Kind::List(elem) => self.has_float_at(self.elem_to_kind(elem), depth + 1),
            Kind::Map(id) => {
                let map = self.collections.map_type(id);
                self.has_float_at(map.key.kind, depth + 1)
                    || self.has_float_at(map.val.kind, depth + 1)
            }
            Kind::Set(id) => {
                let set = self.collections.set_type(id);
                self.has_float_at(set.item.kind, depth + 1)
            }
            Kind::Record(id) => self.record_has_float_at(id, depth + 1),
            Kind::Enum(id) => self.enum_has_float_at(id, depth + 1),
            Kind::Int
            | Kind::Bool
            | Kind::Str
            | Kind::Theme
            | Kind::Window
            | Kind::Details(_)
            | Kind::None => false,
        }
    }

    pub fn record_has_float(&self, rec_id: usize) -> bool {
        self.record_has_float_at(rec_id, 0)
    }

    pub(super) fn child_list(kind: Kind, id: usize) -> bool {
        matches!(kind, Kind::List(ElemKind {base:ScalarKind::Record(child),..}) if child == id)
    }

    fn record_has_float_at(&self, rec_id: usize, depth: usize) -> bool {
        if depth > 64 {
            return false;
        }
        self.records[rec_id]
            .fields
            .iter()
            .any(|f| !Self::child_list(f.kind, rec_id) && self.has_float_at(f.kind, depth + 1))
    }

    pub fn enum_has_float(&self, enum_id: usize) -> bool {
        self.enum_has_float_at(enum_id, 0)
    }

    fn enum_has_float_at(&self, enum_id: usize, depth: usize) -> bool {
        if depth > 64 {
            return false;
        }
        self.enums[enum_id]
            .variants
            .iter()
            .flat_map(|v| &v.fields)
            .any(|f| self.has_float_at(f.kind, depth + 1))
    }

    pub fn statics(&self) -> &[String] {
        &self.statics
    }

    pub fn records(&self) -> &[RecordInfo<'a>] {
        &self.records
    }

    pub fn rust_elem_type(&self, elem: ElemKind) -> String {
        let base = match elem.base {
            ScalarKind::Int => "i64".to_owned(),
            ScalarKind::Float => "f64".to_owned(),
            ScalarKind::Bool => "bool".to_owned(),
            ScalarKind::Str => "Str".to_owned(),
            ScalarKind::Record(id) => format!("ByldRec{id}"),
            ScalarKind::Enum(id) => format!("ByldEnum{id}"),
            ScalarKind::List(id) => format!(
                "std::borrow::Cow<'static, [{}]>",
                self.rust_elem_type(self.nested_lists[id])
            ),
        };
        if elem.optional {
            format!("Option<{base}>")
        } else {
            base
        }
    }

    pub fn rust_type(&self, kind: Kind) -> String {
        match kind {
            Kind::Int => "i64".to_owned(),
            Kind::Float => "f64".to_owned(),
            Kind::Bool => "bool".to_owned(),
            Kind::Str => "Str".to_owned(),
            Kind::Record(id) => format!("ByldRec{id}"),
            Kind::Enum(id) => format!("ByldEnum{id}"),
            Kind::List(elem) => {
                format!("std::borrow::Cow<'static, [{}]>", self.rust_elem_type(elem))
            }
            Kind::Map(id) => {
                let map = self.collections.map_type(id);
                let k = self.rust_value_type(map.key.kind, map.key.optional);
                let v = self.rust_value_type(map.val.kind, map.val.optional);
                format!("ByldMap<{k}, {v}>")
            }
            Kind::Set(id) => {
                let set = self.collections.set_type(id);
                let t = self.rust_value_type(set.item.kind, set.item.optional);
                format!("ByldSet<{t}>")
            }
            Kind::Theme => "ByldTheme".to_owned(),
            Kind::Window => "Window".to_owned(),
            Kind::Details(_) => "Details<'_>".to_owned(),
            Kind::None => "()".to_owned(),
        }
    }

    pub fn rust_value_type(&self, kind: Kind, optional: bool) -> String {
        if kind == Kind::None {
            return "Option<()>".to_owned();
        }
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

    pub fn add_synthetic_record(&mut self, fields: Vec<RecordFieldInfo<'a>>) -> usize {
        if let Some(&existing) = self
            .synthetic_records
            .iter()
            .find(|&&id| self.records[id].fields == fields)
        {
            return existing;
        }
        let id = self.records.len();
        self.records.push(RecordInfo { fields });
        self.synthetic_records.push(id);
        id
    }

    pub fn record_field(&self, rec_id: usize, field: &str) -> Option<(usize, ValType)> {
        self.records[rec_id]
            .fields
            .iter()
            .enumerate()
            .find(|(_, f)| f.name == field)
            .map(|(i, f)| {
                (
                    i,
                    ValType {
                        kind: f.kind,
                        optional: f.optional,
                    },
                )
            })
    }

    /// Before 2027 a mismatched scalar literal kept its runtime type.
    /// Writes to the resulting slot must still agree with that storage.
    pub fn binding_value(
        &mut self,
        init: &Expr,
        scope: &Scope<'_>,
        ty: Option<&Type>,
        expected: Option<ValType>,
    ) -> Result<Value, Failure> {
        let value = self.compile_in(init, scope, expected)?;
        let value = self.coerce(value, expected);
        if self.root.editions.at(init.span()) < Edition::E2027
            && let Some(want) = expected
            && value.kind != want.kind
        {
            if value.kind == Kind::None {
                return Ok(self.none(want.kind));
            }
            if matches!(
                init,
                Expr::IntLit(..) | Expr::FloatLit(..) | Expr::StrLit(..)
            ) {
                return Ok(value);
            }
        }
        self.check_val_type(value, ty, false)?;
        Ok(value)
    }

    pub fn check_val_type(
        &mut self,
        actual: Value,
        ty: Option<&Type>,
        opt_flag: bool,
    ) -> Result<(), Failure> {
        if let Some(ty) = ty {
            if let Some(mut wants_opt) = bare_list_optional(ty) {
                if opt_flag {
                    wants_opt = true;
                }
                if actual.kind == Kind::None {
                    return if wants_opt {
                        Ok(())
                    } else {
                        Err((ty.span(), "none cannot be used for a non-optional value"))
                    };
                }
                if !matches!(actual.kind, Kind::List(_)) {
                    return Err((ty.span(), "unsupported type conversion"));
                }
                if actual.optional && !wants_opt {
                    return Err((
                        ty.span(),
                        "optional value cannot be used for a non-optional type",
                    ));
                }
                return Ok(());
            }
            let mut expected = self.val_type_from_type(ty)?;
            if opt_flag {
                expected.optional = true;
            }
            if actual.kind == Kind::None {
                return if expected.optional {
                    Ok(())
                } else {
                    Err((ty.span(), "none cannot be used for a non-optional value"))
                };
            }
            if expected.kind != actual.kind {
                return Err((ty.span(), "unsupported type conversion"));
            }
            if actual.optional && !expected.optional {
                return Err((
                    ty.span(),
                    "optional value cannot be used for a non-optional type",
                ));
            }
        }
        Ok(())
    }

    pub fn val_type_from_type(&mut self, ty: &Type) -> Result<ValType, Failure> {
        if let Type::Optional { inner, .. } = ty {
            let base = self.kind_from_type(inner)?;
            return Ok(ValType::opt(base));
        }
        let kind = self.kind_from_type(ty)?;
        Ok(ValType::plain(kind))
    }

    pub fn kind_from_type(&mut self, ty: &Type) -> Result<Kind, Failure> {
        if let Type::Optional { span, .. } = ty {
            return Err((*span, "nested optional types are not supported"));
        }
        if let Some(scalar) = Kind::from_scalar_type(ty) {
            return Ok(scalar);
        }
        let Type::Named { name, args, span } = ty else {
            return Err((
                ty.span(),
                "a callback is only supported as a parameter of a component",
            ));
        };
        if name.as_str() == "List" {
            let elem = self.list_elem_from_type(ty)?;
            return Ok(Kind::List(elem));
        }
        if name.as_str() == "Map" && args.len() == 2 {
            let key = self.val_type_from_type(&args[0])?;
            let val = self.val_type_from_type(&args[1])?;
            let id = self.collections.intern_map(key, val);
            self.mark_traits();
            return Ok(Kind::Map(id));
        }
        if name.as_str() == "Set" && args.len() == 1 {
            let item = self.val_type_from_type(&args[0])?;
            let id = self.collections.intern_set(item);
            self.mark_traits();
            return Ok(Kind::Set(id));
        }
        if !args.is_empty() {
            return Err((*span, "unsupported native type"));
        }
        if let Some(enum_id) = self.try_resolve_enum_name(name.as_str(), *span)? {
            return Ok(Kind::Enum(enum_id));
        }
        self.resolve_record_name(name.as_str(), *span)
            .map(Kind::Record)
    }

    pub fn list_elem_from_type(&mut self, ty: &Type) -> Result<ElemKind, Failure> {
        let Type::Named { name, args, span } = ty else {
            return Err((
                ty.span(),
                "expected a list of integers, floats, booleans, strings, enums or records",
            ));
        };
        if name.as_str() != "List" || args.len() != 1 {
            return Err((
                *span,
                "expected a list of integers, floats, booleans, strings, enums or records",
            ));
        }
        let vt = self.val_type_from_type(&args[0])?;
        self.list_elem_from_val(vt.kind, vt.optional)
            .ok_or((args[0].span(), "unsupported list element type"))
    }

    pub(super) fn try_resolve_enum_name(
        &mut self,
        name: &str,
        span: Span,
    ) -> Result<Option<usize>, Failure> {
        if let Some(&id) = self.enum_names.get(name) {
            return Ok(Some(id));
        }
        let Some(decl_index) = self.root.enums.iter().position(|e| e.name.as_str() == name) else {
            return Ok(None);
        };
        self.register_enum_index(decl_index, span).map(Some)
    }

    fn register_enum_index(&mut self, decl_index: usize, span: Span) -> Result<usize, Failure> {
        let decl = &self.root.enums[decl_index];
        let name = decl.name.as_str();
        if let Some(&id) = self.enum_names.get(name) {
            return Ok(id);
        }
        if !self.active_enums.insert(name) {
            return Err((span, "recursive enum types are not supported"));
        }
        let mut variants = Vec::with_capacity(decl.cases.len());
        let mut seen = HashSet::new();
        let mut error = None;
        for (case, case_span) in &decl.cases {
            if !seen.insert(case.as_str()) {
                error = Some((*case_span, "duplicate enum case"));
                break;
            }
            let mut fields = Vec::new();
            if let Some((_, carried)) = decl.fields.iter().find(|(c, _)| c == case) {
                for (fname, fty) in carried {
                    match self.val_type_from_type(fty) {
                        Ok(vt) => fields.push(EnumFieldInfo {
                            name: fname.as_str(),
                            kind: vt.kind,
                            optional: vt.optional,
                        }),
                        Err(err) => {
                            error = Some(err);
                            break;
                        }
                    }
                }
            }
            if error.is_some() {
                break;
            }
            variants.push(EnumVariantInfo {
                name: case.as_str(),
                fields,
            });
        }
        self.active_enums.remove(name);
        if let Some(err) = error {
            return Err(err);
        }
        let id = self.enums.len();
        self.enums.push(EnumInfo { variants });
        self.enum_names.insert(name, id);
        Ok(id)
    }

    pub(super) fn resolve_record_name(&mut self, name: &str, span: Span) -> Result<usize, Failure> {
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

    /// Registers a local `store` declaration as a record type and returns
    /// `(record_id, init_literal)`.
    pub(super) fn register_store_record(
        &mut self,
        decl_index: usize,
        span: Span,
    ) -> Result<(usize, String), Failure> {
        self.context_literal(decl_index, &[], &Scope::default(), span)
    }

    /// The record a `context` or a `store` is kept in, and one of its values:
    /// what is `written` for its fields, read in `scope`, and the defaults of
    /// the others, which read nothing of the view.
    pub(super) fn context_literal(
        &mut self,
        decl_index: usize,
        written: &[Arg],
        scope: &Scope<'_>,
        span: Span,
    ) -> Result<(usize, String), Failure> {
        let decl = &self.root.records[decl_index];
        if !decl.type_params.is_empty() {
            return Err((span, "generic store types are not supported"));
        }
        let name = decl.name.as_str();
        if !self.active_records.insert(name) {
            return Err((span, "recursive store types are not supported"));
        }
        let mut fields = Vec::with_capacity(decl.fields.len());
        let mut init_parts = Vec::with_capacity(decl.fields.len());
        let mut seen = HashSet::new();
        let empty = Scope::default();
        let mut error = None;
        for field in &decl.fields {
            if !seen.insert(field.name.as_str()) {
                error = Some((span, "duplicate store field"));
                break;
            }
            if decl.context && !decl.store && matches!(field.ty, Type::Function { .. }) {
                continue;
            }
            let given = written
                .iter()
                .find(|arg| arg.name.as_ref() == Some(&field.name));
            let (value, names) = match (given, &field.default) {
                (Some(arg), _) => (&arg.value, scope),
                (None, Some(default)) => (default, &empty),
                (None, None) => {
                    error = Some((span, "store field requires a default value"));
                    break;
                }
            };
            let mut vt = match self.val_type_from_type(&field.ty) {
                Ok(vt) => vt,
                Err(err) => {
                    error = Some(err);
                    break;
                }
            };
            if field.optional {
                vt.optional = true;
            }
            let val = match self.compile_in(value, names, Some(vt)) {
                Ok(v) => v,
                Err(err) => {
                    error = Some(err);
                    break;
                }
            };
            let val = self.coerce(val, Some(vt));
            if let Err(err) = self.check_val_type(val, Some(&field.ty), field.optional) {
                error = Some(err);
                break;
            }
            init_parts.push(self.owned(val).into_owned());
            fields.push(RecordFieldInfo {
                name: field.name.as_str().into(),
                kind: vt.kind,
                optional: vt.optional,
            });
        }
        self.active_records.remove(name);
        if let Some(err) = error {
            return Err(err);
        }
        let id = if let Some(&existing) = self.record_names.get(name) {
            existing
        } else {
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
            id
        };
        let mut literal = format!("ByldRec{id} {{ ");
        for (idx, part) in init_parts.iter().enumerate() {
            let _ = write!(literal, "f{idx}: {part}, ");
        }
        literal.push('}');
        Ok((id, literal))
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
        let mut children = Vec::new();
        for field in &decl.fields {
            if field.default.is_some() {
                error = Some((span, "defaulted record fields are not supported"));
                break;
            }
            if !seen.insert(field.name.as_str()) {
                error = Some((span, "duplicate record field"));
                break;
            }
            // A list provides indirection. Resolve its self reference only after
            // nested declarations have taken their own record indices.
            if let Type::Named {
                name: list, args, ..
            } = &field.ty
                && list.as_str() == "List"
                && let [
                    Type::Named {
                        name: child, args, ..
                    },
                ] = args.as_slice()
                && child.as_str() == name
                && args.is_empty()
            {
                children.push(fields.len());
                fields.push(RecordFieldInfo {
                    name: field.name.as_str().into(),
                    kind: Kind::None,
                    optional: field.optional,
                });
                continue;
            }
            match self.val_type_from_type(&field.ty) {
                Ok(mut vt) => {
                    if field.optional {
                        vt.optional = true;
                    }
                    fields.push(RecordFieldInfo {
                        name: field.name.as_str().into(),
                        kind: vt.kind,
                        optional: vt.optional,
                    });
                }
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
        for index in children {
            fields[index].kind = Kind::List(ElemKind {
                base: ScalarKind::Record(self.records.len()),
                optional: false,
            });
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
        for &(kind, span) in &self.shown_kinds {
            if self.kind_contains_reordered(kind, 0) {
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
        self.records[rec_id].fields.iter().any(|f| {
            !Self::child_list(f.kind, rec_id) && self.kind_contains_reordered(f.kind, depth + 1)
        })
    }

    fn kind_contains_reordered(&self, kind: Kind, depth: usize) -> bool {
        if depth > 64 {
            return true;
        }
        match kind {
            Kind::Record(inner) => self.contains_reordered(inner, depth + 1),
            Kind::Enum(enum_id) => {
                self.reordered_enums.contains(&enum_id)
                    || self.enums[enum_id]
                        .variants
                        .iter()
                        .flat_map(|v| &v.fields)
                        .any(|f| self.kind_contains_reordered(f.kind, depth + 1))
            }
            Kind::List(elem) => self.kind_contains_reordered(self.elem_to_kind(elem), depth + 1),
            Kind::Map(id) => {
                let map = self.collections.map_type(id);
                self.kind_contains_reordered(map.key.kind, depth + 1)
                    || self.kind_contains_reordered(map.val.kind, depth + 1)
            }
            Kind::Set(id) => {
                let set = self.collections.set_type(id);
                self.kind_contains_reordered(set.item.kind, depth + 1)
            }
            _ => false,
        }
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
        expected: Option<ValType>,
    ) -> Result<Value, Failure> {
        const NODES: usize = 100_000;
        const BYTES: usize = 16 * 1024 * 1024;
        if self.depth == 0 {
            self.expression_start = (self.nodes, self.generated_bytes);
        }
        if self.depth >= 128 || self.nodes - self.expression_start.0 >= NODES {
            return Err((expr.span(), "expression exceeds the compilation limit"));
        }
        if self.nodes >= NODES * self.budget_units {
            return Err((expr.span(), "project exceeds the expression count limit"));
        }
        self.depth += 1;
        self.nodes += 1;
        let result = self.compile_inner(expr, scope, expected).and_then(|value| {
            self.generated_bytes = self
                .generated_bytes
                .saturating_add(self.codes[value.code].len());
            if self.generated_bytes - self.expression_start.1 > BYTES
                || self.generated_bytes > BYTES * self.budget_units
            {
                Err((expr.span(), "expressions exceed the compilation limit"))
            } else {
                Ok(value)
            }
        });
        self.depth -= 1;
        result
    }

    /// Code that makes a value of `dst_ty` of `src_code`, which is one of
    /// `src_ty`, when a record of one holds every field of the other. `None` when
    /// they are the same or do not fit. Text is never read as an enum here: it
    /// may be none of its cases.
    pub(super) fn project_compat(
        &mut self,
        src_ty: ValType,
        dst_ty: ValType,
        src_code: &str,
    ) -> Option<String> {
        if src_ty == dst_ty || src_ty.optional != dst_ty.optional {
            return None;
        }
        if src_ty.optional {
            let inner = self.project_compat(
                ValType::plain(src_ty.kind),
                ValType::plain(dst_ty.kind),
                "_opt",
            )?;
            return Some(format!("({src_code}).as_ref().map(|_opt| {inner})"));
        }
        match (src_ty.kind, dst_ty.kind) {
            (Kind::Record(src), Kind::Record(dst)) => {
                let dst_fields: Vec<(String, Kind, bool)> = self.records[dst]
                    .fields
                    .iter()
                    .map(|f| (f.name.as_ref().to_owned(), f.kind, f.optional))
                    .collect();
                let mut out = format!("{{ let _sr = &({src_code}); ByldRec{dst} {{");
                for (di, (name, dkind, dopt)) in dst_fields.into_iter().enumerate() {
                    let (si, sf_ty) = self.record_field(src, &name)?;
                    let field_expr = format!("_sr.f{si}");
                    let dst_ft = ValType {
                        kind: dkind,
                        optional: dopt,
                    };
                    let val_expr = if sf_ty == dst_ft {
                        let tmp = if sf_ty.optional {
                            self.place_opt(sf_ty.kind, field_expr)
                        } else {
                            self.place(sf_ty.kind, field_expr)
                        };
                        self.mark_traits();
                        self.owned(tmp).into_owned()
                    } else {
                        // Two distinct recursive shapes would expand forever inline.
                        if Self::child_list(sf_ty.kind, src) && Self::child_list(dkind, dst) {
                            return None;
                        }
                        self.project_compat(sf_ty, dst_ft, &field_expr)?
                    };
                    let _ = write!(out, "f{di}: {val_expr},");
                }
                out.push_str("} }");
                Some(out)
            }
            (Kind::List(se), Kind::List(de)) => {
                let dst_kind = self.elem_to_kind(de);
                let dst_rust = self.rust_value_type(dst_kind, de.optional);
                let item_expr =
                    self.project_compat(self.elem_to_val(se), self.elem_to_val(de), "_it")?;
                Some(format!(
                    "std::borrow::Cow::<'static, [{dst_rust}]>::Owned(({src_code}).iter().map(|_it| {item_expr}).collect())"
                ))
            }
            _ => None,
        }
    }

    fn compile_inner(
        &mut self,
        expr: &Expr,
        scope: &Scope<'_>,
        expected: Option<ValType>,
    ) -> Result<Value, Failure> {
        if let Some((span, value)) = self.checked_reply
            && expr.span() == span
            && matches!(expr, Expr::Cast { .. })
        {
            return Ok(value);
        }
        let error = (expr.span(), "unsupported native expression");
        if let Some(case) = self
            .desugared
            .case_tests
            .get(&(expr.span().start, expr.span().end))
            && matches!(
                expr,
                Expr::Binary {
                    op: BinOp::Eq | BinOp::Or,
                    ..
                }
            )
        {
            let value = self.compile_in(pattern_input(expr), scope, None)?;
            if let Kind::Enum(id) = value.kind {
                let variant = self.enum_variant_index(id, case.as_str()).ok_or(error)?;
                let payload = if self.enums[id].variants[variant].fields.is_empty() {
                    ""
                } else {
                    " { .. }"
                };
                let pattern = format!("ByldEnum{id}::V{variant}{payload}");
                let pattern = if value.optional {
                    format!("Some({pattern})")
                } else {
                    pattern
                };
                return Ok(self.value(
                    Kind::Bool,
                    format!("matches!(&({}), {pattern})", self.code(value)),
                ));
            }
        }
        match expr {
            Expr::Cast { value, ty, span } => {
                let val = self.compile_in(value, scope, None)?;
                let dst_ty = self.val_type_from_type(ty)?;
                if let (Kind::Record(record), Kind::Enum(id)) = (val.kind, dst_ty.kind)
                    && !val.optional
                    && !dst_ty.optional
                {
                    return self.tagged_cast(val, record, id, *span);
                }
                if let Kind::Enum(id) = dst_ty.kind
                    && !dst_ty.optional
                    && let Expr::StrLit(parts, _) = value.as_ref()
                    && let [StrPart::Text(name)] = parts.as_slice()
                    && let Some(variant) = self.enum_variant_index(id, name)
                    && self.enums[id].variants[variant].fields.is_empty()
                {
                    return Ok(self.value(Kind::Enum(id), format!("ByldEnum{id}::V{variant}")));
                }
                let src_ty = ValType {
                    kind: val.kind,
                    optional: val.optional,
                };
                if src_ty == dst_ty {
                    return Ok(val);
                }
                let code = self.code(val).to_owned();
                let Some(projected) = self.project_compat(src_ty, dst_ty, &code) else {
                    return Err((
                        *span,
                        "expected a cast between records, or between lists of them",
                    ));
                };
                Ok(if dst_ty.optional {
                    self.value_opt(dst_ty.kind, projected)
                } else {
                    self.value(dst_ty.kind, projected)
                })
            }
            Expr::IntLit(n, _) | Expr::DurationLit(n, _) => {
                Ok(self.value(Kind::Int, format!("({n}_i64)")))
            }
            Expr::FloatLit(f, _) | Expr::AngleLit(f, _) => Ok(self
                .value(Kind::Float, float_literal(*f))
                .with_decimal(true)),
            Expr::StrLit(parts, span) => {
                if self.root.editions.at(*span) < Edition::E2027
                    && let Some(ValType {
                        kind: Kind::Enum(id),
                        ..
                    }) = expected
                    && let [StrPart::Text(name)] = parts.as_slice()
                    && let Some(variant) = self.enum_variant_index(id, name)
                    && self.enums[id].is_plain()
                {
                    return Ok(self.value(Kind::Enum(id), format!("ByldEnum{id}::V{variant}")));
                }
                self.text(parts, *span, scope)
            }
            Expr::Array(items, span) => self.compile_array(items, *span, scope, expected),
            Expr::MapLit(pairs, span) => self.compile_map_lit(pairs, *span, scope, expected),
            Expr::Index { base, index, span } => self.compile_index(base, index, *span, scope),
            Expr::OptionalMember { base, field, span } => {
                self.compile_optional_member(base, field.as_str(), *span, scope)
            }
            Expr::Ident(name, _) => {
                if let Some(&value) = scope.get(name) {
                    return Ok(value);
                }
                if scope.callback(name).is_some() {
                    return Err((
                        expr.span(),
                        "a callback is not a value: it can be called, handed to a component by its name, or compared with `none`",
                    ));
                }
                match name.as_str() {
                    "true" | "false" => {
                        return Ok(self.value(Kind::Bool, name.as_str()));
                    }
                    "none" if !self.root.consts.iter().any(|decl| decl.name == *name) => {
                        if let Some(exp) = expected.filter(|ty| ty.optional) {
                            return Ok(self.none(exp.kind));
                        }
                        return Ok(Value {
                            kind: Kind::None,
                            code: self.none(Kind::None).code,
                            place: false,
                            optional: true,
                            decimal: false,
                        });
                    }
                    _ => {}
                }
                self.constant(name.as_str(), expr)
            }
            Expr::Member { base, field, span } => {
                if let Expr::Ident(name, _) = base.as_ref()
                    && scope.context_callback(name, field).is_some()
                {
                    return Err((
                        *span,
                        "a callback is not a value: it can be called, handed to a component by its name, or compared with `none`",
                    ));
                }
                // `kit.gap` is a constant of the package `kit`, unless a name
                // bound here hides the package.
                if let Some(name) = qualified(expr)
                    && !name
                        .split_once('.')
                        .is_some_and(|(root, _)| scope.contains_key(&Symbol::intern(root)))
                {
                    if let Some(&value) = scope.get(&Symbol::intern(&name)) {
                        return Ok(value);
                    }
                    if self.root.consts.iter().any(|c| c.name.as_str() == name) {
                        return self.constant(&name, expr);
                    }
                }
                if let Expr::Ident(enum_name, _) = base.as_ref()
                    && !scope.contains_key(enum_name)
                    && !self
                        .root
                        .consts
                        .iter()
                        .any(|c| c.name.as_str() == enum_name.as_str())
                    && let Some(enum_id) = self.try_resolve_enum_name(enum_name.as_str(), *span)?
                {
                    let variant = self
                        .enum_variant_index(enum_id, field.as_str())
                        .ok_or((*span, "unknown enum case"))?;
                    if !self.enums[enum_id].variants[variant].fields.is_empty() {
                        return Err((*span, "enum case requires payload fields"));
                    }
                    return Ok(self.value(
                        Kind::Enum(enum_id),
                        format!("ByldEnum{enum_id}::V{variant}"),
                    ));
                }
                if let Some(case) = self.desugared.case_tests.get(&(span.start, span.end)) {
                    let base = self.compile_in(base, scope, None)?;
                    return self.case_field(base, case.as_str(), field.as_str(), *span);
                }
                // A concatenation observed only through its length needs no
                // allocation or common element representation. Keep contextual
                // typing for empty arrays, records and other inferred operands.
                if field.as_str() == "len"
                    && let Expr::Binary {
                        op: BinOp::Add,
                        lhs,
                        rhs,
                        ..
                    } = base.as_ref()
                    && let Expr::Ident(name, _) = lhs.as_ref()
                    && let Some(&left) = scope.get(name)
                    && matches!(left.kind, Kind::List(_))
                    && !left.optional
                    && let Expr::Array(items, _) = rhs.as_ref()
                    && !items.is_empty()
                    && items.iter().all(|item| {
                        matches!(
                            item,
                            Expr::IntLit(..) | Expr::StrLit(..) | Expr::FloatLit(..)
                        )
                    })
                    && self.root.editions.at(*span) < Edition::E2027
                {
                    let right = self.compile_in(rhs, scope, None)?;
                    let code = format!(
                        "(({}).len() + ({}).len()) as i64",
                        self.code(left),
                        self.code(right)
                    );
                    return Ok(self.value(Kind::Int, code));
                }
                if field.as_str() == "len"
                    && let Some(call) = LambdaCall::of(base)
                    && let Some(len) = self.compile_kept_len(call, scope)?
                {
                    return Ok(len);
                }
                let base_val = self.compile_in(base, scope, None)?;
                self.field_access(base_val, field.as_str(), *span)
            }
            Expr::Record {
                fields,
                spread,
                span,
            } => {
                if spread.is_none()
                    && let Some((enum_name, case_name)) =
                        self.desugared.enum_ctors.get(&(span.start, span.end))
                {
                    return self.compile_enum_ctor(
                        enum_name.as_str(),
                        case_name.as_str(),
                        fields,
                        *span,
                        scope,
                    );
                }
                self.compile_record(fields, spread.as_deref(), *span, scope, expected)
            }
            Expr::Block(stmts, span) => {
                let (tail, prefix) = stmts
                    .split_last()
                    .ok_or((*span, "expected a value in expression block"))?;
                let mut local = scope.child();
                let mut bindings = String::new();
                for stmt in prefix {
                    let Expr::Let {
                        name, value, ty, ..
                    } = stmt
                    else {
                        return Err((stmt.span(), "unsupported statement in expression block"));
                    };
                    let exp = ty
                        .as_ref()
                        .map(|t| self.val_type_from_type(t))
                        .transpose()?;
                    let compiled = self.compile_in(value, &local, exp)?;
                    let compiled = self.coerce(compiled, exp);
                    self.check_val_type(compiled, ty.as_ref(), false)?;
                    let var_name = format!("_el_{}_{}", self.depth, bindings.len());
                    let _ = writeln!(bindings, "let {var_name} = {};", self.owned(compiled));
                    let place_val = if compiled.optional {
                        self.place_opt(compiled.kind, var_name)
                    } else {
                        self.place(compiled.kind, var_name)
                    };
                    local.insert(name, place_val.with_decimal(compiled.decimal));
                }
                let tail_val = self.compile_in(tail, &local, expected)?;
                let tail_val = self.coerce(tail_val, expected);
                if bindings.is_empty() {
                    return Ok(tail_val);
                }
                let mut code = format!("{{ {bindings}");
                code.push_str(&self.owned(tail_val));
                code.push_str(" }");
                let block = if tail_val.optional {
                    self.value_opt(tail_val.kind, code)
                } else {
                    self.value(tail_val.kind, code)
                };
                Ok(block.with_decimal(tail_val.decimal))
            }
            Expr::Unary { op, rhs, .. } => {
                let value = self.compile_in(rhs, scope, None)?;
                let code = self.code(value);
                match (op, value.kind) {
                    (UnOp::Not, Kind::Bool) => {
                        if let Some(known) = self.known(value) {
                            Ok(self.value(Kind::Bool, if known { "false" } else { "true" }))
                        } else if value.optional {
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
                        let negated = if value.optional {
                            self.value_opt(Kind::Float, format!("({code}).map(|_v| -_v + 0.0)"))
                        } else {
                            self.value(Kind::Float, format!("(-({code}) + 0.0)"))
                        };
                        Ok(negated.with_decimal(value.decimal))
                    }
                    _ => Err(error),
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                self.compile_binary(*op, lhs, rhs, expr.span(), scope, expected)
            }
            Expr::If {
                cond,
                then,
                els: Some(els),
                span,
            }
            | Expr::Ternary {
                cond,
                then,
                els,
                span,
            } => {
                let cond_val = self.compile_in(cond, scope, None)?;
                if cond_val.kind != Kind::Bool {
                    return Err(error);
                }
                match self.known(cond_val) {
                    Some(true) => return self.compile_in(then, scope, expected),
                    Some(false) => return self.compile_in(els, scope, expected),
                    None => {}
                }
                // Bind the tested value by reference only in the arm where
                // it is present. This also keeps an inlined call from
                // evaluating a computed optional twice.
                let guard = optional_guard(cond, scope);
                let mut narrowed;
                let mut yes_scope = scope;
                let mut no_scope = scope;
                let mut pattern = None;
                if let Some((name, present)) = guard {
                    narrowed = scope.child();
                    if let Some(value) = narrowed.values.get_mut(name) {
                        let binding = format!("_present_{}", cond_val.code);
                        pattern = Some((
                            format!("let Some({binding}) = &({})", self.code(*value)),
                            present,
                        ));
                        *value = self.place(value.kind, format!("(*{binding})"));
                        if present {
                            yes_scope = &narrowed;
                        } else {
                            no_scope = &narrowed;
                        }
                    }
                }
                // Infer an empty first arm from its sibling. Only compilation
                // order changes: the generated conditional evaluates one arm.
                let inferred = if expected.is_none()
                    && matches!(then.as_ref(), Expr::Array(items, _) if items.is_empty())
                {
                    Some(self.compile_in(els, no_scope, None)?)
                } else {
                    None
                };
                let yes = self.compile_in(
                    then,
                    yes_scope,
                    expected.or_else(|| inferred.map(|v| ValType::plain(v.kind))),
                )?;
                let no_exp = expected.or(if yes.kind == Kind::None {
                    None
                } else {
                    Some(ValType {
                        kind: yes.kind,
                        optional: yes.optional,
                    })
                });
                let exhaustive = self
                    .desugared
                    .exhaustive_matches
                    .contains(&(span.start, span.end))
                    && matches!(els.as_ref(), Expr::Ident(name, at) if name.as_str() == "none" && at == span);
                let no = if exhaustive {
                    let scrutinee = self.compile_in(pattern_input(cond), scope, None)?;
                    if scrutinee.optional || !matches!(scrutinee.kind, Kind::Enum(_) | Kind::Bool) {
                        return Err((*span, "native match needs an else arm for this scrutinee"));
                    }
                    yes
                } else if let Some(no) = inferred {
                    no
                } else {
                    self.compile_in(els, no_scope, no_exp)?
                };
                let surely = |value: Value| value.decimal || value.kind == Kind::None;
                let decimal = surely(yes) && surely(no);
                let (yes, no, any_opt, result_kind) = self.unify_branches(yes, no, error)?;
                let mut text = String::from("(if ");
                let (yes, no) = if let Some((test, present)) = pattern {
                    text.push_str(&test);
                    if present { (yes, no) } else { (no, yes) }
                } else {
                    if cond_val.optional {
                        let _ = write!(text, "matches!({}, Some(true))", self.code(cond_val));
                    } else {
                        text.push_str(self.code(cond_val));
                    }
                    (yes, no)
                };
                text.push_str(" { ");
                self.push_branch(&mut text, yes, result_kind, any_opt);
                text.push_str(" } else { ");
                if exhaustive {
                    text.push_str("unreachable!()");
                } else {
                    self.push_branch(&mut text, no, result_kind, any_opt);
                }
                text.push_str(" })");
                let chosen = if any_opt {
                    self.value_opt(result_kind, text)
                } else {
                    self.value(result_kind, text)
                };
                Ok(chosen.with_decimal(decimal))
            }
            Expr::Call { callee, args, span } => {
                if let Expr::OptionalMember { base, field, .. } = callee.as_ref() {
                    let receiver = self.compile_in(base, scope, None)?;
                    let held = if receiver.optional {
                        self.value(receiver.kind, format!("_held{}", self.next_code()))
                            .with_decimal(receiver.decimal)
                    } else {
                        receiver
                    };
                    let slot =
                        Expr::Ident(Symbol::intern(&format!("$held{}", held.code)), base.span());
                    let result =
                        if let Some(call) = LambdaCall::on(&slot, field.as_str(), args, *span) {
                            let Expr::Ident(name, _) = &slot else {
                                unreachable!()
                            };
                            let mut inner = scope.child();
                            inner.insert(name, held);
                            self.compile_lambda_method(call, &inner, expected)?
                        } else {
                            self.compile_method_value(held, field.as_str(), args, *span, scope)?
                                .ok_or((*span, "unsupported native method"))?
                        };
                    if !receiver.optional {
                        return Ok(result);
                    }
                    let map = if result.optional { "and_then" } else { "map" };
                    let body = format!("|{}| {}", self.code(held), self.code(result));
                    let code = format!("({}).{map}({body})", self.owned(receiver));
                    return Ok(self
                        .value_opt(result.kind, code)
                        .with_decimal(result.decimal));
                }
                if let Some(value) = self.compile_callback(expr, scope, expected) {
                    return value;
                }
                if let Some(call) = LambdaCall::of(expr) {
                    return self.compile_lambda_method(call, scope, expected);
                }
                if let Expr::Member { base, field, .. } = callee.as_ref()
                    && let Some(result) =
                        self.compile_method(base, field.as_str(), args, *span, scope)?
                {
                    return Ok(result);
                }
                let name = qualified(callee).ok_or(error)?;
                if name == "Set" {
                    return self.compile_set_call(args, *span, scope, expected);
                }
                if name == "__float" {
                    let [arg] = args.as_slice() else {
                        return Err(error);
                    };
                    let val = self.compile_in(&arg.value, scope, None)?;
                    return if val.kind.is_numeric() {
                        Ok(self.widen(val, Some(Kind::Float)).with_decimal(true))
                    } else {
                        Err(error)
                    };
                }
                if name == "__whole" {
                    let [arg] = args.as_slice() else {
                        return Err(error);
                    };
                    let val = self.compile_in(&arg.value, scope, None)?;
                    return match val.kind {
                        Kind::Int => Ok(val),
                        Kind::Float => {
                            self.helpers |= HELPER_FLOAT_TO_INT;
                            let input = self.code(val);
                            let text = if val.optional {
                                format!("({input}).and_then(|n| byld_float_to_int(n.round()))")
                            } else {
                                format!("byld_float_to_int(({input}).round())")
                            };
                            Ok(self.value_opt(Kind::Int, text))
                        }
                        _ => Err(error),
                    };
                }
                if name == "__color" {
                    let [arg] = args.as_slice() else {
                        return Err(error);
                    };
                    let val = self.compile_in(&arg.value, scope, None)?;
                    if val.kind != Kind::Int {
                        return Err(error);
                    }
                    let tag = crate::lexer::COLOR_HAS_ALPHA_TAG;
                    let code = self.code(val);
                    return Ok(if val.optional {
                        self.value_opt(
                            Kind::Str,
                            format!(
                                "({code}).map(|_c: i64| {{ let _rgb = _c & 0x00FF_FFFF; if _c & {tag}i64 != 0 {{ Str::Owned(format!(\"#{{_rgb:06X}}{{:02X}}\", (_c >> 24) & 0xFF)) }} else {{ Str::Owned(format!(\"#{{_rgb:06X}}\")) }} }})"
                            ),
                        )
                    } else {
                        self.value(
                            Kind::Str,
                            format!(
                                "{{ let _c: i64 = {code}; let _rgb = _c & 0x00FF_FFFF; if _c & {tag}i64 != 0 {{ Str::Owned(format!(\"#{{_rgb:06X}}{{:02X}}\", (_c >> 24) & 0xFF)) }} else {{ Str::Owned(format!(\"#{{_rgb:06X}}\")) }} }}"
                            ),
                        )
                    });
                }
                if name == "__duration" {
                    let [arg] = args.as_slice() else {
                        return Err(error);
                    };
                    let val = self.compile_in(&arg.value, scope, None)?;
                    if val.kind != Kind::Int {
                        return Err(error);
                    }
                    let code = self.code(val);
                    return Ok(if val.optional {
                        self.value_opt(
                            Kind::Str,
                            format!("({code}).map(|_ms| Str::Owned(format!(\"{{_ms}}ms\")))"),
                        )
                    } else {
                        self.value(
                            Kind::Str,
                            format!("Str::Owned(format!(\"{{}}ms\", {code}))"),
                        )
                    });
                }
                if name == "__angle" {
                    let [arg] = args.as_slice() else {
                        return Err(error);
                    };
                    let val = self.compile_in(&arg.value, scope, None)?;
                    if !val.kind.is_numeric() {
                        return Err(error);
                    }
                    let val = self.widen(val, Some(Kind::Float));
                    let code = self.code(val);
                    return Ok(if val.optional {
                        self.value_opt(
                            Kind::Str,
                            format!(
                                "({code}).map(|_rad: f64| {{ let _deg = (_rad.to_degrees() * 100.0).round() / 100.0; Str::Owned(format!(\"{{_deg}}deg\")) }})"
                            ),
                        )
                    } else {
                        self.value(
                            Kind::Str,
                            format!(
                                "{{ let _rad: f64 = {code}; let _deg = (_rad.to_degrees() * 100.0).round() / 100.0; Str::Owned(format!(\"{{_deg}}deg\")) }}"
                            ),
                        )
                    });
                }
                if args.iter().any(|arg| arg.bind) {
                    return Err(error);
                }
                let index = self
                    .root
                    .helpers
                    .iter()
                    .position(|f| f.name.as_str() == name);
                let Some(index) = index else {
                    if name == "now"
                        && args.is_empty()
                        && !scope.contains_key(&Symbol::intern("now"))
                    {
                        if !self.in_action {
                            return Err((
                                callee.span(),
                                "`now()` reads the clock once, when an action runs",
                            ));
                        }
                        self.uses_clock = true;
                        return Ok(self.value(Kind::Str, "Str::Owned(_clock.local(_now_ms))"));
                    }
                    return Err(error);
                };
                let param_count = self.root.helpers[index].params.len();
                let mut ordered: Vec<Option<&crate::parser::ast::Arg>> = vec![None; param_count];
                let mut next_pos = 0usize;
                for arg in args {
                    let at = if let Some(name) = &arg.name {
                        self.root.helpers[index]
                            .params
                            .iter()
                            .position(|p| &p.name == name)
                            .ok_or(error)?
                    } else {
                        let at = next_pos;
                        next_pos += 1;
                        if at >= param_count {
                            return Err(error);
                        }
                        at
                    };
                    if ordered[at].is_some() {
                        return Err(error);
                    }
                    ordered[at] = Some(arg);
                }
                let mut values: Vec<Option<Value>> = Vec::with_capacity(param_count);
                for (i, slot) in ordered.into_iter().enumerate() {
                    let Some(arg) = slot else {
                        if self.root.helpers[index].params[i].default.is_none() {
                            return Err(error);
                        }
                        values.push(None);
                        continue;
                    };
                    let param = &self.root.helpers[index].params[i];
                    let generic = !self.root.helpers[index].type_params.is_empty();
                    let param_expected = if generic {
                        None
                    } else {
                        param
                            .ty
                            .as_ref()
                            .map(|ty| self.val_type_from_type(ty))
                            .transpose()?
                            .map(|mut vt| {
                                if param.optional {
                                    vt.optional = true;
                                }
                                vt
                            })
                    };
                    let val = self.compile_in(&arg.value, scope, param_expected)?;
                    let val = self.coerce(val, param_expected);
                    values.push(Some(val));
                }
                let sig = values
                    .iter()
                    .map(|opt| {
                        opt.map(|v| ValType {
                            kind: v.kind,
                            optional: v.optional,
                        })
                    })
                    .collect::<Vec<_>>();
                let id = self.specialize(false, index, sig, expr)?;
                let mut arg_code = String::new();
                let mut first = true;
                for val in values.into_iter().flatten() {
                    if !first {
                        arg_code.push_str(", ");
                    }
                    first = false;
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
            Expr::Lambda { span, .. }
                if matches!(
                    expected,
                    Some(ValType {
                        kind: Kind::Record(_),
                        ..
                    })
                ) && crate::infer::is_empty_braces(expr) =>
            {
                self.compile_record(&[], None, *span, scope, expected)
            }
            Expr::Lambda { span, .. } => {
                Err((*span, "a lambda is only supported in a list method"))
            }
            _ => Err(error),
        }
    }

    fn unify_branches(
        &mut self,
        mut a: Value,
        mut b: Value,
        error: Failure,
    ) -> Result<(Value, Value, bool, Kind), Failure> {
        if a.kind == Kind::None && b.kind == Kind::None {
            return Ok((a, b, true, Kind::None));
        }
        if a.kind == Kind::None {
            return Ok((a, b, true, b.kind));
        }
        if b.kind == Kind::None {
            return Ok((a, b, true, a.kind));
        }
        if a.kind.is_numeric() && b.kind.is_numeric() && a.kind != b.kind {
            a = self.widen(a, Some(Kind::Float));
            b = self.widen(b, Some(Kind::Float));
        }
        if a.kind != b.kind {
            return Err(error);
        }
        let any_opt = a.optional || b.optional;
        Ok((a, b, any_opt, a.kind))
    }

    fn push_branch(&mut self, out: &mut String, val: Value, target_kind: Kind, any_opt: bool) {
        if val.kind == Kind::None {
            out.push_str("None");
            return;
        }
        let val = if target_kind == Kind::Float && val.kind == Kind::Int {
            self.widen(val, Some(Kind::Float))
        } else {
            val
        };
        if any_opt && !val.optional {
            out.push_str("Some(");
            out.push_str(&self.owned(val));
            out.push(')');
        } else {
            out.push_str(&self.owned(val));
        }
    }

    /// `a..b`, which is the list of the whole numbers from `a` to before `b`.
    fn compile_range(
        &mut self,
        lhs: &Expr,
        rhs: &Expr,
        scope: &Scope<'_>,
    ) -> Result<Value, Failure> {
        let elem = ElemKind::INT;
        if let (Expr::IntLit(from, _), Expr::IntLit(to, _)) = (lhs, rhs)
            && (0..=MAX_FIXED_RANGE).contains(&to.saturating_sub(*from))
        {
            let numbers: Vec<String> = (*from..*to).map(|n| format!("{n}i64")).collect();
            let list = self.add_static_list(elem, &numbers.join(", "), numbers.len());
            let code = format!("std::borrow::Cow::<[i64]>::Borrowed(&{list})");
            return Ok(self.value(Kind::List(elem), code));
        }
        let mut ends = [const { String::new() }; 2];
        for (end, expr) in ends.iter_mut().zip([lhs, rhs]) {
            let value = self.compile_in(expr, scope, Some(ValType::plain(Kind::Int)))?;
            if value.optional || value.kind != Kind::Int {
                return Err((expr.span(), "expected a whole number"));
            }
            self.code(value).clone_into(end);
        }
        let ([from, to], most) = (ends, crate::interp::MAX_RANGE);
        let code = format!(
            "{{ let (_from, _to): (i64, i64) = ({from}, {to}); std::borrow::Cow::<[i64]>::Owned(if i128::from(_to) - i128::from(_from) > {most} {{ Vec::new() }} else {{ (_from.._to).collect() }}) }}"
        );
        Ok(self.value(Kind::List(elem), code))
    }

    fn compile_binary(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        span: Span,
        scope: &Scope<'_>,
        expected: Option<ValType>,
    ) -> Result<Value, Failure> {
        let error = (span, "unsupported native expression");
        if op == BinOp::Range {
            return self.compile_range(lhs, rhs, scope);
        }
        if matches!(op, BinOp::Eq | BinOp::Ne)
            && let Some(given) = argument_is_given(lhs, rhs, scope)
        {
            let holds = given == (op == BinOp::Ne);
            return Ok(self.value(Kind::Bool, if holds { "true" } else { "false" }));
        }
        if op == BinOp::Otherwise {
            // A missing member of an untyped record reads as nothing.
            // A declared record with a misspelling fails during checking.
            if let Expr::Member { base, field, .. } = lhs
                && let Expr::Ident(name, _) = base.as_ref()
                && let Some(record) = scope.get(name)
                && let Kind::Record(id) = record.kind
                && self.record_field(id, field.as_str()).is_none()
            {
                return self.compile_in(rhs, scope, expected);
            }
            let mut left = self.compile_token(lhs, scope, expected)?;
            if left.kind == Kind::None {
                let fallback = self.compile_in(rhs, scope, expected)?;
                let mut code = format!("{{ let _ = {}; ", self.code(left));
                code.push_str(&self.owned(fallback));
                code.push_str(" }");
                return Ok(self.rewritten(
                    Value {
                        place: false,
                        ..fallback
                    },
                    code,
                ));
            }
            if !left.optional {
                return Ok(left);
            }
            let rhs_exp = expected.or(Some(ValType::opt(left.kind)));
            let mut right = self.compile_in(rhs, scope, rhs_exp)?;
            if right.kind == Kind::None {
                return Ok(left);
            }
            if left.kind.is_numeric() && right.kind.is_numeric() && left.kind != right.kind {
                left = self.widen(left, Some(Kind::Float));
                right = self.widen(right, Some(Kind::Float));
            }
            if left.kind != right.kind {
                return Err(error);
            }
            let decimal = left.decimal && right.decimal;
            let left_owned = self.owned(left).into_owned();
            let right_owned = self.owned(right);
            let text = if right.optional {
                format!("match ({left_owned}) {{ Some(_v) => Some(_v), None => ({right_owned}) }}")
            } else {
                format!("match ({left_owned}) {{ Some(_v) => _v, None => ({right_owned}) }}")
            };
            let chosen = if right.optional {
                self.value_opt(left.kind, text)
            } else {
                self.value(left.kind, text)
            };
            return Ok(chosen.with_decimal(decimal));
        }
        let (mut left, mut right) = if matches!(op, BinOp::Eq | BinOp::Ne) {
            (
                self.compile_in(lhs, scope, None)?,
                self.compile_in(rhs, scope, None)?,
            )
        } else {
            let list = expected.filter(|v| op == BinOp::Add && matches!(v.kind, Kind::List(_)));
            let left = self.compile_token(lhs, scope, list)?;
            // A side that is known settles the answer, or leaves it to the
            // other one.
            let logical = matches!(op, BinOp::And | BinOp::Or);
            let settles = |known| known == (op == BinOp::Or);
            let known = if logical { self.known(left) } else { None };
            if known.is_some_and(settles) {
                return Ok(left);
            }
            let rhs_type = (op == BinOp::Add && matches!(left.kind, Kind::List(_)))
                .then(|| ValType::plain(left.kind));
            let right = self.compile_token(rhs, scope, rhs_type)?;
            let plain = |side: Value| side.kind == Kind::Bool && !side.optional;
            if logical
                && !(plain(left) && plain(right))
                && self.root.editions.at(span) < Edition::E2027
            {
                // Legacy precedence can put a non-boolean ternary on either
                // side. Evaluate it in place to preserve short-circuit reads.
                let boolean = |v: Value| {
                    let code = self.code(v);
                    match (v.kind, v.optional) {
                        (Kind::Bool, false) => format!("({code})"),
                        (Kind::Bool, true) => format!("({code}).unwrap_or(false)"),
                        _ => format!("{{ let _ = &({code}); false }}"),
                    }
                };
                let operator = if op == BinOp::And { "&&" } else { "||" };
                let code = format!("(({}) {operator} ({}))", boolean(left), boolean(right));
                return Ok(self.value(Kind::Bool, code));
            }
            if logical && plain(left) && plain(right) {
                match (known, self.known(right)) {
                    (Some(_), _) => return Ok(right),
                    (None, Some(known)) => {
                        return Ok(if settles(known) { right } else { left });
                    }
                    (None, None) => {}
                }
            }
            (left, right)
        };
        // Comparisons with `none`.
        if matches!(op, BinOp::Eq | BinOp::Ne)
            && (left.kind == Kind::None || right.kind == Kind::None)
        {
            if left.kind == Kind::None && right.kind == Kind::None {
                return Ok(self.value(Kind::Bool, if op == BinOp::Eq { "true" } else { "false" }));
            }
            let other = if left.kind == Kind::None { right } else { left };
            let code = if other.optional {
                let method = if op == BinOp::Eq {
                    "is_none"
                } else {
                    "is_some"
                };
                format!("({}).{method}()", self.code(other))
            } else if op == BinOp::Eq {
                "false".to_owned()
            } else {
                "true".to_owned()
            };
            return Ok(self.value(Kind::Bool, code));
        }
        if op == BinOp::Add && (left.kind == Kind::Str || right.kind == Kind::Str) {
            if left.kind == Kind::None || right.kind == Kind::None {
                return Ok(self.none(Kind::Str));
            }
            let scalar = |kind: Kind| kind.is_scalar() || matches!(kind, Kind::Enum(_));
            if !scalar(left.kind) || !scalar(right.kind) {
                return Err(error);
            }
            if matches!(left.kind, Kind::Enum(id) if !self.enums[id].is_plain())
                || matches!(right.kind, Kind::Enum(id) if !self.enums[id].is_plain())
            {
                return Err(error);
            }
            let show = |kind, name| {
                if matches!(kind, Kind::Enum(_)) {
                    format!("({name}).byld_text()")
                } else {
                    String::from(name)
                }
            };
            if left.optional || right.optional {
                let mut text = format!("match (&({}), &({})", self.code(left), self.code(right));
                let pattern = if left.optional && right.optional {
                    "(Some(_a), Some(_b))"
                } else if left.optional {
                    "(Some(_a), _b)"
                } else {
                    "(_a, Some(_b))"
                };
                let _ = write!(
                    text,
                    ") {{ {pattern} => Some(Str::Owned(format!(\"{{}}{{}}\", {}, {}))), _ => None }}",
                    show(left.kind, "_a"),
                    show(right.kind, "_b")
                );
                return Ok(self.value_opt(Kind::Str, text));
            }
            let text = format!(
                "Str::Owned(format!(\"{{}}{{}}\", {}, {}))",
                show(left.kind, self.code(left)),
                show(right.kind, self.code(right))
            );
            return Ok(self.value(Kind::Str, text));
        }
        // Mixed numeric promotion (Int <-> Float -> Float) for arithmetic and comparisons.
        if left.kind.is_numeric()
            && right.kind.is_numeric()
            && (left.kind == Kind::Float || right.kind == Kind::Float)
        {
            let decimal = left.decimal || right.decimal;
            left = self.widen(left, Some(Kind::Float));
            right = self.widen(right, Some(Kind::Float));
            // Two whole numbers kept as decimals divide as whole numbers. The
            // rest comes out the same either way, as nothing gives a `-0`.
            if !decimal && op == BinOp::Div {
                return Err((
                    span,
                    "whether this is whole number or decimal arithmetic is only known at run time: give one side a type with `let x: Float = …`, or write it as a decimal",
                ));
            }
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
                let body = match op {
                    BinOp::Div | BinOp::Rem => {
                        format!("if _b == 0.0 {{ 0.0 }} else {{ _a {sym} _b + 0.0 }}")
                    }
                    BinOp::Mul => String::from("(_a * _b + 0.0)"),
                    _ => format!("(_a {sym} _b)"),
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
                    let text = format!(
                        "match ({a_pre}{}{a_post}, {b_pre}{}{b_post}) {{ (Some(_a), Some(_b)) => Some({body}), _ => None }}",
                        self.code(left),
                        self.code(right),
                    );
                    return Ok(self.value_opt(Kind::Float, text).with_decimal(decimal));
                }
                let text = format!(
                    "{{ let _a: f64 = {}; let _b: f64 = {}; {body} }}",
                    self.code(left),
                    self.code(right)
                );
                return Ok(self.value(Kind::Float, text).with_decimal(decimal));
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
        if matches!(op, BinOp::Eq | BinOp::Ne)
            && let (Kind::Record(a), Kind::Record(b)) = (left.kind, right.kind)
            && a != b
            && !left.optional
            && !right.optional
        {
            let a_fields = &self.records[a].fields;
            if a_fields.len() != self.records[b].fields.len()
                || a_fields
                    .iter()
                    .any(|f| self.record_field(b, &f.name).is_none())
            {
                // Both operands still run, in source order.
                let text = format!(
                    "{{ let _ = &({}); let _ = &({}); {} }}",
                    self.code(left),
                    self.code(right),
                    op == BinOp::Ne
                );
                return Ok(self.value(Kind::Bool, text));
            }
        }
        if op == BinOp::Add
            && let (Kind::List(a), Kind::List(b)) = (left.kind, right.kind)
            && a != b
            && !left.optional
            && !right.optional
        {
            let base = match (a.base, b.base) {
                (a, b) if a == b => a,
                (ScalarKind::Int, ScalarKind::Float) | (ScalarKind::Float, ScalarKind::Int) => {
                    ScalarKind::Float
                }
                _ => return Err(error),
            };
            let elem = ElemKind {
                base,
                optional: a.optional || b.optional,
            };
            let mut items = |source: ElemKind, value| {
                let mut iter = self.iter_copy_items(source, value);
                if source.base != base {
                    iter.push_str(if source.optional {
                        ".map(|v| v.map(|n| n as f64))"
                    } else {
                        ".map(|n| n as f64)"
                    });
                }
                if !source.optional && elem.optional {
                    iter.push_str(".map(Some)");
                }
                iter
            };
            let lhs = items(a, left);
            let rhs = items(b, right);
            let ty = self.rust_elem_type(elem);
            return Ok(self.value(
                Kind::List(elem),
                format!("std::borrow::Cow::<[{ty}]>::Owned(({lhs}).chain({rhs}).collect())"),
            ));
        }
        if left.kind != right.kind {
            return Err(error);
        }
        let kind = left.kind;
        if matches!(op, BinOp::Eq | BinOp::Ne)
            && matches!(
                kind,
                Kind::List(_) | Kind::Map(_) | Kind::Set(_) | Kind::Record(_) | Kind::Enum(_)
            )
        {
            self.mark_traits();
            let (left, right) = if left.optional || right.optional {
                let ty = Some(ValType::opt(kind));
                (self.coerce(left, ty), self.coerce(right, ty))
            } else {
                (left, right)
            };
            let neg = if op == BinOp::Ne { "!" } else { "" };
            return Ok(self.value(
                Kind::Bool,
                format!(
                    "{neg}ByldEq::byld_eq(&({}), &({}))",
                    self.code(left),
                    self.code(right)
                ),
            ));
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

    fn compile_token(
        &mut self,
        expr: &Expr,
        scope: &Scope<'_>,
        expected: Option<ValType>,
    ) -> Result<Value, Failure> {
        if let Expr::Ident(name, _) = expr
            && name.as_str() == "none"
            && !scope.contains_key(name)
            && !self.root.consts.iter().any(|decl| decl.name == *name)
        {
            return Ok(self.value(Kind::Str, "Str::Borrowed(\"none\")"));
        }
        self.compile_in(expr, scope, expected)
    }

    pub(super) fn compile_array(
        &mut self,
        items: &[Expr],
        span: Span,
        scope: &Scope<'_>,
        expected: Option<ValType>,
    ) -> Result<Value, Failure> {
        let all_const = items.iter().all(is_const_item);
        let elem = match expected.map(|e| e.kind) {
            Some(Kind::List(elem)) => elem,
            Some(_) => return Err((span, "expected a different native type")),
            None => {
                let Some(first) = items.first() else {
                    return Err((span, "empty list needs a type annotation"));
                };
                let mut compiled = Vec::with_capacity(items.len());
                let mut base_kind: Option<Kind> = None;
                let mut any_opt = false;
                for item in items {
                    let val = self.compile_token(item, scope, None)?;
                    if val.kind == Kind::None {
                        any_opt = true;
                        compiled.push(val);
                        continue;
                    }
                    if val.optional {
                        any_opt = true;
                    }
                    match base_kind {
                        None => base_kind = Some(val.kind),
                        Some(k) if k == val.kind => {}
                        Some(k) if k.is_numeric() && val.kind.is_numeric() => {
                            base_kind = Some(Kind::Float);
                        }
                        _ => return Err((item.span(), "list elements must have the same type")),
                    }
                    compiled.push(val);
                }
                let Some(base_kind) = base_kind else {
                    return Err((span, "list of only none needs a type annotation"));
                };
                let elem = self
                    .list_elem_from_val(base_kind, any_opt)
                    .ok_or((first.span(), "unsupported list element type"))?;
                let elem_vt = self.elem_to_val(elem);
                let mut joined = String::new();
                for (i, val) in compiled.into_iter().enumerate() {
                    let val = self.coerce(val, Some(elem_vt));
                    if i > 0 {
                        joined.push_str(", ");
                    }
                    joined.push_str(&self.owned(val));
                }
                return if all_const && !joined.contains("byld_tr") {
                    let list_name = self.add_static_list(elem, &joined, items.len());
                    Ok(self.value(
                        Kind::List(elem),
                        format!(
                            "std::borrow::Cow::<[{}]>::Borrowed(&{list_name})",
                            self.rust_elem_type(elem)
                        ),
                    ))
                } else {
                    let elem_ty = self.rust_elem_type(elem);
                    Ok(self.value(
                        Kind::List(elem),
                        format!("std::borrow::Cow::<[{elem_ty}]>::Owned(vec![{joined}])"),
                    ))
                };
            }
        };
        let elem_vt = self.elem_to_val(elem);
        if items.is_empty() {
            let elem_ty = self.rust_elem_type(elem);
            return Ok(self.value(
                Kind::List(elem),
                format!("std::borrow::Cow::<[{elem_ty}]>::Borrowed(&[])"),
            ));
        }
        let mut joined = String::new();
        for (i, item) in items.iter().enumerate() {
            let val = self.compile_token(item, scope, Some(elem_vt))?;
            let val = self.coerce(val, Some(elem_vt));
            if val.kind != elem_vt.kind {
                return Err((item.span(), "list elements must have the same type"));
            }
            if val.optional && !elem_vt.optional {
                return Err((
                    item.span(),
                    "optional value cannot be stored in a non-optional list",
                ));
            }
            if i > 0 {
                joined.push_str(", ");
            }
            joined.push_str(&self.owned(val));
        }
        if all_const && !joined.contains("byld_tr") {
            let list_name = self.add_static_list(elem, &joined, items.len());
            Ok(self.value(
                Kind::List(elem),
                format!(
                    "std::borrow::Cow::<[{}]>::Borrowed(&{list_name})",
                    self.rust_elem_type(elem)
                ),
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
        // A nonempty separator always produces a first part, even for empty
        // input. Only materialize that part instead of allocating the list.
        if matches!(index, Expr::IntLit(0, _))
            && let Expr::Call { callee, args, .. } = base
            && let Expr::Member {
                base: receiver,
                field,
                ..
            } = callee.as_ref()
            && field.as_str() == "split"
            && let [arg] = args.as_slice()
            && arg.name.is_none()
            && !arg.bind
            && let Expr::StrLit(parts, _) = &arg.value
            && let [StrPart::Text(sep)] = parts.as_slice()
            && !sep.is_empty()
        {
            let text = self.compile_in(receiver, scope, None)?;
            if text.kind != Kind::Str || text.optional {
                return Err((receiver.span(), "expected text to split"));
            }
            let code = format!(
                "{{let _text:&str=&({}); Str::Owned(_text.split_once({sep:?}).map_or(_text, |(head,_)|head).to_owned())}}",
                self.code(text)
            );
            return Ok(self.value(Kind::Str, code));
        }
        if matches!(index, Expr::IntLit(0, _))
            && let Expr::Ident(name, _) = base
            && let Some(first) = scope.first(name)
        {
            return Ok(first);
        }
        if let Expr::Array(items, _) = base
            && let Some(picked) = self.compile_pick(items, index, scope)?
        {
            return Ok(picked);
        }
        let base_val = self.compile_in(base, scope, None)?;
        if let Kind::Map(map_id) = base_val.kind {
            return self.compile_map_index(base_val, map_id, index, span, scope);
        }
        if base_val.kind == Kind::Str {
            let idx = self.compile_in(index, scope, Some(ValType::plain(Kind::Int)))?;
            if idx.kind != Kind::Int || idx.optional {
                return Err((index.span(), "expected an integer text index"));
            }
            let nth = if self.root.editions.at(span) >= Edition::E2027 {
                self.helpers |= HELPER_GRAPHEMES;
                "byld_graphemes::split(_text).nth(_i).map(|s| Str::Owned(s.to_owned()))"
            } else {
                "_text.chars().nth(_i).map(|c| Str::Owned(c.to_string()))"
            };
            let source = self.code(base_val);
            let text = if base_val.optional {
                format!("({source}).as_deref()")
            } else {
                format!("Some(&*({source}))")
            };
            let code = format!(
                "match ({text}, usize::try_from({})) {{ (Some(_text), Ok(_i)) => {nth}, _ => None }}",
                self.code(idx)
            );
            return Ok(self.value_opt(Kind::Str, code));
        }
        let Kind::List(elem) = base_val.kind else {
            return Err((span, "expected a list to index"));
        };
        let idx = self.compile_in(index, scope, Some(ValType::plain(Kind::Int)))?;
        if idx.kind != Kind::Int || idx.optional {
            return Err((index.span(), "expected an integer list index"));
        }
        let opt_copy = self.copy_opt_suffix(elem);
        let get_expr = format!("_l.get(_i){opt_copy}");
        let code = if base_val.optional {
            format!(
                "match &({base}) {{ Some(_l) => match usize::try_from({idx}) {{ Ok(_i) => {get_expr}, Err(_) => None }}, None => None }}",
                base = self.code(base_val),
                idx = self.code(idx),
            )
        } else if base_val.place {
            format!(
                "match usize::try_from({idx}) {{ Ok(_i) => {{ let _l = &({base}); {get_expr} }}, Err(_) => None }}",
                base = self.code(base_val),
                idx = self.code(idx),
            )
        } else {
            format!(
                "{{ let _l = {base}; match usize::try_from({idx}) {{ Ok(_i) => {get_expr}, Err(_) => None }} }}",
                base = self.code(base_val),
                idx = self.code(idx),
            )
        };
        Ok(self.value_opt(self.elem_to_kind(elem), code))
    }

    fn compile_optional_member(
        &mut self,
        base: &Expr,
        field: &str,
        span: Span,
        scope: &Scope<'_>,
    ) -> Result<Value, Failure> {
        let base_val = self.compile_in(base, scope, None)?;
        if base_val.kind == Kind::None {
            return Ok(self.none(Kind::None));
        }
        if base_val.kind == Kind::Str && field == "len" {
            let length = self.field_access(base_val, field, span)?;
            return Ok(self.coerce(length, Some(ValType::opt(Kind::Int))));
        }
        if matches!(base_val.kind, Kind::List(_) | Kind::Map(_) | Kind::Set(_)) && field == "len" {
            let code = self.code(base_val);
            return if base_val.optional {
                Ok(self.value_opt(
                    Kind::Int,
                    format!("({code}).as_ref().map(|_l| _l.len() as i64)"),
                ))
            } else {
                Ok(self.value_opt(Kind::Int, format!("Some(({code}).len() as i64)")))
            };
        }
        let Kind::Record(rec_id) = base_val.kind else {
            return Err((span, "unsupported optional member access"));
        };
        let (idx, fty) = self
            .record_field(rec_id, field)
            .ok_or((span, "unknown record field"))?;
        let field_ref = format!("_r.f{idx}");
        let copy_expr = self.copy_val_expr(&field_ref);
        let code = if base_val.optional {
            if fty.optional {
                format!(
                    "({}).as_ref().and_then(|_r| {copy_expr})",
                    self.code(base_val)
                )
            } else {
                format!("({}).as_ref().map(|_r| {copy_expr})", self.code(base_val))
            }
        } else if fty.optional {
            let owned_field = format!("({}).f{idx}", self.code(base_val));
            if base_val.place {
                self.copy_val_expr(&owned_field)
            } else {
                owned_field
            }
        } else {
            let owned_field = format!("({}).f{idx}", self.code(base_val));
            let val = if base_val.place {
                self.copy_val_expr(&owned_field)
            } else {
                owned_field
            };
            format!("Some({val})")
        };
        Ok(self.value_opt(fty.kind, code))
    }

    fn compile_method(
        &mut self,
        base: &Expr,
        method: &str,
        args: &[crate::parser::ast::Arg],
        span: Span,
        scope: &Scope<'_>,
    ) -> Result<Option<Value>, Failure> {
        if !super::collections::is_collection_method(method)
            && !matches!(
                method,
                "trim"
                    | "toUpper"
                    | "toLower"
                    | "contains"
                    | "min"
                    | "max"
                    | "abs"
                    | "round"
                    | "floor"
                    | "ceil"
                    | "sin"
                    | "cos"
                    | "sqrt"
                    | "atan2"
                    | "toFloat"
                    | "toInt"
                    | "push"
                    | "removeAt"
                    | "insertAt"
                    | "updateAt"
                    | "reverse"
                    | "enumerate"
                    | "zip"
                    | "chunk"
                    | "take"
                    | "skip"
                    | "slice"
                    | "sort"
                    | "unique"
                    | "indexOf"
                    | "sum"
                    | "join"
                    | "get"
                    | "first"
                    | "last"
                    | "alpha"
                    | "mix"
                    | "lighten"
                    | "darken"
                    | "startsWith"
                    | "endsWith"
                    | "replace"
                    | "split"
                    | "urlEncoded"
                    | "formatDate"
            )
        {
            return Ok(None);
        }
        let expected = (method == "join"
            && matches!(base, Expr::Array(items, _) if items.is_empty()))
        .then_some(ValType::plain(Kind::List(ElemKind::STR)));
        let receiver = self.compile_in(base, scope, expected)?;
        self.compile_method_value(receiver, method, args, span, scope)
    }

    /// The code that looks for `needle` in a list with what `find` makes of the
    /// test for it. One that is nothing at times is `missing` then: a list whose
    /// items are all something does not have it.
    fn look_for(
        &mut self,
        needle: Value,
        list: Value,
        missing: &str,
        find: impl FnOnce(&str) -> String,
    ) -> String {
        let find = find(if needle.kind == Kind::Float {
            self.helpers |= HELPER_FLOAT_EQ;
            "byld_float_eq(*_x, _needle)"
        } else if matches!(needle.kind, Kind::List(_)) {
            self.helpers |= HELPER_TRAITS;
            "ByldEq::byld_eq(_x, &_needle)"
        } else {
            "*_x == _needle"
        });
        let bind = self.bind_borrowed_list(list);
        let owned = self.owned(needle);
        if needle.optional {
            format!("match {owned} {{ None => {missing}, Some(_needle) => {{ {bind} {find} }} }}")
        } else {
            format!("{{ let _needle = {owned}; {bind} {find} }}")
        }
    }

    /// A method of a text that may be nothing: it is nothing then, or what asks
    /// about the text says no, and a list of its pieces has none.
    fn compile_text_method(
        &mut self,
        base: Value,
        method: &str,
        args: &[crate::parser::ast::Arg],
        span: Span,
        scope: &Scope<'_>,
    ) -> Result<Option<Value>, Failure> {
        let text = self.place(Kind::Str, String::from("_s"));
        let Some(made) = self.compile_scalar_method(text, method, args, span, scope)? else {
            return Ok(None);
        };
        let (from, body) = (self.code(base), self.code(made));
        Ok(Some(match (made.kind, made.optional) {
            (Kind::Str, false) => {
                let code = format!("({from}).as_ref().map(|_s| {body})");
                self.value_opt(Kind::Str, code)
            }
            (Kind::Str, true) => {
                let code = format!("({from}).as_ref().and_then(|_s| {body})");
                self.value_opt(Kind::Str, code)
            }
            (Kind::Bool, _) => {
                let code = format!("({from}).as_ref().is_some_and(|_s| {body})");
                self.value(Kind::Bool, code)
            }
            (kind, _) => {
                let code = format!("({from}).as_ref().map_or_else(Default::default, |_s| {body})");
                self.value(kind, code)
            }
        }))
    }

    fn compile_method_value(
        &mut self,
        base_val: Value,
        method: &str,
        args: &[crate::parser::ast::Arg],
        span: Span,
        scope: &Scope<'_>,
    ) -> Result<Option<Value>, Failure> {
        let of_text = matches!(
            method,
            "trim"
                | "toUpper"
                | "toLower"
                | "startsWith"
                | "endsWith"
                | "replace"
                | "split"
                | "urlEncoded"
                | "formatDate"
        );
        if of_text && base_val.optional && base_val.kind == Kind::Str {
            return self.compile_text_method(base_val, method, args, span, scope);
        }
        let is_scalar_method = matches!(
            method,
            "trim"
                | "toUpper"
                | "toLower"
                | "abs"
                | "round"
                | "floor"
                | "ceil"
                | "sin"
                | "cos"
                | "sqrt"
                | "atan2"
                | "toFloat"
                | "toInt"
                | "startsWith"
                | "endsWith"
                | "replace"
                | "split"
                | "urlEncoded"
                | "formatDate"
        );
        if args.iter().any(|arg| arg.name.is_some() || arg.bind) {
            return Err((span, "unsupported method argument"));
        }
        if matches!(method, "alpha" | "mix" | "lighten" | "darken") {
            return self
                .color_method(base_val, method, args, span, scope)
                .map(Some);
        }

        if matches!(base_val.kind, Kind::Map(_) | Kind::Set(_)) {
            return self.compile_collection_method(base_val, method, args, span, scope);
        }
        if is_scalar_method
            || (matches!(method, "min" | "max") && !args.is_empty())
            || (matches!(method, "contains" | "indexOf" | "slice") && base_val.kind == Kind::Str)
        {
            return self.compile_scalar_method(base_val, method, args, span, scope);
        }
        let Kind::List(elem) = base_val.kind else {
            return Err((span, "unsupported native method"));
        };
        if base_val.optional {
            return Err((span, "cannot call method on an optional list"));
        }
        let elem_kind = self.elem_to_kind(elem);
        let common_list_method = matches!(
            method,
            "len"
                | "isEmpty"
                | "first"
                | "last"
                | "get"
                | "reverse"
                | "enumerate"
                | "zip"
                | "chunk"
                | "take"
                | "skip"
                | "slice"
        );
        let opt_list_method = matches!(method, "push" | "removeAt" | "insertAt" | "updateAt");
        if (elem.optional && !common_list_method && !opt_list_method)
            || (matches!(elem.base, ScalarKind::Enum(_)) && !common_list_method)
        {
            return Err((span, "unsupported method for this list element type"));
        }
        let elem_ty = self.rust_elem_type(elem);
        let err = (span, "unsupported list method call");
        let need_concrete = |v: Value, s: Span| {
            if v.optional {
                Err((s, "optional value is not supported as a method argument"))
            } else {
                Ok(v)
            }
        };
        let need_item =
            |this: &mut Self, expr: &Expr, scope: &Scope<'_>| -> Result<Value, Failure> {
                let item = this.compile_in(expr, scope, Some(this.elem_to_val(elem)))?;
                let item = this.widen(item, Some(elem_kind));
                let item = if elem.optional {
                    this.coerce(item, Some(this.elem_to_val(elem)))
                } else {
                    need_concrete(item, expr.span())?
                };
                if item.kind != elem_kind {
                    return Err(err);
                }
                Ok(item)
            };
        let value = match method {
            "push" => {
                let [arg] = args else { return Err(err) };
                let item = need_item(self, &arg.value, scope)?;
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
                    self.compile_in(&arg.value, scope, Some(ValType::plain(Kind::Int)))?,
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
                    self.compile_in(&idx_arg.value, scope, Some(ValType::plain(Kind::Int)))?,
                    idx_arg.value.span(),
                )?;
                if idx.kind != Kind::Int {
                    return Err(err);
                }
                let item = need_item(self, &item_arg.value, scope)?;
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
                    self.compile_in(&idx_arg.value, scope, Some(ValType::plain(Kind::Int)))?,
                    idx_arg.value.span(),
                )?;
                if idx.kind != Kind::Int {
                    return Err(err);
                }
                let item = need_item(self, &item_arg.value, scope)?;
                let mut text = format!("{{ let _i = {}; let _item = ", self.code(idx));
                text.push_str(&self.owned(item));
                let vec_code = self.vec_from_list(base_val, elem);
                let _ = write!(
                    text,
                    "; let mut _v = {vec_code}; if let Ok(_i) = usize::try_from(_i) && _i < _v.len() {{ _v[_i] = _item; }} std::borrow::Cow::<[{elem_ty}]>::Owned(_v) }}"
                );
                self.value(Kind::List(elem), text)
            }
            "zip" => {
                let [arg] = args else {
                    return Err(err);
                };
                let other = self.compile_in(&arg.value, scope, None)?;
                let Kind::List(second) = other.kind else {
                    return Err(err);
                };
                if other.optional {
                    return Err(err);
                }
                let (record, ordered) = self.record_of(
                    &[
                        ("first", elem_kind, elem.optional),
                        ("second", self.elem_to_kind(second), second.optional),
                    ],
                    span,
                )?;
                let (x, y) = if ordered { (0, 1) } else { (1, 0) };
                let left = self.iter_copy_items(elem, base_val);
                let right = self.iter_copy_items(second, other);
                self.value(Kind::List(ElemKind {base: ScalarKind::Record(record),optional:false}),
                    format!("std::borrow::Cow::<[ByldRec{record}]>::Owned(({left}).zip({right}).map(|(a,b)| ByldRec{record}{{ f{x}:a, f{y}:b }}).collect())"))
            }
            "chunk" => {
                let [arg] = args else {
                    return Err(err);
                };
                let width = self.compile_in(&arg.value, scope, Some(ValType::plain(Kind::Int)))?;
                if width.kind != Kind::Int || width.optional {
                    return Err(err);
                }
                let group = self.list_elem_from_val(base_val.kind, false).ok_or(err)?;
                let suffix = self.copy_iter_suffix(elem);
                let source = self.code(base_val);
                let size = self.code(width);
                let code = format!(
                    "{{let _xs=&({source}); let _n={size}; std::borrow::Cow::<[std::borrow::Cow<'static,[{elem_ty}]>]>::Owned(if _n <= 0 {{ Vec::new() }} else {{ _xs.chunks(usize::try_from(_n).unwrap_or(usize::MAX)).map(|part| std::borrow::Cow::Owned(part.iter(){suffix}.collect())).collect() }})}}"
                );
                self.value(Kind::List(group), code)
            }
            "enumerate" => {
                if !args.is_empty() {
                    return Err(err);
                }
                let (record, ordered) = self.record_of(
                    &[
                        ("index", Kind::Int, false),
                        ("item", elem_kind, elem.optional),
                    ],
                    span,
                )?;
                let (index, item) = if ordered { (0, 1) } else { (1, 0) };
                let items = if base_val.place {
                    self.iter_copy_items(elem, base_val)
                } else {
                    format!("({}).into_owned().into_iter()", self.code(base_val))
                };
                let pairs = ElemKind {
                    base: ScalarKind::Record(record),
                    optional: false,
                };
                self.value(
                    Kind::List(pairs),
                    format!("std::borrow::Cow::<[ByldRec{record}]>::Owned({items}.enumerate().map(|(i, v)| ByldRec{record} {{ f{index}: i as i64, f{item}: v }}).collect())"),
                )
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
                    ElemKind {
                        base: ScalarKind::Record(_),
                        ..
                    } => "std::cmp::Ordering::Equal",
                    ElemKind::FLOAT => "_a.total_cmp(_b)",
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
                    self.compile_in(&arg.value, scope, Some(ValType::plain(Kind::Int)))?,
                    arg.value.span(),
                )?;
                if n.kind != Kind::Int {
                    return Err(err);
                }
                let iter_copy = self.copy_iter_suffix(elem);
                let bind = self.bind_borrowed_list(base_val);
                let iter_method = if method == "take" { "take" } else { "skip" };
                self.value(
                    Kind::List(elem),
                    format!(
                        "{{ let _n = usize::try_from(({}).max(0)).unwrap_or(usize::MAX); {bind} std::borrow::Cow::<[{elem_ty}]>::Owned(_xs.iter().{iter_method}(_n){iter_copy}.collect()) }}",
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
                    self.compile_in(&start_arg.value, scope, Some(ValType::plain(Kind::Int)))?,
                    start_arg.value.span(),
                )?;
                if start.kind != Kind::Int {
                    return Err(err);
                }
                let end_val = if let Some(b) = end_arg {
                    let end = need_concrete(
                        self.compile_in(&b.value, scope, Some(ValType::plain(Kind::Int)))?,
                        b.value.span(),
                    )?;
                    if end.kind != Kind::Int {
                        return Err(err);
                    }
                    Some(end)
                } else {
                    None
                };
                let iter_copy = self.copy_iter_suffix(elem);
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
                        "{{ {bind} let _len = _xs.len(); let _a = usize::try_from(({}).max(0)).unwrap_or(_len).min(_len); {end_stmt} std::borrow::Cow::<[{elem_ty}]>::Owned(_xs[_a.._b].iter(){iter_copy}.collect()) }}",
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
                let eq_check = if elem == ElemKind::FLOAT {
                    self.helpers |= HELPER_FLOAT_EQ;
                    "byld_float_eq(*_y, *_v)"
                } else if matches!(elem.base, ScalarKind::List(_)) {
                    self.helpers |= HELPER_TRAITS;
                    "ByldEq::byld_eq(_y, _v)"
                } else {
                    "_y == _v"
                };
                self.value(
                    Kind::List(elem),
                    format!(
                        "{{ {bind} let mut _out = Vec::new(); for _v in _xs.iter() {{ let mut _seen = false; for _y in &_out {{ if {eq_check} {{ _seen = true; break; }} }} if !_seen {{ _out.push({copy_item}); }} }} std::borrow::Cow::<[{elem_ty}]>::Owned(_out) }}"
                    ),
                )
            }
            "contains" => {
                let [arg] = args else { return Err(err) };
                let needle = self.compile_in(&arg.value, scope, Some(self.elem_to_val(elem)))?;
                let needle = self.widen(needle, Some(elem_kind));
                if needle.kind != elem_kind {
                    return Err(err);
                }
                let text = self.look_for(needle, base_val, "false", |eq| {
                    format!(
                        "{{ let mut _hit = false; for _x in _xs.iter() {{ if {eq} {{ _hit = true; break; }} }} _hit }}"
                    )
                });
                self.value(Kind::Bool, text)
            }
            "indexOf" => {
                let [arg] = args else { return Err(err) };
                let needle = self.compile_in(&arg.value, scope, Some(self.elem_to_val(elem)))?;
                let needle = self.widen(needle, Some(elem_kind));
                if needle.kind != elem_kind {
                    return Err(err);
                }
                let text = self.look_for(needle, base_val, "-1", |eq| {
                    format!(
                        "{{ let mut _pos = -1_i64; for (_i, _x) in _xs.iter().enumerate() {{ if {eq} {{ _pos = i64::try_from(_i).unwrap_or(-1); break; }} }} _pos }}"
                    )
                });
                self.value(Kind::Int, text)
            }
            "sum" => {
                if !args.is_empty() {
                    return Err((span, "sum takes no arguments"));
                }
                match elem {
                    ElemKind::INT => {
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
                    ElemKind::FLOAT => {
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
                    self.compile_in(&arg.value, scope, Some(ValType::plain(Kind::Str)))?,
                    arg.value.span(),
                )?;
                if sep.kind != Kind::Str {
                    return Err(err);
                }
                let mut text = String::from("{ let _sep = ");
                text.push_str(&self.owned(sep));
                let bind = self.bind_borrowed_list(base_val);
                let push_item = match elem {
                    ElemKind::INT | ElemKind::FLOAT => {
                        "let _ = std::fmt::Write::write_fmt(&mut _out, format_args!(\"{}\", _x));"
                    }
                    ElemKind::BOOL => "_out.push_str(if *_x { \"true\" } else { \"false\" });",
                    ElemKind::STR => "_out.push_str(_x);",
                    _ => return Err(err),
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
                    self.compile_in(&arg.value, scope, Some(ValType::plain(Kind::Int)))?,
                    arg.value.span(),
                )?;
                if idx.kind != Kind::Int {
                    return Err(err);
                }
                let opt_copy = self.copy_opt_suffix(elem);
                let bind = self.bind_borrowed_list(base_val);
                self.value_opt(
                    elem_kind,
                    format!(
                        "{{ let _i = {}; {bind} match usize::try_from(_i) {{ Ok(_i) => _xs.get(_i){opt_copy}, Err(_) => None }} }}",
                        self.code(idx)
                    ),
                )
            }
            "first" | "last" => {
                if !args.is_empty() {
                    return Err(err);
                }
                let bind = self.bind_borrowed_list(base_val);
                let opt_copy = self.copy_opt_suffix(elem);
                let end = if method == "last" { "last" } else { "first" };
                self.value_opt(elem_kind, format!("{{ {bind} _xs.{end}(){opt_copy} }}"))
            }
            "min" | "max" => {
                if !args.is_empty() {
                    return Err(err);
                }
                let bind = self.bind_borrowed_list(base_val);
                let iter_copy = self.copy_iter_suffix(elem);
                let pick = if method == "max" { "max_by" } else { "min_by" };
                let cmp = match elem {
                    ElemKind {
                        base: ScalarKind::Record(_),
                        ..
                    } => "std::cmp::Ordering::Equal",
                    ElemKind::FLOAT => "_a.total_cmp(_b)",
                    _ => "_a.cmp(_b)",
                };
                self.value_opt(
                    elem_kind,
                    format!("{{ {bind} _xs.iter().{pick}(|_a, _b| {cmp}){iter_copy} }}"),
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
                self.widen(base, Some(Kind::Float)).with_decimal(true)
            }
            (Kind::Str, "trim" | "toUpper" | "toLower") if args.is_empty() && !base.optional => {
                let op = match method {
                    "trim" => "trim().into()",
                    "toUpper" => "to_uppercase()",
                    _ => "to_lowercase()",
                };
                self.value(Kind::Str, format!("Str::Owned(({code}).{op})"))
            }
            (Kind::Str, "startsWith" | "endsWith") if !base.optional => {
                let [arg] = args else { return Err(err) };
                let part = self.text_argument(arg, scope)?;
                let op = if method == "startsWith" {
                    "starts_with"
                } else {
                    "ends_with"
                };
                let text = format!(
                    "({}).as_ref().{op}(({part}).as_ref() as &str)",
                    self.codes[base.code]
                );
                self.value(Kind::Bool, text)
            }
            (Kind::Str, "replace") if !base.optional => {
                let [from, to] = args else { return Err(err) };
                let from = self.text_argument(from, scope)?;
                let to = self.text_argument(to, scope)?;
                self.helpers |= HELPER_REPLACE;
                let text = format!(
                    "byld_replace(&({}), &({from}), &({to}))",
                    self.codes[base.code]
                );
                self.value(Kind::Str, text)
            }
            (Kind::Str, "split") if !base.optional => {
                let [arg] = args else { return Err(err) };
                let sep = self.text_argument(arg, scope)?;
                let graphemes = self.root.editions.at(span) >= Edition::E2027;
                if graphemes {
                    self.helpers |= HELPER_GRAPHEMES;
                }
                self.helpers |= HELPER_SPLIT;
                let units = if graphemes {
                    "byld_graphemes::split(_s)"
                } else {
                    "byld_scalars(_s)"
                };
                let text = format!(
                    "{{ let _s: &str = &({}); byld_split(_s, &({sep}), {units}) }}",
                    self.codes[base.code]
                );
                self.value(Kind::List(ElemKind::STR), text)
            }
            (Kind::Str, "slice") if !base.optional => {
                if args.is_empty() || args.len() > 2 {
                    return Err(err);
                }
                let from =
                    self.compile_in(&args[0].value, scope, Some(ValType::plain(Kind::Int)))?;
                if from.kind != Kind::Int || from.optional {
                    return Err(err);
                }
                let to_code = if let Some(arg) = args.get(1) {
                    let to = self.compile_in(&arg.value, scope, Some(ValType::plain(Kind::Int)))?;
                    if to.kind != Kind::Int || to.optional {
                        return Err(err);
                    }
                    format!("Some({})", self.code(to))
                } else {
                    String::from("None")
                };
                let graphemes = self.root.editions.at(span) >= Edition::E2027;
                if graphemes {
                    self.helpers |= HELPER_GRAPHEMES;
                }
                self.helpers |= HELPER_SLICE;
                let units = if graphemes {
                    "byld_graphemes::split"
                } else {
                    "byld_scalars"
                };
                let text = format!(
                    "byld_cut({units}(&({})), {}, {to_code})",
                    self.codes[base.code],
                    self.code(from)
                );
                self.value(Kind::Str, text)
            }
            (Kind::Str, "indexOf") if !base.optional => {
                let [arg] = args else { return Err(err) };
                let needle = self.text_argument(arg, scope)?;
                let graphemes = self.root.editions.at(span) >= Edition::E2027;
                if graphemes {
                    self.helpers |= HELPER_GRAPHEMES;
                }
                self.helpers |= HELPER_INDEX_OF;
                let count = if graphemes {
                    "byld_graphemes::count"
                } else {
                    "|text| text.chars().count()"
                };
                let text = format!(
                    "byld_index_of(&({}), &({needle}), {count})",
                    self.codes[base.code]
                );
                self.value(Kind::Int, text)
            }
            (Kind::Str, "urlEncoded") if args.is_empty() && !base.optional => {
                self.helpers |= HELPER_URL;
                let text = format!("byld_url(&({code}))");
                self.value(Kind::Str, text)
            }
            (Kind::Str, "formatDate") if !base.optional => {
                let [arg] = args else { return Err(err) };
                let pattern = self.text_argument(arg, scope)?;
                self.helpers |= HELPER_DATES;
                let text = format!(
                    "byld_dates::format_date(({}).as_ref(), ({pattern}).as_ref()).map(Str::Owned)",
                    self.codes[base.code]
                );
                self.value_opt(Kind::Str, text)
            }
            (Kind::Str, "contains") => {
                let [arg] = args else { return Err(err) };
                let needle = self.compile_in(&arg.value, scope, Some(ValType::plain(Kind::Str)))?;
                if needle.kind != Kind::Str || needle.optional {
                    return Err(err);
                }
                let needle_code = &self.codes[needle.code];
                let code = &self.codes[base.code];
                if base.optional {
                    let text = format!(
                        "({code}).as_ref().is_some_and(|_s| _s.contains(({needle_code}).as_ref()))"
                    );
                    self.value(Kind::Bool, text)
                } else {
                    let text = format!("({code}).as_ref().contains(({needle_code}).as_ref())");
                    self.value(Kind::Bool, text)
                }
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
                .with_decimal(true)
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
                .with_decimal(base.decimal)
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
                .with_decimal(true)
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
                self.value(Kind::Float, text).with_decimal(true)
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

    /// The code of an argument that has to be text.
    fn text_argument(&mut self, arg: &Arg, scope: &Scope<'_>) -> Result<String, Failure> {
        let value = self.compile_in(&arg.value, scope, Some(ValType::plain(Kind::Str)))?;
        if value.kind != Kind::Str || value.optional {
            return Err((arg.value.span(), "expected text"));
        }
        Ok(self.code(value).to_owned())
    }

    /// Writes the helpers for text the view calls.
    pub fn emit_text_helpers(&self, out: &mut String) {
        for (mask, code) in [
            (HELPER_REPLACE, REPLACE),
            (HELPER_SPLIT, SPLIT),
            (HELPER_URL, URL),
            (HELPER_SPLIT | HELPER_SLICE, SCALARS),
            (HELPER_INDEX_OF, INDEX_OF),
            (HELPER_SLICE, CUT),
        ] {
            if self.helpers & mask != 0 {
                out.push_str(code);
            }
        }
        // The interpreter's own, which are all standard library.
        for (mask, name, code) in [
            (
                HELPER_DATES,
                "byld_dates",
                include_str!("../interp/dates.rs"),
            ),
            (
                HELPER_GRAPHEMES,
                "byld_graphemes",
                include_str!("../interp/graphemes.rs"),
            ),
        ] {
            if self.helpers & mask != 0 {
                let code = code
                    .split_once("#[cfg(test)]")
                    .map_or(code, |(code, _)| code);
                let _ = writeln!(
                    out,
                    "#[allow(dead_code, clippy::pedantic)]\nmod {name} {{\n{code}}}"
                );
            }
        }
    }

    fn bind_borrowed_list(&self, list: Value) -> String {
        let code = self.code(list);
        if list.place {
            format!("let _xs = &({code});")
        } else {
            format!("let _xs = {code};")
        }
    }

    /// The code copying the place `place` that holds a value of type `ty`.
    fn copy_val_expr(&mut self, place: &str) -> String {
        self.mark_traits();
        format!("ByldCopy::byld_copy(&{place})")
    }

    fn copy_item_expr(&mut self, elem: ElemKind, var: &str) -> String {
        if self.needs_copy(self.elem_to_kind(elem)) {
            self.helpers |= HELPER_TRAITS;
            format!("ByldCopy::byld_copy({var})")
        } else {
            format!("*{var}")
        }
    }

    fn copy_iter_suffix(&mut self, elem: ElemKind) -> &'static str {
        if self.needs_copy(self.elem_to_kind(elem)) {
            self.helpers |= HELPER_TRAITS;
            ".map(ByldCopy::byld_copy)"
        } else {
            ".copied()"
        }
    }

    fn copy_opt_suffix(&mut self, elem: ElemKind) -> &'static str {
        let needs = self.needs_copy(self.elem_to_kind(elem));
        if needs {
            self.helpers |= HELPER_TRAITS;
        }
        match (elem.optional, needs) {
            (true, true) => ".and_then(Option::as_ref).map(ByldCopy::byld_copy)",
            (true, false) => ".copied().flatten()",
            (false, true) => ".map(ByldCopy::byld_copy)",
            (false, false) => ".copied()",
        }
    }

    fn iter_copy_items(&mut self, elem: ElemKind, list: Value) -> String {
        if self.needs_copy(self.elem_to_kind(elem)) {
            self.helpers |= HELPER_TRAITS;
            format!(
                "({}).iter().map(ByldCopy::byld_copy)",
                self.codes[list.code]
            )
        } else {
            format!("({}).iter().copied()", self.codes[list.code])
        }
    }

    pub(super) fn vec_from_list(&mut self, list: Value, elem: ElemKind) -> String {
        if !list.place {
            return format!("({}).into_owned()", self.codes[list.code]);
        }
        if self.needs_copy(self.elem_to_kind(elem)) {
            self.helpers |= HELPER_TRAITS;
            format!(
                "({}).iter().map(ByldCopy::byld_copy).collect::<Vec<_>>()",
                self.codes[list.code]
            )
        } else {
            format!("({}).to_vec()", self.codes[list.code])
        }
    }

    fn field_access(&mut self, base: Value, field: &str, span: Span) -> Result<Value, Failure> {
        if base.kind == Kind::None {
            // A plain member read faults when it runs. An optional read
            // bypasses this path. Report once per site, even across frames.
            let message = format!(
                "warning[ReadOfNothing]: `.{field}` was read from nothing at bytes {}..{}",
                span.start, span.end
            );
            return Ok(self.value_opt(
                Kind::None,
                format!(
                    r#"{{ static WARN: std::sync::Once = std::sync::Once::new();
                    WARN.call_once(|| eprintln!("{{}}", {message:?}));
                    None::<()> }}"#
                ),
            ));
        }
        if matches!(base.kind, Kind::List(_) | Kind::Map(_) | Kind::Set(_)) && field == "len" {
            return Ok(self.compile_collection_len(base));
        }
        if base.kind == Kind::Theme {
            return self.token(base, field, span);
        }
        if base.kind == Kind::Window {
            return self.window_field(base, field, span);
        }
        if let Kind::Details(hands) = base.kind {
            let field = hands
                .field(field)
                .ok_or((span, "this event hands over no such value"))?;
            if matches!(field, "at" | "screen") {
                let point = if field == "at" {
                    super::area::Hands::Point
                } else {
                    super::area::Hands::Screen
                };
                return Ok(self.place(Kind::Details(point), self.code(base).to_owned()));
            }
            let code = format!("{}.{field}", self.code(base));
            return Ok(match field {
                "image" => self.value_opt(Kind::List(ElemKind::INT), format!("{code}.map(|bytes| std::borrow::Cow::<[i64]>::Owned(bytes.iter().copied().map(i64::from).collect()))")),
                "files" | "urls" => self.value(Kind::List(ElemKind::STR), format!("std::borrow::Cow::<[Str]>::Owned({code}.iter().cloned().map(Str::Owned).collect())")),
                "text" => self.value_opt(Kind::Str, format!("{code}.map(|s| Str::Owned(s.to_owned()))")),
                "precise" | "outside" => self.place(Kind::Bool, code),
                "direction" | "phase" => self.place(Kind::Str, format!("Str::Borrowed({code})")),
                _ => self.place(Kind::Float, code).with_decimal(true),
            });
        }
        if base.kind == Kind::Str && field == "len" {
            let graphemes = self.root.editions.at(span) >= Edition::E2027;
            if graphemes {
                self.helpers |= HELPER_GRAPHEMES;
            }
            let code = self.code(base);
            let expr = if graphemes {
                format!("(byld_graphemes::count(AsRef::<str>::as_ref(&({code}))) as i64)")
            } else {
                format!("(AsRef::<str>::as_ref(&({code})).chars().count() as i64)")
            };
            let opt_expr = if graphemes {
                format!(
                    "({code}).as_ref().map(|_v| byld_graphemes::count(AsRef::<str>::as_ref(_v)) as i64)"
                )
            } else {
                format!(
                    "({code}).as_ref().map(|_v| AsRef::<str>::as_ref(_v).chars().count() as i64)"
                )
            };
            return Ok(if base.optional {
                self.value_opt(Kind::Int, opt_expr)
            } else {
                self.value(Kind::Int, expr)
            });
        }
        let Kind::Record(rec_id) = base.kind else {
            return Err((span, "unsupported native expression"));
        };
        let Some((idx, field_type)) = self.record_field(rec_id, field) else {
            // An inferred record can lack a field on the way to a fallback.
            // Keep the evaluation of the base, including any runtime faults.
            if self.synthetic_records.contains(&rec_id) {
                return Ok(self.value_opt(
                    Kind::None,
                    format!("{{ let _ = &({}); None::<()> }}", self.code(base)),
                ));
            }
            return Err((span, "unknown record field"));
        };
        if base.optional {
            // Reading a field through a possibly missing record is nothing
            // for a missing record, and the field's own value otherwise.
            let copy = if self.needs_copy(field_type.kind) {
                self.helpers |= HELPER_TRAITS;
                format!("ByldCopy::byld_copy(&_r.f{idx})")
            } else {
                format!("_r.f{idx}")
            };
            let method = if field_type.optional {
                "and_then"
            } else {
                "map"
            };
            let text = format!("({}).as_ref().{method}(|_r| {copy})", self.code(base));
            return Ok(self.value_opt(field_type.kind, text));
        }
        let text = format!("({}).f{idx}", self.code(base));
        let kind = field_type.kind;
        Ok(match (base.place, field_type.optional) {
            (true, true) => self.place_opt(kind, text),
            (true, false) => self.place(kind, text),
            (false, true) => self.value_opt(kind, text),
            (false, false) => self.value(kind, text),
        })
    }

    /// A field value compiled against the type the record declares for it.
    fn field_value(
        &mut self,
        value_expr: &Expr,
        scope: &Scope<'_>,
        wanted: ValType,
    ) -> Result<Value, Failure> {
        let val = self.compile_in(value_expr, scope, Some(wanted))?;
        let val = self.coerce(val, Some(wanted));
        if val.kind != wanted.kind || (val.optional && !wanted.optional) {
            return Err((
                value_expr.span(),
                if val.kind == wanted.kind {
                    "this may be nothing, and the field takes a value: say what it is then, with `??`"
                } else {
                    "record field type mismatch"
                },
            ));
        }
        Ok(val)
    }

    /// The code for a field of `_base` carried into a spread update.
    fn carried_field(&mut self, kind: Kind, idx: usize, place: bool) -> String {
        if place && self.needs_copy(kind) {
            self.helpers |= HELPER_TRAITS;
            format!("ByldCopy::byld_copy(&_base.f{idx})")
        } else {
            format!("_base.f{idx}")
        }
    }

    pub(super) fn remember_tag(&mut self, expr: &'a Expr, value: Value) {
        if let Expr::Record {
            fields,
            spread: None,
            ..
        } = expr
            && let Some((_, Expr::StrLit(parts, _))) =
                fields.iter().find(|(name, _)| name.as_str() == "case")
            && let [StrPart::Text(tag)] = parts.as_slice()
        {
            self.record_tags.insert(value.code, tag);
        }
    }

    /// A literal tag fixes the variant. Read payloads from the bound record
    /// rather than evaluating its initializer a second time.
    fn tagged_cast(
        &mut self,
        value: Value,
        record: usize,
        id: usize,
        span: Span,
    ) -> Result<Value, Failure> {
        let error = (
            span,
            "expected a known enum case and matching payload fields",
        );
        let tag = self.record_tags.get(&value.code).ok_or(error)?;
        let variant = self.enum_variant_index(id, tag).ok_or(error)?;
        let fields = &self.enums[id].variants[variant].fields;
        if self.records[record].fields.len() != fields.len() + 1 {
            return Err(error);
        }
        let mut code = format!("ByldEnum{id}::V{variant}");
        if !fields.is_empty() {
            let mut payload = String::new();
            for (i, field) in fields.iter().enumerate() {
                let (slot, ty) = self.record_field(record, field.name).ok_or(error)?;
                if ty.kind != field.kind || ty.optional != field.optional {
                    return Err(error);
                }
                let _ = write!(payload, "f{i}: ByldCopy::byld_copy(&_rec.f{slot}),");
            }
            self.mark_traits();
            code = format!(
                "{{ let _rec = &({}); {code} {{ {payload} }} }}",
                self.code(value)
            );
        }
        Ok(self.value(Kind::Enum(id), code))
    }

    fn compile_enum_ctor(
        &mut self,
        name: &str,
        case: &str,
        fields: &[(Symbol, Expr)],
        span: Span,
        scope: &Scope<'_>,
    ) -> Result<Value, Failure> {
        let error = (span, "unsupported enum constructor");
        let id = self.try_resolve_enum_name(name, span)?.ok_or(error)?;
        let variant = self.enum_variant_index(id, case).ok_or(error)?;
        let mut code = format!("ByldEnum{id}::V{variant} {{");
        let declared = &self.enums[id].variants[variant].fields;
        if declared.len() + 1 != fields.len() {
            return Err(error);
        }
        let mut seen = HashSet::new();
        for (position, (name, expr)) in fields.iter().skip(1).enumerate() {
            if !seen.insert(name) {
                return Err((expr.span(), "duplicate enum payload field"));
            }
            let (index, field) = self.enums[id].variants[variant]
                .fields
                .iter()
                .enumerate()
                .find(|(_, field)| field.name == name.as_str())
                .ok_or(error)?;
            if index != position {
                self.reordered_enums.insert(id);
            }
            let ty = ValType {
                kind: field.kind,
                optional: field.optional,
            };
            let value = self.field_value(expr, scope, ty)?;
            let _ = write!(code, " f{index}: {},", self.owned(value));
        }
        code.push_str(" }");
        Ok(self.value(Kind::Enum(id), code))
    }

    fn case_field(
        &mut self,
        base: Value,
        case: &str,
        name: &str,
        span: Span,
    ) -> Result<Value, Failure> {
        let error = (span, "unsupported payload pattern binding");
        let Kind::Enum(id) = base.kind else {
            return Err(error);
        };
        let variant = self.enum_variant_index(id, case).ok_or(error)?;
        let (index, field) = self.enums[id].variants[variant]
            .fields
            .iter()
            .enumerate()
            .find(|(_, field)| field.name == name)
            .ok_or(error)?;
        let ty = ValType {
            kind: field.kind,
            optional: field.optional,
        };
        self.mark_traits();
        let case_pattern = format!("ByldEnum{id}::V{variant} {{ f{index}: _field, .. }}");
        let pattern = if base.optional {
            format!("Some({case_pattern})")
        } else {
            case_pattern
        };
        let code = format!(
            "{{ #[allow(unreachable_patterns)] match &({}) {{ {pattern} => ByldCopy::byld_copy(_field), _ => unreachable!() }} }}",
            self.code(base)
        );
        Ok(if ty.optional {
            self.value_opt(ty.kind, code)
        } else {
            self.value(ty.kind, code)
        })
    }

    fn compile_record(
        &mut self,
        fields: &[(Symbol, Expr)],
        spread: Option<&Expr>,
        span: Span,
        scope: &Scope<'_>,
        expected: Option<ValType>,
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
            if let Some(expected) = expected
                && expected.kind != base.kind
            {
                return Err((span, "record type mismatch"));
            }
            if fields.is_empty() {
                return Ok(base);
            }
            // Spreading an inferred record can add fields. The resulting
            // record may already exist with a different declaration order.
            let mut added = Vec::new();
            let mut overrides: HashMap<usize, usize> = HashMap::new();
            let mut bindings = String::new();
            if base.place {
                let _ = writeln!(bindings, "let _base = &({});", self.code(base));
            } else {
                let _ = writeln!(bindings, "let _base = {};", self.code(base));
            }
            for (step, (name, value_expr)) in fields.iter().enumerate() {
                let val = if let Some((_, wanted)) = self.record_field(rec_id, name.as_str()) {
                    self.field_value(value_expr, scope, wanted)?
                } else if expected.is_none() {
                    let val = self.compile_in(value_expr, scope, None)?;
                    added.push((name.as_str(), val.kind, val.optional));
                    val
                } else {
                    return Err((value_expr.span(), "unknown record field"));
                };
                let _ = writeln!(bindings, "let _f{step} = {};", self.owned(val));
            }
            let result_id = if added.is_empty() {
                rec_id
            } else {
                let original = self.records[rec_id].fields.clone();
                let shape = original
                    .iter()
                    .map(|f| (f.name.as_ref(), f.kind, f.optional))
                    .chain(added)
                    .collect::<Vec<_>>();
                self.record_of(&shape, span)?.0
            };
            for (step, (name, expr)) in fields.iter().enumerate() {
                let (idx, _) = self
                    .record_field(result_id, name.as_str())
                    .ok_or((expr.span(), "unknown record field"))?;
                overrides.insert(idx, step);
            }
            let field_count = self.records[result_id].fields.len();
            let mut init = String::new();
            for idx in 0..field_count {
                if idx > 0 {
                    init.push_str(", ");
                }
                if let Some(step) = overrides.get(&idx) {
                    let _ = write!(init, "f{idx}: _f{step}");
                } else {
                    let field = &self.records[result_id].fields[idx];
                    let (source_idx, _) = self
                        .record_field(rec_id, &field.name)
                        .ok_or((span, "missing spread field"))?;
                    let carried = self.carried_field(field.kind, source_idx, base.place);
                    let _ = write!(init, "f{idx}: {carried}");
                }
            }
            let text = format!("{{ {bindings} ByldRec{result_id} {{ {init} }} }}");
            return Ok(self.value(Kind::Record(result_id), text));
        }

        let declared = match expected {
            Some(ValType {
                kind: Kind::Record(rec_id),
                ..
            }) => Some(rec_id),
            Some(_) => return Err((span, "expected a different native type")),
            None => None,
        };
        let is_const = fields.iter().all(|(_, v)| is_const_item(v));
        let (rec_id, in_order, compiled) = if let Some(rec_id) = declared {
            if self.records[rec_id]
                .fields
                .iter()
                .any(|f| !f.optional && !seen.contains(&*f.name))
            {
                return Err((span, "record literal does not match expected type"));
            }
            let in_order = fields
                .iter()
                .zip(&self.records[rec_id].fields)
                .all(|((n, _), f)| n.as_str() == f.name);
            let mut compiled = Vec::with_capacity(fields.len());
            for (name, value_expr) in fields {
                let (_, wanted) = self
                    .record_field(rec_id, name.as_str())
                    .ok_or((value_expr.span(), "unknown record field"))?;
                compiled.push((name.as_str(), self.field_value(value_expr, scope, wanted)?));
            }
            (rec_id, in_order, compiled)
        } else {
            // Unannotated record literal: compile fields and match a declared type.
            let mut compiled = Vec::with_capacity(fields.len());
            for (name, value_expr) in fields {
                let val = self.compile_in(value_expr, scope, None)?;
                compiled.push((name.as_str(), val));
            }
            let shape: Vec<(&str, Kind, bool)> = compiled
                .iter()
                .map(|(n, v)| (*n, v.kind, v.optional))
                .collect();
            let (rec_id, in_order) = self.match_record_shape(&shape, span)?;
            let mut typed = Vec::with_capacity(compiled.len());
            for (name, val) in compiled {
                let (_, wanted) = self
                    .record_field(rec_id, name)
                    .ok_or((span, "unknown record field"))?;
                typed.push((name, self.coerce(val, Some(wanted))));
            }
            (rec_id, in_order, typed)
        };
        if !in_order {
            self.reordered_records.insert(rec_id);
        }
        let mut by_slot = vec![Slot::Missing; self.records[rec_id].fields.len()];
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
                Slot::Missing => {
                    if !self.records[rec_id].fields[idx].optional {
                        return Err((span, "missing required record field"));
                    }
                    let _ = write!(init, "f{idx}: None");
                }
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
        shape: &[(&str, Kind, bool)],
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
                .all(|(df, (sn, _, _))| df.name.as_str() == *sn);
            let same_name_set = decl
                .fields
                .iter()
                .all(|df| shape.iter().any(|(sn, _, _)| *sn == df.name.as_str()));
            if !same_name_set {
                continue;
            }
            let Ok(rec_id) = self.register_record_index(idx, span) else {
                continue;
            };
            let rec_fields = &self.records[rec_id].fields;
            let types_match = shape.iter().all(|(sn, sk, so)| {
                rec_fields.iter().find(|f| f.name == *sn).is_some_and(|f| {
                    if *sk == Kind::None {
                        f.optional
                    } else {
                        f.kind == *sk && (f.optional || !*so)
                    }
                })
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
            [] => self.record_of(shape, span),
            _ => Err((span, "ambiguous record literal: add a type annotation")),
        }
    }

    /// The type of a record that no declaration names, which is what it holds.
    /// One with the same fields in another order is of the first's.
    pub(super) fn record_of(
        &mut self,
        shape: &[(&str, Kind, bool)],
        span: Span,
    ) -> Result<(usize, bool), Failure> {
        if shape.iter().any(|(_, kind, _)| *kind == Kind::None) {
            return Err((
                span,
                "a field that is none needs a `type` for its record in native views",
            ));
        }
        let holds = |(name, kind, optional): &(&str, Kind, bool), field: &RecordFieldInfo<'_>| {
            field.name == *name && field.kind == *kind && field.optional == *optional
        };
        for (id, record) in self.records.iter().enumerate() {
            let fields = &record.fields;
            if fields.len() != shape.len() {
                continue;
            }
            if shape
                .iter()
                .zip(fields)
                .all(|(said, field)| holds(said, field))
            {
                return Ok((id, true));
            }
            let has = |said| fields.iter().any(|field| holds(said, field));
            if shape.iter().all(has) {
                return Ok((id, false));
            }
        }
        let field = |&(name, kind, optional): &(&str, Kind, bool)| RecordFieldInfo {
            name: Cow::Owned(name.to_owned()),
            kind,
            optional,
        };
        Ok((
            self.add_synthetic_record(shape.iter().map(field).collect()),
            true,
        ))
    }

    pub(super) fn register_screen(&mut self) -> usize {
        let fields = ["name", "description", "x", "y", "width", "height", "scale"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| RecordFieldInfo {
                name: name.into(),
                kind: if i < 2 { Kind::Str } else { Kind::Float },
                optional: false,
            })
            .collect();
        let id = self.add_synthetic_record(fields);
        self.record_names.insert("Screen", id);
        self.screens = Some(id);
        id
    }

    fn constant(&mut self, name: &str, expr: &Expr) -> Result<Value, Failure> {
        if let Some(px) = self.theme.breakpoint(name) {
            return Ok(self
                .value(Kind::Float, format!("({:?}_f64)", f64::from(px)))
                .with_decimal(true));
        }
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
    /// parts with the generated std-only helper. Root-package literals check
    /// the active runtime word catalog when compiled with a source map.
    pub(super) fn text(
        &mut self,
        parts: &[StrPart],
        span: Span,
        scope: &Scope<'_>,
    ) -> Result<Value, Failure> {
        let (mut raw, mut pattern) = (String::new(), String::new());
        let mut arg_codes = Vec::new();
        for part in parts {
            match part {
                StrPart::Text(text) => {
                    raw.push_str(text);
                    pattern.push_str(&text.replace('{', "{{").replace('}', "}}"));
                }
                StrPart::Interp(expr, spec) => {
                    pattern.push_str("{}");
                    let mut arg = String::new();
                    self.compile_interp(expr, *spec, scope, &mut arg)?;
                    arg_codes.push(arg);
                }
            }
        }
        let source_key = self.source_text_literal(span);
        if arg_codes.is_empty() {
            let code = match source_key {
                Some(key) if key == raw => format!("byld_tr({raw:?})"),
                Some(key) => format!("byld_tr_key({key:?}, {raw:?})"),
                None => format!("Str::Borrowed({raw:?})"),
            };
            return Ok(self.value(Kind::Str, code));
        }
        let args = arg_codes.join(", ");
        if let Some(key) = source_key {
            let keys = Self::interp_keys(key);
            if keys.len() == arg_codes.len() {
                let mut pairs = String::new();
                for (i, (slot, arg)) in keys.iter().zip(&arg_codes).enumerate() {
                    if i > 0 {
                        pairs.push_str(", ");
                    }
                    let _ = write!(pairs, "({slot:?}, format!(\"{{}}\", {arg}))");
                }
                let fill = format!("Str::Owned(byld_tr_fill(&_byld_t, &[{pairs}]))");
                let some_arm = if key.contains('"') {
                    format!("byld_tr_plain(|| {fill})")
                } else {
                    fill
                };
                return Ok(self.value(
                    Kind::Str,
                    format!(
                        "match byld_tr_tpl({key:?}) {{ None => Str::Owned(format!({pattern:?}, {args})), Some(_byld_t) => {some_arm} }}"
                    ),
                ));
            }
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
        if spec.is_none() && matches!(expr, Expr::Array(items, _) if items.is_empty()) {
            out.push_str(if shows_collections {
                r#""[]""#
            } else {
                r#""""#
            });
            return Ok(());
        }
        // In 2026 a fallback could have a different scalar type. Convert
        // only the selected arm to text, leaving the fallback lazy.
        if !shows_collections
            && spec.is_none()
            && let Expr::Binary {
                op: BinOp::Otherwise,
                lhs,
                rhs,
                ..
            } = expr
            && matches!(rhs.as_ref(), Expr::StrLit(..))
        {
            let left = self.compile_token(lhs, scope, None)?;
            if left.optional && matches!(left.kind, Kind::Int | Kind::Float | Kind::Bool) {
                let right = self.compile_in(rhs, scope, None)?;
                let _ = write!(
                    out,
                    "match &({}) {{ Some(n) => n.to_string(), None => ({}).to_string() }}",
                    self.code(left),
                    self.code(right)
                );
                return Ok(());
            }
        }
        let value = self.compile_token(expr, scope, None)?;
        if let Some(id) = self.display_fields.get(&value.code) {
            let _ = write!(
                out,
                "match &_rvars.f{id} {{ Some(s) => std::borrow::Cow::Borrowed(s.as_str()), None => std::borrow::Cow::Owned(({}).to_string()) }}",
                self.code(value)
            );
            return Ok(());
        }
        if value.kind == Kind::None {
            let _ = write!(out, r#"{{ let _ = {}; "" }}"#, self.code(value));
            return Ok(());
        }
        if let Some(spec) = spec {
            self.write_format_arg(value, spec, out);
            return Ok(());
        }
        let shows = match value.kind {
            Kind::Int | Kind::Float | Kind::Bool | Kind::Str | Kind::Enum(_) => true,
            Kind::Record(_) | Kind::List(_) | Kind::Map(_) | Kind::Set(_) => shows_collections,
            Kind::Theme | Kind::Window | Kind::Details(_) | Kind::None => false,
        };
        if !shows {
            out.push_str("\"\"");
            return Ok(());
        }
        if shows_collections
            && matches!(
                value.kind,
                Kind::Record(_) | Kind::Enum(_) | Kind::List(_) | Kind::Map(_) | Kind::Set(_)
            )
        {
            self.shown_kinds.push((value.kind, expr.span()));
        }
        if !shows_collections && matches!(value.kind, Kind::Enum(_)) {
            let code = self.code(value);
            if value.optional {
                let _ = write!(out, "({code}).as_ref().map_or(\"\", |v| v.byld_text())");
            } else {
                let _ = write!(out, "({code}).byld_text()");
            }
        } else if value.optional
            || matches!(
                value.kind,
                Kind::Record(_) | Kind::Enum(_) | Kind::List(_) | Kind::Map(_) | Kind::Set(_)
            )
        {
            self.helpers |= HELPER_TRAITS;
            let _ = write!(out, "ByldShown(&({}))", self.code(value));
        } else {
            out.push_str(self.code(value));
        }
        Ok(())
    }

    /// Extracts top-level `{...}` placeholder texts from a raw Byld string
    /// literal (between quotes), honoring escapes, nested braces, and quotes.
    fn interp_keys(raw: &str) -> Vec<&str> {
        let bytes = raw.as_bytes();
        let mut keys = Vec::new();
        let mut depth = 0usize;
        let mut start = 0usize;
        let mut at = 0usize;
        while at < bytes.len() {
            match bytes[at] {
                b'\\' => {
                    at += 2;
                    continue;
                }
                b'"' if depth > 0 => {
                    at += 1;
                    while at < bytes.len() {
                        match bytes[at] {
                            b'\\' => {
                                at += 2;
                                continue;
                            }
                            b'"' => break,
                            _ => {}
                        }
                        at += 1;
                    }
                }
                b'{' => {
                    if depth == 0 {
                        start = at + 1;
                    }
                    depth += 1;
                }
                b'}' if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        keys.push(&raw[start..at]);
                    }
                }
                _ => {}
            }
            at += 1;
        }
        keys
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
                Kind::Enum(_) => {
                    let _ = write!(
                        out,
                        "byld_format(match ({code}) {{ Some(_v) => ByldArg::Str(_v.byld_text()), None => ByldArg::None }}, {spec_code})"
                    );
                }
                Kind::Record(_)
                | Kind::List(_)
                | Kind::Map(_)
                | Kind::Set(_)
                | Kind::Theme
                | Kind::Window
                | Kind::Details(_)
                | Kind::None => {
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
            Kind::Enum(_) => {
                let _ = write!(out, "ByldArg::Str(({code}).byld_text())");
            }
            Kind::Record(_)
            | Kind::List(_)
            | Kind::Map(_)
            | Kind::Set(_)
            | Kind::Theme
            | Kind::Window
            | Kind::Details(_)
            | Kind::None => {
                out.push_str("ByldArg::Str(\"\")");
            }
        }
        let _ = write!(out, ", {spec_code})");
    }

    fn specialize(
        &mut self,
        constant: bool,
        index: usize,
        kinds: Vec<Option<ValType>>,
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
        let was_in_action = self.set_in_action(false);
        let result = self.emit_helper(constant, index, &key.2, expr);
        self.set_in_action(was_in_action);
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
        kinds: &[Option<ValType>],
        expr: &Expr,
    ) -> Result<(Kind, Value, String), Failure> {
        let error = (expr.span(), "unsupported helper signature");
        let mut scope = Scope::default();
        let mut params = Vec::new();
        let (body, ret) = if constant {
            let decl = &self.root.consts[index];
            (&decl.init, decl.ty.as_ref())
        } else {
            let decl = &self.root.helpers[index];
            let generic = !decl.type_params.is_empty();
            if decl.params.len() != kinds.len() {
                return Err(error);
            }
            for (i, (param, passed)) in decl.params.iter().zip(kinds).enumerate() {
                if param.bind {
                    return Err(error);
                }
                let Some(kind) = passed else {
                    let Some(default_expr) = param.default.as_ref() else {
                        return Err(error);
                    };
                    let expected = if generic {
                        None
                    } else {
                        param
                            .ty
                            .as_ref()
                            .map(|ty| self.val_type_from_type(ty))
                            .transpose()?
                            .map(|mut vt| {
                                if param.optional {
                                    vt.optional = true;
                                }
                                vt
                            })
                    };
                    let default_val = self.compile_in(default_expr, &scope, expected)?;
                    let default_val = self.coerce(default_val, expected);
                    scope.insert(&param.name, default_val);
                    continue;
                };
                if !generic
                    && let Some(ty) = param.ty.as_ref()
                    && {
                        let mut declared = self.val_type_from_type(ty)?;
                        declared.optional |= param.optional;
                        // One may be given nothing where it says it is something.
                        declared.kind != kind.kind || (declared.optional && !kind.optional)
                    }
                {
                    return Err(error);
                }
                let code = format!("_arg_{i}");
                params.push(format!(
                    "{code}: {}",
                    self.rust_value_type(kind.kind, kind.optional)
                ));
                let val = if kind.optional {
                    self.place_opt(kind.kind, code)
                } else {
                    self.place(kind.kind, code)
                };
                scope.insert(&param.name, val);
            }
            (&decl.body, if generic { None } else { decl.ret.as_ref() })
        };
        let mut expected = ret.map(|ty| self.val_type_from_type(ty)).transpose()?;
        // Legacy helpers may return fewer fields than their signature names.
        // Preserve the actual shape instead of inventing missing field values.
        if !constant
            && self.root.editions.at(body.span()) < Edition::E2027
            && let Some(ValType {
                kind: Kind::Record(id),
                optional: false,
            }) = expected
            && let Expr::Record {
                fields,
                spread: None,
                ..
            } = body
            && self.records[id].fields.iter().any(|field| {
                !field.optional
                    && !fields
                        .iter()
                        .any(|(name, _)| name.as_str() == field.name.as_ref())
            })
        {
            expected = None;
        }
        let value = self.compile_in(body, &scope, expected)?;
        let value = self.coerce(value, expected);
        if let Some(expected_kind) = expected
            && (expected_kind.kind != value.kind || (expected_kind.optional && !value.optional))
        {
            return Err(error);
        }
        Ok((value.kind, value, params.join(", ")))
    }
}

/// Read the original input from a test synthesized by match desugaring.
fn pattern_input(test: &Expr) -> &Expr {
    let Expr::Binary { lhs, span, .. } = test else {
        return test;
    };
    match lhs.as_ref() {
        Expr::Member { base, span: at, .. } if at == span => base,
        Expr::Binary { lhs, span: at, .. } if at == span => lhs,
        _ => lhs,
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

/// Whether `expr` writes state or takes a decision between statements, and so
/// is more than a value to work out.
pub(super) fn runs_action(expr: &Expr) -> bool {
    match expr {
        Expr::Assign { .. } | Expr::Postfix { .. } | Expr::If { .. } | Expr::ForEach { .. } => true,
        Expr::Let { value, .. } => runs_action(value),
        Expr::Block(stmts, _) => stmts.split_last().is_some_and(|(last, before)| {
            runs_action(last)
                || before
                    .iter()
                    .any(|stmt| !matches!(stmt, Expr::Let { .. }) || runs_action(stmt))
        }),
        _ => false,
    }
}

/// Which arm of a direct comparison with none holds a nonempty local.
pub(super) fn optional_guard<'e>(cond: &'e Expr, scope: &Scope<'_>) -> Option<(&'e Symbol, bool)> {
    let Expr::Binary {
        op: op @ (BinOp::Eq | BinOp::Ne),
        lhs,
        rhs,
        ..
    } = cond
    else {
        return None;
    };
    let (Expr::Ident(left, _), Expr::Ident(right, _)) = (&**lhs, &**rhs) else {
        return None;
    };
    let (name, none) = if left.as_str() == "none" {
        (right, left)
    } else {
        (left, right)
    };
    (none.as_str() == "none" && !scope.contains_key(none) && scope.get(name)?.optional)
        .then_some((name, *op == BinOp::Ne))
}

/// Whether the component was given the slot or callback that `lhs == rhs` compares
/// with `none`, when it does that.
fn argument_is_given(lhs: &Expr, rhs: &Expr, scope: &Scope<'_>) -> Option<bool> {
    let is_none = |expr: &Expr| matches!(expr, Expr::Ident(name, _) if name.as_str() == "none" && !scope.contains_key(name));
    let target = if is_none(rhs) {
        lhs
    } else if is_none(lhs) {
        rhs
    } else {
        return None;
    };
    match target {
        Expr::Ident(name, _) => scope
            .callback(name)
            .map(|runs| !matches!(runs, Runs::Nothing))
            .or_else(|| scope.slots.get(name).copied()),
        Expr::Member { base, field, .. } => {
            let Expr::Ident(name, _) = base.as_ref() else {
                return None;
            };
            scope
                .context_callback(name, field)
                .map(|runs| !matches!(runs, Runs::Nothing))
        }
        _ => None,
    }
}

pub(super) fn is_const_item(expr: &Expr) -> bool {
    match expr {
        Expr::IntLit(..) | Expr::FloatLit(..) | Expr::AngleLit(..) => true,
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
    fn project_size_does_not_relax_single_expression_limits() {
        let view = view("View Main() { let result = 1 + 2 }");
        let desugared = Desugared::default();
        let theme = Theme::byard_base();
        let mut expressions =
            Expressions::new(&view, &desugared, &theme).with_source_size(usize::MAX);
        assert_eq!(expressions.budget_units, 8);
        let scope = Scope::default();
        expressions.nodes = 100_000;
        assert!(expressions.compile(initializer(&view), &scope).is_ok());
        expressions.depth = 1;
        expressions.expression_start.0 = 0;
        assert!(expressions.compile(initializer(&view), &scope).is_err());
        expressions.depth = 0;
        expressions.nodes = 800_000;
        assert!(expressions.compile(initializer(&view), &scope).is_err());
    }

    #[test]
    fn boolean_and_ternary_are_typed() {
        let view = view("View Main() { let result = (on && !off) ? 1 : 2 }");
        let desugared = Desugared::default();
        let theme = Theme::byard_base();
        let mut expressions = Expressions::new(&view, &desugared, &theme);
        let names = ["on", "off"].map(Symbol::intern);
        let mut scope = Scope::default();
        for name in &names {
            let slot = expressions.place(Kind::Bool, "state");
            scope.insert(name, slot);
        }
        let value = expressions
            .compile(initializer(&view), &scope)
            .expect("scalar");
        assert_eq!(value.kind, Kind::Int);
        assert!(expressions.code(value).contains("&&"));
        assert!(expressions.code(value).contains("if "));
    }

    #[test]
    fn a_condition_that_is_known_leaves_the_branch_it_takes() {
        for (condition, answer) in [
            ("true && !false", "(1_i64)"),
            ("on && false", "(2_i64)"),
            ("false || !(on || true)", "(2_i64)"),
        ] {
            let view = view(&format!(
                "View Main() {{ let result = ({condition}) ? 1 : 2 }}"
            ));
            let desugared = Desugared::default();
            let theme = Theme::byard_base();
            let mut expressions = Expressions::new(&view, &desugared, &theme);
            let on = Symbol::intern("on");
            let mut scope = Scope::default();
            let slot = expressions.place(Kind::Bool, "state");
            scope.insert(&on, slot);
            let value = expressions.compile(initializer(&view), &scope).unwrap();
            assert_eq!(expressions.code(value), answer, "{condition}");
        }
    }

    #[test]
    fn optional_method_flattens_a_fallible_result() {
        let view = view("View Main() { let result = name?.toInt() }");
        let desugared = Desugared::default();
        let theme = Theme::byard_base();
        let mut expressions = Expressions::new(&view, &desugared, &theme);
        let name = Symbol::intern("name");
        let mut scope = Scope::default();
        scope.insert(&name, expressions.value_opt(Kind::Str, "input"));
        let result = expressions.compile(initializer(&view), &scope).unwrap();
        assert!(result.optional && expressions.code(result).contains(".and_then("));
    }

    #[test]
    fn integer_division_handles_zero() {
        let view = view("View Main() { let result = 7 / 0 }");
        let desugared = Desugared::default();
        let theme = Theme::byard_base();
        let mut expressions = Expressions::new(&view, &desugared, &theme);
        let value = expressions
            .compile(initializer(&view), &Scope::default())
            .expect("scalar");
        assert!(expressions.code(value).contains("if rhs == 0"));
    }

    #[test]
    fn scoped_names_do_not_become_rust_identifiers() {
        let view = view("View Main() { let result = count + 1 }");
        let mut scope = Scope::default();
        let desugared = Desugared::default();
        let theme = Theme::byard_base();
        let mut expressions = Expressions::new(&view, &desugared, &theme);
        let slot = expressions.place(Kind::Int, "state[0]");
        let count = Symbol::intern("count");
        scope.insert(&count, slot);
        let value = expressions
            .compile(initializer(&view), &scope)
            .expect("scalar");
        assert!(expressions.code(value).contains("state[0]"));
        assert!(!expressions.code(value).contains("count"));
    }

    #[test]
    fn a_lambda_that_writes_or_runs_an_action_is_refused() {
        let reason = "the lambda of a list method must give a value, not run an action";
        for body in [
            "x => n = x",
            "x => n++",
            "x => { n = x }",
            "x => { let y = x  n = y }",
        ] {
            let view = view(&format!(
                "View Main() {{ let result = [1, 2].map({body}) }}"
            ));
            let desugared = Desugared::default();
            let theme = Theme::byard_base();
            let mut expressions = Expressions::new(&view, &desugared, &theme);
            let slot = expressions.place(Kind::Int, "state[0]");
            let name = Symbol::intern("n");
            let mut scope = Scope::default();
            scope.insert(&name, slot);
            let refused = expressions.compile(initializer(&view), &scope).err();
            assert_eq!(refused.map(|(_, reason)| reason), Some(reason), "{body}");
        }
    }

    #[test]
    fn helpers_are_shared() {
        let view = view(
            "fn twice(n: Int) -> Int => n * 2\nView Main() { let result = twice(1) + twice(2) }",
        );
        let desugared = Desugared::default();
        let theme = Theme::byard_base();
        let mut expressions = Expressions::new(&view, &desugared, &theme);
        let value = expressions
            .compile(initializer(&view), &Scope::default())
            .expect("scalar");
        assert_eq!(expressions.code(value).matches("byld_scalar_0(").count(), 2);
        assert_eq!(
            expressions.functions().matches("fn byld_scalar_0(").count(),
            1
        );
    }

    #[test]
    fn format_helper_is_requested_only_for_formatted_interpolations() {
        let theme = Theme::byard_base();
        let plain = view(r#"View Main() { let result = "x={1}" }"#);
        let desugared = Desugared::default();
        let mut expressions = Expressions::new(&plain, &desugared, &theme);
        expressions
            .compile(initializer(&plain), &Scope::default())
            .expect("plain");
        assert!(!expressions.uses_format());

        let formatted = view(r#"View Main() { let result = "x={1:.2}" }"#);
        let desugared = Desugared::default();
        let mut expressions = Expressions::new(&formatted, &desugared, &theme);
        let value = expressions
            .compile(initializer(&formatted), &Scope::default())
            .expect("formatted");
        assert!(expressions.uses_format());
        assert!(expressions.code(value).contains("byld_format("));
    }

    #[test]
    fn bare_list_accepts_inferred_record_and_scalar_lists() {
        for source in [
            r#"View Main() { let todos: List = [{ id: 0, text: "Buy coffee", done: true }] }"#,
            "View Main() { let nums: List = [1, 2, 3] }",
            "View Main() { let maybe: List? = [1, 2] }",
        ] {
            let view = view(source);
            let Member::Let { init, ty, .. } = &view.body[0] else {
                panic!("expected let");
            };
            let ty_ref = ty.as_ref().expect("type annotation");
            assert!(bare_list_optional(ty_ref).is_some(), "{source}");
            let desugared = Desugared::default();
            let theme = Theme::byard_base();
            let mut expressions = Expressions::new(&view, &desugared, &theme);
            let value = expressions
                .compile(init, &Scope::default())
                .expect("list init");
            assert!(matches!(value.kind, Kind::List(_)), "{source}");
            expressions
                .check_val_type(value, Some(ty_ref), false)
                .expect("bare List accepts inferred list");
        }
    }

    #[test]
    fn bare_list_rejects_non_list_value() {
        let view = view("View Main() { let bad: List = 42 }");
        let Member::Let { init, ty, .. } = &view.body[0] else {
            panic!("expected let");
        };
        let desugared = Desugared::default();
        let theme = Theme::byard_base();
        let mut expressions = Expressions::new(&view, &desugared, &theme);
        let value = expressions.compile(init, &Scope::default()).expect("int");
        let err = expressions
            .check_val_type(value, ty.as_ref(), false)
            .expect_err("bare List should reject Int");
        assert_eq!(err.1, "unsupported type conversion");
    }

    #[test]
    fn list_of_optionals_supports_editing_methods() {
        let desugared = Desugared::default();
        let theme = Theme::byard_base();
        for (expr, check) in [
            ("xs.push(none)", "None::<i64>"),
            ("xs.push(3)", "Some((3_i64))"),
            ("xs.insertAt(0, none)", "_v.insert("),
            ("xs.updateAt(0, 5)", "Some((5_i64))"),
            ("xs.removeAt(0)", "_v.remove("),
        ] {
            let view = view(&format!("View Main() {{ let out = {expr} }}"));
            let mut expressions = Expressions::new(&view, &desugared, &theme);
            let xs = Symbol::intern("xs");
            let mut scope = Scope::default();
            let elem = ElemKind::from_val(Kind::Int, true).expect("optional int elem");
            let slot = expressions.place(Kind::List(elem), "state[0]");
            scope.insert(&xs, slot);
            let value = expressions.compile(initializer(&view), &scope).expect(expr);
            assert_eq!(value.kind, Kind::List(elem), "{expr}");
            assert!(
                expressions.code(value).contains(check),
                "{expr}: {}",
                expressions.code(value)
            );
        }
    }

    #[test]
    fn nested_list_type_and_empty_literal() {
        let view = view("View Main() { let history: List<List<Int>> = [] }");
        let desugared = Desugared::default();
        let theme = Theme::byard_base();
        let mut expressions = Expressions::new(&view, &desugared, &theme);
        let ty = match &view.body[0] {
            Member::Let { ty: Some(ty), .. } => ty,
            other => panic!("expected typed let, got {other:?}"),
        };
        let expected = expressions
            .val_type_from_type(ty)
            .expect("nested list type");
        assert_eq!(
            expressions.rust_type(expected.kind),
            "std::borrow::Cow<'static, [std::borrow::Cow<'static, [i64]>]>"
        );
        let value = expressions
            .compile_in(initializer(&view), &Scope::default(), Some(expected))
            .expect("empty nested list");
        assert_eq!(value.kind, expected.kind);
        assert_eq!(
            expressions.code(value),
            "std::borrow::Cow::<[std::borrow::Cow<'static, [i64]>]>::Borrowed(&[])"
        );
    }

    #[test]
    fn nested_list_const_literal_emits_static_cows() {
        let view = view(r#"View Main() { let grid = [["x.", ".."], ["..", "x."]] }"#);
        let desugared = Desugared::default();
        let theme = Theme::byard_base();
        let mut expressions = Expressions::new(&view, &desugared, &theme);
        let value = expressions
            .compile(initializer(&view), &Scope::default())
            .expect("nested literal");
        let Kind::List(outer) = value.kind else {
            panic!("expected outer list, got {:?}", value.kind);
        };
        assert_eq!(expressions.elem_to_kind(outer), Kind::List(ElemKind::STR));
        assert_eq!(expressions.statics().len(), 3);
        assert!(expressions.statics()[2].contains("[std::borrow::Cow<'static, [Str]>; 2]"));
    }

    #[test]
    fn nested_list_indexing_returns_optional_inner_and_chained_item() {
        let view = view("View Main() { let a = grid[0] let b = grid[0][1] }");
        let desugared = Desugared::default();
        let theme = Theme::byard_base();
        let mut expressions = Expressions::new(&view, &desugared, &theme);
        let inner = expressions
            .list_elem_from_val(Kind::List(ElemKind::STR), false)
            .expect("inner list elem");
        let grid = Symbol::intern("grid");
        let mut scope = Scope::default();
        scope.insert(&grid, expressions.place(Kind::List(inner), "grid"));

        let first_init = match &view.body[0] {
            Member::Let { init, .. } => init,
            other => panic!("expected let, got {other:?}"),
        };
        let row = expressions.compile(first_init, &scope).expect("row");
        assert_eq!(row.kind, Kind::List(ElemKind::STR));
        assert!(row.optional);
        assert!(expressions.code(row).contains("ByldCopy::byld_copy"));

        let second_init = match &view.body[1] {
            Member::Let { init, .. } => init,
            other => panic!("expected let, got {other:?}"),
        };
        let cell = expressions.compile(second_init, &scope).expect("cell");
        assert_eq!(cell.kind, Kind::Str);
        assert!(cell.optional);
        let cell_code = expressions.code(cell);
        assert!(cell_code.contains("match &("), "{cell_code}");
        assert!(
            cell_code.contains("Some(_l) => match usize::try_from("),
            "{cell_code}"
        );
    }

    #[test]
    fn nested_list_equality_contains_and_unique_use_byld_eq() {
        let view = view(
            "View Main() { let eq = grid == other let has = grid.contains(row) let uniq = grid.unique() }",
        );
        let desugared = Desugared::default();
        let theme = Theme::byard_base();
        let mut expressions = Expressions::new(&view, &desugared, &theme);
        let inner = expressions
            .list_elem_from_val(Kind::List(ElemKind::STR), false)
            .expect("inner list elem");
        let grid = Symbol::intern("grid");
        let other = Symbol::intern("other");
        let row = Symbol::intern("row");
        let mut scope = Scope::default();
        scope.insert(&grid, expressions.place(Kind::List(inner), "grid"));
        scope.insert(&other, expressions.place(Kind::List(inner), "other"));
        scope.insert(&row, expressions.place(Kind::List(ElemKind::STR), "row"));

        for idx in 0..3 {
            let init = match &view.body[idx] {
                Member::Let { init, .. } => init,
                other => panic!("expected let, got {other:?}"),
            };
            let val = expressions.compile(init, &scope).expect("compiled");
            assert!(
                expressions.code(val).contains("ByldEq::byld_eq"),
                "member {idx}: {}",
                expressions.code(val)
            );
        }
        assert!(expressions.uses_traits());
    }

    #[test]
    fn nested_list_map_and_update_at_preserve_type() {
        let view = view(
            "View Main() { let pairs = nums.map(x => [x, x + 1]) let next = grid.updateAt(0, row) }",
        );
        let desugared = Desugared::default();
        let theme = Theme::byard_base();
        let mut expressions = Expressions::new(&view, &desugared, &theme);
        let inner = expressions
            .list_elem_from_val(Kind::List(ElemKind::STR), false)
            .expect("inner list elem");
        let nums = Symbol::intern("nums");
        let grid = Symbol::intern("grid");
        let row = Symbol::intern("row");
        let mut scope = Scope::default();
        scope.insert(&nums, expressions.place(Kind::List(ElemKind::INT), "nums"));
        scope.insert(&grid, expressions.place(Kind::List(inner), "grid"));
        scope.insert(&row, expressions.place(Kind::List(ElemKind::STR), "row"));

        let map_init = match &view.body[0] {
            Member::Let { init, .. } => init,
            other => panic!("expected let, got {other:?}"),
        };
        let pairs = expressions.compile(map_init, &scope).expect("map nested");
        let Kind::List(pairs_elem) = pairs.kind else {
            panic!("expected nested list, got {:?}", pairs.kind);
        };
        assert_eq!(
            expressions.elem_to_kind(pairs_elem),
            Kind::List(ElemKind::INT)
        );

        let update_init = match &view.body[1] {
            Member::Let { init, .. } => init,
            other => panic!("expected let, got {other:?}"),
        };
        let next = expressions.compile(update_init, &scope).expect("updateAt");
        assert_eq!(next.kind, Kind::List(inner));
    }

    #[test]
    fn synthetic_records_with_identical_fields_share_one_id() {
        let view = view("View Main() {}");
        let desugared = Desugared::default();
        let theme = Theme::byard_base();
        let mut expressions = Expressions::new(&view, &desugared, &theme);
        let first = expressions.add_synthetic_record(vec![
            RecordFieldInfo {
                name: Cow::Borrowed("kind"),
                kind: Kind::Str,
                optional: false,
            },
            RecordFieldInfo {
                name: Cow::Borrowed("message"),
                kind: Kind::Str,
                optional: false,
            },
            RecordFieldInfo {
                name: Cow::Borrowed("detail"),
                kind: Kind::Str,
                optional: true,
            },
        ]);
        let second = expressions.add_synthetic_record(vec![
            RecordFieldInfo {
                name: Cow::Borrowed("kind"),
                kind: Kind::Str,
                optional: false,
            },
            RecordFieldInfo {
                name: Cow::Borrowed("message"),
                kind: Kind::Str,
                optional: false,
            },
            RecordFieldInfo {
                name: Cow::Borrowed("detail"),
                kind: Kind::Str,
                optional: true,
            },
        ]);
        let different_optional = expressions.add_synthetic_record(vec![
            RecordFieldInfo {
                name: Cow::Borrowed("kind"),
                kind: Kind::Str,
                optional: false,
            },
            RecordFieldInfo {
                name: Cow::Borrowed("message"),
                kind: Kind::Str,
                optional: false,
            },
            RecordFieldInfo {
                name: Cow::Borrowed("detail"),
                kind: Kind::Str,
                optional: false,
            },
        ]);
        let different_name = expressions.add_synthetic_record(vec![
            RecordFieldInfo {
                name: Cow::Borrowed("code"),
                kind: Kind::Str,
                optional: false,
            },
            RecordFieldInfo {
                name: Cow::Borrowed("message"),
                kind: Kind::Str,
                optional: false,
            },
            RecordFieldInfo {
                name: Cow::Borrowed("detail"),
                kind: Kind::Str,
                optional: true,
            },
        ]);
        assert_eq!(first, second);
        assert_ne!(first, different_optional);
        assert_ne!(first, different_name);
        assert_ne!(different_optional, different_name);
    }
}
