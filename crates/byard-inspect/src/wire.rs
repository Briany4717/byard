//! Values between the app's logic thread and the wire (RFC-0077 §5): a
//! [`Shown`] written as the JSON `byard_inspect_protocol::state` describes,
//! and a client's JSON read back as the value a `write_var` asks for.

use byard_core::inspect::{CallEvent, CallPhase, InstanceState, Shown};
use byard_inspect_protocol::{BindingInfo, CallInfo, StateInfo};
use serde_json::{Map, Number, Value, json};

/// The largest integer a JSON number holds exactly.
const EXACT: i64 = 1 << 53;

/// `shown` as JSON.
#[must_use]
pub(crate) fn to_json(shown: &Shown) -> Value {
    match shown {
        Shown::Unit => Value::Null,
        Shown::Bool(b) => Value::Bool(*b),
        Shown::Int(n) if (-EXACT..=EXACT).contains(n) => Value::from(*n),
        Shown::Int(n) => json!({ "int": n.to_string() }),
        Shown::Float(f) => {
            Number::from_f64(*f).map_or_else(|| json!({ "float": f.to_string() }), Value::Number)
        }
        Shown::Str { text, len } if text.len() == *len => Value::String(text.clone()),
        Shown::Str { text, len } => json!({ "str": text, "len": len }),
        Shown::List { items, len } => {
            let items: Vec<Value> = items.iter().map(to_json).collect();
            if items.len() == *len {
                Value::Array(items)
            } else {
                json!({ "list": items, "len": len })
            }
        }
        Shown::Map { pairs, len } => {
            let pairs: Vec<Value> = pairs
                .iter()
                .map(|(k, v)| Value::Array(vec![to_json(k), to_json(v)]))
                .collect();
            let mut object = Map::new();
            let cut = pairs.len() != *len;
            object.insert("map".into(), Value::Array(pairs));
            if cut {
                object.insert("len".into(), Value::from(*len));
            }
            Value::Object(object)
        }
        Shown::Record(fields) => json!({
            "record": fields
                .iter()
                .map(|(name, v)| json!([name, to_json(v)]))
                .collect::<Vec<_>>()
        }),
        Shown::Tuple(fields) => json!({
            "tuple": fields
                .iter()
                .map(|(name, v)| json!([name, to_json(v)]))
                .collect::<Vec<_>>()
        }),
        Shown::Fn(name) => json!({ "fn": name }),
        Shown::Controller { name, fields } if fields.is_empty() => json!({ "controller": name }),
        Shown::Controller { name, fields } => json!({
            "controller": name,
            "fields": fields
                .iter()
                .map(|(field, v)| json!([field, to_json(v)]))
                .collect::<Vec<_>>()
        }),
        Shown::Locked => json!({ "locked": true }),
        Shown::Opaque(type_name) => json!({ "opaque": type_name }),
        Shown::Theme(scheme) => json!({ "theme": scheme }),
        Shown::Bytes(len) => json!({ "bytes": len }),
    }
}

