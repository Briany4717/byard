//! Local type inference and the D9 type checks (RFC-0002 D9; RFC-0003 E2;
//! RFC-0005 §1).
//!
//! This is deliberately **not** Hindley-Milner. The rules:
//!
//! - **`View` parameters and `fn` signatures** (params + return) require
//!   explicit annotations; a missing one is [`CompileError::MissingAnnotation`].
//! - **`var`/`let`** infer locally from their initializer (int→`Int`,
//!   float→`Float`, string→`Str`, bool→`Bool`, homogeneous array→`List<T>`,
//!   call→callee return type). A non-inferable initializer (the empty array, a
//!   heterogeneous array) without an annotation is [`CompileError::CannotInfer`].
//! - **Lambda parameters are exempt** (E2): their types come from the expected
//!   `Fn` type at the use site, so they are never flagged here.
//! - **`Text` is a view, not a type**: using it in any annotation is
//!   [`CompileError::TextUsedAsType`]; the scalar string type is `Str`.

mod contracts;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use byard_core::cap::CapabilityMethod;

use crate::diagnostics::{BindTarget, BindingProblem, CompileError, Span};
use crate::edition::{Edition, EditionMap};
use crate::interp::edit::Keymap;
use crate::interp::style::check_static;
use crate::parser::ast::{
    AssignOp, AttrKind, BinOp, CHANGE_ITEM, ConstDecl, EnumDecl, Expr, FnDecl, LifecycleKind,
    Member, PUT_ITEM, Param, Pattern, PostfixOp, StrPart, Type, UnOp, ViewDecl,
};
use crate::symbol::Symbol;

thread_local! {
    /// The editions of the files of the program being checked.
    static EDITIONS: std::cell::RefCell<std::sync::Arc<EditionMap>> =
        std::cell::RefCell::default();
}

/// Whether `Color`, `Duration` and `Angle` are types of their own in what is
/// written at `at`: in a file of edition 2027 or later.
fn typed_units(at: Span) -> bool {
    EDITIONS.with(|e| e.borrow().at(at)) >= Edition::E2027
}

/// `ty` as what is written at `at` sees it. A file from before 2027 has no
/// `Color`, `Duration` or `Angle`: what another file's declaration calls one is
/// there the number it was, both read from it and given to it.
fn seen_at(ty: Ty, at: Span) -> Ty {
    if typed_units(at) {
        ty
    } else {
        without_units(ty)
    }
}

/// `ty` with each unit type in it as its number.
fn without_units(ty: Ty) -> Ty {
    let one = |t: Box<Ty>| Box::new(without_units(*t));
    match ty {
        Ty::Color | Ty::Duration => Ty::Int,
        Ty::Angle => Ty::Float,
        Ty::List(t) => Ty::List(one(t)),
        Ty::Set(t) => Ty::Set(one(t)),
        Ty::Optional(t) => Ty::Optional(one(t)),
        Ty::Map(k, v) => Ty::Map(one(k), one(v)),
        Ty::Fn(params, ret) => Ty::Fn(
            params.into_iter().map(without_units).collect(),
            ret.map(one),
        ),
        Ty::Shape(fields) => Ty::Shape(
            fields
                .into_iter()
                .map(|(name, t)| (name, without_units(t)))
                .collect(),
        ),
        other => other,
    }
}

/// What a text shows a value of one of those types as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    /// `#FF0000`.
    Color,
    /// `200ms`.
    Duration,
    /// `90deg`.
    Angle,
}

/// The closed set of list methods (RFC-0027 §4), used for the `UnknownMethod`
/// suggestion.
const LIST_METHODS: [&str; 32] = [
    "push",
    "removeAt",
    "contains",
    "map",
    "filter",
    "slice",
    "sort",
    "sortBy",
    "reduce",
    "find",
    "indexOf",
    "min",
    "max",
    "reverse",
    "join",
    "get",
    "first",
    "last",
    "any",
    "all",
    "count",
    "sum",
    "insertAt",
    "updateAt",
    "take",
    "skip",
    "unique",
    "enumerate",
    "zip",
    "chunk",
    "flatMap",
    "groupBy",
];

/// The methods of a value of type `ty`, where it is one the checker knows them
/// all of. The handle of an app's own controller, a record, an `anim.*` curve
/// and an unresolved type are not modelled, so nothing is claimed of them. The
/// handle of a built-in capability is, by [`Checker::capability_methods`].
fn methods_of(ty: &Ty) -> Option<&'static [&'static str]> {
    match ty {
        Ty::List(_) => Some(&LIST_METHODS),
        Ty::Map(..) => Some(&MAP_METHODS),
        Ty::Color => Some(&COLOR_METHODS),
        Ty::Set(_) => Some(&SET_METHODS),
        Ty::Str => Some(&STR_METHODS),
        Ty::Int => Some(&INT_METHODS),
        Ty::Float => Some(&FLOAT_METHODS),
        _ => None,
    }
}

/// The methods of a `Map`, and of a `Set`.
const MAP_METHODS: [&str; 4] = ["set", "remove", "keys", "values"];
/// The methods of a `Color`.
const COLOR_METHODS: [&str; 4] = ["alpha", "mix", "lighten", "darken"];
const SET_METHODS: [&str; 6] = [
    "add",
    "remove",
    "contains",
    "union",
    "intersection",
    "difference",
];

/// The methods a `Str` has at runtime (`len` is a field). Any other call on a
/// `Str` silently evaluates to nothing, which is exactly what this diagnostic
/// exists to stop.
const STR_METHODS: [&str; 14] = [
    "slice",
    "urlEncoded",
    "formatDate",
    "trim",
    "toLower",
    "toUpper",
    "contains",
    "startsWith",
    "endsWith",
    "replace",
    "split",
    "indexOf",
    "toInt",
    "toFloat",
];

/// The methods an `Int` has (RFC-0048); `alpha` is a colour's, which is an
/// `Int` too.
const INT_METHODS: [&str; 12] = [
    "toFloat", "abs", "min", "max", "alpha", "sin", "cos", "sqrt", "atan2", "mix", "lighten",
    "darken",
];

/// The methods a `Float` has (RFC-0048).
const FLOAT_METHODS: [&str; 10] = [
    "round", "floor", "ceil", "abs", "min", "max", "sin", "cos", "sqrt", "atan2",
];

/// Names the engine puts in scope itself: the animation namespace
/// (`anim.spring`), a collapsing header's `scroll_fraction`, the `route`
/// of the screen a navigation case draws, and the `window` (RFC-0067).
const BUILT_IN_NAMES: [&str; 5] = ["anim", "scroll_fraction", "route", "window", "screens"];

/// Functions the language itself provides: `untrack(expr)`, the
/// `match(element)` width of an anchored overlay, the navigation actions
/// (`navigate`, `back`, `replace`), and the clock (`now`, `nowUtc`; RFC-0049).
const BUILT_IN_CALLS: [&str; 8] = [
    "untrack", "match", "navigate", "back", "replace", "now", "nowUtc", "Set",
];

/// Whether the property `prop` of the element `element` takes only values (a
/// number, a colour, a length, an angle, a list) and never words. A pair and
/// a flag are not among them: `origin: center` and `wrap: none` are words.
/// `false` for anything not known to: a view of the program (its arguments
/// are checked as values already), a style block, a property nothing names.
fn takes_only_a_value(element: &crate::parser::ast::ElementNode, prop: &str) -> bool {
    // The catalogue holds the registered native views too, with their
    // properties' types mapped onto the same ones.
    element
        .intrinsic()
        .and_then(|intrinsic| intrinsic.property_type(prop))
        .is_some_and(only_values)
}

/// Whether a value of type `ty` can only be a value, never a word.
fn only_values(ty: crate::interp::intrinsics::PropType) -> bool {
    use crate::interp::intrinsics::PropType;
    matches!(
        ty,
        PropType::Int
            | PropType::Float
            | PropType::Color
            | PropType::Len
            | PropType::Angle
            | PropType::List
    )
}

/// An inferred / resolved type. Distinct from the syntactic [`Type`] AST node:
/// `Ty` is normalized (e.g. `List<Str>` ⇒ `List(Str)`), and `Unknown` covers
/// the cases Phase 2 cannot resolve without controller metadata or a method
/// catalog (member access, most method calls), those are not errors, since the
/// Dev interpreter is dynamically evaluated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ty {
    /// `Int` (`i64`).
    Int,
    /// `Float` (`f64`).
    Float,
    /// `Str`, the scalar string type.
    Str,
    /// `Bool`.
    Bool,
    /// `List<T>`.
    List(Box<Ty>),
    /// `Map<K, V>`.
    Map(Box<Ty>, Box<Ty>),
    /// `Set<T>`.
    Set(Box<Ty>),
    /// `Color`, from edition 2027: before it a colour is an `Int`.
    Color,
    /// `Duration`, a length of time (`200ms`), from edition 2027.
    Duration,
    /// `Angle` (`90deg`), from edition 2027.
    Angle,
    /// `Fn(params) -> ret`.
    Fn(Vec<Ty>, Option<Box<Ty>>),
    /// `T?` (RFC-0065): a value that may be none. Only a parameter or a context
    /// field has this type; reading one gives the `T` inside, after the check
    /// that it was handled.
    Optional(Box<Ty>),
    /// A named type the checker does not model further (e.g. `AppEnvironment`).
    Named(Symbol),
    /// The type a record literal has: its fields and their types, by name.
    Shape(Vec<(Symbol, Ty)>),
    /// A type Phase 2 cannot determine; permitted, never an error by itself.
    Unknown,
}

/// The result of checking a set of views: any diagnostics, plus the inferred
/// types of top-level `var`/`let` bindings (exposed for tests and the future
/// transpiler).
#[derive(Debug, Default)]
pub struct Inference {
    /// View-level let declarations in cycles never read from outside.
    pub(crate) unused_cycles: HashSet<Span>,
    /// Starts of calls whose reply fields were checked against a descriptor.
    pub(crate) typed_replies: HashSet<u32>,
    /// Diagnostics produced by the checks.
    pub errors: Vec<CompileError>,
    /// Inferred type of each top-level `var`/`let`, in declaration order.
    pub bindings: Vec<(Symbol, Ty)>,
    /// The type of each top-level constant (RFC-0055), in declaration order.
    pub consts: Vec<(Symbol, Ty)>,
    /// What surfaces the program writes (RFC-0068 §1): whether it is a
    /// single-surface program, the implicit window, or has a `Window`.
    pub surfaces: crate::surfaces::SurfaceShape,
    /// The `for` loops that go over a map, by their spans: what each runs for
    /// is an entry, `{ key, value }`, which the loop's two names are read from.
    pub map_loops: Vec<Span>,
    /// The values a text shows as what they are, a `Color`, a `Duration` or an
    /// `Angle`, by the span of the expression in the `{ }`.
    pub shown: Vec<(Span, Shown)>,
    /// The arithmetic that is of a `Float` or an `Angle`, by span: it is done
    /// with decimals, whatever its values were written as.
    pub decimal: Vec<Span>,
    /// The `*` and `/` whose result is a `Duration`, by span: it is a whole
    /// number of milliseconds, whatever the number it was scaled by.
    pub whole: Vec<Span>,
    /// Matches whose patterns cover every value of the scrutinee.
    pub exhaustive_matches: Vec<Span>,
}

/// What a check found that running has to know: [`Inference::map_loops`],
/// [`Inference::shown`], [`Inference::decimal`] and [`Inference::whole`].
type Found = (
    Vec<Span>,
    Vec<(Span, Shown)>,
    Vec<Span>,
    Vec<Span>,
    Vec<Span>,
);

impl Inference {
    /// Adds what one checker found that running has to know.
    fn found(&mut self, (map_loops, shown, decimal, whole, exhaustive_matches): Found) {
        self.map_loops.extend(map_loops);
        self.shown.extend(shown);
        self.decimal.extend(decimal);
        self.whole.extend(whole);
        self.exhaustive_matches.extend(exhaustive_matches);
    }
}

/// What the value a handler may name is, by event (RFC-0063 §2).
enum EventValue {
    /// A record of the given built-in type.
    Record(&'static str),
    /// The event carries no value; the string says what to write instead.
    None(Option<&'static str>),
    /// Any other event: a text, a number, a key, as the element defines it.
    Other,
}

fn event_value(event: &str) -> EventValue {
    match event {
        "pointer_down" | "pointer_up" | "pointer_move" | "pointer_enter" | "pointer_exit"
        | "hover" => EventValue::Record("PointerEvent"),
        "drag_start" | "drag" | "drag_end" => EventValue::Record("DragEvent"),
        // RFC-0073 §2: what a drop carries.
        "drag_over" | "drop" => EventValue::Record("DropEvent"),
        // `tap` can come from a key, so it has no position.
        "tap" | "click" | "double_tap" | "long_press" | "secondary" => {
            EventValue::None(Some("pointer_down(e)"))
        }
        "focus" | "blur" => EventValue::None(None),
        _ => EventValue::Other,
    }
}

/// The fields of the built-in records, `Float` unless `record_field` says
/// another: the value a pointer or drag
/// handler is given (RFC-0063 §2), and the `window` (RFC-0067).
fn event_record_fields(record: &str) -> Option<&'static [&'static str]> {
    match record {
        "PointerEvent" => Some(&["x", "y", "width", "height"]),
        "DragEvent" => Some(&["x", "y", "width", "height", "dx", "dy", "outside", "screen"]),
        // RFC-0073 §2: what a drop delivered.
        "DropEvent" => Some(&["files", "urls", "text", "image", "at"]),
        // A point, for `screen` and `at`.
        "Point" => Some(&["x", "y"]),
        // RFC-0067: the built-in `window`. RFC-0073 §1 adds the platform's
        // safe insets, a record of its own.
        "Window" => Some(&[
            "width",
            "height",
            "safe_insets",
            "reduced_motion",
            "system_dark",
            "focused",
        ]),
        "Insets" => Some(&["top", "left", "bottom", "right"]),
        // RFC-0068 §4: a screen of `screens`. `name` and `description` are
        // text (see `screen_field_ty`), the rest are `Float`.
        "Screen" => Some(&["name", "description", "x", "y", "width", "height", "scale"]),
        _ => None,
    }
}

/// Whether the file `at` is written in checks what a function and a constant
/// read of a record, as it is checked in a view.
fn fields_judged(at: Span) -> bool {
    EDITIONS.with(|e| e.borrow().at(at) >= Edition::E2027)
}

/// Runs the D9 checks and local inference over `views`.
#[must_use]
pub fn check_views(views: &[ViewDecl]) -> Inference {
    check_resolved(views, &crate::resolve::SourceMap::default(), &[])
}

pub(crate) fn check_resolved(
    views: &[ViewDecl],
    map: &crate::resolve::SourceMap,
    previews: &[crate::parser::ast::PreviewDecl],
) -> Inference {
    let editions = views
        .first()
        .map(|v| std::sync::Arc::clone(&v.editions))
        .unwrap_or_default();
    let was = EDITIONS.with(|e| e.replace(editions));
    let out = check_all(views, map, previews);
    EDITIONS.with(|e| e.replace(was));
    out
}

fn check_all(
    views: &[ViewDecl],
    map: &crate::resolve::SourceMap,
    previews: &[crate::parser::ast::PreviewDecl],
) -> Inference {
    let mut out = Inference::default();
    // Every view carries the same table of top-level functions, constants and
    // enums.
    let helpers = views
        .first()
        .map(|v| std::sync::Arc::clone(&v.helpers))
        .unwrap_or_default();
    let const_decls = views
        .first()
        .map(|v| std::sync::Arc::clone(&v.consts))
        .unwrap_or_default();
    let enum_decls = views
        .first()
        .map(|v| std::sync::Arc::clone(&v.enums))
        .unwrap_or_default();
    let enums = enum_table(&enum_decls);
    let type_names: HashSet<Symbol> = views
        .first()
        .map(|v| v.records.iter().map(|r| r.name.clone()).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .chain(enum_decls.iter().map(|e| e.name.clone()))
        .collect();
    let type_names = &type_names;
    let optional_fields: HashSet<(Symbol, Symbol)> = views
        .first()
        .map(|v| {
            v.records
                .iter()
                .flat_map(|r| {
                    r.fields
                        .iter()
                        .filter(|f| f.optional)
                        .map(|f| (r.name.clone(), f.name.clone()))
                })
                .chain(v.enums.iter().flat_map(|e| {
                    e.fields.iter().flat_map(|(case, fields)| {
                        let rec = case_record(&e.name, case);
                        fields
                            .iter()
                            .filter(|(_, fty)| matches!(fty, Type::Optional { .. }))
                            .map(move |(fname, _)| (rec.clone(), fname.clone()))
                    })
                }))
                .collect()
        })
        .unwrap_or_default();
    let records: HashMap<Symbol, Vec<(Symbol, Type)>> = views
        .first()
        .map(|v| {
            v.records
                .iter()
                .map(|r| {
                    let fields = r
                        .fields
                        .iter()
                        .map(|f| (f.name.clone(), f.ty.clone()))
                        .collect();
                    (r.name.clone(), fields)
                })
                .chain(v.enums.iter().flat_map(|e| {
                    // A case that carries values is checked as the record of
                    // its fields, under the name it is written with.
                    e.fields
                        .iter()
                        .map(|(case, fields)| (case_record(&e.name, case), fields.clone()))
                }))
                .collect()
        })
        .unwrap_or_default();
    let record_decls = views
        .first()
        .map(|v| std::sync::Arc::clone(&v.records))
        .unwrap_or_default();
    let contexts: Contexts = record_decls
        .iter()
        .filter(|r| r.context)
        .map(|r| {
            let fields = r
                .fields
                .iter()
                .map(|f| {
                    let nullable = f.optional || f.default.as_ref().is_some_and(is_none);
                    (f.name.clone(), f.ty.clone(), nullable)
                })
                .collect();
            (r.name.clone(), fields)
        })
        .collect();
    let held = view_names(views);
    let declared = Declared {
        held: &held,
        records: &records,
        optional_fields: &optional_fields,
        contexts: &contexts,
        enums: &enums,
        type_names,
    };
    let (top_fns, top_sigs, consts) = check_shared(&helpers, &const_decls, declared, &mut out);
    let top_generics = generics_of(&helpers);
    out.consts = const_decls
        .iter()
        .filter_map(|c| consts.get(&c.name).map(|ty| (c.name.clone(), ty.clone())))
        .collect();
    let names: HashSet<Symbol> = views.iter().map(|v| v.name.clone()).collect();
    let mut view_params: ViewParams<'_> = HashMap::new();
    let mut shared: HashSet<&Symbol> = HashSet::new();
    for view in views {
        if view_params
            .insert(view.name.clone(), &view.params)
            .is_some()
        {
            shared.insert(&view.name);
        }
    }
    view_params.retain(|name, _| !shared.contains(name));
    if !record_decls.is_empty() {
        let mut checker = Checker {
            contracts: contracts::Scope::Package(None),
            replies: Vec::new(),
            typed_replies: HashSet::new(),
            errors: &mut out.errors,
            bindings: &mut out.bindings,
            type_names,
            top_sigs: top_sigs.clone(),
            local_sigs: Sigs::new(),
            lenient_fields: false,
            view: Symbol::intern(""),
            env: HashMap::new(),
            undo: Vec::new(),
            origins: HashMap::new(),
            list_lens: HashMap::new(),
            guarded: false,
            fns: top_fns.clone(),
            declared: HashSet::new(),
            anchors: HashSet::new(),
            views: &names,
            view_params: &view_params,
            records: &records,
            optional_fields: &optional_fields,
            consts: &consts,
            enums: &enums,
            strict: true,
            optional: HashSet::new(),
            contexts: &contexts,
            narrowed: Vec::new(),
            passed: Vec::new(),
            nothings: Vec::new(),
            provided: HashSet::new(),
            type_vars: HashSet::new(),
            generics: HashMap::new(),
            map_loops: Vec::new(),
            decimal: Vec::new(),
            whole: Vec::new(),
            exhaustive_matches: Vec::new(),
            given: HashMap::new(),
            shown: Vec::new(),
            stores: HashSet::new(),
        };
        for decl in record_decls.iter() {
            // A type made from a use (`Page<Item>`) was checked twice already:
            // its declaration's fields here, with the parameters as types, and
            // its arguments where the use is written.
            if decl.name.as_str().contains('<') {
                continue;
            }
            checker.type_vars = decl.type_params.iter().cloned().collect();
            for field in &decl.fields {
                checker.check_type_names(&field.ty);
            }
            checker.type_vars.clear();
            if decl.context {
                checker.check_context_decl(decl);
            }
        }
        let found = (
            std::mem::take(&mut checker.map_loops),
            std::mem::take(&mut checker.shown),
            std::mem::take(&mut checker.decimal),
            std::mem::take(&mut checker.whole),
            std::mem::take(&mut checker.exhaustive_matches),
        );
        out.found(found);
    }
    let stores: HashSet<Symbol> = record_decls
        .iter()
        .filter(|r| r.store)
        .map(|r| r.name.clone())
        .collect();
    for (index, view) in views.iter().enumerate() {
        let mut checker = Checker {
            contracts: contracts::Scope::Package(None),
            replies: Vec::new(),
            typed_replies: HashSet::new(),
            errors: &mut out.errors,
            bindings: &mut out.bindings,
            type_names,
            top_sigs: top_sigs.clone(),
            local_sigs: Sigs::new(),
            lenient_fields: false,
            view: Symbol::intern(""),
            env: HashMap::new(),
            undo: Vec::new(),
            origins: HashMap::new(),
            list_lens: HashMap::new(),
            guarded: false,
            fns: top_fns.clone(),
            declared: HashSet::new(),
            anchors: HashSet::new(),
            views: &names,
            view_params: &view_params,
            records: &records,
            optional_fields: &optional_fields,
            consts: &consts,
            enums: &enums,
            strict: true,
            optional: HashSet::new(),
            contexts: &contexts,
            narrowed: Vec::new(),
            passed: Vec::new(),
            nothings: Vec::new(),
            provided: HashSet::new(),
            type_vars: HashSet::new(),
            generics: top_generics.clone(),
            map_loops: Vec::new(),
            decimal: Vec::new(),
            whole: Vec::new(),
            exhaustive_matches: Vec::new(),
            given: HashMap::new(),
            shown: Vec::new(),
            stores: stores.clone(),
        };
        checker.contracts = contracts::Scope::Package(map.controllers_at(view.span));
        checker.check_view(view);
        out.typed_replies.extend(checker.typed_replies.drain());
        if let Some(at) = index.checked_sub(views.len() - previews.len()) {
            checker.check_answers(view, &previews[at]);
        }
        let found = (
            std::mem::take(&mut checker.map_loops),
            std::mem::take(&mut checker.shown),
            std::mem::take(&mut checker.decimal),
            std::mem::take(&mut checker.whole),
            std::mem::take(&mut checker.exhaustive_matches),
        );
        out.found(found);
    }
    out.surfaces = crate::surfaces::check_surfaces(views, &mut out.errors);
    crate::menus::check_menus(views, &mut out.errors);
    out.unused_cycles = crate::names::check(views, &mut out.errors);
    out
}

/// What the program declares that a function or a constant is checked with.
#[derive(Clone, Copy)]
struct Declared<'a> {
    /// The names the views hold, which neither can reach.
    held: &'a HashSet<Symbol>,
    records: &'a HashMap<Symbol, Vec<(Symbol, Type)>>,
    optional_fields: &'a HashSet<(Symbol, Symbol)>,
    contexts: &'a Contexts,
    enums: &'a HashMap<Symbol, Vec<Symbol>>,
    type_names: &'a HashSet<Symbol>,
}

/// Every `as` name in `members`, nested bodies included: the names a command
/// call may use as its receiver (RFC-0070 §4).
fn anchors_in(members: &[Member], out: &mut HashSet<Symbol>) {
    for member in members {
        match member {
            Member::Element(el) => {
                if let Some(name) = &el.anchor_name {
                    out.insert(name.clone());
                }
                anchors_in(&el.children, out);
                for slot in el.slot_members() {
                    anchors_in(slot, out);
                }
            }
            Member::When { then, els, .. } => {
                anchors_in(then, out);
                if let Some(els) = els {
                    anchors_in(els, out);
                }
            }
            Member::For { body, .. } | Member::Route { body, .. } => anchors_in(body, out),
            Member::Match { arms, .. } => {
                for arm in arms {
                    anchors_in(&arm.body, out);
                }
            }
            _ => {}
        }
    }
}

/// The names some view holds: its parameters and what it declares.
fn view_names(views: &[ViewDecl]) -> HashSet<Symbol> {
    let mut names = HashSet::new();
    for view in views {
        names.extend(view.params.iter().map(|p| p.name.clone()));
        for member in &view.body {
            if let Member::Var { name, .. }
            | Member::Let { name, .. }
            | Member::Fn { name, .. }
            | Member::Inject { name, .. } = member
            {
                names.insert(name.clone());
            }
        }
    }
    names
}

/// Tells, as `impure`, that a function or a constant reads at `span` the name
/// `read`, which it cannot reach, once for the mistake. Where a view holds the
/// name it is out of reach, and told as `impure`, in place of the unknown name
/// the body may already have been told. Where nothing holds it, it is a
/// mistake in the name, not in where it is read, unless it is one of the
/// language's own, such as the clock: told as impure, it sent
/// people looking for state the function reaches when the call was to a
/// function that does not exist. It is told as unknown, if the body was not
/// already. Anything else told there is the mistake itself.
/// Returns whether anything was told.
fn out_of_reach(
    errors: &mut Vec<CompileError>,
    read: &Symbol,
    held: bool,
    impure: CompileError,
) -> bool {
    let span = impure.span();
    let said = errors.iter().position(|e| e.span() == span);
    match said.map(|at| (at, &errors[at])) {
        Some((at, CompileError::UnknownName { .. })) if held => {
            errors.remove(at);
        }
        Some(_) => return false,
        // The language's own names, such as the clock, are out of reach, not
        // unknown.
        None if !held
            && !BUILT_IN_NAMES.contains(&read.as_str())
            && !BUILT_IN_CALLS.contains(&read.as_str()) =>
        {
            errors.push(CompileError::UnknownName {
                span,
                name: read.as_str().to_string(),
                hint: None,
            });
            return true;
        }
        None => {}
    }
    errors.push(impure);
    true
}

/// The program's functions and constants, checked: the functions' return
/// types and signatures, and each constant's type.
type Shared = (HashMap<Symbol, Option<Ty>>, Sigs, HashMap<Symbol, Ty>);

/// Checks the top-level functions and constants with the records the program
/// declares, so a field they read has the type it has in a view.
///
/// Before edition 2027 they were checked without them, and a program of an
/// older edition keeps what that accepted: of what only the records show, it
/// is told a field that no record has, which never meant anything, and no
/// more.
fn check_shared(
    helpers: &[FnDecl],
    consts: &[ConstDecl],
    declared: Declared<'_>,
    out: &mut Inference,
) -> Shared {
    let run = |declared: Declared<'_>, out: &mut Inference| {
        let (fns, sigs) = check_top_fns(helpers, consts, declared, out);
        let types = check_consts(consts, helpers, &fns, &sigs, declared, out);
        (fns, sigs, types)
    };
    let mut full = Inference::default();
    let checked = run(declared, &mut full);
    let items: Vec<Span> = helpers
        .iter()
        .map(|f| f.span)
        .chain(consts.iter().map(|c| c.span))
        .collect();
    if items.iter().any(|&span| !fields_judged(span)) {
        let (records, optional_fields, contexts) = Default::default();
        let mut before = Inference::default();
        run(
            Declared {
                records: &records,
                optional_fields: &optional_fields,
                contexts: &contexts,
                ..declared
            },
            &mut before,
        );
        // A function or a constant that was refused before is refused still,
        // with what is told about it now: nothing there is newly turned away.
        let refused: Vec<Span> = items
            .into_iter()
            .filter(|item| before.errors.iter().any(|e| holds(*item, e.span())))
            .collect();
        let new: Vec<Span> = helpers
            .iter()
            .filter(|f| matches!(f.ret, Some(Type::Optional { .. })))
            .map(|f| f.span)
            .collect();
        full.errors.retain(|error| {
            let at = error.span();
            fields_judged(at)
                || new.iter().any(|item| holds(*item, at))
                || matches!(error, CompileError::UnknownField { .. })
                || before.errors.contains(error)
                || refused.iter().any(|item| holds(*item, at))
        });
    }
    out.errors.append(&mut full.errors);
    out.bindings.append(&mut full.bindings);
    out.found((
        full.map_loops,
        full.shown,
        full.decimal,
        full.whole,
        full.exhaustive_matches,
    ));
    checked
}

/// Whether `inner` is written within `outer`.
fn holds(outer: Span, inner: Span) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

/// Checks the program's top-level functions once (annotations, purity, and
/// that each reads only its own parameters) and returns their declared
/// return types, so every view types its calls to them.
fn check_top_fns(
    helpers: &[FnDecl],
    consts: &[ConstDecl],
    declared: Declared<'_>,
    out: &mut Inference,
) -> (HashMap<Symbol, Option<Ty>>, Sigs) {
    let Declared {
        held,
        records,
        optional_fields,
        contexts,
        enums,
        type_names,
    } = declared;
    let top_sigs: Sigs = helpers
        .iter()
        .map(|decl| (decl.name.clone(), sig_of(&decl.params)))
        .collect();
    // What a function may read besides its parameters: other functions, the
    // constants, and the enums whose cases it names.
    let names: std::collections::HashSet<&Symbol> = helpers
        .iter()
        .map(|f| &f.name)
        .chain(consts.iter().map(|c| &c.name))
        .chain(enums.keys())
        .collect();
    let no_views = HashSet::new();
    let no_view_params = HashMap::new();
    let no_consts = HashMap::new();
    let mut checker = Checker {
        contracts: contracts::Scope::Package(None),
        replies: Vec::new(),
        typed_replies: HashSet::new(),
        errors: &mut out.errors,
        bindings: &mut out.bindings,
        type_names,
        top_sigs: top_sigs.clone(),
        local_sigs: Sigs::new(),
        lenient_fields: false,
        view: Symbol::intern(""),
        env: HashMap::new(),
        undo: Vec::new(),
        origins: HashMap::new(),
        list_lens: HashMap::new(),
        guarded: false,
        fns: HashMap::new(),
        // The constants are names a function may read, public or private;
        // their types are not known yet (they may call these functions).
        declared: consts.iter().map(|c| c.name.clone()).collect(),
        anchors: HashSet::new(),
        views: &no_views,
        view_params: &no_view_params,
        records,
        optional_fields,
        consts: &no_consts,
        enums,
        // A name a shared function cannot reach is reported below, as
        // impurity, which says more than "unknown".
        strict: false,
        optional: HashSet::new(),
        contexts,
        narrowed: Vec::new(),
        passed: Vec::new(),
        nothings: Vec::new(),
        provided: HashSet::new(),
        type_vars: HashSet::new(),
        generics: generics_of(helpers),
        map_loops: Vec::new(),
        decimal: Vec::new(),
        whole: Vec::new(),
        exhaustive_matches: Vec::new(),
        given: HashMap::new(),
        shown: Vec::new(),
        stores: HashSet::new(),
    };
    let mut top = HashMap::new();
    for decl in helpers {
        checker.type_vars = decl.type_params.iter().cloned().collect();
        let ty = decl.ret.as_ref().map(|t| checker.resolve_written(t));
        top.insert(decl.name.clone(), ty);
    }
    checker.fns.clone_from(&top);
    for decl in helpers {
        let mark = checker.undo.len();
        checker.type_vars = decl.type_params.iter().cloned().collect();
        for param in &decl.params {
            checker.check_fn_default(param);
            checker.check_param(param, "function parameter");
        }
        if decl.ret.is_none() {
            checker.errors.push(CompileError::MissingAnnotation {
                span: decl.span,
                what: "function return".to_string(),
            });
        }
        let found = match checker.block_result(&decl.body, false) {
            Some(ty) => ty,
            None => checker.check_expr(&decl.body),
        };
        if let Some(Some(ret)) = top.get(&decl.name) {
            checker.check_result(ret, &found, &decl.body);
        }
        checker.leave(mark);

        let impure = |span: Span| CompileError::ImpureFunction {
            span,
            name: decl.name.as_str().to_string(),
        };
        if let Some(span) = effect_span(&decl.body) {
            // The write is told once, as what makes the function impure.
            checker.errors.retain(|e| {
                !matches!(e, CompileError::NotAssignable { span: s }
                    if span.start <= s.start && s.end <= span.end)
            });
            checker.errors.push(impure(span));
        }
        // A name the body reads that is none of: its parameters, what the
        // body binds itself, another function, a literal keyword. That is
        // the calling view's state or a controller, neither of which a shared
        // function may reach.
        let params: HashSet<&Symbol> = decl.params.iter().map(|p| &p.name).collect();
        for (name, span) in crate::consts::free_reads(&decl.body) {
            // `none` is nothing where a `T?` is wanted; from 2027, where it
            // may not be it is told as that.
            let keyword = matches!(name.as_str(), "true" | "false")
                || (name.as_str() == "none"
                    && (typed_units(span) || checker.nothings.contains(&span)));
            if !keyword
                && !params.contains(&name)
                && !names.contains(&name)
                && out_of_reach(checker.errors, &name, held.contains(&name), impure(span))
            {
                break;
            }
        }
        // A default reads the parameters before it, and what a body may.
        for (i, param) in decl.params.iter().enumerate() {
            let Some(default) = &param.default else {
                continue;
            };
            let earlier: HashSet<&Symbol> = decl.params[..i].iter().map(|p| &p.name).collect();
            if let Some((name, span)) =
                crate::consts::free_reads(default)
                    .into_iter()
                    .find(|(name, _)| {
                        !matches!(name.as_str(), "true" | "false" | "none")
                            && !earlier.contains(name)
                            && !names.contains(name)
                    })
            {
                // A parameter written later is not a view's to hold.
                let theirs = held.contains(&name) && !params.contains(&name);
                out_of_reach(checker.errors, &name, theirs, impure(span));
            }
        }
        checker.type_vars.clear();
    }
    let found = (
        checker.map_loops,
        checker.shown,
        checker.decimal,
        checker.whole,
        checker.exhaustive_matches,
    );
    out.found(found);
    (top, top_sigs)
}

