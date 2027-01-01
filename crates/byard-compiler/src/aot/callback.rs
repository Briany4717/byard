//! Callbacks given to components, and the named actions of a view.
//!
//! Which callback a component gets is known when the module is generated, so a
//! call is the body of the callback itself, written in place among the names of
//! the view that gave it. The program keeps nothing of the callback: no
//! pointer, no closure, and no code at all for one that never runs.
use super::expr::{Expressions, Scope, ValType, Value, is_const_item, runs_action};
use super::flow::mentions;
use super::{Bindings, Failure, Kind, Lower};
use crate::Span;
use crate::parser::ast::{Arg, AssignOp, Expr, Param, Type};
use crate::symbol::Symbol;
use std::fmt::Write as _;

#[derive(Clone, Copy)]
enum ParamNames<'a> {
    Symbols(&'a [Symbol]),
    Fields(&'a [Param]),
}

impl<'a> ParamNames<'a> {
    fn len(self) -> usize {
        match self {
            Self::Symbols(items) => items.len(),
            Self::Fields(items) => items.len(),
        }
    }

    fn get(self, index: usize) -> &'a Symbol {
        match self {
            Self::Symbols(items) => &items[index],
            Self::Fields(items) => &items[index].name,
        }
    }

    /// What the one at `index` is when a call leaves it out.
    fn default(self, index: usize) -> Option<&'a Expr> {
        match self {
            Self::Symbols(_) => None,
            Self::Fields(items) => items[index].default.as_ref(),
        }
    }

    fn position(self, name: &Symbol) -> Option<usize> {
        match self {
            Self::Symbols(items) => items.iter().position(|param| param == name),
            Self::Fields(items) => items.iter().position(|param| &param.name == name),
        }
    }
}

/// A body to run by name.
pub(super) struct Callback<'a> {
    params: ParamNames<'a>,
    /// What each value it is given becomes before the body reads it.
    types: Vec<Option<ValType>>,
    /// The type of what it gives, for a value that does not tell its own.
    result: Option<ValType>,
    body: &'a Expr,
}

/// What a name that is run stands for.
#[derive(Clone, Copy)]
pub(super) enum Runs {
    Callback(Handle),
    /// A callback the component was not given.
    Nothing,
}

#[derive(Clone, Copy)]
pub(super) struct Handle {
    /// Its place in [`Expressions::callbacks`].
    id: usize,
    /// Where the body was written. A named action has none in the view that
    /// declares it: it reads the names in sight where it runs.
    home: Option<Home>,
    /// Whether a call may name the parameters.
    named: bool,
}

/// The names a callback was written among.
#[derive(Clone, Copy)]
struct Home {
    /// Its place in [`Expressions::frames`].
    frame: usize,
    /// Whether it runs while its component mounts, before the state of the
    /// view has a place of its own.
    mounting: bool,
}

/// A value a callback is given.
struct Given {
    value: Value,
    /// Written out at every read, for a literal.
    literal: bool,
}

/// What a call names, when it names a callback.
type Called<'e> = (Runs, &'e [Arg], Span);

pub(super) fn lookup_callback(expr: &Expr, scope: &Scope<'_>) -> Option<Runs> {
    match expr {
        Expr::Ident(name, _) => scope.callback(name),
        Expr::Member { base, field, .. } => {
            let Expr::Ident(name, _) = base.as_ref() else {
                return None;
            };
            scope.context_callback(name, field)
        }
        _ => None,
    }
}

fn called<'e>(expr: &'e Expr, scope: &Scope<'_>) -> Option<Called<'e>> {
    let Expr::Call { callee, args, span } = expr else {
        return None;
    };
    Some((lookup_callback(callee, scope)?, args, *span))
}

impl<'a> Expressions<'a> {
    pub(super) fn callback_argument(
        &self,
        callee: &Expr,
        env: &Scope<'_>,
        i: usize,
    ) -> Option<Kind> {
        match lookup_callback(callee, env) {
            Some(Runs::Callback(h)) => self.callbacks[h.id].types.get(i)?.map(|v| v.kind),
            Some(Runs::Nothing) => None,
            None => {
                let Expr::Ident(name, _) = callee else {
                    return None;
                };
                let param = self
                    .root
                    .helpers
                    .iter()
                    .find(|f| f.name == *name)?
                    .params
                    .get(i)?;
                Kind::from_scalar_type(param.ty.as_ref()?)
            }
        }
    }

