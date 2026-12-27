//! Typed JSON <-> [`HostValue`] codec for process controllers (RFC-0080 §5).
//!
//! Enforces §6 limits and validates values against the controller's
//! [`Interface`]. `bridge::strict` will share these typed validation rules
//! once landed on the parallel branch.

use std::fmt::Write as _;

use serde_json::{Map, Number, Value};

use crate::bridge::HostValue;
use crate::bridge::contract::{Field, Interface, Range, Shape, Type};

use crate::bridge::strict;

/// Largest magnitude integer that round-trips cleanly as a JSON IEEE-754 double.
const JS_SAFE_INT: i64 = 1_i64 << 53;

#[derive(Clone, Copy)]
enum ErrorKind {
    BadArgument,
    BadReply,
}

impl ErrorKind {
    fn into_string(self) -> String {
        match self {
            Self::BadArgument => "bad_argument".to_owned(),
            Self::BadReply => "bad_reply".to_owned(),
        }
    }
}

#[derive(Clone, Copy)]
enum PathSeg<'a> {
    Field(&'a str),
    Index(usize),
}

fn format_path(path: &[PathSeg<'_>]) -> String {
    let mut out = String::new();
    for seg in path {
        match seg {
            PathSeg::Field(name) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(name);
            }
            PathSeg::Index(idx) => {
                let _ = write!(out, "[{idx}]");
            }
        }
    }
    out
}

fn path_error(kind: ErrorKind, message: String, path: &[PathSeg<'_>]) -> HostValue {
    HostValue::Record(vec![
        ("kind".to_owned(), HostValue::Str(kind.into_string())),
        ("message".to_owned(), HostValue::Str(message)),
        ("path".to_owned(), HostValue::Str(format_path(path))),
    ])
}

fn bad_arg(message: impl Into<String>, path: &[PathSeg<'_>]) -> HostValue {
    path_error(ErrorKind::BadArgument, message.into(), path)
}

fn bad_reply(message: impl Into<String>, path: &[PathSeg<'_>]) -> HostValue {
    path_error(ErrorKind::BadReply, message.into(), path)
}

fn encode_int(n: i64) -> Value {
    if (-JS_SAFE_INT..=JS_SAFE_INT).contains(&n) {
        Value::from(n)
    } else {
        Value::String(format!("{n}"))
    }
}

fn encode_float(f: f64) -> Value {
    if f.is_nan() {
        Value::String("NaN".to_owned())
    } else if f == f64::INFINITY {
        Value::String("Infinity".to_owned())
    } else if f == f64::NEG_INFINITY {
        Value::String("-Infinity".to_owned())
    } else {
        // Canonical finite number; preserves -0.0 in serde_json.
        Number::from_f64(f).map_or_else(|| Value::String("NaN".to_owned()), Value::Number)
    }
}

fn encode_untyped(value: HostValue, path: &mut Vec<PathSeg<'_>>) -> Result<Value, HostValue> {
    match value {
        HostValue::Unit => Ok(Value::Null),
        HostValue::Bool(b) => Ok(Value::Bool(b)),
        HostValue::Int(n) => Ok(encode_int(n)),
        HostValue::Float(f) => Ok(encode_float(f)),
        HostValue::Str(s) => Ok(Value::String(s)),
        HostValue::Bytes(_) => Err(bad_arg(
            "bytes cannot cross the JSON controller boundary",
            path,
        )),
        HostValue::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.into_iter().enumerate() {
                path.push(PathSeg::Index(i));
                let encoded = encode_untyped(item, path);
                path.pop();
                out.push(encoded?);
            }
            Ok(Value::Array(out))
        }
        HostValue::Record(fields) => {
            let mut map = Map::with_capacity(fields.len());
            for (k, v) in fields {
                let encoded = {
                    let mut sub = Vec::with_capacity(path.len() + 1);
                    sub.extend_from_slice(path);
                    sub.push(PathSeg::Field(&k));
                    encode_untyped(v, &mut sub)
                }?;
                map.insert(k, encoded);
            }
            Ok(Value::Object(map))
        }
    }
}

fn encode_typed<'a>(
    interface: &'a Interface,
    ty: &Type,
    value: HostValue,
    path: &mut Vec<PathSeg<'a>>,
) -> Result<Value, HostValue> {
    match ty {
        Type::Any => encode_untyped(value, path),
        Type::Nothing => match value {
            HostValue::Unit => Ok(Value::Null),
            _ => Err(bad_arg("expected nothing", path)),
        },
        Type::Bool => match value {
            HostValue::Bool(b) => Ok(Value::Bool(b)),
            _ => Err(bad_arg("expected Bool", path)),
        },
        Type::Int(range) => match value {
            HostValue::Int(n) => {
                if n < range.min || n > range.max {
                    return Err(bad_arg(
                        format!("integer {n} is outside range {}..={}", range.min, range.max),
                        path,
                    ));
                }
                Ok(encode_int(n))
            }
            _ => Err(bad_arg("expected Int", path)),
        },
        Type::Float => match value {
            HostValue::Float(f) => Ok(encode_float(f)),
            #[allow(clippy::cast_precision_loss)]
            HostValue::Int(n) => Ok(encode_float(n as f64)),
            _ => Err(bad_arg("expected Float", path)),
        },
        Type::Str => match value {
            HostValue::Str(s) => Ok(Value::String(s)),
            _ => Err(bad_arg("expected Str", path)),
        },
        Type::Duration => match value {
            HostValue::Int(ms) if ms >= 0 => Ok(encode_int(ms)),
            HostValue::Int(_) => Err(bad_arg("Duration must be non-negative milliseconds", path)),
            _ => Err(bad_arg("expected Duration (non-negative Int ms)", path)),
        },
        Type::Optional(inner) => match value {
            HostValue::Unit => Ok(Value::Null),
            other => encode_typed(interface, inner, other, path),
        },
        Type::List(inner) | Type::Set(inner) => match value {
            HostValue::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for (i, item) in items.into_iter().enumerate() {
                    path.push(PathSeg::Index(i));
                    let encoded = encode_typed(interface, inner, item, path);
                    path.pop();
                    out.push(encoded?);
                }
                Ok(Value::Array(out))
            }
            _ => Err(bad_arg("expected List", path)),
        },
        Type::Map(key_ty, val_ty) => encode_map(interface, key_ty, val_ty, value, path),
        Type::Named(idx) => {
            let Some((_, shape)) = interface.types.get(*idx) else {
                return Err(bad_arg("unknown named type in interface", path));
            };
            encode_named(interface, shape, value, path)
        }
    }
}