/// The type parameters of each function that has some.
fn generics_of(helpers: &[FnDecl]) -> HashMap<Symbol, Vec<Symbol>> {
    helpers
        .iter()
        .filter(|f| !f.type_params.is_empty())
        .map(|f| (f.name.clone(), f.type_params.clone()))
        .collect()
}

/// The name a case that carries values is checked under, as a record of its
/// fields: `Load.failed`. No program can write it as a type.
fn case_record(enum_name: &Symbol, case: &Symbol) -> Symbol {
    Symbol::intern(&format!("{}.{}", enum_name.as_str(), case.as_str()))
}

/// The program's enums by name, each with its distinct cases.
fn enum_table(decls: &[EnumDecl]) -> HashMap<Symbol, Vec<Symbol>> {
    let mut table: HashMap<Symbol, Vec<Symbol>> = decls
        .iter()
        .map(|e| {
            let mut cases: Vec<Symbol> = Vec::with_capacity(e.cases.len());
            for (case, _) in &e.cases {
                if !cases.contains(case) {
                    cases.push(case.clone());
                }
            }
            (e.name.clone(), cases)
        })
        .collect();
    table
        .entry(Symbol::intern("MemoryPressure"))
        .or_insert_with(|| vec![Symbol::intern("moderate"), Symbol::intern("critical")]);
    table
}

/// Checks the program's top-level constants once (RFC-0055 §3): that none
/// reads another in a circle, that each is a pure expression of other
/// constants and functions, and that its value is of the type written for it.
/// Returns each constant's type, so every view types its reads of it.
fn check_consts(
    consts: &[ConstDecl],
    helpers: &[FnDecl],
    fns: &HashMap<Symbol, Option<Ty>>,
    top_sigs: &Sigs,
    declared: Declared<'_>,
    out: &mut Inference,
) -> HashMap<Symbol, Ty> {
    let Declared {
        held,
        records,
        optional_fields,
        contexts,
        enums,
        type_names,
    } = declared;
    let mut types: HashMap<Symbol, Ty> = HashMap::new();
    if consts.is_empty() {
        return types;
    }
    let ordered = crate::consts::order(consts, helpers);
    for (at, names) in &ordered.cycles {
        out.errors.push(CompileError::ConstantCycle {
            span: consts[*at].span,
            path: names
                .iter()
                .map(Symbol::as_str)
                .collect::<Vec<_>>()
                .join(" → "),
        });
    }
    // The order they can be typed in; the ones in a cycle last, unknown.
    let mut sequence = ordered.order.clone();
    sequence.extend((0..consts.len()).filter(|i| !ordered.order.contains(i)));
    // A constant that is in a cycle, or reads one, has no type to read yet, but
    // it is not an unknown name: the cycle is the one error, already reported.
    let untyped: HashSet<Symbol> = consts
        .iter()
        .enumerate()
        .filter(|(i, _)| !ordered.order.contains(i))
        .map(|(_, c)| c.name.clone())
        .collect();

    let allowed: HashSet<&Symbol> = helpers
        .iter()
        .map(|f| &f.name)
        .chain(consts.iter().map(|c| &c.name))
        .chain(enums.keys())
        .collect();
    let no_views = HashSet::new();
    let no_view_params = HashMap::new();
    for i in sequence {
        let decl = &consts[i];
        let (ty, impure, found) = {
            let mut checker = Checker {
                contracts: contracts::Scope::Package(None),
                replies: Vec::new(),
                typed_replies: HashSet::new(),
                errors: &mut out.errors,
                bindings: &mut out.bindings,
                type_names,
                top_sigs: top_sigs.clone(),
                local_sigs: Sigs::new(),
                lenient_fields: false,
                view: Symbol::intern(""),
                env: HashMap::new(),
                undo: Vec::new(),
                origins: HashMap::new(),
                list_lens: HashMap::new(),
                guarded: false,
                fns: fns.clone(),
                declared: untyped.clone(),
                anchors: HashSet::new(),
                views: &no_views,
                view_params: &no_view_params,
                records,
                optional_fields,
                consts: &types,
                enums,
                // A name a shared constant cannot reach is reported below, as
                // impurity, which says more than "unknown".
                strict: false,
                optional: HashSet::new(),
                contexts,
                narrowed: Vec::new(),
                passed: Vec::new(),
                nothings: Vec::new(),
                provided: HashSet::new(),
                type_vars: HashSet::new(),
                generics: generics_of(helpers),
                map_loops: Vec::new(),
                decimal: Vec::new(),
                whole: Vec::new(),
                exhaustive_matches: Vec::new(),
                given: HashMap::new(),
                shown: Vec::new(),
                stores: HashSet::new(),
            };
            let written = decl.ty.as_ref().map(|t| checker.resolve_written(t));
            let found = if written.is_some() {
                checker.value(&decl.init)
            } else {
                checker.infer_binding(None, &decl.init, decl.span)
            };
            if let Some(expected) = &written {
                // A literal of records is judged part by part, as the value of
                // a `let` in a view is.
                if checker.writes_records(expected, &decl.init) {
                    checker.fit_quietly(expected, &decl.init);
                } else if is_concrete(&found)
                    && !checker.assignable_ty(expected, &found, decl.init.span())
                {
                    checker.errors.push(CompileError::ConstantTypeMismatch {
                        span: decl.init.span(),
                        name: decl.name.as_str().to_string(),
                        expected: ty_name(expected),
                        found: ty_name(&found),
                    });
                }
            }
            // What it writes, or the first name it reads and cannot reach,
            // with whether a view holds that name.
            // A write is out of reach whatever it names, so it counts as held.
            let impure = effect_span(&decl.init)
                .map(|span| (decl.name.clone(), span, true))
                .or_else(|| {
                    crate::consts::free_reads(&decl.init)
                        .into_iter()
                        .find(|(name, _)| {
                            !matches!(name.as_str(), "true" | "false") && !allowed.contains(name)
                        })
                        .map(|(name, span)| {
                            let held = held.contains(&name);
                            (name, span, held)
                        })
                });
            (
                written.unwrap_or(found),
                impure,
                (
                    checker.map_loops,
                    checker.shown,
                    checker.decimal,
                    checker.whole,
                    checker.exhaustive_matches,
                ),
            )
        };
        out.found(found);
        if let Some((read, span, held)) = impure {
            let error = CompileError::ImpureConstant {
                span,
                name: decl.name.as_str().to_string(),
            };
            out_of_reach(&mut out.errors, &read, held, error);
        }
        types.insert(decl.name.clone(), ty);
    }
    types
}

/// Where a name in scope came from, which decides whether a control can
/// write to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    /// A `var`: the only thing a control's `bind:` can write.
    Var,
    /// A parameter of the view or of a `fn`.
    Param,
    /// A `let`.
    Let,
    /// A loop variable, a lambda parameter, an event's value, an `inject`.
    Other,
}

/// The parameters of each view of the program, by name, for checking the
/// arguments of a call. A name two views share is left out: which one a call
/// means is the resolver's to say.
type ViewParams<'a> = HashMap<Symbol, &'a [Param]>;

/// The controls whose `bind:` writes a `var`, and the attributes that spell
/// it (`value:` is the older name, except on a `RadioButton`, where it is the
/// button's own identity).
fn bind_attrs(control: &str) -> &'static [&'static str] {
    match control {
        "TextField" | "Toggle" | "Slider" | "Checkbox" => &["bind", "value"],
        "RadioButton" => &["bind"],
        _ => &[],
    }
}

/// What a call to a function is checked against: each parameter's name, its
/// type, and whether it has a default.
type Sigs = HashMap<Symbol, Vec<(Symbol, Ty, bool)>>;

/// The signature of a lambda: the types its parameters were written with, and
/// unknown for the ones that were not.
fn lambda_sig(params: &[Symbol], types: &[Option<Type>]) -> Vec<(Symbol, Ty, bool)> {
    params
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let ty = types
                .get(i)
                .and_then(Option::as_ref)
                .map_or(Ty::Unknown, plain_ty);
            (name.clone(), ty, false)
        })
        .collect()
}

/// The signature of a parameter list.
fn sig_of(params: &[Param]) -> Vec<(Symbol, Ty, bool)> {
    params
        .iter()
        .map(|p| {
            let ty = p.ty.as_ref().map_or(Ty::Unknown, plain_ty);
            let ty = if p.optional {
                Ty::Optional(Box::new(ty))
            } else {
                ty
            };
            // One with a default may be left out of a call.
            (p.name.clone(), ty, p.default.is_some())
        })
        .collect()
}

struct Checker<'a> {
    contracts: contracts::Scope<'a>,
    replies: Vec<contracts::Reply<'a>>,
    typed_replies: HashSet<u32>,
    errors: &'a mut Vec<CompileError>,
    /// The names of the program's own types: its `type`s, `context`s and
    /// `enum`s.
    type_names: &'a HashSet<Symbol>,
    /// The parameters of each top-level `fn`, for checking a call to it.
    top_sigs: Sigs,
    /// The parameters of the `fn`s and named actions of the view being
    /// checked, which hide a top-level one of the same name.
    local_sigs: Sigs,
    /// The view being checked, for the errors that name it.
    view: Symbol,
    /// Whether a field a record literal lacks is let through: it is the left of
    /// a `??`.
    lenient_fields: bool,
    /// The fields of declared records that may be left out: `(record, field)`.
    optional_fields: &'a HashSet<(Symbol, Symbol)>,
    bindings: &'a mut Vec<(Symbol, Ty)>,
    /// Known binding types in scope (params, vars, lets).
    env: HashMap<Symbol, Ty>,
    /// Undo log for `env`: each binding pushes the value it replaced (or
    /// `None`), and leaving a scope pops back to the length it saved, so a
    /// scope costs its own bindings rather than a copy of the whole map.
    undo: Vec<(Symbol, Option<Ty>, Option<Origin>)>,
    /// Where each name in `env` came from.
    origins: HashMap<Symbol, Origin>,
    /// How many items each `let` bound to a list written out has, for telling
    /// that a number written as an index is past the end.
    list_lens: HashMap<Symbol, usize>,
    /// Whether the expression being checked is only evaluated when something
    /// before it allows (the right of `&&`, an arm of `? :`, the left of
    /// `??`): an index past the end there is what the guard is for.
    guarded: bool,
    /// Declared return types of named `fn`s, for call inference.
    fns: HashMap<Symbol, Option<Ty>>,
    /// Every name the view declares at its top level, whatever the order: a
    /// `let` may read a `var` written below it.
    declared: HashSet<Symbol>,
    /// Every `as` name in the view's body (RFC-0036): not a value, but the
    /// receiver a command call names (RFC-0070 §4), so it is in scope for
    /// reading.
    anchors: HashSet<Symbol>,
    /// The program's views, whose call arguments are values.
    views: &'a HashSet<Symbol>,
    /// The declared parameters of those views.
    view_params: &'a ViewParams<'a>,
    /// The program's record types: name → fields.
    records: &'a HashMap<Symbol, Vec<(Symbol, Type)>>,
    /// The program's top-level constants and their types (RFC-0055).
    consts: &'a HashMap<Symbol, Ty>,
    /// The program's enums and their cases (RFC-0055).
    enums: &'a HashMap<Symbol, Vec<Symbol>>,
    /// Whether a bare name being checked has to be a value. `false` where it
    /// may be a word the element understands (`align: center`), which only
    /// the element can judge.
    strict: bool,
    /// The parameters of the view being checked that can be absent: `content`
    /// and the ones declared `= none` (RFC-0062), the only names `none` may be
    /// compared with.
    optional: HashSet<Symbol>,
    /// The program's contexts: field, declared type, whether it may be none
    /// (RFC-0065).
    contexts: &'a Contexts,
    /// The paths (`color`, `s.color`) a `!= none` test or a `??` has made safe
    /// to read, where the check is inside it.
    narrowed: Vec<String>,
    /// Where an optional name is passed on, so naming it there is not a read.
    passed: Vec<Span>,
    /// Where a `none` is written that is nothing: where a `T?` is wanted, or
    /// in a comparison with it.
    nothings: Vec<Span>,
    /// The contexts the view being checked provides, for `DuplicateProvide`.
    provided: HashSet<Symbol>,
    /// The type parameters of the `fn` whose body is being checked: names a
    /// type may be written with there, and nowhere else.
    type_vars: HashSet<Symbol>,
    /// The type parameters of each `fn` that has some, by its name: a call
    /// gives them types by the arguments it passes.
    generics: HashMap<Symbol, Vec<Symbol>>,
    /// The `for` loops over a map the checker has met.
    /// [`Inference::decimal`], as found so far.
    decimal: Vec<Span>,
    /// [`Inference::whole`], as found so far.
    whole: Vec<Span>,
    exhaustive_matches: Vec<Span>,
    /// What the `Fn(…)` a lambda is written for says it is given, by the
    /// lambda's span, until the lambda is checked.
    given: HashMap<(u32, u32), Vec<Ty>>,
    map_loops: Vec<Span>,
    /// The `{ }` of a text that hold a `Color`, a `Duration` or an `Angle`.
    shown: Vec<(Span, Shown)>,
    /// The contexts that are stores, which have one instance and are not
    /// provided.
    stores: HashSet<Symbol>,
}

/// The program's contexts, by name: each field with its type, and whether it
/// may be none (`T?`, or a default of `none`).
type Contexts = HashMap<Symbol, Vec<(Symbol, Type, bool)>>;

