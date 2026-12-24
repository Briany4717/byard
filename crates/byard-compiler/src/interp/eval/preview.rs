//! A preview's stand-ins for its controllers (RFC-0077 §7).
//!
//! A preview runs with no dispatcher: no controller of the app and no
//! capability runs. Each call is answered here instead, on the app clock, so
//! a headless picture of it is the same on every machine:
//!
//! - the first `answer` clause that names the controller and method, and
//!   whose patterns match the arguments, replies after its `after` delay;
//! - an unanswered `Store` call reads and writes an empty store of the
//!   preview's own, kept in memory;
//! - an unanswered `Json` call runs, since it reads nothing outside the
//!   program;
//! - any other unanswered call (`Http`, `System`, the app's own controllers)
//!   is not run: it waits for a reply that never comes, and is listed in
//!   [`Interpreter::not_run_in_preview`].

use byard_core::bridge::{Controller, ControllerId, HostValue, StreamItem};

use super::Interpreter;
use super::controller::Bridge;
use crate::diagnostics::Span;
use crate::interp::bridge::value_to_host;
use crate::parser::ast::{AnswerPattern, AnswerResult, Expr};
use crate::preview::{NotRun, Preview};
use crate::symbol::Symbol;

/// What a preview's runtime keeps.
#[derive(Default)]
pub(in crate::interp) struct PreviewState {
    /// The preview's `answer` clauses, in written order, their values worked
    /// out once, when the preview starts.
    clauses: Vec<Clause>,
    /// The preview's own store, empty to begin with: its entries in the
    /// order of their keys. A preview stores a handful, so a sorted list
    /// does it with less code than a map.
    store: Vec<(String, HostValue)>,
    /// The calls nothing answered, each call site and method once.
    not_run: Vec<NotRun>,
}

/// An `answer` clause with its values worked out.
struct Clause {
    /// The controller it answers.
    controller: Symbol,
    /// The method it answers.
    method: Symbol,
    /// One per argument: `None` for `_`, else the value it must equal.
    patterns: Vec<Option<HostValue>>,
    /// How long the first reply takes, ms of app time.
    after_ms: u64,
    /// What it replies.
    reply: Reply,
}

/// What a clause replies.
enum Reply {
    /// One reply, `ok` or `err`.
    Once(Result<HostValue, HostValue>),
    /// A stream's items, one every `every_ms` (all at once for 0).
    Items {
        every_ms: u64,
        items: Vec<HostValue>,
    },
}

impl Clause {
    /// Whether this is the clause for a call of `method` on `controller` with
    /// `args`: same controller, method and arity, and each pattern `_` or
    /// equal to its argument.
    fn answers(&self, controller: &Symbol, method: &str, args: &[HostValue]) -> bool {
        self.controller == *controller
            && self.method.as_str() == method
            && self.patterns.len() == args.len()
            && self
                .patterns
                .iter()
                .zip(args)
                .all(|(pattern, arg)| pattern.as_ref().is_none_or(|value| value == arg))
    }
}

/// A reply that arrives at `at_ms` of app time.
struct Due {
    at_ms: u64,
    continuation: u64,
    what: Arrival,
}

/// What arrives.
pub(super) enum Arrival {
    /// The one reply of a call.
    Reply(Result<HostValue, HostValue>),
    /// One item of a stream.
    Item(HostValue),
}

/// Replies on their way on the app clock, in the order they arrive: by time,
/// and those due at one time in the order they were made.
#[derive(Default)]
pub(super) struct OnTheirWay(Vec<Due>);

impl OnTheirWay {
    pub(super) fn push(&mut self, at_ms: u64, continuation: u64, what: Arrival) {
        let at = self.0.partition_point(|queued| queued.at_ms <= at_ms);
        self.0.insert(
            at,
            Due {
                at_ms,
                continuation,
                what,
            },
        );
    }

    /// When the first one arrives.
    fn next_ms(&self) -> Option<u64> {
        self.0.first().map(|due| due.at_ms)
    }

    /// Those that arrive at `now_ms` or before.
    fn take(&mut self, now_ms: u64) -> Vec<Due> {
        let arrived = self.0.partition_point(|due| due.at_ms <= now_ms);
        if arrived == 0 {
            return Vec::new();
        }
        let waiting = self.0.split_off(arrived);
        std::mem::replace(&mut self.0, waiting)
    }
}

