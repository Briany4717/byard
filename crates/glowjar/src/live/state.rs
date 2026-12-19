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

    /// The state the app sent. An injected controller that shows its fields
    /// (RFC-0077 Q4) is followed by a row for each, `name.field`, of kind
    /// `field`.
    #[must_use]
    pub fn from_info(info: StateInfo) -> Self {
        let mut bindings = Vec::with_capacity(info.bindings.len());
        for b in info.bindings {
            let fields = controller_fields(&b.value).map(|fields| {
                fields
                    .iter()
                    .filter_map(|pair| match pair.as_array().map(Vec::as_slice) {
                        Some([serde_json::Value::String(field), value]) => Some(LiveBinding {
                            name: format!("{}.{field}", b.name),
                            kind: "field".to_owned(),
                            value: show(value),
                            edit: String::new(),
                        }),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            });
            bindings.push(LiveBinding {
                value: match &fields {
                    // The fields are rows of their own.
                    Some(_) => b.value["controller"].as_str().unwrap_or("").to_owned(),
                    None => show(&b.value),
                },
                edit: if b.kind == "var" {
                    b.value.to_string()
                } else {
                    String::new()
                },
                name: b.name,
                kind: b.kind,
            });
            bindings.extend(fields.into_iter().flatten());
        }
        Self {
            inst: i64::from(info.inst),
            bindings,
        }
    }
}

/// The fields of a controller value, when it shows them.
fn controller_fields(value: &serde_json::Value) -> Option<&Vec<serde_json::Value>> {
    value.get("controller")?;
    value.get("fields")?.as_array()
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
    /// How long it waited for the pool to start it, in milliseconds, or -1
    /// where the app did not say.
    pub waited: i64,
    /// How long the pool ran it, in milliseconds, or -1 where the app did not
    /// say.
    pub ran: i64,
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
            waited: -1,
            ran: -1,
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
    if let Some([started, finished]) = info.ran {
        call.waited = ms(started).saturating_sub(call.at).max(0);
        call.ran = ms(finished).saturating_sub(ms(started));
    }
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
            ran: (phase == "done").then_some([4_000, 12_000]),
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
        assert_eq!(
            (calls[0].waited, calls[0].ran),
            (3, 8),
            "the pool's own times"
        );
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

    #[test]
    fn a_controllers_fields_follow_it_as_rows_of_their_own() {
        let state = LiveState::from_info(StateInfo {
            id: None,
            inst: 0,
            bindings: vec![BindingInfo {
                name: "stock".into(),
                kind: "inject".into(),
                value: json!({
                    "controller": "Stockroom",
                    "fields": [["count", 3], ["lock", {"locked": true}], ["db", {"opaque": "Pool"}]]
                }),
            }],
        });
        let rows: Vec<(&str, &str, &str)> = state
            .bindings
            .iter()
            .map(|b| (b.name.as_str(), b.kind.as_str(), b.value.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                // The fields are not written twice: the controller's own row
                // names its type.
                ("stock", "inject", "Stockroom"),
                ("stock.count", "field", "3"),
                ("stock.lock", "field", "locked"),
                ("stock.db", "field", "<Pool>"),
            ]
        );
        assert!(state.bindings.iter().all(|b| b.edit.is_empty()));
    }
}