impl Checker<'_> {
    fn check_view(&mut self, view: &ViewDecl) {
        self.anchors.clear();
        anchors_in(&view.body, &mut self.anchors);
        // View parameters must be annotated (D9).
        self.optional.clear();
        self.provided.clear();
        self.narrowed.clear();
        for param in &view.params {
            self.check_param(param, "view parameter");
            if param.name.as_str() == crate::interp::eval::RESERVED_CONTENT
                || param.optional
                || param.default.as_ref().is_some_and(is_none)
            {
                self.optional.insert(param.name.clone());
            }
        }
        self.view = view.name.clone();
        self.local_sigs.clear();
        // Pre-collect `fn` return types so calls in any order can resolve them,
        // and the parameters of the `fn`s and named actions to check them by.
        for member in &view.body {
            match member {
                Member::Fn {
                    name,
                    type_params,
                    ret,
                    params,
                    ..
                } => {
                    let outer = std::mem::replace(
                        &mut self.type_vars,
                        type_params.iter().cloned().collect(),
                    );
                    if !type_params.is_empty() {
                        self.generics.insert(name.clone(), type_params.clone());
                    }
                    let ty = ret.as_ref().map(|t| self.resolve_written(t));
                    self.type_vars = outer;
                    self.fns.insert(name.clone(), ty);
                    if !params.is_empty() {
                        self.local_sigs.insert(name.clone(), sig_of(params));
                    }
                }
                Member::Let {
                    name,
                    init: Expr::Lambda { params, types, .. },
                    ..
                } => {
                    self.local_sigs
                        .insert(name.clone(), lambda_sig(params, types));
                }
                _ => {}
            }
        }
        for member in &view.body {
            if let Member::Var { name, .. }
            | Member::Let { name, .. }
            | Member::Fn { name, .. }
            | Member::Inject { name, .. } = member
            {
                self.declared.insert(name.clone());
            }
        }
        // Collect var names for static style checks
        let mut vars = Vec::new();
        for member in &view.body {
            if let Member::Var { name, .. } = member {
                vars.push(name.clone());
            }
        }
        // A default is evaluated in the view's own scope, so a misspelt name or
        // enum case in one is told here rather than when a call leaves it out.
        for param in &view.params {
            if let Some(default) = param.default.as_ref().filter(|d| !is_none(d)) {
                let found = self.value(default);
                if typed_units(default.span()) {
                    if let Some(ty) = &param.ty {
                        let expected = plain_ty(ty);
                        self.must_fit_expr(&expected, default, &found, default.span());
                    }
                }
            }
        }
        self.check_members(&view.body, true);
        // RFC-0071 §2: two shortcuts with one chord in one view are told
        // (a warning: the run time still picks the innermost). Across views
        // they are not, that is the rule that makes a dialog's Escape override
        // the window's.
        let mut seen = Vec::new();
        collect_shortcuts(&view.body, &mut seen, self.errors);
        // Run style check for all style blocks
        for member in &view.body {
            if let Member::Style { rules, .. } = member {
                let style_errors = check_static(rules, &vars);
                self.errors.extend(style_errors);
            }
        }
    }

    /// The type a `fn` body written as a block has: the lines before the last
    /// are checked with what they bind in scope, and the result is the last
    /// one's. `None` for a body that is not a block with a value to give.
    fn block_result(&mut self, body: &Expr, strict: bool) -> Option<Ty> {
        let Expr::Block(stmts, _) = body else {
            return None;
        };
        let (last, before) = stmts.split_last()?;
        if matches!(last, Expr::Let { .. }) {
            return None;
        }
        let mark = self.undo.len();
        let was = std::mem::replace(&mut self.strict, strict);
        for stmt in before {
            self.check_expr(stmt);
        }
        let ty = self.check_expr(last);
        self.strict = was;
        self.leave(mark);
        Some(ty)
    }

    /// The type of a parameter of a list method's lambda that is written
    /// `written` and given a `given`. Before 2027 what was written was not
    /// looked at, unless it is a `T?`, which could not be written then.
    fn written_param(&mut self, written: &Type, given: Ty, at: Span) -> Ty {
        if !matches!(written, Type::Optional { .. }) && !typed_units(at) {
            return given;
        }
        let ty = seen_at(self.resolve_type(written), at);
        let wanted = match &ty {
            Ty::Optional(held) => held,
            ty => ty,
        };
        if !self.fits_at(wanted, &given, at) {
            self.errors.push(CompileError::TypeMismatch {
                span: at,
                op: "=".to_string(),
                lhs_ty: ty_name(&ty),
                rhs_ty: ty_name(&given),
            });
        }
        ty
    }

    /// What a `fn` returns against the type written for it.
    fn check_result(&mut self, expected: &Ty, found: &Ty, body: &Expr) {
        let mut nothings = Vec::new();
        self.passed_on(body, expected, &mut nothings);
        self.nothings.extend(nothings);
        self.refuse_none(expected, body);
        let Ty::Optional(held) = expected else {
            if !self.returns_records(expected, body) {
                self.must_fit(expected, found, body.span());
            }
            self.check_returned(expected, body, true, false);
            return;
        };
        // A `T?` result is judged in every edition: before it could be
        // written there was no program that gave one the wrong thing.
        let given = match found {
            Ty::Optional(given) => given,
            given => given,
        };
        if !self.returns_records(held, body)
            && !self.fits_at(&seen_at((**held).clone(), body.span()), given, body.span())
        {
            self.errors.push(CompileError::TypeMismatch {
                span: body.span(),
                op: "=".to_string(),
                lhs_ty: ty_name(expected),
                rhs_ty: ty_name(found),
            });
        }
        self.check_returned(expected, body, true, true);
    }

    /// Whether `body` returns a record literal where `expected` wants a
    /// declared record, which [`Self::check_returned`] judges field by field
    /// so [`Self::must_fit`] does not add a second error for the same mistake.
    fn returns_records(&self, expected: &Ty, body: &Expr) -> bool {
        match body {
            Expr::Block(stmts, _) => stmts
                .last()
                .is_some_and(|last| self.returns_records(expected, last)),
            literal => self.writes_records(expected, literal),
        }
    }

    /// Judges the records written as the result of a `fn` that returns
    /// `expected`, field by field, as one given to a `var` of that type is.
    /// `in_scope` is whether the names the result reads are still bound: past
    /// a block's `let`s or a `match` arm's pattern only which fields are
    /// written is told.
    fn check_returned(&mut self, expected: &Ty, result: &Expr, in_scope: bool, new: bool) {
        let expected = match expected {
            Ty::Optional(inner) => inner,
            other => other,
        };
        match result {
            Expr::Block(stmts, _) => {
                if let Some(last) = stmts.last() {
                    self.check_returned(expected, last, in_scope && stmts.len() == 1, new);
                }
            }
            Expr::Ternary { then, els, .. } => {
                self.check_returned(expected, then, in_scope, new);
                self.check_returned(expected, els, in_scope, new);
            }
            Expr::Match { arms, .. } => {
                for arm in arms {
                    self.check_returned(expected, &arm.body, false, new);
                }
            }
            literal if self.writes_records(expected, literal) => {
                let before = self.errors.len();
                self.fit_quietly(expected, literal);
                let judged = new || fields_judged(literal.span());
                for error in self.errors.split_off(before.min(self.errors.len())) {
                    let of_fields = matches!(
                        error,
                        CompileError::UnknownField { .. } | CompileError::MissingRecordField { .. }
                    );
                    // Before 2027 a result with a field left out was accepted.
                    // A field its type does not have never had a value.
                    let told = (in_scope || of_fields)
                        && (judged || matches!(error, CompileError::UnknownField { .. }));
                    if told && !self.errors.contains(&error) {
                        self.errors.push(error);
                    }
                }
            }
            _ => {}
        }
    }

    /// Binds `name` in the current scope, logging what it replaces.
    fn bind(&mut self, name: Symbol, ty: Ty) {
        self.bind_from(name, ty, Origin::Other);
    }

    /// [`bind`](Self::bind), saying where the name came from.
    fn bind_from(&mut self, name: Symbol, ty: Ty, origin: Origin) {
        self.list_lens.remove(&name);
        let previous = self.env.insert(name.clone(), ty);
        let previous_origin = self.origins.insert(name.clone(), origin);
        self.undo.push((name, previous, previous_origin));
    }

    /// Ends the scope opened when the log had length `mark`, restoring every
    /// binding it replaced, newest first.
    fn leave(&mut self, mark: usize) {
        while self.undo.len() > mark {
            let Some((name, previous, origin)) = self.undo.pop() else {
                break;
            };
            match origin {
                Some(o) => {
                    self.origins.insert(name.clone(), o);
                }
                None => {
                    self.origins.remove(&name);
                }
            }
            match previous {
                Some(ty) => {
                    self.env.insert(name, ty);
                }
                None => {
                    self.env.remove(&name);
                }
            }
        }
    }

    /// Checks `expr` as a value: a bare name in it has to be declared.
    fn value(&mut self, expr: &Expr) -> Ty {
        let was = std::mem::replace(&mut self.strict, true);
        let ty = self.check_expr(expr);
        self.strict = was;
        ty
    }

    /// Checks `expr` where a bare name may be a word for the element to
    /// judge: a property's value, a named argument.
    fn word(&mut self, expr: &Expr) -> Ty {
        let was = std::mem::replace(&mut self.strict, false);
        let ty = self.check_expr(expr);
        self.strict = was;
        ty
    }

    /// Whether the program itself (not the engine) has something called
    /// `name` in scope.
    fn knows_own(&self, name: &Symbol) -> bool {
        self.env.contains_key(name)
            || self.declared.contains(name)
            || self.fns.contains_key(name)
            || self.consts.contains_key(name)
    }

    /// Whether `e` is `window.width` or `window.height` of the built-in
    /// `window` (RFC-0067).
    fn is_window_extent(&self, e: &Expr) -> bool {
        matches!(
            e,
            Expr::Member { base, field, .. }
                if matches!(field.as_str(), "width" | "height")
                    && matches!(base.as_ref(), Expr::Ident(n, _)
                        if n.as_str() == "window" && !self.knows_own(n))
        )
    }

    /// Whether a comparison is the window's size against a bare name nothing
    /// declares, which is a breakpoint (RFC-0067).
    fn window_breakpoint(&self, lhs: &Expr, rhs: &Expr) -> bool {
        let bare = |e: &Expr| {
            matches!(e, Expr::Ident(n, _)
                if !matches!(n.as_str(), "true" | "false" | "none") && !self.knows(n))
        };
        (self.is_window_extent(lhs) && bare(rhs)) || (self.is_window_extent(rhs) && bare(lhs))
    }

    /// Whether anything in scope is called `name`.
    fn knows(&self, name: &Symbol) -> bool {
        self.env.contains_key(name)
            || self.declared.contains(name)
            || self.fns.contains_key(name)
            || self.consts.contains_key(name)
            || BUILT_IN_NAMES.contains(&name.as_str())
    }

    /// Reports `name` as undeclared, suggesting the closest name in scope.
    fn unknown_name(&mut self, name: &Symbol, span: Span) {
        // An enum's name on its own is not a value; its cases are.
        let enum_case = self
            .enums
            .get(name)
            .and_then(|cases| cases.first())
            .map(|case| format!("{}.{}", name.as_str(), case.as_str()));
        let hint = enum_case.or_else(|| {
            crate::util::closest_match(
                name.as_str(),
                self.env
                    .keys()
                    .chain(self.declared.iter())
                    .chain(self.fns.keys())
                    .chain(self.consts.keys())
                    .chain(self.anchors.iter())
                    .map(Symbol::as_str),
            )
            .map(str::to_string)
        });
        self.errors.push(CompileError::UnknownName {
            span,
            name: name.as_str().to_string(),
            hint,
        });
    }

    /// The side of `a == b` that is not `none`, when the other is the word
    /// `none` and nothing in the view is called that.
    fn none_side<'e>(&self, a: &'e Expr, b: &'e Expr) -> Option<&'e Expr> {
        let bare = |e: &Expr| is_none(e) && !self.env.contains_key(&Symbol::intern("none"));
        match (bare(a), bare(b)) {
            (false, true) => Some(a),
            (true, false) => Some(b),
            _ => None,
        }
    }

    /// Reports a block of elements written where no `Slot` parameter takes it:
    /// in the arguments of an element that is not a view of the program.
    fn reject_slot_blocks(&mut self, el: &crate::parser::ast::ElementNode) {
        let values = el
            .content
            .iter()
            .map(|a| &a.value)
            .chain(el.attrs.iter().filter_map(|a| match &a.kind {
                AttrKind::Prop { value } => Some(value),
                _ => None,
            }));
        for value in values {
            if let Expr::SlotBlock { span, .. } = value {
                self.errors.push(CompileError::SlotArgument {
                    span: *span,
                    name: String::new(),
                    callee: String::new(),
                    wants_slot: false,
                });
            }
        }
    }

    /// A function parameter's default: a value of the parameter's type, read
    /// among the parameters before it (they are in scope here, the parameter
    /// itself and the ones after it not yet).
    fn check_fn_default(&mut self, param: &Param) {
        let Some(default) = param.default.as_ref().filter(|d| !is_none(d)) else {
            return;
        };
        let found = self.value(default);
        if let Some(ty) = &param.ty {
            let expected = plain_ty(ty);
            self.must_fit_expr(&expected, default, &found, default.span());
        }
    }

    fn check_param(&mut self, param: &Param, what: &str) {
        // A binding is the caller's `var` (RFC-0051): it is written like one.
        let origin = if param.bind {
            Origin::Var
        } else {
            Origin::Param
        };
        if param.bind || param.name.as_str() == "bind" {
            self.check_binding_param(param, what);
        }
        // `T?` takes `= none` and nothing else; `= none` on anything but an
        // optional, an `Fn` or a `Slot` has no way to be read (RFC-0065 §2).
        let nullable_type = param.optional
            || matches!(&param.ty, Some(Type::Function { .. }))
            || is_slot_param(param)
            || param.name.as_str() == crate::interp::eval::RESERVED_CONTENT;
        if let Some(default) = &param.default {
            if (param.optional && !is_none(default)) || (!nullable_type && is_none(default)) {
                self.errors.push(CompileError::BadOptionalDefault {
                    span: param.span,
                    name: param.name.as_str().to_string(),
                    none_needs_question: !param.optional,
                });
            }
        }
        if let (Some(default), Some(ty)) = (&param.default, &param.ty) {
            self.expect_lambda(default, &plain_ty(ty));
        }
        if let Some(ty) = &param.ty {
            let mut resolved = self.resolve_written(ty);
            if param.optional {
                resolved = Ty::Optional(Box::new(resolved));
            }
            self.bind_from(param.name.clone(), resolved, origin);
        } else {
            // `content` is the child-block slot (RFC-0007 D-A): it holds the
            // caller's `{ ... }` block, has no value type to write, and is
            // written bare by design.
            if param.name.as_str() != crate::interp::eval::RESERVED_CONTENT {
                self.errors.push(CompileError::MissingAnnotation {
                    span: param.span,
                    what: what.to_string(),
                });
            }
            self.bind_from(param.name.clone(), Ty::Unknown, origin);
        }
    }

    /// A binding parameter has a type, is not a callback, and is not called
    /// `bind` (it may have a default, RFC-0065); and only a view's parameter can be one
    /// (RFC-0051 §1).
    fn check_binding_param(&mut self, param: &Param, what: &str) {
        let problem = if param.name.as_str() == "bind" {
            BindingProblem::Reserved
        } else if what != "view parameter" {
            BindingProblem::NotAView
        } else if param.ty.is_none() {
            // `MissingAnnotation` says so already.
            return;
        } else if matches!(param.ty, Some(Type::Function { .. })) {
            BindingProblem::Callback
        } else {
            return;
        };
        self.errors.push(CompileError::BadBindingParam {
            span: param.span,
            name: param.name.as_str().to_string(),
            problem,
        });
    }

    /// The declared context nearest in spelling to `name`, if any.
    fn context_hint(&self, name: &Symbol) -> Option<String> {
        crate::util::closest_match(name.as_str(), self.contexts.keys().map(Symbol::as_str))
            .map(str::to_string)
    }

    /// `provide Name(field: value, …)` (RFC-0065 §1): the context exists, the
    /// view provides it once, each field is one it declares and each value is
    /// of its type.
    fn check_provide(
        &mut self,
        ty: &Type,
        fields: &[crate::parser::ast::Arg],
        span: Span,
        top_level: bool,
    ) {
        let Type::Named { name, .. } = ty else {
            return;
        };
        if self.stores.contains(name) {
            self.errors.push(CompileError::StoreProvided {
                span,
                name: name.as_str().to_string(),
            });
            for arg in fields {
                self.value(&arg.value);
            }
            return;
        }
        if !top_level {
            self.errors.push(CompileError::MisplacedProvide {
                span,
                name: name.as_str().to_string(),
            });
        }
        let Some(declared) = self.contexts.get(name) else {
            let hint = self.context_hint(name);
            self.errors.push(CompileError::UnknownContext {
                span,
                name: name.as_str().to_string(),
                hint,
            });
            for arg in fields {
                self.value(&arg.value);
            }
            return;
        };
        if !self.provided.insert(name.clone()) {
            self.errors.push(CompileError::DuplicateProvide {
                span,
                name: name.as_str().to_string(),
            });
        }
        for arg in fields {
            let found = arg
                .name
                .as_ref()
                .and_then(|n| declared.iter().find(|(f, ..)| f == n));
            if let Some((_, ty, _)) = found {
                self.expect_lambda(&arg.value, &plain_ty(ty));
            }
            let Some((field, field_ty, nullable)) = found else {
                self.value(&arg.value);
                let written = arg.name.as_ref().map_or("", Symbol::as_str);
                let hint =
                    crate::util::closest_match(written, declared.iter().map(|(f, ..)| f.as_str()))
                        .map(str::to_string);
                self.errors.push(CompileError::UnknownField {
                    span: arg.value.span(),
                    record: name.as_str().to_string(),
                    name: written.to_string(),
                    hint,
                });
                continue;
            };
            let value_ty = self.check_value_for(&arg.value, *nullable);
            let wanted = seen_at(plain_ty(field_ty), arg.value.span());
            if !*nullable {
                self.refuse_none(&wanted, &arg.value);
            }
            if typed_units(arg.value.span()) && self.writes_records(&wanted, &arg.value) {
                self.fit_quietly(&wanted, &arg.value);
            } else if !is_none(&arg.value)
                && !self.assignable_ty(&wanted, &value_ty, arg.value.span())
            {
                self.errors.push(CompileError::ArgumentTypeMismatch {
                    span: arg.value.span(),
                    callee: name.as_str().to_string(),
                    name: field.as_str().to_string(),
                    expected: ty_name(&wanted),
                    found: ty_name(&value_ty),
                });
            }
        }
    }

    /// Checks a context declaration once (RFC-0065 §1): every field has a
    /// default, none is a `Slot`, the default reads only the program's own
    /// names, and the name is not one the language keeps.
    fn check_context_decl(&mut self, decl: &crate::parser::ast::RecordDecl) {
        if decl.name.as_str() == "Theme" {
            self.errors.push(CompileError::ReservedControllerName {
                span: decl.span,
                name: decl.name.as_str().to_string(),
            });
        }
        for field in &decl.fields {
            if matches!(&field.ty, Type::Named { name, .. } if name.as_str() == "Slot") {
                self.errors.push(CompileError::BadContextField {
                    span: decl.span,
                    context: decl.name.as_str().to_string(),
                    name: field.name.as_str().to_string(),
                });
            }
            match &field.default {
                None => self.errors.push(CompileError::ContextFieldNeedsDefault {
                    span: decl.span,
                    context: decl.name.as_str().to_string(),
                    name: field.name.as_str().to_string(),
                }),
                Some(default) if !is_none(default) => {
                    let found = self.value(default);
                    if typed_units(default.span()) {
                        let mut expected = plain_ty(&field.ty);
                        if field.optional {
                            expected = Ty::Optional(Box::new(expected));
                        }
                        self.must_fit_expr(&expected, default, &found, default.span());
                    }
                }
                Some(_) => {}
            }
        }
    }

    /// The names a pattern binds, with the types of the values they hold: the
    /// fields of the case when the enum is known, nothing known otherwise.
    fn pattern_binds(&mut self, held: &Ty, pattern: &Pattern) -> Vec<(Symbol, Ty)> {
        let Pattern::Case {
            enum_name: written,
            name,
            binds,
            ..
        } = pattern
        else {
            return Vec::new();
        };
        let enum_name = match held {
            Ty::Named(n) if self.enums.contains_key(n) => Some(n.clone()),
            _ => written.clone(),
        };
        let fields = enum_name
            .and_then(|e| self.records.get(&case_record(&e, name)).cloned())
            .unwrap_or_default();
        binds
            .iter()
            .enumerate()
            .map(|(i, bind)| {
                let ty = fields
                    .get(i)
                    .map_or(Ty::Unknown, |(_, t)| self.resolve_type(t));
                (bind.clone(), ty)
            })
            .collect()
    }

    /// What the arms of a `match` are for, against what it matches: that a case
    /// is one of the enum, that a literal is of the value's type, and that
    /// nothing is left out (`NonExhaustive`).
    fn check_patterns(&mut self, held: &Ty, patterns: &[&Pattern], span: Span) {
        let enum_name = match held {
            Ty::Named(n) if self.enums.contains_key(n) => Some(n.clone()),
            _ => None,
        };
        let mut covered: Vec<Symbol> = Vec::new();
        let mut literals: Vec<&Expr> = Vec::new();
        let mut has_else = false;
        for pattern in patterns {
            match pattern {
                Pattern::Else(_) => has_else = true,
                Pattern::Case {
                    enum_name: written,
                    name,
                    binds,
                    span: at,
                } => {
                    if let Some(enum_name) = &enum_name {
                        let cases = self.enums.get(enum_name).cloned().unwrap_or_default();
                        if written.as_ref().is_some_and(|w| w != enum_name) {
                            self.errors.push(CompileError::TypeMismatch {
                                span: *at,
                                op: "match".to_string(),
                                lhs_ty: enum_name.as_str().to_string(),
                                rhs_ty: written
                                    .as_ref()
                                    .map_or_else(String::new, |w| w.as_str().to_string()),
                            });
                        } else if cases.contains(name) {
                            covered.push(name.clone());
                            let carried = self
                                .records
                                .get(&case_record(enum_name, name))
                                .map_or(0, Vec::len);
                            if !binds.is_empty() && binds.len() != carried {
                                self.errors.push(CompileError::ArityMismatch {
                                    span: *at,
                                    name: name.as_str().to_string(),
                                    expected: carried,
                                    found: binds.len(),
                                });
                            }
                        } else {
                            let hint = crate::util::closest_match(
                                name.as_str(),
                                cases.iter().map(Symbol::as_str),
                            )
                            .map(str::to_string);
                            self.errors.push(CompileError::UnknownEnumCase {
                                span: *at,
                                enum_name: enum_name.as_str().to_string(),
                                name: name.as_str().to_string(),
                                hint,
                            });
                        }
                    } else if self.is_judged(held, *at) {
                        self.errors.push(CompileError::TypeMismatch {
                            span: *at,
                            op: "match".to_string(),
                            lhs_ty: ty_name(held),
                            rhs_ty: "a case".to_string(),
                        });
                    }
                }
                Pattern::Literal(e) => {
                    let found = self.check_expr(e);
                    if (enum_name.is_some() || self.is_judged(held, e.span()))
                        && is_concrete(&found)
                        && !(self.assignable_ty(held, &found, e.span()) && enum_name.is_none())
                    {
                        self.errors.push(CompileError::TypeMismatch {
                            span: e.span(),
                            op: "match".to_string(),
                            lhs_ty: ty_name(held),
                            rhs_ty: ty_name(&found),
                        });
                    }
                    literals.push(e);
                }
            }
        }
        if has_else {
            return;
        }
        let known = enum_name.is_some() || *held == Ty::Bool;
        let missing: Vec<String> = if let Some(enum_name) = &enum_name {
            self.enums
                .get(enum_name)
                .map(|cases| {
                    cases
                        .iter()
                        .filter(|c| !covered.contains(c))
                        .map(|c| c.as_str().to_string())
                        .collect()
                })
                .unwrap_or_default()
        } else if *held == Ty::Bool {
            let said = |word: &str| {
                literals
                    .iter()
                    .any(|l| matches!(l, Expr::Ident(n, _) if n.as_str() == word))
            };
            if said("true") && said("false") {
                Vec::new()
            } else {
                vec!["else".to_string()]
            }
        } else if self.is_judged(held, span) {
            vec!["else".to_string()]
        } else {
            Vec::new()
        };
        if missing.is_empty() && known {
            self.exhaustive_matches.push(span);
        } else if !missing.is_empty() {
            self.errors.push(CompileError::NonExhaustive {
                span,
                missing,
                chain: false,
            });
        }
    }

    /// A chain of `when`s over one enum that leaves a case out and has no last
    /// `else { … }` draws nothing for it, and says nothing: a warning, since
    /// `match` is what says so.
    fn check_when_chain(&mut self, member: &Member) {
        let mut links = 0;
        let mut subject: Option<Symbol> = None;
        let mut covered: Vec<Symbol> = Vec::new();
        let mut enum_name: Option<Symbol> = None;
        let mut at = member;
        loop {
            let Member::When {
                binding: None,
                cond,
                els,
                ..
            } = at
            else {
                return;
            };
            let Expr::Binary {
                op: BinOp::Eq,
                lhs,
                rhs,
                ..
            } = cond
            else {
                return;
            };
            let (Expr::Ident(name, _), Expr::Member { base, field, .. }) = (&**lhs, &**rhs) else {
                return;
            };
            let Expr::Ident(e, _) = &**base else {
                return;
            };
            if !self.enums.contains_key(e)
                || subject.as_ref().is_some_and(|s| s != name)
                || enum_name.as_ref().is_some_and(|n| n != e)
            {
                return;
            }
            subject = Some(name.clone());
            enum_name = Some(e.clone());
            covered.push(field.clone());
            links += 1;
            match els.as_deref() {
                None => break,
                Some([next @ Member::When { .. }]) => at = next,
                Some(_) => return,
            }
        }
        let (Some(enum_name), true) = (enum_name, links >= 2) else {
            return;
        };
        let mine = member_span(member);
        if self.errors.iter().any(|e| {
            matches!(e, CompileError::NonExhaustive { chain: true, span, .. }
                if span.start <= mine.start && mine.end <= span.end)
        }) {
            return;
        }
        let missing: Vec<String> = self
            .enums
            .get(&enum_name)
            .map(|cases| {
                cases
                    .iter()
                    .filter(|c| !covered.contains(c))
                    .map(|c| c.as_str().to_string())
                    .collect()
            })
            .unwrap_or_default();
        if !missing.is_empty() {
            self.errors.push(CompileError::NonExhaustive {
                span: member_span(member),
                missing,
                chain: true,
            });
        }
    }

    /// The type of an optional name bound to another name (`let v = n`,
    /// `if let v = n`): it is passed on, not read, so `v` may be nothing too.
    fn optional_passed_on(&self, written: Option<&Type>, init: &Expr) -> Option<Ty> {
        if written.is_some() {
            return None;
        }
        if typed_units(init.span()) {
            if let Some((_, held)) = self.lacking_field(init) {
                return Some(Ty::Optional(Box::new(held)));
            }
        }
        let Expr::Ident(name, _) = init else {
            return None;
        };
        match self.env.get(name) {
            Some(ty @ Ty::Optional(_)) => Some(ty.clone()),
            _ => None,
        }
    }

    /// [`Self::value`] for what is written where a type is wanted: an optional
    /// name written into a `T?`, or into a field a record may lack, is passed
    /// on, not read. With no `wanted`, the whole of `value` is.
    fn value_passed_on(&mut self, value: &Expr, wanted: Option<&Ty>) -> Ty {
        let mut passed_on = Vec::new();
        match wanted {
            Some(wanted) => self.passed_on(value, wanted, &mut passed_on),
            None => passed_on.extend(self.optional_path(value).map(|_| value.span())),
        }
        let mark = self.passed.len();
        self.nothings.extend(&passed_on);
        self.passed.extend(passed_on);
        let ty = self.value(value);
        self.passed.truncate(mark);
        ty
    }

    /// Where `value`, written where `wanted` is, passes an optional name on:
    /// as itself, as a branch of the choice it is, or inside a literal.
    fn passed_on(&self, value: &Expr, wanted: &Ty, out: &mut Vec<Span>) {
        match value {
            Expr::Ternary { then, els, .. } => {
                self.passed_on(then, wanted, out);
                self.passed_on(els, wanted, out);
                return;
            }
            Expr::Match { arms, .. } => {
                for arm in arms {
                    self.passed_on(&arm.body, wanted, out);
                }
                return;
            }
            Expr::Block(stmts, _) => {
                if let Some(last) = stmts.last() {
                    self.passed_on(last, wanted, out);
                }
                return;
            }
            _ => {}
        }
        let wanted = match wanted {
            Ty::Optional(held) => {
                if self.optional_path(value).is_some() || is_none(value) {
                    out.push(value.span());
                }
                held
            }
            other => other,
        };
        match (value, wanted) {
            (Expr::Array(items, _), Ty::List(item)) => {
                for value in items {
                    self.passed_on(value, item, out);
                }
            }
            (Expr::Record { fields, .. }, Ty::Shape(expected)) => {
                for (name, value) in fields {
                    if let Some((_, ty)) = expected.iter().find(|(key, _)| key == name) {
                        self.passed_on(value, ty, out);
                    }
                }
            }
            (Expr::Record { fields, .. }, Ty::Named(record)) => {
                let Some(declared) = self.records.get(record) else {
                    return;
                };
                for (name, value) in fields {
                    let Some((_, ty)) = declared.iter().find(|(field, _)| field == name) else {
                        continue;
                    };
                    let mut ty = plain_ty(ty);
                    if self
                        .optional_fields
                        .contains(&(record.clone(), name.clone()))
                    {
                        ty = Ty::Optional(Box::new(ty));
                    }
                    self.passed_on(value, &ty, out);
                }
            }
            _ => {}
        }
    }

    /// Checks `value`, an argument that may take an optional value: when it
    /// may, a bare optional name passed on is not a read.
    fn check_value_for(&mut self, value: &Expr, takes_optional: bool) -> Ty {
        let passed_on = takes_optional.then(|| self.optional_path(value)).flatten();
        if let Some(path) = &passed_on {
            self.narrowed.push(path.clone());
        }
        let ty = self.check_expr(value);
        if passed_on.is_some() {
            self.narrowed.pop();
        }
        ty
    }

    /// Whether the record `record` declares `field` as one it may lack.
    fn lacks(&self, record: &Symbol, field: &Symbol) -> bool {
        self.optional_fields
            .contains(&(record.clone(), field.clone()))
    }

    /// The path and the record type of `expr` when it is a name that holds a
    /// record, or a field of one that does.
    fn record_path(&self, expr: &Expr) -> Option<(String, Symbol)> {
        match expr {
            Expr::Ident(name, _) => match self.env.get(name)? {
                Ty::Named(record) => Some((name.as_str().to_string(), record.clone())),
                Ty::Optional(held) => match held.as_ref() {
                    Ty::Named(record) => Some((name.as_str().to_string(), record.clone())),
                    _ => None,
                },
                _ => None,
            },
            Expr::Member { base, field, .. } => {
                let (path, record) = self.record_path(base)?;
                let (_, ty) = self
                    .records
                    .get(&record)?
                    .iter()
                    .find(|(f, _)| f == field)?;
                match plain_ty(ty) {
                    Ty::Named(record) => Some((format!("{path}.{}", field.as_str()), record)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The record field `expr` reads that its record may lack, as its path and
    /// the type it holds where it is there.
    fn lacking_field(&self, expr: &Expr) -> Option<(String, Ty)> {
        let Expr::Member { base, field, .. } = expr else {
            return None;
        };
        let (path, record) = self.record_path(base)?;
        if !self.lacks(&record, field) {
            return None;
        }
        let (_, ty) = self
            .records
            .get(&record)?
            .iter()
            .find(|(f, _)| f == field)?;
        Some((format!("{path}.{}", field.as_str()), plain_ty(ty)))
    }

    /// The path (`color`, `s.color`) of `expr` when it names something that
    /// may be none: an optional parameter, an optional field of an injected
    /// context, or from 2027 one of a record.
    fn optional_path(&self, expr: &Expr) -> Option<String> {
        match expr {
            Expr::Ident(name, _) => matches!(self.env.get(name), Some(Ty::Optional(_)))
                .then(|| name.as_str().to_string()),
            Expr::Member { base, field, .. } => {
                if typed_units(expr.span()) {
                    if let Some((path, _)) = self.lacking_field(expr) {
                        return Some(path);
                    }
                }
                let Expr::Ident(b, _) = base.as_ref() else {
                    return None;
                };
                if let Some(Ty::Shape(fields)) = self.env.get(b)
                    && fields
                        .iter()
                        .any(|(key, ty)| key == field && matches!(ty, Ty::Optional(_)))
                    && self.reads_reply(base)
                {
                    return Some(format!("{b}.{field}"));
                }
                let Some(Ty::Named(ctx)) = self.env.get(b) else {
                    return None;
                };
                let optional = self
                    .contexts
                    .get(ctx)?
                    .iter()
                    .any(|(f, _, nullable)| f == field && *nullable);
                optional.then(|| format!("{}.{}", b.as_str(), field.as_str()))
            }
            _ => None,
        }
    }

    /// The paths `cond` makes safe to read when it holds, and when it does not
    /// (RFC-0065 §2): `x != none` and `x == none`, through `&&`, `||` and `!`.
    fn narrowing(&self, cond: &Expr) -> (Vec<String>, Vec<String>) {
        match cond {
            Expr::Binary { op, lhs, rhs, .. } if matches!(op, BinOp::Eq | BinOp::Ne) => {
                let path = self
                    .none_side(lhs, rhs)
                    .and_then(|other| self.optional_path(other));
                match (path, op) {
                    (Some(p), BinOp::Ne) => (vec![p], Vec::new()),
                    (Some(p), _) => (Vec::new(), vec![p]),
                    (None, _) => (Vec::new(), Vec::new()),
                }
            }
            Expr::Binary {
                op: BinOp::And,
                lhs,
                rhs,
                ..
            } => {
                let (mut t, _) = self.narrowing(lhs);
                t.extend(self.narrowing(rhs).0);
                (t, Vec::new())
            }
            Expr::Binary {
                op: BinOp::Or,
                lhs,
                rhs,
                ..
            } => {
                let (_, mut f) = self.narrowing(lhs);
                f.extend(self.narrowing(rhs).1);
                (Vec::new(), f)
            }
            Expr::Unary {
                op: UnOp::Not, rhs, ..
            } => {
                let (t, f) = self.narrowing(rhs);
                (f, t)
            }
            _ => (Vec::new(), Vec::new()),
        }
    }

    /// Runs `check` with `paths` safe to read.
    fn narrowed_in<T>(&mut self, paths: Vec<String>, check: impl FnOnce(&mut Self) -> T) -> T {
        let mark = self.narrowed.len();
        self.narrowed.extend(paths);
        let was = std::mem::replace(&mut self.guarded, true);
        let out = check(self);
        self.guarded = was;
        self.narrowed.truncate(mark);
        out
    }

    /// A read of the optional `path` of type `inner`: `NoneNotHandled` unless
    /// it is safe here.
    fn read_optional(&mut self, path: &str, inner: Ty, span: Span) -> Ty {
        if !self.narrowed.iter().any(|p| p == path) && !self.passed.contains(&span) {
            self.errors.push(CompileError::NoneNotHandled {
                span,
                name: path.to_string(),
                computed: false,
            });
        }
        inner
    }

    fn check_members(&mut self, members: &[Member], top_level: bool) {
        for member in members {
            self.check_member(member, top_level);
        }
    }

    /// Checks a nested member list in its own scope: bindings a block declares
    /// (a `for` variable, a `let` in a `when` branch) end with the block, so
    /// they can neither leak out nor leave a stale type behind for a name the
    /// enclosing view also uses.
    /// A `var` written in the body of a `when`, a `for`, a `match` arm, a
    /// route or a slot's block is no variable: a body's `let`s are worked out
    /// with it, and its `var`s never were, so a read of one found the view's
    /// `var` of that name or nothing. State is a view's: at the top of it, or in a view of its
    /// own for state each item or branch keeps. (A `var` in an element's
    /// braces is told where the element is lowered.)
    fn no_state_in(&mut self, body: &[Member], what: &str) {
        for member in body {
            if let Member::Var { name, span, .. } = member {
                self.errors.push(CompileError::LetInElementBody {
                    span: *span,
                    keyword: "var".to_string(),
                    name: name.as_str().to_string(),
                    element: what.to_string(),
                });
            }
        }
    }

    fn check_scoped(&mut self, members: &[Member], shadow: &[(&Symbol, Ty)]) {
        let mark = self.undo.len();
        for (name, ty) in shadow {
            self.bind((*name).clone(), ty.clone());
        }
        self.check_members(members, false);
        self.leave(mark);
    }

    /// Checks the `key` of a `for` (RFC-0068 §4b) in the scope of the loop
    /// variable, and that its type has equality: two keys are told apart by
    /// comparing them, which a list or a function cannot do.
    fn check_for_key(&mut self, var: &Symbol, item: &Ty, element: &Ty, key: &Expr) {
        let mark = self.undo.len();
        // The item is typed whatever it is (the body only types a record),
        // so `for n in numbers key n` and `for x in lists key x` are checked.
        let bound = if is_concrete(item) {
            item.clone()
        } else {
            element.clone()
        };
        self.bind(var.clone(), bound);
        let ty = self.value(key);
        self.leave(mark);
        if is_concrete(&ty) && !self.has_equality(&ty, 0) {
            self.errors.push(CompileError::ForKeyNotComparable {
                span: key.span(),
                found: ty_name(&ty),
            });
        }
    }

    /// Whether values of `ty` can be compared for equality: a scalar, an enum,
    /// or a record of those. A type the checker does not model is given the
    /// benefit of the doubt.
    fn has_equality(&self, ty: &Ty, depth: u32) -> bool {
        match ty {
            Ty::List(_) | Ty::Fn(..) => false,
            Ty::Map(key, value) => self.has_equality(key, depth) && self.has_equality(value, depth),
            Ty::Set(item) | Ty::Optional(item) => self.has_equality(item, depth),
            Ty::Named(name) => match self.records.get(name) {
                Some(fields) if depth < 8 => fields
                    .iter()
                    .all(|(_, t)| self.type_has_equality(t, depth + 1)),
                _ => true,
            },
            _ => true,
        }
    }

    /// [`has_equality`](Self::has_equality) for a type as written.
    fn type_has_equality(&self, ty: &Type, depth: u32) -> bool {
        match ty {
            Type::Function { .. } => false,
            Type::Optional { inner, .. } => self.type_has_equality(inner, depth),
            Type::Named { name, args, .. } => match name.as_str() {
                "List" => false,
                "Int" | "Color" | "Float" | "Str" | "Bool" => true,
                _ => {
                    args.iter().all(|a| self.type_has_equality(a, depth))
                        && self.has_equality(&Ty::Named(name.clone()), depth)
                }
            },
        }
    }

    /// Checks `expr` with `names` bound to [`Ty::Unknown`] (an event payload,
    /// a callback parameter): they shadow any same-named `var`, so a payload
    /// called `xs` is never mistaken for the list of that name.
    fn check_shadowed(&mut self, expr: &Expr, names: &[&Symbol]) -> Ty {
        let mark = self.undo.len();
        for name in names {
            self.bind((*name).clone(), Ty::Unknown);
        }
        let ty = self.value(expr);
        self.leave(mark);
        ty
    }

    fn check_attrs(&mut self, attrs: &[crate::parser::ast::Attr]) {
        self.check_attrs_of(None, attrs);
    }

    /// Checks `attrs` as written on the element `element`, when it is known.
    /// Returns each attribute's type, [`Ty::Unknown`] for one that is not a
    /// plain `name: value`.
    ///
    /// A property's whole value may be a word only if the property takes
    /// words. For one that takes a number, a colour, a length, an angle or a
    /// list, a bare name has to be a value: `bg: prmary` is a
    /// misspelt name, not a colour called "prmary".
    fn check_attrs_of(
        &mut self,
        element: Option<&crate::parser::ast::ElementNode>,
        attrs: &[crate::parser::ast::Attr],
    ) -> Vec<Ty> {
        let it = Symbol::intern("it");
        let mut tys = Vec::with_capacity(attrs.len());
        for attr in attrs {
            tys.push(match &attr.kind {
                // `.name` on a property names a style class or a word of the
                // element's, which the element judges. A view has no
                // properties but its parameters, whose cases the resolver has
                // written out, and the class it is styled with.
                AttrKind::Prop {
                    value: Expr::ClassRef(..),
                } if attr.name.as_str() == "style"
                    || element.is_none_or(|e| !self.views.contains(&e.name)) =>
                {
                    Ty::Unknown
                }
                // RFC-0073 §2: `drop_accept: [.files, .urls]` is a list of
                // kind keywords, not enum cases, so each `.kind` is read as a
                // word rather than as the short form of an enum case.
                AttrKind::Prop { value } if attr.name.as_str() == "drop_accept" => {
                    self.check_drop_accept(value);
                    Ty::Unknown
                }
                // RFC-0073 §2: `drag_out: { kind: .file, value: path }`, where
                // `kind` is a keyword and `value` an ordinary expression.
                AttrKind::Prop { value } if attr.name.as_str() == "drag_out" => {
                    self.check_drag_out(value);
                    Ty::Unknown
                }
                AttrKind::Prop { value } => {
                    if element.is_some_and(|e| self.views.contains(&e.name)) {
                        // Words stay words (`align_self: center`).
                        let was = std::mem::replace(&mut self.strict, false);
                        let ty = self.check_value_for(value, true);
                        self.strict = was;
                        ty
                    } else if element.is_some_and(|e| takes_only_a_value(e, attr.name.as_str())) {
                        let ty = self.value(value);
                        self.read_as_it_is(value, ty)
                    } else {
                        let ty = self.word(value);
                        if attr.name.as_str() == "offset"
                            && attr.axis.is_none()
                            && matches!(ty, Ty::Int | Ty::Float)
                        {
                            // One number is both axes to a pair, which for
                            // where a list is says nothing anybody means.
                            self.errors.push(CompileError::AttributeTypeMismatch {
                                span: value.span(),
                                expected: "a pair, `(0, y)`, or one axis, `offset.y: y`"
                                    .to_string(),
                            });
                        }
                        self.read_as_it_is(value, ty)
                    }
                }
                AttrKind::Spread { value } => {
                    self.value(value);
                    Ty::Unknown
                }
                AttrKind::Event { payload, action } => {
                    if let Some(name) = payload {
                        // RFC-0063 §2: the value of a pointer or drag handler
                        // is a typed record, one that carries none takes no
                        // name.
                        match event_value(attr.name.as_str()) {
                            EventValue::Record(ty) => {
                                let mark = self.undo.len();
                                self.bind(it.clone(), Ty::Unknown);
                                self.bind(name.clone(), Ty::Named(Symbol::intern(ty)));
                                self.value(action);
                                self.leave(mark);
                                tys.push(Ty::Unknown);
                                continue;
                            }
                            EventValue::None(hint) => {
                                self.errors.push(CompileError::EventHasNoValue {
                                    span: attr.span,
                                    event: attr.name.as_str().to_string(),
                                    hint: hint.map(str::to_string),
                                });
                            }
                            EventValue::Other => {}
                        }
                    }
                    let mut names = vec![&it];
                    names.extend(payload.as_ref());
                    self.check_shadowed(action, &names);
                    Ty::Unknown
                }
            });
        }
        tys
    }

    /// Checks a `drop_accept` list (RFC-0073 §2): each `.kind` item is a
    /// keyword of the drop kinds, and anything else is an ordinary value.
    fn check_drop_accept(&mut self, value: &Expr) {
        const KINDS: &[&str] = &["files", "urls", "text", "image"];
        let Expr::Array(items, _) = value else {
            self.value(value);
            return;
        };
        for item in items {
            match item {
                Expr::ClassRef(kind, span) => {
                    if !KINDS.contains(&kind.as_str()) {
                        let hint = crate::util::closest_match(kind.as_str(), KINDS.iter().copied())
                            .map(|h| format!(" (did you mean `{h}`?)"))
                            .unwrap_or_default();
                        self.errors.push(CompileError::AttributeTypeMismatch {
                            span: *span,
                            expected: format!("one of {KINDS:?}{hint}"),
                        });
                    }
                }
                other => {
                    self.value(other);
                }
            }
        }
    }

    /// Checks a `drag_out` record (RFC-0073 §2): `kind` is a keyword of the
    /// drag kinds, `value` and anything else an ordinary value.
    fn check_drag_out(&mut self, value: &Expr) {
        const KINDS: &[&str] = &["file", "url", "text"];
        let Expr::Record { fields, spread, .. } = value else {
            self.value(value);
            return;
        };
        if let Some(spread) = spread {
            self.value(spread);
        }
        for (name, field) in fields {
            if name.as_str() == "kind" {
                if let Expr::ClassRef(kind, span) = field {
                    if !KINDS.contains(&kind.as_str()) {
                        let hint = crate::util::closest_match(kind.as_str(), KINDS.iter().copied())
                            .map(|h| format!(" (did you mean `{h}`?)"))
                            .unwrap_or_default();
                        self.errors.push(CompileError::AttributeTypeMismatch {
                            span: *span,
                            expected: format!("one of {KINDS:?}{hint}"),
                        });
                    }
                    continue;
                }
            }
            self.value(field);
        }
    }

    /// Checks the arguments of a call to a view of the program against the
    /// parameters it declares: each one must be of the declared type, and a
    /// binding (RFC-0051) must be passed as one, a `var` of the caller's.
    /// `tys` holds the type of every `(...)` argument, then of every attribute.
    /// Notes what each lambda given by name to a callback parameter of the
    /// view `el` calls is given.
    fn expect_callbacks(&mut self, el: &crate::parser::ast::ElementNode) {
        let Some(&params) = self.view_params.get(&el.name) else {
            return;
        };
        let attrs = el.attrs.iter().filter_map(|attr| match &attr.kind {
            AttrKind::Prop { value } => Some((&attr.name, value)),
            _ => None,
        });
        let named = el
            .content
            .iter()
            .filter_map(|arg| Some((arg.name.as_ref()?, &arg.value)));
        for (name, value) in named.chain(attrs) {
            if let Some(ty) = params
                .iter()
                .find(|p| &p.name == name)
                .and_then(|p| p.ty.as_ref())
            {
                self.expect_lambda(value, &plain_ty(ty));
            }
        }
    }

    fn check_view_args(&mut self, el: &crate::parser::ast::ElementNode, tys: &[Ty]) {
        let Some(&params) = self.view_params.get(&el.name) else {
            return;
        };
        let callee = el.name.as_str();
        // Positional arguments fill the value parameters in order: not the
        // child slot, not a callback, not a binding.
        let mut positional = params.iter().filter(|p| {
            p.name.as_str() != crate::interp::eval::RESERVED_CONTENT
                && !matches!(p.ty, Some(Type::Function { .. }))
                && !is_slot_param(p)
                && !p.bind
        });
        let named = |name: &Symbol| params.iter().find(|p| &p.name == name);
        let bindings: Vec<&Param> = params.iter().filter(|p| p.bind).collect();
        let sole = bindings.len() == 1;
        let bind = Symbol::intern("bind");

        // Each argument, with what it fills: `None` for one that is not a
        // match (the interpreter says so), and a flag for a binding written
        // `bind`.
        let mut found = Vec::new();
        let mut args: Vec<(Option<&Symbol>, bool, &Expr, Span, &Ty)> = Vec::new();
        for (arg, ty) in el.content.iter().zip(tys) {
            args.push((
                arg.name.as_ref(),
                arg.bind,
                &arg.value,
                arg.value.span(),
                ty,
            ));
        }
        for (attr, ty) in el.attrs.iter().zip(&tys[el.content.len()..]) {
            if let AttrKind::Prop { value } = &attr.kind {
                args.push((Some(&attr.name), false, value, value.span(), ty));
            }
        }
        for (name, written_bind, value, span, ty) in args {
            let param = match name {
                // `bind: x`, the short form.
                Some(n) if !written_bind && *n == bind => match bindings.len() {
                    0 => continue,
                    1 => {
                        self.check_bind_arg(callee, bindings[0], value, ty, true);
                        continue;
                    }
                    _ => {
                        self.errors.push(CompileError::BindNeedsName {
                            span,
                            callee: callee.to_string(),
                            names: bindings
                                .iter()
                                .map(|p| p.name.as_str().to_string())
                                .collect(),
                        });
                        continue;
                    }
                },
                Some(n) => named(n),
                None => positional.next(),
            };
            let Some(param) = param else { continue };
            match (param.bind, written_bind) {
                (true, true) => self.check_bind_arg(callee, param, value, ty, sole),
                (true, false) => self.errors.push(CompileError::BindArgMismatch {
                    span,
                    callee: callee.to_string(),
                    name: param.name.as_str().to_string(),
                    declared_binding: true,
                    sole,
                    passed: match value {
                        Expr::Ident(n, _) => n.as_str().to_string(),
                        _ => String::new(),
                    },
                }),
                (false, true) => self.errors.push(CompileError::BindArgMismatch {
                    span,
                    callee: callee.to_string(),
                    name: param.name.as_str().to_string(),
                    declared_binding: false,
                    sole,
                    passed: String::new(),
                }),
                (false, false) if is_slot_param(param) => {
                    // `{}` is an empty slot; any other action block is not one.
                    let given = match value {
                        Expr::SlotBlock { .. } | Expr::Ident(..) => true,
                        Expr::Lambda { params, body, .. } => {
                            params.is_empty()
                                && matches!(body.as_ref(), Expr::Block(s, _) if s.is_empty())
                        }
                        _ => false,
                    };
                    // A slot's block is drawn among the caller's names, as a
                    // `when` body is: a `let` in it is one, a `var` is none.
                    if let Expr::SlotBlock { members, .. } = value {
                        self.no_state_in(members, param.name.as_str());
                    }
                    if !given {
                        self.errors.push(CompileError::SlotArgument {
                            span,
                            name: param.name.as_str().to_string(),
                            callee: callee.to_string(),
                            wants_slot: true,
                        });
                    }
                }
                (false, false) if matches!(value, Expr::SlotBlock { .. }) => {
                    self.errors.push(CompileError::SlotArgument {
                        span,
                        name: param.name.as_str().to_string(),
                        callee: callee.to_string(),
                        wants_slot: false,
                    });
                }
                (false, false) => found.push((param, span, ty, value)),
            }
        }
        for (param, span, ty, value) in found {
            // An optional value passed to a parameter that cannot be none.
            if !param.optional && !param.bind {
                if let Some(path) = self.optional_path(value) {
                    if !self.narrowed.contains(&path) {
                        self.errors.push(CompileError::NoneNotHandled {
                            span,
                            name: path,
                            computed: false,
                        });
                    }
                }
            }
            let Some(declared) = param
                .ty
                .as_ref()
                .map(|t| seen_at(plain_ty(t), value.span()))
            else {
                continue;
            };
            if !param.optional {
                self.refuse_none(&declared, value);
            }
            let passed = if param.optional {
                match ty {
                    Ty::Optional(inner) => inner.as_ref(),
                    other => other,
                }
            } else {
                ty
            };
            if typed_units(span) && self.writes_records(&declared, value) {
                self.fit_quietly(&declared, value);
            } else if !self.assignable_ty(&declared, passed, span) {
                self.errors.push(CompileError::ArgumentTypeMismatch {
                    span,
                    callee: callee.to_string(),
                    name: param.name.as_str().to_string(),
                    expected: ty_name(&declared),
                    found: ty_name(ty),
                });
            }
        }
    }

    /// Checks what is passed to one of a view's bindings: a `var` of the
    /// calling view, or one of its own bindings, of the declared type exactly
    /// (a binding is written as well as read, so an `Int` is not a `Float`
    /// here).
    fn check_bind_arg(&mut self, callee: &str, param: &Param, value: &Expr, ty: &Ty, sole: bool) {
        let attr = if sole {
            "bind".to_string()
        } else {
            format!("bind {}", param.name.as_str())
        };
        if let Some((target, kind)) = self.not_a_var(value, true) {
            let ty_text = self.type_to_declare(value);
            self.errors.push(CompileError::BindNotAVar {
                span: value.span(),
                control: callee.to_string(),
                attr,
                target,
                kind,
                view_call: true,
                ty: ty_text,
            });
            return;
        }
        let Some(declared) = param
            .ty
            .as_ref()
            .map(|t| seen_at(plain_ty(t), value.span()))
        else {
            return;
        };
        if is_concrete(&declared) && is_concrete(ty) && !same_ty(&declared, ty) {
            self.errors.push(CompileError::ArgumentTypeMismatch {
                span: value.span(),
                callee: callee.to_string(),
                name: param.name.as_str().to_string(),
                expected: ty_name(&declared),
                found: ty_name(ty),
            });
        }
    }

    /// Reports each `bind name: value` among `args`: written where only a user
    /// view takes one (RFC-0051).
    fn reject_bind_args(&mut self, args: &[crate::parser::ast::Arg]) {
        for arg in args.iter().filter(|a| a.bind) {
            self.errors.push(CompileError::BindOutsideViewCall {
                span: arg.value.span(),
                name: arg
                    .name
                    .as_ref()
                    .map_or(String::new(), |n| n.as_str().to_string()),
            });
        }
    }

    /// Why `value` is not something a `bind:` can write, if it is not: the
    /// name or the source form to put in the message, and the kind. `None` for
    /// a `var`, a binding, the theme's scheme flag, or a name this check cannot
    /// place. An expression the control path cannot judge is let through
    /// unless `strict`, which a view's binding is (RFC-0051).
    fn not_a_var(&self, value: &Expr, strict: bool) -> Option<(String, BindTarget)> {
        match value {
            Expr::Ident(name, _) if matches!(name.as_str(), "true" | "false") => Some((
                format!("`{name}`", name = name.as_str()),
                BindTarget::Literal,
            )),
            Expr::Ident(name, _) => match self.origins.get(name) {
                Some(Origin::Param) => Some((name.as_str().to_string(), BindTarget::Parameter)),
                Some(Origin::Let) => Some((name.as_str().to_string(), BindTarget::Let)),
                Some(Origin::Other) => Some((name.as_str().to_string(), BindTarget::Other)),
                // A `var`, or a name this check cannot place.
                Some(Origin::Var) | None => None,
            },
            Expr::IntLit(..) | Expr::FloatLit(..) | Expr::StrLit(..) | Expr::Array(..) => {
                Some(("a literal".to_string(), BindTarget::Literal))
            }
            // `theme.dark` is the scheme flag, which is writable, and the others
            // are the colours put over each scheme's.
            Expr::Member { field, .. }
                if matches!(field.as_str(), "dark" | "lightColors" | "darkColors") =>
            {
                None
            }
            Expr::Member { base, field, .. } if strict => {
                let target = match base.as_ref() {
                    Expr::Ident(b, _) => format!("`{}.{}`", b.as_str(), field.as_str()),
                    _ => "an expression".to_string(),
                };
                Some((target, BindTarget::Expression))
            }
            _ if strict => Some(("an expression".to_string(), BindTarget::Expression)),
            // A control writes the field of a record a `var` holds, or a
            // store's, and has nowhere to write one of any other value.
            Expr::Member { .. } => {
                let mut path = Vec::new();
                let mut root = value;
                while let Expr::Member { base, field, .. } = root {
                    path.push(field.as_str());
                    root = base;
                }
                let Expr::Ident(name, _) = root else {
                    return None;
                };
                let written = matches!(self.origins.get(name), Some(Origin::Var) | None)
                    || matches!(self.env.get(name), Some(Ty::Named(n)) if self.contexts.contains_key(n));
                path.push(name.as_str());
                path.reverse();
                (!written).then(|| (format!("`{}`", path.join(".")), BindTarget::Expression))
            }
            _ => None,
        }
    }

    /// A control's `bind:` writes the `var` it names. Anything else it could
    /// name, a parameter, a `let`, a literal, is never written, and the
    /// control would draw its default and change nothing, with no word said.
    fn check_binds(&mut self, el: &crate::parser::ast::ElementNode) {
        let spellings = bind_attrs(el.name.as_str());
        if spellings.is_empty() || el.controlled(EDITIONS.with(|e| e.borrow().at(el.span))) {
            return;
        }
        for attr in &el.attrs {
            let AttrKind::Prop { value } = &attr.kind else {
                continue;
            };
            if !spellings.contains(&attr.name.as_str()) {
                continue;
            }
            let Some((target, kind)) = self.not_a_var(value, false) else {
                continue;
            };
            let ty = self.type_to_declare(value);
            self.errors.push(CompileError::BindNotAVar {
                span: value.span(),
                control: el.name.as_str().to_string(),
                attr: attr.name.as_str().to_string(),
                target,
                kind,
                view_call: false,
                ty,
            });
        }
    }

    /// The type of a name in scope, written as a declaration would, or an empty
    /// string when it is not known.
    fn type_to_declare(&self, value: &Expr) -> String {
        match value {
            Expr::Ident(name, _) => match self.env.get(name) {
                Some(ty) if is_concrete(ty) => ty_name(ty),
                _ => String::new(),
            },
            _ => String::new(),
        }
    }

    fn check_member(&mut self, member: &Member, top_level: bool) {
        match member {
            Member::Var {
                name,
                ty,
                init,
                span,
            }
            | Member::Let {
                name,
                ty,
                init,
                span,
            } => {
                let inferred = self
                    .optional_passed_on(ty.as_ref(), init)
                    .unwrap_or_else(|| self.infer_binding(ty.as_ref(), init, *span));
                let origin = if matches!(member, Member::Var { .. }) {
                    Origin::Var
                } else {
                    Origin::Let
                };
                self.bind_from(name.clone(), inferred.clone(), origin);
                if let (Origin::Let, Expr::Array(items, _)) = (origin, init) {
                    self.list_lens.insert(name.clone(), items.len());
                }
                self.note_signature(name, init, origin == Origin::Let);
                if top_level {
                    self.bindings.push((name.clone(), inferred));
                }
            }
            Member::Fn {
                name,
                type_params,
                params,
                ret,
                body,
                ..
            } => {
                // The parameters are in scope for the body alone.
                let mark = self.undo.len();
                let outer =
                    std::mem::replace(&mut self.type_vars, type_params.iter().cloned().collect());
                for param in params {
                    self.check_fn_default(param);
                    self.check_param(param, "function parameter");
                }
                if ret.is_none() {
                    self.errors.push(CompileError::MissingAnnotation {
                        span: member_span(member),
                        what: "function return".to_string(),
                    });
                }
                let found = match self.block_result(body, true) {
                    Some(ty) => ty,
                    None => self.value(body),
                };
                if let Some(Some(ret)) = self.fns.get(name).cloned() {
                    self.check_result(&ret, &found, body);
                }
                self.type_vars = outer;
                self.leave(mark);
            }
            Member::Inject { ty, name, span } => {
                let resolved = self.resolve_type(ty);
                // A name that is no context but is a typo of one is a misspelt
                // one. (A capability, a controller or `Theme` is resolved when
                // the view runs, so a name only somewhat like a context may well
                // be a controller.)
                if let Type::Named { name: ctx, .. } = ty {
                    if !self.contexts.contains_key(ctx)
                        && ctx.as_str() != "Theme"
                        && self.interface(ctx).is_none()
                    {
                        let hint = crate::util::typo_of(
                            ctx.as_str(),
                            self.contexts.keys().map(Symbol::as_str),
                        )
                        .map(str::to_string);
                        if hint.is_some() {
                            self.errors.push(CompileError::UnknownContext {
                                span: *span,
                                name: ctx.as_str().to_string(),
                                hint,
                            });
                        }
                    }
                }
                self.bind(name.clone(), resolved);
            }
            Member::Provide { ty, fields, span } => {
                self.check_provide(ty, fields, *span, top_level);
            }
            Member::Element(el) => {
                // What a view is called with is a value. An intrinsic's named
                // argument may be one of its own words.
                let is_view = self.views.contains(&el.name);
                // A `{ … }` argument that reads as actions and as elements is
                // settled by what the callee's parameter is (RFC-0062 §2).
                let settled = if is_view {
                    let params = self.view_params.get(&el.name).copied().unwrap_or(&[]);
                    el.with_blocks_settled(
                        |name| params.iter().any(|p| &p.name == name && is_slot_param(p)),
                        |name| {
                            params.iter().any(|p| {
                                &p.name == name && matches!(p.ty, Some(Type::Function { .. }))
                            })
                        },
                    )
                } else {
                    None
                };
                let el = settled.as_ref().unwrap_or(el);
                if is_view {
                    self.expect_callbacks(el);
                }
                let mut tys = Vec::with_capacity(el.content.len() + el.attrs.len());
                for arg in &el.content {
                    let takes_a_value = arg.name.as_ref().is_some_and(|name| {
                        crate::interp::intrinsics::shape_argument_type(
                            el.name.as_str(),
                            name.as_str(),
                        )
                        .is_some_and(only_values)
                    });
                    // A named argument of an element may be one of its
                    // words, written with a dot or without.
                    let ty = if !is_view
                        && arg.name.is_some()
                        && matches!(arg.value, Expr::ClassRef(..))
                    {
                        Ty::Unknown
                    } else if is_view || arg.name.is_none() || takes_a_value {
                        // A view may take an optional value as it is; whether
                        // this one does is `check_view_args`'s to say.
                        self.check_value_for(&arg.value, is_view)
                    } else {
                        self.word(&arg.value)
                    };
                    tys.push(if is_view {
                        ty
                    } else {
                        self.read_as_it_is(&arg.value, ty)
                    });
                }
                tys.extend(self.check_attrs_of(Some(el), &el.attrs));
                if !is_view && el.name.as_str() == crate::menus::MENU_ITEM {
                    for attr in &el.attrs {
                        if attr.name.as_str() == "shortcut"
                            && let AttrKind::Prop {
                                value: Expr::StrLit(parts, span),
                            } = &attr.kind
                            && parts.iter().all(|p| matches!(p, StrPart::Text(_)))
                        {
                            let chord: String = parts
                                .iter()
                                .filter_map(|p| match p {
                                    StrPart::Text(s) => Some(s.as_str()),
                                    StrPart::Interp(..) => None,
                                })
                                .collect();
                            self.check_chord_literal(&chord, *span);
                        }
                    }
                }
                if is_view {
                    self.check_view_args(el, &tys);
                    // The block after a view's call is its `content` slot.
                    self.no_state_in(&el.children, el.name.as_str());
                } else {
                    self.reject_bind_args(&el.content);
                    self.reject_slot_blocks(el);
                    self.check_binds(el);
                }
                if let Some(action) = &el.action {
                    self.check_shadowed(action, &[&Symbol::intern("it")]);
                }
                // Nested members in children keep the same View scope.
                self.check_scoped(&el.children, &[]);
            }
            // RFC-0026: a `route`/`tab` body is an ordinary member list in the
            // same View scope, like a `for` body or a `when` branch.
            Member::Route { params, body, .. } => {
                let shadow: Vec<(&Symbol, Ty)> = params.iter().map(|p| (p, Ty::Unknown)).collect();
                self.no_state_in(body, "route");
                self.check_scoped(body, &shadow);
            }
            Member::For {
                var,
                index,
                iter,
                key,
                body,
                ..
            } => {
                // A list of records gives its loop variable the record's type,
                // so a misspelt field inside the loop is told.
                let iterated = self.value(iter);
                let iterated = self.read_as_it_is(iter, iterated);
                if self.is_not_a_list_at(&iterated, iter.span()) {
                    self.errors.push(CompileError::TypeMismatch {
                        span: iter.span(),
                        op: "for".to_string(),
                        lhs_ty: ty_name(&iterated),
                        rhs_ty: ty_name(&iterated),
                    });
                }
                // `for sku, qty in stock`: a map gives each key and its value.
                if matches!(iterated, Ty::Map(..)) {
                    self.map_loops.push(member_span(member));
                }
                let (item, key_ty) = match iterated {
                    Ty::List(inner) | Ty::Set(inner) => (*inner, Ty::Int),
                    Ty::Map(key, value) => (*value, *key),
                    _ => (Ty::Unknown, Ty::Int),
                };
                let element = match &item {
                    Ty::Named(n) if self.records.contains_key(n) || n.as_str() == "Screen" => {
                        item.clone()
                    }
                    Ty::Shape(_) => item.clone(),
                    _ => Ty::Unknown,
                };
                if let Some(key) = key {
                    self.check_for_key(var, &item, &element, key);
                }
                let mut shadow = vec![(var, element)];
                shadow.extend(index.as_ref().map(|i| (i, key_ty)));
                self.no_state_in(body, "for");
                self.check_scoped(body, &shadow);
            }
            Member::When {
                binding: Some((name, _)),
                cond,
                then,
                els,
                ..
            } => {
                let was_optional_name = matches!(
                    cond,
                    Expr::Ident(n, _)
                        if self.optional.contains(n)
                            && matches!(self.origins.get(n), Some(Origin::Param | Origin::Var))
                );
                let opt_path = self.optional_path(cond);
                let lacking = self.lacking_field(cond);
                let found = self.value_passed_on(cond, None);
                let inner = match &found {
                    Ty::Optional(inner) => (**inner).clone(),
                    _ if opt_path.is_some() || lacking.is_some() || was_optional_name => {
                        found.clone()
                    }
                    _ => {
                        if is_concrete(&found) {
                            let subject = match cond {
                                Expr::Ident(n, _) => n.as_str().to_string(),
                                _ => "this value".to_string(),
                            };
                            self.errors.push(CompileError::NoneNeedsOptional {
                                span: cond.span(),
                                name: subject,
                            });
                        }
                        found.clone()
                    }
                };
                self.no_state_in(then, "when");
                if let Some(els) = els {
                    self.no_state_in(els, "when");
                }
                let when_true: Vec<String> = opt_path.into_iter().collect();
                self.narrowed_in(when_true, |s| s.check_scoped(then, &[(name, inner)]));
                if let Some(els) = els {
                    self.narrowed_in(Vec::new(), |s| s.check_scoped(els, &[]));
                }
            }
            Member::When {
                binding: None,
                cond,
                then,
                els,
                ..
            } => {
                // The head of a chain is told first, and the links inside it are
                // then part of what was told.
                self.check_when_chain(member);
                let found = self.value(cond);
                let found = self.read_as_it_is(cond, found);
                self.must_be_bool(&found, cond.span());
                let (when_true, when_false) = self.narrowing(cond);
                self.no_state_in(then, "when");
                if let Some(els) = els {
                    self.no_state_in(els, "when");
                }
                self.narrowed_in(when_true, |s| s.check_scoped(then, &[]));
                if let Some(els) = els {
                    self.narrowed_in(when_false, |s| s.check_scoped(els, &[]));
                }
            }
            Member::Match {
                scrutinee,
                arms,
                span,
            } => {
                let held = self.value(scrutinee);
                let patterns: Vec<&Pattern> = arms.iter().map(|a| &a.pattern).collect();
                let held = if patterns.iter().any(|p| matches!(p, Pattern::Else(_))) {
                    held
                } else {
                    self.read_as_it_is(scrutinee, held)
                };
                self.check_patterns(&held, &patterns, *span);
                for arm in arms {
                    let binds = self.pattern_binds(&held, &arm.pattern);
                    let shadow: Vec<(&Symbol, Ty)> =
                        binds.iter().map(|(n, t)| (n, t.clone())).collect();
                    self.no_state_in(&arm.body, "match");
                    self.check_scoped(&arm.body, &shadow);
                }
            }
            // A lifecycle effect's body is an action, checked like any other
            // action expression; `on open(item)` binds the item it delivers,
            // `on notification_click(id)` the id as text.
            Member::Lifecycle {
                kind,
                action,
                binding,
                ..
            } => {
                if let Some(binding) = binding {
                    let delivered = match kind {
                        LifecycleKind::NotificationClick => Ty::Str,
                        _ => Ty::Shape(vec![
                            (Symbol::intern("url"), Ty::Optional(Box::new(Ty::Str))),
                            (Symbol::intern("path"), Ty::Optional(Box::new(Ty::Str))),
                        ]),
                    };
                    let mark = self.undo.len();
                    self.bind(binding.clone(), delivered);
                    self.value(action);
                    self.leave(mark);
                } else {
                    self.value(action);
                }
            }
            Member::Timer { dur, action, .. } => {
                self.check_expr(dur);
                self.value(action);
            }
            // RFC-0071 §2: the chord is checked here, the attributes are its
            // own small set, and the action is an action like any other.
            Member::Shortcut {
                chord,
                chord_span,
                attrs,
                action,
                ..
            } => {
                for attr in attrs {
                    match &attr.kind {
                        AttrKind::Prop { value }
                            if matches!(attr.name.as_str(), "enabled" | "repeat") =>
                        {
                            let found = self.value(value);
                            let found = self.read_as_it_is(value, found);
                            self.must_be_bool(&found, value.span());
                        }
                        // The chord a person chose instead (RFC-0087 §7).
                        AttrKind::Prop { value } if attr.name.as_str() == "keys" => {
                            let found = self.value(value);
                            let found = self.read_as_it_is(value, found);
                            self.must_fit(&Ty::Str, &found, value.span());
                        }
                        AttrKind::Prop { .. } | AttrKind::Spread { .. } => {
                            let hint = crate::util::closest_match(
                                attr.name.as_str(),
                                ["enabled", "keys", "repeat"],
                            )
                            .map(str::to_string);
                            self.errors.push(CompileError::UnknownAttribute {
                                span: attr.span,
                                name: attr.name.as_str().to_string(),
                                hint,
                            });
                        }
                        AttrKind::Event { .. } => {
                            self.errors.push(CompileError::WrongAttributeSeparator {
                                span: attr.span,
                                name: attr.name.as_str().to_string(),
                                expected_property: true,
                                written: "=>".to_string(),
                            });
                        }
                    }
                }
                self.value(action);
                self.check_chord_literal(chord, *chord_span);
            }
            Member::Change {
                watched, action, ..
            } => {
                for value in watched {
                    self.check_expr(value);
                }
                self.check_expr(action);
            }
            // The measured rect arrives as `it`.
            Member::Measure { action, .. } => {
                let mark = self.undo.len();
                // Its sides are known by name. What they are is not said, since
                // one kept in an `Int` always could be.
                let rect = ["w", "h", "x", "y"].map(|side| (Symbol::intern(side), Ty::Unknown));
                self.bind(Symbol::intern("it"), Ty::Shape(rect.into()));
                self.value(action);
                self.leave(mark);
            }
            // The system pressure level arrives as `MemoryPressure`.
            Member::MemoryPressure { param, action, .. } => {
                let mark = self.undo.len();
                self.bind(param.clone(), Ty::Named(Symbol::intern("MemoryPressure")));
                self.value(action);
                self.leave(mark);
            }
            Member::Expr(expr) => {
                self.value(expr);
            }
            Member::Style { .. } => {}
        }
    }

    /// Checks a shortcut chord string literal from a `shortcut` member or a
    /// `MenuItem` `shortcut` attribute (RFC-0071 §1–§3).
    fn check_chord_literal(&mut self, chord: &str, chord_span: Span) {
        match byard_core::KeyChord::parse(chord) {
            Ok(parsed) => {
                if let Some(owner) = reserved_shortcut(&parsed) {
                    self.errors.push(CompileError::ReservedShortcut {
                        span: chord_span,
                        chord: chord.to_string(),
                        owner: owner.to_string(),
                    });
                }
                if let Some(what) = Keymap::here().editing_key(&parsed.key, parsed.mods)
                    && !(parsed.mods == byard_core::KeyModifiers::default()
                        && matches!(parsed.key.as_str(), "ArrowUp" | "ArrowDown"))
                {
                    self.errors
                        .push(CompileError::ShortcutShadowedByTextEditing {
                            span: chord_span,
                            chord: chord.to_string(),
                            what: what.to_string(),
                        });
                }
            }
            Err(_) => {
                self.errors.push(CompileError::UnknownShortcutKey {
                    span: chord_span,
                    chord: chord.to_string(),
                    word: crate::util::unknown_chord_part(chord),
                    hint: crate::util::chord_hint(chord),
                });
            }
        }
    }

    /// Infers a `var`/`let` type from its annotation (if any) or initializer,
    /// checking the initializer expression for RFC-0027 operator/collection
    /// diagnostics along the way.
    fn infer_binding(&mut self, annot: Option<&Type>, init: &Expr, span: Span) -> Ty {
        if let Some(ty) = annot {
            // Still walk the initializer for operator/collection diagnostics,
            // but the annotation, not inference, decides the binding type, so
            // an empty/heterogeneous array never trips `CannotInfer` here.
            let expected = self.resolve_written(ty);
            self.expect_lambda(init, &expected);
            match (init, &expected) {
                // A list is judged item by item, so the one that does not fit
                // is the one the error points at.
                (Expr::Array(elems, _), Ty::List(item)) => {
                    for elem in elems {
                        let found = self.value_passed_on(elem, Some(item));
                        self.must_fit_expr(item, elem, &found, elem.span());
                    }
                }
                // A map is judged pair by pair, as a list is item by item.
                (Expr::MapLit(pairs, _), Ty::Map(key, value)) => {
                    for (k, v) in pairs {
                        let found = self.value(k);
                        self.must_fit(key, &found, k.span());
                        let found = self.value_passed_on(v, Some(value));
                        self.must_fit_expr(value, v, &found, v.span());
                    }
                }
                _ => {
                    let found = self.value_passed_on(init, Some(&expected));
                    self.must_fit_expr(&expected, init, &found, init.span());
                }
            }
            return expected;
        }
        match init {
            Expr::Array(elems, _) => self.infer_array(elems, span),
            Expr::MapLit(pairs, _) if pairs.is_empty() => {
                self.errors.push(CompileError::CannotInfer { span });
                Ty::Unknown
            }
            other => self.value(other),
        }
    }

    /// A `let` that is a lambda is a named action, and is called by what its
    /// parameters say; any other binding of the name is not.
    fn note_signature(&mut self, name: &Symbol, init: &Expr, is_let: bool) {
        match init {
            Expr::Lambda { params, types, .. } if is_let => {
                self.local_sigs
                    .insert(name.clone(), lambda_sig(params, types));
            }
            _ => {
                self.local_sigs.remove(name);
            }
        }
    }

    /// The condition of `when`, `if` and `? :` is a `Bool`.
    /// What `value`, found to be `found`, is where it is read as it stands:
    /// shown, tested, gone over, or asked for a field. From 2027 a `T?` that
    /// no name holds, what a call or a lookup gave, is `NoneNotHandled` there
    /// as a name is. Before, it read as nothing.
    fn read_as_it_is(&mut self, value: &Expr, found: Ty) -> Ty {
        let Ty::Optional(held) = found else {
            return found;
        };
        if !typed_units(value.span()) {
            return Ty::Optional(held);
        }
        // A choice with a `none` written in it is nothing on purpose.
        let mut nones = Vec::new();
        nones_given(value, &mut nones);
        if nones.is_empty() {
            let told = CompileError::NoneNotHandled {
                span: value.span(),
                name: described(value),
                computed: true,
            };
            if !self.errors.contains(&told) {
                self.errors.push(told);
            }
        }
        *held
    }

    fn must_be_bool(&mut self, found: &Ty, span: Span) {
        if self.is_not_a_bool_at(found, span) {
            self.errors.push(CompileError::TypeMismatch {
                span,
                op: "cond".to_string(),
                lhs_ty: ty_name(found),
                rhs_ty: ty_name(found),
            });
        }
    }

    /// Reports a value `found` where the type `expected` was written for it:
    /// the first value of a `var` or `let`, one assigned to a `var`.
    fn must_fit(&mut self, expected: &Ty, found: &Ty, span: Span) {
        let expected = &seen_at(expected.clone(), span);
        // A `T?` holds a `T` or nothing. Before 2027 what was written into one
        // was not looked at.
        let (wanted, given) = match (expected, found) {
            (Ty::Optional(wanted), Ty::Optional(given)) if typed_units(span) => {
                (wanted.as_ref(), given.as_ref())
            }
            (Ty::Optional(wanted), given) if typed_units(span) => (wanted.as_ref(), given),
            other => other,
        };
        if !self.fits_at(wanted, given, span) {
            self.errors.push(CompileError::TypeMismatch {
                span,
                op: "=".to_string(),
                lhs_ty: ty_name(expected),
                rhs_ty: ty_name(found),
            });
        }
    }

    /// What an assignment writes is a `var`, a binding, or a field or an item
    /// of one. A `let`, a parameter, a loop variable, a lambda's parameter or
    /// a literal is [`CompileError::NotAssignable`].
    /// Whether `expr` writes a field of a name the checker knows is a `var`, a
    /// parameter or a `let`, which is what `field_write` can rebuild. (A
    /// loop variable or an `inject`, `theme.dark = …`, is left as it was.)
    fn writes_a_field(&self, expr: &Expr) -> bool {
        let (Expr::Assign { target, .. } | Expr::Postfix { target, .. }) = expr else {
            return false;
        };
        let mut at: &Expr = target;
        while let Expr::Member { base, .. } | Expr::Index { base, .. } = at {
            at = base;
        }
        matches!(
            at,
            Expr::Ident(name, _) if matches!(
                self.origins.get(name),
                Some(Origin::Var | Origin::Param | Origin::Let)
            )
        ) && matches!(
            **match expr {
                Expr::Assign { target, .. } | Expr::Postfix { target, .. } => target,
                _ => return false,
            },
            Expr::Member { .. } | Expr::Index { .. }
        )
    }

    fn check_write_target(&mut self, target: &Expr) {
        let refused = match target {
            Expr::Ident(name, _) => !matches!(self.origins.get(name), Some(Origin::Var) | None),
            Expr::Member { .. } | Expr::Index { .. } => false,
            _ => true,
        };
        if refused {
            self.errors.push(CompileError::NotAssignable {
                span: target.span(),
            });
        }
    }

    /// The type of the `var` (or binding) an assignment writes, when the
    /// target is a name the checker knows the type of.
    fn written_ty(&self, target: &Expr) -> Option<Ty> {
        let at = target.span();
        let keeps = |ty: &Ty| match ty {
            // Before 2027 only a record written into a `T?` is looked at.
            Ty::Optional(held) => {
                self.is_record(held) || (self.is_judged(held, at) && typed_units(at))
            }
            ty => self.is_judged(ty, at) || matches!(ty, Ty::Shape(_)) || self.is_record(ty),
        };
        // A field of a store holds what it was declared to.
        if let Expr::Member { base, field, .. } = target {
            let Expr::Ident(handle, _) = &**base else {
                return None;
            };
            let Some(Ty::Named(store)) = self.env.get(handle) else {
                return None;
            };
            // What a program puts over its theme's colours (RFC-0086).
            if store.as_str() == "Theme" && matches!(field.as_str(), "lightColors" | "darkColors") {
                return Some(Ty::Map(Box::new(Ty::Str), Box::new(Ty::Unknown)));
            }
            if !self.stores.contains(store) {
                return None;
            }
            let (_, ty) = self.records.get(store)?.iter().find(|(f, _)| f == field)?;
            let mut resolved = plain_ty(ty);
            let nullable = self.lacks(store, field)
                || self
                    .contexts
                    .get(store)
                    .is_some_and(|c| c.iter().any(|(f, _, n)| f == field && *n));
            if nullable {
                resolved = Ty::Optional(Box::new(resolved));
            }
            return Some(resolved).filter(keeps);
        }
        let Expr::Ident(name, _) = target else {
            return None;
        };
        matches!(self.origins.get(name), Some(Origin::Var | Origin::Param))
            .then(|| self.env.get(name).cloned())
            .flatten()
            .filter(keeps)
    }

    /// Whether `ty` is a record the program declares.
    fn is_record(&self, ty: &Ty) -> bool {
        matches!(ty, Ty::Named(name) if self.records.contains_key(name))
    }

    /// `x = e`, `x += e`, `x -= e` against the type of `x`: what is written
    /// has to be a value `x` can hold. `+=` and `-=` are for numbers, and a
    /// `Float` is not kept in an `Int`.
    fn check_assignment(&mut self, var: &Ty, op: AssignOp, value: &Expr, found: &Ty, span: Span) {
        if !is_concrete(found) {
            return;
        }
        match op {
            AssignOp::Assign => match (var, found) {
                // A record literal keeps the fields it began with.
                (Ty::Shape(a), Ty::Shape(b)) => {
                    let names = |fields: &[(Symbol, Ty)]| {
                        fields.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>()
                    };
                    // The same fields, each holding what it began with.
                    let kinds_differ = a.len() == b.len()
                        && a.iter()
                            .zip(b.iter())
                            .any(|((_, held), (_, written))| !self.fits_at(held, written, span));
                    if names(a) != names(b) || kinds_differ {
                        self.errors.push(CompileError::TypeMismatch {
                            span,
                            op: "=".to_string(),
                            lhs_ty: ty_name(var),
                            rhs_ty: ty_name(found),
                        });
                    }
                }
                _ => self.must_fit_expr(var, value, found, span),
            },
            AssignOp::Add | AssignOp::Sub => {
                let number = |t: &Ty| matches!(t, Ty::Int | Ty::Float);
                if !(number(var) && number(found)) || (*var == Ty::Int && *found == Ty::Float) {
                    self.errors.push(CompileError::TypeMismatch {
                        span,
                        op: if op == AssignOp::Add { "+=" } else { "-=" }.to_string(),
                        lhs_ty: ty_name(var),
                        rhs_ty: ty_name(found),
                    });
                }
            }
        }
    }

    /// Type-checks an expression for RFC-0027 diagnostics (`TypeMismatch`,
    /// `PredicateNotBool`, `EffectInPureLambda`, `UnknownMethod`), recursing
    /// into subexpressions, and returns its best-effort inferred [`Ty`].
    /// Operands of type [`Ty::Unknown`] never trigger a diagnostic (the Dev
    /// interpreter is dynamically evaluated, and user data never panics at runtime).
    fn check_expr(&mut self, expr: &Expr) -> Ty {
        let ty = self.check_expr_here(expr);
        seen_at(ty, expr.span())
    }

    /// [`check_expr`](Self::check_expr), the type as whatever declares it
    /// calls it.
    fn check_expr_here(&mut self, expr: &Expr) -> Ty {
        match expr {
            Expr::IntLit(..) => Ty::Int,
            Expr::FloatLit(..) => Ty::Float,
            Expr::StrLit(parts, _) => {
                for part in parts {
                    if let StrPart::Interp(e, _) = part {
                        let found = self.value(e);
                        let found = match self.read_as_it_is(e, found) {
                            Ty::Optional(inner) => *inner,
                            found => found,
                        };
                        let shown = match found {
                            Ty::Color => Some(Shown::Color),
                            Ty::Duration => Some(Shown::Duration),
                            Ty::Angle => Some(Shown::Angle),
                            _ => None,
                        };
                        if let Some(shown) = shown {
                            self.shown.push((e.span(), shown));
                        }
                    }
                }
                Ty::Str
            }
            Expr::Ident(sym, span) => {
                if sym.as_str() == "true" || sym.as_str() == "false" {
                    Ty::Bool
                } else {
                    // `none` is the word for a value that is not there; whether
                    // it may be written is the parameter's to say.
                    let bare_none = is_none(expr) && !self.env.contains_key(sym);
                    if self.strict && !bare_none && !self.knows(sym) {
                        self.unknown_name(sym, *span);
                    }
                    let ty = self
                        .env
                        .get(sym)
                        .or_else(|| self.consts.get(sym))
                        .cloned()
                        .unwrap_or_else(|| {
                            // RFC-0067: the window's size, unless the program
                            // names something `window`.
                            if sym.as_str() == "window" && !self.knows_own(sym) {
                                Ty::Named(Symbol::intern("Window"))
                            } else if sym.as_str() == "screens" && !self.knows_own(sym) {
                                // RFC-0068 §4: the connected screens.
                                Ty::List(Box::new(Ty::Named(Symbol::intern("Screen"))))
                            } else {
                                Ty::Unknown
                            }
                        });
                    match ty {
                        Ty::Optional(inner) => self.read_optional(sym.as_str(), *inner, *span),
                        ty => ty,
                    }
                }
            }
            // A nested array only *checks* its elements, the homogeneity
            // `CannotInfer` fires only for an unannotated top-level binding
            // (handled in `infer_binding`), never deep inside an expression.
            Expr::Array(elems, _) => {
                let mut elem_ty: Option<Ty> = None;
                for e in elems {
                    let t = self.check_expr(e);
                    if elem_ty.is_none() && is_concrete(&t) {
                        elem_ty = Some(t);
                    }
                }
                Ty::List(Box::new(elem_ty.unwrap_or(Ty::Unknown)))
            }
            Expr::Unary { op, rhs, span } => {
                let t = self.value(rhs);
                let t = if *op == UnOp::Not {
                    self.read_as_it_is(rhs, t)
                } else {
                    t
                };
                match op {
                    UnOp::Not => {
                        if is_concrete(&t) && t != Ty::Bool {
                            self.errors.push(CompileError::TypeMismatch {
                                span: *span,
                                op: "!".to_string(),
                                lhs_ty: ty_name(&t),
                                rhs_ty: ty_name(&t),
                            });
                        }
                        Ty::Bool
                    }
                    UnOp::Neg => t,
                }
            }
            Expr::Binary {
                op, lhs, rhs, span, ..
            } if matches!(op, BinOp::Eq | BinOp::Ne) && self.none_side(lhs, rhs).is_some() => {
                // `x == none` / `x != none` (RFC-0062): only what can be
                // absent has something to say.
                let other = self.none_side(lhs, rhs).unwrap_or(lhs);
                let word = if is_none(lhs) { lhs } else { rhs };
                self.nothings.push(word.span());
                match other {
                    Expr::Ident(name, _) if self.optional.contains(name) => {}
                    _ if self.optional_path(other).is_some() => {}
                    _ if self.lacking_field(other).is_some() => {}
                    Expr::Ident(name, _) => self.errors.push(CompileError::NoneNeedsOptional {
                        span: *span,
                        name: name.as_str().to_string(),
                    }),
                    // What a `fn` of a `T?` returns, or a list may not have.
                    _ if matches!(self.value(other), Ty::Optional(_)) => {}
                    _ => self.errors.push(CompileError::NoneNeedsOptional {
                        span: *span,
                        name: "this value".to_string(),
                    }),
                }
                Ty::Bool
            }
            Expr::Binary {
                op, lhs, rhs, span, ..
            } => {
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    self.error_kind(lhs, rhs);
                    self.error_kind(rhs, lhs);
                }
                let zero = matches!(**rhs, Expr::IntLit(0, _))
                    || matches!(**rhs, Expr::FloatLit(f, _) if f == 0.0);
                if zero && matches!(op, BinOp::Div | BinOp::Rem) {
                    self.errors.push(CompileError::DivisionByZero {
                        span: *span,
                        op: if *op == BinOp::Div { "/" } else { "%" }.to_string(),
                    });
                }
                // `x ?? d` is the way to read an optional `x`; the right of
                // `x != none && …` and of `x == none || …` may read it.
                let (l, r) = match op {
                    BinOp::Otherwise => {
                        let safe: Vec<String> = self.optional_path(lhs).into_iter().collect();
                        // What is written to the left of a default may not be
                        // there: that is what the default is for, so a field a
                        // record literal lacks is not told here.
                        let was = std::mem::replace(&mut self.lenient_fields, true);
                        let l = self.narrowed_in(safe, |s| s.value(lhs));
                        self.lenient_fields = was;
                        (l, self.narrowed_in(Vec::new(), |s| s.value(rhs)))
                    }
                    BinOp::And | BinOp::Or => {
                        let (when_true, when_false) = self.narrowing(lhs);
                        let safe = if *op == BinOp::And {
                            when_true
                        } else {
                            when_false
                        };
                        let l = self.value(lhs);
                        (l, self.narrowed_in(safe, |s| s.value(rhs)))
                    }
                    // `window.width >= md` (RFC-0067): a name beside the
                    // window's size is a breakpoint, whose being declared is
                    // the project's to say, so it is a number here.
                    BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne
                        if self.window_breakpoint(lhs, rhs) =>
                    {
                        let side = |s: &mut Self, e: &Expr| {
                            if s.is_window_extent(e) {
                                s.value(e)
                            } else {
                                Ty::Float
                            }
                        };
                        (side(self, lhs), side(self, rhs))
                    }
                    _ => (self.value(lhs), self.value(rhs)),
                };
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    self.check_shorthand(&l, rhs);
                    self.check_shorthand(&r, lhs);
                }
                // `a || b ? x : y` is `a || (b ? x : y)`: the ternary reaches
                // the end of the whole expression, with no parenthesis
                // closing it. Almost always a mistake for `(a || b) ? x : y`.
                if *op == BinOp::Or
                    && matches!(rhs.as_ref(), Expr::Ternary { span: t, .. } if t.end == span.end)
                {
                    self.errors.push(CompileError::MixedTernaryPrecedence {
                        span: *span,
                        op: "||".to_string(),
                    });
                }
                // `&&` and `||` take `Bool`s. `a || b ? x : y` is told once, by
                // the warning about its precedence, and not again here.
                let mixed = *op == BinOp::Or
                    && matches!(rhs.as_ref(), Expr::Ternary { span: t, .. } if t.end == span.end);
                if matches!(op, BinOp::And | BinOp::Or) && !mixed {
                    if let Some(side) = [&l, &r]
                        .into_iter()
                        .find(|side| self.is_not_a_bool_at(side, *span))
                    {
                        self.errors.push(CompileError::TypeMismatch {
                            span: *span,
                            op: op_str(*op).to_string(),
                            lhs_ty: ty_name(side),
                            rhs_ty: ty_name(side),
                        });
                    }
                }
                let (l, r) = if *op == BinOp::Add && typed_units(*span) {
                    self.joined_records(lhs, l, rhs, r)
                } else {
                    (l, r)
                };
                let mut result = self.check_binary(*op, &l, &r, *span);
                // `x ?? none` is as likely to be nothing as `x` is.
                if *op == BinOp::Otherwise && is_none(rhs) {
                    result = l.clone();
                }
                let arithmetic = matches!(
                    op,
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem
                );
                if arithmetic && matches!(result, Ty::Float | Ty::Angle) {
                    self.decimal.push(*span);
                }
                if matches!(op, BinOp::Mul | BinOp::Div) && result == Ty::Duration {
                    self.whole.push(*span);
                }
                result
            }
            Expr::Ternary {
                cond, then, els, ..
            } => {
                let found = self.value(cond);
                let found = self.read_as_it_is(cond, found);
                self.must_be_bool(&found, cond.span());
                let (when_true, when_false) = self.narrowing(cond);
                let t = self.narrowed_in(when_true, |s| s.check_expr(then));
                let e = self.narrowed_in(when_false, |s| s.check_expr(els));
                // The two arms are of one type, and an `Int` beside a `Float`
                // is a `Float`.
                let at = expr.span();
                if self.is_judged(&t, at)
                    && self.is_judged(&e, at)
                    && !(self.assignable_ty(&t, &e, at) || self.assignable_ty(&e, &t, at))
                {
                    self.errors.push(CompileError::TypeMismatch {
                        span: at,
                        op: "?:".to_string(),
                        lhs_ty: ty_name(&t),
                        rhs_ty: ty_name(&e),
                    });
                    Ty::Unknown
                } else if t == e {
                    t
                } else if matches!((&t, &e), (Ty::Int | Ty::Float, Ty::Int | Ty::Float)) {
                    Ty::Float
                } else if matches!((&t, &e), (Ty::Named(_), Ty::Shape(_))) {
                    t
                } else if matches!((&t, &e), (Ty::Shape(_), Ty::Named(_))) {
                    e
                } else if is_empty_list(els) && matches!(t, Ty::List(_)) {
                    // `on ? rows : []` is a list of rows, whose first one may
                    // not be there.
                    t
                } else if is_empty_list(then) && matches!(e, Ty::List(_)) {
                    e
                } else {
                    Ty::Unknown
                }
            }
            Expr::Index { base, index, span } => {
                let b = self.value(base);
                let b = self.read_as_it_is(base, b);
                let at = self.value(index);
                let at = self.read_as_it_is(index, at);
                let len = match &**base {
                    Expr::Array(items, _) => Some(items.len()),
                    Expr::Ident(name, _) => self.list_lens.get(name).copied(),
                    _ => None,
                };
                let written = match &**index {
                    Expr::IntLit(n, _) => Some(*n),
                    Expr::Unary {
                        op: UnOp::Neg, rhs, ..
                    } => match **rhs {
                        Expr::IntLit(n, _) => n.checked_neg(),
                        _ => None,
                    },
                    _ => None,
                };
                if let (Some(len), Some(index), false) = (len, written, self.guarded) {
                    if usize::try_from(index).map_or(true, |i| i >= len) {
                        self.errors.push(CompileError::IndexOutOfRange {
                            text: false,
                            span: *span,
                            index,
                            len,
                        });
                    }
                }
                // A value is found by a key of the map's type, and may not be
                // there.
                if let Ty::Map(key, _) = &b {
                    self.must_fit(key, &at, index.span());
                }
                // An item is found by a whole number.
                if matches!(b, Ty::List(_) | Ty::Str) && is_concrete(&at) && at != Ty::Int {
                    self.errors.push(CompileError::TypeMismatch {
                        span: *span,
                        op: "[]".to_string(),
                        lhs_ty: ty_name(&b),
                        rhs_ty: ty_name(&at),
                    });
                }
                match b {
                    Ty::List(elem) => *elem,
                    Ty::Map(_, value) => Ty::Optional(value),
                    // The character at `i`.
                    Ty::Str => Ty::Str,
                    _ => Ty::Unknown,
                }
            }
            Expr::Record { fields, spread, .. } => self.check_record(fields, spread.as_deref()),
            Expr::Member { base, field, span } => {
                if let Some(ty) = self.enum_case(base, field, *span) {
                    return ty;
                }
                let b = self.value(base);
                let b = self.read_as_it_is(base, b);
                if let Some(ty) = self.member_of_a_value(&b, field, *span) {
                    ty
                } else if let Ty::Shape(known) = &b {
                    let field_ty = self.shape_field(known, field, *span);
                    match (field_ty, self.optional_path(expr)) {
                        (Ty::Optional(inner), Some(path)) => {
                            self.read_optional(&path, *inner, *span)
                        }
                        (t, _) => t,
                    }
                } else if let Ty::Named(record) = &b {
                    let ty = self.record_field(record, field, *span);
                    match (ty, self.optional_path(expr)) {
                        (Ty::Optional(inner), Some(path)) => {
                            self.read_optional(&path, *inner, *span)
                        }
                        // A field that may be lacking, of a record no name
                        // holds (`xs[0].email`).
                        (Ty::Optional(inner), None) if !typed_units(*span) => *inner,
                        (ty, _) => ty,
                    }
                } else {
                    Ty::Unknown
                }
            }
            // `a?.b`: reading `a` here is the point, so a `a` that may be nothing
            // is not told. The field is of what `a` holds, and may be nothing.
            Expr::Match {
                scrutinee,
                arms,
                span,
            } => {
                let held = self.value(scrutinee);
                let patterns: Vec<&Pattern> = arms.iter().map(|a| &a.pattern).collect();
                let held = if patterns.iter().any(|p| matches!(p, Pattern::Else(_))) {
                    held
                } else {
                    self.read_as_it_is(scrutinee, held)
                };
                self.check_patterns(&held, &patterns, *span);
                // The arms are of one type, and an `Int` beside a `Float` is a
                // `Float`, as for `? :`.
                let mut joined: Option<Ty> = None;
                for arm in arms {
                    let mark = self.undo.len();
                    for (name, ty) in self.pattern_binds(&held, &arm.pattern) {
                        self.bind(name, ty);
                    }
                    let ty = self.check_expr(&arm.body);
                    self.leave(mark);
                    joined = Some(match joined {
                        None => ty,
                        Some(so_far) => {
                            if self.is_judged(&so_far, *span)
                                && self.is_judged(&ty, *span)
                                && !(self.assignable_ty(&so_far, &ty, *span)
                                    || self.assignable_ty(&ty, &so_far, *span))
                            {
                                self.errors.push(CompileError::TypeMismatch {
                                    span: *span,
                                    op: "match".to_string(),
                                    lhs_ty: ty_name(&so_far),
                                    rhs_ty: ty_name(&ty),
                                });
                                Ty::Unknown
                            } else if so_far == ty {
                                ty
                            } else if matches!(
                                (&so_far, &ty),
                                (Ty::Int | Ty::Float, Ty::Int | Ty::Float)
                            ) {
                                Ty::Float
                            } else if matches!((&so_far, &ty), (Ty::Named(_), Ty::Shape(_))) {
                                so_far
                            } else if matches!((&so_far, &ty), (Ty::Shape(_), Ty::Named(_))) {
                                ty
                            } else {
                                Ty::Unknown
                            }
                        }
                    });
                }
                joined.unwrap_or(Ty::Unknown)
            }
            Expr::OptionalMember { base, field, span } => {
                let path = self.optional_path(base);
                if let Some(path) = &path {
                    self.narrowed.push(path.clone());
                }
                let held = self.value(base);
                if path.is_some() {
                    self.narrowed.pop();
                }
                let held = match held {
                    Ty::Optional(inner) => *inner,
                    other => other,
                };
                let found = match &held {
                    Ty::Shape(known) => self.shape_field(known, field, *span),
                    Ty::Named(record) => match self.record_field(record, field, *span) {
                        Ty::Optional(inner) => *inner,
                        ty => ty,
                    },
                    other => self
                        .member_of_a_value(other, field, *span)
                        .unwrap_or(Ty::Unknown),
                };
                match found {
                    Ty::Unknown => Ty::Unknown,
                    ty => Ty::Optional(Box::new(ty)),
                }
            }
            Expr::Call { callee, args, span } => self.check_call(callee, args, *span),
            // `(vertical: 8)`, `(kind: radial, …)`: a property's own shape.
            // A named field is a value (an offset, a colour, a length), so
            // `shadow: (y: sze)` and `gradient: (to: blak)` are misspelt
            // names. The exception is `kind`, which says which shape the
            // record is. Unnamed items stay as written, since a positional
            // pair may be words.
            Expr::Tuple(args, _) => {
                self.reject_bind_args(args);
                for arg in args {
                    if arg.name.as_ref().is_some_and(|f| f.as_str() != "kind") {
                        self.value(&arg.value);
                    } else {
                        self.word(&arg.value);
                    }
                }
                Ty::Unknown
            }
            Expr::Lambda {
                params,
                types,
                body,
                span,
                ..
            } => {
                self.check_lambda(params, types, body, *span);
                Ty::Unknown
            }
            // A block's `let`s are in scope for the statements after them;
            // what holds the block (a lambda, an `if` branch, an arm) ends
            // the scope.
            Expr::Block(stmts, _) => {
                let mark = self.undo.len();
                for stmt in stmts {
                    self.value(stmt);
                }
                self.leave(mark);
                Ty::Unknown
            }
            // The elements a call hands to a `Slot`, checked in the caller's
            // scope. Whether it is *a call's argument* is `check_view_args`'s
            // and `reject_slot_blocks`'s to say.
            Expr::SlotBlock { members, .. } => {
                self.check_scoped(members, &[]);
                Ty::Named(Symbol::intern("Slot"))
            }
            Expr::Let {
                name,
                ty,
                value,
                span,
            } => {
                let bound = self
                    .optional_passed_on(ty.as_ref(), value)
                    .unwrap_or_else(|| self.infer_binding(ty.as_ref(), value, *span));
                self.bind_from(name.clone(), bound, Origin::Let);
                self.note_signature(name, value, true);
                Ty::Unknown
            }
            // `u.score = 10` is `u = { ..u, score: 10 }`, and is checked as that:
            // `u` has to be a `var`, `score` a field it has, and 10 a value
            // that field can hold.
            Expr::Assign { .. } | Expr::Postfix { .. } if self.writes_a_field(expr) => {
                match expr.field_write() {
                    Some(whole) => self.value(&whole),
                    None => Ty::Unknown,
                }
            }
            Expr::Assign {
                target, op, value, ..
            } => {
                self.check_write_target(target);
                // Writing an optional is not reading it.
                let path = (*op == AssignOp::Assign)
                    .then(|| self.optional_path(target))
                    .flatten();
                if let Some(path) = &path {
                    self.narrowed.push(path.clone());
                }
                self.value(target);
                let into_optional = path.is_some();
                if into_optional {
                    self.narrowed.pop();
                }
                let wanted = match self.written_ty(target) {
                    // What is added to is the value there is, where there is one.
                    Some(Ty::Optional(held)) if *op != AssignOp::Assign => Some(*held),
                    wanted => wanted,
                };
                let found = if into_optional && wanted.is_none() {
                    self.value_passed_on(value, None)
                } else {
                    self.value_passed_on(value, wanted.as_ref())
                };
                if *op == AssignOp::Assign {
                    if let Some(var) = self.assigned_ty(target) {
                        self.refuse_none(&var, value);
                    }
                }
                if let Some(var) = wanted {
                    self.check_assignment(&var, *op, value, &found, value.span());
                }
                Ty::Unknown
            }
            Expr::Postfix { target, op, span } => {
                self.check_write_target(target);
                self.value(target);
                let wanted = match self.written_ty(target) {
                    Some(Ty::Optional(held)) => Some(*held),
                    wanted => wanted,
                };
                if let Some(var) = wanted {
                    if !matches!(var, Ty::Int | Ty::Float) {
                        self.errors.push(CompileError::TypeMismatch {
                            span: *span,
                            op: if *op == PostfixOp::Inc { "++" } else { "--" }.to_string(),
                            lhs_ty: ty_name(&var),
                            rhs_ty: ty_name(&var),
                        });
                    }
                }
                Ty::Unknown
            }
            Expr::ControllerCall {
                call,
                each,
                done,
                ok,
                err,
                ..
            } => {
                self.value(call);
                if let Some((interface, method)) = self.armed_method(call) {
                    self.check_arms(interface, method, [each, done, ok, err], call.span());
                    return Ty::Unknown;
                }
                for arm in [each, done, ok, err].into_iter().flatten() {
                    self.check_shadowed(&arm.action, &[&arm.binding]);
                }
                Ty::Unknown
            }
            // Each branch is a block of its own, so nothing it binds outlives it.
            Expr::If {
                cond, then, els, ..
            } => {
                let found = self.value(cond);
                let found = self.read_as_it_is(cond, found);
                self.must_be_bool(&found, cond.span());
                let (when_true, when_false) = self.narrowing(cond);
                for (i, branch) in std::iter::once(then).chain(els).enumerate() {
                    let mark = self.undo.len();
                    let safe = if i == 0 {
                        when_true.clone()
                    } else {
                        when_false.clone()
                    };
                    self.narrowed_in(safe, |s| s.value(branch));
                    self.leave(mark);
                }
                Ty::Unknown
            }
            // `["ada": 36]`: the keys are of one type and so are the values.
            Expr::MapLit(pairs, span) => {
                // One with nothing in it is a map of anything, as `[]` is a list
                // of anything: only a binding with no type cannot be told
                // (`infer_binding`).
                let mut key: Option<Ty> = None;
                let mut value: Option<Ty> = None;
                let mut mixed = false;
                for (k, v) in pairs {
                    for (found, held) in [(self.value(k), &mut key), (self.value(v), &mut value)] {
                        if !is_concrete(&found) {
                            continue;
                        }
                        match held {
                            None => *held = Some(found),
                            Some(prev) if same_ty(prev, &found) => {}
                            Some(_) => mixed = true,
                        }
                    }
                }
                if mixed {
                    self.errors.push(CompileError::CannotInfer { span: *span });
                    return Ty::Unknown;
                }
                Ty::Map(
                    Box::new(key.unwrap_or(Ty::Unknown)),
                    Box::new(value.unwrap_or(Ty::Unknown)),
                )
            }
            // `for item in items { … }` as an action: the list is a list, and
            // the body is checked with the item (and its position) bound.
            Expr::ForEach {
                var,
                index,
                iter,
                body,
                ..
            } => {
                let iterated = self.value(iter);
                let iterated = self.read_as_it_is(iter, iterated);
                if self.is_not_a_list_at(&iterated, iter.span()) {
                    self.errors.push(CompileError::TypeMismatch {
                        span: iter.span(),
                        op: "for".to_string(),
                        lhs_ty: ty_name(&iterated),
                        rhs_ty: ty_name(&iterated),
                    });
                }
                if matches!(iterated, Ty::Map(..)) {
                    self.map_loops.push(expr.span());
                }
                let (item, key_ty) = match iterated {
                    Ty::List(inner) | Ty::Set(inner) if is_concrete(&inner) => (*inner, Ty::Int),
                    Ty::Map(key, value) => (*value, *key),
                    _ => (Ty::Unknown, Ty::Int),
                };
                let mark = self.undo.len();
                self.bind(var.clone(), item);
                if let Some(index) = index {
                    self.bind(index.clone(), key_ty);
                }
                self.value(body);
                self.leave(mark);
                Ty::Unknown
            }
            Expr::Animated { value, anim, .. } => {
                self.word(anim);
                self.check_curve_numbers(anim);
                self.check_expr(value)
            }
            Expr::KeyframeStep { value, .. } => self.check_expr(value),
            Expr::StyleValue { attrs, states, .. } => {
                self.check_attrs(attrs);
                for state in states {
                    self.check_attrs(&state.attrs);
                }
                Ty::Unknown
            }
            Expr::Merge { left, right, .. } => {
                self.value(left);
                self.value(right);
                Ty::Unknown
            }
            // `value as Type`: what arrived is checked against the type where
            // it arrives, so from there on it is of that type, and a field it
            // does not have is told.
            Expr::Cast { value, ty, span } => {
                let found = self.value(value);
                let expected = self.resolve_written(ty);
                if self.reads_reply(value) && !self.assignable_ty(&expected, &found, *span) {
                    let mut path = String::new();
                    let (wanted, held) = self.misfit(&expected, &found, *span, &mut path);
                    let whole = path.is_empty();
                    self.errors.push(CompileError::TypeMismatch {
                        span: *span,
                        op: format!("as {path}"),
                        lhs_ty: if whole { Some(&found) } else { held }
                            .map_or_else(String::new, ty_name),
                        rhs_ty: ty_name(if whole { &expected } else { &wanted }),
                    });
                }
                expected
            }
            Expr::DurationLit(..) => Ty::Duration,
            Expr::AngleLit(_, span) if typed_units(*span) => Ty::Angle,
            Expr::ClassRef(case, span) => {
                self.lone_case(case, *span);
                Ty::Unknown
            }
            Expr::AngleLit(..) | Expr::Return(_) | Expr::Error(_) => Ty::Unknown,
        }
    }

    /// `Enum.case` (RFC-0055): the enum's type when `base` names an enum
    /// nothing in scope hides, `None` otherwise. A case the enum lacks is
    /// told, with the nearest one, and the expression still has the enum's
    /// type so the mistake is not reported twice.
    fn enum_case(&mut self, base: &Expr, field: &Symbol, span: Span) -> Option<Ty> {
        let Expr::Ident(name, _) = base else {
            return None;
        };
        if self.env.contains_key(name) || self.declared.contains(name) {
            return None;
        }
        let cases = self.enums.get(name)?;
        if !cases.contains(field) {
            let hint = crate::util::closest_match(field.as_str(), cases.iter().map(Symbol::as_str))
                .map(str::to_string);
            let len = u32::try_from(field.as_str().len()).unwrap_or(0);
            self.errors.push(CompileError::UnknownEnumCase {
                span: Span::new(span.end.saturating_sub(len).max(span.start), span.end),
                enum_name: name.as_str().to_string(),
                name: field.as_str().to_string(),
                hint,
            });
        }
        if let Some(carried) = self.records.get(&case_record(name, field)) {
            self.errors.push(CompileError::ArityMismatch {
                span,
                name: format!("{}.{}", name.as_str(), field.as_str()),
                expected: carried.len(),
                found: 0,
            });
        }
        Some(Ty::Named(name.clone()))
    }

    /// `.case` where nothing has said which enum it is of: the short form is
    /// written out before this for the parameters of a view, and anywhere
    /// else it would be a text no case is equal to.
    fn lone_case(&mut self, case: &Symbol, span: Span) {
        if self
            .errors
            .iter()
            .any(|e| matches!(e, CompileError::EnumShorthand { span: s, .. } if *s == span))
        {
            return;
        }
        let mut having = self.enums.iter().filter(|(_, cases)| cases.contains(case));
        let only = match (having.next(), having.next()) {
            (Some((name, _)), None) => Some(name.as_str().to_string()),
            _ => None,
        };
        self.errors.push(CompileError::EnumShorthand {
            span,
            case: case.as_str().to_string(),
            enum_name: only,
        });
    }

    /// A comparison of an enum with `.case`: the other side says which enum
    /// the case was meant to be of.
    fn check_shorthand(&mut self, other: &Ty, expr: &Expr) {
        let (Ty::Named(name), Expr::ClassRef(case, span)) = (other, expr) else {
            return;
        };
        if !self.enums.get(name).is_some_and(|c| c.contains(case)) {
            return;
        }
        for error in self.errors.iter_mut() {
            if let CompileError::EnumShorthand {
                span: at,
                enum_name,
                ..
            } = error
            {
                if at == span {
                    *enum_name = Some(name.as_str().to_string());
                }
            }
        }
    }

    /// The type of `record.field`, for a record type the program declares;
    /// an `UnknownField` for a field it does not have. Any other named type
    /// (a controller, a theme) is not modelled, so nothing is claimed.
    /// The type a record literal has: the fields it writes, over the ones the
    /// record it spreads has. A field written twice is told once. A spread of
    /// something whose fields are not known makes the whole thing unknown.
    fn check_record(&mut self, fields: &[(Symbol, Expr)], spread: Option<&Expr>) -> Ty {
        let mut known = true;
        let mut out: Vec<(Symbol, Ty)> = Vec::new();
        if let Some(spread) = spread {
            match self.value(spread) {
                Ty::Shape(base) => out = base,
                Ty::Named(name) if self.records.contains_key(&name) => {
                    out = self.records[&name]
                        .iter()
                        .map(|(field, ty)| (field.clone(), plain_ty(ty)))
                        .collect();
                }
                _ => known = false,
            }
        }
        let mut written: Vec<&Symbol> = Vec::new();
        for (name, value) in fields {
            let ty = self.value(value);
            if written.contains(&name) {
                self.errors.push(CompileError::DuplicateField {
                    span: value.span(),
                    name: name.as_str().to_string(),
                });
                continue;
            }
            written.push(name);
            match out.iter_mut().find(|(field, _)| field == name) {
                Some(slot) => slot.1 = ty,
                None => out.push((name.clone(), ty)),
            }
        }
        if !known {
            return Ty::Unknown;
        }
        out.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        Ty::Shape(out)
    }

    /// A field of a record literal's type.
    fn shape_field(&mut self, known: &[(Symbol, Ty)], field: &Symbol, span: Span) -> Ty {
        if let Some((_, ty)) = known.iter().find(|(name, _)| name == field) {
            return ty.clone();
        }
        if self.lenient_fields {
            return Ty::Unknown;
        }
        let hint =
            crate::util::closest_match(field.as_str(), known.iter().map(|(name, _)| name.as_str()))
                .map(str::to_string);
        let len = u32::try_from(field.as_str().len()).unwrap_or(0);
        self.errors.push(CompileError::UnknownField {
            span: Span::new(span.end.saturating_sub(len).max(span.start), span.end),
            record: ty_name(&Ty::Shape(known.to_vec())),
            name: field.as_str().to_string(),
            hint,
        });
        Ty::Unknown
    }

    /// A record literal where a declared record is wanted: each field it
    /// writes is one the record has, of the type it has, and each field the
    /// record needs is written, or comes from what the literal spreads.
    fn check_record_literal(&mut self, record: &Symbol, literal: &Expr) {
        let Expr::Record { fields, spread, .. } = literal else {
            return;
        };
        let Some(declared) = self.records.get(record).cloned() else {
            return;
        };
        for (name, value) in fields {
            let Some((_, ty)) = declared.iter().find(|(field, _)| field == name) else {
                let hint = crate::util::closest_match(
                    name.as_str(),
                    declared.iter().map(|(field, _)| field.as_str()),
                )
                .map(str::to_string);
                self.errors.push(CompileError::UnknownField {
                    span: value.span(),
                    record: record.as_str().to_string(),
                    name: name.as_str().to_string(),
                    hint,
                });
                continue;
            };
            let expected = plain_ty(ty);
            let lacking = self
                .optional_fields
                .contains(&(record.clone(), name.clone()));
            match self.optional_path(value).map(|_| {
                self.lacking_field(value).map_or_else(
                    || self.infer_expr(value),
                    |(_, held)| Ty::Optional(Box::new(held)),
                )
            }) {
                Some(Ty::Optional(held)) if lacking => {
                    self.must_fit(&expected, &held, value.span());
                }
                _ if lacking && is_none(value) => {}
                _ => self.fit_quietly(&expected, value),
            }
        }
        if spread.is_some() {
            return;
        }
        let missing: Vec<&str> = declared
            .iter()
            .filter(|(field, _)| {
                !fields.iter().any(|(name, _)| name == field)
                    && !self
                        .optional_fields
                        .contains(&(record.clone(), field.clone()))
            })
            .map(|(field, _)| field.as_str())
            .collect();
        if !missing.is_empty() {
            self.errors.push(CompileError::MissingRecordField {
                span: literal.span(),
                record: record.as_str().to_string(),
                fields: missing.iter().map(|m| (*m).to_string()).collect(),
            });
        }
    }

    /// That `value`, already checked where it is written, fits `expected`: a
    /// list literal item by item and a map literal pair by pair, so the item
    /// that does not fit is the one told, and a record literal field by
    /// field. What is inside was told when it was checked, so nothing here is
    /// checked again; only whether it fits.
    fn fit_quietly(&mut self, expected: &Ty, value: &Expr) {
        // A literal the type written for it says the type of: that it could
        // not be inferred alone is no mistake, and what does not fit is told.
        if matches!(value, Expr::Array(..) | Expr::MapLit(..)) && is_concrete(expected) {
            let at = value.span();
            self.errors
                .retain(|e| !matches!(e, CompileError::CannotInfer { span } if *span == at));
        }
        match (value, expected) {
            (Expr::Array(items, _), Ty::List(item)) => {
                for elem in items {
                    self.fit_quietly(item, elem);
                }
            }
            (Expr::MapLit(pairs, _), Ty::Map(key, val)) => {
                for (k, v) in pairs {
                    let found = self.silent_type(k);
                    self.must_fit(key, &found, k.span());
                    self.fit_quietly(val, v);
                }
            }
            (Expr::Record { .. }, Ty::Named(record)) if self.records.contains_key(record) => {
                self.check_record_literal(record, value);
            }
            (e, Ty::Named(record))
                if is_empty_braces(e)
                    && typed_units(e.span())
                    && self.records.contains_key(record) =>
            {
                let empty = Expr::Record {
                    fields: Vec::new(),
                    spread: None,
                    span: e.span(),
                };
                self.check_record_literal(record, &empty);
            }
            _ => {
                // An optional name is judged by what it holds: whether it
                // may be read here was told where it was checked.
                let found = match self.silent_type(value) {
                    Ty::Optional(held)
                        if !matches!(expected, Ty::Optional(_))
                            && self.optional_path(value).is_some() =>
                    {
                        *held
                    }
                    found => found,
                };
                self.refuse_none(expected, value);
                self.must_fit(expected, &found, value.span());
            }
        }
    }

    /// Whether `value` writes a record where `expected` has one: itself, or an
    /// item of a list or a value of a map, at any depth.
    fn writes_records(&self, expected: &Ty, value: &Expr) -> bool {
        match (value, expected) {
            (Expr::Record { .. }, Ty::Named(record)) => self.records.contains_key(record),
            (e, Ty::Named(record)) => {
                is_empty_braces(e) && typed_units(e.span()) && self.records.contains_key(record)
            }
            (Expr::Array(items, _), Ty::List(item)) => {
                items.iter().any(|e| self.writes_records(item, e))
            }
            (Expr::MapLit(pairs, _), Ty::Map(_, val)) => {
                pairs.iter().any(|(_, v)| self.writes_records(val, v))
            }
            _ => false,
        }
    }

    /// Reports a `none` that `value` may give where `wanted` is a type that
    /// has no `?`. Before 2027 it was accepted, and was nothing.
    fn refuse_none(&mut self, wanted: &Ty, value: &Expr) {
        if !self.is_judged(wanted, value.span()) {
            return;
        }
        let mut written = Vec::new();
        nones_given(value, &mut written);
        for span in written {
            // A name the program calls `none` is that name.
            if !typed_units(span) || self.env.contains_key(&Symbol::intern("none")) {
                continue;
            }
            let told = CompileError::NoneForValue {
                span,
                expected: ty_name(&seen_at(wanted.clone(), span)),
            };
            if !self.errors.contains(&told) {
                self.errors.push(told);
            }
        }
    }

    /// The type an assignment to `target` has to give, for [`Self::refuse_none`]:
    /// a `var`'s, whatever it is, or a store's field's.
    fn assigned_ty(&self, target: &Expr) -> Option<Ty> {
        match target {
            Expr::Ident(name, _) => matches!(self.origins.get(name), Some(Origin::Var))
                .then(|| self.env.get(name).cloned())
                .flatten(),
            other => self.written_ty(other),
        }
    }

    /// [`Self::must_fit`] for the value an expression writes: a record literal
    /// given where a declared record is wanted is judged field by field.
    fn must_fit_expr(&mut self, expected: &Ty, init: &Expr, found: &Ty, span: Span) {
        self.refuse_none(expected, init);
        match (init, expected) {
            (Expr::Record { .. }, Ty::Named(record)) if self.records.contains_key(record) => {
                self.check_record_literal(record, init);
            }
            (e, Ty::Named(record))
                if is_empty_braces(e)
                    && typed_units(e.span())
                    && self.records.contains_key(record) =>
            {
                let empty = Expr::Record {
                    fields: Vec::new(),
                    spread: None,
                    span: e.span(),
                };
                self.check_record_literal(record, &empty);
            }
            (Expr::Array(..), Ty::List(_)) | (Expr::MapLit(..), Ty::Map(..))
                if self.writes_records(expected, init) || typed_units(span) =>
            {
                self.fit_quietly(expected, init);
            }
            // A literal written into a `T?` is judged as one written into a `T`.
            (Expr::Record { .. } | Expr::Array(..) | Expr::MapLit(..), Ty::Optional(inner)) => {
                if typed_units(span) {
                    self.fit_quietly(inner, init);
                } else {
                    // Before 2027 only a field the record does not have is
                    // told: it never held anything.
                    self.check_returned(expected, init, true, false);
                }
            }
            _ => self.must_fit(expected, found, span),
        }
    }

    fn record_field(&mut self, record: &Symbol, field: &Symbol, span: Span) -> Ty {
        // What a case carries is read through `match`, which binds it: an enum
        // that has such a case has no field of its own to read.
        if self.enums.get(record).is_some_and(|cases| {
            cases
                .iter()
                .any(|c| self.records.contains_key(&case_record(record, c)))
        }) {
            let len = u32::try_from(field.as_str().len()).unwrap_or(0);
            self.errors.push(CompileError::UnknownField {
                span: Span::new(span.end.saturating_sub(len).max(span.start), span.end),
                record: record.as_str().to_string(),
                name: field.as_str().to_string(),
                hint: None,
            });
            return Ty::Unknown;
        }
        // RFC-0063: the value of a pointer or drag handler, unless the
        // program declares a record of the same name.
        if !self.records.contains_key(record) {
            if let Some(fields) = event_record_fields(record.as_str()) {
                if fields.contains(&field.as_str()) {
                    // RFC-0073 §1: `window.safe_insets` is a record, not a
                    // number, so a field of it reads through its own type.
                    if record.as_str() == "Window" && field.as_str() == "safe_insets" {
                        return Ty::Named(Symbol::intern("Insets"));
                    }
                    return match (record.as_str(), field.as_str()) {
                        ("Screen", "name" | "description") => Ty::Str,
                        // Whether the person asked the system for less motion or for
                        // the dark, whether a window of the program has the keyboard, and
                        // RFC-0073 §2: whether a drag came from another app.
                        ("Window", "reduced_motion" | "system_dark" | "focused")
                        | ("DragEvent", "outside") => Ty::Bool,
                        ("DragEvent", "screen") | ("DropEvent", "at") => {
                            Ty::Named(Symbol::intern("Point"))
                        }
                        ("DropEvent", "files" | "urls") => Ty::List(Box::new(Ty::Str)),
                        ("DropEvent", "text") => Ty::Optional(Box::new(Ty::Str)),
                        ("DropEvent", "image") => {
                            Ty::Optional(Box::new(Ty::List(Box::new(Ty::Int))))
                        }
                        _ => Ty::Float,
                    };
                }
                let hint = crate::util::closest_match(field.as_str(), fields.iter().copied())
                    .map(str::to_string);
                let len = u32::try_from(field.as_str().len()).unwrap_or(0);
                self.errors.push(CompileError::UnknownField {
                    span: Span::new(span.end.saturating_sub(len).max(span.start), span.end),
                    record: record.as_str().to_string(),
                    name: field.as_str().to_string(),
                    hint,
                });
                return Ty::Unknown;
            }
        }
        let Some(fields) = self.records.get(record) else {
            return Ty::Unknown;
        };
        if let Some((_, ty)) = fields.iter().find(|(name, _)| name == field) {
            let ty = ty.clone();
            let resolved = self.resolve_type(&ty);
            // A context field that may be none (RFC-0065), and from 2027 a
            // record's: before, it was read as if it were always there.
            let optional = self.contexts.get(record).is_some_and(|c| {
                c.iter().any(|(f, t, nullable)| {
                    f == field && *nullable && !matches!(t, Type::Function { .. })
                })
            }) || (typed_units(span) && self.lacks(record, field));
            return if optional {
                Ty::Optional(Box::new(resolved))
            } else {
                resolved
            };
        }
        let hint = crate::util::closest_match(
            field.as_str(),
            fields.iter().map(|(name, _)| name.as_str()),
        )
        .map(str::to_string);
        // The member's span runs from the receiver to the end of the name;
        // the diagnostic points at the name alone.
        let len = u32::try_from(field.as_str().len()).unwrap_or(0);
        self.errors.push(CompileError::UnknownField {
            span: Span::new(span.end.saturating_sub(len).max(span.start), span.end),
            record: record.as_str().to_string(),
            name: field.as_str().to_string(),
            hint,
        });
        Ty::Unknown
    }

    /// `Load.failed(message: "offline")`: a value of the enum, built from the
    /// fields its case declares, each written by name and of its type. `None`
    /// when `callee` is not a case that carries values.
    fn check_case_value(
        &mut self,
        callee: &Expr,
        args: &[crate::parser::ast::Arg],
        span: Span,
    ) -> Option<Ty> {
        let Expr::Member { base, field, .. } = callee else {
            return None;
        };
        let Expr::Ident(name, _) = &**base else {
            return None;
        };
        if self.env.contains_key(name) || self.declared.contains(name) {
            return None;
        }
        let record = case_record(name, field);
        if !self.records.contains_key(&record) {
            return None;
        }
        let declared = self.records.get(&record).cloned().unwrap_or_default();
        for arg in args {
            let wanted = arg.name.as_ref().and_then(|n| {
                declared.iter().find(|(f, _)| f == n).map(|(_, t)| {
                    let mut ty = plain_ty(t);
                    if self.lacks(&record, n) {
                        ty = Ty::Optional(Box::new(ty));
                    }
                    ty
                })
            });
            self.value_passed_on(&arg.value, wanted.as_ref());
        }
        let fields: Vec<(Symbol, Expr)> = args
            .iter()
            .filter_map(|a| a.name.clone().map(|n| (n, a.value.clone())))
            .collect();
        let literal = Expr::Record {
            fields,
            spread: None,
            span,
        };
        // Written by name, like a record's: one that is not is not a field,
        // and its field is then the one left out.
        self.check_record_literal(&record, &literal);
        Some(Ty::Named(name.clone()))
    }

    /// Which argument is for which parameter of `name` (`sub(b: 1, a: 2)`):
    /// the positional ones fill the first parameters, each named one is the
    /// parameter of that name, and every parameter is given once. What is
    /// wrong is told, once each, and `None` is returned.
    fn bind_args(
        &mut self,
        name: &Symbol,
        sig: &[(Symbol, Ty, bool)],
        args: &[crate::parser::ast::Arg],
        span: Span,
    ) -> Option<Vec<Option<usize>>> {
        let callee = name.as_str().to_string();
        let named = args.iter().any(|a| a.name.is_some());
        let required = sig.iter().filter(|p| !p.2).count();
        if !named && (args.len() < required || args.len() > sig.len()) {
            self.errors.push(CompileError::ArityMismatch {
                span,
                name: callee,
                expected: sig.len(),
                found: args.len(),
            });
            return None;
        }
        let mut given: Vec<Option<usize>> = vec![None; sig.len()];
        let mut positional = 0;
        let mut told = false;
        for (i, arg) in args.iter().enumerate() {
            let slot = match &arg.name {
                None => {
                    positional += 1;
                    if positional > sig.len() {
                        self.errors.push(CompileError::ArityMismatch {
                            span,
                            name: callee,
                            expected: sig.len(),
                            found: args.len(),
                        });
                        return None;
                    }
                    Some(positional - 1)
                }
                Some(written) => {
                    let at = sig.iter().position(|(p, _, _)| p == written);
                    if at.is_none() {
                        let hint = crate::util::closest_match(
                            written.as_str(),
                            sig.iter().map(|(p, _, _)| p.as_str()),
                        )
                        .map(str::to_string);
                        self.errors.push(CompileError::UnknownParam {
                            function: true,
                            span: arg.value.span(),
                            name: written.as_str().to_string(),
                            callee: callee.clone(),
                            hint,
                        });
                        told = true;
                    }
                    at
                }
            };
            let Some(slot) = slot else { continue };
            if given[slot].is_some() {
                self.errors.push(CompileError::DuplicateParam {
                    function: true,
                    span: arg.value.span(),
                    name: sig[slot].0.as_str().to_string(),
                    callee: callee.clone(),
                    declared: false,
                });
                told = true;
            } else {
                given[slot] = Some(i);
            }
        }
        if !told {
            for ((param, _, has_default), at) in sig.iter().zip(&given) {
                if at.is_none() && !has_default {
                    self.errors.push(CompileError::MissingParam {
                        function: true,
                        span,
                        name: param.as_str().to_string(),
                        callee: callee.clone(),
                    });
                    told = true;
                }
            }
        }
        (!told).then_some(given)
    }

    /// What each of `args` is wanted as by the `fn`, named action or callback
    /// `name`, where it says.
    fn argument_types(&self, name: &Symbol, args: &[crate::parser::ast::Arg]) -> Vec<Option<Ty>> {
        let sig = self.local_sigs.get(name).or_else(|| {
            (!self.env.contains_key(name))
                .then(|| self.top_sigs.get(name))
                .flatten()
        });
        if let Some(sig) = sig {
            return args
                .iter()
                .enumerate()
                .map(|(i, arg)| {
                    let param = match &arg.name {
                        Some(name) => sig.iter().find(|(p, ..)| p == name),
                        None => sig.get(i),
                    };
                    param.map(|p| p.1.clone())
                })
                .collect();
        }
        match self.env.get(name) {
            Some(Ty::Fn(params, _)) => (0..args.len()).map(|i| params.get(i).cloned()).collect(),
            _ => Vec::new(),
        }
    }

    /// Notes what each lambda given to a `Fn(…)` parameter of the `fn` or
    /// named action `name` is given.
    fn expect_arguments(&mut self, name: &Symbol, args: &[crate::parser::ast::Arg]) {
        for (arg, wanted) in args.iter().zip(self.argument_types(name, args)) {
            if let Some(wanted) = wanted {
                self.expect_lambda(&arg.value, &wanted);
            }
        }
    }

    /// Checks a call to a name against what the name is: a `fn` or a named
    /// action takes the arguments it declares, each of the type it declares; a
    /// callback takes what its `Fn(…)` type says; a value that is none of those
    /// cannot be called. For a `fn` with type parameters, the type its call
    /// has: the one it returns, with each parameter given the type of the
    /// arguments passed for it.
    fn check_fn_call(
        &mut self,
        name: &Symbol,
        args: &[crate::parser::ast::Arg],
        found: &[Ty],
        span: Span,
    ) -> Option<Ty> {
        let sig = self.local_sigs.get(name).cloned().or_else(|| {
            if self.env.contains_key(name) {
                None
            } else {
                self.top_sigs.get(name).cloned()
            }
        });
        if let Some(sig) = sig {
            let vars = if self.local_sigs.contains_key(name) || !self.env.contains_key(name) {
                self.generics.get(name).cloned().unwrap_or_default()
            } else {
                Vec::new()
            };
            let Some(given) = self.bind_args(name, &sig, args, span) else {
                return (!vars.is_empty()).then_some(Ty::Unknown);
            };
            let mut subst: HashMap<Symbol, Ty> = HashMap::new();
            for ((param, expected, _), at) in sig.iter().zip(&given) {
                let Some(i) = at else { continue };
                let arg_span = args[*i].value.span();
                let expected = &seen_at(expected.clone(), arg_span);
                self.refuse_none(expected, &args[*i].value);
                if vars.is_empty()
                    && typed_units(arg_span)
                    && self.writes_records(expected, &args[*i].value)
                {
                    self.fit_quietly(expected, &args[*i].value);
                } else if !self.unify(expected, &found[*i], &vars, &mut subst, arg_span) {
                    self.errors.push(CompileError::ArgumentTypeMismatch {
                        span: arg_span,
                        callee: name.as_str().to_string(),
                        name: param.as_str().to_string(),
                        expected: ty_name(&substitute(expected, &subst)),
                        found: ty_name(&found[*i]),
                    });
                }
            }
            if vars.is_empty() {
                return None;
            }
            let ret = self.fns.get(name).cloned().flatten().unwrap_or(Ty::Unknown);
            let ret = seen_at(substitute(&ret, &subst), span);
            // A parameter nothing passed a known type for (an argument whose
            // type is not known) leaves the result as unknown as it was.
            return Some(if mentions(&ret, &vars) {
                Ty::Unknown
            } else {
                ret
            });
        }
        if args.iter().any(|a| a.name.is_some()) {
            return None;
        }
        match self.env.get(name).cloned() {
            Some(Ty::Fn(params, _)) if self.origins.get(name) == Some(&Origin::Param) => {
                for ((arg, ty), expected) in args.iter().zip(found).zip(&params) {
                    if !self.fits_at(
                        &seen_at(expected.clone(), arg.value.span()),
                        ty,
                        arg.value.span(),
                    ) {
                        self.errors.push(CompileError::CallbackTypeMismatch {
                            span: arg.value.span(),
                            callee: self.view.as_str().to_string(),
                            name: name.as_str().to_string(),
                        });
                    }
                }
            }
            Some(ty) if self.is_judged(&ty, span) => self.errors.push(CompileError::TypeMismatch {
                span,
                op: "()".to_string(),
                lhs_ty: ty_name(&ty),
                rhs_ty: ty_name(&ty),
            }),
            _ => {}
        }
        None
    }

    /// Checks a call: a method call (`recv.method(args)`, RFC-0027 §4) validates
    /// the method against the receiver type; a plain `fn` call resolves to its
    /// declared return type.
    fn check_call(&mut self, callee: &Expr, args: &[crate::parser::ast::Arg], span: Span) -> Ty {
        self.reject_bind_args(args);
        if let Some(ty) = self.check_case_value(callee, args, span) {
            return ty;
        }
        // `.failed("x")`: the same, of a case written with its values.
        if let Expr::ClassRef(case, at) = callee {
            self.lone_case(case, *at);
            for arg in args {
                self.value(&arg.value);
            }
            return Ty::Unknown;
        }
        if let Expr::Member { base, field, span } = callee {
            // `page.goBack()`: an element's `as` name receives commands; it
            // is not a value, so it is not looked up as one.
            if matches!(base.as_ref(), Expr::Ident(name, _) if self.anchors.contains(name)) {
                for arg in args {
                    self.check_expr(&arg.value);
                }
                return Ty::Unknown;
            }
            let recv = self.value(base);
            let recv = self.read_as_it_is(base, recv);
            // What a method of a value is called with is a value. An
            // animation curve takes words of its own (`anim.spring(bouncy)`).
            let curve = matches!(base.as_ref(), Expr::Ident(n, _) if n.as_str() == "anim");
            if let Ty::Named(controller) = &recv
                && let Some(interface) = self.interface(controller)
            {
                self.contract_call(interface, field, *span, args);
                return Ty::Unknown;
            }
            let was = std::mem::replace(&mut self.strict, !curve);
            let ty = self.check_method(&recv, field, *span, args);
            self.strict = was;
            return ty;
        }
        // `x?.trim()`: the method of what `x` holds, or nothing when `x` is.
        if let Expr::OptionalMember { base, field, span } = callee {
            return self.check_optional_method(base, field, *span, args);
        }
        // `Set([1, 2])`: the items of a list, each once. `Set()` is empty.
        if let Expr::Ident(name, _) = callee {
            if name.as_str() == "Set" && !self.knows_own(name) {
                let item = match args.first() {
                    Some(arg) => match self.value(&arg.value) {
                        Ty::List(item) => *item,
                        found => {
                            if is_concrete(&found) {
                                self.errors.push(CompileError::TypeMismatch {
                                    span: arg.value.span(),
                                    op: "Set".to_string(),
                                    lhs_ty: ty_name(&found),
                                    rhs_ty: "List".to_string(),
                                });
                            }
                            Ty::Unknown
                        }
                    },
                    None => Ty::Unknown,
                };
                return Ty::Set(Box::new(item));
            }
        }
        // `match(searchField)` names an element by its `as` tag, which is not
        // a value in scope.
        if matches!(callee, Expr::Ident(name, _) if name.as_str() == "match") {
            for arg in args {
                self.word(&arg.value);
            }
            return Ty::Unknown;
        }
        // A named argument may be a word of the function it is passed to
        // (`repeat: infinite`); a positional one is a value wherever a value
        // is expected.
        let wanted = match callee {
            Expr::Ident(name, _) => {
                self.expect_arguments(name, args);
                self.argument_types(name, args)
            }
            _ => Vec::new(),
        };
        let arg_tys: Vec<Ty> = args
            .iter()
            .enumerate()
            .map(|(i, arg)| {
                // An optional handed to a parameter written `T?` is not read.
                let mut passed_on = Vec::new();
                if let Some(Some(wanted)) = wanted.get(i) {
                    self.passed_on(&arg.value, wanted, &mut passed_on);
                }
                let mark = self.passed.len();
                self.nothings.extend(&passed_on);
                self.passed.extend(passed_on);
                let ty = if arg.name.is_some() {
                    self.word(&arg.value)
                } else {
                    self.check_expr(&arg.value)
                };
                self.passed.truncate(mark);
                ty
            })
            .collect();
        match callee {
            Expr::Ident(name, name_span) => {
                let span_of_call = span;
                let span = name_span;
                // A call names a function where a value is being read. Inside
                // an animation's arguments a call names a curve
                // (`anim.stagger(linear(320ms), …)`), which is the curve's to
                // judge.
                if self.strict && !self.knows(name) && !BUILT_IN_CALLS.contains(&name.as_str()) {
                    self.unknown_name(name, *span);
                }
                if let Some(ty) = self.check_fn_call(name, args, &arg_tys, span_of_call) {
                    return ty;
                }
                self.fns.get(name).cloned().flatten().unwrap_or_else(|| {
                    // The clock answers text (RFC-0049).
                    if matches!(name.as_str(), "now" | "nowUtc") && !self.knows(name) {
                        Ty::Str
                    } else {
                        Ty::Unknown
                    }
                })
            }
            _ => Ty::Unknown,
        }
    }

    /// `base?.name(args)`: checked as `base.name(args)` is on what `base`
    /// holds, and a `T?` of the method's result, since nothing comes of it
    /// when `base` is nothing. Reading `base` here is what answers for its
    /// `none`, as `base?.field` does.
    ///
    /// An element's `as` name is never nothing; the interpreter, which knows
    /// what it names, says to drop the `?`.
    fn check_optional_method(
        &mut self,
        base: &Expr,
        field: &Symbol,
        span: Span,
        args: &[crate::parser::ast::Arg],
    ) -> Ty {
        if matches!(base, Expr::Ident(name, _) if self.anchors.contains(name)) {
            for arg in args {
                self.check_expr(&arg.value);
            }
            return Ty::Unknown;
        }
        let path = self.optional_path(base);
        if let Some(path) = &path {
            self.narrowed.push(path.clone());
        }
        let held = self.value(base);
        if path.is_some() {
            self.narrowed.pop();
        }
        let held = match held {
            Ty::Optional(inner) => *inner,
            other => other,
        };
        let was = std::mem::replace(&mut self.strict, true);
        let found = self.check_method(&held, field, span, args);
        self.strict = was;
        match found {
            Ty::Unknown => Ty::Unknown,
            Ty::Optional(inner) => Ty::Optional(inner),
            ty => Ty::Optional(Box::new(ty)),
        }
    }

    /// The methods of the built-in capability `ty` is a handle to (`Http` in
    /// `inject Http as http`). `None` for any other type, also for one of the
    /// program's own that has the name of a capability.
    fn capability_methods(&self, ty: &Ty) -> Option<&'static [CapabilityMethod]> {
        let Ty::Named(name) = ty else { return None };
        if self.type_names.contains(name) {
            return None;
        }
        Some(byard_core::cap::methods_of(name.as_str())).filter(|methods| !methods.is_empty())
    }

    /// The names of the methods a value of type `ty` has, where the checker
    /// knows them all.
    fn method_names(&self, ty: &Ty) -> Option<Cow<'static, [&'static str]>> {
        match self.capability_methods(ty) {
            Some(methods) => Some(methods.iter().map(|m| m.name).collect()),
            None => methods_of(ty).map(Cow::Borrowed),
        }
    }

    /// `value.name`, read and not called, where `value` is no record: a list,
    /// a text, a map and a set have a `len`, and no value of these types has
    /// any other field. `None` where `recv` is not one of them.
    fn member_of_a_value(&mut self, recv: &Ty, name: &Symbol, span: Span) -> Option<Ty> {
        let methods = self.method_names(recv).or(match recv {
            Ty::Bool | Ty::Duration | Ty::Angle => Some(Cow::Borrowed(&[][..])),
            _ => None,
        })?;
        let has_len = matches!(recv, Ty::List(_) | Ty::Str | Ty::Map(..) | Ty::Set(_));
        if has_len && name.as_str() == "len" {
            return Some(Ty::Int);
        }
        // The member's span runs from the receiver to the end of the name; the
        // diagnostic points at the name alone.
        let len = u32::try_from(name.as_str().len()).unwrap_or(0);
        let span = Span::new(span.end.saturating_sub(len).max(span.start), span.end);
        self.errors.push(if methods.contains(&name.as_str()) {
            CompileError::MethodNotCalled {
                span,
                recv_ty: ty_name(recv),
                name: name.as_str().to_string(),
            }
        } else {
            let fields: &[&str] = if has_len { &["len"] } else { &[] };
            CompileError::UnknownField {
                span,
                record: ty_name(recv),
                name: name.as_str().to_string(),
                hint: crate::util::closest_match(name.as_str(), fields.iter().copied())
                    .map(str::to_string),
            }
        });
        Some(Ty::Unknown)
    }

    /// Checks a method call against a `List` or `Str` receiver (RFC-0027 §4):
    /// unknown methods are `UnknownMethod`; `map`/`filter` lambdas must be pure
    /// (`EffectInPureLambda`) and a `filter` predicate must be `Bool`
    /// (`PredicateNotBool`). A call on the handle of a built-in capability is
    /// checked for the method and for how many arguments it takes. Any other
    /// receiver (or `Unknown`) stays lenient.
    fn check_method(
        &mut self,
        recv: &Ty,
        name: &Symbol,
        span: Span,
        args: &[crate::parser::ast::Arg],
    ) -> Ty {
        if matches!(name.as_str(), PUT_ITEM | CHANGE_ITEM) {
            return self.check_item_write(recv, name, span, args);
        }
        // The theme's tokens are values and none of them is called, so a call on
        // the theme itself (`t.toggle()`) would do nothing and say nothing.
        let theme = matches!(recv, Ty::Named(named) if named.as_str() == "Theme");
        let known = theme.then_some(Cow::Borrowed(&[][..]));
        if let Some(known) = known.or_else(|| self.method_names(recv)) {
            if !known.contains(&name.as_str()) {
                let hint = crate::util::closest_match(name.as_str(), known.iter().copied())
                    .map(str::to_string);
                // The member's span runs from the receiver to the end of the
                // name; the diagnostic points at the name alone.
                let len = u32::try_from(name.as_str().len()).unwrap_or(0);
                let span = Span::new(span.end.saturating_sub(len).max(span.start), span.end);
                self.errors.push(CompileError::UnknownMethod {
                    span,
                    recv_ty: ty_name(recv),
                    name: name.as_str().to_string(),
                    hint,
                });
            }
        }
        let of_capability = self
            .capability_methods(recv)
            .and_then(|methods| methods.iter().find(|m| m.name == name.as_str()));
        if let Some(method) = of_capability {
            let expected = args.len().clamp(method.least, method.most);
            if expected != args.len() {
                self.errors.push(CompileError::ArityMismatch {
                    span,
                    name: method.name.to_string(),
                    expected,
                    found: args.len(),
                });
            }
        }
        // Lambda-bearing methods: purity + (for filter and find) a Bool
        // predicate. `reduce` takes its lambda second, after the initial value.
        let lambda_at = match name.as_str() {
            "map" | "filter" | "sortBy" | "find" | "any" | "all" | "count" | "flatMap"
            | "groupBy" => Some(0),
            "reduce" => Some(1),
            _ => None,
        };
        let mut lambda_body_ty = None;
        if let Some(at) = lambda_at {
            if let Some(Expr::Lambda {
                params,
                types,
                body,
                ..
            }) = args.get(at).map(|a| &a.value)
            {
                for written in types.iter().flatten() {
                    self.check_type_names(written);
                }
                if let Some(eff) = effect_span(body) {
                    self.errors
                        .push(CompileError::EffectInPureLambda { span: eff });
                }
                let expected = if name.as_str() == "reduce" { 2 } else { 1 };
                if params.len() != expected {
                    self.errors.push(CompileError::ArityMismatch {
                        span: args[at].value.span(),
                        name: name.as_str().to_string(),
                        expected,
                        found: params.len(),
                    });
                }
                // The item of a list of scalars or records is of that type.
                let item = match recv {
                    Ty::List(item)
                        if matches!(
                            **item,
                            Ty::Int
                                | Ty::Float
                                | Ty::Str
                                | Ty::Bool
                                | Ty::Color
                                | Ty::Duration
                                | Ty::Angle
                                | Ty::Shape(_)
                                | Ty::Named(_)
                        ) =>
                    {
                        (**item).clone()
                    }
                    _ => Ty::Unknown,
                };
                let bound: Vec<Ty> = (0..params.len())
                    .map(|i| {
                        let given = if i + 1 == expected {
                            item.clone()
                        } else {
                            Ty::Unknown
                        };
                        match types.get(i).and_then(Option::as_ref) {
                            Some(written) => {
                                self.written_param(written, given, args[at].value.span())
                            }
                            None => given,
                        }
                    })
                    .collect();
                let mark = self.undo.len();
                for (p, ty) in params.iter().zip(bound) {
                    self.bind(p.clone(), ty);
                }
                let bt = self.value(body);
                self.leave(mark);
                if matches!(name.as_str(), "filter" | "find" | "any" | "all" | "count")
                    && is_concrete(&bt)
                    && bt != Ty::Bool
                {
                    self.errors
                        .push(CompileError::PredicateNotBool { span: body.span() });
                }
                lambda_body_ty = Some(bt);
            }
        }
        if matches!(
            (recv, name.as_str()),
            (Ty::Set(_), "union" | "intersection" | "difference")
        ) && args.len() != 1
        {
            self.errors.push(CompileError::ArityMismatch {
                span,
                name: name.as_str().to_string(),
                expected: 1,
                found: args.len(),
            });
        }
        let mut first_arg_ty: Option<Ty> = None;
        for (i, arg) in args.iter().enumerate() {
            if Some(i) == lambda_at && lambda_body_ty.is_some() {
                continue;
            }
            if arg.name.is_some() {
                self.word(&arg.value);
            } else {
                let found = self.check_expr(&arg.value);
                if i == 0 {
                    first_arg_ty = Some(found.clone());
                }
                // `push` adds an item, which has to be one the list holds.
                if let (Ty::List(item), "push", 0) = (recv, name.as_str(), i) {
                    self.must_fit_expr(item, &arg.value, &found, arg.value.span());
                }
                // A map is given keys and values of its types, a set items of
                // its own (or another set of its type for set operations).
                match (recv, name.as_str(), i) {
                    (Ty::Map(key, _), "set" | "remove", 0) => {
                        self.must_fit(key, &found, arg.value.span());
                    }
                    (Ty::Map(_, value), "set", 1) => {
                        self.must_fit_expr(value, &arg.value, &found, arg.value.span());
                    }
                    (Ty::Set(item), "add" | "remove" | "contains", 0) => {
                        self.must_fit_expr(item, &arg.value, &found, arg.value.span());
                    }
                    (Ty::Set(_), "union" | "intersection" | "difference", 0) => {
                        self.must_fit_expr(recv, &arg.value, &found, arg.value.span());
                    }
                    (Ty::List(item), "contains" | "indexOf", 0)
                        if typed_units(arg.value.span()) =>
                    {
                        self.must_fit_expr(item, &arg.value, &found, arg.value.span());
                    }
                    (Ty::List(_), "join", 0)
                    | (Ty::Str, "contains" | "startsWith" | "endsWith" | "split" | "indexOf", 0)
                    | (Ty::Str, "replace", 0 | 1)
                        if typed_units(arg.value.span()) =>
                    {
                        self.must_fit_expr(&Ty::Str, &arg.value, &found, arg.value.span());
                    }
                    (Ty::Int | Ty::Float, "min" | "max" | "atan2", 0)
                    | (Ty::Color | Ty::Int, "alpha" | "lighten" | "darken", 0)
                    | (Ty::Color | Ty::Int, "mix", 1)
                        if typed_units(arg.value.span()) =>
                    {
                        self.must_fit_expr(&Ty::Float, &arg.value, &found, arg.value.span());
                    }
                    (Ty::Color | Ty::Int, "mix", 0) if typed_units(arg.value.span()) => {
                        self.must_fit_expr(&Ty::Color, &arg.value, &found, arg.value.span());
                    }
                    _ => {}
                }
                // `insertAt` and `updateAt` put an item the list holds.
                if let (Ty::List(item), "insertAt" | "updateAt", 1) = (recv, name.as_str(), i) {
                    self.must_fit_expr(item, &arg.value, &found, arg.value.span());
                }
                // An item is found, and a list or text cut, by a whole number.
                let needs_int = matches!(
                    (recv, name.as_str(), i),
                    (
                        Ty::List(_),
                        "get" | "insertAt" | "updateAt" | "take" | "skip" | "chunk",
                        0
                    )
                ) || (typed_units(arg.value.span())
                    && matches!(
                        (recv, name.as_str(), i),
                        (Ty::List(_), "removeAt", 0) | (Ty::List(_) | Ty::Str, "slice", 0 | 1)
                    ));
                if needs_int && is_concrete(&found) && found != Ty::Int {
                    self.errors.push(CompileError::TypeMismatch {
                        span: arg.value.span(),
                        op: "[]".to_string(),
                        lhs_ty: ty_name(recv),
                        rhs_ty: ty_name(&found),
                    });
                }
            }
        }
        match (recv, name.as_str()) {
            (Ty::Set(item), "union" | "intersection" | "difference") => {
                if **item == Ty::Unknown {
                    if let Some(Ty::Set(other)) = first_arg_ty {
                        Ty::Set(other)
                    } else {
                        recv.clone()
                    }
                } else {
                    recv.clone()
                }
            }
            (Ty::Map(..), "set" | "remove")
            | (Ty::Set(_), "add" | "remove")
            | (Ty::Color, "alpha" | "mix" | "lighten" | "darken")
            | (
                Ty::List(_),
                "push" | "removeAt" | "filter" | "slice" | "sort" | "sortBy" | "reverse"
                | "insertAt" | "updateAt" | "take" | "skip" | "unique",
            )
            | (Ty::Int | Ty::Float, "abs") => recv.clone(),
            // `xs.get(i)` is the item, or nothing past the end: a `T?`, where
            // `xs[i]` is a `T`.
            (Ty::List(item), "get" | "first" | "last") => Ty::Optional(item.clone()),
            // The items added up: a list of numbers has a sum.
            (Ty::List(item), "sum") => {
                if is_concrete(item) && !matches!(**item, Ty::Int | Ty::Float) {
                    self.errors.push(CompileError::TypeMismatch {
                        span,
                        op: "sum".to_string(),
                        lhs_ty: ty_name(recv),
                        rhs_ty: "a list of numbers".to_string(),
                    });
                    Ty::Unknown
                } else {
                    (**item).clone()
                }
            }
            (Ty::List(_), "count")
            | (Ty::List(_) | Ty::Str, "indexOf")
            | (Ty::Int, "alpha" | "mix" | "lighten" | "darken")
            | (Ty::Str, "toInt")
            | (Ty::Float, "round" | "floor" | "ceil") => Ty::Int,
            // Text read as a number may be nothing, which `??` defaults; the
            // checker has no optional type, so (as for `find`) it is the type
            // it is when it is a value (RFC-0048 §5).
            (Ty::Str | Ty::Int, "toFloat")
            | (Ty::Int | Ty::Float, "sin" | "cos" | "sqrt" | "atan2") => Ty::Float,
            (Ty::Int | Ty::Float, "min" | "max") => {
                let other = first_arg_ty.unwrap_or(Ty::Unknown);
                if matches!(other, Ty::Int | Ty::Float) {
                    join_numeric(recv, &other)
                } else {
                    recv.clone()
                }
            }
            (
                Ty::Str,
                "slice" | "urlEncoded" | "formatDate" | "trim" | "toLower" | "toUpper" | "replace",
            )
            | (Ty::List(_), "join") => Ty::Str,
            (Ty::Str, "split") => Ty::List(Box::new(Ty::Str)),
            (Ty::List(_), "any" | "all")
            | (Ty::List(_) | Ty::Set(_) | Ty::Str, "contains")
            | (Ty::Str, "startsWith" | "endsWith") => Ty::Bool,
            (Ty::List(_), "map") => Ty::List(Box::new(lambda_body_ty.unwrap_or(Ty::Unknown))),
            // The lists the lambda gives, one after another.
            (Ty::List(_), "flatMap") => match lambda_body_ty {
                Some(Ty::List(inner)) => Ty::List(inner),
                Some(other) if is_concrete(&other) => Ty::List(Box::new(other)),
                _ => Ty::List(Box::new(Ty::Unknown)),
            },
            // Each key the lambda gives, to the items it gave it for.
            (Ty::List(_), "groupBy") => Ty::Map(
                Box::new(lambda_body_ty.unwrap_or(Ty::Unknown)),
                Box::new(recv.clone()),
            ),
            (Ty::List(_), "chunk") => Ty::List(Box::new(recv.clone())),
            (Ty::List(item), "enumerate") => Ty::List(Box::new(Ty::Shape(vec![
                (Symbol::intern("index"), Ty::Int),
                (Symbol::intern("item"), (**item).clone()),
            ]))),
            (Ty::List(item), "zip") => {
                let other = args
                    .first()
                    .map_or(Ty::Unknown, |a| self.infer_expr(&a.value));
                let second = match other {
                    Ty::List(inner) => *inner,
                    _ => Ty::Unknown,
                };
                Ty::List(Box::new(Ty::Shape(vec![
                    (Symbol::intern("first"), (**item).clone()),
                    (Symbol::intern("second"), second),
                ])))
            }
            (Ty::Map(key, _), "keys") => Ty::List(key.clone()),
            (Ty::Map(_, value), "values") => Ty::List(value.clone()),
            _ => Ty::Unknown,
        }
    }

    /// Checks the write of an item, `xs[i] = v` or `m[k] = v`: a list takes it
    /// as `updateAt` would and a map as `set` would, and nothing else that is
    /// known has items to write. Only a list's item can be written into,
    /// `xs[i] += 1`.
    fn check_item_write(
        &mut self,
        recv: &Ty,
        name: &Symbol,
        span: Span,
        args: &[crate::parser::ast::Arg],
    ) -> Ty {
        let method = match recv {
            Ty::Map(..) if name.as_str() == PUT_ITEM => "set",
            // A key may not be there, so there may be nothing to change.
            Ty::Map(..) => {
                for arg in args {
                    self.check_expr(&arg.value);
                }
                // What is read back from under the key, to be added to or
                // written into, is that same nothing: one fault.
                self.errors.retain(|e| match e {
                    CompileError::TypeMismatch { span: at, op, .. } => {
                        *at != span || !matches!(op.as_str(), "+" | "-")
                    }
                    CompileError::NoneNotHandled { span: at, .. } => *at != span,
                    _ => true,
                });
                self.errors.push(CompileError::TypeMismatch {
                    span,
                    op: CHANGE_ITEM.to_string(),
                    lhs_ty: ty_name(recv),
                    rhs_ty: ty_name(recv),
                });
                return recv.clone();
            }
            Ty::Set(_)
            | Ty::Str
            | Ty::Int
            | Ty::Float
            | Ty::Bool
            | Ty::Color
            | Ty::Duration
            | Ty::Angle => {
                for (i, arg) in args.iter().enumerate() {
                    let found = self.check_expr(&arg.value);
                    if i == 0 {
                        self.errors.push(CompileError::TypeMismatch {
                            span: arg.value.span(),
                            op: PUT_ITEM.to_string(),
                            lhs_ty: ty_name(recv),
                            rhs_ty: ty_name(&found),
                        });
                    }
                }
                return recv.clone();
            }
            _ => "updateAt",
        };
        self.check_method(recv, &Symbol::intern(method), span, args)
    }

    /// Checks a binary operator's operand types (RFC-0027 §1), emitting
    /// `TypeMismatch` on a concrete-incompatible pair, and returns the result
    /// type.
    fn check_binary(&mut self, op: BinOp, l: &Ty, r: &Ty, span: Span) -> Ty {
        // Unknown on either side ⇒ stay lenient.
        let both_concrete = is_concrete(l) && is_concrete(r);
        let numeric = |t: &Ty| matches!(t, Ty::Int | Ty::Float);
        let mismatch = |s: &mut Self| {
            s.errors.push(CompileError::TypeMismatch {
                span,
                op: op_str(op).to_string(),
                lhs_ty: ty_name(l),
                rhs_ty: ty_name(r),
            });
        };
        // A colour, a duration and an angle have their own arithmetic: a
        // duration adds to a duration and is scaled by a number, and a colour
        // has none.
        let unit = |t: &Ty| matches!(t, Ty::Color | Ty::Duration | Ty::Angle);
        if (unit(l) || unit(r))
            && matches!(
                op,
                BinOp::Add
                    | BinOp::Sub
                    | BinOp::Mul
                    | BinOp::Div
                    | BinOp::Rem
                    | BinOp::Lt
                    | BinOp::Le
                    | BinOp::Gt
                    | BinOp::Ge
            )
        {
            if !both_concrete {
                return Ty::Unknown;
            }
            let number = |t: &Ty| matches!(t, Ty::Int | Ty::Float);
            let result = match (op, l, r) {
                (BinOp::Add | BinOp::Sub, Ty::Duration, Ty::Duration) => Some(Ty::Duration),
                (BinOp::Add | BinOp::Sub, Ty::Angle, Ty::Angle) => Some(Ty::Angle),
                (BinOp::Mul, Ty::Duration, n) | (BinOp::Mul, n, Ty::Duration) if number(n) => {
                    Some(Ty::Duration)
                }
                (BinOp::Mul, Ty::Angle, n) | (BinOp::Mul, n, Ty::Angle) if number(n) => {
                    Some(Ty::Angle)
                }
                (BinOp::Div, Ty::Duration, n) if number(n) => Some(Ty::Duration),
                (BinOp::Div, Ty::Angle, n) if number(n) => Some(Ty::Angle),
                (BinOp::Div, Ty::Duration, Ty::Duration) | (BinOp::Div, Ty::Angle, Ty::Angle) => {
                    Some(Ty::Float)
                }
                (BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, Ty::Duration, Ty::Duration)
                | (BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, Ty::Angle, Ty::Angle) => {
                    Some(Ty::Bool)
                }
                _ => None,
            };
            return result.unwrap_or_else(|| {
                mismatch(self);
                Ty::Unknown
            });
        }
        match op {
            BinOp::And | BinOp::Or => Ty::Bool,
            BinOp::Otherwise if matches!(l, Ty::Optional(_)) => self.defaulted(l, r, span),
            // Whichever side is known; when both are, they must agree.
            BinOp::Otherwise => {
                if typed_units(span) {
                    if self.is_judged(l, span)
                        && self.is_judged(r, span)
                        && !(self.assignable_ty(l, r, span) || self.assignable_ty(r, l, span))
                    {
                        mismatch(self);
                    }
                } else {
                    let scalar = |t: &Ty| matches!(t, Ty::Int | Ty::Float | Ty::Str | Ty::Bool);
                    if scalar(l) && scalar(r) && l != r && !(numeric(l) && numeric(r)) {
                        mismatch(self);
                    }
                }
                if is_concrete(l) { l.clone() } else { r.clone() }
            }
            BinOp::Eq | BinOp::Ne => {
                if both_concrete && !eq_compatible(l, r) {
                    mismatch(self);
                }
                Ty::Bool
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let ok = (numeric(l) && numeric(r)) || (*l == Ty::Str && *r == Ty::Str);
                if both_concrete && !ok {
                    mismatch(self);
                }
                Ty::Bool
            }
            BinOp::Add => {
                if numeric(l) && numeric(r) {
                    join_numeric(l, r)
                } else if *l == Ty::Str || *r == Ty::Str {
                    // `Str + scalar`; `Str + List` is a mismatch.
                    if both_concrete && (matches!(l, Ty::List(_)) || matches!(r, Ty::List(_))) {
                        mismatch(self);
                    }
                    Ty::Str
                } else if let (Ty::List(first), Ty::List(second)) = (l, r) {
                    // Before 2027 the items of the second list were not looked
                    // at, and the result was said to be of the first one's type.
                    if !typed_units(span) {
                        l.clone()
                    } else if !is_concrete(first) {
                        r.clone()
                    } else if self.assignable_ty(first, second, span) {
                        l.clone()
                    } else if self.assignable_ty(second, first, span) {
                        r.clone()
                    } else {
                        if self.is_judged(first, span) && self.is_judged(second, span) {
                            mismatch(self);
                        }
                        Ty::Unknown
                    }
                } else {
                    if both_concrete {
                        mismatch(self);
                    }
                    Ty::Unknown
                }
            }
            BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                if both_concrete && !(numeric(l) && numeric(r)) {
                    mismatch(self);
                }
                join_numeric(l, r)
            }
            // Whole numbers: `0..2.5` has no last one to stop at.
            BinOp::Range => {
                if both_concrete && !(*l == Ty::Int && *r == Ty::Int) {
                    mismatch(self);
                }
                Ty::List(Box::new(Ty::Int))
            }
        }
    }

    /// The types of the two sides of a `+`, where one is a list that holds
    /// records and the other writes some in a literal: those are judged field
    /// by field against the type the first has, and then are of it.
    fn joined_records(&mut self, lhs: &Expr, l: Ty, rhs: &Expr, r: Ty) -> (Ty, Ty) {
        if matches!(l, Ty::List(_)) && self.writes_records(&l, rhs) {
            self.fit_quietly(&l, rhs);
            (l.clone(), l)
        } else if matches!(r, Ty::List(_)) && self.writes_records(&r, lhs) {
            self.fit_quietly(&r, lhs);
            (r.clone(), r)
        } else {
            (l, r)
        }
    }

    /// The type of `l ?? r` where `l` is an optional the checker knows to be
    /// one: what it holds, or the default. It may still be nothing when the
    /// default may.
    fn defaulted(&mut self, l: &Ty, r: &Ty, span: Span) -> Ty {
        let held = |t: &Ty| match t {
            Ty::Optional(inner) => (**inner).clone(),
            other => other.clone(),
        };
        let (wanted, fallback) = (held(l), held(r));
        let numeric = |t: &Ty| matches!(t, Ty::Int | Ty::Float);
        let value = if !is_concrete(&wanted) {
            fallback
        } else if !is_concrete(&fallback) {
            wanted
        } else if numeric(&wanted) && numeric(&fallback) {
            join_numeric(&wanted, &fallback)
        } else if self.assignable_ty(&wanted, &fallback, span)
            || (!typed_units(span) && matches!((&wanted, &fallback), (Ty::Named(_), Ty::Shape(_))))
        {
            wanted
        } else if self.assignable_ty(&fallback, &wanted, span) {
            fallback
        } else {
            // Before 2027 a default of another type than what the optional
            // holds was let through, and gave whichever of the two there was.
            if typed_units(span) && self.is_judged(&wanted, span) && self.is_judged(&fallback, span)
            {
                self.errors.push(CompileError::TypeMismatch {
                    span,
                    op: op_str(BinOp::Otherwise).to_string(),
                    lhs_ty: ty_name(l),
                    rhs_ty: ty_name(r),
                });
            }
            Ty::Unknown
        };
        match r {
            Ty::Optional(_) if is_concrete(&value) => Ty::Optional(Box::new(value)),
            _ => value,
        }
    }

    /// Notes what `value`, written where `declared` is wanted, is given when
    /// it is a lambda and `declared` an `Fn(…)`.
    fn expect_lambda(&mut self, value: &Expr, declared: &Ty) {
        let declared = match declared {
            Ty::Optional(inner) => inner,
            other => other,
        };
        if let (Expr::Lambda { span, .. }, Ty::Fn(params, _)) = (value, declared) {
            self.given.insert((span.start, span.end), params.clone());
        }
    }

    /// Checks a lambda written where nothing says more about it than its own
    /// parameters, or the `Fn(…)` noted by [`Self::expect_lambda`]. A
    /// parameter with a written type is of it inside the body, and one without
    /// takes the one the `Fn(…)` gives it.
    fn check_lambda(&mut self, params: &[Symbol], types: &[Option<Type>], body: &Expr, span: Span) {
        let given = self.given.remove(&(span.start, span.end));
        let bound: Vec<(Ty, Ty)> = (0..params.len())
            .map(|i| {
                if let Some(written) = types.get(i).and_then(Option::as_ref) {
                    let ty = self.resolve_written(written);
                    return (ty.clone(), ty);
                }
                let ty = given
                    .as_ref()
                    .and_then(|given| given.get(i))
                    .filter(|ty| !self.is_type_var(ty))
                    .map_or(Ty::Unknown, |ty| seen_at(ty.clone(), span));
                (Ty::Unknown, ty)
            })
            .collect();
        let within = |s: &mut Self, typed: bool| {
            let mark = s.undo.len();
            for (name, (written, full)) in params.iter().zip(&bound) {
                s.bind(name.clone(), if typed { full } else { written }.clone());
            }
            s.value(body);
            s.leave(mark);
        };
        if fields_judged(span) || bound.iter().all(|(written, full)| written == full) {
            within(self, true);
            return;
        }
        // Before 2027 what an `Fn(…)` says of a parameter only tells of a field
        // its record does not have, which never had a value.
        let before = self.errors.len();
        within(self, true);
        let unknown: Vec<CompileError> = self
            .errors
            .split_off(before)
            .into_iter()
            .filter(|e| matches!(e, CompileError::UnknownField { .. }))
            .collect();
        within(self, false);
        for error in unknown {
            if !self.errors.contains(&error) {
                self.errors.push(error);
            }
        }
    }

    /// Whether `ty` names a type parameter of a generic `fn`.
    fn is_type_var(&self, ty: &Ty) -> bool {
        matches!(ty, Ty::Named(name) if self.generics.values().any(|vars| vars.contains(name)))
    }

    fn infer_array(&mut self, elems: &[Expr], span: Span) -> Ty {
        if elems.is_empty() {
            self.errors.push(CompileError::CannotInfer { span });
            return Ty::Unknown;
        }
        let checked: Vec<Ty> = elems.iter().map(|e| self.check_expr(e)).collect();
        let mut element_ty: Option<Ty> = None;
        for (e, checked) in elems.iter().zip(checked) {
            let t = match (self.infer_expr(e), checked) {
                (Ty::Unknown, known @ (Ty::Shape(_) | Ty::Color | Ty::Duration | Ty::Angle)) => {
                    known
                }
                (t, _) => t,
            };
            if t == Ty::Unknown {
                // Can't confirm homogeneity from an unknown element; stay lenient.
                continue;
            }
            match &element_ty {
                None => element_ty = Some(t),
                Some(prev) if *prev == t => {}
                Some(_) => {
                    // Heterogeneous concrete types ⇒ require an annotation.
                    self.errors.push(CompileError::CannotInfer { span });
                    return Ty::Unknown;
                }
            }
        }
        element_ty.map_or(Ty::Unknown, |t| Ty::List(Box::new(t)))
    }

    fn infer_expr(&self, expr: &Expr) -> Ty {
        match expr {
            Expr::IntLit(..) => Ty::Int,
            Expr::FloatLit(..) => Ty::Float,
            Expr::StrLit(..) => Ty::Str,
            Expr::DurationLit(_, span) if typed_units(*span) => Ty::Duration,
            Expr::AngleLit(_, span) if typed_units(*span) => Ty::Angle,
            Expr::Ident(sym, _) => {
                // `true` / `false` are contextual boolean literals (the grammar
                // has no bool token; they lex as identifiers).
                if sym.as_str() == "true" || sym.as_str() == "false" {
                    Ty::Bool
                } else {
                    self.env
                        .get(sym)
                        .or_else(|| self.consts.get(sym))
                        .cloned()
                        .unwrap_or(Ty::Unknown)
                }
            }
            Expr::Call { callee, .. } => match callee.as_ref() {
                // A call to a named `fn` resolves to its declared return type.
                Expr::Ident(name, _) => {
                    self.fns.get(name).cloned().flatten().unwrap_or_else(|| {
                        if matches!(name.as_str(), "now" | "nowUtc") && !self.knows(name) {
                            Ty::Str
                        } else {
                            Ty::Unknown
                        }
                    })
                }
                // Method calls need a catalog Phase 2 does not have.
                _ => Ty::Unknown,
            },
            // Member access needs controller metadata (not modeled in Phase 2).
            _ => Ty::Unknown,
        }
    }

    /// Maps a syntactic [`Type`] to a [`Ty`], enforcing that `Text` is not a
    /// type and normalizing the known scalar/`List`/`Fn` forms.
    /// [`Self::resolve_type`] for a type the program wrote down (an
    /// annotation, a parameter, a field): every name in it has to be one.
    fn resolve_written(&mut self, ty: &Type) -> Ty {
        self.check_type_names(ty);
        self.resolve_type(ty)
    }

    /// Reports each name in `ty` that is not a type: not built in, and not a
    /// `type`, `enum` or `context` of the program. A name with a `.` is
    /// another package's, and the resolver has already answered for it.
    fn check_type_names(&mut self, ty: &Type) {
        match ty {
            Type::Named { name, args, span } => {
                let text = name.as_str();
                let known = matches!(
                    text,
                    "Int"
                        | "Float"
                        | "Str"
                        | "Bool"
                        | "Color"
                        | "List"
                        | "Map"
                        | "Set"
                        | "Slot"
                        | "Fn"
                        | "Text"
                        | "Screen"
                        | "Window"
                        | "MemoryPressure"
                ) || (typed_units(*span) && matches!(text, "Duration" | "Angle"))
                    || text.contains('.')
                    || self.type_names.contains(name)
                    || self.type_vars.contains(name);
                if !known {
                    let hint = crate::util::closest_match(
                        text,
                        ["Int", "Float", "Str", "Bool", "List"]
                            .into_iter()
                            .chain(self.type_names.iter().map(Symbol::as_str)),
                    )
                    .map(str::to_string);
                    self.errors.push(CompileError::UnknownType {
                        span: *span,
                        name: text.to_string(),
                        hint,
                    });
                }
                for arg in args {
                    self.check_type_names(arg);
                }
            }
            Type::Optional { inner, .. } => self.check_type_names(inner),
            Type::Function { params, ret, .. } => {
                for param in params {
                    self.check_type_names(param);
                }
                if let Some(ret) = ret {
                    self.check_type_names(ret);
                }
            }
        }
    }

    fn resolve_type(&mut self, ty: &Type) -> Ty {
        match ty {
            Type::Named { name, args, span } => {
                if name.as_str() == "Text" {
                    self.errors
                        .push(CompileError::TextUsedAsType { span: *span });
                    return Ty::Unknown;
                }
                match name.as_str() {
                    "Color" if typed_units(*span) => Ty::Color,
                    "Duration" if typed_units(*span) => Ty::Duration,
                    "Angle" if typed_units(*span) => Ty::Angle,
                    // A colour is an integer (RFC-0065 writes `Color?`).
                    "Int" | "Color" => Ty::Int,
                    "Float" => Ty::Float,
                    "Str" => Ty::Str,
                    "Bool" => Ty::Bool,
                    "List" => {
                        let inner = args.first().map_or(Ty::Unknown, |a| self.resolve_type(a));
                        Ty::List(Box::new(inner))
                    }
                    "Map" => {
                        let key = args.first().map_or(Ty::Unknown, |a| self.resolve_type(a));
                        let value = args.get(1).map_or(Ty::Unknown, |a| self.resolve_type(a));
                        Ty::Map(Box::new(key), Box::new(value))
                    }
                    "Set" => {
                        let inner = args.first().map_or(Ty::Unknown, |a| self.resolve_type(a));
                        Ty::Set(Box::new(inner))
                    }
                    _ => {
                        // Still recurse into args to catch a nested `Text`.
                        for a in args {
                            let _ = self.resolve_type(a);
                        }
                        Ty::Named(name.clone())
                    }
                }
            }
            Type::Optional { inner, .. } => Ty::Optional(Box::new(self.resolve_type(inner))),
            Type::Function { params, ret, .. } => {
                let params = params.iter().map(|p| self.resolve_type(p)).collect();
                let ret = ret.as_ref().map(|r| Box::new(self.resolve_type(r)));
                Ty::Fn(params, ret)
            }
        }
    }

    /// Reports a value that is surely no number where a curve takes one
    /// (`anim.spring(stiffness: name)`).
    fn check_curve_numbers(&mut self, curve: &Expr) {
        let Expr::Call { callee, args, .. } = curve else {
            return;
        };
        if !matches!(callee.as_ref(), Expr::Member { base, .. }
            if matches!(base.as_ref(), Expr::Ident(name, _) if name.as_str() == "anim"))
        {
            return;
        }
        for arg in args {
            let takes_a_number = arg.name.as_ref().is_some_and(|name| {
                matches!(
                    name.as_str(),
                    "stiffness" | "damping" | "damping_ratio" | "initial_velocity" | "duration"
                )
            });
            // One written wrong is told where the curve is read.
            if !takes_a_number || matches!(arg.value, Expr::StrLit(..)) {
                continue;
            }
            let found = self.silent_type(&arg.value);
            if is_concrete(&found) && !matches!(found, Ty::Int | Ty::Float) {
                self.errors.push(CompileError::AttributeTypeMismatch {
                    span: arg.value.span(),
                    expected: format!("a number, and this is `{}`", ty_name(&found)),
                });
            }
        }
    }

    /// The type `expr` has, without keeping any diagnostic or metadata that
    /// checking it again would add (it was checked where it is written).
    fn silent_type(&mut self, expr: &Expr) -> Ty {
        let errors = self.errors.len();
        let map_loops = self.map_loops.len();
        let decimal = self.decimal.len();
        let whole = self.whole.len();
        let exhaustive = self.exhaustive_matches.len();
        let shown = self.shown.len();
        let nothings = self.nothings.len();
        let ty = self.check_expr(expr);
        self.errors.truncate(errors);
        self.map_loops.truncate(map_loops);
        self.decimal.truncate(decimal);
        self.whole.truncate(whole);
        self.exhaustive_matches.truncate(exhaustive);
        self.shown.truncate(shown);
        self.nothings.truncate(nothings);
        ty
    }

    /// Whether `name` is a type the program declares (`type`, `enum`,
    /// `context`, `store`) or a built-in record (`Window`, `Screen`, …), and
    /// not a type parameter of the generic `fn` currently being checked.
    fn is_declared(&self, name: &Symbol) -> bool {
        !self.type_vars.contains(name)
            && (self.records.contains_key(name)
                || self.enums.contains_key(name)
                || event_record_fields(name.as_str()).is_some())
    }

    /// Whether `t` is a type the checker judges a value against at `at`:
    /// scalars and collections of them in every edition, and from 2027
    /// declared records, enums, record literal shapes and optional items.
    fn is_judged(&self, t: &Ty, at: Span) -> bool {
        match t {
            Ty::Int | Ty::Float | Ty::Str | Ty::Bool | Ty::Color | Ty::Duration | Ty::Angle => true,
            Ty::Named(name) => typed_units(at) && self.is_declared(name),
            Ty::Shape(_) => typed_units(at),
            Ty::List(item) | Ty::Set(item) => {
                self.is_judged(item, at)
                    || **item == Ty::Unknown
                    || (typed_units(at)
                        && matches!(item.as_ref(), Ty::Optional(inner) if self.is_judged(inner, at)))
            }
            Ty::Map(key, value) => {
                let ok = |part: &Ty| {
                    self.is_judged(part, at)
                        || *part == Ty::Unknown
                        || (typed_units(at)
                            && matches!(part, Ty::Optional(inner) if self.is_judged(inner, at)))
                };
                ok(key) && ok(value)
            }
            _ => false,
        }
    }

    /// Whether a value of type `found` may be where `expected` was written at
    /// `at`, as far as the checker can tell.
    fn fits_at(&self, expected: &Ty, found: &Ty, at: Span) -> bool {
        !self.is_judged(expected, at)
            || !is_concrete(found)
            || self.assignable_ty(expected, found, at)
    }

    /// Whether a value of type `found` may be given where `expected` is
    /// declared. What is not known is allowed, as everywhere in this check; an
    /// `Int` goes where a `Float` is wanted, and a record literal shape fits a
    /// declared record whose fields it satisfies.
    fn assignable_ty(&self, expected: &Ty, found: &Ty, at: Span) -> bool {
        match (expected, found) {
            (Ty::Unknown | Ty::Fn(..), _)
            | (_, Ty::Unknown | Ty::Fn(..))
            // A colour is a number written as one, and an angle a decimal.
            | (Ty::Float, Ty::Int | Ty::Angle)
            | (Ty::Color, Ty::Int)
            | (Ty::Int, Ty::Color)
            | (Ty::Angle, Ty::Float | Ty::Int) => true,
            (Ty::List(e), Ty::List(f))
            | (Ty::Set(e), Ty::Set(f))
            | (Ty::Optional(e), Ty::Optional(f)) => self.assignable_ty(e, f, at),
            (Ty::Optional(e), f) => self.assignable_ty(e, f, at),
            (Ty::Map(ke, ve), Ty::Map(kf, vf)) => {
                self.assignable_ty(ke, kf, at) && self.assignable_ty(ve, vf, at)
            }
            (Ty::Shape(e), Ty::Shape(f)) => {
                e.len() == f.len()
                    && e.iter()
                        .zip(f)
                        .all(|((en, et), (fn_, ft))| en == fn_ && self.assignable_ty(et, ft, at))
            }
            (Ty::Named(record), Ty::Shape(fields)) if self.records.contains_key(record) => {
                self.shape_fits_record(record, fields, at)
            }
            (Ty::Shape(fields), Ty::Named(record)) if self.records.contains_key(record) => {
                self.record_fits_shape(record, fields, at)
            }
            _ => expected == found,
        }
    }

    /// Whether a record literal with `fields` fits the declared record
    /// `record`: every written field is one `record` declares of an assignable
    /// type, and every required field of `record` is present.
    fn shape_fits_record(&self, record: &Symbol, fields: &[(Symbol, Ty)], at: Span) -> bool {
        let Some(declared) = self.records.get(record) else {
            return false;
        };
        for (name, found) in fields {
            let Some((_, ty)) = declared.iter().find(|(field, _)| field == name) else {
                if !self.replies.is_empty() {
                    continue;
                }
                return false;
            };
            let mut expected = seen_at(plain_ty(ty), at);
            if self.lacks(record, name) {
                expected = Ty::Optional(Box::new(expected));
            }
            if !self.assignable_ty(&expected, found, at) {
                return false;
            }
        }
        declared.iter().all(|(name, _)| {
            self.lacks(record, name) || fields.iter().any(|(field, _)| field == name)
        })
    }

    /// Where `found`, a reply, goes apart from `expected`, which it does not fit:
    /// the innermost type that is another, or that the reply lacks. The way
    /// there from the first record is added to `path`.
    fn misfit<'f>(
        &self,
        expected: &Ty,
        found: &'f Ty,
        at: Span,
        path: &mut String,
    ) -> (Ty, Option<&'f Ty>) {
        match (expected, found) {
            (Ty::Map(key, _), Ty::Map(held, _)) if !self.assignable_ty(key, held, at) => {
                (expected.to_owned(), Some(found))
            }
            (Ty::List(e), Ty::List(f))
            | (Ty::Set(e), Ty::Set(f))
            | (Ty::Map(_, e), Ty::Map(_, f)) => {
                if !path.is_empty() {
                    path.push_str("[]");
                }
                self.misfit(e, f, at, path)
            }
            (Ty::Optional(e), Ty::Optional(f)) => self.misfit(e, f, at, path),
            (Ty::Optional(e), f) => self.misfit(e, f, at, path),
            (Ty::Named(record), Ty::Shape(fields)) => {
                for (name, ty) in self.records.get(record).into_iter().flatten() {
                    let held = fields.iter().find(|(field, _)| field == name);
                    let mut wanted = seen_at(plain_ty(ty), at);
                    match held {
                        None if self.lacks(record, name) => continue,
                        Some((_, held)) => {
                            if self.lacks(record, name) {
                                wanted = Ty::Optional(Box::new(wanted));
                            }
                            if self.assignable_ty(&wanted, held, at) {
                                continue;
                            }
                        }
                        None => {}
                    }
                    if path.is_empty() {
                        path.push_str(record.as_str());
                    }
                    path.push('.');
                    path.push_str(name.as_str());
                    return match held {
                        Some((_, held)) => self.misfit(&wanted, held, at, path),
                        None => (wanted, None),
                    };
                }
                (Ty::Named(record.to_owned()), Some(found))
            }
            _ => (expected.to_owned(), Some(found)),
        }
    }

    /// Whether the declared record `record` has the fields of a literal shape.
    fn record_fits_shape(&self, record: &Symbol, fields: &[(Symbol, Ty)], at: Span) -> bool {
        let Some(declared) = self.records.get(record) else {
            return false;
        };
        if declared.len() != fields.len() {
            return false;
        }
        fields.iter().all(|(name, expected)| {
            declared
                .iter()
                .find(|(field, _)| field == name)
                .is_some_and(|(_, ty)| {
                    let mut found = seen_at(plain_ty(ty), at);
                    if self.lacks(record, name) {
                        found = Ty::Optional(Box::new(found));
                    }
                    self.assignable_ty(expected, &found, at)
                })
        })
    }

    /// Whether `found` fits `pattern`, a parameter's type that may name type
    /// parameters (`vars`): the first time one is met it is given the type of
    /// what was passed, and after that what is passed must be that type.
    fn unify(
        &self,
        pattern: &Ty,
        found: &Ty,
        vars: &[Symbol],
        subst: &mut HashMap<Symbol, Ty>,
        at: Span,
    ) -> bool {
        match (pattern, found) {
            (Ty::Named(var), found) if vars.contains(var) => {
                if !is_concrete(found) {
                    return true;
                }
                if let Some(held) = subst.get(var) {
                    return self.fits_at(held, found, at) || self.fits_at(found, held, at);
                }
                subst.insert(var.clone(), found.clone());
                true
            }
            (Ty::List(p), Ty::List(f)) | (Ty::Optional(p), Ty::Optional(f)) => {
                self.unify(p, f, vars, subst, at)
            }
            (Ty::Optional(p), found) => self.unify(p, found, vars, subst, at),
            _ => self.fits_at(pattern, found, at),
        }
    }

    /// Whether `t` is surely not a `Bool` at `at`: a number, a text, a list or
    /// a record literal, and from 2027 also a map, a set, a unit or a declared
    /// record or enum.
    fn is_not_a_bool_at(&self, t: &Ty, at: Span) -> bool {
        match t {
            Ty::Int | Ty::Float | Ty::Str | Ty::List(_) | Ty::Shape(_) => true,
            Ty::Map(..) | Ty::Set(_) | Ty::Color | Ty::Duration | Ty::Angle => typed_units(at),
            Ty::Named(name) => typed_units(at) && self.is_declared(name),
            _ => false,
        }
    }

    /// Whether `t` is surely not a list, map or set at `at`.
    fn is_not_a_list_at(&self, t: &Ty, at: Span) -> bool {
        match t {
            Ty::Int | Ty::Float | Ty::Str | Ty::Bool | Ty::Shape(_) => true,
            Ty::Color | Ty::Duration | Ty::Angle => typed_units(at),
            Ty::Named(name) => typed_units(at) && self.is_declared(name),
            _ => false,
        }
    }
}

