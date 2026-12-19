//! View state and controller calls on the wire (RFC-0077 §5). Since 1.2.
//!
//! A value of the program is sent as JSON, as RFC-0077 §5 says: a number, a
//! text, a boolean or `null` as itself, a list as an array; and, in an object
//! with one key that says what it is, an `Int` past 2^53 (`{"int": "…"}`), a
//! `Float` that is not finite (`{"float": "NaN"}`), a map (`{"map": [[k, v],
//! …]}`), a record (`{"record": [[name, v], …]}`), a tuple (`{"tuple":
//! [[name or null, v], …]}`), a function (`{"fn": name}`), a controller
//! (`{"controller": name}`, with `"fields": [[name, v], …]` when it shows
//! them, since 1.3), a value the app holds a lock on (`{"locked": true}`),
//! one Byard cannot show, by its type (`{"opaque": name}`), the theme (`{"theme": scheme}`) and bytes
//! (`{"bytes": len}`). A list, a map or a text that was cut to its first page
//! is an object with the page and `"len"`: `{"list": […], "len": 5000}`,
//! `{"str": "…", "len": 9000}`. [`show`] writes any of them as a person reads
//! it.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::tree::Span;

/// The bindings of a watched view instance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StateInfo {
    /// The `watch` this answers, on the first one sent for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// The view instance, `0` for the root view.
    pub inst: u32,
    /// Its parameters, `var`s, `let`s and injected names.
    pub bindings: Vec<BindingInfo>,
}

/// One binding and its value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BindingInfo {
    /// The name.
    pub name: String,
    /// `param`, `var`, `let` or `inject`. Only a `var` can be written.
    pub kind: String,
    /// The value, as the module's documentation says.
    pub value: Value,
}

/// The answer to `write_var`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wrote {
    /// The request it answers.
    pub id: u64,
    /// Why the value was not written, or nothing when it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// A page of a long value, the answer to `more`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PageInfo {
    /// The request it answers.
    pub id: u64,
    /// Where the page starts: an item, or a byte of a text.
    pub from: u64,
    /// The page, with the whole value's length, or `null` when there is
    /// nothing to page.
    pub value: Value,
}

/// One event of a controller call, while a client watches `calls`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CallInfo {
    /// The call, the same for each of its events.
    pub call: u64,
    /// The controller.
    pub controller: String,
    /// The method.
    pub method: String,
    /// The view instance that made it.
    pub inst: u32,
    /// Where it is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
    /// Microseconds since the app started logging calls.
    pub at_us: u64,
    /// For the answer of a one-shot call, when the pool started and finished
    /// running it, in microseconds since the app started logging calls.
    /// Since 1.3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran: Option<[u64; 2]>,
    /// `dispatched`, `item`, `done` or `failed`.
    pub phase: String,
    /// The arguments, for `dispatched`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<Value>>,
    /// The value of `item` and `done`, or the error of `failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    /// For `dispatched`: whether anything waits for the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered: Option<bool>,
    /// For `dispatched`: whether it is a stream.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stream: bool,
}

/// The `of` of a `more` that pages the binding `name` of instance `inst`.
#[must_use]
pub fn page_of(inst: u32, name: &str) -> String {
    format!("state.{inst}.{name}")
}

/// The instance and binding a `more`'s `of` names, as [`page_of`] writes it.
#[must_use]
pub fn paged(of: &str) -> Option<(u32, &str)> {
    let rest = of.strip_prefix("state.")?;
    let (inst, name) = rest.split_once('.')?;
    Some((inst.parse().ok()?, name))
}

/// The longest a value is shown before [`show`] cuts it.
const SHOWN_MAX: usize = 120;

/// A value as a person reads it: `3`, `"Fuse"`, `[1, 2, 3]`, `{ name: Ada }`,
/// `(horizontal: 12)`, with a cut list or text marked with how long it is,
/// and the whole cut to about [`SHOWN_MAX`] characters.
#[must_use]
pub fn show(value: &Value) -> String {
    let mut out = String::new();
    write(value, &mut out);
    if out.chars().count() > SHOWN_MAX {
        let cut: String = out.chars().take(SHOWN_MAX - 1).collect();
        return format!("{cut}…");
    }
    out
}

