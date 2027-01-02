//! Typed orders and continuations for the standalone host.
use super::controller_values::{Payload, error_fields, fields_of};
use super::expr::{RecordFieldInfo, ValType};
use super::{
    Bindings, EffectKind, EffectMeta, Expr, Failure, Kind, Lower, ResolvedProgram, Span, Symbol,
};
use crate::resolve::{ControllerCallSite, controller_calls, controller_interface};
use byard_core::bridge::contract::{Answer, Interface, Method, Mode, Range, Shape, Type};
use std::borrow::Cow;
use std::fmt::Write as _;

pub(super) struct Calls<'a> {
    sites: Vec<ControllerCallSite>,
    pub(super) methods: Vec<(&'a Interface, &'a Method)>,
    pub(super) script: Option<String>,
    /// All possible writes and inferred fallbacks in an isolated preview.
    pub(super) preview_store: super::preview::StoreTypes,
    declarations: String,
    contracts: String,
    variants: String,
    answers: String,
    resumes: Vec<(usize, String)>,
    captures: String,
    count: usize,
    pub first: Option<Span>,
    /// The first call to one that is not Byard's own.
    pub own: Option<Span>,
    /// Whether an arm reads data as a type.
    reads_data: bool,
    pub reason: Option<String>,
    pub unmount: bool,
}

impl<'a> Calls<'a> {
    pub fn new(program: &ResolvedProgram, preview: bool) -> Self {
        Self {
            sites: controller_calls(program),
            script: preview.then(String::new),
            preview_store: super::preview::StoreTypes::default(),
            methods: Vec::new(),
            declarations: String::new(),
            contracts: String::new(),
            variants: String::new(),
            answers: String::new(),
            resumes: Vec::new(),
            captures: String::new(),
            count: 0,
            first: None,
            own: None,
            reads_data: false,
            reason: None,
            unmount: false,
        }
    }