    /// `let name = (params) => body`.
    pub(super) fn named_action(
        &mut self,
        params: &'a [Symbol],
        types: &[Option<Type>],
        body: &'a Expr,
    ) -> Result<Runs, Failure> {
        let types = (0..params.len())
            .map(|i| match types.get(i) {
                Some(Some(ty)) => self.val_type_from_type(ty).map(Some),
                _ => Ok(None),
            })
            .collect::<Result<_, _>>()?;
        let id = self.add_callback(Callback {
            params: ParamNames::Symbols(params),
            types,
            result: None,
            body,
        });
        Ok(Runs::Callback(Handle {
            id,
            home: None,
            named: true,
        }))
    }

    /// `fn name(params) -> ret => body` declared inside a view.
    pub(super) fn view_fn(
        &mut self,
        params: &'a [Param],
        ret: Option<&'a Type>,
        body: &'a Expr,
        generic: bool,
    ) -> Result<Runs, Failure> {
        let mut types = Vec::with_capacity(params.len());
        for param in params {
            if param.bind {
                return Err((param.span, "a function of a view takes no `bind`"));
            }
            // As for file-level generic helpers, specialize the body from
            // the checked argument types at each call site.
            let ty = param
                .ty
                .as_ref()
                .filter(|_| !generic)
                .map(|ty| self.val_type_from_type(ty));
            let mut ty = ty.transpose()?;
            if let Some(ty) = &mut ty {
                ty.optional |= param.optional;
            }
            types.push(ty);
        }
        let result = ret
            .filter(|_| !generic)
            .map(|ty| self.val_type_from_type(ty))
            .transpose()?;
        let id = self.add_callback(Callback {
            params: ParamNames::Fields(params),
            types,
            result,
            body,
        });
        Ok(Runs::Callback(Handle {
            id,
            home: None,
            named: true,
        }))
    }

    pub(super) fn forwards_argument(&self, runs: Runs) -> bool {
        let Runs::Callback(handle) = runs else {
            return false;
        };
        let cb = &self.callbacks[handle.id];
        handle.named
            && handle.home.is_none()
            && matches!((cb.params, cb.body), (ParamNames::Fields([p]), Expr::Ident(x, _)) if &p.name == x)
            && matches!(cb.types.as_slice(), [ty] if *ty == cb.result)
    }

    fn add_callback(&mut self, callback: Callback<'a>) -> usize {
        self.callbacks.push(callback);
        self.callbacks.len() - 1
    }

