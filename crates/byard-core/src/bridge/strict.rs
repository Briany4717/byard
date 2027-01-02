//! Check a message while crossing the boundary. A cursor borrows the one
//! budget for all arguments. Paths are built only as a failure unwinds.

use super::contract::{AnswerRef, FieldRef, MethodRef, ShapeRef, TypeRef as T};
use super::{HostValue as V, HostValueError as Error};

/// Maximum nesting depth of a value crossing the controller boundary (RFC-0080 §6).
pub const MAX_DEPTH: usize = 32;

/// Maximum measured size of a single controller message in bytes (RFC-0080 §6).
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum number of calls and streams in flight for one process controller.
#[cfg(feature = "process-controllers")]
pub const MAX_IN_FLIGHT: usize = 1024;

const LARGE: &str = "controller message exceeds 32 levels or 16 MiB";

/// The budget shared by the values in one controller message.
#[derive(Default)]
pub struct Message {
    used: usize,
}

impl Message {
    fn charge(&mut self, depth: usize, bytes: usize) -> Result<(), Error> {
        if depth > MAX_DEPTH || bytes > MAX_MESSAGE_BYTES - self.used {
            return Err(Error::new(LARGE));
        }
        self.used += bytes;
        Ok(())
    }

    /// Convert one argument, charging it to the same message as its siblings.
    ///
    /// # Errors
    /// Returns the error to deliver in place of invoking the controller.
    pub fn argument(
        &mut self,
        method: &MethodRef,
        index: usize,
        value: impl Cross,
    ) -> Result<V, V> {
        let Some(param) = method.params.get(index) else {
            return Err(super::arguments::refused(
                "bad_argument",
                "too many arguments",
                "",
            ));
        };
        value
            .cross(self, param.ty, 0)
            .map_err(|e| refused("bad_argument", &e.in_field(param.name)))
    }

    /// Check a leaf and canonicalise floats.
    ///
    /// # Errors
    /// Fails on a mismatched type or an exhausted budget.
    pub fn scalar(&mut self, mut value: V, ty: T, depth: usize) -> Result<V, Error> {
        self.leaf(&mut value, ty, depth)?;
        Ok(value)
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn leaf(&mut self, value: &mut V, ty: T, depth: usize) -> Result<(), Error> {
        self.charge(depth, 8)?;
        if let V::Str(text) = value {
            self.charge(depth, text.len())?;
        }
        if matches!(value, V::Unit) && matches!(ty, T::Optional(_)) {
            return Ok(());
        }
        match (inner(ty), &*value) {
            (_, V::Bytes(_)) => return Err(Error::new("bytes are only available to native views")),
            (T::Any, V::Unit | V::Bool(_) | V::Int(_) | V::Str(_))
            | (T::Nothing, V::Unit)
            | (T::Bool, V::Bool(_))
            | (T::Str, V::Str(_))
            | (T::Duration, V::Int(0..)) => {}
            (T::Int { min, max }, V::Int(i)) if (min..=max).contains(i) => {}
            (T::Float, V::Int(i)) => *value = V::Float(*i as f64),
            (T::Float32, V::Int(i)) => *value = V::Float(f64::from(*i as f32)),
            (T::Float | T::Float32 | T::Any, V::Float(f)) => {
                if f.is_nan() {
                    *value = V::Float(f64::NAN);
                } else if matches!(inner(ty), T::Float32) {
                    let rounded = *f as f32;
                    if f.is_finite() && !rounded.is_finite() {
                        return Err(mismatch(ty));
                    }
                    *value = V::Float(f64::from(rounded));
                }
            }
            (T::Named { shape, .. }, V::Str(name)) => {
                if !matches!(shape(), ShapeRef::Enum(cases) if cases.iter().any(|c| c.name == name && c.fields.is_empty()))
                {
                    return Err(mismatch(ty));
                }
            }
            _ => return Err(mismatch(ty)),
        }
        Ok(())
    }

    /// Begin a list, set or map.
    ///
    /// # Errors
    /// Fails when a collection cannot cross here.
    pub fn collection(&mut self, ty: T, depth: usize) -> Result<T, Error> {
        self.charge(depth, 8)?;
        match inner(ty) {
            t @ (T::List(_) | T::Set(_) | T::Map(_, _) | T::Any) => Ok(t),
            _ => Err(mismatch(ty)),
        }
    }

    /// Match a record by name before taking its fields.
    ///
    /// # Errors
    /// Fails on a missing field, unknown case or exhausted budget.
    pub fn record(
        &mut self,
        ty: T,
        depth: usize,
        case: Option<&str>,
        has: impl Fn(&str) -> bool,
    ) -> Result<&'static [FieldRef], Error> {
        self.charge(depth, 8)?;
        let fields = match inner(ty) {
            T::Any => return Ok(&[]),
            T::Named { shape, .. } => match shape() {
                ShapeRef::Record(fields) => *fields,
                ShapeRef::Enum(cases) => {
                    cases
                        .iter()
                        .find(|c| Some(c.name) == case && !c.fields.is_empty())
                        .ok_or_else(|| Error::new("unknown or missing case").in_field("case"))?
                        .fields
                }
                ShapeRef::Error(kinds) => kinds
                    .iter()
                    .find(|kind| Some(kind.name) == case)
                    .map_or(&[][..], |kind| kind.fields),
            },
            _ => return Err(mismatch(ty)),
        };
        for f in fields {
            if !matches!(f.ty, T::Optional(_)) && !has(f.name) {
                return Err(Error::new("missing required field").in_field(f.name));
            }
        }
        Ok(fields)
    }
}