fn write(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("none"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => {
            out.push('"');
            out.push_str(s);
            out.push('"');
        }
        Value::Array(items) => list(items, None, out),
        Value::Object(object) => {
            let len = object.get("len").and_then(Value::as_u64);
            // A controller with its fields, since 1.3: `Stockroom { products:
            // [...] }`.
            if let (Some(Value::String(name)), Some(Value::Array(fields))) =
                (object.get("controller"), object.get("fields"))
            {
                out.push_str(name);
                out.push(' ');
                pairs_of(fields, Shape::Record, None, out);
                return;
            }
            if let Some((key, inner)) = object.iter().find(|(k, _)| k.as_str() != "len") {
                match (key.as_str(), inner) {
                    ("int" | "float", Value::String(s)) => out.push_str(s),
                    ("str", Value::String(s)) => {
                        out.push('"');
                        out.push_str(s);
                        out.push('"');
                        if let Some(len) = len {
                            let _ = write!(out, "… ({len} bytes)");
                        }
                    }
                    ("list", Value::Array(items)) => list(items, len, out),
                    ("map", Value::Array(pairs)) => {
                        pairs_of(pairs, Shape::Map, len, out);
                    }
                    ("record", Value::Array(fields)) => pairs_of(fields, Shape::Record, None, out),
                    ("tuple", Value::Array(fields)) => pairs_of(fields, Shape::Tuple, None, out),
                    ("fn", Value::String(name)) => {
                        out.push_str("fn ");
                        out.push_str(name);
                    }
                    ("controller" | "theme", Value::String(name)) => out.push_str(name),
                    ("bytes", Value::Number(n)) => {
                        let _ = write!(out, "{n} bytes");
                    }
                    ("locked", _) => out.push_str("locked"),
                    ("opaque", Value::String(name)) => {
                        out.push('<');
                        out.push_str(name);
                        out.push('>');
                    }
                    _ => out.push_str(&inner.to_string()),
                }
            }
        }
    }
}

fn list(items: &[Value], len: Option<u64>, out: &mut String) {
    out.push('[');
    for (n, item) in items.iter().enumerate() {
        if n > 0 {
            out.push_str(", ");
        }
        write(item, out);
    }
    if let Some(len) = len {
        let _ = write!(out, ", … {len} in all");
    }
    out.push(']');
}

/// What a list of pairs is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// A map: each key, a value of its own, and its value.
    Map,
    /// A record: each field's name and value.
    Record,
    /// A tuple: each field's name, or `null`, and value.
    Tuple,
}

/// The pairs of a map, a record or a tuple, as each is written; a tuple's
/// field without a name shows only its value.
fn pairs_of(pairs: &[Value], shape: Shape, len: Option<u64>, out: &mut String) {
    let (open, close, sep) = match shape {
        Shape::Map => ("{", "}", " => "),
        Shape::Record => ("{ ", " }", ": "),
        Shape::Tuple => ("(", ")", ": "),
    };
    out.push_str(open);
    for (n, pair) in pairs.iter().enumerate() {
        if n > 0 {
            out.push_str(", ");
        }
        match pair.as_array().map(Vec::as_slice) {
            Some([Value::String(name), v]) if shape != Shape::Map => {
                out.push_str(name);
                out.push_str(sep);
                write(v, out);
            }
            Some([Value::Null, v]) if shape == Shape::Tuple => write(v, out),
            Some([k, v]) => {
                write(k, out);
                out.push_str(sep);
                write(v, out);
            }
            _ => write(pair, out),
        }
    }
    if let Some(len) = len {
        let _ = write!(out, ", … {len} in all");
    }
    out.push_str(close);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_read_as_they_are_written() {
        assert_eq!(show(&json!(3)), "3");
        assert_eq!(show(&json!("Fuse")), "\"Fuse\"");
        assert_eq!(show(&json!([1, 2])), "[1, 2]");
        assert_eq!(show(&json!(null)), "none");
        assert_eq!(
            show(&json!({"record": [["name", "Ada"], ["age", 36]]})),
            "{ name: \"Ada\", age: 36 }"
        );
        assert_eq!(
            show(&json!({"tuple": [["horizontal", 12]]})),
            "(horizontal: 12)"
        );
        assert_eq!(show(&json!({"tuple": [[null, 4], [null, 8]]})), "(4, 8)");
        assert_eq!(show(&json!({"map": [["a", 1]]})), "{\"a\" => 1}");
        assert_eq!(show(&json!({"list": [1], "len": 500})), "[1, … 500 in all]");
        assert_eq!(
            show(&json!({"int": "9007199254740993"})),
            "9007199254740993"
        );
        assert_eq!(show(&json!({"controller": "Inventory"})), "Inventory");
        assert_eq!(
            show(
                &json!({"controller": "Inventory", "fields": [["count", 3], ["lock", {"locked": true}], ["db", {"opaque": "Pool"}]]})
            ),
            "Inventory { count: 3, lock: locked, db: <Pool> }"
        );
    }

    #[test]
    fn a_long_value_is_cut() {
        let long = show(&json!("x".repeat(500)));
        assert_eq!(long.chars().count(), SHOWN_MAX);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn a_page_names_its_binding() {
        assert_eq!(page_of(3, "rows"), "state.3.rows");
        assert_eq!(paged("state.3.rows"), Some((3, "rows")));
        assert_eq!(paged("state.x.rows"), None);
        assert_eq!(paged("calls"), None);
    }
}