fn encode_map<'a>(
    interface: &'a Interface,
    key_ty: &Type,
    val_ty: &Type,
    value: HostValue,
    path: &mut Vec<PathSeg<'a>>,
) -> Result<Value, HostValue> {
    let HostValue::List(entries) = value else {
        return Err(bad_arg(
            "expected Map (list of `{key, value}` records)",
            path,
        ));
    };
    let mut out = Vec::with_capacity(entries.len());
    for (i, entry) in entries.into_iter().enumerate() {
        path.push(PathSeg::Index(i));
        let HostValue::Record(mut fields) = entry else {
            let err = bad_arg("expected map entry record `{key, value}`", path);
            path.pop();
            return Err(err);
        };
        let Some(k_pos) = fields.iter().position(|(name, _)| name == "key") else {
            let err = bad_arg("map entry missing `key`", path);
            path.pop();
            return Err(err);
        };
        let (_, k) = fields.swap_remove(k_pos);
        let Some(v_pos) = fields.iter().position(|(name, _)| name == "value") else {
            let err = bad_arg("map entry missing `value`", path);
            path.pop();
            return Err(err);
        };
        let (_, v) = fields.swap_remove(v_pos);
        path.push(PathSeg::Field("key"));
        let enc_k = encode_typed(interface, key_ty, k, path);
        path.pop();
        let enc_k = match enc_k {
            Ok(val) => val,
            Err(e) => {
                path.pop();
                return Err(e);
            }
        };
        path.push(PathSeg::Field("value"));
        let enc_v = encode_typed(interface, val_ty, v, path);
        path.pop();
        path.pop();
        out.push(Value::Array(vec![enc_k, enc_v?]));
    }
    Ok(Value::Array(out))
}