    /// The names a body written in `home` reads, except its parameters.
    fn names_in(&self, home: Home) -> &Scope<'a> {
        let frame = &self.frames[home.frame];
        if home.mounting {
            &frame.init_values
        } else {
            &frame.values
        }
    }

    /// What a call written in `scope` gives `callback`, in the order of its
    /// parameters.
    fn given(
        &mut self,
        callback: Handle,
        args: &[Arg],
        span: Span,
        scope: &Scope<'_>,
    ) -> Result<Vec<Given>, Failure> {
        let Handle { id, named, .. } = callback;
        let params = self.callbacks[id].params;
        let wrong = (
            span,
            "a callback is called with one value for each of its parameters",
        );
        if args.len() > params.len() {
            return Err(wrong);
        }
        let mut ordered = vec![None; params.len()];
        let mut next = 0;
        for arg in args {
            if arg.bind || (arg.name.is_some() && !named) {
                return Err((
                    arg.span,
                    "a callback takes plain values here, in their order",
                ));
            }
            let at = if let Some(name) = &arg.name {
                params.position(name).ok_or(wrong)?
            } else {
                next += 1;
                next - 1
            };
            if ordered[at].replace(&arg.value).is_some() {
                return Err(wrong);
            }
        }
        let mut given: Vec<Given> = Vec::with_capacity(params.len());
        // What is left out reads the ones before it.
        let mut before = (args.len() < params.len()).then(|| scope.child());
        for (i, arg) in ordered.into_iter().enumerate() {
            let wanted = self.callbacks[id].types[i];
            if let (Some(before), Some(last)) = (&mut before, given.last()) {
                before.insert(params.get(i - 1), last.value);
            }
            let (arg, among) = match (arg, params.default(i), &before) {
                (Some(arg), ..) => (arg, scope),
                (None, Some(default), Some(before)) => (default, before),
                _ => return Err(wrong),
            };
            let value = self.compile_in(arg, among, wanted)?;
            let value = self.coerce(value, wanted);
            let fits = wanted.map_or(value.kind != Kind::None, |wanted| {
                value.kind == wanted.kind && value.optional == wanted.optional
            });
            if !fits {
                let missing = value.optional && wanted.is_some_and(|ty| ty.kind == value.kind);
                return Err((
                    arg.span(),
                    if missing {
                        "this may be nothing, and the callback takes a value: say what it is then, with `??`"
                    } else {
                        "this value is not of the type the callback takes"
                    },
                ));
            }
            // A whole number given for a decimal becomes one.
            let decimal = value.decimal || wanted.is_some_and(|ty| ty.kind == Kind::Float);
            given.push(Given {
                value: value.with_decimal(decimal),
                literal: is_const_item(arg)
                    && !matches!(arg, Expr::Array(..) | Expr::Record { .. }),
            });
        }
        Ok(given)
    }

    /// Notes that the body of `id` is being compiled, for a call at `span`.
    fn enter(&mut self, id: usize, span: Span) -> Result<(), Failure> {
        if self.running.contains(&id) {
            return Err((span, "a callback that runs itself is not supported"));
        }
        self.running.push(id);
        Ok(())
    }

    /// The value of `expr` when it calls a callback in a place that only reads:
    /// the body is an expression among others, and writes nothing.
    pub(super) fn compile_callback(
        &mut self,
        expr: &Expr,
        scope: &Scope<'_>,
        expected: Option<ValType>,
    ) -> Option<Result<Value, Failure>> {
        let (runs, args, span) = called(expr, scope)?;
        let Runs::Callback(callback) = runs else {
            return Some(Ok(self.none(expected.map_or(Kind::None, |ty| ty.kind))));
        };
        Some(self.compile_body(callback, args, span, scope, expected))
    }

    fn compile_body(
        &mut self,
        callback: Handle,
        args: &[Arg],
        span: Span,
        scope: &Scope<'_>,
        expected: Option<ValType>,
    ) -> Result<Value, Failure> {
        let given = self.given(callback, args, span, scope)?;
        let params = self.callbacks[callback.id].params;
        let body = self.callbacks[callback.id].body;
        let result = self.callbacks[callback.id].result;
        if runs_action(body) {
            return Err((
                span,
                if self.in_action() {
                    "a callback that runs an action gives its value to a `let` or a `var` by itself: write `let x = …` before this"
                } else {
                    "a callback that runs an action can only be called in an action"
                },
            ));
        }
        let mut local = callback
            .home
            .map_or_else(|| scope.child(), |home| self.names_in(home).child());
        let mut held = Vec::new();
        for (i, given) in given.iter().enumerate() {
            let param = params.get(i);
            // Nothing is written meanwhile, so what has a place is read there.
            let read = if given.literal || given.value.place {
                given.value
            } else {
                let name = format!("_given{}", self.next_code());
                let read = self.stand_in(given.value, &name);
                held.push((name, given.value));
                read
            };
            local.insert(param, read);
        }
        self.enter(callback.id, span)?;
        let result = self.compile_in(body, &local, expected.or(result));
        self.running.pop();
        let result = result?;
        let code = self.code(result);
        if let Some(&(_, value)) = held.iter().find(|(name, _)| name == code) {
            return Ok(value);
        }
        held.retain(|(name, _)| mentions(code, name));
        if held.is_empty() {
            return Ok(result);
        }
        let mut text = String::from("{ ");
        for (name, value) in held {
            let _ = write!(text, "let {name} = {}; ", self.code(value));
        }
        text.push_str(&self.owned(result));
        text.push_str(" }");
        Ok(self.retold(result, text))
    }
}

impl<'a> Lower<'a> {
    /// Binds `param`, of a type `Fn(…)`, in the component whose names so far
    /// are `env`, to what the call in `parent` gives it. `frame` is the copy
    /// of the names of `parent` that the callbacks of one call share.
    pub(super) fn callback_param(
        &mut self,
        param: &'a Param,
        arg: Option<&'a Arg>,
        parent: &Bindings<'a>,
        env: &mut Bindings<'a>,
        frame: &mut Option<usize>,
    ) -> Result<(), Failure> {
        let (given, among, share_frame) = match (arg, &param.default) {
            (Some(arg), _) if arg.bind => {
                return Err((arg.span, "a callback is given by its name, without `bind`"));
            }
            (Some(arg), _) => (&arg.value, parent, true),
            // A default is written in the component, and reads the parameters
            // before it.
            (None, Some(default)) => (default, &*env, false),
            (None, None) => return Err((param.span, "missing component argument")),
        };
        let Some(ty) = param.ty.as_ref() else {
            return Err((param.span, "expected a type `Fn(…)`"));
        };
        let (live, mounting) =
            self.bind_callback_value(given, ty, param.span, among, share_frame, frame)?;
        env.writable.remove(&param.name);
        env.values.insert_callback(&param.name, live);
        env.init_values.insert_callback(&param.name, mounting);
        Ok(())
    }

