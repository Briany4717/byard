//! View state and controller calls for an inspect server (RFC-0077 §5): the
//! bindings of a watched view instance, a client's write to a `var`, the
//! pages of a long value, and the call log.
//!
//! Each view instance's bindings are kept as lowering leaves it (names and
//! the ids of their signals and memos, no values), only while inspect is
//! enabled. Their values are read when a client watches the instance, on the
//! frames that run while it does, and sent only when they changed. The call
//! log is `None` until a client watches calls, so a call costs one branch.

use byard_core::bridge::HostValue;
use byard_core::inspect::{
    Answer, Binding, BindingKind, CallEvent, CallPhase, FileSpan, InstanceState, LIST_PAGE, Page,
    PageRequest, Request, Shown, TEXT_PAGE, VarWrite,
};
use rustc_hash::FxHashMap;

use super::Interpreter;
use crate::diagnostics::Span;
use crate::interp::env::Value;
use crate::symbol::Symbol;

/// One binding of a view instance as lowering left it.
pub(super) type Bound = (Symbol, Value, BindingKind);

/// What a client watches of state and calls, and what was last sent.
#[derive(Default)]
pub(super) struct StateService {
    /// The view instances whose bindings are watched, `0` for the root.
    watched: Vec<u32>,
    /// What was last sent for each, to send only a change.
    sent: FxHashMap<u32, InstanceState>,
    /// Writes waiting for the next tick.
    writes: Vec<VarWrite>,
    /// Pages asked for.
    pages: Vec<PageRequest>,
    /// The call log, while a client watches calls.
    pub(super) calls: Option<CallLog>,
}

/// The calls in flight while calls are watched.
pub(super) struct CallLog {
    /// When recording started, on the engine's telemetry clock, which the
    /// pool's times are on too; events are timed from it.
    started_ns: u64,
    /// Each answered call in flight, by its continuation.
    open: FxHashMap<u64, OpenCall>,
    /// The id the next call that nothing answers is given: counted down from
    /// the top, so it never meets a continuation id.
    next_unanswered: u64,
}

/// A call as it is dispatched, for the log.
pub(super) struct DispatchedCall<'a> {
    /// The controller.
    pub(super) controller: byard_core::bridge::ControllerId,
    /// The method.
    pub(super) method: &'a str,
    /// The arguments.
    pub(super) args: &'a [HostValue],
    /// Its continuation, `0` when nothing waits for its answer.
    pub(super) continuation: u64,
    /// Whether it is a stream.
    pub(super) stream: bool,
    /// The view instance that made it.
    pub(super) inst: u32,
    /// Where it is written.
    pub(super) span: Span,
}

/// What a call's later events repeat of its first.
struct OpenCall {
    controller: String,
    method: String,
    inst: u32,
    span: Option<FileSpan>,
}

impl StateService {
    /// Takes in a request about state or calls, and gives back one of
    /// another kind, which is the caller's.
    pub(super) fn take(&mut self, request: Request) -> Option<Request> {
        match request {
            Request::State(insts) => {
                self.sent.retain(|inst, _| insts.contains(inst));
                self.watched = insts;
            }
            Request::Write(write) => self.writes.push(*write),
            Request::More(page) => self.pages.push(*page),
            Request::Calls(on) => {
                self.calls = on.then(|| CallLog {
                    started_ns: byard_core::telemetry::now_ns(),
                    open: FxHashMap::default(),
                    next_unanswered: u64::MAX,
                });
            }
            other => return Some(other),
        }
        None
    }

    /// Whether anything waits to be done on a frame.
    pub(super) fn busy(&self) -> bool {
        !self.watched.is_empty() || !self.pages.is_empty()
    }
}

impl Interpreter {
    /// Keeps the bindings lowering bound for view instance `inst` (`0` for
    /// the root), skipping the hidden ones no program can name. `params` are
    /// the view's parameters. Only while inspect is enabled.
    pub(super) fn inspect_note_bindings(
        &mut self,
        inst: u32,
        since: usize,
        params: &[crate::parser::ast::Param],
    ) {
        if !self.inspect.enabled {
            return;
        }
        let index = inst as usize;
        if self.inspect.bindings.len() <= index {
            self.inspect.bindings.resize_with(index + 1, Vec::new);
        }
        let kept = &mut self.inspect.bindings[index];
        kept.clear();
        for (name, value) in self.env.since(since) {
            if name.as_str().starts_with('$') {
                continue;
            }
            let kind = if params.iter().any(|p| &p.name == name) {
                BindingKind::Param
            } else {
                match value {
                    Value::Signal(_) => BindingKind::Var,
                    Value::Controller(_) | Value::Theme(_) => BindingKind::Inject,
                    _ => BindingKind::Let,
                }
            };
            // A name bound again in the same body shadows the first.
            kept.retain(|(n, _, _)| n != name);
            kept.push((name.clone(), value.clone(), kind));
        }
    }