fn encode_fields<'a>(
    interface: &'a Interface,
    schema: &'a [Field],
    actual: &mut Vec<(String, HostValue)>,
    path: &mut Vec<PathSeg<'a>>,
) -> Result<Map<String, Value>, HostValue> {
    let mut map = Map::with_capacity(schema.len());
    for field in schema {
        path.push(PathSeg::Field(field.name.as_ref()));
        let result = if let Some(pos) = actual
            .iter()
            .position(|(name, _)| name == field.name.as_ref())
        {
            let (k, v) = actual.swap_remove(pos);
            let enc = encode_typed(interface, &field.ty, v, path);
            enc.map(|val| {
                map.insert(k, val);
            })
        } else if matches!(field.ty, Type::Optional(_)) {
            map.insert(format!("{}", field.name), Value::Null);
            Ok(())
        } else {
            Err(bad_arg(
                format!("missing required field `{}`", field.name),
                path,
            ))
        };
        path.pop();
        result?;
    }
    Ok(map)
}

fn encode_named<'a>(
    interface: &'a Interface,
    shape: &'a Shape,
    value: HostValue,
    path: &mut Vec<PathSeg<'a>>,
) -> Result<Value, HostValue> {
    match shape {
        Shape::Record(fields) => match value {
            HostValue::Record(mut actual) => Ok(Value::Object(encode_fields(
                interface,
                fields,
                &mut actual,
                path,
            )?)),
            _ => Err(bad_arg("expected record", path)),
        },
        Shape::Enum(cases) => match value {
            HostValue::Str(name) => {
                let Some(case) = cases.iter().find(|c| c.name.as_ref() == name) else {
                    return Err(bad_arg(format!("unknown enum case `{name}`"), path));
                };
                if !case.fields.is_empty() {
                    return Err(bad_arg(format!("enum case `{name}` expects fields"), path));
                }
                Ok(Value::String(name))
            }
            HostValue::Record(mut actual) => {
                let Some(pos) = actual
                    .iter()
                    .position(|(k, v)| k == "case" && matches!(v, HostValue::Str(_)))
                else {
                    return Err(bad_arg("enum object missing string `case` field", path));
                };
                let (_, HostValue::Str(case_name)) = actual.swap_remove(pos) else {
                    return Err(bad_arg("enum object missing string `case` field", path));
                };
                let Some(case) = cases.iter().find(|c| c.name.as_ref() == case_name) else {
                    return Err(bad_arg(format!("unknown enum case `{case_name}`"), path));
                };
                let mut map = encode_fields(interface, &case.fields, &mut actual, path)?;
                map.insert("case".to_owned(), Value::String(case_name));
                Ok(Value::Object(map))
            }
            _ => Err(bad_arg("expected enum string or record with `case`", path)),
        },
        Shape::Error(kinds) => match value {
            HostValue::Record(mut actual) => {
                let Some(kind_pos) = actual
                    .iter()
                    .position(|(k, v)| k == "kind" && matches!(v, HostValue::Str(_)))
                else {
                    return Err(bad_arg("error record missing string `kind` field", path));
                };
                let (_, HostValue::Str(kind)) = actual.swap_remove(kind_pos) else {
                    return Err(bad_arg("error record missing string `kind` field", path));
                };
                let Some(msg_pos) = actual
                    .iter()
                    .position(|(k, v)| k == "message" && matches!(v, HostValue::Str(_)))
                else {
                    return Err(bad_arg("error record missing string `message` field", path));
                };
                let (_, HostValue::Str(message)) = actual.swap_remove(msg_pos) else {
                    return Err(bad_arg("error record missing string `message` field", path));
                };
                let mut map = if let Some(case) = kinds.iter().find(|c| c.name.as_ref() == kind) {
                    encode_fields(interface, &case.fields, &mut actual, path)?
                } else {
                    Map::new()
                };
                map.insert("kind".to_owned(), Value::String(kind));
                map.insert("message".to_owned(), Value::String(message));
                Ok(Value::Object(map))
            }
            _ => Err(bad_arg("expected error record", path)),
        },
    }
}