/// A value consumed in one pass, either from a view or from the wire.
pub trait Cross: Sized {
    /// # Errors
    /// Returns the location of the first value that cannot cross.
    fn cross(self, message: &mut Message, ty: T, depth: usize) -> Result<V, Error>;
}

fn inner(ty: T) -> T {
    if let T::Optional(t) = ty { *t } else { ty }
}

fn mismatch(ty: T) -> Error {
    let name = match inner(ty) {
        T::Int { min, max } => return Error::new(format!("expected an Int in {min}..={max}")),
        T::Named { name, .. } => name,
        T::Float32 => "Float representable as f32",
        T::Float => "Float",
        T::Duration => "nonnegative Duration",
        T::Str => "Str",
        T::Bool => "Bool",
        T::List(_) => "List",
        T::Set(_) => "Set",
        T::Map(_, _) => "Map",
        T::Nothing => "nothing",
        T::Any | T::Optional(_) => "a data value",
    };
    Error::new(format!("expected {name}"))
}

fn refused(kind: &str, e: &Error) -> V {
    if e.message() == LARGE {
        return crate::cap::error("too_large", LARGE);
    }
    super::arguments::refused(kind, &e.to_string(), e.path())
}

impl Cross for V {
    fn cross(mut self, message: &mut Message, ty: T, depth: usize) -> Result<Self, Error> {
        message.visit(&mut self, ty, depth)?;
        Ok(self)
    }
}

/// Whether `value` crosses to a view as a field of an answer that says little
/// besides, for a controller whose data came from outside the program.
///
/// # Errors
/// Fails when it is larger or deeper than a controller message can be.
pub fn fits(value: &mut V) -> Result<(), Error> {
    const BESIDE: usize = 1024;
    Message { used: BESIDE }.visit(value, T::Any, 1)
}