    /// Resolves the `Fn(…)` fields of a `context` declaration for `provide`
    /// (or with `written = &[]` and an empty `env` for defaults).
    #[expect(clippy::type_complexity)]
    pub(super) fn context_callbacks(
        &mut self,
        decl_index: usize,
        written: &'a [Arg],
        span: Span,
        env: &Bindings<'a>,
    ) -> Result<(Vec<(&'a Symbol, Runs)>, Vec<(&'a Symbol, Runs)>), Failure> {
        let decl = &self.expressions.root.records[decl_index];
        let mut live_callbacks = Vec::new();
        let mut init_callbacks = Vec::new();
        let mut frame = None;
        let empty = Bindings::default();
        let mut empty_frame = None;
        for field in &decl.fields {
            if !matches!(field.ty, Type::Function { .. }) {
                continue;
            }
            let given = written
                .iter()
                .find(|arg| arg.name.as_ref() == Some(&field.name));
            let (live, mounting) = match (given, &field.default) {
                (Some(arg), _) if arg.bind => {
                    return Err((arg.span, "a callback is given by its name, without `bind`"));
                }
                (Some(arg), _) => self
                    .bind_callback_value(&arg.value, &field.ty, arg.span, env, true, &mut frame)?,
                (None, Some(default)) => self.bind_callback_value(
                    default,
                    &field.ty,
                    default.span(),
                    &empty,
                    false,
                    &mut empty_frame,
                )?,
                (None, None) => return Err((span, "store field requires a default value")),
            };
            live_callbacks.push((&field.name, live));
            init_callbacks.push((&field.name, mounting));
        }
        Ok((live_callbacks, init_callbacks))
    }

    fn bind_callback_value(
        &mut self,
        given: &'a Expr,
        ty: &'a Type,
        ty_span: Span,
        among: &Bindings<'a>,
        share_frame: bool,
        frame: &mut Option<usize>,
    ) -> Result<(Runs, Runs), Failure> {
        match given {
            Expr::Ident(name, _) if name.as_str() == "none" && !among.values.contains_key(name) => {
                Ok((Runs::Nothing, Runs::Nothing))
            }
            Expr::Lambda {
                params, body, span, ..
            } => {
                let Type::Function {
                    params: types, ret, ..
                } = ty
                else {
                    return Err((ty_span, "expected a type `Fn(…)`"));
                };
                if types.len() != params.len() {
                    return Err((
                        *span,
                        "this callback names more or fewer values than its type gives it",
                    ));
                }
                let frame = if share_frame {
                    self.shared_frame(among, frame)
                } else {
                    self.expressions.add_frame(among.child())
                };
                let types = types
                    .iter()
                    .map(|ty| self.expressions.val_type_from_type(ty).map(Some))
                    .collect::<Result<_, _>>()?;
                let result = ret
                    .as_deref()
                    .map(|ty| self.expressions.val_type_from_type(ty))
                    .transpose()?;
                let id = self.expressions.add_callback(Callback {
                    params: ParamNames::Symbols(params),
                    types,
                    result,
                    body,
                });
                let at = |mounting| {
                    Runs::Callback(Handle {
                        id,
                        home: Some(Home { frame, mounting }),
                        named: true,
                    })
                };
                Ok((at(false), at(true)))
            }
            Expr::Ident(_, span) | Expr::Member { span, .. } if share_frame => {
                let (Some(live), Some(mounting)) = (
                    lookup_callback(given, &among.values),
                    lookup_callback(given, &among.init_values),
                ) else {
                    return Err((*span, NOT_A_CALLBACK));
                };
                let mut handed = |runs, mounting| match runs {
                    Runs::Callback(Handle { id, home: None, .. }) => {
                        let frame = self.shared_frame(among, frame);
                        Runs::Callback(Handle {
                            id,
                            home: Some(Home { frame, mounting }),
                            named: false,
                        })
                    }
                    handed => handed,
                };
                Ok((handed(live, false), handed(mounting, true)))
            }
            Expr::Ternary { span, .. } | Expr::If { span, .. } => Err((
                *span,
                "which callback a component gets cannot depend on a running program: give it one that decides, `{ if … { a() } else { b() } }`",
            )),
            other => Err((other.span(), NOT_A_CALLBACK)),
        }
    }