/// Whether `value` is `[]`, a list that says nothing of what is in it.
fn is_empty_list(value: &Expr) -> bool {
    matches!(value, Expr::Array(items, _) if items.is_empty())
}

/// What gave `value`, for a message about it.
fn described(value: &Expr) -> String {
    match value {
        Expr::Call { callee, .. } => match callee.as_ref() {
            Expr::Ident(name, _) => format!("{}()", name.as_str()),
            Expr::Member { field, .. } => format!(".{}()", field.as_str()),
            Expr::OptionalMember { field, .. } => format!("?.{}()", field.as_str()),
            _ => "this call".to_string(),
        },
        Expr::OptionalMember { field, .. } => format!("?.{}", field.as_str()),
        Expr::Member { field, .. } => format!(".{}", field.as_str()),
        Expr::Index { .. } => "[…]".to_string(),
        _ => "this".to_string(),
    }
}

/// Where `value` may give the word `none`: itself, or an arm of the choice it
/// is.
fn nones_given(value: &Expr, out: &mut Vec<Span>) {
    match value {
        Expr::Ident(_, span) if is_none(value) => out.push(*span),
        Expr::Ternary { then, els, .. } => {
            nones_given(then, out);
            nones_given(els, out);
        }
        Expr::Match { arms, .. } => {
            for arm in arms {
                nones_given(&arm.body, out);
            }
        }
        Expr::Block(stmts, _) => {
            if let Some(last) = stmts.last() {
                nones_given(last, out);
            }
        }
        _ => {}
    }
}