    /// Applies the `var` writes clients asked for, before this tick's input,
    /// as an action would, and answers each.
    pub(super) fn inspect_apply_writes(&mut self) {
        if self.inspect.state.writes.is_empty() {
            return;
        }
        let writes = std::mem::take(&mut self.inspect.state.writes);
        for write in writes {
            let refused = self.write_watched(&write).err();
            if let Some(channel) = self.inspect.channel.as_ref() {
                channel.answer(Answer::Wrote {
                    id: write.id,
                    refused,
                });
            }
        }
    }

    /// Writes one `var`, or says why it cannot be written.
    fn write_watched(&mut self, write: &VarWrite) -> Result<(), String> {
        let bound = self
            .inspect
            .bindings
            .get(write.inst as usize)
            .and_then(|b| b.iter().find(|(n, _, _)| n.as_str() == write.name))
            .ok_or_else(|| format!("instance {} has no `{}`", write.inst, write.name))?;
        let (Value::Signal(sig), BindingKind::Var) = (&bound.1, bound.2) else {
            return Err(format!(
                "`{}` is a {}: only a `var` can be written",
                write.name,
                bound.2.as_str()
            ));
        };
        let sig = *sig;
        let value = converted(&write.value, &self.peek(sig))?;
        self.write_var(sig, value);
        self.inspect.service.repaint = true;
        Ok(())
    }

    /// Sends the watched instances whose values changed, and the pages asked
    /// for. Called at the start of each frame while one is watched.
    pub(super) fn inspect_send_state(&mut self) {
        if !self.inspect.state.busy() {
            return;
        }
        let _owned = super::inspect_events::tool_scope();
        let watched = std::mem::take(&mut self.inspect.state.watched);
        for &inst in &watched {
            let state = self.instance_state(inst);
            if self.inspect.state.sent.get(&inst) == Some(&state) {
                continue;
            }
            if let Some(channel) = self.inspect.channel.as_ref() {
                channel.answer(Answer::State(Box::new(state.clone())));
            }
            self.inspect.state.sent.insert(inst, state);
        }
        self.inspect.state.watched = watched;
        let pages = std::mem::take(&mut self.inspect.state.pages);
        for request in pages {
            let page = self.page(&request);
            if let Some(channel) = self.inspect.channel.as_ref() {
                channel.answer(Answer::Page(Box::new(page)));
            }
        }
    }

    /// The bindings of `inst` and their values now.
    fn instance_state(&mut self, inst: u32) -> InstanceState {
        let count = self.inspect.bindings.get(inst as usize).map_or(0, Vec::len);
        let mut bindings = Vec::with_capacity(count);
        for i in 0..count {
            let (name, value, kind) = &self.inspect.bindings[inst as usize][i];
            let (name, value, kind) = (name.as_str().to_owned(), value.clone(), *kind);
            bindings.push(Binding {
                name,
                kind,
                value: self.shown(&value),
            });
        }
        InstanceState { inst, bindings }
    }

    /// A page of a binding's long value.
    fn page(&mut self, request: &PageRequest) -> Page {
        let bound = self
            .inspect
            .bindings
            .get(request.inst as usize)
            .and_then(|b| b.iter().find(|(n, _, _)| n.as_str() == request.name))
            .map(|(_, value, _)| value.clone());
        let page = bound
            .map(|v| self.resolved(&v))
            .and_then(|value| match value {
                Value::List(items) => Some(Shown::List {
                    items: items
                        .iter()
                        .skip(request.from)
                        .take(LIST_PAGE)
                        .map(|v| self.shown(v))
                        .collect(),
                    len: items.len(),
                }),
                Value::Str(text) => {
                    let start = floor_boundary(&text, request.from);
                    let end = floor_boundary(&text, start.saturating_add(TEXT_PAGE));
                    Some(Shown::Str {
                        text: text[start..end].to_owned(),
                        len: text.len(),
                    })
                }
                Value::Map(map) => Some(Shown::Map {
                    pairs: map
                        .pairs()
                        .iter()
                        .skip(request.from)
                        .take(LIST_PAGE)
                        .map(|(k, v)| (self.shown(k), self.shown(v)))
                        .collect(),
                    len: map.len(),
                }),
                _ => None,
            });
        Page {
            id: request.id,
            from: request.from,
            page,
        }
    }

