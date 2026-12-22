//! Check a message while crossing the boundary. A cursor borrows the one
//! budget for all arguments. Paths are built only as a failure unwinds.

use super::contract::{AnswerRef, FieldRef, MethodRef, ShapeRef, TypeRef as T};
use super::{HostValue as V, HostValueError as Error};

const LIMIT: usize = 16 * 1024 * 1024;
const LARGE: &str = "controller message exceeds 32 levels or 16 MiB";

/// The budget shared by the values in one controller message.
#[derive(Default)]
pub struct Message {
    used: usize,
}

impl Message {
    fn charge(&mut self, depth: usize, bytes: usize) -> Result<(), Error> {
        if depth > 32 || bytes > LIMIT - self.used {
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
            .map_err(|e| refused("bad_argument", e.in_field(param.name)))
    }

    /// Check a leaf and canonicalise floats.
    ///
    /// # Errors
    /// Fails on a mismatched type or an exhausted budget.
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    pub fn scalar(&mut self, mut value: V, ty: T, depth: usize) -> Result<V, Error> {
        self.charge(depth, 8)?;
        if let V::Str(text) = &value {
            self.charge(depth, text.len())?;
        }
        if let V::Float(f) = &mut value
            && f.is_nan()
        {
            *f = f64::NAN;
        }
        if matches!(value, V::Unit) && matches!(ty, T::Optional(_)) {
            return Ok(value);
        }
        match (inner(ty), &value) {
            (_, V::Bytes(_)) => return Err(Error::new("bytes are only available to native views")),
            (T::Any, _)
            | (T::Nothing, V::Unit)
            | (T::Bool, V::Bool(_))
            | (T::Str, V::Str(_))
            | (T::Duration, V::Int(0..))
            | (T::Float, V::Float(_)) => {}
            (T::Int { min, max }, V::Int(i)) if (min..=max).contains(i) => {}
            (T::Float | T::Float32, V::Int(i)) => return Ok(V::Float(*i as f64)),
            (T::Float32, V::Float(f)) if !f.is_finite() || (*f as f32).is_finite() => {}
            (T::Named { shape, .. }, V::Str(name)) if matches!(shape(),ShapeRef::Enum(cases) if cases.iter().any(|c| c.name == name && c.fields.is_empty())) =>
                {}
            _ => return Err(mismatch(ty)),
        }
        Ok(value)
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
                ShapeRef::Error(_) => return Err(mismatch(ty)),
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
        T::Named { name,.. } => name,
        T::Float32 => "Float representable as f32",
        T::Float => "Float",
        T::Duration => "nonnegative Duration",
        T::Str => "Str",
        T::Bool => "Bool",
        T::List(_) => "List",
        T::Set(_) => "Set",
        T::Map(_,_) => "Map",
        T::Nothing => "nothing",
        T::Any | T::Optional(_) => "a data value",
    };
    Error::new(format!("expected {name}"))
}

fn refused(kind: &str, e: Error) -> V {
    if e.message() == LARGE {
        return crate::cap::error("too_large", LARGE);
    }
    super::arguments::refused(kind, &e.to_string(), e.path())
}

impl Cross for V {
    fn cross(self, message: &mut Message, ty: T, depth: usize) -> Result<Self, Error> {
        match self {
            Self::List(mut items) => {
                let collection = message.collection(ty, depth)?;
                for (i, item) in items.iter_mut().enumerate() {
                    let value = std::mem::replace(item, Self::Unit);
                    *item = match collection {
                        T::Map(k, v) => entry(message, value, *k, *v, depth),
                        T::List(t) | T::Set(t) => value.cross(message, *t, depth + 1),
                        _ => value.cross(message, T::Any, depth + 1),
                    }
                    .map_err(|e| e.in_item(i))?;
                }
                Ok(Self::List(items))
            }
            Self::Record(mut fields) => {
                let case = fields.iter().find_map(|(name, v)| match v {
                    Self::Str(s) if name == "case" => Some(s.as_str()),
                    _ => None,
                });
                let types = message.record(ty, depth, case, |key| {
                    fields.iter().any(|(name, _)| name == key)
                })?;
                for (name, v) in &mut fields {
                    let ty = types
                        .iter()
                        .find(|f| f.name == name)
                        .map_or(T::Any, |f| f.ty);
                    *v = std::mem::replace(v, Self::Unit)
                        .cross(message, ty, depth + 1)
                        .map_err(|e| e.in_field(name))?;
                }
                Ok(Self::Record(fields))
            }
            scalar => message.scalar(scalar, ty, depth),
        }
    }
}

fn entry(message: &mut Message, value: V, key: T, item: T, depth: usize) -> Result<V, Error> {
    let V::Record(mut fields) = value else {
        return Err(Error::new("expected a map entry"));
    };
    for (name, ty) in [("key", key), ("value", item)] {
        let Some((_, v)) = fields.iter_mut().find(|(n, _)| n == name) else {
            return Err(Error::new("missing field").in_field(name));
        };
        *v = std::mem::replace(v, V::Unit)
            .cross(message, ty, depth + 1)
            .map_err(|e| e.in_field(name))?;
    }
    Ok(V::Record(fields))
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
                .map_err(|e| refused("bad_reply", e))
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
            Err(error
                .cross(&mut message, T::Any, 0)
                .unwrap_or_else(|e| refused("bad_reply", e)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::FromHostValue;

    fn check(value: V, ty: T) -> Result<V, Error> {
        value.cross(&mut Message::default(), ty, 0)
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
    fn one_message_has_one_budget() {
        let nested = |n| (0..n).fold(V::Unit, |x, _| V::List(vec![x]));
        assert!(check(nested(32), T::Any).is_ok());
        assert_eq!(check(nested(33), T::Any).unwrap_err().message(), LARGE);
        let mut budget = Message::default();
        V::Bool(true).cross(&mut budget, T::Bool, 0).unwrap();
        V::Str("x".repeat(LIMIT - 16))
            .cross(&mut budget, T::Str, 0)
            .unwrap();
        assert_eq!(budget.used, LIMIT);
        assert!(check(V::Str("x".repeat(LIMIT - 7)), T::Any).is_err());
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
