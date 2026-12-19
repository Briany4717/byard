//! A view instance's state and the app's controller calls, as the Live
//! window shows them (RFC-0077 §5).

use byard_inspect_protocol::state::show;
use byard_inspect_protocol::{CallInfo, StateInfo};

/// The most calls the timeline keeps; the oldest go first.
pub const KEPT_CALLS: usize = 100;

/// One binding of the watched view instance.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct LiveBinding {
    /// Its name.
    pub name: String,
    /// `param`, `var`, `let` or `inject`.
    pub kind: String,
    /// Its value as a person reads it.
    pub value: String,
    /// For a `var`, its value as JSON, which an edit starts from; empty for
    /// the rest.
    pub edit: String,
}

/// The state of the view instance that drew the inspected element.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct LiveState {
    /// The instance, `0` for the root view, `-1` while none is watched.
    pub inst: i64,
    /// Its bindings.
    pub bindings: Vec<LiveBinding>,
}

impl LiveState {
    /// No instance.
    #[must_use]
    pub fn none() -> Self {
        Self {
            inst: -1,
            bindings: Vec::new(),
        }
    }

    /// The state the app sent.
    #[must_use]
    pub fn from_info(info: StateInfo) -> Self {
        Self {
            inst: i64::from(info.inst),
            bindings: info
                .bindings
                .into_iter()
                .map(|b| LiveBinding {
                    value: show(&b.value),
                    edit: if b.kind == "var" {
                        b.value.to_string()
                    } else {
                        String::new()
                    },
                    name: b.name,
                    kind: b.kind,
                })
                .collect(),
        }
    }
}

/// One controller call on the timeline.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct LiveCall {
    /// The call's id in the app.
    pub call: i64,
    /// `Controller.method`.
    pub name: String,
    /// Its arguments, as they read.
    pub args: String,
    /// `pending`, `streaming`, `done`, `failed`, or `sent` for a call
    /// nothing waits for.
    pub status: String,
    /// What it answered, its last item, or its error.
    pub result: String,
    /// When it was dispatched, in milliseconds since the log started.
    pub at: i64,
    /// How long it took until its answer, or until now while pending, in
    /// milliseconds.
    pub ms: i64,
    /// How many items a stream delivered.
    pub items: i64,
}

/// Brings `calls` to the event `info`. A call is added when it is
/// dispatched; its later events update it in place.
pub fn apply_call(calls: &mut Vec<LiveCall>, info: CallInfo) {
    let ms = |at_us: u64| i64::try_from(at_us / 1000).unwrap_or(i64::MAX);
    let id = i64::try_from(info.call).unwrap_or(i64::MAX);
    if info.phase == "dispatched" {
        let args = info
            .args
            .iter()
            .flatten()
            .map(show)
            .collect::<Vec<_>>()
            .join(", ");
        let status = match (info.answered, info.stream) {
            (Some(false), _) => "sent",
            (_, true) => "streaming",
            _ => "pending",
        };
        let mut name = info.controller;
        name.push('.');
        name.push_str(&info.method);
        calls.push(LiveCall {
            call: id,
            name,
            args,
            status: status.to_owned(),
            result: String::new(),
            at: ms(info.at_us),
            ms: 0,
            items: 0,
        });
        if calls.len() > KEPT_CALLS {
            calls.drain(..calls.len() - KEPT_CALLS);
        }
        return;
    }
    let Some(call) = calls.iter_mut().rev().find(|c| c.call == id) else {
        return;
    };
    call.result = info.value.as_ref().map(show).unwrap_or_default();
    call.ms = ms(info.at_us).saturating_sub(call.at);
    match info.phase.as_str() {
        "item" => call.items += 1,
        "done" => "done".clone_into(&mut call.status),
        "failed" => "failed".clone_into(&mut call.status),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_inspect_protocol::BindingInfo;
    use serde_json::json;

    fn event(call: u64, phase: &str, at_us: u64) -> CallInfo {
        CallInfo {
            call,
            controller: "Inventory".into(),
            method: "products".into(),
            inst: 0,
            span: None,
            at_us,
            phase: phase.into(),
            args: (phase == "dispatched").then(|| vec![json!("q"), json!(2)]),
            value: (phase != "dispatched").then(|| json!([1, 2])),
            answered: (phase == "dispatched").then_some(true),
            stream: false,
        }
    }

    #[test]
    fn a_call_is_added_then_answered_in_place() {
        let mut calls = Vec::new();
        apply_call(&mut calls, event(7, "dispatched", 1_000));
        assert_eq!(calls[0].name, "Inventory.products");
        assert_eq!(calls[0].args, "\"q\", 2");
        assert_eq!(calls[0].status, "pending");
        apply_call(&mut calls, event(7, "done", 13_000));
        assert_eq!(calls.len(), 1);
        assert_eq!((calls[0].status.as_str(), calls[0].ms), ("done", 12));
        assert_eq!(calls[0].result, "[1, 2]");
    }

    #[test]
    fn the_timeline_keeps_the_newest_calls() {
        let mut calls = Vec::new();
        for n in 0..(KEPT_CALLS as u64 + 5) {
            apply_call(&mut calls, event(n, "dispatched", n));
        }
        assert_eq!(calls.len(), KEPT_CALLS);
        assert_eq!(calls[0].call, 5);
    }

    #[test]
    fn a_var_can_be_edited_from_its_json() {
        let state = LiveState::from_info(StateInfo {
            id: None,
            inst: 2,
            bindings: vec![
                BindingInfo {
                    name: "query".into(),
                    kind: "var".into(),
                    value: json!("fu"),
                },
                BindingInfo {
                    name: "shown".into(),
                    kind: "let".into(),
                    value: json!(3),
                },
            ],
        });
        assert_eq!(state.inst, 2);
        assert_eq!(state.bindings[0].value, "\"fu\"");
        assert_eq!(state.bindings[0].edit, "\"fu\"");
        assert_eq!(state.bindings[1].edit, "");
    }
}