/// Encodes call or stream arguments into JSON values, enforcing §6 limits and
/// (when `interface` describes `method`) §5 type validation.
///
/// Trailing optional parameters omitted from `args` are encoded as `null`.
pub fn encode_args(
    interface: Option<&Interface>,
    method: &str,
    args: Vec<HostValue>,
) -> Result<Vec<Value>, HostValue> {
    strict::check_host_args(&args)?;
    let Some(iface) = interface else {
        let mut path = vec![PathSeg::Field("args")];
        let mut out = Vec::with_capacity(args.len());
        for (i, arg) in args.into_iter().enumerate() {
            path.push(PathSeg::Index(i));
            let enc = encode_untyped(arg, &mut path);
            path.pop();
            out.push(enc?);
        }
        return Ok(out);
    };
    let Some(meth) = iface.method(method) else {
        let mut path = vec![PathSeg::Field("args")];
        let mut out = Vec::with_capacity(args.len());
        for (i, arg) in args.into_iter().enumerate() {
            path.push(PathSeg::Index(i));
            let enc = encode_untyped(arg, &mut path);
            path.pop();
            out.push(enc?);
        }
        return Ok(out);
    };
    if args.len() > meth.params.len() {
        return Err(bad_arg(
            format!(
                "`{method}` expects at most {} argument(s), got {}",
                meth.params.len(),
                args.len()
            ),
            &[PathSeg::Field("args")],
        ));
    }
    let mut out = Vec::with_capacity(meth.params.len());
    let mut args_iter = args.into_iter();
    let mut path = Vec::with_capacity(4);
    for param in &meth.params {
        path.push(PathSeg::Field(param.name.as_ref()));
        let res = if let Some(arg) = args_iter.next() {
            encode_typed(iface, &param.ty, arg, &mut path)
        } else if matches!(param.ty, Type::Optional(_)) {
            Ok(Value::Null)
        } else {
            Err(bad_arg(
                format!("`{method}` missing required argument `{}`", param.name),
                &path,
            ))
        };
        path.pop();
        out.push(res?);
    }
    Ok(out)
}

