//! Size, depth, and concurrency limits for process controllers (RFC-0080 §6).
//!
//! These constants and helpers are shared with the strict in-process value
//! checker (`bridge::strict` will reuse them once landed on the parallel
//! branch).

use serde_json::Value;

use crate::bridge::HostValue;

/// Maximum nesting depth of a value crossing the boundary.
pub const MAX_DEPTH: usize = 32;

/// Maximum measured size of a single message (all call arguments, one answer,
/// or one stream item), in bytes.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum number of calls and streams in flight for one controller.
pub const MAX_IN_FLIGHT: usize = 1024;

fn too_large(message: &str) -> HostValue {
    crate::cap::error("too_large", message)
}

/// Checks that the combined depth and byte size of `args` stay within §6 limits.
///
/// Sizing rules:
/// - number, bool, null/unit: 8 bytes
/// - text: `len + 8` bytes
/// - list, record: `8 + sum(children)` bytes
///
/// `bridge::strict` will call into the same accounting rules for in-process calls.
pub fn check_host_args(args: &[HostValue]) -> Result<(), HostValue> {
    let mut total: usize = 8;
    for arg in args {
        total = add_host_size(arg, 1, total)?;
    }
    Ok(())
}

fn add_host_size(value: &HostValue, depth: usize, total: usize) -> Result<usize, HostValue> {
    if depth > MAX_DEPTH {
        return Err(too_large(&format!(
            "value nesting exceeds limit of {MAX_DEPTH} levels"
        )));
    }
    let next = match value {
        HostValue::Unit | HostValue::Bool(_) | HostValue::Int(_) | HostValue::Float(_) => {
            total.saturating_add(8)
        }
        HostValue::Str(s) => total.saturating_add(s.len()).saturating_add(8),
        HostValue::Bytes(b) => total.saturating_add(b.len()).saturating_add(8),
        HostValue::List(items) => {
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
        HostValue::Record(fields) => {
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

/// Checks that a JSON value stays within §6 depth and byte size limits.
///
/// `bridge::strict` will share these limits when validating typed values.
pub fn check_json_value(value: &Value) -> Result<(), HostValue> {
    let _ = add_json_size(value, 1, 0)?;
    Ok(())
}

fn add_json_size(value: &Value, depth: usize, total: usize) -> Result<usize, HostValue> {
    if depth > MAX_DEPTH {
        return Err(too_large(&format!(
            "value nesting exceeds limit of {MAX_DEPTH} levels"
        )));
    }
    let next = match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => total.saturating_add(8),
        Value::String(s) => total.saturating_add(s.len()).saturating_add(8),
        Value::Array(items) => {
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
        Value::Object(map) => {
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

    #[test]
    fn depth_limit_accepts_32_and_rejects_33() {
        let mut ok = HostValue::Int(1);
        for _ in 1..MAX_DEPTH {
            ok = HostValue::List(vec![ok]);
        }
        assert!(check_host_args(&[ok]).is_ok());

        let mut too_deep = HostValue::Int(1);
        for _ in 0..MAX_DEPTH {
            too_deep = HostValue::List(vec![too_deep]);
        }
        let err = check_host_args(&[too_deep]);
        assert!(err.is_err());
        if let Err(v) = err {
            assert_eq!(
                v.field("kind"),
                Some(&HostValue::Str("too_large".to_owned()))
            );
        }
    }

    #[test]
    fn size_limit_rejects_oversized_string() {
        let big = HostValue::Str("a".repeat(MAX_MESSAGE_BYTES));
        assert!(check_host_args(&[big]).is_err());

        let json_big = Value::String("a".repeat(MAX_MESSAGE_BYTES));
        assert!(check_json_value(&json_big).is_err());
    }
}