/// Whether `e` is the word `none` (RFC-0062).
fn is_none(e: &Expr) -> bool {
    matches!(e, Expr::Ident(n, _) if n.as_str() == "none")
}

/// Whether `e` is empty braces `{}` (parsed as an empty action block, also
/// written for a record whose fields are all optional).
pub(crate) fn is_empty_braces(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Lambda { params, body, .. }
            if params.is_empty()
                && matches!(body.as_ref(), Expr::Block(stmts, _) if stmts.is_empty())
    )
}

/// Whether a parameter is declared `: Slot` (RFC-0062).
fn is_slot_param(p: &Param) -> bool {
    matches!(&p.ty, Some(Type::Named { name, .. }) if name.as_str() == "Slot")
}

/// The type a written [`Type`] names, without the checks `resolve_type` makes
/// (the declaration was checked where it was written).
fn plain_ty(ty: &Type) -> Ty {
    match ty {
        Type::Named { name, args, span } => match name.as_str() {
            "Color" if typed_units(*span) => Ty::Color,
            "Duration" if typed_units(*span) => Ty::Duration,
            "Angle" if typed_units(*span) => Ty::Angle,
            "Int" | "Color" => Ty::Int,
            "Float" => Ty::Float,
            "Str" => Ty::Str,
            "Bool" => Ty::Bool,
            "Text" => Ty::Unknown,
            "List" => Ty::List(Box::new(args.first().map_or(Ty::Unknown, plain_ty))),
            "Map" => Ty::Map(
                Box::new(args.first().map_or(Ty::Unknown, plain_ty)),
                Box::new(args.get(1).map_or(Ty::Unknown, plain_ty)),
            ),
            "Set" => Ty::Set(Box::new(args.first().map_or(Ty::Unknown, plain_ty))),
            _ => Ty::Named(name.clone()),
        },
        Type::Optional { inner, .. } => Ty::Optional(Box::new(plain_ty(inner))),
        Type::Function { params, ret, .. } => Ty::Fn(
            params.iter().map(plain_ty).collect(),
            ret.as_deref().map(|r| Box::new(plain_ty(r))),
        ),
    }
}