fn decode_int(value: &Value, range: Range, path: &[PathSeg<'_>]) -> Result<i64, HostValue> {
    let n = match value {
        Value::Number(num) => {
            if let Some(i) = num.as_i64() {
                i
            } else if let Some(u) = num.as_u64() {
                i64::try_from(u).map_err(|_| bad_reply("integer exceeds i64::MAX", path))?
            } else {
                return Err(bad_reply("expected Int, got float", path));
            }
        }
        Value::String(s) => s
            .parse::<i64>()
            .map_err(|_| bad_reply(format!("expected Int, got string `{s}`"), path))?,
        _ => return Err(bad_reply("expected Int", path)),
    };
    if n < range.min || n > range.max {
        return Err(bad_reply(
            format!("integer {n} is outside range {}..={}", range.min, range.max),
            path,
        ));
    }
    Ok(n)
}

fn decode_float(value: &Value, path: &[PathSeg<'_>]) -> Result<f64, HostValue> {
    match value {
        Value::Number(num) => num
            .as_f64()
            .ok_or_else(|| bad_reply("float out of range", path)),
        Value::String(s) => match s.as_str() {
            "NaN" => Ok(f64::NAN),
            "Infinity" => Ok(f64::INFINITY),
            "-Infinity" => Ok(f64::NEG_INFINITY),
            _ => Err(bad_reply("expected Float", path)),
        },
        _ => Err(bad_reply("expected Float", path)),
    }
}

fn host_equal_canonical(a: &HostValue, b: &HostValue) -> bool {
    match (a, b) {
        (HostValue::Unit, HostValue::Unit) => true,
        (HostValue::Bool(x), HostValue::Bool(y)) => x == y,
        (HostValue::Int(x), HostValue::Int(y)) => x == y,
        (HostValue::Float(x), HostValue::Float(y)) => {
            if x.is_nan() && y.is_nan() {
                true
            } else {
                x.to_bits() == y.to_bits()
            }
        }
        (HostValue::Str(x), HostValue::Str(y)) => x == y,
        (HostValue::Bytes(x), HostValue::Bytes(y)) => x == y,
        (HostValue::List(xs), HostValue::List(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys.iter())
                    .all(|(x, y)| host_equal_canonical(x, y))
        }
        (HostValue::Record(xs), HostValue::Record(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys.iter())
                    .all(|((kx, vx), (ky, vy))| kx == ky && host_equal_canonical(vx, vy))
        }
        _ => false,
    }
}

fn decode_fields<'a>(
    interface: &'a Interface,
    schema: &'a [Field],
    map: &mut Map<String, Value>,
    path: &mut Vec<PathSeg<'a>>,
) -> Result<Vec<(String, HostValue)>, HostValue> {
    let mut out = Vec::with_capacity(schema.len());
    for field in schema {
        path.push(PathSeg::Field(field.name.as_ref()));
        let res = match map.shift_remove_entry(field.name.as_ref()) {
            Some((k, v)) => decode_typed(interface, &field.ty, v, path).map(|decoded| (k, decoded)),
            None if matches!(field.ty, Type::Optional(_)) => {
                Ok((format!("{}", field.name), HostValue::Unit))
            }
            None => Err(bad_reply(
                format!("missing required field `{}`", field.name),
                path,
            )),
        };
        path.pop();
        out.push(res?);
    }
    Ok(out)
}

fn decode_named<'a>(
    interface: &'a Interface,
    shape: &'a Shape,
    value: Value,
    path: &mut Vec<PathSeg<'a>>,
) -> Result<HostValue, HostValue> {
    match shape {
        Shape::Record(fields) => {
            let Value::Object(mut map) = value else {
                return Err(bad_reply("expected object for record", path));
            };
            Ok(HostValue::Record(decode_fields(
                interface, fields, &mut map, path,
            )?))
        }
        Shape::Enum(cases) => match value {
            Value::String(name) => {
                let Some(case) = cases.iter().find(|c| c.name.as_ref() == name) else {
                    return Err(bad_reply(format!("unknown enum case `{name}`"), path));
                };
                if !case.fields.is_empty() {
                    return Err(bad_reply(
                        format!("enum case `{name}` expects an object with fields"),
                        path,
                    ));
                }
                Ok(HostValue::Str(name))
            }
            Value::Object(mut map) => {
                let Some(Value::String(case_name)) = map.shift_remove("case") else {
                    return Err(bad_reply("enum object missing string `case` field", path));
                };
                let Some(case) = cases.iter().find(|c| c.name.as_ref() == case_name) else {
                    return Err(bad_reply(format!("unknown enum case `{case_name}`"), path));
                };
                let mut fields = decode_fields(interface, &case.fields, &mut map, path)?;
                fields.insert(0, ("case".to_owned(), HostValue::Str(case_name)));
                Ok(HostValue::Record(fields))
            }
            _ => Err(bad_reply(
                "expected enum string or object with `case`",
                path,
            )),
        },
        Shape::Error(kinds) => {
            let Value::Object(mut map) = value else {
                return Err(bad_reply("expected object for error", path));
            };
            let Some(Value::String(kind)) = map.shift_remove("kind") else {
                return Err(bad_reply("error object missing string `kind` field", path));
            };
            let Some(Value::String(message)) = map.shift_remove("message") else {
                return Err(bad_reply(
                    "error object missing string `message` field",
                    path,
                ));
            };
            let mut fields = if let Some(case) = kinds.iter().find(|c| c.name.as_ref() == kind) {
                decode_fields(interface, &case.fields, &mut map, path)?
            } else {
                Vec::new()
            };
            fields.insert(0, ("message".to_owned(), HostValue::Str(message)));
            fields.insert(0, ("kind".to_owned(), HostValue::Str(kind)));
            Ok(HostValue::Record(fields))
        }
    }
}