    /// `value` with a `var` or a `let` read to what it holds now.
    fn resolved(&mut self, value: &Value) -> Value {
        match value {
            Value::Signal(sig) => self.peek(*sig),
            Value::Memo(scope) => self.read_memo(*scope),
            other => other.clone(),
        }
    }

    /// A value of the program as an inspector shows it, long lists and texts
    /// cut to their first page.
    pub(super) fn shown(&mut self, value: &Value) -> Shown {
        match value {
            Value::Unit => Shown::Unit,
            Value::Bool(b) => Shown::Bool(*b),
            Value::Int(n) => Shown::Int(*n),
            Value::Float(f) => Shown::Float(*f),
            Value::Str(s) => Shown::text(s),
            Value::List(items) => Shown::List {
                items: items
                    .iter()
                    .take(LIST_PAGE)
                    .map(|v| self.shown(v))
                    .collect(),
                len: items.len(),
            },
            Value::Set(set) => Shown::List {
                items: set
                    .items()
                    .iter()
                    .take(LIST_PAGE)
                    .map(|v| self.shown(v))
                    .collect(),
                len: set.len(),
            },
            Value::Map(map) => Shown::Map {
                pairs: map
                    .pairs()
                    .iter()
                    .take(LIST_PAGE)
                    .map(|(k, v)| (self.shown(k), self.shown(v)))
                    .collect(),
                len: map.len(),
            },
            Value::Tuple(fields) => Shown::Tuple(
                fields
                    .iter()
                    .map(|(name, v)| (name.as_ref().map(|n| n.as_str().to_owned()), self.shown(v)))
                    .collect(),
            ),
            Value::Record(fields) => Shown::Record(
                fields
                    .iter()
                    .map(|(name, v)| (name.as_str().to_owned(), self.shown(v)))
                    .collect(),
            ),
            Value::Fn(_) => Shown::Fn("fn".to_owned()),
            Value::Controller(id) => self.shown_controller(*id),
            Value::Theme(sig) => {
                let dark = matches!(self.peek(*sig), Value::Bool(true));
                Shown::Theme(if dark { "dark" } else { "light" }.to_owned())
            }
            Value::Signal(sig) => {
                let now = self.peek(*sig);
                self.shown(&now)
            }
            Value::Memo(scope) => {
                let now = self.read_memo(*scope);
                self.shown(&now)
            }
        }
    }

    /// The controller `id`: its type name, and its fields when it writes
    /// them (RFC-0077 Q4, with `byard`'s `inspect` feature).
    fn shown_controller(&self, id: byard_core::bridge::ControllerId) -> Shown {
        let Some(controller) = self
            .bridge
            .dispatcher
            .as_ref()
            .and_then(|d| d.registry().get(id))
        else {
            return Shown::Controller {
                name: "controller".to_owned(),
                fields: Vec::new(),
            };
        };
        let mut fields = byard_core::bridge::FieldsWriter::new();
        controller.inspect_fields(&mut fields);
        Shown::Controller {
            name: controller.name().to_owned(),
            fields: fields.finish(),
        }
    }

    /// The type name of the controller `id` is registered as.
    fn controller_name(&self, id: byard_core::bridge::ControllerId) -> String {
        self.bridge
            .dispatcher
            .as_ref()
            .and_then(|d| d.registry().get(id))
            .map_or_else(|| "controller".to_owned(), |c| c.name().to_owned())
    }

