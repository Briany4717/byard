//! `Value ⇄ HostValue` conversions at the controller boundary (RFC-0028 §1).
//!
//! These live in `byard-compiler`, which depends on `byard-core`, never the
//! reverse, because they touch the interpreter's `!Send` [`Value`],
//! which cannot live in core. The boundary type ([`HostValue`]) is the neutral,
//! `Send` data enum defined in `byard-core::bridge`; only the data subset of
//! `Value` converts. A `Signal`/`Memo`/`Fn`/`Theme`/`Controller` has no
//! `HostValue` form, passing one as a controller argument is
//! [`CompileError::NonDataControllerArg`](crate::CompileError::NonDataControllerArg) (the boundary holds only data).

use byard_core::bridge::HostValue;

use super::env::Value;
use crate::symbol::Symbol;

/// Converts a [`Value`] to a [`HostValue`] for the crossing to the Tokio pool,
/// or `None` if it holds a non-data variant (`Signal`/`Memo`/`Fn`/`Theme`/
/// `Controller`), the caller turns that into
/// [`CompileError::NonDataControllerArg`](crate::diagnostics::CompileError::NonDataControllerArg).
#[must_use]
pub fn value_to_host(value: &Value) -> Option<HostValue> {
    Some(match value {
        Value::Unit => HostValue::Unit,
        Value::Bool(b) => HostValue::Bool(*b),
        Value::Int(n) => HostValue::Int(*n),
        Value::Float(f) => HostValue::Float(*f),
        Value::Str(s) => HostValue::Str(s.clone()),
        // A set crosses as the list of its items.
        Value::List(xs) => HostValue::List(xs.iter().map(value_to_host).collect::<Option<_>>()?),
        Value::Set(set) => HostValue::List(
            set.items()
                .iter()
                .map(value_to_host)
                .collect::<Option<_>>()?,
        ),
        Value::Record(fields) => HostValue::Record(
            fields
                .iter()
                .map(|(k, v)| Some((k.as_str().to_string(), value_to_host(v)?)))
                .collect::<Option<_>>()?,
        ),
        // A map crosses as the list of its `{ key, value }` entries: the host
        // has no value of it.
        Value::Map(map) => HostValue::List(
            map.pairs()
                .iter()
                .map(|(k, v)| {
                    Some(HostValue::Record(vec![
                        ("key".to_string(), value_to_host(k)?),
                        ("value".to_string(), value_to_host(v)?),
                    ]))
                })
                .collect::<Option<_>>()?,
        ),
        // A tuple is positional layout data, not a controller data shape; map it
        // to a list of its values (names dropped) so it still crosses lossily
        // rather than erroring, controllers rarely receive one.
        Value::Tuple(items) => HostValue::List(
            items
                .iter()
                .map(|(_, v)| value_to_host(v))
                .collect::<Option<_>>()?,
        ),
        // Reactive/handle variants have no data form.
        Value::Signal(_)
        | Value::Memo(_)
        | Value::Fn(_)
        | Value::Theme(_)
        | Value::Controller(_) => return None,
    })
}

/// Converts a [`HostValue`] returned from a controller back into a [`Value`] so
/// it can be written to a `var` and rendered (RFC-0028 §5). Total (lossless over
/// the data subset), so it never fails.
#[must_use]
pub fn host_to_value(host: &HostValue) -> Value {
    match host {
        // Bytes are for a native view, which receives the `HostValue` itself.
        // `byld` has no value for them.
        HostValue::Unit | HostValue::Bytes(_) => Value::Unit,
        HostValue::Bool(b) => Value::Bool(*b),
        HostValue::Int(n) => Value::Int(*n),
        HostValue::Float(f) => Value::Float(*f),
        HostValue::Str(s) => Value::Str(s.clone()),
        HostValue::List(xs) => Value::List(xs.iter().map(host_to_value).collect()),
        HostValue::Record(fields) => Value::Record(
            fields
                .iter()
                .map(|(k, v)| (Symbol::intern(k), host_to_value(v)))
                .collect(),
        ),
    }
}

use byard_core::bridge::{Cross, HostValueError, Message, contract::TypeRef};

impl Cross for &Value {
    fn cross(
        self,
        message: &mut Message,
        ty: TypeRef,
        depth: usize,
    ) -> Result<HostValue, HostValueError> {
        use TypeRef as T;
        let mismatch = || HostValueError::new("wrong collection type");
        match self {
            Value::List(_) | Value::Set(_) => {
                let (items, element) = match (self, message.collection(ty, depth)?) {
                    (Value::List(items), T::List(t)) => (items.as_slice(), *t),
                    (Value::Set(set), T::Set(t)) => (set.items(), *t),
                    (Value::List(items), T::Any) => (items.as_slice(), T::Any),
                    (Value::Set(set), T::Any) => (set.items(), T::Any),
                    _ => return Err(mismatch()),
                };
                let mut out = Vec::with_capacity(items.len());
                for (i, v) in items.iter().enumerate() {
                    out.push(
                        v.cross(message, element, depth + 1)
                            .map_err(|e| e.in_item(i))?,
                    );
                }
                Ok(HostValue::List(out))
            }
            Value::Map(map) => {
                let (key, value) = match message.collection(ty, depth)? {
                    T::Map(k, v) => (*k, *v),
                    T::Any => (T::Any, T::Any),
                    _ => return Err(mismatch()),
                };
                let mut out = Vec::with_capacity(map.len());
                for (i, (k, v)) in map.pairs().iter().enumerate() {
                    out.push(HostValue::Record(vec![
                        (
                            "key".into(),
                            k.cross(message, key, depth + 1)
                                .map_err(|e| e.in_field("key").in_item(i))?,
                        ),
                        (
                            "value".into(),
                            v.cross(message, value, depth + 1)
                                .map_err(|e| e.in_field("value").in_item(i))?,
                        ),
                    ]));
                }
                Ok(HostValue::List(out))
            }
            Value::Record(fields) => {
                let case = fields.iter().find_map(|(name, v)| match v {
                    Value::Str(text) if name.as_str() == "case" => Some(text.as_str()),
                    _ => None,
                });
                let types = message.record(ty, depth, case, |key| {
                    fields.iter().any(|(name, _)| name.as_str() == key)
                })?;
                let mut out = Vec::with_capacity(fields.len());
                for (name, v) in fields {
                    let key = name.as_str();
                    let ty = types
                        .iter()
                        .find(|f| f.name == key)
                        .map_or(T::Any, |f| f.ty);
                    let field = v
                        .cross(message, ty, depth + 1)
                        .map_err(|e| e.in_field(key))?;
                    out.push((key.into(), field));
                }
                Ok(HostValue::Record(out))
            }
            Value::Tuple(_) => Err(HostValueError::new("use a record instead of a tuple")),
            scalar => message.scalar(
                value_to_host(scalar).ok_or_else(|| HostValueError::new("expected data"))?,
                ty,
                depth,
            ),
        }
    }
}