impl Message {
    fn visit(&mut self, value: &mut V, ty: T, depth: usize) -> Result<(), Error> {
        match value {
            V::List(items) => {
                let collection = self.collection(ty, depth)?;
                for (i, item) in items.iter_mut().enumerate() {
                    match collection {
                        T::Map(k, v) => self.entry(item, *k, *v, depth),
                        T::List(t) | T::Set(t) => self.visit(item, *t, depth + 1),
                        _ => self.visit(item, T::Any, depth + 1),
                    }
                    .map_err(|e| e.in_item(i))?;
                }
            }
            V::Record(fields) => {
                let tag = match inner(ty) {
                    T::Named { shape, .. } => match shape() {
                        ShapeRef::Record(_) => None,
                        ShapeRef::Enum(_) => Some("case"),
                        ShapeRef::Error(_) => Some("kind"),
                    },
                    _ => None,
                };
                let case = tag.and_then(|tag| {
                    fields.iter().find_map(|(name, v)| match v {
                        V::Str(s) if name == tag => Some(s.as_str()),
                        _ => None,
                    })
                });
                let types = self.record(ty, depth, case, |key| {
                    fields.iter().any(|(name, _)| name == key)
                })?;
                for (name, v) in fields {
                    let ty = types
                        .iter()
                        .find(|f| f.name == name)
                        .map_or(T::Any, |f| f.ty);
                    self.visit(v, ty, depth + 1).map_err(|e| e.in_field(name))?;
                }
            }
            scalar => self.leaf(scalar, ty, depth)?,
        }
        Ok(())
    }

    fn entry(&mut self, value: &mut V, key: T, item: T, depth: usize) -> Result<(), Error> {
        let V::Record(fields) = value else {
            return Err(Error::new("expected a map entry"));
        };
        let mut seen = [false; 2];
        for (name, v) in fields {
            let ty = match name.as_str() {
                "key" => {
                    seen[0] = true;
                    key
                }
                "value" => {
                    seen[1] = true;
                    item
                }
                _ => T::Any,
            };
            self.visit(v, ty, depth + 1).map_err(|e| e.in_field(name))?;
        }
        if seen != [true, true] {
            return Err(Error::new("missing field").in_field(if seen[0] {
                "value"
            } else {
                "key"
            }));
        }
        Ok(())
    }
}

pub(super) fn answer(method: Option<&MethodRef>, result: Result<V, V>) -> Result<V, V> {
    let Some(method) = method else {
        return result;
    };
    let mut message = Message::default();
    match result {
        Ok(value) => {
            let (AnswerRef::Once(ty) | AnswerRef::Each(ty)) = method.answer;
            value
                .cross(&mut message, ty, 0)
                .map_err(|e| refused("bad_reply", &e))
        }
        Err(error) => {
            let error = match error {
                V::Str(text) => V::Record(vec![
                    ("kind".into(), V::Str("failed".into())),
                    ("message".into(), V::Str(text)),
                ]),
                e if matches!(e.field("kind"), Some(V::Str(_)))
                    && matches!(e.field("message"), Some(V::Str(_))) =>
                {
                    e
                }
                _ => crate::cap::error("failed", "controller call failed"),
            };
            let ty = match method.err {
                Some(t @ T::Named { shape, .. }) if matches!(shape(), ShapeRef::Error(_)) => t,
                _ => T::Any,
            };
            Err(error
                .cross(&mut message, ty, 0)
                .unwrap_or_else(|e| refused("bad_reply", &e)))
        }
    }
}

#[cfg(feature = "process-controllers")]
fn too_large(message: &str) -> V {
    crate::cap::error("too_large", message)
}

/// Checks that the combined depth and byte size of `args` stay within RFC-0080 §6 limits.
#[cfg(feature = "process-controllers")]
pub fn check_host_args(args: &[V]) -> Result<(), V> {
    let mut total: usize = 8;
    for arg in args {
        total = add_host_size(arg, 1, total)?;
    }
    Ok(())
}