    fn shared_frame(&mut self, names: &Bindings<'a>, frame: &mut Option<usize>) -> usize {
        *frame.get_or_insert_with(|| self.expressions.add_frame(names.child()))
    }

    /// Runs `callback` for a call at `span` in `env`: `run` compiles its body
    /// among its names. Gives the code before the body, which works out what
    /// the callback is given, and what `run` made: code, and the value it gives.
    fn inline(
        &mut self,
        callback: Handle,
        args: &'a [Arg],
        span: Span,
        env: &Bindings<'a>,
        run: impl FnOnce(&mut Self, &'a Expr, &Bindings<'a>) -> Result<(String, Option<Value>), Failure>,
    ) -> Result<(String, String, Option<Value>), Failure> {
        let given = self.expressions.given(callback, args, span, &env.values)?;
        let mut before = String::new();
        for given in &given {
            before.push_str(&self.refresh_for(given.value, env, span)?);
        }
        let params = self.expressions.callbacks[callback.id].params;
        let body = self.expressions.callbacks[callback.id].body;
        let mut local = match callback.home {
            Some(home) => self.expressions.frames[home.frame].child(),
            None => env.child(),
        };
        // Every `let` in sight of the caller is one of those in sight here.
        local.lets = super::copy_ids(&env.lets);
        let mut held = Vec::new();
        for (i, given) in given.iter().enumerate() {
            let param = params.get(i);
            let value = given.value;
            let read = if given.literal {
                value
            } else {
                let name = format!("_given{}", self.expressions.next_code());
                let lent = value.place && self.expressions.needs_copy(value.kind);
                let read = if lent {
                    self.expressions.stand_in(value, format!("(*{name})"))
                } else {
                    self.expressions.stand_in(value, name.as_str())
                };
                held.push((name, value, lent));
                read
            };
            local.writable.remove(param);
            local.values.push_local(param, read);
        }
        let start = self.flow.open();
        self.expressions.enter(callback.id, span)?;
        let was_in_callback = std::mem::replace(&mut self.in_callback, true);
        let result = run(self, body, &local);
        self.in_callback = was_in_callback;
        self.expressions.running.pop();
        let (code, made) = result?;
        for (name, value, lent) in held {
            let reads = made.is_some_and(|made| mentions(self.expressions.code(made), &name));
            if !reads && !mentions(&code, &name) {
                continue;
            }
            let _ = write!(before, "let {name} = ");
            if !lent {
                before.push_str(self.expressions.code(value));
            } else if self.flow.wrote_since(start, value, &self.expressions) {
                // The body writes what it was given, and goes on reading the
                // value it was called with.
                before.push('&');
                before.push_str(&self.expressions.owned(value));
            } else {
                let _ = write!(before, "&({})", self.expressions.code(value));
            }
            before.push_str(";\n");
        }
        self.flow.close(start);
        Ok((before, code, made))
    }

    /// The statement `expr`, when it calls a callback.
    pub(super) fn run_callback(
        &mut self,
        expr: &'a Expr,
        env: &Bindings<'a>,
        depth: usize,
    ) -> Option<Result<String, Failure>> {
        let (runs, args, span) = called(expr, &env.values)?;
        let Runs::Callback(callback) = runs else {
            // Not given: nothing runs, not even what it would be called with.
            return Some(Ok(String::new()));
        };
        let start = self.flow.open();
        let result = self.inline(callback, args, span, env, |s, body, local| {
            Ok((s.action(body, local, depth + 1)?, None))
        });
        self.flow.close(start);
        Some(result.map(|(before, code, _)| {
            if before.is_empty() {
                code
            } else {
                format!("{{\n{before}{code}}}\n")
            }
        }))
    }