impl Interpreter {
    /// Runs the program as preview `preview` (RFC-0077 §7): every controller
    /// a call in it can reach is bound, the calls are answered by its
    /// `answer` clauses or else as the module docs of
    /// [`preview`](crate::preview) say, and the replies follow the app clock.
    ///
    /// Call after [`load_views`](Self::load_views) and before
    /// [`lower_view`](Self::lower_view) of `preview.root`: an `inject`
    /// resolves when its view is lowered, and the answers' values, which may
    /// call the program's functions, are worked out here, once. A dispatcher
    /// set on this interpreter is not used while the preview runs.
    pub fn use_preview(&mut self, preview: &Preview) {
        self.use_virtual_timers();
        let mut names: Vec<&str> = byard_core::cap::provided_names();
        for name in preview
            .controllers
            .iter()
            .chain(preview.answers.iter().map(|answer| &answer.controller))
        {
            if !names.contains(&name.as_str()) {
                names.push(name.as_str());
            }
        }
        self.declare_controllers(&names);
        let clauses = preview
            .answers
            .iter()
            .map(|answer| Clause {
                controller: answer.controller.clone(),
                method: answer.method.clone(),
                patterns: answer
                    .patterns
                    .iter()
                    .map(|pattern| match pattern {
                        AnswerPattern::Any(_) => None,
                        AnswerPattern::Value(value) => Some(self.data_of(value)),
                    })
                    .collect(),
                after_ms: u64::from(answer.after_ms.unwrap_or(0)),
                reply: match &answer.result {
                    AnswerResult::Ok(value) => Reply::Once(Ok(self.data_of(value))),
                    AnswerResult::Err(value) => Reply::Once(Err(self.data_of(value))),
                    AnswerResult::Items { list, every_ms } => Reply::Items {
                        every_ms: u64::from(every_ms.unwrap_or(0)),
                        items: match self.data_of(list) {
                            HostValue::List(items) => items,
                            one => vec![one],
                        },
                    },
                },
            })
            .collect();
        self.bridge.preview = Some(Box::new(PreviewState {
            clauses,
            ..PreviewState::default()
        }));
    }

    /// The calls the preview did not answer, so did not run, in the order they
    /// were first made: each call site and method once. Empty when no preview
    /// runs.
    #[must_use]
    pub fn not_run_in_preview(&self) -> &[NotRun] {
        self.bridge
            .preview
            .as_ref()
            .map_or(&[], |state| state.not_run.as_slice())
    }

    /// Whether a preview runs.
    pub(super) fn in_preview(&self) -> bool {
        self.bridge.preview.is_some()
    }

    /// When the next reply that follows the app clock arrives, in ms of it.
    pub(super) fn next_due_ms(&self) -> Option<u64> {
        self.bridge.due.next_ms()
    }

    /// Answers one call the program made in a preview, or on a controller that
    /// something [stands in](super::stand_in) for. `continuation` is where its
    /// reply goes, 0 for a call that waits for none.
    pub(super) fn answer_in_preview(
        &mut self,
        controller: ControllerId,
        method: String,
        args: Vec<HostValue>,
        continuation: u64,
        span: Span,
    ) {
        let now = u64::from(self.now_ms);
        let stood_in = self.is_stood_in(controller);
        let Bridge {
            preview,
            declared_names,
            due,
            ..
        } = &mut self.bridge;
        let Some(state) = preview.as_deref_mut() else {
            if stood_in {
                self.ask_stand_in(controller, method, args, continuation);
            }
            return;
        };
        // A call on a controller that was never declared has no name, and no
        // clause answers it.
        let Some(name) = declared_names.get(&controller.0) else {
            record_not_run(&mut state.not_run, Symbol::intern("?"), method, span);
            return;
        };
        let picked = state
            .clauses
            .iter()
            .find(|clause| clause.answers(name, &method, &args));
        let mut push = |at_ms: u64, what: Arrival| due.push(at_ms, continuation, what);
        match picked.map(|clause| (clause.after_ms, &clause.reply)) {
            Some((after_ms, Reply::Once(result))) => {
                push(now + after_ms, Arrival::Reply(result.clone()));
            }
            Some((after_ms, Reply::Items { every_ms, items })) => {
                let mut at_ms = now + after_ms;
                for item in items {
                    push(at_ms, Arrival::Item(item.clone()));
                    at_ms += every_ms;
                }
            }
            None => match name.as_str() {
                "Store" => push(
                    now,
                    Arrival::Reply(store_call(&mut state.store, &method, &args)),
                ),
                "Json" => push(now, Arrival::Reply(run_json(&method, &args))),
                _ if stood_in => self.ask_stand_in(controller, method, args, continuation),
                _ => record_not_run(&mut state.not_run, name.clone(), method, span),
            },
        }
    }

    /// Delivers every reply that is due at `now_ms` of the app clock, in the
    /// order they were made, and schedules what their arms call.
    pub(super) fn deliver_due(&mut self, now_ms: u64) {
        let arrived = self.bridge.due.take(now_ms);
        if arrived.is_empty() {
            return;
        }
        for due in arrived {
            match due.what {
                Arrival::Reply(result) => {
                    self.resume(due.continuation, result);
                }
                Arrival::Item(item) => {
                    self.stream_item(StreamItem::new(due.continuation, item));
                }
            }
        }
        self.drain_commands();
        self.drain_calls();
    }

    /// The value of `expr` as data a controller would give. A value that is
    /// no data (a function) is given as nothing; the checker has seen to it
    /// that a value is data.
    fn data_of(&mut self, expr: &Expr) -> HostValue {
        value_to_host(&self.eval_pure(expr)).unwrap_or(HostValue::Unit)
    }
}