/// Whether two types are the same, a list's element included. An unknown
/// element is the same as any.
fn same_ty(a: &Ty, b: &Ty) -> bool {
    match (a, b) {
        (Ty::Unknown, _) | (_, Ty::Unknown) => true,
        (Ty::List(x), Ty::List(y)) | (Ty::Set(x), Ty::Set(y)) => same_ty(x, y),
        (Ty::Map(kx, vx), Ty::Map(ky, vy)) => same_ty(kx, ky) && same_ty(vx, vy),
        _ => a == b,
    }
}

/// `ty` with each type parameter in `subst` replaced by the type it was given.
fn substitute(ty: &Ty, subst: &HashMap<Symbol, Ty>) -> Ty {
    match ty {
        Ty::Named(var) => subst.get(var).cloned().unwrap_or_else(|| ty.clone()),
        Ty::List(inner) => Ty::List(Box::new(substitute(inner, subst))),
        Ty::Optional(inner) => Ty::Optional(Box::new(substitute(inner, subst))),
        other => other.clone(),
    }
}

/// Whether `ty` still names one of the type parameters `vars`.
fn mentions(ty: &Ty, vars: &[Symbol]) -> bool {
    match ty {
        Ty::Named(var) => vars.contains(var),
        Ty::List(inner) | Ty::Optional(inner) => mentions(inner, vars),
        _ => false,
    }
}