    /// The controllers of Byard's own that are called, each once.
    pub fn services(&self) -> Vec<&'a str> {
        let mut names: Vec<&str> = Vec::new();
        for (api, _) in &self.methods {
            if byard_core::cap::is_reserved(&api.name) && !names.contains(&&*api.name) {
                names.push(&api.name);
            }
        }
        names
    }

    fn uses_data(&self) -> bool {
        self.methods.iter().any(|(api, m)| match &m.answer {
            Answer::Once(Type::Any) => true,
            Answer::Once(ty) | Answer::Each(ty) => {
                fields_of(api, ty).is_some_and(|fields| fields.iter().any(|f| f.ty == Type::Any))
            }
        })
    }

    fn has_data_arguments(&self) -> bool {
        self.methods
            .iter()
            .any(|(_, m)| m.params.iter().any(|p| data_parameter(&p.ty)))
    }

    pub fn emit(&self, out: &mut String) {
        if self.uses_data() || self.has_data_arguments() || self.has_preview_store() {
            out.push_str(include_str!("data.in"));
        }
        if self.reads_data {
            out.push_str(include_str!("data_cast.in"));
        }
        let _ = writeln!(
            out,
            "/// Required controller descriptors.\npub const CONTRACTS: &[Contract] = &[{}];\n/// Methods requested by this view.\npub enum Call {{ {} }}\n/// One reply for a started method.\npub enum Answer {{ {} /// Boundary failure for any method.\nFailed(Failure) }}",
            self.contracts, self.variants, self.answers
        );
        let _ = writeln!(out, "enum Resume {{ {} }}", self.captures);
        out.push_str(
            "#[inline(never)]\n#[allow(dead_code)]\nfn byld_report_unhandled(span: std::ops::Range<u32>, kind: &str, message: &str) {\n    eprintln!(\"Unhandled controller failure at {span:?}: {kind}: {message}\");\n}\n",
        );
        out.push_str(&self.declarations);
        out.push_str(include_str!("orders.in"));
        if let Some(script) = &self.script {
            out.push_str(include_str!("preview.in"));
            out.push_str(script);
        } else {
            out.push_str(
                r"
#[derive(Default)]
struct Bridge { next: u64, waiting: Vec<Waiting>, orders: Vec<Order> }
impl Bridge {
    fn dispatch(&mut self, id:u64, call:Call) { self.orders.push(Order::Start{id,call}); }
}
",
            );
        }
    }

    pub fn methods(&self, out: &mut String, clock: bool, effects: bool, dynamic: bool) {
        out.push_str(
            r"
    /// Drain starts and cancellations in action order.
    pub fn take_orders(&mut self) -> Vec<Order> { std::mem::take(&mut self.bridge.orders) }
    /// Apply one frame of replies before retiring any scopes.
    pub fn answer(&mut self, answers: Vec<(u64, Answer)>) -> Option<Update> {
        self.apply_answers(answers, false)
    }
    #[allow(unused_variables, unused_mut, unused_assignments, unused_parens, unreachable_patterns, clippy::used_underscore_binding, clippy::redundant_closure_call)]
    fn apply_answers(&mut self, answers: Vec<(u64, Answer)>, report_unhandled: bool) -> Option<Update> {
        let mut update = Update {changed:false, overflow:None, unhandled:None};
        let mut applied = false;
",
        );
        let latest: Vec<_> = self
            .methods
            .iter()
            .enumerate()
            .filter(|(_, (_, m))| matches!(m.mode, Some(Mode::Latest | Mode::State)))
            .map(|(i, _)| format!("Answer::M{i}(Step::Item(_))"))
            .collect();
        if latest.is_empty() {
            out.push_str("for (id, answer) in answers {");
        } else {
            let _ = write!(out, "let newest: std::collections::HashMap<_, _> = answers.iter().enumerate().filter_map(|(i,(id,a))| matches!(a, {}).then_some((*id,i))).collect();
            for (i,(id,answer)) in answers.into_iter().enumerate() {{
                if newest.get(&id).is_some_and(|last| i < *last) {{ continue; }}", latest.join(" | "));
        }
        out.push_str(r"
            let Ok(index) = self.bridge.waiting.binary_search_by_key(&id, |w| w.id) else { continue };
");
        // Keep type checking local even when a project inlines thousands of
        // controller continuations. Dispatch by site without moving captures
        // out of a stream that can receive another answer.
        let group_size = super::HANDLERS_PER_FUNCTION;
        out.push_str("applied |= match &self.bridge.waiting[index].site {\n");
        for (group, sites) in self.resumes.chunks(group_size).enumerate() {
            for (i, (site, _)) in sites.iter().enumerate() {
                if i != 0 {
                    out.push_str(" | ");
                }
                let _ = write!(out, "Resume::C{site} {{ .. }}");
            }
            let _ = writeln!(
                out,
                " => self.reply_{group}(index,answer,&mut update,report_unhandled),"
            );
        }
        out.push_str("_ => false, };\n");
        out.push_str("} if !applied {return None;}");
        if effects {
            out.push_str("self.settle(&mut update);");
        } else if dynamic {
            out.push_str("self.sync_rows();");
        }
        out.push_str("Some(update) }\n");
        for (group, sites) in self.resumes.chunks(group_size).enumerate() {
            let _ = writeln!(out, "#[allow(unused_variables, unused_mut, unused_assignments, unused_parens, unreachable_patterns, clippy::used_underscore_binding, clippy::redundant_closure_call)]
    fn reply_{group}(&mut self,index:usize,mut answer:Answer,mut update:&mut Update,report_unhandled:bool)->bool {{
        let _token = self.bridge.waiting[index].owner.unwrap_or(0);");
            if clock {
                out.push_str("let _clock = self.clock; let _now_ms = self.now_ms;");
            }
            if self.uses_data() {
                out.push_str("loop {");
            }
            out.push_str("match (&self.bridge.waiting[index].site, answer) {");
            for (_, arms) in sites {
                out.push_str(arms);
            }
            out.push_str("_=>return false, }\n");
            if self.uses_data() {
                out.push_str("break true; }");
            } else {
                out.push_str("true");
            }
            out.push_str("}\n");
        }
    }
}

pub(super) fn scalar(ty: &Type) -> Option<(Kind, &'static str)> {
    match ty {
        Type::Int(_) | Type::Duration => Some((Kind::Int, "i64")),
        Type::Bool => Some((Kind::Bool, "bool")),
        Type::Float => Some((Kind::Float, "f64")),
        Type::Str => Some((Kind::Str, "String")),
        Type::Nothing => Some((Kind::None, "()")),
        _ => None,
    }
}

/// Whether an argument of this type is sent as `Data`, rather than as a
/// value of its own type.
fn data_parameter(ty: &Type) -> bool {
    scalar(ty).is_none()
}

/// Whether native views can send a value of this type: anything, or lists and
/// records of plain values, which may be nothing.
fn sendable(api: &Interface, ty: &Type) -> bool {
    match ty {
        Type::Any => true,
        Type::Optional(inner) | Type::List(inner) => {
            **inner != Type::Nothing && sendable(api, inner)
        }
        Type::Map(k, v) => plain_kind(k).is_some() && plain_kind(v).is_some(),
        Type::Named(index) => match &api.types[*index].1 {
            Shape::Record(fields) => fields.iter().all(|f| match plain(&f.ty) {
                Some(Type::List(inner)) => plain(inner).is_some_and(|t| plain_kind(t).is_some()),
                Some(Type::Map(k, v)) => plain_kind(k).is_some() && plain_kind(v).is_some(),
                Some(ty) => plain_kind(ty).is_some(),
                None => false,
            }),
            _ => false,
        },
        ty => scalar(ty).is_some(),
    }
}

/// `ty`, without what says that it may be nothing.
fn plain(ty: &Type) -> Option<&Type> {
    match ty {
        Type::Optional(inner) if matches!(**inner, Type::Optional(_)) => None,
        Type::Optional(inner) => Some(inner),
        ty => Some(ty),
    }
}

/// The kind of a value a record or a list is sent with. One that takes only some
/// numbers would have to be asked for each.
fn plain_kind(ty: &Type) -> Option<Kind> {
    if matches!(ty, Type::Int(range) if *range != Range::FULL) {
        return None;
    }
    scalar(ty)
        .map(|(kind, _)| kind)
        .filter(|kind| *kind != Kind::None)
}

/// Collects all type indices transitively reachable from `ty`.
fn collect_named(api: &Interface, ty: &Type, out: &mut std::collections::HashSet<usize>) {
    match ty {
        Type::Optional(inner) | Type::List(inner) => collect_named(api, inner, out),
        Type::Map(k, v) => {
            collect_named(api, k, out);
            collect_named(api, v, out);
        }
        Type::Named(idx) => {
            if !out.insert(*idx) {
                return;
            }
            match &api.types[*idx].1 {
                Shape::Record(fields) => {
                    for f in fields {
                        collect_named(api, &f.ty, out);
                    }
                }
                Shape::Enum(cases) | Shape::Error(cases) => {
                    for c in cases {
                        for f in &c.fields {
                            collect_named(api, &f.ty, out);
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

impl<'a> Lower<'a> {
    fn data_argument(
        &mut self,
        expr: &'a Expr,
        wanted: (&Interface, &Type),
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        if matches!(expr, Expr::Array(items, _) if items.is_empty())
            && matches!(plain(wanted.1), Some(Type::Any | Type::List(_)))
        {
            return Ok("Data::List(Vec::new())".into());
        }
        // In an argument position the parser reads bare braces as an
        // empty callback. A data parameter cannot take a callback.
        let empty = matches!(expr, Expr::Record { fields, spread: None, .. } if fields.is_empty())
            || matches!(expr, Expr::Lambda {params,body,..} if params.is_empty() && matches!(&**body, Expr::Block(stmts, _) if stmts.is_empty()));
        if empty && matches!(plain(wanted.1), Some(Type::Any)) {
            return Ok("Data::Record(Vec::new())".into());
        }
        let value = self.expressions.compile_in(expr, &env.values, None)?;
        let code = self.expressions.code(value);
        let ty = ValType {
            kind: value.kind,
            optional: value.optional,
        };
        if !self.fits(wanted, ty) {
            return Err((expr.span(), "this is not what the controller takes"));
        }
        self.encode_argument(ty, &format!("&({code})"), 0)
            .ok_or((expr.span(), "unsupported native data argument"))
    }

    /// Whether a value of type `ty` is one that a controller's parameter takes.
    fn fits(&self, (api, wanted): (&Interface, &Type), ty: ValType) -> bool {
        match (wanted, ty.kind) {
            (Type::Any, _) | (Type::Optional(_), Kind::None) => true,
            (Type::Optional(inner), _) => self.fits((api, inner), ValType::plain(ty.kind)),
            _ if ty.optional => false,
            (Type::List(inner), Kind::List(elem)) => {
                self.fits((api, inner), self.expressions.elem_to_val(elem))
            }
            (Type::Named(index), Kind::Record(record)) => {
                let Shape::Record(fields) = &api.types[*index].1 else {
                    return false;
                };
                let given = &self.expressions.records()[record].fields;
                given.iter().all(|g| {
                    let Some(field) = fields.iter().find(|f| *f.name == *g.name) else {
                        return false;
                    };
                    self.fits(
                        (api, &field.ty),
                        ValType {
                            kind: g.kind,
                            optional: g.optional,
                        },
                    )
                }) && fields.iter().all(|field| {
                    let may_miss = matches!(field.ty, Type::Optional(_));
                    let given = given.iter().find(|g| *g.name == *field.name);
                    given.map_or(may_miss, |given| {
                        self.fits(
                            (api, &field.ty),
                            ValType {
                                kind: given.kind,
                                optional: given.optional,
                            },
                        )
                    })
                })
            }
            (ty, kind) => plain_kind(ty) == Some(kind),
        }
    }

    // Borrow the view's list and records. Only the outgoing data owns strings.
    fn encode_argument(&self, ty: ValType, src: &str, depth: u8) -> Option<String> {
        if ty.optional && ty.kind != Kind::None {
            let inner = self.encode_argument(ValType::plain(ty.kind), "v", depth)?;
            return Some(format!("({src}).as_ref().map_or(Data::Unit, |v| {inner})"));
        }
        Some(match ty.kind {
            Kind::None => "Data::Unit".into(),
            Kind::Bool => format!("Data::Bool(*({src}))"),
            Kind::Int => format!("Data::Int(*({src}))"),
            Kind::Float => format!("Data::Float(*({src}))"),
            Kind::Str => format!("Data::Str(({src}).to_string())"),
            Kind::List(elem) if depth < 4 => {
                let inner =
                    self.encode_argument(self.expressions.elem_to_val(elem), "item", depth + 1)?;
                format!("Data::List(({src}).iter().map(|item| {inner}).collect())")
            }
            Kind::Record(index) if depth < 4 => {
                let mut code = format!("{{ let row = {src}; Data::Record(vec![");
                for (i, field) in self.expressions.records()[index].fields.iter().enumerate() {
                    let field_type = ValType {
                        kind: field.kind,
                        optional: field.optional,
                    };
                    let data =
                        self.encode_argument(field_type, &format!("&row.f{i}"), depth + 1)?;
                    let _ = write!(code, "({:?}.into(),{data}),", field.name);
                }
                code.push_str("]) }");
                code
            }
            _ => return None,
        })
    }

    pub(super) fn check_controller(&mut self, name: &Symbol, span: Span) -> Result<(), Failure> {
        let table = self.program.source_map.controllers_at(span);
        if controller_interface(table, name.as_str()).is_none() {
            self.calls.reason = Some(format!(
                "`{name}` has no descriptor: run `byard controllers`"
            ));
            return Err((span, "missing controller descriptor"));
        }
        Ok(())
    }

    pub(super) fn controller_action(
        &mut self,
        expr: &'a Expr,
        env: &Bindings<'a>,
    ) -> Result<Option<String>, Failure> {
        let (call, each, done, ok, err, latest) = match expr {
            Expr::ControllerCall {
                call,
                each,
                done,
                ok,
                err,
                latest,
                ..
            } => (
                &**call,
                each.as_ref(),
                done.as_ref(),
                ok.as_ref(),
                err.as_ref(),
                *latest,
            ),
            Expr::Call { .. } => (expr, None, None, None, None, false),
            _ => return Ok(None),
        };
        let Expr::Call {
            callee, args, span, ..
        } = call
        else {
            return Ok(None);
        };
        // The resolver gives all calls synthesized for a persisted store
        // the declaration's span. Reads and writes still have distinct names.
        let Expr::Member { field, .. } = &**callee else {
            return Ok(None);
        };
        let Some(site) = self
            .calls
            .sites
            .iter()
            .find(|s| s.span == *span && s.method == field.as_str())
        else {
            return Ok(None);
        };
        let table = self.program.source_map.controllers_at(*span);
        let api = controller_interface(table, &site.controller)
            .ok_or((*span, "missing controller descriptor"))?;
        let method = api
            .methods
            .iter()
            .find(|m| m.name == site.method)
            .ok_or((*span, "unknown controller method"))?;
        let armed = each.or(done).or(ok).or(err).is_some();
        if self.calls.unmount && (latest || armed || matches!(method.answer, Answer::Each(_))) {
            return Err((*span, "unsupported controller call scope"));
        }
        let (item, stream) = match &method.answer {
            Answer::Once(t) => (t, false),
            Answer::Each(t) => (t, true),
        };
        let trailing_optional = args.len() <= method.params.len()
            && method.params[args.len()..]
                .iter()
                .all(|p| matches!(p.ty, Type::Optional(_)));
        if !trailing_optional || (stream && ok.is_some()) || (!stream && each.or(done).is_some()) {
            return Err((*span, "controller call does not match its descriptor"));
        }
        let unsupported = |ty: &Type| {
            format!(
                "unsupported native controller type `{}` in `{}.{}`",
                api.text(ty),
                api.name,
                method.name
            )
        };
        if let Some(ty) = method
            .params
            .iter()
            .map(|p| &p.ty)
            .find(|ty| !sendable(api, ty))
            .or_else(|| {
                (*item != Type::Any && !super::controller_values::supported(api, item))
                    .then_some(item)
            })
            .or_else(|| {
                method.err.as_ref().filter(|ty| {
                    **ty != Type::Str && **ty != Type::Any && error_fields(api, ty).is_none()
                })
            })
        {
            self.calls.reason = Some(unsupported(ty));
            return Err((*span, "unsupported controller type"));
        }
        let mid = self
            .calls
            .methods
            .iter()
            .position(|&(a, m)| a == api && m == method)
            .unwrap_or(self.calls.methods.len());
        let checked = ok
            .or(each)
            .and_then(|arm| {
                let fields = fields_of(api, item);
                self.checked_reply(arm, fields).or_else(|| {
                    if *item != Type::Any && fields.is_none() {
                        return None;
                    }
                    self.display_reply(arm, fields, env)
                })
            })
            .filter(|read| read.field.is_some() || *item == Type::Any);
        self.calls.reads_data |= checked
            .as_ref()
            .is_some_and(|read| read.display_write.is_none());
        let preview_store = self.calls.script.is_some() && api.name == "Store";
        let infer_get = preview_store && method.name == "get" && checked.is_none();
        let payload = if *item == Type::Any {
            if checked.is_none() && !infer_get {
                self.calls.reason = Some(unsupported(item));
                return Err((*span, "Any requires a checked cast"));
            }
            Payload::DATA
        } else {
            self.payload(api, item, mid, *span)
                .inspect_err(|_| self.calls.reason = Some(unsupported(item)))?
        };
        let rust = &*payload.rust;
        let extra = if stream {
            Vec::new()
        } else {
            method
                .err
                .as_ref()
                .and_then(|t| error_fields(api, t))
                .unwrap_or_default()
        };
        let mut fields = String::new();
        let mut values = String::new();
        let mut inferred = None;
        for (i, param) in method.params.iter().enumerate() {
            let Some(arg) = args.get(i) else {
                let _ = writeln!(fields, "/// {:?}\np{i}: Data,", param.name);
                let _ = write!(values, "p{i}: Data::Unit,");
                continue;
            };
            if data_parameter(&param.ty) && arg.name.is_none() && !arg.bind {
                let value = self.data_argument(&arg.value, (api, &param.ty), env)?;
                if preview_store && i == 1 {
                    if method.name == "set" {
                        self.calls.preview_store.write(&arg.value);
                    } else if infer_get {
                        inferred = Some(self.calls.preview_store.read(&arg.value)?);
                    }
                }
                let _ = writeln!(fields, "/// {:?}\np{i}: Data,", param.name);
                let _ = write!(values, "p{i}: {value},");
                continue;
            }
            let (wanted, ty) = scalar(&param.ty).ok_or((*span, "unsupported argument"))?;
            if arg.name.is_some() || arg.bind || wanted == Kind::None {
                return Err((arg.value.span(), "unsupported controller argument"));
            }
            if let Type::Int(range) = param.ty
                && range != Range::FULL
                && !matches!(arg.value,Expr::IntLit(n,_) if (range.min..=range.max).contains(&n))
            {
                return Err((
                    arg.value.span(),
                    "a bounded controller parameter requires an in-range integer literal",
                ));
            }
            let value = self.expressions.compile_in(
                &arg.value,
                &env.values,
                Some(ValType::plain(wanted)),
            )?;
            if value.optional || value.kind != wanted {
                return Err((
                    arg.value.span(),
                    "unsupported controller argument conversion",
                ));
            }
            let suffix = if wanted == Kind::Str {
                ".into_owned()"
            } else {
                ""
            };
            let _ = writeln!(fields, "/// {:?}\np{i}: {ty},", param.name);
            let _ = write!(values, "p{i}: ({}){suffix},", self.expressions.owned(value));
        }
        if infer_get && inferred.is_none() {
            return Err((
                *span,
                "preview Store.get needs a typed fallback or a checked cast",
            ));
        }
        if !self.calls.methods.iter().any(|(a, _)| *a == api) {
            if self.calls.methods.iter().any(|(a, _)| a.name == api.name) {
                return Err((*span, "conflicting controller descriptors"));
            }
            let writer = self
                .program
                .source_map
                .contract_writer
                .ok_or((*span, "package cannot serialize controller descriptors"))?;
            let (digest, text) = writer(api);
            let _ = write!(
                self.calls.contracts,
                "Contract {{ name: {:?}, digest: {digest:?}, text: {text:?} }},",
                api.name
            );
        }
        let project_fn = !payload.projection.is_empty()
            && payload.projection != "_value"
            && payload.projection != "Str::Owned(_value)";
        if mid == self.calls.methods.len() {
            let i = mid;
            self.calls.declarations.push_str(&payload.declaration);
            if project_fn {
                let target_ty = self
                    .expressions
                    .rust_value_type(payload.kind, payload.optional);
                let _ = writeln!(
                    self.calls.declarations,
                    "#[inline(never)]\n#[allow(dead_code, unused_variables, clippy::redundant_closure_call)]\nfn byld_project_{i}(_value: {rust}) -> {target_ty} {{ {} }}",
                    payload.projection
                );
            }
            self.calls.methods.push((api, method));
            let _ = write!(
                self.calls.variants,
                "/// {}.{}\nM{i} {{ {fields} }},\n",
                api.name, method.name
            );
            let _ = writeln!(self.calls.answers, "/// {}.{}", api.name, method.name);
            let _ = if stream {
                write!(self.calls.answers, "M{i}(Step<{rust}>),")
            } else if extra.is_empty() {
                write!(self.calls.answers, "M{i}(Result<{rust}, Failure>),")
            } else {
                let decl = &mut self.calls.declarations;
                let _ = write!(
                    decl,
                    "/// Application error fields.\n#[derive(Default)] pub struct Error{i} {{ /// Error kind.\npub kind:String,/// Explanation.\npub message:String,"
                );
                for (j, f) in extra.iter().enumerate() {
                    let (_, ty) = scalar(&f.ty).ok_or((*span, "unsupported error field"))?;
                    let _ = writeln!(decl, "/// {:?}\npub f{j}:Option<{ty}>,", f.name);
                }
                decl.push_str("}\n");
                write!(self.calls.answers, "M{i}(Result<{rust},Error{i}>),")
            };
        }
        let id = self.calls.count;
        self.calls.count += 1;
        self.calls.first.get_or_insert(*span);
        if !byard_core::cap::is_reserved(&api.name) {
            self.calls.own.get_or_insert(*span);
        }
        let owner = if !armed && !latest && !stream {
            "None"
        } else if self.cur_scope == 0 {
            "Some(0)"
        } else {
            let eid = self.model.effects.len();
            self.model.effects.push(EffectMeta {
                kind: EffectKind::Unmount,
                action_code: "self.bridge.retire(_token);".into(),
                dur_setup: String::new(),
                set_timer_code: String::new(),
            });
            self.scopes[self.cur_scope].effects.push(eid);
            "Some(_token)"
        };
        let complete = method.mode == Some(Mode::Complete);
        let mut held = env.child();
        // Compile the arms first. A local in scope is not necessarily used
        // after this call, and retaining it can copy an entire record or list.
        let mut captures = Vec::new();
        if armed {
            for (name, value) in env.values.stack_values() {
                if value.kind != Kind::None {
                    let i = captures.len();
                    let local = self.expressions.stand_in(value, format!("_c{i}"));
                    held.values.push_local(name, local);
                    captures.push(value);
                }
            }
        }
        let mut needed = vec![false; captures.len()];
        let success = if stream { "Step::Item" } else { "Ok" };
        let failure = if stream {
            String::new()
        } else {
            format!("Answer::M{mid}(Err(_value)) | ")
        };
        let failed_pattern = if extra.is_empty() {
            format!("{failure}Answer::Failed(_value)")
        } else {
            format!("_answer @ (Answer::M{mid}(Err(_)) | Answer::Failed(_))")
        };
        let mut arms = String::new();
        let mut resumes = String::new();
        for (which, arm, pattern) in [
            (0, ok.or(each), format!("Answer::M{mid}({success}(_value))")),
            (1, done, format!("Answer::M{mid}(Step::Done)")),
            (2, err, failed_pattern),
        ] {
            if which == 1 && !stream {
                continue;
            }
            resumes.clear();
            if which == 2 && !extra.is_empty() {
                let _ = write!(
                    resumes,
                    "let _value=match _answer {{ Answer::M{mid}(Err(e))=>e, Answer::Failed(e)=>Error{mid}{{kind:e.kind,message:e.message,..Default::default()}},_=>unreachable!() }};"
                );
            }
            if let Some(read) = &checked
                && which == 0
            {
                if let Some(at) = read.field {
                    let _ = write!(
                        resumes,
                        "let mut _reply=_value;let _value=std::mem::replace(&mut _reply.f{at},Data::Unit);"
                    );
                }
                if read.branch.is_some() {
                    // Read once the action gets there, if it does.
                    resumes.push_str("let mut _data=Some(_value);let mut _wrong=None;");
                } else {
                    let _ = write!(
                        resumes,
                        "let _read=match {} {{Ok(v)=>v,Err(e)=>{{answer=Answer::Failed(e);continue;}}}};",
                        read.projection
                    );
                }
                if read.field.is_some() {
                    resumes.push_str("let _value=_reply;");
                }
            }
            let restore_at = resumes.len();
            if which != 0 || !stream {
                resumes.push_str("let _call=self.bridge.waiting.remove(index);");
            }
            if let Some(arm) = arm {
                let mut local = held.child();
                let payload_kind = match which {
                    // A preview's err("...") delivers the literal to the arm.
                    // Live dispatcher failures retain their structured shape.
                    2 if self.calls.script.is_some() && method.err == Some(Type::Str) => {
                        resumes.push_str("let _payload = Str::Owned(_value.message);");
                        Kind::Str
                    }
                    2 => {
                        let mut fields: Vec<_> = ["kind", "message"]
                            .into_iter()
                            .map(|name| RecordFieldInfo {
                                name: name.into(),
                                kind: Kind::Str,
                                optional: false,
                            })
                            .collect();
                        let mut init = String::new();
                        for (j, f) in extra.iter().enumerate() {
                            let (kind, _) =
                                scalar(&f.ty).ok_or((*span, "unsupported error field"))?;
                            let convert = if kind == Kind::Str {
                                ".map(Str::Owned)"
                            } else {
                                ""
                            };
                            let _ = write!(init, "f{}:_value.f{j}{convert},", fields.len());
                            fields.push(RecordFieldInfo {
                                name: Cow::Borrowed(&*f.name),
                                kind,
                                optional: true,
                            });
                        }
                        let rec = self.expressions.add_synthetic_record(fields);
                        let _ = write!(
                            resumes,
                            "let _payload = ByldRec{rec} {{ f0: Str::Owned(_value.kind), f1: Str::Owned(_value.message),{init} }};"
                        );
                        Kind::Record(rec)
                    }
                    0 if inferred.is_some() => {
                        let Some((kind, variant, convert)) = inferred else {
                            return Err((*span, "missing preview store type"));
                        };
                        let _ = write!(
                            resumes,
                            "let Data::{variant}(_held) = _value else {{ return false; }}; let _payload = {convert};"
                        );
                        kind
                    }
                    0 if payload.projection.is_empty() => Kind::None,
                    0 => {
                        if project_fn {
                            let _ = write!(resumes, "let _payload = byld_project_{mid}(_value);");
                        } else {
                            let _ = write!(resumes, "let _payload = {};", payload.projection);
                        }
                        payload.kind
                    }
                    _ => Kind::None,
                };
                local.writable.remove(&arm.binding);
                let place = if which == 0 && payload.optional {
                    self.expressions.place_opt(payload_kind, "_payload")
                } else {
                    self.expressions.place(payload_kind, "_payload")
                };
                let old = self.expressions.checked_reply.take();
                let read = checked.as_ref().filter(|_| which == 0);
                if let Some(read) = read {
                    let value = if read.optional {
                        self.expressions.place_opt(read.kind, "_read")
                    } else {
                        self.expressions.place(read.kind, "_read")
                    };
                    self.expressions.checked_reply = Some((read.cast, value));
                    self.begins = read.branch.map(|branch| {
                        let read = format!(
                            "let _value=_data.take().unwrap_or(Data::Unit);let _read=match {} {{Ok(v)=>v,Err(e)=>{{_wrong=Some(e);return None;}}}};",
                            read.projection
                        );
                        (branch, read)
                    });
                }
                // The whole of a reply that is data is only what it was read as.
                if read.is_some_and(|read| read.field.is_none()) {
                    if local.values.contains_key(&arm.binding) {
                        let why = "a checked reply cannot shadow another binding";
                        return Err((read.map_or(*span, |read| read.cast), why));
                    }
                } else {
                    local.values.push_local(&arm.binding, place);
                }
                let before = std::mem::take(&mut self.flow);
                let body = if let Some(write) = read.and_then(|r| r.display_write.as_deref()) {
                    Cow::Borrowed(write)
                } else {
                    Cow::Owned(self.handler(&arm.action, &local)?)
                };
                self.expressions.checked_reply = old;
                self.begins = None;
                self.flow = before;
                let (_, resume) = self.build_action_code(&body, &local);
                let nav = if self.has_nav {
                    "let _rns=&mut self.navs;"
                } else {
                    ""
                };
                let _ = write!(
                    resumes,
                    "let _ = (|| -> Option<()> {{ {nav} {resume} Some(()) }})();"
                );
                if read.is_some_and(|read| read.branch.is_some()) {
                    // Nothing was done before it: the call goes on as failed.
                    let back = if stream {
                        ""
                    } else {
                        "self.bridge.waiting.insert(index,_call);"
                    };
                    let _ = write!(
                        resumes,
                        "if let Some(e)=_wrong {{{back}answer=Answer::Failed(e);continue;}}"
                    );
                }
            } else if which == 2 {
                let _ = write!(
                    resumes,
                    "let span={}..{}; if report_unhandled {{ byld_report_unhandled(span.start..span.end,&_value.kind,&_value.message); }} update.unhandled.get_or_insert(span);",
                    expr.span().start,
                    expr.span().end
                );
            }
            resumes.push_str("}\n");
            let _ = write!(arms, "(Resume::C{id} {{ ");
            let (decode, action) = resumes.split_at(restore_at);
            let mut restore = String::new();
            // Include uses in arguments and nested calls. As with local lets,
            // a name inside a literal can only retain an extra field.
            for (i, &value) in captures.iter().enumerate() {
                if super::flow::mentions(action, &format!("_c{i}")) {
                    needed[i] = true;
                    let _ = write!(arms, "f{i}: _f{i},");
                    let read = self.expressions.stand_in(value, format!("(*_f{i})"));
                    let _ = write!(restore, "let _c{i} = {};", self.expressions.owned(read));
                }
            }
            let _ = write!(arms, ".. }}, {pattern}) => {{{decode}{restore}{action}");
        }
        let mut fields = String::new();
        let mut init = String::new();
        for (i, value) in captures.into_iter().enumerate().filter(|(i, _)| needed[*i]) {
            let ty = self.expressions.rust_value_type(value.kind, value.optional);
            let _ = write!(fields, "f{i}: {ty},");
            let _ = write!(init, "f{i}: {},", self.expressions.owned(value));
        }
        let _ = write!(self.calls.captures, "C{id} {{ {fields} }},");
        let code = format!(
            "{{ let call = Call::M{mid} {{ {values} }}; self.bridge.start(Resume::C{id} {{ {init} }}, {owner}, {latest}, {complete}, call); }}\n"
        );
        self.calls.resumes.push((id, arms));
        Ok(Some(code))
    }
}

// The window adapter only names types admitted by scalar().
pub(super) fn host_kind(ty: &Type) -> &'static str {
    match ty {
        Type::Nothing => "Unit",
        Type::Str => "Str",
        Type::Int(_) | Type::Duration => "Int",
        Type::Bool => "Bool",
        Type::Float => "Float",
        _ => unreachable!("checked controller method"),
    }
}

fn contract_type(ty: &Type) -> String {
    match ty {
        Type::Optional(inner) => {
            return format!("Type::Optional(Box::new({}))", contract_type(inner));
        }
        Type::List(inner) => return format!("Type::List(Box::new({}))", contract_type(inner)),
        Type::Map(k, v) => {
            return format!(
                "Type::Map(Box::new({}), Box::new({}))",
                contract_type(k),
                contract_type(v)
            );
        }
        Type::Set(inner) => return format!("Type::Set(Box::new({}))", contract_type(inner)),
        Type::Named(i) => return format!("Type::Named({i})"),
        Type::Any => "Type::Any",
        Type::Nothing => "Type::Nothing",
        Type::Str => "Type::Str",
        Type::Int(Range { min, max }) => return format!("Type::Int(Range{{min:{min},max:{max}}})"),
        Type::Duration => "Type::Duration",
        Type::Bool => "Type::Bool",
        Type::Float => "Type::Float",
    }
    .into()
}

impl Calls<'_> {
    pub fn window(&self, out: &mut String) {
        out.push_str("#[allow(clippy::wildcard_imports,clippy::unreadable_literal)]\nfn contracts(&self) -> Vec<byard_platform::aot::contract::Interface> { use byard_platform::aot::contract::*; vec![");
        for (i, &(api, _)) in self.methods.iter().enumerate() {
            if self.methods[..i].iter().any(|&(a, _)| a == api) {
                continue;
            }
            let _ = write!(
                out,
                "Interface {{name:{:?}.into(), version:{}, types:vec![",
                api.name, api.version
            );
            let mut reachable = std::collections::HashSet::new();
            for (a, m) in &self.methods {
                if *a != api {
                    continue;
                }
                let (Answer::Each(t) | Answer::Once(t)) = &m.answer;
                collect_named(api, t, &mut reachable);
                for param in &m.params {
                    collect_named(api, &param.ty, &mut reachable);
                }
                if let Some(err) = &m.err {
                    collect_named(api, err, &mut reachable);
                }
            }
            for (idx, (name, shape)) in api.types.iter().enumerate() {
                if !reachable.contains(&idx) {
                    let _ = write!(out, "({name:?}.into(),Shape::Record(vec![])),");
                    continue;
                }
                match shape {
                    byard_core::bridge::contract::Shape::Error(cases) => {
                        let _ = write!(out, "({name:?}.into(),Shape::Error(vec![");
                        for case in cases {
                            let _ = write!(out, "Case{{name:{:?}.into(),fields:vec![", case.name);
                            for field in &case.fields {
                                let _ = write!(
                                    out,
                                    "Field{{name:{:?}.into(),ty:{}}},",
                                    field.name,
                                    contract_type(&field.ty)
                                );
                            }
                            out.push_str("]},");
                        }
                        out.push_str("])),");
                    }
                    byard_core::bridge::contract::Shape::Enum(cases) => {
                        let _ = write!(out, "({name:?}.into(),Shape::Enum(vec![");
                        for case in cases {
                            let _ = write!(out, "Case{{name:{:?}.into(),fields:vec![", case.name);
                            for field in &case.fields {
                                let _ = write!(
                                    out,
                                    "Field{{name:{:?}.into(),ty:{}}},",
                                    field.name,
                                    contract_type(&field.ty)
                                );
                            }
                            out.push_str("]},");
                        }
                        out.push_str("])),");
                    }
                    byard_core::bridge::contract::Shape::Record(fields) => {
                        let _ = write!(out, "({name:?}.into(),Shape::Record(vec![");
                        for f in fields {
                            let _ = write!(
                                out,
                                "Field{{name:{:?}.into(),ty:{}}},",
                                f.name,
                                contract_type(&f.ty)
                            );
                        }
                        out.push_str("])),");
                    }
                }
            }
            out.push_str("],needs:vec![");
            for need in &api.needs {
                let _ = write!(out, "Need::{need:?},");
            }
            out.push_str("],methods:vec![");
            for &(_, m) in self.methods.iter().filter(|(a, _)| *a == api) {
                let _ = write!(
                    out,
                    "Method {{name:{:?}.into(),doc:std::borrow::Cow::default(),params:vec![",
                    m.name
                );
                for p in &m.params {
                    let _ = write!(
                        out,
                        "Field {{name:{:?}.into(),ty:{}}},",
                        p.name,
                        contract_type(&p.ty)
                    );
                }
                let (variant, ty) = match &m.answer {
                    Answer::Once(t) => ("Once", t),
                    Answer::Each(t) => ("Each", t),
                };
                let err = m
                    .err
                    .as_ref()
                    .map_or_else(|| "None".into(), |t| format!("Some({})", contract_type(t)));
                let _ = write!(
                    out,
                    "],answer:Answer::{variant}({}),err:{err},secret:vec!{:?},mode:",
                    contract_type(ty),
                    m.secret
                );
                if let Some(mode) = m.mode {
                    let _ = write!(out, "Some(Mode::{mode:?})");
                } else {
                    out.push_str("None");
                }
                out.push_str("},");
            }
            out.push_str("]},");
        }
        out.push_str(
            r"] }
        fn take_orders(&mut self) -> Vec<byard_platform::aot::Order> {
            use byard_platform::aot as host;
",
        );
        if self.has_data_arguments() {
            out.push_str(r"fn host_data(value: Data) -> host::HostValue {
                use host::HostValue;
                match value {
                    Data::Unit => HostValue::Unit,
                    Data::Bool(v) => HostValue::Bool(v),
                    Data::Int(v) => HostValue::Int(v),
                    Data::Float(v) => HostValue::Float(v),
                    Data::Str(v) => HostValue::Str(v),
                    Data::List(v) => HostValue::List(v.into_iter().map(host_data).collect()),
                    Data::Record(v) => HostValue::Record(v.into_iter().map(|(k,v)|(k,host_data(v))).collect()),
                }
            }");
        }
        out.push_str(
            r"View::take_orders(self).into_iter().map(|order| match order {
                Order::Cancel{id} => host::Order::Cancel(id),
",
        );
        for (i, (api, m)) in self.methods.iter().enumerate() {
            let _ = write!(out, "Order::Start{{id,call:Call::M{i}{{");
            for j in 0..m.params.len() {
                let _ = write!(out, "p{j},");
            }
            let _ = write!(
                out,
                "}}}} => host::Order::Start{{id, slot:{i},controller:{:?},method:{:?},stream:{},args:vec![",
                api.name,
                m.name,
                matches!(m.answer, Answer::Each(_))
            );
            for (j, p) in m.params.iter().enumerate() {
                if data_parameter(&p.ty) {
                    let _ = write!(out, "host_data(p{j}),");
                } else {
                    let _ = write!(out, "host::HostValue::{}(p{j}),", host_kind(&p.ty));
                }
            }
            out.push_str("]},");
        }
        out.push_str(r"}).collect() }
        fn answer(&mut self, batch: Vec<byard_platform::aot::Delivery>) -> Option<byard_platform::aot::Update> {
            use byard_platform::aot::{Reply,HostValue};
            #[allow(dead_code)]
            fn byld_take_field(fields:&mut Vec<(String,HostValue)>,name:&str)->Option<HostValue>{
                for i in 0..fields.len(){if fields[i].0==name{return Some(fields.swap_remove(i).1);}}
                None
            }
");
        if self.uses_data() {
            out.push_str(r"fn data(value:HostValue)->Data {
                match value {
                    HostValue::Unit|HostValue::Bytes(_)=>Data::Unit,
                    HostValue::Bool(b)=>Data::Bool(b),
                    HostValue::Int(n)=>Data::Int(n),
                    HostValue::Float(f)=>Data::Float(f),
                    HostValue::Str(s)=>Data::Str(s),
                    HostValue::List(v)=>Data::List(v.into_iter().map(data).collect()),
                    HostValue::Record(v)=>Data::Record(v.into_iter().map(|(k,v)|(k,data(v))).collect()),
                }
            }");
        }
        out.push_str(
            r"let answers=batch.into_iter().map(|(id,slot,reply)| (id,match (slot,reply) {
",
        );
        for (i, (api, m)) in self.methods.iter().enumerate() {
            if matches!(m.answer, Answer::Each(_)) {
                continue;
            }
            let Some(extra) = m.err.as_ref().and_then(|t| error_fields(api, t)) else {
                continue;
            };
            if extra.is_empty() {
                continue;
            }
            let _ = write!(
                out,
                r#"({i},Reply::Failed(HostValue::Record(fields)))=>{{
                let mut e=Error{i}::default();
                for (k,v) in fields {{ match (k.as_str(),v) {{
                    ("kind",HostValue::Str(v))=>e.kind=v,
                    ("message",HostValue::Str(v))=>e.message=v,"#
            );
            for (j, f) in extra.iter().enumerate() {
                let _ = write!(
                    out,
                    "({:?},HostValue::{}(v))=>e.f{j}=Some(v),",
                    f.name,
                    host_kind(&f.ty)
                );
            }
            let _ = write!(out, "_=>{{}} }} }} Answer::M{i}(Err(e)) }},");
        }
        out.push_str(r#"                (_,Reply::Failed(error)) => {
                    let mut failure = Failure {kind:"failed".into(),message:String::new()};
                    match error {
                        HostValue::Str(text) => failure.message=text,
                        HostValue::Record(fields) => for (key,value) in fields {
                            if let HostValue::Str(text)=value {
                                match key.as_str() {"kind"=>failure.kind=text,"message"=>failure.message=text,_=>{}}
                            }
                        },
                        _=>{}
                    }
                    Answer::Failed(failure)
                }
"#);
        for (i, (api, m)) in self.methods.iter().enumerate() {
            let (variant, t) = match &m.answer {
                Answer::Once(t) => ("Ok", t),
                Answer::Each(t) => {
                    let _ = write!(out, "({i},Reply::Done)=>Answer::M{i}(Step::Done),");
                    ("Step::Item", t)
                }
            };
            let _ = write!(out, "({i},Reply::Value(v))=> match (|| {{");
            super::controller_values::decode(api, t, i, out);
            let _ = write!(
                out,
                r#"Some(Answer::M{i}({variant}(v))) }})() {{ Some(a) => a, None => Answer::Failed(Failure{{kind:"shape".into(),message:"unexpected controller answer".into()}}) }},"#
            );
        }
        out.push_str(r#"_=>Answer::Failed(Failure{kind:"shape".into(),message:"unexpected controller answer".into()})
            })).collect();
            let update=self.apply_answers(answers,true)?;
            Some(byard_platform::aot::Update{changed:update.changed,overflow:update.overflow})
        }
"#);
    }
}