/// The wire uses lists for maps and sets. Recover the declared collection
/// at the same time as interning the record keys in a reply.
pub(super) fn answer_value(
    host: HostValue,
    method: Option<&byard_core::bridge::contract::MethodRef>,
    success: bool,
) -> Value {
    use byard_core::bridge::contract::AnswerRef;
    let Some(m) = method else {
        return host_to_value(&host);
    };
    let (AnswerRef::Once(ty) | AnswerRef::Each(ty)) = m.answer;
    typed_value(
        host,
        if success {
            ty
        } else {
            m.err.unwrap_or(TypeRef::Any)
        },
    )
}

fn typed_value(host: HostValue, ty: TypeRef) -> Value {
    use super::collections::{MapData, SetData};
    use byard_core::bridge::contract::{ShapeRef, TypeRef as T};
    let ty = if let T::Optional(t) = ty { *t } else { ty };
    match host {
        HostValue::Str(text) => Value::Str(text),
        HostValue::List(xs) => match ty {
            T::Set(t) => Value::Set(SetData::from_items(
                xs.into_iter().map(|x| typed_value(x, *t)).collect(),
            )),
            T::Map(k, v) => Value::Map(MapData::from_pairs(
                xs.into_iter()
                    .map(|entry| {
                        let (mut key, mut value) = (Value::Unit, Value::Unit);
                        if let HostValue::Record(fields) = entry {
                            for (name, field) in fields {
                                match name.as_str() {
                                    "key" => key = typed_value(field, *k),
                                    "value" => value = typed_value(field, *v),
                                    _ => {}
                                }
                            }
                        }
                        (key, value)
                    })
                    .collect(),
            )),
            _ => {
                let item = if let T::List(t) = ty { *t } else { T::Any };
                Value::List(xs.into_iter().map(|x| typed_value(x, item)).collect())
            }
        },
        HostValue::Record(fields) => {
            let tag = |key: &str| {
                fields.iter().find_map(|(name, value)| match value {
                    HostValue::Str(s) if name == key => Some(s.as_str()),
                    _ => None,
                })
            };
            let types = match ty {
                T::Named { shape, .. } => match shape() {
                    ShapeRef::Record(types) => *types,
                    ShapeRef::Enum(cases) | ShapeRef::Error(cases) => {
                        let name = tag(if matches!(shape(), ShapeRef::Enum(_)) {
                            "case"
                        } else {
                            "kind"
                        });
                        cases
                            .iter()
                            .find(|c| Some(c.name) == name)
                            .map_or(&[][..], |c| c.fields)
                    }
                },
                _ => &[][..],
            };
            Value::Record(
                fields
                    .into_iter()
                    .map(|(name, v)| {
                        let ty = types
                            .iter()
                            .find(|f| f.name == name)
                            .map_or(T::Any, |f| f.ty);
                        (Symbol::intern(&name), typed_value(v, ty))
                    })
                    .collect(),
            )
        }
        leaf => host_to_value(&leaf),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bytes are a native view's to read; a `byld` arm that receives them
    /// sees nothing rather than a quarter of a million numbers.
    #[test]
    fn bytes_have_no_byld_value() {
        assert_eq!(
            host_to_value(&HostValue::Bytes(vec![1, 2, 3].into())),
            Value::Unit
        );
    }

    #[test]
    fn data_values_round_trip_through_host() {
        let v = Value::Record(vec![
            (Symbol::intern("id"), Value::Int(3)),
            (
                Symbol::intern("tags"),
                Value::List(vec![Value::Str("a".into()), Value::Bool(true)]),
            ),
        ]);
        let host = value_to_host(&v).expect("data converts");
        assert_eq!(host_to_value(&host), v);
    }

    #[test]
    fn non_data_values_are_rejected() {
        use super::super::env::{AstId, SignalId};
        let sig = SignalId {
            index: 0,
            generation: std::num::NonZeroU32::MIN,
        };
        assert!(value_to_host(&Value::Signal(sig)).is_none());
        assert!(value_to_host(&Value::Fn(AstId(0))).is_none());
        // Nesting a signal inside a list still fails (recursive check).
        assert!(value_to_host(&Value::List(vec![Value::Signal(sig)])).is_none());
    }
}