fn decode_typed<'a>(
    interface: &'a Interface,
    ty: &Type,
    value: Value,
    path: &mut Vec<PathSeg<'a>>,
) -> Result<HostValue, HostValue> {
    match ty {
        Type::Any => Ok(json_to_host_raw(value)),
        Type::Nothing => match value {
            Value::Null => Ok(HostValue::Unit),
            _ => Err(bad_reply("expected null", path)),
        },
        Type::Bool => match value {
            Value::Bool(b) => Ok(HostValue::Bool(b)),
            _ => Err(bad_reply("expected Bool", path)),
        },
        Type::Int(range) => Ok(HostValue::Int(decode_int(&value, *range, path)?)),
        Type::Float => Ok(HostValue::Float(decode_float(&value, path)?)),
        Type::Str => match value {
            Value::String(s) => Ok(HostValue::Str(s)),
            _ => Err(bad_reply("expected Str", path)),
        },
        Type::Duration => Ok(HostValue::Int(decode_int(
            &value,
            Range {
                min: 0,
                max: i64::MAX,
            },
            path,
        )?)),
        Type::Optional(inner) => match value {
            Value::Null => Ok(HostValue::Unit),
            other => decode_typed(interface, inner, other, path),
        },
        Type::List(inner) => match value {
            Value::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for (i, item) in items.into_iter().enumerate() {
                    path.push(PathSeg::Index(i));
                    let decoded = decode_typed(interface, inner, item, path);
                    path.pop();
                    out.push(decoded?);
                }
                Ok(HostValue::List(out))
            }
            _ => Err(bad_reply("expected array for List", path)),
        },
        Type::Set(inner) => match value {
            Value::Array(items) => {
                let mut out: Vec<HostValue> = Vec::with_capacity(items.len());
                for (i, item) in items.into_iter().enumerate() {
                    path.push(PathSeg::Index(i));
                    let decoded = decode_typed(interface, inner, item, path);
                    path.pop();
                    let decoded = decoded?;
                    if !out
                        .iter()
                        .any(|existing| host_equal_canonical(existing, &decoded))
                    {
                        out.push(decoded);
                    }
                }
                Ok(HostValue::List(out))
            }
            _ => Err(bad_reply("expected array for Set", path)),
        },
        Type::Map(key_ty, val_ty) => decode_map(interface, key_ty, val_ty, value, path),
        Type::Named(idx) => {
            let Some((_, shape)) = interface.types.get(*idx) else {
                return Err(bad_reply("unknown named type in interface", path));
            };
            decode_named(interface, shape, value, path)
        }
    }
}

fn decode_map<'a>(
    interface: &'a Interface,
    key_ty: &Type,
    val_ty: &Type,
    value: Value,
    path: &mut Vec<PathSeg<'a>>,
) -> Result<HostValue, HostValue> {
    let Value::Array(entries) = value else {
        return Err(bad_reply(
            "expected array of `[key, value]` pairs for Map",
            path,
        ));
    };
    let mut out = Vec::with_capacity(entries.len());
    for (i, entry) in entries.into_iter().enumerate() {
        path.push(PathSeg::Index(i));
        let Value::Array(pair) = entry else {
            let err = bad_reply("expected `[key, value]` pair array for Map entry", path);
            path.pop();
            return Err(err);
        };
        if pair.len() != 2 {
            let err = bad_reply("expected `[key, value]` pair of length 2", path);
            path.pop();
            return Err(err);
        }
        let mut pair_iter = pair.into_iter();
        let Some(raw_k) = pair_iter.next() else {
            path.pop();
            return Err(bad_reply("expected `[key, value]` pair of length 2", path));
        };
        let Some(raw_v) = pair_iter.next() else {
            path.pop();
            return Err(bad_reply("expected `[key, value]` pair of length 2", path));
        };
        path.push(PathSeg::Index(0));
        let k = decode_typed(interface, key_ty, raw_k, path);
        path.pop();
        let k = match k {
            Ok(val) => val,
            Err(e) => {
                path.pop();
                return Err(e);
            }
        };
        path.push(PathSeg::Index(1));
        let v = decode_typed(interface, val_ty, raw_v, path);
        path.pop();
        path.pop();
        out.push(HostValue::Record(vec![
            ("key".to_owned(), k),
            ("value".to_owned(), v?),
        ]));
    }
    Ok(HostValue::List(out))
}