/// Whether a type is concrete enough to trigger a diagnostic (i.e. not
/// [`Ty::Unknown`], which the Dev interpreter resolves dynamically).
fn is_concrete(t: &Ty) -> bool {
    !matches!(t, Ty::Unknown)
}

/// The fields of a record with no name that a message shows: past these it says
/// how many more there are.
const SHOWN_FIELDS: usize = 6;

/// A short type name for `TypeMismatch`/`UnknownMethod` messages.
fn ty_name(t: &Ty) -> String {
    match t {
        Ty::Int => "Int".to_string(),
        Ty::Float => "Float".to_string(),
        Ty::Str => "Str".to_string(),
        Ty::Bool => "Bool".to_string(),
        Ty::List(e) => format!("List<{}>", ty_name(e)),
        Ty::Map(k, v) => format!("Map<{}, {}>", ty_name(k), ty_name(v)),
        Ty::Set(e) => format!("Set<{}>", ty_name(e)),
        Ty::Color => "Color".to_string(),
        Ty::Duration => "Duration".to_string(),
        Ty::Angle => "Angle".to_string(),
        Ty::Fn(..) => "Fn".to_string(),
        Ty::Optional(t) => format!("{}?", ty_name(t)),
        Ty::Named(n) => n.as_str().to_string(),
        Ty::Shape(fields) => {
            let mut inner: Vec<String> = fields
                .iter()
                .take(SHOWN_FIELDS)
                .map(|(name, ty)| format!("{}: {}", name.as_str(), ty_name(ty)))
                .collect();
            if let Some(more) = fields.len().checked_sub(SHOWN_FIELDS).filter(|n| *n > 0) {
                inner.push(format!("and {more} more"));
            }
            format!("{{ {} }}", inner.join(", "))
        }
        Ty::Unknown => "?".to_string(),
    }
}