#[cfg(feature = "process-controllers")]
fn add_host_size(value: &V, depth: usize, total: usize) -> Result<usize, V> {
    if depth > MAX_DEPTH {
        return Err(too_large(&format!(
            "value nesting exceeds limit of {MAX_DEPTH} levels"
        )));
    }
    let next = match value {
        V::Unit | V::Bool(_) | V::Int(_) | V::Float(_) => total.saturating_add(8),
        V::Str(s) => total.saturating_add(s.len()).saturating_add(8),
        V::Bytes(b) => total.saturating_add(b.len()).saturating_add(8),
        V::List(items) => {
            let mut acc = total.saturating_add(8);
            if acc > MAX_MESSAGE_BYTES {
                return Err(too_large(&format!(
                    "message exceeds limit of {MAX_MESSAGE_BYTES} bytes"
                )));
            }
            for item in items {
                acc = add_host_size(item, depth + 1, acc)?;
            }
            acc
        }
        V::Record(fields) => {
            let mut acc = total.saturating_add(8);
            if acc > MAX_MESSAGE_BYTES {
                return Err(too_large(&format!(
                    "message exceeds limit of {MAX_MESSAGE_BYTES} bytes"
                )));
            }
            for (_, v) in fields {
                acc = add_host_size(v, depth + 1, acc)?;
            }
            acc
        }
    };
    if next > MAX_MESSAGE_BYTES {
        return Err(too_large(&format!(
            "message exceeds limit of {MAX_MESSAGE_BYTES} bytes"
        )));
    }
    Ok(next)
}

/// Checks that a JSON value stays within RFC-0080 §6 depth and byte size limits.
#[cfg(feature = "process-controllers")]
pub fn check_json_value(value: &serde_json::Value) -> Result<(), V> {
    let _ = add_json_size(value, 1, 0)?;
    Ok(())
}