/// Validates and decodes a peer JSON answer or stream item against `ty`,
/// enforcing §6 limits and §5 value rules.
pub fn decode_answer(
    interface: &Interface,
    ty: &Type,
    value: Value,
) -> Result<HostValue, HostValue> {
    strict::check_json_value(&value)?;
    let mut path = Vec::new();
    decode_typed(interface, ty, value, &mut path)
}

/// Recursively converts an owned JSON value into a [`HostValue`] without type
/// validation (used for `Any` and extra fields on error records).
pub(crate) fn json_to_host_raw(value: Value) -> HostValue {
    match value {
        Value::Null => HostValue::Unit,
        Value::Bool(b) => HostValue::Bool(b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                HostValue::Int(i)
            } else {
                HostValue::Float(n.as_f64().unwrap_or(f64::NAN))
            }
        }
        Value::String(s) => HostValue::Str(s),
        Value::Array(items) => HostValue::List(items.into_iter().map(json_to_host_raw).collect()),
        Value::Object(map) => HostValue::Record(
            map.into_iter()
                .map(|(k, v)| (k, json_to_host_raw(v)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use crate::bridge::contract::{Answer, Case, Method};

    use super::*;

    fn sample_interface() -> Interface {
        Interface {
            name: Cow::Borrowed("Stock"),
            version: 1,
            needs: vec![],
            types: vec![
                (
                    Cow::Borrowed("Item"),
                    Shape::Record(vec![
                        Field {
                            name: Cow::Borrowed("sku"),
                            ty: Type::Str,
                        },
                        Field {
                            name: Cow::Borrowed("note"),
                            ty: Type::Optional(Box::new(Type::Str)),
                        },
                    ]),
                ),
                (
                    Cow::Borrowed("Status"),
                    Shape::Enum(vec![
                        Case {
                            name: Cow::Borrowed("ready"),
                            fields: vec![],
                        },
                        Case {
                            name: Cow::Borrowed("held"),
                            fields: vec![Field {
                                name: Cow::Borrowed("reason"),
                                ty: Type::Str,
                            }],
                        },
                    ]),
                ),
            ],
            methods: vec![Method {
                secret: Vec::new(),
                name: Cow::Borrowed("take"),
                doc: Cow::Borrowed(""),
                params: vec![
                    Field {
                        name: Cow::Borrowed("sku"),
                        ty: Type::Str,
                    },
                    Field {
                        name: Cow::Borrowed("count"),
                        ty: Type::Int(Range { min: 0, max: 100 }),
                    },
                    Field {
                        name: Cow::Borrowed("tag"),
                        ty: Type::Optional(Box::new(Type::Str)),
                    },
                ],
                answer: Answer::Once(Type::Int(Range::FULL)),
                err: None,
                mode: None,
            }],
        }
    }

    #[test]
    fn encode_args_handles_range_optional_and_bytes() {
        let iface = sample_interface();
        let encoded = encode_args(
            Some(&iface),
            "take",
            vec![HostValue::Str("A-1".to_owned()), HostValue::Int(5)],
        )
        .unwrap_or_else(|e| panic!("expected ok: {e:?}"));
        assert_eq!(
            encoded,
            vec![Value::from("A-1"), Value::from(5), Value::Null]
        );

        let out_of_range = encode_args(
            Some(&iface),
            "take",
            vec![HostValue::Str("A-1".to_owned()), HostValue::Int(-1)],
        );
        assert!(out_of_range.is_err());

        let bytes_err = encode_args(
            None,
            "raw",
            vec![HostValue::Bytes(bytes::Bytes::from_static(b"hi"))],
        );
        assert!(bytes_err.is_err());
    }

    #[test]
    fn encode_decode_big_int_and_special_floats() {
        let big = (1_i64 << 53) + 1;
        let mut enc = encode_args(None, "f", vec![HostValue::Int(big)])
            .unwrap_or_else(|e| panic!("encode failed: {e:?}"));
        assert_eq!(enc[0], Value::String(format!("{big}")));

        let iface = sample_interface();
        let dec = decode_answer(&iface, &Type::Int(Range::FULL), enc.remove(0))
            .unwrap_or_else(|e| panic!("decode failed: {e:?}"));
        assert_eq!(dec, HostValue::Int(big));

        assert!(decode_answer(&iface, &Type::Int(Range::FULL), Value::from(3.0)).is_err());

        let nan_val = decode_answer(&iface, &Type::Float, Value::String("NaN".to_owned()))
            .unwrap_or_else(|e| panic!("decode nan failed: {e:?}"));
        let HostValue::Float(f) = nan_val else {
            panic!("expected float");
        };
        assert!(f.is_nan());

        let neg_zero = decode_answer(&iface, &Type::Float, encode_float(-0.0))
            .unwrap_or_else(|e| panic!("decode -0.0 failed: {e:?}"));
        let HostValue::Float(z) = neg_zero else {
            panic!("expected float");
        };
        assert_eq!(z.to_bits(), (-0.0_f64).to_bits());
    }

    #[test]
    fn decode_record_set_map_and_enum() {
        let iface = sample_interface();

        let rec = serde_json::json!({"sku": "X", "extra": 99});
        let decoded_rec = decode_answer(&iface, &Type::Named(0), rec)
            .unwrap_or_else(|e| panic!("record decode failed: {e:?}"));
        assert_eq!(
            decoded_rec,
            HostValue::Record(vec![
                ("sku".to_owned(), HostValue::Str("X".to_owned())),
                ("note".to_owned(), HostValue::Unit),
            ])
        );

        let set_json = serde_json::json!([1, 2, 1, 3, 2]);
        let decoded_set = decode_answer(
            &iface,
            &Type::Set(Box::new(Type::Int(Range::FULL))),
            set_json,
        )
        .unwrap_or_else(|e| panic!("set decode failed: {e:?}"));
        assert_eq!(
            decoded_set,
            HostValue::List(vec![
                HostValue::Int(1),
                HostValue::Int(2),
                HostValue::Int(3)
            ])
        );

        let map_json = serde_json::json!([["a", 1], ["b", 2]]);
        let decoded_map = decode_answer(
            &iface,
            &Type::Map(Box::new(Type::Str), Box::new(Type::Int(Range::FULL))),
            map_json,
        )
        .unwrap_or_else(|e| panic!("map decode failed: {e:?}"));
        assert_eq!(
            decoded_map,
            HostValue::List(vec![
                HostValue::Record(vec![
                    ("key".to_owned(), HostValue::Str("a".to_owned())),
                    ("value".to_owned(), HostValue::Int(1)),
                ]),
                HostValue::Record(vec![
                    ("key".to_owned(), HostValue::Str("b".to_owned())),
                    ("value".to_owned(), HostValue::Int(2)),
                ]),
            ])
        );

        let en = decode_answer(&iface, &Type::Named(1), Value::String("ready".to_owned()))
            .unwrap_or_else(|e| panic!("enum decode failed: {e:?}"));
        assert_eq!(en, HostValue::Str("ready".to_owned()));

        let en_obj = serde_json::json!({"case": "held", "reason": "damaged"});
        let decoded_en_obj = decode_answer(&iface, &Type::Named(1), en_obj)
            .unwrap_or_else(|e| panic!("enum obj decode failed: {e:?}"));
        assert_eq!(
            decoded_en_obj,
            HostValue::Record(vec![
                ("case".to_owned(), HostValue::Str("held".to_owned())),
                ("reason".to_owned(), HostValue::Str("damaged".to_owned())),
            ])
        );
    }
}