    /// Logs a call dispatched, while calls are watched.
    pub(super) fn inspect_log_dispatch(&mut self, call: &DispatchedCall<'_>) {
        if self.inspect.state.calls.is_none() {
            return;
        }
        let name = self.controller_name(call.controller);
        let method_ref = self
            .bridge
            .dispatcher
            .as_ref()
            .and_then(|d| d.registry().get(call.controller))
            .and_then(|c| c.descriptor())
            .and_then(|d| d.methods.iter().find(|m| m.name == call.method));
        let args = call
            .args
            .iter()
            .enumerate()
            .filter(|(i, _)| !method_ref.is_some_and(|m| m.is_secret(*i)))
            .map(|(_, arg)| Shown::from_host(arg))
            .collect();
        let span = self.inspect.enabled.then(|| self.inspect.locate(call.span));
        let (method, continuation, inst) = (call.method, call.continuation, call.inst);
        let Some(log) = self.inspect.state.calls.as_mut() else {
            return;
        };
        let id = if continuation == 0 {
            log.next_unanswered -= 1;
            log.next_unanswered
        } else {
            log.open.insert(
                continuation,
                OpenCall {
                    controller: name.clone(),
                    method: method.to_owned(),
                    inst,
                    span,
                },
            );
            continuation
        };
        let event = CallEvent {
            call: id,
            controller: name,
            method: method.to_owned(),
            inst,
            span,
            at_us: micros(log.started_ns, byard_core::telemetry::now_ns()),
            ran: None,
            phase: CallPhase::Dispatched {
                args,
                answered: continuation != 0,
                stream: call.stream,
            },
        };
        if let Some(channel) = self.inspect.channel.as_ref() {
            channel.answer(Answer::Call(Box::new(event)));
        }
    }

    /// Logs what came back for the call `continuation`, while calls are
    /// watched: a stream's item (`last` false), or its end or a call's
    /// answer (`last` true), with when the pool ran it when that is known.
    pub(super) fn inspect_log_answer(
        &mut self,
        continuation: u64,
        phase: CallPhase,
        last: bool,
        pool: Option<byard_core::bridge::PoolTimes>,
    ) {
        let Some(log) = self.inspect.state.calls.as_mut() else {
            return;
        };
        let open = if last {
            log.open.remove(&continuation)
        } else {
            log.open.get(&continuation).map(|o| OpenCall {
                controller: o.controller.clone(),
                method: o.method.clone(),
                inst: o.inst,
                span: o.span,
            })
        };
        let Some(open) = open else {
            return;
        };
        let event = CallEvent {
            call: continuation,
            controller: open.controller,
            method: open.method,
            inst: open.inst,
            span: open.span,
            at_us: micros(log.started_ns, byard_core::telemetry::now_ns()),
            ran: pool.map(|p| {
                [
                    micros(log.started_ns, p.started_ns),
                    micros(log.started_ns, p.finished_ns),
                ]
            }),
            phase,
        };
        if let Some(channel) = self.inspect.channel.as_ref() {
            channel.answer(Answer::Call(Box::new(event)));
        }
    }
}

/// Microseconds from `started_ns` to `at_ns` on the telemetry clock; 0 for
/// a time before the log started.
const fn micros(started_ns: u64, at_ns: u64) -> u64 {
    at_ns.saturating_sub(started_ns) / 1_000
}

/// The largest character boundary of `text` at or before `at`.
fn floor_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// `value` as a value of the type `now` has, or why it is not one: what a
/// literal of that type accepts (an `Int` where a `Float` goes).
fn converted(value: &Shown, now: &Value) -> Result<Value, String> {
    let wanted = type_name(now);
    let wrong = || format!("the value is not a {wanted}");
    match (value, now) {
        (Shown::Int(n), Value::Int(_)) => Ok(Value::Int(*n)),
        #[allow(
            clippy::cast_precision_loss,
            reason = "as a literal `1` reads where a `Float` goes"
        )]
        (Shown::Int(n), Value::Float(_)) => Ok(Value::Float(*n as f64)),
        (Shown::Float(f), Value::Float(_)) => Ok(Value::Float(*f)),
        (Shown::Bool(b), Value::Bool(_)) => Ok(Value::Bool(*b)),
        (Shown::Str { text, len }, Value::Str(_)) if text.len() == *len => {
            Ok(Value::Str(text.clone()))
        }
        (Shown::List { items, len }, Value::List(old)) if items.len() == *len => {
            // Each item as the list's first item is, or as itself when the
            // list was empty.
            let model = old.first();
            items
                .iter()
                .map(|item| match model {
                    Some(model) => converted(item, model),
                    None => plain(item).ok_or_else(wrong),
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Value::List)
        }
        (Shown::Record(fields), Value::Record(old)) => old
            .iter()
            .map(|(name, model)| {
                let given = fields
                    .iter()
                    .find(|(n, _)| n == name.as_str())
                    .ok_or_else(|| format!("the record has no `{}`", name.as_str()))?;
                Ok((name.clone(), converted(&given.1, model)?))
            })
            .collect::<Result<Vec<_>, String>>()
            .map(Value::Record),
        (Shown::Unit, Value::Unit) => Ok(Value::Unit),
        _ => Err(wrong()),
    }
}