#[cfg(feature = "process-controllers")]
fn add_json_size(value: &serde_json::Value, depth: usize, total: usize) -> Result<usize, V> {
    if depth > MAX_DEPTH {
        return Err(too_large(&format!(
            "value nesting exceeds limit of {MAX_DEPTH} levels"
        )));
    }
    let next = match value {
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {
            total.saturating_add(8)
        }
        serde_json::Value::String(s) => total.saturating_add(s.len()).saturating_add(8),
        serde_json::Value::Array(items) => {
            let mut acc = total.saturating_add(8);
            if acc > MAX_MESSAGE_BYTES {
                return Err(too_large(&format!(
                    "message exceeds limit of {MAX_MESSAGE_BYTES} bytes"
                )));
            }
            for item in items {
                acc = add_json_size(item, depth + 1, acc)?;
            }
            acc
        }
        serde_json::Value::Object(map) => {
            let mut acc = total.saturating_add(8);
            if acc > MAX_MESSAGE_BYTES {
                return Err(too_large(&format!(
                    "message exceeds limit of {MAX_MESSAGE_BYTES} bytes"
                )));
            }
            for v in map.values() {
                acc = add_json_size(v, depth + 1, acc)?;
            }
            acc
        }
    };
    if next > MAX_MESSAGE_BYTES {
        return Err(too_large(&format!(
            "message exceeds limit of {MAX_MESSAGE_BYTES} bytes"
        )));
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::FromHostValue;

    fn check(value: V, ty: T) -> Result<V, Error> {
        value.cross(&mut Message::default(), ty, 0)
    }

    #[test]
    fn what_fits_a_message_is_known_before_it_is_sent() {
        let deep = |levels| (0..levels).fold(V::Unit, |v, _| V::List(vec![v]));
        assert!(fits(&mut deep(31)).is_ok());
        assert!(fits(&mut deep(32)).is_err());
        assert!(fits(&mut V::Str("a".repeat(MAX_MESSAGE_BYTES - 2048))).is_ok());
        assert!(fits(&mut V::Str("a".repeat(MAX_MESSAGE_BYTES))).is_err());
        assert!(fits(&mut V::List(vec![V::Unit; MAX_MESSAGE_BYTES / 8])).is_err());
    }

    #[test]
    fn numbers_are_checked_before_conversion() {
        for (value, ty) in [
            (V::Int(300), u8::HOST_TYPE),
            (V::Int(-1), u32::HOST_TYPE),
            (V::Float(3.0), i64::HOST_TYPE),
            (V::Float(f64::MAX), f32::HOST_TYPE),
            (V::Unit, T::Str),
        ] {
            assert!(check(value, ty).is_err());
        }
        assert_eq!(i64::try_from_host(V::Float(3.0)).unwrap(), 3);
        assert_eq!(
            check(V::Int((1 << 53) + 1), T::Float).unwrap(),
            V::Float(9_007_199_254_740_992.)
        );
        for (input, output) in [
            (f64::from_bits(0x7ff8_0000_0000_0001), f64::NAN),
            (-0., -0.),
            (f64::INFINITY, f64::INFINITY),
        ] {
            let V::Float(actual) = check(V::Float(input), f32::HOST_TYPE).unwrap() else {
                panic!("expected float")
            };
            assert_eq!(actual.to_bits(), output.to_bits());
        }
        assert_eq!(
            check(V::Float(16_777_217.), T::Float32).unwrap(),
            V::Float(16_777_216.)
        );
        assert_eq!(check(V::Unit, T::Optional(&T::Str)).unwrap(), V::Unit);
        assert_eq!(
            check(V::Str("a\0b".into()), T::Str).unwrap(),
            V::Str("a\0b".into())
        );
    }

    const ROW: T = T::Named {
        name: "Row",
        args: &[],
        key: false,
        shape: || {
            &ShapeRef::Record(&[
                FieldRef {
                    name: "count",
                    ty: u8::HOST_TYPE,
                },
                FieldRef {
                    name: "note",
                    ty: T::Optional(&T::Str),
                },
            ])
        },
    };
    const METHOD: MethodRef = MethodRef {
        name: "take",
        doc: "",
        params: &[FieldRef {
            name: "rows",
            ty: T::List(&ROW),
        }],
        secret: &[],
        answer: AnswerRef::Once(T::List(&ROW)),
        err: Some(T::Str),
        mode: None,
    };

    #[test]
    fn both_directions_locate_a_missing_or_invalid_field() {
        for value in [None, Some(None), Some(Some(256))] {
            let rows = || {
                V::List(vec![V::Record(
                    value
                        .into_iter()
                        .map(|v| ("count".into(), v.map_or(V::Unit, V::Int)))
                        .collect(),
                )])
            };
            let bad = Message::default().argument(&METHOD, 0, rows()).unwrap_err();
            assert_eq!(bad.field("kind"), Some(&V::Str("bad_argument".into())));
            assert_eq!(bad.field("path"), Some(&V::Str("rows[0].count".into())));
            let bad = answer(Some(&METHOD), Ok(rows())).unwrap_err();
            assert_eq!(bad.field("kind"), Some(&V::Str("bad_reply".into())));
            assert_eq!(bad.field("path"), Some(&V::Str("[0].count".into())));
        }
        assert!(
            check(
                V::Record(vec![("extra".into(), V::Unit), ("count".into(), V::Int(0))]),
                ROW
            )
            .is_ok()
        );
    }

    #[test]
    fn checking_an_existing_message_allocates_nothing_in_either_direction() {
        use crate::telemetry::allocation_count;
        for size in [1, 10_000] {
            let rows = V::List(
                (0..size)
                    .map(|_| {
                        V::Record(vec![
                            ("count".into(), V::Int(42)),
                            ("note".into(), V::Str("ready".into())),
                        ])
                    })
                    .collect(),
            );
            let before = allocation_count();
            let argument = Message::default().argument(&METHOD, 0, rows).unwrap();
            let sent = allocation_count();
            let result = answer(Some(&METHOD), Ok(argument)).unwrap();
            let received = allocation_count();
            assert_eq!(before, sent, "argument of {size} rows");
            assert_eq!(sent, received, "answer of {size} rows");
            assert!(matches!(result, V::List(items) if items.len() == size));
        }
    }

    #[test]
    fn one_message_has_one_budget() {
        let nested = |n| (0..n).fold(V::Unit, |x, _| V::List(vec![x]));
        assert!(check(nested(32), T::Any).is_ok());
        assert_eq!(check(nested(33), T::Any).unwrap_err().message(), LARGE);
        let mut budget = Message::default();
        V::Bool(true).cross(&mut budget, T::Bool, 0).unwrap();
        V::Str("x".repeat(MAX_MESSAGE_BYTES - 16))
            .cross(&mut budget, T::Str, 0)
            .unwrap();
        assert_eq!(budget.used, MAX_MESSAGE_BYTES);
        assert!(check(V::Str("x".repeat(MAX_MESSAGE_BYTES - 7)), T::Any).is_err());
    }

    #[test]
    fn limits_apply_to_replies_and_all_arguments_together() {
        const ANY: MethodRef = MethodRef {
            params: &[
                FieldRef {
                    name: "a",
                    ty: T::Any,
                },
                FieldRef {
                    name: "b",
                    ty: T::Any,
                },
            ],
            answer: AnswerRef::Once(T::Any),
            ..METHOD
        };
        let mut message = Message::default();
        message.argument(&ANY, 0, V::Int(1)).unwrap();
        let error = message
            .argument(&ANY, 1, V::Str("x".repeat(MAX_MESSAGE_BYTES - 15)))
            .unwrap_err();
        assert_eq!(error.field("kind"), Some(&V::Str("too_large".into())));
        for (contract, extra, fits) in [
            (None, 1, true),
            (Some(&ANY), 0, true),
            (Some(&ANY), 1, false),
        ] {
            let result = answer(
                contract,
                Ok(V::Str("x".repeat(MAX_MESSAGE_BYTES - 8 + extra))),
            );
            assert_eq!(result.is_ok(), fits);
            if let Err(error) = result {
                assert_eq!(error.field("kind"), Some(&V::Str("too_large".into())));
            }
        }
    }

    #[test]
    fn declared_error_fields_are_checked_by_kind() {
        use super::super::contract::CaseRef;
        const ERROR: T = T::Named {
            name: "Short",
            args: &[],
            key: false,
            shape: || {
                &ShapeRef::Error(&[CaseRef {
                    name: "short",
                    fields: &[FieldRef {
                        name: "left",
                        ty: u8::HOST_TYPE,
                    }],
                }])
            },
        };
        let method = MethodRef {
            err: Some(ERROR),
            ..METHOD
        };
        let short = || {
            Err(V::Record(vec![
                ("kind".into(), V::Str("short".into())),
                ("message".into(), V::Str("empty".into())),
                ("left".into(), V::Int(-1)),
            ]))
        };
        assert_eq!(answer(None, short()), short());
        let bad = answer(Some(&method), short()).unwrap_err();
        assert_eq!(bad.field("kind"), Some(&V::Str("bad_reply".into())));
        assert_eq!(bad.field("path"), Some(&V::Str("left".into())));
    }

    #[test]
    fn only_strict_calls_wrap_a_text_failure() {
        let fail = || Err(V::Str("no stock".into()));
        assert_eq!(answer(None, fail()), fail());
        let error = answer(Some(&METHOD), fail()).unwrap_err();
        assert_eq!(error.field("kind"), Some(&V::Str("failed".into())));
        assert_eq!(error.field("message"), Some(&V::Str("no stock".into())));
    }

    #[test]
    fn the_last_place_is_returned_on_drop() {
        let order = super::super::order::StartOrder::default();
        let mut places: Vec<_> = (0..1024).map(|_| order.reserve(true).unwrap()).collect();
        assert!(
            matches!(order.reserve(true),Err(e) if e.field("kind")==Some(&V::Str("busy".into())))
        );
        assert!(order.reserve(false).is_ok());
        places.pop();
        assert!(order.reserve(true).is_ok());
    }
}