    /// The value of `expr` where an action keeps it, after the code it needs
    /// first. A callback may run an action before it gives its value.
    pub(super) fn kept_value(
        &mut self,
        expr: &'a Expr,
        env: &Bindings<'a>,
        depth: usize,
        expected: Option<ValType>,
    ) -> Result<(String, Value), Failure> {
        if called(expr, &env.values).is_none() {
            let value = self.expressions.compile_in(expr, &env.values, expected)?;
            let value = self.expressions.coerce(value, expected);
            return Ok((self.refresh_for(value, env, expr.span())?, value));
        }
        let start = self.flow.open();
        let result = self.value_after(expr, env, depth, expected);
        self.flow.close(start);
        let (code, value) = result?;
        if code.is_empty() {
            return Ok((code, value));
        }
        let mut text = String::from("{\n");
        text.push_str(&code);
        text.push_str(&self.expressions.owned(value));
        text.push_str("\n}");
        Ok((String::new(), self.expressions.retold(value, text)))
    }

    /// The statements `expr` runs and the value it ends in.
    fn value_after(
        &mut self,
        expr: &'a Expr,
        env: &Bindings<'a>,
        depth: usize,
        expected: Option<ValType>,
    ) -> Result<(String, Value), Failure> {
        if depth >= 64 {
            return Err((expr.span(), "recursive or excessively nested action"));
        }
        match called(expr, &env.values) {
            Some((Runs::Callback(callback), args, span)) => {
                let (mut before, code, value) =
                    self.inline(callback, args, span, env, |s, body, local| {
                        let (code, value) = s.value_after(body, local, depth + 1, expected)?;
                        Ok((code, Some(value)))
                    })?;
                before.push_str(&code);
                let value = value.ok_or((span, "this callback gives no value"))?;
                Ok((before, value))
            }
            Some((Runs::Nothing, _, span)) => {
                if !expected.is_none_or(|ty| ty.optional) {
                    return Err((
                        span,
                        "this callback was not given here, so it has no value to give",
                    ));
                }
                let kind = expected.map_or(Kind::None, |ty| ty.kind);
                Ok((String::new(), self.expressions.none(kind)))
            }
            None => {
                if let Expr::Block(stmts, span) = expr {
                    let (last, before) = stmts
                        .split_last()
                        .ok_or((*span, "this callback gives no value"))?;
                    let mut code = String::new();
                    let mut local = env.child();
                    self.statements(before, &mut local, depth, &mut code)?;
                    let (more, value) = self.value_after(last, &local, depth + 1, expected)?;
                    code.push_str(&more);
                    return Ok((code, value));
                }
                if runs_action(expr) {
                    return Err((
                        expr.span(),
                        "a callback called for its value has to end in one, after its statements",
                    ));
                }
                self.kept_value(expr, env, depth, expected)
            }
        }
    }

    /// `name = f(…)`, where `f` is a callback: it runs, and then what it gave
    /// is written.
    pub(super) fn assign_called(
        &mut self,
        expr: &'a Expr,
        env: &Bindings<'a>,
        depth: usize,
    ) -> Option<Result<String, Failure>> {
        let Expr::Assign {
            target, op, value, ..
        } = expr
        else {
            return None;
        };
        let Expr::Ident(name, _) = &**target else {
            return None;
        };
        called(value, &env.values)?;
        let slot = env.values.get(name).copied()?;
        let start = self.flow.open();
        let result = self.write_called(expr, name, slot, *op, value, env, depth);
        self.flow.close(start);
        Some(result)
    }

    #[allow(clippy::too_many_arguments)]
    fn write_called(
        &mut self,
        expr: &'a Expr,
        name: &'a Symbol,
        slot: Value,
        op: AssignOp,
        value: &'a Expr,
        env: &Bindings<'a>,
        depth: usize,
    ) -> Result<String, Failure> {
        let (place, ty) = self.resolve_place(env, name, &[], expr.span())?;
        let wanted = if op == AssignOp::Assign {
            ty
        } else {
            ValType::plain(ty.kind)
        };
        let (before, value) = self.kept_value(value, env, depth, Some(wanted))?;
        let held = format!("_given{}", self.expressions.next_code());
        let mut out = format!("{{\n{before}let {held} = ");
        out.push_str(&self.expressions.owned(value));
        out.push_str(";\n");
        let value = self.expressions.retold(value, held);
        let write = self.assign_place(&place, ty, op, value, expr)?;
        out.push_str(&self.write_statement(write, Some(&slot), env, expr.span())?);
        out.push_str("}\n");
        Ok(out)
    }
}

const NOT_A_CALLBACK: &str = "a parameter of type `Fn(…)` takes a block, a lambda, an action or a callback by its name, or `none`";