/// A scalar value as itself, for an item of an empty list.
fn plain(value: &Shown) -> Option<Value> {
    match value {
        Shown::Int(n) => Some(Value::Int(*n)),
        Shown::Float(f) => Some(Value::Float(*f)),
        Shown::Bool(b) => Some(Value::Bool(*b)),
        Shown::Str { text, len } if text.len() == *len => Some(Value::Str(text.clone())),
        _ => None,
    }
}

/// The name of `value`'s type, for a refusal.
const fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Int(_) => "Int",
        Value::Float(_) => "Float",
        Value::Bool(_) => "Bool",
        Value::Str(_) => "Str",
        Value::List(_) => "List",
        Value::Map(_) => "Map",
        Value::Set(_) => "Set",
        Value::Record(_) => "record",
        Value::Tuple(_) => "tuple",
        _ => "value a tool can write",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_written_value_takes_the_type_the_var_has() {
        assert_eq!(converted(&Shown::Int(3), &Value::Int(0)), Ok(Value::Int(3)));
        assert_eq!(
            converted(&Shown::Int(3), &Value::Float(0.5)),
            Ok(Value::Float(3.0))
        );
        assert_eq!(
            converted(&Shown::text("hi"), &Value::Str(String::new())),
            Ok(Value::Str("hi".into()))
        );
        assert_eq!(
            converted(&Shown::Bool(true), &Value::Int(0)),
            Err("the value is not a Int".into())
        );
        let list = Shown::List {
            items: vec![Shown::Int(1), Shown::Int(2)],
            len: 2,
        };
        assert_eq!(
            converted(&list, &Value::List(vec![Value::Float(0.0)])),
            Ok(Value::List(vec![Value::Float(1.0), Value::Float(2.0)]))
        );
        // A cut text is not the whole value.
        let cut = Shown::Str {
            text: "ab".into(),
            len: 5000,
        };
        assert!(converted(&cut, &Value::Str(String::new())).is_err());
    }

    #[test]
    fn a_page_ends_on_a_character() {
        assert_eq!(floor_boundary("añb", 2), 1);
        assert_eq!(floor_boundary("añb", 10), 4);
    }

    #[test]
    fn secret_arguments_are_omitted_from_dispatch_log() {
        use std::sync::Arc;

        use byard_core::bridge::contract::{AnswerRef, Descriptor, FieldRef, MethodRef, TypeRef};
        use byard_core::bridge::{BoxFuture, Controller, ControllerRegistry, Dispatcher};
        use byard_core::inspect::InspectChannel;
        use byard_core::relay::Relay;

        static AUTH_DESC: Descriptor = Descriptor {
            name: "Auth",
            version: 1,
            needs: &[],
            methods: &[MethodRef {
                name: "login",
                doc: "",
                params: &[
                    FieldRef {
                        name: "user",
                        ty: TypeRef::Str,
                    },
                    FieldRef {
                        name: "password",
                        ty: TypeRef::Str,
                    },
                ],
                secret: &[1],
                answer: AnswerRef::Once(TypeRef::Bool),
                err: None,
                mode: None,
            }],
        };

        struct Auth;
        impl Controller for Auth {
            fn descriptor(&self) -> Option<&'static Descriptor> {
                Some(&AUTH_DESC)
            }

            fn type_name(&self) -> &'static str {
                "Auth"
            }

            fn invoke(
                &self,
                _method: &str,
                _args: Vec<HostValue>,
            ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
                Box::pin(async { Ok(HostValue::Bool(true)) })
            }
        }

        let relay = Relay::new().unwrap_or_else(|e| panic!("relay: {e}"));
        let mut registry = ControllerRegistry::new();
        let controller = registry.insert(Arc::new(Auth));
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
        let channel = Arc::new(InspectChannel::detached());
        let mut interp = Interpreter::new();
        interp.set_dispatcher(dispatcher);
        interp.enable_inspect(Arc::clone(&channel));
        interp.inspect.state.take(Request::Calls(true));

        let args = [
            HostValue::Str("alice".to_owned()),
            HostValue::Str("s3cr3t".to_owned()),
        ];
        interp.inspect_log_dispatch(&DispatchedCall {
            controller,
            method: "login",
            args: &args,
            continuation: 1,
            stream: false,
            inst: 0,
            span: Span::new(0, 0),
        });

        let Some(Answer::Call(event)) = channel.take_answer() else {
            panic!("expected Answer::Call");
        };
        assert_eq!(
            event.phase,
            CallPhase::Dispatched {
                args: vec![Shown::text("alice")],
                answered: true,
                stream: false,
            }
        );
    }
}