/// The source spelling of a binary operator, for diagnostics.
fn op_str(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Rem => "%",
        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Le => "<=",
        BinOp::Gt => ">",
        BinOp::Ge => ">=",
        BinOp::And => "&&",
        BinOp::Or => "||",
        BinOp::Otherwise => "??",
        BinOp::Range => "..",
    }
}

/// Whether two concrete types may be compared with `==`/`!=` (RFC-0027 §1):
/// numeric↔numeric (promotion), or the same base kind. `List`/`Record`/named
/// values compare structurally, but only against their own kind.
fn eq_compatible(l: &Ty, r: &Ty) -> bool {
    let numeric = |t: &Ty| matches!(t, Ty::Int | Ty::Float);
    if numeric(l) && numeric(r) {
        return true;
    }
    match (l, r) {
        // A record literal is compared with a record, a literal or a declared one.
        (Ty::Str, Ty::Str)
        | (Ty::Bool, Ty::Bool)
        | (Ty::Shape(_), Ty::Shape(_) | Ty::Named(_))
        | (Ty::Named(_), Ty::Shape(_))
        | (Ty::Color, Ty::Color | Ty::Int)
        | (Ty::Int, Ty::Color)
        | (Ty::Duration, Ty::Duration)
        | (Ty::Angle, Ty::Angle | Ty::Float)
        | (Ty::Float, Ty::Angle) => true,
        (Ty::List(a), Ty::List(b)) | (Ty::Set(a), Ty::Set(b)) => {
            a == b || matches!(**a, Ty::Unknown) || matches!(**b, Ty::Unknown)
        }
        (Ty::Named(a), Ty::Named(b)) => a == b,
        (Ty::Map(ka, va), Ty::Map(kb, vb)) => {
            (ka == kb || matches!(**ka, Ty::Unknown) || matches!(**kb, Ty::Unknown))
                && (va == vb || matches!(**va, Ty::Unknown) || matches!(**vb, Ty::Unknown))
        }
        _ => false,
    }
}

/// The result type of numeric arithmetic: `Float` if either operand is `Float`,
/// else `Int` (falling back to `Unknown` if a side is non-numeric/unknown).
fn join_numeric(l: &Ty, r: &Ty) -> Ty {
    match (l, r) {
        (Ty::Float, _) | (_, Ty::Float) => Ty::Float,
        (Ty::Int, Ty::Int) => Ty::Int,
        _ => Ty::Unknown,
    }
}

/// Finds the span of the first side effect (an assignment or postfix mutation)
/// inside a collection lambda's body (RFC-0027 §5), or `None` if it is pure.
fn effect_span(expr: &Expr) -> Option<Span> {
    match expr {
        Expr::Assign { span, .. } | Expr::Postfix { span, .. } => Some(*span),
        Expr::Block(stmts, _) => stmts.iter().find_map(effect_span),
        Expr::Lambda { body, .. } => effect_span(body),
        Expr::Unary { rhs, .. } => effect_span(rhs),
        Expr::Binary { lhs, rhs, .. } => effect_span(lhs).or_else(|| effect_span(rhs)),
        Expr::Ternary {
            cond, then, els, ..
        } => effect_span(cond)
            .or_else(|| effect_span(then))
            .or_else(|| effect_span(els)),
        Expr::If {
            cond, then, els, ..
        } => effect_span(cond)
            .or_else(|| effect_span(then))
            .or_else(|| els.as_deref().and_then(effect_span)),
        Expr::Index { base, index, .. } => effect_span(base).or_else(|| effect_span(index)),
        Expr::Member { base, .. } => effect_span(base),
        Expr::Call { callee, args, .. } => {
            effect_span(callee).or_else(|| args.iter().find_map(|a| effect_span(&a.value)))
        }
        Expr::Record { fields, spread, .. } => spread
            .as_deref()
            .and_then(effect_span)
            .or_else(|| fields.iter().find_map(|(_, v)| effect_span(v))),
        _ => None,
    }
}

/// The chords the platform keeps for itself, with what keeps them
/// (RFC-0071 §1): an app never sees these, so a shortcut on one is dead.
fn reserved_shortcut(chord: &byard_core::KeyChord) -> Option<&'static str> {
    const RESERVED: &[(&str, &str)] = &[
        ("cmd+tab", "the window switcher"),
        ("alt+f4", "the window manager"),
        ("ctrl+alt+delete", "the system"),
    ];
    RESERVED.iter().find_map(|(written, owner)| {
        byard_core::KeyChord::parse(written)
            .ok()
            .filter(|reserved| reserved == chord)
            .map(|_| *owner)
    })
}

/// Collects the shortcuts of one view, warning on a repeated chord: at most
/// one of them can run, and which is not something the source shows.
fn collect_shortcuts(
    members: &[Member],
    seen: &mut Vec<(byard_core::KeyChord, Span)>,
    errors: &mut Vec<CompileError>,
) {
    for member in members {
        match member {
            Member::Shortcut {
                chord, chord_span, ..
            } => {
                let Ok(parsed) = byard_core::KeyChord::parse(chord) else {
                    // The unknown chord was already told by `check_member`.
                    continue;
                };
                if let Some((_, first)) = seen.iter().find(|(other, _)| *other == parsed) {
                    errors.push(CompileError::DuplicateShortcut {
                        span: *chord_span,
                        chord: chord.clone(),
                        first: *first,
                    });
                } else {
                    seen.push((parsed, *chord_span));
                }
            }
            Member::For { body, .. } | Member::Route { body, .. } => {
                collect_shortcuts(body, seen, errors);
            }
            Member::Match { arms, .. } => {
                for arm in arms {
                    collect_shortcuts(&arm.body, seen, errors);
                }
            }
            Member::When { then, els, .. } => {
                collect_shortcuts(then, seen, errors);
                if let Some(els) = els {
                    collect_shortcuts(els, seen, errors);
                }
            }
            Member::Element(el) => collect_shortcuts(&el.children, seen, errors),
            _ => {}
        }
    }
}

/// The span of a member (used for member-level diagnostics).
pub(crate) fn member_span(member: &Member) -> Span {
    match member {
        Member::Var { span, .. }
        | Member::Let { span, .. }
        | Member::Fn { span, .. }
        | Member::Inject { span, .. }
        | Member::Provide { span, .. }
        | Member::For { span, .. }
        | Member::When { span, .. }
        | Member::Match { span, .. }
        | Member::Route { span, .. }
        | Member::Lifecycle { span, .. }
        | Member::Timer { span, .. }
        | Member::Shortcut { span, .. }
        | Member::Measure { span, .. }
        | Member::Change { span, .. }
        | Member::MemoryPressure { span, .. }
        | Member::Style { span, .. } => *span,
        Member::Element(el) => el.span,
        Member::Expr(e) => e.span(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    fn sym(s: &str) -> Symbol {
        Symbol::intern(s)
    }

    /// Infers the top-level bindings of a single-view source, asserting no
    /// diagnostics.
    fn infer_ok(src: &str) -> Vec<(Symbol, Ty)> {
        let parsed = parse(src);
        assert!(
            parsed.errors.is_empty(),
            "parse errors: {:?}",
            parsed.errors
        );
        let inf = check_views(&parsed.views);
        assert!(
            inf.errors.is_empty(),
            "unexpected type errors: {:?}",
            inf.errors
        );
        inf.bindings
    }

    fn errors_of(src: &str) -> Vec<CompileError> {
        let parsed = parse(src);
        check_views(&parsed.views).errors
    }

    #[test]
    fn infers_scalar_literals() {
        let b = infer_ok(
            "View V() { var i = 12\n var f = 0.5\n var s = \"hi\"\n var t = true\n var u = false }",
        );
        assert_eq!(b[0], (sym("i"), Ty::Int));
        assert_eq!(b[1], (sym("f"), Ty::Float));
        assert_eq!(b[2], (sym("s"), Ty::Str));
        assert_eq!(b[3], (sym("t"), Ty::Bool));
        assert_eq!(b[4], (sym("u"), Ty::Bool));
    }

    #[test]
    fn infers_homogeneous_array() {
        let b = infer_ok("View V() { var xs = [\"a\", \"b\", \"c\"] }");
        assert_eq!(b[0], (sym("xs"), Ty::List(Box::new(Ty::Str))));
    }

    #[test]
    fn annotation_overrides_inference() {
        let b = infer_ok("View V() { var xs: List<Str> = [] }");
        assert_eq!(b[0], (sym("xs"), Ty::List(Box::new(Ty::Str))));
    }

    #[test]
    fn empty_array_without_annotation_cannot_infer() {
        let errs = errors_of("View V() { var items = [] }");
        assert!(
            errs.iter()
                .any(|e| matches!(e, CompileError::CannotInfer { .. })),
            "got {errs:?}"
        );
    }

    #[test]
    fn heterogeneous_array_cannot_infer() {
        let errs = errors_of("View V() { var x = [1, \"a\"] }");
        assert!(
            errs.iter()
                .any(|e| matches!(e, CompileError::CannotInfer { .. }))
        );
    }

    #[test]
    fn unannotated_fn_param_is_missing_annotation() {
        let errs = errors_of("View V() { fn f(x) -> Int => x }");
        assert!(
            errs.iter()
                .any(|e| matches!(e, CompileError::MissingAnnotation { what, .. } if what == "function parameter")),
            "got {errs:?}"
        );
    }

    #[test]
    fn fn_without_return_type_is_missing_annotation() {
        let errs = errors_of("View V() { fn f(x: Int) => x }");
        assert!(
            errs.iter()
                .any(|e| matches!(e, CompileError::MissingAnnotation { what, .. } if what == "function return"))
        );
    }

    #[test]
    fn unannotated_view_param_is_missing_annotation() {
        let errs = errors_of("View V(name) {}");
        assert!(
            errs.iter()
                .any(|e| matches!(e, CompileError::MissingAnnotation { what, .. } if what == "view parameter"))
        );
    }

    #[test]
    fn text_as_a_type_is_rejected() {
        // `fn ... -> Text` and `var x: Text` both use the view name as a type.
        let errs = errors_of("View V() { fn g() -> Text => 1 }");
        assert!(
            errs.iter()
                .any(|e| matches!(e, CompileError::TextUsedAsType { .. }))
        );

        let errs2 = errors_of("View V(x: Text) {}");
        assert!(
            errs2
                .iter()
                .any(|e| matches!(e, CompileError::TextUsedAsType { .. }))
        );
    }

    #[test]
    fn call_to_named_fn_infers_its_return_type() {
        let b = infer_ok("View V() { fn make() -> Int => 1\n var n = make() }");
        assert_eq!(b.iter().find(|(s, _)| *s == sym("n")).unwrap().1, Ty::Int);
    }

    #[test]
    fn golden_examples_type_check_cleanly() {
        // The four canonical examples must produce no D9 diagnostics.
        let goldens = [
            "View Counter() { var count = 0\n Text(\"{count}\") }",
            "View UserCard() { var clicks = 0\n inject AppEnvironment as env\n Text(\"{clicks}\") }",
            "View Search() { var query = \"\"\n var items: List<Str> = [\"a\"]\n let filtered = items.filter(|x| x != \"\")\n fn greeting() -> Str => \"x\" }",
            "View ProfileCard(name: Str) { var liked = false }",
        ];
        for src in goldens {
            let errs = errors_of(src);
            assert!(errs.is_empty(), "{src}\n→ {errs:?}");
        }
    }

    // ── RFC-0068 §4b: `for … key` ───────────────────────────────────

    fn key_errors(src: &str) -> Vec<CompileError> {
        errors_of(src)
            .into_iter()
            .filter(|e| matches!(e, CompileError::ForKeyNotComparable { .. }))
            .collect()
    }

    #[test]
    fn a_key_with_equality_is_accepted() {
        for key in ["t.id", "t.name", "t.pos", "t.done", "t"] {
            let errs = errors_of(&format!(
                "type Pos = {{ x: Int, y: Int }}\n\
                 type Task = {{ id: Int, name: Str, pos: Pos, done: Bool }}\n\
                 View V() {{ var ts: List<Task> = []\n Column {{ for t in ts key {key} {{ Text(t.name) }} }} }}"
            ));
            assert!(errs.is_empty(), "key {key}: {errs:?}");
        }
        let errs =
            errors_of("View V() { var ns = [1, 2]\n Column { for n in ns key n { Text(n) } } }");
        assert!(errs.is_empty(), "{errs:?}");
    }

    #[test]
    fn a_key_that_is_a_list_or_holds_one_is_an_error_with_a_hint() {
        let errs = key_errors(
            "type Task = { id: Int, tags: List<Str> }\n\
             View V() { var ts: List<Task> = []\n Column { for t in ts key t.tags { Text(t.id) } } }",
        );
        assert_eq!(errs.len(), 1, "{errs:?}");
        let CompileError::ForKeyNotComparable { found, .. } = &errs[0] else {
            unreachable!()
        };
        assert_eq!(found, "List<Str>");
        assert!(
            errs[0].headline().contains("key item.id"),
            "{}",
            errs[0].headline()
        );
        // A record with a list inside is not comparable either.
        let errs = key_errors(
            "type Task = { id: Int, tags: List<Str> }\n\
             View V() { var ts: List<Task> = []\n Column { for t in ts key t { Text(t.id) } } }",
        );
        assert_eq!(errs.len(), 1, "{errs:?}");
        // A list of lists keyed by the item.
        let errs = key_errors(
            "View V() { var xs: List<List<Int>> = []\n Column { for x in xs key x { Text(x.len) } } }",
        );
        assert_eq!(errs.len(), 1, "{errs:?}");
    }

    #[test]
    fn a_key_is_typed_in_the_loops_scope() {
        let errs = errors_of(
            "type Task = { id: Int }\n\
             View V() { var ts: List<Task> = []\n Column { for t in ts key t.idd { Text(t.id) } } }",
        );
        assert!(
            errs.iter()
                .any(|e| matches!(e, CompileError::UnknownField { name, .. } if name == "idd")),
            "{errs:?}"
        );
        // The loop variable ends with the loop, key included.
        let errs = errors_of(
            "View V() { var ns = [1]\n Column { for n in ns key n { Text(n) } }\n Text(n) }",
        );
        assert!(
            errs.iter()
                .any(|e| matches!(e, CompileError::UnknownName { .. })),
            "{errs:?}"
        );
    }

    // ── RFC-0027 operator & collection diagnostics ──────────────────

    #[test]
    fn comparing_incompatible_types_is_a_type_mismatch() {
        let errs = errors_of("View V() { let b = 1 < \"a\" }");
        assert!(
            errs.iter()
                .any(|e| matches!(e, CompileError::TypeMismatch { .. })),
            "got {errs:?}"
        );
    }

    #[test]
    fn str_plus_list_is_a_type_mismatch() {
        let errs = errors_of("View V() { var xs: List<Str> = [\"a\"]\n let b = \"x\" + xs }");
        assert!(
            errs.iter()
                .any(|e| matches!(e, CompileError::TypeMismatch { .. })),
            "got {errs:?}"
        );
    }

    #[test]
    fn negating_a_non_bool_is_a_type_mismatch() {
        let errs = errors_of("View V() { let b = !5 }");
        assert!(
            errs.iter()
                .any(|e| matches!(e, CompileError::TypeMismatch { .. })),
            "got {errs:?}"
        );
    }

    #[test]
    fn a_call_on_the_theme_itself_is_an_unknown_method() {
        let errs = errors_of("View V() { inject Theme as t\n Box #[tap => t.toggle()] }");
        assert!(
            errs.iter().any(
                |e| matches!(e, CompileError::UnknownMethod { recv_ty, name, .. }
                    if recv_ty == "Theme" && name == "toggle")
            ),
            "got {errs:?}"
        );
        // A method of a token is a method of what the token is.
        let errs = errors_of("View V() { inject Theme as t\n Box #[bg: t.primary.alpha(0.5)] }");
        assert!(errs.is_empty(), "got {errs:?}");
    }

    #[test]
    fn unknown_list_method_is_reported_with_a_hint() {
        let errs = errors_of("View V() { var xs: List<Int> = [1]\n let y = xs.puhs(2) }");
        assert!(
            errs.iter().any(
                |e| matches!(e, CompileError::UnknownMethod { name, hint, .. }
                    if name == "puhs" && hint.as_deref() == Some("push"))
            ),
            "got {errs:?}"
        );
    }

    #[test]
    fn filter_with_a_non_bool_literal_predicate_is_predicate_not_bool() {
        let errs = errors_of("View V() { var xs: List<Int> = [1]\n let y = xs.filter(t => 42) }");
        assert!(
            errs.iter()
                .any(|e| matches!(e, CompileError::PredicateNotBool { .. })),
            "got {errs:?}"
        );
    }

    #[test]
    fn assigning_inside_a_map_lambda_is_effect_in_pure_lambda() {
        let errs = errors_of(
            "View V() { var n = 0\n var xs: List<Int> = [1]\n let y = xs.map(t => { n = 1 }) }",
        );
        assert!(
            errs.iter()
                .any(|e| matches!(e, CompileError::EffectInPureLambda { .. })),
            "got {errs:?}"
        );
    }

    #[test]
    fn pure_filter_over_records_type_checks_cleanly() {
        // The canonical todo predicate must NOT trip any RFC-0027 diagnostic.
        let errs = errors_of(
            "View V() { var todos = [{ done: false }]\n let r = todos.filter(t => !t.done).len }",
        );
        assert!(errs.is_empty(), "got {errs:?}");
    }

    #[test]
    fn dynamic_style_in_style_block_is_forbidden_during_type_checking() {
        let errs = errors_of("View V() {\n var c = 1\n style { .a #[bg: c] }\n}");
        assert!(
            errs.iter()
                .any(|e| matches!(e, CompileError::DynamicStyleForbidden { .. })),
            "expected DynamicStyleForbidden, got {errs:?}"
        );
    }
}