/// A client's JSON as the value it writes, or why it is not one: a value a
/// `var` can hold is a number, a text, a boolean, a list of those, or a
/// record (`{"record": [[name, value], …]}`).
pub(crate) fn from_json(value: &Value) -> Result<Shown, String> {
    match value {
        Value::Null => Ok(Shown::Unit),
        Value::Bool(b) => Ok(Shown::Bool(*b)),
        Value::Number(n) => n
            .as_i64()
            .map(Shown::Int)
            .or_else(|| n.as_f64().map(Shown::Float))
            .ok_or_else(|| format!("{n} is not a number Byard holds")),
        Value::String(s) => Ok(Shown::Str {
            text: s.clone(),
            len: s.len(),
        }),
        Value::Array(items) => {
            let items = items.iter().map(from_json).collect::<Result<Vec<_>, _>>()?;
            Ok(Shown::List {
                len: items.len(),
                items,
            })
        }
        Value::Object(object) => match (object.len(), object.iter().next()) {
            (1, Some((key, Value::String(n)))) if key == "int" => n
                .parse()
                .map(Shown::Int)
                .map_err(|_| format!("{n} is not an Int")),
            (1, Some((key, Value::Array(fields)))) if key == "record" => fields
                .iter()
                .map(|field| match field.as_array().map(Vec::as_slice) {
                    Some([Value::String(name), v]) => Ok((name.clone(), from_json(v)?)),
                    _ => Err("a record's field is written [name, value]".to_owned()),
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Shown::Record),
            _ => Err("only a number, a text, a boolean, a list or a record can be written".into()),
        },
    }
}

/// A watched instance's bindings as the wire sends them.
pub(crate) fn state_info(state: &InstanceState) -> StateInfo {
    StateInfo {
        id: None,
        inst: state.inst,
        bindings: state
            .bindings
            .iter()
            .map(|b| BindingInfo {
                name: b.name.clone(),
                kind: b.kind.as_str().to_owned(),
                value: to_json(&b.value),
            })
            .collect(),
    }
}

/// A call's event as the wire sends it.
pub(crate) fn call_info(event: &CallEvent) -> CallInfo {
    let (phase, args, value, answered, stream) = match &event.phase {
        CallPhase::Dispatched {
            args,
            answered,
            stream,
        } => (
            "dispatched",
            Some(args.iter().map(to_json).collect()),
            None,
            Some(*answered),
            *stream,
        ),
        CallPhase::Item(v) => ("item", None, Some(to_json(v)), None, false),
        CallPhase::Done(v) => ("done", None, Some(to_json(v)), None, false),
        CallPhase::Failed(v) => ("failed", None, Some(to_json(v)), None, false),
    };
    CallInfo {
        call: event.call,
        controller: event.controller.clone(),
        method: event.method.clone(),
        inst: event.inst,
        span: event.span.and_then(crate::diff::span),
        at_us: event.at_us,
        ran: event.ran,
        phase: phase.to_owned(),
        args,
        value,
        answered,
        stream,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_go_out_as_the_protocol_says() {
        assert_eq!(to_json(&Shown::Int(3)), json!(3));
        assert_eq!(
            to_json(&Shown::Int(i64::MAX)),
            json!({"int": i64::MAX.to_string()})
        );
        assert_eq!(to_json(&Shown::Float(f64::NAN)), json!({"float": "NaN"}));
        assert_eq!(to_json(&Shown::text("hi")), json!("hi"));
        assert_eq!(
            to_json(&Shown::List {
                items: vec![Shown::Int(1)],
                len: 300
            }),
            json!({"list": [1], "len": 300})
        );
        assert_eq!(
            to_json(&Shown::Tuple(vec![(
                Some("horizontal".into()),
                Shown::Int(12)
            )])),
            json!({"tuple": [["horizontal", 12]]})
        );
    }

    #[test]
    fn a_controller_goes_out_with_its_fields_when_it_shows_them() {
        let bare = Shown::Controller {
            name: "Echo".into(),
            fields: Vec::new(),
        };
        assert_eq!(to_json(&bare), json!({"controller": "Echo"}));
        let full = Shown::Controller {
            name: "Stockroom".into(),
            fields: vec![
                ("count".into(), Shown::Int(3)),
                ("lock".into(), Shown::Locked),
                ("db".into(), Shown::Opaque("Pool".into())),
            ],
        };
        assert_eq!(
            to_json(&full),
            json!({
                "controller": "Stockroom",
                "fields": [["count", 3], ["lock", {"locked": true}], ["db", {"opaque": "Pool"}]]
            })
        );
    }

    #[test]
    fn a_written_value_reads_back() {
        assert_eq!(from_json(&json!(4)), Ok(Shown::Int(4)));
        assert_eq!(from_json(&json!(4.5)), Ok(Shown::Float(4.5)));
        assert_eq!(from_json(&json!("x")), Ok(Shown::text("x")));
        assert_eq!(
            from_json(&json!({"record": [["n", 1]]})),
            Ok(Shown::Record(vec![("n".into(), Shown::Int(1))]))
        );
        assert!(from_json(&json!({"fn": "f"})).is_err());
    }
}