/// Records a call nothing answered, once per call site and method.
fn record_not_run(not_run: &mut Vec<NotRun>, controller: Symbol, method: String, span: Span) {
    let seen = not_run
        .iter()
        .any(|call| call.span == span && call.method == method && call.controller == controller);
    if !seen {
        not_run.push(NotRun {
            controller,
            method,
            span,
        });
    }
}

/// `method` of an in-memory store holding `store`, its entries in the order
/// of their keys, answered with the values and the error records of
/// `byard_core::cap::Store`.
fn store_call(
    store: &mut Vec<(String, HostValue)>,
    method: &str,
    args: &[HostValue],
) -> Result<HostValue, HostValue> {
    let key = match args.first() {
        Some(HostValue::Str(key)) => Some(key.as_str()),
        _ => None,
    };
    let find = |store: &[(String, HostValue)], key: &str| {
        store.binary_search_by(|(held, _)| held.as_str().cmp(key))
    };
    let bad = |what: &str| Err(byard_core::cap::error("bad_argument", what));
    match method {
        "get" => {
            let Some(key) = key else {
                return bad("`store.get` takes a key string");
            };
            let held = find(store, key)
                .ok()
                .and_then(|at| store.get(at))
                .map(|(_, value)| value);
            Ok(held
                .or_else(|| args.get(1))
                .cloned()
                .unwrap_or(HostValue::Unit))
        }
        "set" => {
            let Some(key) = key else {
                return bad("`store.set` takes a key string and a value");
            };
            let value = args.get(1).cloned().unwrap_or(HostValue::Unit);
            match find(store, key) {
                Ok(at) => {
                    if let Some(entry) = store.get_mut(at) {
                        entry.1 = value;
                    }
                }
                Err(at) => store.insert(at, (key.to_string(), value)),
            }
            Ok(HostValue::Unit)
        }
        "remove" => {
            let Some(key) = key else {
                return bad("`store.remove` takes a key string");
            };
            if let Ok(at) = find(store, key) {
                store.remove(at);
            }
            Ok(HostValue::Unit)
        }
        "keys" => Ok(HostValue::List(
            store
                .iter()
                .map(|(key, _)| HostValue::Str(key.clone()))
                .collect(),
        )),
        other => Err(byard_core::cap::error(
            "unknown_method",
            &format!("`Store` has no method `{other}`; try get, set, remove or keys"),
        )),
    }
}

/// `method` of the `Json` capability, run here: it reads nothing outside the
/// program, and its future is done when first polled.
fn run_json(method: &str, args: &[HostValue]) -> Result<HostValue, HostValue> {
    let mut future = byard_core::cap::Json.invoke(method, args.to_vec());
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    match future.as_mut().poll(&mut context) {
        std::task::Poll::Ready(result) => result,
        std::task::Poll::Pending => Err(byard_core::cap::error(
            "unavailable",
            "`Json` did not answer at once in this preview",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> HostValue {
        HostValue::Str(s.to_string())
    }

    #[test]
    fn the_preview_store_starts_empty_and_keeps_what_is_set() {
        let mut store = Vec::new();
        assert_eq!(
            store_call(&mut store, "get", &[text("theme"), text("light")]),
            Ok(text("light"))
        );
        assert_eq!(
            store_call(&mut store, "get", &[text("theme")]),
            Ok(HostValue::Unit)
        );
        store_call(&mut store, "set", &[text("theme"), text("dark")]).ok();
        store_call(&mut store, "set", &[text("city"), text("Oslo")]).ok();
        assert_eq!(
            store_call(&mut store, "get", &[text("theme"), text("light")]),
            Ok(text("dark"))
        );
        assert_eq!(
            store_call(&mut store, "keys", &[]),
            Ok(HostValue::List(vec![text("city"), text("theme")]))
        );
        store_call(&mut store, "remove", &[text("city")]).ok();
        assert_eq!(
            store_call(&mut store, "keys", &[]),
            Ok(HostValue::List(vec![text("theme")]))
        );
    }

    #[test]
    fn the_preview_store_refuses_what_the_app_store_refuses() {
        let mut store = Vec::new();
        let kind = |result: Result<HostValue, HostValue>| {
            result.err().and_then(|e| e.field("kind").cloned())
        };
        assert_eq!(
            kind(store_call(&mut store, "get", &[HostValue::Int(1)])),
            Some(text("bad_argument"))
        );
        assert_eq!(
            kind(store_call(&mut store, "clear", &[])),
            Some(text("unknown_method"))
        );
    }

    #[test]
    fn json_runs_in_a_preview() {
        let parsed = run_json("parse", &[text("{\"n\": 3}")]);
        assert_eq!(
            parsed.ok().and_then(|v| v.field("n").cloned()),
            Some(HostValue::Int(3))
        );
    }
}
