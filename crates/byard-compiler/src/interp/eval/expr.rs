//! Lowering expressions and actions (RFC-0004, RFC-0019).
//!
//! Each `byld` expression becomes a `FnMut(&mut ReactiveCtx) -> Value` that
//! resolves its identifiers at lowering time and performs its reads through
//! the context at run time, so read-tracking stays dynamic. This is that
//! lowering (identifiers, calls, the collection methods, string
//! interpolation and the theme members), the operators it evaluates with, the
//! pure evaluation used to seed a `var` or an action operand, and the
//! lowering of an action: a mutation, a bare expression, or a callback body.

use super::fault::Faults;
use super::{CURRENT_PAYLOAD, IN_ARM, Interpreter, LAMBDA_ARGS, Lowered, RETURNING, SHAPE_FAILURE};
use crate::diagnostics::{CompileError, Span};
use crate::interp::env::{AstId, Env, SignalId, Value};
use crate::interp::events::Action;
use crate::interp::reactive::{Dep, Snapshot, untrack};
use crate::parser::ast::{
    AssignOp, BinOp, CHANGE_ITEM, Expr, NumFormat, PUT_ITEM, PostfixOp, StrPart, Type, UnOp,
};
use crate::symbol::Symbol;
use unicode_segmentation::UnicodeSegmentation;

/// The value of a numeric literal, exactly as [`Interpreter::lower_expr`]
/// would compute it, or `None` for any other expression. Literals need no
/// context, so [`Interpreter::eval_pure`] answers them without lowering.
const fn numeric_literal(expr: &Expr) -> Option<Value> {
    match expr {
        Expr::IntLit(n, _) | Expr::DurationLit(n, _) => Some(Value::Int(*n)),
        // An angle is already in radians (RFC-0011 T1), a plain `Float`.
        Expr::FloatLit(f, _) | Expr::AngleLit(f, _) => Some(Value::Float(*f)),
        _ => None,
    }
}

/// Multiplies a colour's alpha by `opacity`, folds an element's effective
/// opacity into the widget/text primitives it emits so a translucent control
/// dims as a whole, not just its background (RFC-0011 T4 approximation).
/// What `x == none` can be told at once, and what only reading says.
enum NoneTest<'e> {
    /// Known as the view is instantiated: given or not.
    Static(bool),
    /// A value to read: it is none when it reads as none.
    Read(&'e Expr),
}

/// A colour as a text writes it: `#RRGGBB`, and `#RRGGBBAA` when it has an
/// alpha.
fn shown_color(color: i64) -> String {
    let rgb = color & 0x00FF_FFFF;
    if color & crate::lexer::COLOR_HAS_ALPHA_TAG != 0 {
        format!("#{rgb:06X}{:02X}", (color >> 24) & 0xFF)
    } else {
        format!("#{rgb:06X}")
    }
}

/// An angle, which is held in radians, as a text writes it: in degrees, to
/// two places and no more than it needs.
fn shown_angle(radians: f64) -> String {
    let degrees = (radians.to_degrees() * 100.0).round() / 100.0;
    format!("{degrees}deg")
}

/// The rows a `for` runs over: a list's items, a set's items, or a map's
/// entries, each a `{ key, value }`. `None` for anything else.
pub(super) fn rows_of(value: Value) -> Option<Vec<Value>> {
    match value {
        Value::List(items) => Some(items),
        Value::Set(set) => Some(set.items().to_vec()),
        Value::Map(map) => Some(
            map.pairs()
                .iter()
                .cloned()
                .map(|(key, value)| {
                    Value::Record(vec![
                        (Symbol::intern("key"), key),
                        (Symbol::intern("value"), value),
                    ])
                })
                .collect(),
        ),
        _ => None,
    }
}

/// The arguments of a call in the order of the parameters of what it calls:
/// the positional ones first, and each one written by name in the place of the
/// parameter it names. A parameter no argument is for is `None`.
fn in_parameter_order<'a>(
    params: &[Symbol],
    args: &'a [crate::parser::ast::Arg],
) -> Vec<Option<&'a crate::parser::ast::Arg>> {
    let mut ordered = vec![None; params.len()];
    let mut next = 0;
    for arg in args {
        match &arg.name {
            None => {
                if let Some(slot) = ordered.get_mut(next) {
                    *slot = Some(arg);
                }
                next += 1;
            }
            Some(written) => {
                if let Some(at) = params.iter().position(|p| p == written) {
                    ordered[at] = Some(arg);
                }
            }
        }
    }
    ordered
}

/// Evaluates one binary arithmetic operation (`+ - * /`, RFC-0020 enabler)
/// with numeric promotion: Int∘Int → Int (division truncates), any Float
/// operand → Float. Division by zero yields the zero of the promoted type and
/// a non-numeric operand yields [`Value::Unit`], the logic thread never
/// panics on user expressions. Pure and unit-testable.
pub(super) fn eval_binary(op: BinOp, lhs: Value, rhs: Value) -> Value {
    eval_binary_in(op, lhs, rhs, false)
}

/// [`eval_binary`], with the overflow of an `Int` either wrapping (the
/// baseline edition) or stopping at the largest and smallest (`saturate`, from
/// edition 2027).
pub(super) fn eval_binary_in(op: BinOp, lhs: Value, rhs: Value, saturate: bool) -> Value {
    match op {
        // Comparison (RFC-0027 §1) → Bool.
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            eval_compare(op, &lhs, &rhs)
        }
        // `&&`/`||` never reach here (lowered as control flow); the arithmetic
        // path handles `+ - * /` with string/list concat on `+`.
        // `??` is lowered as control flow too; reaching here it is its own
        // answer.
        BinOp::Otherwise => match lhs {
            Value::Unit => rhs,
            value => value,
        },
        BinOp::Range => match (lhs, rhs) {
            (Value::Int(a), Value::Int(b)) => {
                // A list this long is not one anybody meant to make.
                if i128::from(b) - i128::from(a) > crate::interp::MAX_RANGE {
                    Value::List(Vec::new())
                } else {
                    Value::List((a..b).map(Value::Int).collect())
                }
            }
            _ => Value::Unit,
        },
        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem | BinOp::And | BinOp::Or => {
            match (lhs, rhs) {
                (Value::Int(a), Value::Int(b)) => Value::Int(match op {
                    BinOp::Add if saturate => a.saturating_add(b),
                    BinOp::Sub if saturate => a.saturating_sub(b),
                    BinOp::Mul if saturate => a.saturating_mul(b),
                    BinOp::Add => a.wrapping_add(b),
                    BinOp::Sub => a.wrapping_sub(b),
                    BinOp::Mul => a.wrapping_mul(b),
                    BinOp::Div => {
                        if b == 0 {
                            0
                        } else if saturate {
                            a.saturating_div(b)
                        } else {
                            a.wrapping_div(b)
                        }
                    }
                    // Like `/`, a zero divisor answers 0 (RFC-0047 §1); the sign
                    // follows the dividend, as in Rust.
                    BinOp::Rem => {
                        if b == 0 {
                            0
                        } else {
                            a.wrapping_rem(b)
                        }
                    }
                    _ => 0,
                }),
                (Value::Int(a), Value::Float(b)) => eval_binary_f(op, a as f64, b),
                (Value::Float(a), Value::Int(b)) => eval_binary_f(op, a, b as f64),
                (Value::Float(a), Value::Float(b)) => eval_binary_f(op, a, b),
                // String concat / list concat (RFC-0027 §3/§4): `+` only.
                (a, b) if matches!(op, BinOp::Add) => eval_concat(a, b),
                _ => Value::Unit,
            }
        }
    }
}

/// String and list concatenation (RFC-0027 §3/§4). A `Str` on either side
/// coerces the other operand through the shared scalar formatter
/// ([`format_scalar`]); two `List`s concatenate; anything else is `Unit` (the
/// checker reports the mismatch).
pub(super) fn eval_concat(a: Value, b: Value) -> Value {
    // A `List` operand only concatenates with another `List`, it never string-
    // coerces (RFC-0027 §3). A `Str` on either side coerces the other *scalar*.
    match (a, b) {
        (Value::List(mut xs), Value::List(ys)) => {
            xs.extend(ys);
            Value::List(xs)
        }
        (Value::Str(mut s), other) if is_scalar(&other) => {
            s.push_str(&format_scalar(&other));
            Value::Str(s)
        }
        (other, Value::Str(s)) if is_scalar(&other) => {
            let mut out = format_scalar(&other);
            out.push_str(&s);
            Value::Str(out)
        }
        _ => Value::Unit,
    }
}

/// Whether a value is a formattable scalar (`Int`/`Float`/`Bool`/`Str`), the
/// operands `Str + _` will coerce (RFC-0027 §3). `List`/`Record`/`Unit` are not.
fn is_scalar(v: &Value) -> bool {
    matches!(
        v,
        Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Str(_)
    )
}

/// Comparison (RFC-0027 §1) → `Bool`. Numeric operands compare with Int→Float
/// promotion; `Str` by value/lexicographic order; `Bool` by `==`/`!=` only;
/// `List`/`Record` by structural equality (ordering on them is a checker
/// `TypeMismatch`, handled there). Incompatible operands degrade to
/// `Bool(false)` at runtime (never a panic; the checker reports the mismatch).
pub(super) fn eval_compare(op: BinOp, a: &Value, b: &Value) -> Value {
    use std::cmp::Ordering;
    let ord: Option<Ordering> = match (a, b) {
        (Value::Int(x), Value::Int(y)) => Some(x.cmp(y)),
        (Value::Int(x), Value::Float(y)) => (*x as f64).partial_cmp(y),
        (Value::Float(x), Value::Int(y)) => x.partial_cmp(&(*y as f64)),
        (Value::Float(x), Value::Float(y)) => x.partial_cmp(y),
        (Value::Str(x), Value::Str(y)) => Some(x.cmp(y)),
        (Value::Bool(x), Value::Bool(y)) => {
            // Bool supports eq only; ordering is meaningless → not-equal-based.
            return Value::Bool(match op {
                BinOp::Eq => x == y,
                BinOp::Ne => x != y,
                _ => false,
            });
        }
        // Structural equality for List/Record (and any other same-shape pair).
        _ => {
            let eq = structural_eq(a, b);
            return Value::Bool(match op {
                BinOp::Eq => eq,
                BinOp::Ne => !eq,
                _ => false,
            });
        }
    };
    let Some(ord) = ord else {
        return Value::Bool(false);
    };
    Value::Bool(match op {
        BinOp::Eq => ord == Ordering::Equal,
        BinOp::Ne => ord != Ordering::Equal,
        BinOp::Lt => ord == Ordering::Less,
        BinOp::Le => ord != Ordering::Greater,
        BinOp::Gt => ord == Ordering::Greater,
        BinOp::Ge => ord != Ordering::Less,
        _ => false,
    })
}

pub(super) use crate::interp::collections::structural_eq;

/// `color` with its alpha set to `amount` (0 to 1, clamped), as an
/// alpha-first `0xAARRGGBB` carrying the has-alpha tag, so even a fully
/// transparent result reads as transparent and not as an opaque `0xRRGGBB`.
pub(super) fn with_alpha(color: i64, amount: f64) -> i64 {
    #[allow(clippy::cast_possible_truncation)]
    let byte = (amount.clamp(0.0, 1.0) * 255.0).round() as i64;
    (color & 0x00FF_FFFF) | (byte << 24) | crate::lexer::COLOR_HAS_ALPHA_TAG
}

/// Percent-encodes `text` for use as one value in a URL (RFC 3986): letters,
/// digits and `-`, `.`, `_`, `~` stay, and every other byte of its UTF-8
/// becomes `%XX`. A space is `%20`, which is right in a query and in a path.
fn url_encoded(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// The name an assignment writes, for a message: `found` in `found = …`.
fn target_name(target: &Expr) -> String {
    match target {
        Expr::Ident(name, _) => name.as_str().to_string(),
        _ => "a var".to_string(),
    }
}

/// Resolves a data member access on an owned value, moving a record field out
/// instead of cloning it when the base is a temporary.
fn data_member_owned(base: Value, field: &Symbol, graphemes: bool) -> Value {
    let f = field.as_str();
    match base {
        Value::List(xs) if f == "len" => Value::Int(i64::try_from(xs.len()).unwrap_or(i64::MAX)),
        Value::Set(set) if f == "len" => Value::Int(i64::try_from(set.len()).unwrap_or(i64::MAX)),
        Value::Map(map) if f == "len" => Value::Int(i64::try_from(map.len()).unwrap_or(i64::MAX)),
        Value::Str(s) if f == "len" => {
            Value::Int(i64::try_from(text_len(&s, graphemes)).unwrap_or(i64::MAX))
        }
        Value::Record(mut fields) => fields
            .iter()
            .position(|(k, _)| k.as_str() == f)
            .map_or(Value::Unit, |idx| fields.swap_remove(idx).1),
        _ => Value::Unit,
    }
}

/// Resolves a data member access (RFC-0027 §4/§6): `xs.len` (list/string
/// length → `Int`) or `r.field` (record field → its value). Anything else
/// degrades to `Unit` (the checker reports it; no panic).
fn data_member(base: &Value, field: &Symbol, graphemes: bool) -> Value {
    let f = field.as_str();
    match base {
        Value::List(xs) if f == "len" => Value::Int(i64::try_from(xs.len()).unwrap_or(i64::MAX)),
        Value::Set(set) if f == "len" => Value::Int(i64::try_from(set.len()).unwrap_or(i64::MAX)),
        Value::Map(map) if f == "len" => Value::Int(i64::try_from(map.len()).unwrap_or(i64::MAX)),
        Value::Str(s) if f == "len" => {
            Value::Int(i64::try_from(text_len(s, graphemes)).unwrap_or(i64::MAX))
        }
        Value::Record(fields) => fields
            .iter()
            .find(|(k, _)| k.as_str() == f)
            .map_or(Value::Unit, |(_, v)| v.clone()),
        _ => Value::Unit,
    }
}

/// Runs `f` with `elem` installed as the current per-element/lambda binding
/// (RFC-0027 §5), reusing the payload slot the lambda body was lowered against.
/// The previous slot value is saved and restored so a `map`/`filter` nested in
/// an event action never clobbers that action's payload.
/// The order `sort`, `sortBy`, `min` and `max` use (RFC-0027): numbers by
/// value (an `Int` and a `Float` compare as numbers), text by code point,
/// `false` before `true`. Anything else is equal to everything, so a stable
/// sort leaves it where it was rather than inventing an order.
fn value_order(a: &Value, b: &Value) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    #[allow(clippy::cast_precision_loss)]
    let num = |v: &Value| match v {
        Value::Int(n) => Some(*n as f64),
        Value::Float(f) => Some(*f),
        _ => None,
    };
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x.cmp(y),
        (Value::Str(x), Value::Str(y)) => x.cmp(y),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        _ => match (num(a), num(b)) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            _ => Ordering::Equal,
        },
    }
}

/// Run the lambda and return both its result and the original item. A
/// filter or sort can keep the record without copying it before the call.
/// Nested lambdas use the named stack so the outer payload stays visible.
fn with_item(named: Option<&Symbol>, elem: Value, f: impl FnOnce() -> Value) -> (Value, Value) {
    if let Some(name) = named {
        LAMBDA_ARGS.with(|args| args.borrow_mut().push((name.clone(), elem)));
        let result = f();
        let Some((_, item)) = LAMBDA_ARGS.with(|args| args.borrow_mut().pop()) else {
            unreachable!("the lambda owns a stack slot until it returns");
        };
        (result, item)
    } else {
        let prev = CURRENT_PAYLOAD.with(|cell| cell.replace(Some(elem)));
        let result = f();
        let Some(item) = CURRENT_PAYLOAD.with(|cell| cell.replace(prev)) else {
            unreachable!("the lambda owns the payload until it returns");
        };
        (result, item)
    }
}

/// Indexes `base[index]` (RFC-0027 §4): a `List` at an in-range integer index
/// yields the element; out-of-range or non-list/non-int degrades to `Unit`
/// (never a panic). Negative indices are out of range.
/// [`index_value`], where a text is indexed by character: the one at `i`, or
/// nothing past the end.
pub(super) fn index_value(base: &Value, index: &Value, graphemes: bool) -> Value {
    match (base, index) {
        (Value::Str(s), Value::Int(i)) => usize::try_from(*i)
            .ok()
            .and_then(|i| {
                text_units(s, graphemes)
                    .get(i)
                    .map(|c| Value::Str((*c).to_string()))
            })
            .unwrap_or(Value::Unit),
        (Value::List(xs), Value::Int(i)) => usize::try_from(*i)
            .ok()
            .and_then(|i| xs.get(i))
            .cloned()
            .unwrap_or(Value::Unit),
        // The value of a key, or nothing.
        (Value::Map(map), key) => map.get(key).cloned().unwrap_or(Value::Unit),
        _ => Value::Unit,
    }
}

/// The Float leg of [`eval_binary`]. `x / 0.0` yields `0.0`, not an
/// IEEE infinity/NaN, a NaN sweep or width would poison layout and paint.
fn eval_binary_f(op: BinOp, a: f64, b: f64) -> Value {
    // Added to `0.0`, a `-0.0` is the zero a person means.
    Value::Float(
        0.0 + match op {
            BinOp::Add => a + b,
            BinOp::Sub => a - b,
            BinOp::Mul => a * b,
            BinOp::Div => {
                if b == 0.0 {
                    0.0
                } else {
                    a / b
                }
            }
            BinOp::Rem => {
                if b == 0.0 {
                    0.0
                } else {
                    a % b
                }
            }
            _ => 0.0,
        },
    )
}

/// `value` as a decimal, where it is a whole number.
fn decimal(value: Value) -> Value {
    match value {
        #[allow(clippy::cast_precision_loss)]
        Value::Int(n) => Value::Float(n as f64),
        other => other,
    }
}

/// The single scalar-formatting function (RFC-0027 §3), now [`Value::to_text`].
fn format_scalar(v: &Value) -> String {
    v.to_text()
}

/// `text.split(sep)` (RFC-0047 §2): every piece between occurrences of `sep`,
/// empty ones kept. An empty `sep` splits into characters (Unicode scalar
/// values, the unit `len` and `slice` count in), and an empty text into none.
fn split_text(text: &str, sep: &str, graphemes: bool) -> Vec<Value> {
    if sep.is_empty() {
        return text_units(text, graphemes)
            .into_iter()
            .map(|c| Value::Str(c.to_string()))
            .collect();
    }
    text.split(sep).map(|p| Value::Str(p.to_string())).collect()
}

/// `text.replace(from, to)` (RFC-0047 §2): every occurrence, left to right. An
/// empty `from` replaces nothing.
fn replace_text(text: &str, from: &str, to: &str) -> String {
    if from.is_empty() {
        text.to_string()
    } else {
        text.replace(from, to)
    }
}

/// `text.indexOf(needle)` (RFC-0047 §2): the index in characters of the first
/// occurrence, or `-1`.
fn index_of_text(text: &str, needle: &str, graphemes: bool) -> i64 {
    text.find(needle).map_or(-1, |at| {
        i64::try_from(text_len(&text[..at], graphemes)).unwrap_or(-1)
    })
}

/// What a text is made of, one piece for each thing `len`, `slice`, `indexOf`
/// and `s[i]` count: a Unicode scalar value (edition 2026) or a grapheme
/// cluster, what a reader sees as one character (edition 2027).
fn text_units(text: &str, graphemes: bool) -> Vec<&str> {
    if graphemes {
        text.graphemes(true).collect()
    } else {
        text.char_indices()
            .map(|(i, c)| &text[i..i + c.len_utf8()])
            .collect()
    }
}

/// How many [`text_units`] a text has.
pub(super) fn text_len(text: &str, graphemes: bool) -> usize {
    if graphemes {
        text.graphemes(true).count()
    } else {
        text.chars().count()
    }
}

/// A number with exactly `decimals` decimals, for `{x:.N}` (RFC-0027).
///
/// A value that rounds to zero is written without a sign: a forecast of
/// `-0.2` shown with no decimals is `0`, not `-0`. Anything that is not a
/// number is written as `{x}` would write it.
fn format_fixed(v: &Value, decimals: u8) -> String {
    #[allow(clippy::cast_precision_loss)]
    let f = match v {
        Value::Int(n) => *n as f64,
        Value::Float(f) => *f,
        other => return format_scalar(other),
    };
    let s = format!("{f:.*}", usize::from(decimals));
    match s.strip_prefix('-') {
        Some(abs) if abs.bytes().all(|b| matches!(b, b'0' | b'.')) => abs.to_string(),
        _ => s,
    }
}

/// A number written by an interpolation's spec (`{x:.2}`, `{x:,}`, `{x:,.2}`,
/// RFC-0048): fixed decimals when asked, and a comma between every three
/// digits of the integer part when `group` is set. Grouping runs over the text
/// the decimals produced, so the two cannot disagree about rounding. Only a
/// number is grouped; anything else is written as `{x}` would write it.
fn format_spec(v: &Value, spec: NumFormat) -> String {
    let number = matches!(v, Value::Int(_) | Value::Float(_));
    // A percentage is the number times a hundred.
    let scaled;
    let v = if spec.percent && number {
        scaled = match v {
            Value::Int(n) => Value::Float(*n as f64 * 100.0),
            Value::Float(f) => Value::Float(f * 100.0),
            other => other.clone(),
        };
        &scaled
    } else {
        v
    };
    let mut text = match spec.decimals {
        Some(n) => format_fixed(v, n),
        None => format_scalar(v),
    };
    if spec.group && number {
        text = group_thousands(&text);
    }
    if spec.percent && number {
        text.push('%');
    }
    pad_to_width(text, spec, number)
}

/// `text` made as wide as the spec says, with spaces or, for a number written
/// `0N`, zeros after its sign. Text already that wide is left as it is.
fn pad_to_width(text: String, spec: NumFormat, number: bool) -> String {
    let Some(width) = spec.width.map(usize::from) else {
        return text;
    };
    let len = text.chars().count();
    if len >= width {
        return text;
    }
    let gap = width - len;
    if spec.zero && number && spec.align.is_none() {
        let (sign, digits) = match text.strip_prefix('-') {
            Some(rest) => ("-", rest),
            None => ("", text.as_str()),
        };
        return format!("{sign}{}{digits}", "0".repeat(gap));
    }
    let align = spec.align.unwrap_or(if number { '>' } else { '<' });
    let (left, right) = match align {
        '<' => (0, gap),
        '^' => (gap / 2, gap - gap / 2),
        _ => (gap, 0),
    };
    let fill = spec.fill.unwrap_or(' ').to_string();
    format!("{}{text}{}", fill.repeat(left), fill.repeat(right))
}

/// `text` (a number as `{x}` writes it) with a `,` between every three digits
/// of its integer part. A sign stays first and the fraction is untouched; text
/// that does not start with digits (`NaN`, `inf`) is returned as it is.
fn group_thousands(text: &str) -> String {
    let (sign, unsigned) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let digits = unsigned.bytes().take_while(u8::is_ascii_digit).count();
    if digits < 4 {
        return text.to_string();
    }
    let (whole, fraction) = unsigned.split_at(digits);
    let mut out = String::with_capacity(text.len() + digits / 3);
    out.push_str(sign);
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (digits - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out.push_str(fraction);
    out
}

/// `text.toInt()` (RFC-0048 §1): the whole number the trimmed text spells, an
/// optional sign and ASCII digits, or nothing, also when it does not fit.
fn text_to_int(text: &str) -> Value {
    text.trim().parse::<i64>().map_or(Value::Unit, Value::Int)
}

/// `text.toFloat()` (RFC-0048 §2): the finite decimal number the trimmed text
/// spells, or nothing. Rust's parser also reads `inf` and `nan`, so the text
/// is first held to the characters a decimal number is written with.
fn text_to_float(text: &str) -> Value {
    let text = text.trim();
    if !text
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
    {
        return Value::Unit;
    }
    match text.parse::<f64>() {
        Ok(f) if f.is_finite() => Value::Float(f),
        _ => Value::Unit,
    }
}

/// A rounded `Float` as an `Int`, or nothing for `NaN` and for a value outside
/// the `Int` range (RFC-0048 §3), never a saturated number.
fn float_to_int(f: f64) -> Value {
    // 2^63 is exactly representable; the largest `Int` is not, so the upper
    // bound is exclusive and the lower one inclusive.
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if (-LIMIT..LIMIT).contains(&f) {
        #[allow(clippy::cast_possible_truncation)]
        Value::Int(f as i64)
    } else {
        Value::Unit
    }
}

/// `a.min(b)` / `a.max(b)` on two numbers (RFC-0048 §3): `Int` when both are,
/// `Float` when either is. A `NaN` side gives the other; a non-number argument
/// gives the receiver.
fn number_extremum(a: Value, b: Value, is_max: bool) -> Value {
    #[allow(clippy::cast_precision_loss)]
    match (a, b) {
        (Value::Int(a), Value::Int(b)) => Value::Int(if is_max { a.max(b) } else { a.min(b) }),
        (Value::Int(a), Value::Float(b)) => number_extremum_f(a as f64, b, is_max),
        (Value::Float(a), Value::Int(b)) => number_extremum_f(a, b as f64, is_max),
        (Value::Float(a), Value::Float(b)) => number_extremum_f(a, b, is_max),
        (a, _) => a,
    }
}

fn number_extremum_f(a: f64, b: f64, is_max: bool) -> Value {
    // `f64::max`/`min` already answer the other side for a `NaN`.
    Value::Float(if is_max { a.max(b) } else { a.min(b) })
}

impl Interpreter {
    // ── lowering ────────────────────────────────────────────────────────

    /// Lowers `expr` to a reactive computation against the current environment.
    pub(super) fn lower_expr(&mut self, expr: &Expr, payload_name: Option<&Symbol>) -> Lowered {
        match expr {
            Expr::IntLit(n, _) => {
                let n = *n;
                Box::new(move |_| Value::Int(n))
            }
            Expr::FloatLit(f, _) => {
                let f = *f;
                Box::new(move |_| Value::Float(f))
            }
            // Already canonicalized to radians by the lexer (RFC-0011 T1),
            // from here on an angle is just a plain `Float`.
            // `value as Type`: the value, when it has the shape; when it has
            // not, the `ok` arm it is in stops and the call's `err` arm is run
            // with the path of the first field that does not fit. Outside an
            // arm there is none to run, and the difference is reported.
            Expr::Cast { value, ty, span } => {
                let mut compute = self.lower_value(value, payload_name);
                let records = std::rc::Rc::clone(&self.records);
                let enums = std::rc::Rc::clone(&self.enums);
                let diagnostics = std::rc::Rc::clone(&self.bridge.diagnostics);
                let (ty, span) = (ty.clone(), *span);
                Box::new(move |ctx| {
                    let found = compute(ctx);
                    let Some((path, why)) =
                        super::super::shape::difference_at(&found, &ty, &records, &enums)
                    else {
                        // What JSON gave as a record or a list is, from here,
                        // the `Map` or the `Set` the type says.
                        return super::super::shape::converted(found, &ty, &records, &enums);
                    };
                    if IN_ARM.with(std::cell::Cell::get) > 0 {
                        SHAPE_FAILURE.with(|f| *f.borrow_mut() = Some((path, why)));
                        RETURNING.with(|r| r.set(true));
                    } else {
                        diagnostics.borrow_mut().push(CompileError::ShapeMismatch {
                            span,
                            var: "this value".to_string(),
                            expected: super::super::shape::written(&ty),
                            problem: if path.is_empty() {
                                why
                            } else {
                                format!("at `{path}` {why}")
                            },
                        });
                    }
                    Value::Unit
                })
            }
            Expr::DurationLit(ms, _) => {
                let ms = *ms;
                Box::new(move |_| Value::Int(ms))
            }
            Expr::AngleLit(rad, _) => {
                let rad = *rad;
                Box::new(move |_| Value::Float(rad))
            }
            Expr::StrLit(parts, span) => self.lower_strlit(parts, *span, payload_name),
            Expr::Ident(name, span) => {
                // A bare reference to a callback prop (RFC-0019 §4), reached only
                // when it is *not* the callee of a call (`on_tap()` is handled in
                // `lower_call`), is invalid: callbacks are fire-and-forget, not
                // first-class values.
                if let Some(&Value::Fn(id)) = self.env.lookup(name) {
                    if self
                        .fn_table
                        .get(id.0 as usize)
                        .is_some_and(|e| matches!(e.2, super::FnOrigin::Callback(_)))
                    {
                        self.errors.push(CompileError::CallbackNotInvocable {
                            span: *span,
                            name: name.as_str().to_string(),
                        });
                    }
                }
                if self.is_builtin_window(name, payload_name) {
                    let (w, h) = self.window_signals();
                    return Box::new(move |ctx| {
                        Value::Record(vec![
                            (Symbol::intern("width"), ctx.read_signal(w)),
                            (Symbol::intern("height"), ctx.read_signal(h)),
                        ])
                    });
                }
                // RFC-0068 §4: the connected screens, a signal made on this
                // first read and not before.
                if name.as_str() == "screens" && self.is_builtin_name(name, payload_name) {
                    let sig = self.screens_signal();
                    return Box::new(move |ctx| ctx.read_signal(sig));
                }
                self.lower_ident(name, payload_name)
            }
            Expr::Array(elems, _) => {
                let mut cs: Vec<Lowered> = elems
                    .iter()
                    .map(|e| self.lower_expr(e, payload_name))
                    .collect();
                Box::new(move |ctx| Value::List(cs.iter_mut().map(|c| c(ctx)).collect()))
            }
            Expr::Tuple(elems, _) => {
                let mut cs: Vec<(Option<Symbol>, Lowered)> = elems
                    .iter()
                    .map(|arg| (arg.name.clone(), self.lower_expr(&arg.value, payload_name)))
                    .collect();
                Box::new(move |ctx| {
                    Value::Tuple(
                        cs.iter_mut()
                            .map(|(name, c)| (name.clone(), c(ctx)))
                            .collect(),
                    )
                })
            }
            Expr::Ternary {
                cond, then, els, ..
            } => {
                let mut cc = self.lower_expr(cond, payload_name);
                // An arm that is the word `none` is nothing (RFC-0065), the way
                // it is as a whole argument, so `c ? red : none` reaching a
                // `Color?` is none and not the text "none".
                let mut tc = self.lower_ternary_arm(then, payload_name);
                let mut ec = self.lower_ternary_arm(els, payload_name);
                Box::new(move |ctx| {
                    if cc(ctx).as_bool().unwrap_or(false) {
                        tc(ctx)
                    } else {
                        ec(ctx)
                    }
                })
            }
            // Binary operators. Arithmetic (`+ - * /`, RFC-0020) promotes
            // Int↔Float; comparison (`== != < <= > >=`, RFC-0027 §1) yields a
            // `Bool`; `+` also does string/list concat (RFC-0027 §3/§4). The
            // short-circuiting `&&`/`||` (RFC-0027 §2) are lowered as control
            // flow so the un-taken side is neither evaluated nor read-tracked.
            Expr::SlotBlock { .. } => Box::new(|_| Value::Unit),
            Expr::Binary { op, lhs, rhs, .. } => {
                let op = *op;
                // `window.width >= md` (RFC-0067): a name beside the window's
                // size is a breakpoint.
                if let Some(lowered) = self.lower_window_comparison(op, lhs, rhs, payload_name) {
                    return lowered;
                }
                // `x != none` (RFC-0062): whether a slot or callback parameter
                // was given is known when the view is instantiated.
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    match self.none_test(lhs, rhs) {
                        Some(NoneTest::Static(present)) => {
                            let answer = present == (op == BinOp::Ne);
                            return Box::new(move |_| Value::Bool(answer));
                        }
                        // An optional value that arrived as a computation: it
                        // is none when it reads as none, and follows it.
                        Some(NoneTest::Read(other)) => {
                            let mut read = self.lower_expr(other, payload_name);
                            let want_present = op == BinOp::Ne;
                            return Box::new(move |ctx| {
                                Value::Bool(matches!(read(ctx), Value::Unit) != want_present)
                            });
                        }
                        None => {}
                    }
                }
                // What is compared with the word `none` is asked whether it is
                // nothing, a name a lambda or an `if let` holds included.
                if matches!(op, BinOp::Eq | BinOp::Ne)
                    && self.is_none_word(lhs) != self.is_none_word(rhs)
                {
                    let other = if self.is_none_word(lhs) { rhs } else { lhs };
                    let mut read = self.probing(|s| s.lower_expr(other, payload_name));
                    let want_present = op == BinOp::Ne;
                    return Box::new(move |ctx| {
                        Value::Bool(matches!(read(ctx), Value::Unit) != want_present)
                    });
                }
                // What `??` is given may be nothing: that is what it is for.
                let mut lc = if op == BinOp::Otherwise {
                    self.probing(|s| s.lower_expr(lhs, payload_name))
                } else {
                    self.lower_expr(lhs, payload_name)
                };
                let mut rc = if op == BinOp::Otherwise {
                    self.lower_value(rhs, payload_name)
                } else {
                    self.lower_expr(rhs, payload_name)
                };
                match op {
                    BinOp::And => Box::new(move |ctx| {
                        // Evaluate, and thereby read-track, the RHS only when
                        // the LHS is true (RFC-0027 §2, mirrors `when`).
                        if lc(ctx).as_bool().unwrap_or(false) {
                            Value::Bool(rc(ctx).as_bool().unwrap_or(false))
                        } else {
                            Value::Bool(false)
                        }
                    }),
                    BinOp::Or => Box::new(move |ctx| {
                        if lc(ctx).as_bool().unwrap_or(false) {
                            Value::Bool(true)
                        } else {
                            Value::Bool(rc(ctx).as_bool().unwrap_or(false))
                        }
                    }),
                    // The right side is read only when the left has nothing.
                    BinOp::Otherwise => Box::new(move |ctx| match lc(ctx) {
                        Value::Unit => rc(ctx),
                        value => value,
                    }),
                    _ => {
                        let saturate = self.saturates(expr.span());
                        let (faults, at) = (self.faults.clone(), expr.span());
                        Box::new(move |ctx| {
                            let (lhs, rhs) = (lc(ctx), rc(ctx));
                            faults.arithmetic(op, &lhs, &rhs, at);
                            eval_binary_in(op, lhs, rhs, saturate)
                        })
                    }
                }
            }
            // Prefix unary (`!b`, `-x`), RFC-0027 §2. `!` negates a `Bool`;
            // `-` negates a numeric. A type mismatch degrades to `Unit`
            // (the checker reports it; user data never panics).
            Expr::Unary { op, rhs, .. } => {
                let op = *op;
                let mut rc = self.lower_expr(rhs, payload_name);
                let saturate = self.saturates(expr.span());
                let (faults, at) = (self.faults.clone(), expr.span());
                Box::new(move |ctx| match (op, rc(ctx)) {
                    (UnOp::Neg, Value::Int(i64::MIN)) => {
                        faults.overflow("-", at);
                        Value::Int(if saturate { i64::MAX } else { i64::MIN })
                    }
                    (UnOp::Not, Value::Bool(b)) => Value::Bool(!b),
                    (UnOp::Neg, Value::Int(n)) if saturate => Value::Int(n.saturating_neg()),
                    (UnOp::Neg, Value::Int(n)) => Value::Int(n.wrapping_neg()),
                    (UnOp::Neg, Value::Float(f)) => Value::Float(0.0 - f),
                    _ => Value::Unit,
                })
            }
            // Indexing `base[index]` (RFC-0027 §4). Out-of-range or a
            // non-list/non-int index degrades to `Unit`, never a panic.
            Expr::Index { base, index, .. } => {
                let graphemes = self.counts_graphemes(expr.span());
                let (faults, at) = (self.fault_sink(), expr.span());
                let read = move |base: &Value, index: Value| {
                    if let Some(faults) = &faults {
                        faults.index(base, &index, graphemes, at);
                    }
                    index_value(base, &index, graphemes)
                };
                if let Some(source) = self.direct_source(base, payload_name) {
                    let mut ic = self.lower_expr(index, payload_name);
                    return Box::new(move |ctx| {
                        let snapshot = ctx.source_snapshot(source).clone();
                        read(snapshot.value(), ic(ctx))
                    });
                }
                let mut bc = self.lower_expr(base, payload_name);
                let mut ic = self.lower_expr(index, payload_name);
                Box::new(move |ctx| read(&bc(ctx), ic(ctx)))
            }
            // A record literal `{ ..spread, k: v }` (RFC-0027 §6): the spread's
            // fields seed the record, then written fields append/override, all
            // keeping declaration order.
            Expr::Record { fields, spread, .. } => {
                let mut spread_c = spread.as_ref().map(|s| self.lower_expr(s, payload_name));
                let mut field_cs: Vec<(Symbol, Lowered)> = fields
                    .iter()
                    .map(|(k, v)| (k.clone(), self.lower_value(v, payload_name)))
                    .collect();
                Box::new(move |ctx| {
                    let mut out: Vec<(Symbol, Value)> = match spread_c.as_mut().map(|c| c(ctx)) {
                        Some(Value::Record(fs)) => fs,
                        _ => Vec::new(),
                    };
                    for (k, c) in &mut field_cs {
                        let v = c(ctx);
                        if let Some(slot) = out.iter_mut().find(|(ek, _)| ek == k) {
                            slot.1 = v;
                        } else {
                            out.push((k.clone(), v));
                        }
                    }
                    Value::Record(out)
                })
            }
            // A `match` was rewritten as the chain it means when the program was
            // resolved; one that reaches here was built without resolving.
            Expr::Match { .. } => Box::new(|_| Value::Unit),
            // `a?.b`: nothing when `a` is, the field otherwise.
            Expr::OptionalMember { base, field, .. } => {
                let mut base_c = self.probing(|s| s.lower_expr(base, payload_name));
                let field = field.clone();
                let graphemes = self.counts_graphemes(expr.span());
                Box::new(move |ctx| match base_c(ctx) {
                    Value::Unit => Value::Unit,
                    value => data_member_owned(value, &field, graphemes),
                })
            }
            Expr::Call { callee, args, .. } => self.lower_call(callee, args, payload_name),
            // RFC-0028 §4: an async call with result arms. Only ever reached
            // through an action, `eval_pure` rejects it first, so by the time
            // it lowers here it is known to be in effect position.
            Expr::ControllerCall {
                call,
                each,
                done,
                ok,
                err,
                latest,
                span,
            } => {
                let Expr::Call {
                    callee,
                    args,
                    span: call_span,
                } = call.as_ref()
                else {
                    return Box::new(|_| Value::Unit);
                };
                let _ = call_span;
                // `api?.load() ok r => …`: a handle is never nothing.
                if let Expr::OptionalMember {
                    base,
                    field,
                    span: at,
                } = callee.as_ref()
                    && self.never_none(base, payload_name).is_some()
                {
                    return self.lower_optional_method(base, field, *at, args, payload_name);
                }
                if let Some(lowered) = self.lower_command_call(
                    callee,
                    args,
                    payload_name,
                    ok.as_ref(),
                    err.as_ref(),
                    *span,
                ) {
                    // A command answers once (RFC-0070 §4): `each`/`done`
                    // would be arms that never run.
                    if each.is_some() || done.is_some() {
                        if let Expr::Member { field, .. } = callee.as_ref() {
                            self.errors.push(CompileError::NotAStream {
                                span: *span,
                                method: field.to_string(),
                            });
                        }
                        return Box::new(|_| Value::Unit);
                    }
                    return lowered;
                }
                self.lower_controller_call(
                    callee,
                    args,
                    payload_name,
                    super::controller::WrittenArms {
                        each: each.as_ref(),
                        done: done.as_ref(),
                        ok: ok.as_ref(),
                        err: err.as_ref(),
                    },
                    *latest,
                    *span,
                )
                .unwrap_or_else(|| {
                    // Arms were written on a receiver that resolves to
                    // something other than a controller. Reported rather
                    // than lowered as a plain call: the arms would never
                    // run, and a result handler that silently never fires
                    // is the worst shape this mistake could take.
                    //
                    // A receiver that resolves to *nothing* is already
                    // covered by the `inject` diagnostic at its
                    // declaration, and saying it twice would point the
                    // developer at the call instead of the cause.
                    if self.receiver_is_bound(callee) {
                        let arms = [("each", each), ("done", done), ("ok", ok), ("err", err)];
                        let written = arms.iter().find(|(_, arm)| arm.is_some());
                        self.errors.push(CompileError::ArmWithoutController {
                            span: *span,
                            arm: written.map_or("ok", |(word, _)| word).into(),
                            method: match callee.as_ref() {
                                Expr::Member { field, .. } => field.to_string(),
                                Expr::Ident(name, _) => name.to_string(),
                                _ => "this".into(),
                            },
                        });
                    }
                    Box::new(|_| Value::Unit)
                })
            }
            Expr::ClassRef(class, _) => {
                let s = format!(".{class}");
                Box::new(move |_| Value::Str(s.clone()))
            }
            // `s.count = 1`, `s.count += 1` and `s.count++` on a store write
            // the signal of that field, which every view reading it follows.
            Expr::Assign { target, .. } | Expr::Postfix { target, .. }
                if self.written_store_field(target).is_some() =>
            {
                let Some(sig) = self.written_store_field(target) else {
                    return Box::new(|_| Value::Unit);
                };
                let saturate = self.saturates(expr.span());
                match expr {
                    Expr::Assign {
                        op, value, span, ..
                    } => {
                        if let Some(noop) = self.refuse_write_here(target, *span) {
                            return noop;
                        }
                        let op = *op;
                        let mut rhs = self.lower_value(value, payload_name);
                        let (faults, at) = (self.faults.clone(), expr.span());
                        Box::new(move |ctx| {
                            let val = rhs(ctx);
                            if RETURNING.with(std::cell::Cell::get) {
                                return Value::Unit;
                            }
                            let new =
                                assigned(op, &ctx.peek_signal(sig), val, saturate, &faults, at);
                            ctx.write_signal(sig, new);
                            Value::Unit
                        })
                    }
                    Expr::Postfix { op, span, .. } => {
                        if let Some(noop) = self.refuse_write_here(target, *span) {
                            return noop;
                        }
                        let op = *op;
                        let (faults, at) = (self.faults.clone(), expr.span());
                        Box::new(move |ctx| {
                            let cur = ctx.peek_signal(sig).as_int().unwrap_or(0);
                            let new = stepped(op, cur, saturate, &faults, at);
                            ctx.write_signal(sig, Value::Int(new));
                            Value::Unit
                        })
                    }
                    _ => Box::new(|_| Value::Unit),
                }
            }
            // `u.score = 10` is `u = { ..u, score: 10 }`.
            Expr::Assign { target, .. } | Expr::Postfix { target, .. }
                if matches!(**target, Expr::Member { .. } | Expr::Index { .. })
                    && self.resolve_theme_target(target).is_none()
                    && expr.field_write().is_some() =>
            {
                match expr.field_write() {
                    Some(whole) => self.lower_expr(&whole, payload_name),
                    None => Box::new(|_| Value::Unit),
                }
            }
            Expr::Postfix { target, op, span } => {
                if let Some(noop) = self.refuse_write_here(target, *span) {
                    return noop;
                }
                if let Ok(sig) = self.resolve_var(target, *span) {
                    let op = *op;
                    let saturate = self.saturates(expr.span());
                    let (faults, at) = (self.faults.clone(), expr.span());
                    Box::new(move |ctx| {
                        let cur = ctx.peek_signal(sig).as_int().unwrap_or(0);
                        let new = stepped(op, cur, saturate, &faults, at);
                        ctx.write_signal(sig, Value::Int(new));
                        Value::Unit
                    })
                } else {
                    Box::new(|_| Value::Unit)
                }
            }
            Expr::Assign {
                target,
                op,
                value,
                span,
            } => {
                if let Some(noop) = self.refuse_write_here(target, *span) {
                    return noop;
                }
                if let Ok(sig) = self.resolve_var(target, *span) {
                    let op = *op;
                    let mut rhs = self.lower_value(value, payload_name);
                    let saturate = self.saturates(expr.span());
                    let (faults, at) = (self.faults.clone(), expr.span());
                    // A `var` of a record type: what arrives is compared with
                    // the type, and the first difference is reported, once
                    // for this assignment.
                    let shape = self.var_types.get(&sig).cloned().map(|ty| {
                        (
                            ty,
                            std::rc::Rc::clone(&self.records),
                            std::rc::Rc::clone(&self.enums),
                            std::rc::Rc::clone(&self.bridge.diagnostics),
                            std::rc::Rc::clone(&self.shapes_told),
                            target_name(target),
                            *span,
                        )
                    });
                    Box::new(move |ctx| {
                        let val = rhs(ctx);
                        // What was being written stopped the action (a
                        // `value as Type` that did not fit): nothing is.
                        if RETURNING.with(std::cell::Cell::get) {
                            return Value::Unit;
                        }
                        let new = assigned(op, &ctx.peek_signal(sig), val, saturate, &faults, at);
                        if let Some((ty, records, enums, diagnostics, told, var, span)) = &shape {
                            let at = (span.start, span.end);
                            if !told.borrow().contains(&at) {
                                if let Some(problem) =
                                    super::shape::difference(&new, ty, records, enums)
                                {
                                    told.borrow_mut().insert(at);
                                    diagnostics.borrow_mut().push(CompileError::ShapeMismatch {
                                        span: *span,
                                        var: var.clone(),
                                        expected: super::shape::written(ty),
                                        problem,
                                    });
                                }
                            }
                        }
                        ctx.write_signal(sig, new);
                        Value::Unit
                    })
                } else {
                    Box::new(|_| Value::Unit)
                }
            }
            // A `style { … }` value (RFC-0016) is consumed structurally, bound
            // via `let` into the style table and spliced by `..` at lower time
            // (see `register_style`/`expand_style_spreads`), never projected as
            // a scalar. Reaching here means it was used where a value was
            // expected, which has no meaning; yield Unit.
            Expr::StyleValue { .. } | Expr::Merge { .. } => Box::new(|_| Value::Unit),
            // `value with anim.*(…)` (RFC-0010): lower to the *target* value.
            // The curve is validated by the checker; the `Motion` runtime that
            // actually drives the on-screen transition lands in the follow-up
            // slice, so for now the target resolves instantly (as it did before
            // any `with` was written), which is a safe, correct fallback.
            Expr::Animated { value, .. } => self.lower_expr(value, payload_name),
            // A keyframe step (RFC-0025) only means anything inside
            // `anim.keyframes(…)`, which is driven at the `eval_pure`
            // chokepoint. Reaching the reactive lowering path means it was
            // written somewhere else; lower to its value, the same inert
            // fallback `Animated` takes.
            #[allow(clippy::match_same_arms)] // a different rule, same fallback
            Expr::KeyframeStep { value, .. } => self.lower_expr(value, payload_name),
            // A callback-prop action block (RFC-0019): lower each statement in
            // order and run them in sequence when the callback fires, returning
            // the last statement's value (`Unit` for the no-op default `{}`).
            // Mutations inside route through the reactive system exactly like any
            // event-handler action, because each `Assign`/`Postfix` statement
            // lowers to a signal write.
            //
            // A `let` holds its value for the statements after it: its name is
            // read through the same stack a lambda's parameters are, pushed
            // when the statement runs and popped when the block ends.
            // `["ada": 36]`: each key with its value; a key written twice keeps
            // the place of the first and the value of the last.
            Expr::MapLit(pairs, _) => {
                let mut lowered: Vec<(Lowered, Lowered)> = pairs
                    .iter()
                    .map(|(k, v)| {
                        (
                            self.lower_expr(k, payload_name),
                            self.lower_expr(v, payload_name),
                        )
                    })
                    .collect();
                Box::new(move |ctx| {
                    let pairs: Vec<(Value, Value)> =
                        lowered.iter_mut().map(|(k, v)| (k(ctx), v(ctx))).collect();
                    Value::Map(crate::interp::collections::MapData::from_pairs(pairs))
                })
            }
            Expr::ForEach {
                var,
                index,
                iter,
                body,
                ..
            } => {
                let mut items = self.lower_expr(iter, payload_name);
                let shadowed = self.lambda_params.len();
                self.lambda_params.push(var.clone());
                if let Some(index) = index {
                    self.lambda_params.push(index.clone());
                }
                let outer = payload_name.filter(|n| *n != var && Some(*n) != index.as_ref());
                let mut run = self.lower_expr(body, outer);
                self.lambda_params.truncate(shadowed);
                let (var, index) = (var.clone(), index.clone());
                Box::new(move |ctx| {
                    let Some(items) = rows_of(items(ctx)) else {
                        return Value::Unit;
                    };
                    let base = LAMBDA_ARGS.with(|args| args.borrow().len());
                    for (at, item) in items.into_iter().enumerate() {
                        LAMBDA_ARGS.with(|args| {
                            let mut args = args.borrow_mut();
                            args.truncate(base);
                            args.push((var.clone(), item));
                            if let Some(index) = &index {
                                args.push((
                                    index.clone(),
                                    Value::Int(i64::try_from(at).unwrap_or(i64::MAX)),
                                ));
                            }
                        });
                        run(ctx);
                        if RETURNING.with(std::cell::Cell::get) {
                            break;
                        }
                    }
                    LAMBDA_ARGS.with(|args| args.borrow_mut().truncate(base));
                    Value::Unit
                })
            }
            // `return`: the action stops where it is written, which only an
            // action has. Anywhere else it would have nothing to stop.
            Expr::Return(span) => {
                if self.bridge.action_depth == 0 {
                    self.errors.push(CompileError::EffectInPureContext {
                        span: *span,
                        context: "a value position".to_string(),
                    });
                    return Box::new(|_| Value::Unit);
                }
                Box::new(|_| {
                    RETURNING.with(|r| r.set(true));
                    Value::Unit
                })
            }
            Expr::Block(stmts, _) => {
                let shadowed = self.lambda_params.len();
                // The lambda's or the handler's own parameter, until a `let`
                // here takes its name: what follows reads the `let`.
                let mut payload_name = payload_name;
                let mut cs: Vec<(Option<Symbol>, Lowered)> = Vec::with_capacity(stmts.len());
                for (i, stmt) in stmts.iter().enumerate() {
                    if let Expr::Let { name, .. } = stmt {
                        // `if let v = xs[i]` asks whether there is a value.
                        let c = if asks_whether(stmt, stmts.get(i + 1)) {
                            self.probing(|s| s.lower_expr(stmt, payload_name))
                        } else {
                            self.lower_expr(stmt, payload_name)
                        };
                        self.lambda_params.push(name.clone());
                        payload_name = payload_name.filter(|n| *n != name);
                        cs.push((Some(name.clone()), c));
                    } else {
                        cs.push((None, self.lower_expr(stmt, payload_name)));
                    }
                }
                self.lambda_params.truncate(shadowed);
                Box::new(move |ctx| {
                    let base = LAMBDA_ARGS.with(|args| args.borrow().len());
                    let mut last = Value::Unit;
                    for (name, c) in &mut cs {
                        let value = c(ctx);
                        if let Some(name) = name {
                            LAMBDA_ARGS.with(|args| args.borrow_mut().push((name.clone(), value)));
                            last = Value::Unit;
                        } else {
                            last = value;
                        }
                        if RETURNING.with(std::cell::Cell::get) {
                            break;
                        }
                    }
                    LAMBDA_ARGS.with(|args| args.borrow_mut().truncate(base));
                    last
                })
            }
            // A `let`'s value. Of a record type, what arrives is compared with
            // the type and the first difference reported, once, as for a
            // `var` of one.
            Expr::Let {
                name,
                ty,
                value,
                span,
            } => {
                let mut compute = self.lower_value(value, payload_name);
                let Some(ty) = ty
                    .clone()
                    .filter(|t| super::shape::names_a_record(t, &self.records))
                else {
                    return compute;
                };
                let records = std::rc::Rc::clone(&self.records);
                let enums = std::rc::Rc::clone(&self.enums);
                let diagnostics = std::rc::Rc::clone(&self.bridge.diagnostics);
                let told = std::rc::Rc::clone(&self.shapes_told);
                let (name, span) = (name.as_str().to_string(), *span);
                Box::new(move |ctx| {
                    let value = compute(ctx);
                    let at = (span.start, span.end);
                    if !told.borrow().contains(&at) {
                        if let Some(problem) =
                            super::shape::difference(&value, &ty, &records, &enums)
                        {
                            told.borrow_mut().insert(at);
                            diagnostics.borrow_mut().push(CompileError::ShapeMismatch {
                                span,
                                var: name.clone(),
                                expected: super::shape::written(&ty),
                                problem,
                            });
                        }
                    }
                    value
                })
            }
            // An `if` statement: only the taken branch runs, so a guard's write
            // and the reads inside the branch not taken never happen.
            Expr::If {
                cond, then, els, ..
            } => {
                let mut cc = self.lower_expr(cond, payload_name);
                let mut tc = self.lower_expr(then, payload_name);
                let mut ec = els.as_deref().map(|e| self.lower_expr(e, payload_name));
                Box::new(move |ctx| {
                    if cc(ctx).as_bool().unwrap_or(false) {
                        tc(ctx)
                    } else {
                        ec.as_mut().map_or(Value::Unit, |ec| ec(ctx))
                    }
                })
            }
            // A `theme.<token>` access (RFC-0022): reads the reactive scheme
            // signal and projects the token's value for the active scheme. Any
            // other member access needs controller metadata (not modeled in
            // Phase 2); lambdas/assignments are actions, not projected values.
            Expr::Member { base, field, span } => {
                // `window.width` and `window.height` (RFC-0067): the reactive
                // read of one of the two signals.
                if let Some(extent) = self.window_extent(expr, payload_name) {
                    return Box::new(move |ctx| ctx.read_signal(extent));
                }
                // `window.safe_insets.<edge>` (RFC-0073 §1): each edge is its
                // own reactive signal. The record on its own is a snapshot.
                if let Some(inset) = self.window_inset(expr, payload_name) {
                    return Box::new(move |ctx| ctx.read_signal(inset));
                }
                if self.is_window_field(expr, "reduced_motion", payload_name) {
                    let reduced = self.reduced_motion_signal();
                    return Box::new(move |ctx| ctx.read_signal(reduced));
                }
                if self.is_window_field(expr, "system_dark", payload_name) {
                    let dark = self.system_dark_signal();
                    return Box::new(move |ctx| ctx.read_signal(dark));
                }
                if self.is_window_field(expr, "focused", payload_name) {
                    let focused = self.window_focused_signal();
                    return Box::new(move |ctx| ctx.read_signal(focused));
                }
                if self.is_window_field(expr, "safe_insets", payload_name) {
                    let [top, left, bottom, right] = self.safe_inset_signals();
                    return Box::new(move |ctx| {
                        Value::Record(vec![
                            (Symbol::intern("top"), ctx.read_signal(top)),
                            (Symbol::intern("left"), ctx.read_signal(left)),
                            (Symbol::intern("bottom"), ctx.read_signal(bottom)),
                            (Symbol::intern("right"), ctx.read_signal(right)),
                        ])
                    });
                }
                if let Some(lowered) = self.lower_enum_case(base, field, payload_name) {
                    return lowered;
                }
                // What a lambda, a `fn` or an event names hides what is
                // injected under the same name: in `xs.find(t => t.id == 1)`
                // the theme is not `t`.
                let hidden = matches!(
                    &**base,
                    Expr::Ident(name, _) if payload_name == Some(name) || self.is_local_param(name)
                );
                if !hidden {
                    if let Some(lowered) = self.lower_theme_member(base, field, *span) {
                        return lowered;
                    }
                    // `s.variant` on an injected context (RFC-0065): the field's
                    // value, read where it is used so a change follows.
                    if let Some(value) = self.context_field(base, field) {
                        return match value {
                            Value::Memo(m) => Box::new(move |ctx| ctx.read_memo(m)),
                            Value::Signal(sig) => Box::new(move |ctx| ctx.read_signal(sig)),
                            value => Box::new(move |_| value.clone()),
                        };
                    }
                }
                // Data member access (RFC-0027 §4/§6): `xs.len` (list length) and
                // `r.field` (record field). Unknown members degrade to `Unit`;
                // the checker reports genuinely unknown ones.
                self.lower_data_member(base, field, *span, payload_name)
            }
            Expr::Lambda { .. } | Expr::Error(_) => Box::new(|_| Value::Unit),
        }
    }

    /// A row's `item.id` or a list's `items.len` needs only the selected
    /// value. Borrow a direct reactive binding, keeping the same dependency
    /// tracking and fault handling as a computed base.
    fn lower_data_member(
        &mut self,
        base: &Expr,
        field: &Symbol,
        at: Span,
        payload_name: Option<&Symbol>,
    ) -> Lowered {
        enum Source {
            Payload,
            Signal(SignalId),
            Memo(crate::interp::reactive::ScopeId),
            Computed(Lowered),
        }
        let mut source = match base {
            Expr::Ident(name, _) if payload_name == Some(name) => Source::Payload,
            Expr::Ident(name, _) if !self.is_local_param(name) => match self.env.lookup(name) {
                Some(Value::Signal(sig)) => Source::Signal(*sig),
                Some(Value::Memo(scope)) => Source::Memo(*scope),
                _ => Source::Computed(self.lower_expr(base, payload_name)),
            },
            _ => Source::Computed(self.lower_expr(base, payload_name)),
        };
        let field = field.clone();
        let graphemes = self.counts_graphemes(at);
        let faults = self.fault_sink();
        Box::new(move |ctx| {
            let before = faults.as_ref().map(Faults::mark);
            let project = |value: &Value| {
                if let (Value::Unit, Some(faults), Some(before)) = (value, &faults, before) {
                    faults.read_of_nothing(field.as_str(), at, before);
                }
                data_member(value, &field, graphemes)
            };
            match &mut source {
                Source::Payload => CURRENT_PAYLOAD.with(|cell| {
                    project(
                        cell.borrow()
                            .as_ref()
                            .or_else(|| ctx.current_item())
                            .unwrap_or(&Value::Unit),
                    )
                }),
                Source::Signal(sig) => project(ctx.read_signal_ref(*sig)),
                Source::Memo(scope) => project(ctx.read_memo_ref(*scope)),
                Source::Computed(run) => {
                    let value = run(ctx);
                    if let (Value::Unit, Some(faults), Some(before)) = (&value, &faults, before) {
                        faults.read_of_nothing(field.as_str(), at, before);
                    }
                    data_member_owned(value, &field, graphemes)
                }
            }
        })
    }

    /// Whether `name` is the built-in `window` (RFC-0067): nothing the view
    /// binds is called that.
    fn is_builtin_window(&self, name: &Symbol, payload_name: Option<&Symbol>) -> bool {
        name.as_str() == "window"
            && payload_name != Some(name)
            && !self.is_local_param(name)
            && self.env.lookup(name).is_none()
            && !self.consts.contains_key(name)
    }

    /// The signals behind `window`, made on the first read with the viewport
    /// being rendered at (RFC-0067).
    fn window_signals(&mut self) -> (SignalId, SignalId) {
        // RFC-0068 §4: inside a `Window`, the size of that window.
        if let Some(pair) = self.enclosing_window() {
            return pair;
        }
        if let Some(pair) = self.window {
            return pair;
        }
        let (w, h) = self.viewport;
        let pair = (
            self.ctx.create_signal(Value::Float(f64::from(w))),
            self.ctx.create_signal(Value::Float(f64::from(h))),
        );
        self.window = Some(pair);
        pair
    }

    /// The signal `window.width` or `window.height` reads, or `None` when
    /// `expr` is not one of the two (RFC-0067).
    fn window_extent(&mut self, expr: &Expr, payload_name: Option<&Symbol>) -> Option<SignalId> {
        let Expr::Member { base, field, .. } = expr else {
            return None;
        };
        let Expr::Ident(name, _) = base.as_ref() else {
            return None;
        };
        if !matches!(field.as_str(), "width" | "height")
            || !self.is_builtin_window(name, payload_name)
        {
            return None;
        }
        let (w, h) = self.window_signals();
        Some(if field.as_str() == "width" { w } else { h })
    }

    /// Whether `expr` is `window.<wanted>`, of the built-in `window`.
    fn is_window_field(&self, expr: &Expr, wanted: &str, payload_name: Option<&Symbol>) -> bool {
        let Expr::Member { base, field, .. } = expr else {
            return false;
        };
        let Expr::Ident(name, _) = base.as_ref() else {
            return false;
        };
        field.as_str() == wanted && self.is_builtin_window(name, payload_name)
    }

    /// The signal `window.reduced_motion` reads, made on the first read.
    fn reduced_motion_signal(&mut self) -> SignalId {
        if let Some(signal) = self.reduced_motion_signal {
            return signal;
        }
        let signal = self.ctx.create_signal(Value::Bool(self.reduced_motion));
        self.reduced_motion_signal = Some(signal);
        signal
    }

    /// The signal `window.system_dark` reads, made on the first read.
    fn system_dark_signal(&mut self) -> SignalId {
        if let Some(signal) = self.system_dark_signal {
            return signal;
        }
        let signal = self.ctx.create_signal(Value::Bool(self.system_dark));
        self.system_dark_signal = Some(signal);
        signal
    }

    /// The signal `window.focused` reads, made on the first read.
    fn window_focused_signal(&mut self) -> SignalId {
        if let Some(signal) = self.window_focused_signal {
            return signal;
        }
        let signal = self.ctx.create_signal(Value::Bool(!self.window_away));
        self.window_focused_signal = Some(signal);
        signal
    }

    /// The signal `window.safe_insets.<edge>` reads, or `None` when `expr` is
    /// not one (RFC-0073 §1).
    fn window_inset(&mut self, expr: &Expr, payload_name: Option<&Symbol>) -> Option<SignalId> {
        let Expr::Member { base, field, .. } = expr else {
            return None;
        };
        if !self.is_window_field(base, "safe_insets", payload_name) {
            return None;
        }
        let index = match field.as_str() {
            "top" => 0,
            "left" => 1,
            "bottom" => 2,
            "right" => 3,
            _ => return None,
        };
        Some(self.safe_inset_signals()[index])
    }

    /// The four signals behind `window.safe_insets` of the window being
    /// lowered, in `top, left, bottom, right` order, made on first read for the
    /// implicit window (RFC-0073 §1).
    fn safe_inset_signals(&mut self) -> [SignalId; 4] {
        if let Some(signals) = self.enclosing_safe_insets() {
            return signals;
        }
        if let Some(signals) = self.safe_insets {
            return signals;
        }
        let value = self.safe_insets_value;
        let signals = [
            Value::Float(f64::from(value.top)),
            Value::Float(f64::from(value.left)),
            Value::Float(f64::from(value.bottom)),
            Value::Float(f64::from(value.right)),
        ]
        .map(|v| self.ctx.create_signal(v));
        self.safe_insets = Some(signals);
        signals
    }

    /// A comparison of `window.width` or `window.height` with a bare name
    /// nothing binds: the name is a breakpoint of `[theme.breakpoints]`, as
    /// after `on width >=` (RFC-0067). One that is not declared is
    /// `UnknownBreakpoint`, and the comparison is false, as a block with an
    /// undeclared breakpoint never applies.
    fn lower_window_comparison(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        payload_name: Option<&Symbol>,
    ) -> Option<Lowered> {
        if !matches!(
            op,
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne
        ) {
            return None;
        }
        let unbound = |this: &Self, e: &Expr| match e {
            Expr::Ident(n, span)
                if !matches!(n.as_str(), "true" | "false" | "none")
                    && payload_name != Some(n)
                    && !this.is_local_param(n)
                    && this.env.lookup(n).is_none()
                    && !this.consts.contains_key(n) =>
            {
                Some((n.clone(), *span))
            }
            _ => None,
        };
        let is_extent = |this: &mut Self, e: &Expr| this.window_extent(e, payload_name).is_some();
        let (extent, (name, span), flipped) =
            if is_extent(self, lhs) && unbound(self, rhs).is_some() {
                (lhs, unbound(self, rhs)?, false)
            } else if is_extent(self, rhs) && unbound(self, lhs).is_some() {
                (rhs, unbound(self, lhs)?, true)
            } else {
                return None;
            };
        let Some(px) = self.theme.breakpoint(name.as_str()) else {
            let already = self.errors.iter().any(
                |e| matches!(e, CompileError::UnknownBreakpoint { span: s, .. } if *s == span),
            );
            if !already {
                let names = self.theme.breakpoint_names();
                self.errors.push(CompileError::UnknownBreakpoint {
                    span,
                    name: name.as_str().to_string(),
                    hint: crate::util::closest_match(
                        name.as_str(),
                        names.iter().map(String::as_str),
                    )
                    .map(str::to_string),
                });
            }
            return Some(Box::new(|_| Value::Bool(false)));
        };
        let mut read = self.lower_expr(extent, payload_name);
        let px = Value::Float(f64::from(px));
        Some(Box::new(move |ctx| {
            let extent = read(ctx);
            if flipped {
                eval_binary(op, px.clone(), extent)
            } else {
                eval_binary(op, extent, px.clone())
            }
        }))
    }

    /// Brings `window.width` and `window.height` up to the viewport this frame
    /// is rendered at (RFC-0067), and pulls, so a `when` that reads them is
    /// reconciled in the frame the window changed in. Nothing when no program
    /// has read `window`, and nothing when the size is the same.
    pub(super) fn sync_window(&mut self) {
        let Some((w, h)) = self.window else {
            return;
        };
        let (vw, vh) = self.viewport;
        let mut changed = false;
        for (sig, now) in [(w, vw), (h, vh)] {
            let now = Value::Float(f64::from(now));
            if self.ctx.peek_signal(sig) != now {
                self.ctx.write_signal(sig, now);
                changed = true;
            }
        }
        if changed {
            let epoch = self.ctx.begin_tick();
            self.ctx.pull(epoch);
        }
    }

    /// `Enum.case` (RFC-0055): the case's name as text. `None` when `base` is
    /// not an enum of the program or something in scope hides its name. A case
    /// the enum lacks is `Unit`, and `byard check` has told it.
    fn lower_enum_case(
        &self,
        base: &Expr,
        field: &Symbol,
        payload_name: Option<&Symbol>,
    ) -> Option<Lowered> {
        let Expr::Ident(name, _) = base else {
            return None;
        };
        let decl = self.enums.get(name)?;
        if payload_name == Some(name)
            || self.is_local_param(name)
            || self.env.lookup(name).is_some()
        {
            return None;
        }
        if decl.cases.iter().any(|(c, _)| c == field) {
            let text = field.as_str().to_string();
            Some(Box::new(move |_| Value::Str(text.clone())))
        } else {
            Some(Box::new(|_| Value::Unit))
        }
    }

    /// Lowers a `theme.<field>` access to a reactive projection (RFC-0022 §1),
    /// or returns `None` when `base` does not resolve to an injected
    /// [`Value::Theme`] (leaving the caller to fall back to `Unit`).
    ///
    /// The returned closure reads the active-scheme signal *tracked*, so any
    /// binding that projects a token re-runs when the scheme flips. Token data
    /// is resolved once, here, and captured by value, the closure never borrows
    /// the interpreter.
    fn lower_theme_member(&mut self, base: &Expr, field: &Symbol, span: Span) -> Option<Lowered> {
        let Expr::Ident(base_name, _) = base else {
            return None;
        };
        let sig = match self.env.lookup(base_name) {
            Some(Value::Theme(sig)) => *sig,
            _ => return None,
        };
        let f = field.as_str();

        // Reserved reactive members: the scheme flag itself.
        if f == "dark" {
            return Some(Box::new(move |ctx| ctx.read_signal(sig)));
        }
        if f == "mode" {
            return Some(Box::new(move |ctx| {
                let dark = ctx.read_signal(sig).as_bool().unwrap_or(false);
                Value::Str(if dark { "dark" } else { "light" }.to_string())
            }));
        }

        if let ("lightColors" | "darkColors", Some([light, dark])) = (f, self.theme_colors) {
            let put = if f == "darkColors" { dark } else { light };
            return Some(Box::new(move |ctx| ctx.read_signal(put)));
        }

        // Color tokens differ per scheme → capture both declared values.
        let own = self.declared_color(f);
        if own.iter().any(Option::is_some) {
            let mix_sig = self.theme_mix;
            let painted = std::rc::Rc::clone(&self.theme_painted);
            let token = Symbol::intern(f);
            return Some(Box::new(move |ctx| {
                let dark = ctx.read_signal(sig).as_bool().unwrap_or(false);
                // RFC-0016 animated token transitions: while a fade is under
                // way the token reads a blend from the look it is leaving.
                #[allow(clippy::cast_possible_truncation)]
                let mix = match mix_sig.map(|m| ctx.read_signal(m)) {
                    Some(Value::Float(m)) => m as f32,
                    _ => 1.0,
                };
                Value::Int(painted.borrow().color(&token, own, dark, mix).unwrap_or(0))
            }));
        }

        // Typography tokens: project the size (the current `typo:`/`size:`
        // pipeline is size-only; weight/family land with font byte-loading).
        if let Some(size) = self.theme.typo_size(f) {
            #[allow(clippy::cast_possible_truncation)]
            let size = size as i64;
            // Still read the signal so the binding is theme-scoped and re-runs on
            // a scheme flip (typography can differ per scheme in future themes).
            return Some(Box::new(move |ctx| {
                let _ = ctx.read_signal(sig);
                Value::Int(size)
            }));
        }

        // Shape (corner-radius) tokens. A uniform one reads as its radius; one
        // with a radius per corner reads as the positional quad a `radius:`
        // takes, so `radius: t.ticket` is the same as writing the four out.
        if let Some(shape) = self.theme.shape(f) {
            #[allow(clippy::cast_possible_truncation)]
            let value = match shape {
                crate::interp::theme::ShapeToken::Uniform(radius) => {
                    Value::Int(radius.round() as i64)
                }
                crate::interp::theme::ShapeToken::Corners(corners) => Value::Tuple(
                    corners
                        .iter()
                        .map(|r| (None, Value::Int(r.round() as i64)))
                        .collect(),
                ),
            };
            return Some(Box::new(move |ctx| {
                let _ = ctx.read_signal(sig);
                value.clone()
            }));
        }

        // Motion tokens (RFC-0053). A duration reads as its milliseconds, so
        // `delay: t.durationShort2` works; a spring is a whole curve, which
        // only follows `with`.
        match self.theme.motion(f) {
            Some(crate::interp::theme::MotionToken::Duration(ms)) => {
                return Some(Box::new(move |_| Value::Int(i64::from(ms))));
            }
            Some(token @ crate::interp::theme::MotionToken::Spring { .. }) => {
                self.errors.push(CompileError::InvalidAnimation {
                    span,
                    message: format!(
                        "`{f}` is {}, a curve: it goes after `with`, as in `x with {base}.{f}`",
                        token.describe(),
                        base = base_name
                    ),
                });
                return Some(Box::new(|_| Value::Unit));
            }
            None => {}
        }

        // A member of a theme that names no known token is a hard error.
        self.errors.push(CompileError::UnknownThemeToken {
            span,
            field: f.to_string(),
            theme: self.theme.name.clone(),
            declared_by: self.theme.unapplied_token_owner(f).map(str::to_string),
            extends: self.theme.extended().map(str::to_string),
        });
        Some(Box::new(|_| Value::Unit))
    }

    /// For `x == none` / `x != none` where `x` names a parameter bound in this
    /// instance, or a field of an injected context: whether it was given,
    /// when that is known as the view is instantiated, else the value to read.
    fn none_test<'e>(&self, lhs: &'e Expr, rhs: &'e Expr) -> Option<NoneTest<'e>> {
        let is_none = |e: &Expr| {
            matches!(e, Expr::Ident(n, _) if n.as_str() == "none")
                && self.env.lookup(&Symbol::intern("none")).is_none()
        };
        let other = match (is_none(lhs), is_none(rhs)) {
            (false, true) => lhs,
            (true, false) => rhs,
            _ => return None,
        };
        let value = match other {
            Expr::Ident(name, _) => {
                if self.is_local_param(name) {
                    return None;
                }
                self.env.lookup(name)?.clone()
            }
            Expr::Member { base, field, .. } => self.context_field(base, field)?,
            _ => return None,
        };
        Some(match value {
            // A computation: only reading it says.
            Value::Memo(_) | Value::Signal(_) => NoneTest::Read(other),
            value => NoneTest::Static(!matches!(value, Value::Unit)),
        })
    }

    /// One arm of a `?:`: the word `none` is nothing when the view binds no
    /// name `none` of its own, anything else lowers as an expression.
    fn lower_ternary_arm(&mut self, arm: &Expr, payload_name: Option<&Symbol>) -> Lowered {
        self.lower_value(arm, payload_name)
    }

    /// Whether `expr` is the word `none` and nothing of the program's own is
    /// called that: then it is nothing, not the text "none" it reads as in an
    /// attribute.
    pub(super) fn is_none_word(&self, expr: &Expr) -> bool {
        matches!(expr, Expr::Ident(n, _) if n.as_str() == "none")
            && self.env.lookup(&Symbol::intern("none")).is_none()
            && !self.is_local_param(&Symbol::intern("none"))
            && !self.consts.contains_key(&Symbol::intern("none"))
    }

    /// [`Self::lower_expr`] for a value that may be nothing: where a `var`, a
    /// `let`, an arm, a field or what is written to one is the word `none`, it
    /// is nothing.
    pub(super) fn lower_value(&mut self, expr: &Expr, payload_name: Option<&Symbol>) -> Lowered {
        if self.is_none_word(expr) {
            return Box::new(|_| Value::Unit);
        }
        self.lower_expr(expr, payload_name)
    }

    fn stack_argument(name: Symbol) -> Lowered {
        Box::new(move |_| {
            LAMBDA_ARGS.with(|args| {
                args.borrow()
                    .iter()
                    .rev()
                    .find(|(n, _)| *n == name)
                    .map_or(Value::Unit, |(_, v)| v.clone())
            })
        })
    }

    fn lower_ident(&self, name: &Symbol, payload_name: Option<&Symbol>) -> Lowered {
        if let Some(pname) = payload_name {
            if pname == name {
                return Box::new(move |ctx| {
                    CURRENT_PAYLOAD.with(|cell| {
                        cell.borrow()
                            .as_ref()
                            .or_else(|| ctx.current_item())
                            .cloned()
                            .unwrap_or(Value::Unit)
                    })
                });
            }
        }
        // After the single-parameter slot, so a nested `map(x => …)` inside a
        // `reduce(…, (acc, x) => …)` reads its own `x`, the innermost binding.
        if self.lambda_params.contains(name) {
            return Self::stack_argument(name.clone());
        }
        if let Some(slot) = self.fn_params.iter().rposition(|p| p == name) {
            return Box::new(move |_| super::fn_cache::read_arg(slot));
        }
        match name.as_str() {
            "true" => return Box::new(|_| Value::Bool(true)),
            "false" => return Box::new(|_| Value::Bool(false)),
            _ => {}
        }
        match self.env.lookup(name) {
            Some(Value::Signal(sig)) => {
                let sig = *sig;
                Box::new(move |ctx| ctx.read_signal(sig))
            }
            Some(Value::Memo(scope)) => {
                let m = *scope;
                Box::new(move |ctx| ctx.read_memo(m))
            }
            Some(v) => {
                let v = v.clone();
                Box::new(move |_| v.clone())
            }
            // A top-level constant (RFC-0055): its value, computed when the
            // program loaded. Anything the view binds is found first.
            None if self.consts.contains_key(name) => {
                let value = self.consts[name].clone();
                Box::new(move |_| value.clone())
            }
            // An unresolved identifier is treated as an enum/style token
            // (e.g. `center`, `cover`); intrinsics validate it.
            None => {
                let token = name.as_str().to_string();
                Box::new(move |_| Value::Str(token.clone()))
            }
        }
    }

    fn lower_strlit(
        &mut self,
        parts: &[StrPart],
        span: Span,
        payload_name: Option<&Symbol>,
    ) -> Lowered {
        enum Part {
            Text(String),
            Interp(Lowered, Option<NumFormat>),
        }
        let shows_collections = self.counts_graphemes(span);
        let mut lowered: Vec<Part> = parts
            .iter()
            .map(|p| match p {
                StrPart::Text(t) => Part::Text(t.clone()),
                StrPart::Interp(e, spec) => Part::Interp(self.lower_expr(e, payload_name), *spec),
            })
            .collect();
        Box::new(move |ctx| {
            let mut s = String::new();
            for part in &mut lowered {
                match part {
                    Part::Text(t) => s.push_str(t),
                    Part::Interp(c, None) => {
                        let value = c(ctx);
                        if shows_collections {
                            s.push_str(&value.shown());
                        } else {
                            s.push_str(&format_scalar(&value));
                        }
                    }
                    Part::Interp(c, Some(spec)) => s.push_str(&format_spec(&c(ctx), *spec)),
                }
            }
            Value::Str(s)
        })
    }

    pub(super) fn lower_call(
        &mut self,
        callee: &Expr,
        args: &[crate::parser::ast::Arg],
        payload_name: Option<&Symbol>,
    ) -> Lowered {
        // `x?.trim()`: nothing when `x` is, its method otherwise.
        if let Expr::OptionalMember { base, field, span } = callee {
            return self.lower_optional_method(base, field, *span, args, payload_name);
        }
        // What a text shows of a `Color`, a `Duration` or an `Angle`, and the
        // decimal an `Int` is where arithmetic is of a `Float`: written in by
        // the pass after the checks.
        if let Expr::Ident(name, _) = callee {
            if matches!(
                name.as_str(),
                "__color" | "__duration" | "__angle" | "__float" | "__whole"
            ) {
                let Some(first) = args.first() else {
                    return Box::new(|_| Value::Unit);
                };
                let mut value = self.lower_expr(&first.value, payload_name);
                let which = name.clone();
                if which.as_str() == "__float" {
                    return Box::new(move |ctx| decimal(value(ctx)));
                }
                // A length of time is a whole number of milliseconds.
                if which.as_str() == "__whole" {
                    return Box::new(move |ctx| match value(ctx) {
                        Value::Float(ms) => float_to_int(ms.round()),
                        other => other,
                    });
                }
                return Box::new(move |ctx| {
                    Value::Str(match (which.as_str(), value(ctx)) {
                        ("__color", Value::Int(n)) => shown_color(n),
                        ("__duration", Value::Int(ms)) => format!("{ms}ms"),
                        ("__angle", angle) => match decimal(angle) {
                            Value::Float(rad) => shown_angle(rad),
                            other => other.to_text(),
                        },
                        (_, other) => other.to_text(),
                    })
                });
            }
        }
        // `Set([1, 2])`: the items of a list, each once; `Set()` has none.
        if let Expr::Ident(name, _) = callee {
            if name.as_str() == "Set"
                && self.env.lookup(name).is_none()
                && !self.is_local_param(name)
            {
                let mut list = args
                    .first()
                    .map(|a| self.lower_expr(&a.value, payload_name));
                return Box::new(move |ctx| {
                    let items = match list.as_mut().map(|l| l(ctx)) {
                        Some(Value::List(xs)) => xs,
                        _ => Vec::new(),
                    };
                    Value::Set(crate::interp::collections::SetData::from_items(items))
                });
            }
        }
        // RFC-0026 `navigate`/`back`/`replace`. Contextual: the names are only
        // special when their first argument really is a navigation container's
        // `var`, so nothing stops an app binding them for its own purposes.
        if let Some(lowered) = self.lower_nav_action(callee, args, payload_name) {
            return lowered;
        }
        // `s.place(…)`: a callback an injected context carries (RFC-0065). One
        // the provider did not give does nothing, like an `Fn` left out.
        if let Expr::Member { base, field, span } = callee {
            match self.context_field(base, field) {
                Some(Value::Fn(id)) => {
                    if let Some(lowered) = self.inline_fn_call(id, field, *span, args, payload_name)
                    {
                        return lowered;
                    }
                }
                Some(Value::Unit) => return Box::new(|_| Value::Unit),
                _ => {}
            }
        }
        // `untrack(expr)`, the reserved escape hatch (D2).
        if let Expr::Ident(name, _) = callee {
            if name.as_str() == "untrack" {
                if let Some(arg) = args.first() {
                    let mut inner = self.lower_expr(&arg.value, payload_name);
                    return Box::new(move |ctx| untrack(|| inner(ctx)));
                }
            }
            // A zero-arg call to a `fn`/`let` memo reads that memo.
            if let Some(Value::Memo(scope)) = self.env.lookup(name) {
                let m = *scope;
                return Box::new(move |ctx| ctx.read_memo(m));
            }
            // Parameterized fn call *or* callback-prop invocation
            // (RFC-0019 §3): inline the body with args bound as memos. For a
            // callback, the body is the *caller's* action block, still resolved
            // here, where the caller's `var`s remain live below the callee frame
            // in the shared flat env, so `count++` routes to the caller's signal.
            // A top-level function, when nothing in the view has the name.
            if self.env.lookup(name).is_none() {
                if let Some(&id) = self.top_fns.get(name) {
                    return self.inline_top_fn(name, id, callee.span(), args, payload_name);
                }
            }
            if let Some(Value::Fn(id)) = self.env.lookup(name).cloned() {
                if let Some(lowered) =
                    self.inline_fn_call(id, name, callee.span(), args, payload_name)
                {
                    return lowered;
                }
            }
        }
        // `now()` and `nowUtc()` (RFC-0049): the language's own, found last, so
        // a program's own `now` is the one it meant.
        if let Expr::Ident(name, _) = callee {
            if matches!(name.as_str(), "now" | "nowUtc")
                && self.env.lookup(name).is_none()
                && !self.top_fns.contains_key(name)
            {
                return self.lower_clock_read(name, callee.span());
            }
        }
        // A call on an element's `as` name: a native view's command
        // (RFC-0070 §4), checked against the view's declaration. Before the
        // collection methods, which answer to a method name alone: `add` is
        // both a `Set`'s and a command's, and the receiver decides. A name
        // bound as a value is not an element, which is what keeps
        // `xs.add(x)` the `Set` method.
        if let Some(lowered) =
            self.lower_command_call(callee, args, payload_name, None, None, callee.span())
        {
            return lowered;
        }
        // Collection method calls (RFC-0027 §4): `xs.push(v)`, `.removeAt(i)`,
        // `.contains(v)`, `.map(f)`, `.filter(f)`, each pure and value-returning.
        if let Expr::Member { base, field, .. } = callee {
            if let Some(lowered) = self.lower_collection_method(base, field, args, payload_name) {
                return lowered;
            }
        }
        // A call on an injected controller handle with no arms: fire-and-forget
        // (RFC-0028 §4). It takes the *same* lowering as the arm-bearing form,
        // so whether anyone reads the answer cannot change what the call does.
        if let Some(lowered) = self.lower_controller_call(
            callee,
            args,
            payload_name,
            super::controller::WrittenArms::default(),
            false,
            callee.span(),
        ) {
            return lowered;
        }
        Box::new(|_| Value::Unit)
    }

    /// Keep a function argument as an AST and its lexical bindings. A stack
    /// parameter needs a private slot too: the callee may reuse its name.
    fn function_argument(
        &mut self,
        expr: &Expr,
        callee: AstId,
        index: usize,
        payload: Option<&Symbol>,
        given: &mut Vec<(Symbol, Lowered)>,
    ) -> Option<Value> {
        let Type::Function {
            params: types, ret, ..
        } = self.fn_types.get(&callee.0)?.get(index)?.as_ref()?
        else {
            return None;
        };
        let (params, body) = match expr {
            Expr::Lambda { params, body, .. } => (params.clone(), body.as_ref().clone()),
            Expr::Ident(name, _) => match self.env.lookup(name) {
                Some(Value::Fn(id)) => {
                    let (params, body, origin) = self.fn_table.get(id.0 as usize)?;
                    // Forwarding a closure keeps its original captures.
                    if !matches!(origin, super::FnOrigin::Action { .. }) {
                        return Some(Value::Fn(*id));
                    }
                    (params.clone(), body.clone())
                }
                Some(Value::Memo(scope)) => return Some(Value::Memo(*scope)),
                None => return self.top_fns.get(name).copied().map(Value::Fn),
                _ => return None,
            },
            _ => return None,
        };
        let ret = ret.as_ref().map(|ret| ret.as_ref().clone());
        let types = types.iter().cloned().map(Some).collect();
        // The entry is kept before it is whole: its id names the slots.
        let id = self.keep_fn((params, body, super::FnOrigin::Function));
        let mut slots = Vec::new();
        if matches!(expr, Expr::Lambda { .. }) {
            // Capture stack-bound names (lambda params, payload, and shared fn
            // params) from the caller's frame before the callee pushes its own.
            for name in self
                .lambda_params
                .iter()
                .chain(payload)
                .chain(self.fn_params.iter())
            {
                if self.fn_table[id.0 as usize].0.contains(name)
                    || slots.iter().any(|(n, _)| n == name)
                {
                    continue;
                }
                let slot = Symbol::intern(&format!("$capture{}.{}", id.0, name.as_str()));
                given.push((slot.clone(), self.lower_ident(name, payload)));
                slots.push((name.clone(), slot));
            }
        }
        let captured = self.env.capture(self.env.len());
        self.fn_table[id.0 as usize].2 = super::FnOrigin::Argument(captured, slots);
        if let Some(ret) = ret {
            self.fn_rets.insert(id.0, ret);
        }
        self.fn_types.insert(id.0, types);
        Some(Value::Fn(id))
    }

    /// Lowers a call to the callback, `fn`, or function argument `id`
    /// (RFC-0019 §3): shares one compiled body per `fn_table` entry when it
    /// does not depend on the call site, and inlines otherwise. `None` when
    /// `id` names nothing.
    fn inline_fn_call(
        &mut self,
        id: crate::interp::env::AstId,
        name: &Symbol,
        callee_span: Span,
        args: &[crate::parser::ast::Arg],
        payload_name: Option<&Symbol>,
    ) -> Option<Lowered> {
        if (id.0 as usize) >= self.fn_table.len() {
            return None;
        }
        let (params, body, origin) = self.fn_table[id.0 as usize].clone();
        let is_callback = matches!(origin, super::FnOrigin::Callback(_));
        if self.inlining_ids.contains(&id.0) {
            self.errors.push(CompileError::RecursiveFunction {
                span: callee_span,
                name: name.as_str().to_string(),
            });
            return Some(Box::new(|_| Value::Unit));
        }
        // A callback invoked with the wrong arity is a hard error
        // (RFC-0019 §4); a plain `fn` keeps the historical lenient
        // zip (extra args ignored, missing bound to nothing).
        let mut arity_error = false;
        if is_callback && params.len() != args.len() {
            arity_error = true;
            self.errors.push(CompileError::CallbackArityMismatch {
                span: callee_span,
                name: name.as_str().to_string(),
                expected: params.len(),
                found: args.len(),
            });
        }
        // Each argument is evaluated once, when the call runs, and
        // its value bound to the parameter: a write the body makes
        // must not change what a later read of the parameter
        // sees (`on_x(items[0])` then `items = ...`). The argument
        // is lowered here, in the caller's names, whatever the
        // body is lowered among.
        let defaults = self.fn_defaults.get(&id.0).cloned().unwrap_or_default();
        let default_of = |i: usize| defaults.get(i).cloned().flatten();
        let ordered = in_parameter_order(&params, args);
        let missing = ordered
            .iter()
            .enumerate()
            .any(|(i, a)| a.is_none() && default_of(i).is_none());
        if !is_callback && (args.len() > params.len() || missing) {
            arity_error = true;
            self.errors.push(CompileError::ArityMismatch {
                span: callee_span,
                name: name.as_str().to_string(),
                expected: params.len(),
                found: args.len(),
            });
        }
        let mut arg_cs: Vec<Option<Lowered>> = Vec::with_capacity(params.len());
        let mut functions: Vec<(Symbol, Value)> = Vec::new();
        let mut captured_slots: Vec<(Symbol, Lowered)> = Vec::new();
        let mut fn_arg_indices = vec![false; params.len()];
        for (i, (param, arg)) in params.iter().zip(ordered).enumerate() {
            let Some(arg) = arg else {
                arg_cs.push(None);
                continue;
            };
            if let Some(value) =
                self.function_argument(&arg.value, id, i, payload_name, &mut captured_slots)
            {
                functions.push((param.clone(), value));
                fn_arg_indices[i] = true;
                arg_cs.push(None);
                continue;
            }
            let lowered = self.lower_value(&arg.value, payload_name);
            let lowered = super::coerced_arg(self.fn_types.get(&id.0), i, lowered);
            arg_cs.push(Some(lowered));
        }

        let has_fn_param = self.fn_types.get(&id.0).is_some_and(|types| {
            types
                .iter()
                .any(|ty| matches!(ty, Some(Type::Function { .. })))
        });
        // A `fn`'s body is pure whatever calls it (RFC-0049 §3).
        let pure = self.pure_fns.contains(&id.0);
        // Keep inlining when:
        // - `arity_error` (malformed call; preserve historical fallback),
        // - `has_fn_param` or `FnOrigin::Argument` (function-typed parameters
        //   bind a callable in `self.env` while lowering the callee body, and
        //   arguments carry per-call captured `LAMBDA_ARGS` slots),
        // - `self.probing > 0` (`??` / `== none` suppresses runtime faults via
        //   `fault_sink()`, which differs from normal call sites),
        // - `!pure && self.pure_depth > 0` (a named action called inside a pure
        //   `fn`, where `pure_depth` suppresses clock reads),
        // - body/defaults contain call-site-dependent forms (`ControllerCall`,
        //   `window`/`screens`, or non-pure clock reads).
        let shareable = !arity_error
            && !has_fn_param
            && !matches!(origin, super::FnOrigin::Argument(..))
            && self.probing == 0
            && (pure || self.pure_depth == 0)
            && super::fn_cache::is_shareable(&body, &params, pure)
            && defaults.iter().enumerate().all(|(i, d)| {
                d.as_ref()
                    .is_none_or(|e| super::fn_cache::is_shareable(e, &params[..i], pure))
            });
        if shareable {
            let action_flag = (super::fn_cache::has_action_check(&body)
                || defaults
                    .iter()
                    .flatten()
                    .any(super::fn_cache::has_action_check))
            .then_some(self.bridge.action_depth > 0);
            if let Some(shared) = self.fn_cache.get(id.0) {
                let matches_site = {
                    let s = shared.borrow();
                    s.in_action == action_flag
                        && (is_callback
                            || s.free_env.iter().all(|(n, expected)| {
                                payload_name != Some(n)
                                    && !self.is_local_param(n)
                                    && self.env.lookup(n) == expected.as_ref()
                            }))
                };
                if matches_site {
                    return Some(super::fn_cache::call_shared(shared, arg_cs));
                }
            } else {
                let mut free_names = Vec::new();
                for (i, d) in defaults.iter().enumerate() {
                    if let Some(expr) = d {
                        let mut bound = params[..i].to_vec();
                        super::fn_cache::collect_free_names(expr, &mut bound, &mut free_names);
                    }
                }
                let mut bound = params.clone();
                super::fn_cache::collect_free_names(&body, &mut bound, &mut free_names);
                if let Some(free_env) =
                    self.resolve_shareable_free_env(&origin, &free_names, payload_name)
                {
                    let shared = self.lower_shared_fn_call(
                        id,
                        &params,
                        &defaults,
                        &body,
                        &origin,
                        free_env,
                        pure,
                        action_flag,
                    );
                    return Some(super::fn_cache::call_shared(shared, arg_cs));
                }
            }
        }

        let mut arg_pairs = captured_slots;
        let mut unfilled: Vec<usize> = Vec::new();
        for (i, (param, arg)) in params.iter().zip(arg_cs).enumerate() {
            if let Some(lowered) = arg {
                arg_pairs.push((param.clone(), lowered));
            } else if !fn_arg_indices[i] {
                unfilled.push(i);
            }
        }
        // A callback's body is lowered where it was written, among
        // the names visible there: its own parameters, the
        // caller's `var`s and `let`s, and nothing the view that
        // runs it declares. The names of the lambdas this call
        // sits in are the running view's too.
        self.pure_depth += u32::from(pure);
        self.inlining_ids.push(id.0);
        // A parameter the call leaves out takes its default, lowered where
        // the body is, among the parameters, and worked out after the
        // arguments the call gives.
        let mut filled: Vec<(Symbol, Lowered)> = Vec::new();
        let captured = match &origin {
            super::FnOrigin::Function => {
                self.inlining.push(name.clone());
                Some(super::env::Captured::default())
            }
            super::FnOrigin::Callback(env) | super::FnOrigin::Argument(env, _) => Some(env.clone()),
            super::FnOrigin::Action { .. } => None,
        };
        let frame = captured.map(|env| {
            (
                self.env.enter_closure(env),
                std::mem::take(&mut self.lambda_params),
                std::mem::take(&mut self.inlined_params),
            )
        });
        let outer_fn_params = std::mem::take(&mut self.fn_params);
        let mark = self.lambda_params.len();
        let base = self.env.len();
        for (param, value) in functions {
            self.env.push(param, value);
        }
        if let super::FnOrigin::Argument(_, slots) = &origin {
            for (name, slot) in slots {
                arg_pairs.push((name.clone(), Self::stack_argument(slot.clone())));
                self.lambda_params.push(name.clone());
            }
        }
        self.lambda_params.extend(params.iter().cloned());
        let own = payload_name.filter(|n| frame.is_none() && !params.contains(n));
        for &i in &unfilled {
            if let Some(default) = default_of(i) {
                let lowered = self.lower_value(&default, own);
                let lowered = super::coerced_arg(self.fn_types.get(&id.0), i, lowered);
                filled.push((params[i].clone(), lowered));
            }
        }
        // Arguments belong to the caller. Only the action body starts
        // calls in the instance and row where the action was defined.
        let caller = (self.cur_inst, self.anim_slot.row);
        if let super::FnOrigin::Action { inst, row } = origin {
            (self.cur_inst, self.anim_slot.row) = (inst, row);
        }
        let body_lowered = self.lower_value(&body, own);
        (self.cur_inst, self.anim_slot.row) = caller;
        self.lambda_params.truncate(mark);
        self.env.truncate(base);
        self.fn_params = outer_fn_params;
        if let Some((frame, outer_params, outer_inlined)) = frame {
            self.inlined_params = outer_inlined;
            self.lambda_params = outer_params;
            self.env.leave_closure(frame);
        }
        if matches!(origin, super::FnOrigin::Function) {
            self.inlining.pop();
        }
        self.inlining_ids.pop();
        self.pure_depth -= u32::from(pure);
        self.fn_cache.note_lowered();
        let mut body_lowered = super::coerced_value(body_lowered, self.fn_rets.get(&id.0));
        Some(Box::new(move |ctx| {
            let values: Vec<(Symbol, Value)> = arg_pairs
                .iter_mut()
                .map(|(name, c)| (name.clone(), c(ctx)))
                .collect();
            let base = LAMBDA_ARGS.with(|args| args.borrow().len());
            LAMBDA_ARGS.with(|args| args.borrow_mut().extend(values));
            for (name, c) in &mut filled {
                let v = c(ctx);
                LAMBDA_ARGS.with(|args| args.borrow_mut().push((name.clone(), v)));
            }
            let result = body_lowered(ctx);
            LAMBDA_ARGS.with(|args| args.borrow_mut().truncate(base));
            result
        }))
    }

    /// Checks whether a `FnOrigin::Action` or `FnOrigin::Callback` body's free
    /// names allow sharing at the current call site, returning the resolved
    /// `free_env` snapshot to match against future call sites (`Vec::new()` for
    /// `Callback`). Returns `None` when a free name is shadowed by a runtime
    /// lambda binding, names a controller handle, or names a command target.
    fn resolve_shareable_free_env(
        &mut self,
        origin: &super::FnOrigin,
        free_names: &[Symbol],
        payload_name: Option<&Symbol>,
    ) -> Option<Vec<(Symbol, Option<Value>)>> {
        match origin {
            super::FnOrigin::Callback(captured) => {
                let frame = self.env.enter_closure(captured.clone());
                let ok = free_names.iter().all(|n| {
                    let v = self.env.lookup(n);
                    !(matches!(v, Some(Value::Controller(_)))
                        || (n.as_str().starts_with('@') && v.is_some()))
                });
                self.env.leave_closure(frame);
                ok.then(Vec::new)
            }
            super::FnOrigin::Action { .. } => {
                let mut resolved = Vec::with_capacity(free_names.len());
                for n in free_names {
                    if payload_name == Some(n) || self.is_local_param(n) {
                        return None;
                    }
                    let v = self.env.lookup(n).cloned();
                    if matches!(v, Some(Value::Controller(_)))
                        || (n.as_str().starts_with('@') && v.is_some())
                    {
                        return None;
                    }
                    resolved.push((n.clone(), v));
                }
                Some(resolved)
            }
            super::FnOrigin::Function => Some(Vec::new()),
            super::FnOrigin::Argument(..) => None,
        }
    }

    /// Lowers a `FnOrigin::Action`, `FnOrigin::Callback`, or `FnOrigin::Function`
    /// body once using runtime parameter slots, caching it if lowering produced
    /// no errors, diagnostics, or reactive edits.
    #[allow(clippy::too_many_arguments)]
    fn lower_shared_fn_call(
        &mut self,
        id: super::env::AstId,
        params: &[Symbol],
        defaults: &[Option<Expr>],
        body: &Expr,
        origin: &super::FnOrigin,
        free_env: Vec<(Symbol, Option<Value>)>,
        pure: bool,
        in_action: Option<bool>,
    ) -> std::rc::Rc<std::cell::RefCell<super::fn_cache::SharedFn>> {
        let closure_frame = match origin {
            super::FnOrigin::Callback(captured) => Some(self.env.enter_closure(captured.clone())),
            super::FnOrigin::Function => {
                Some(self.env.enter_closure(super::env::Captured::default()))
            }
            super::FnOrigin::Action { .. } | super::FnOrigin::Argument(..) => None,
        };
        let outer_lambda = std::mem::take(&mut self.lambda_params);
        let outer_inlined = std::mem::take(&mut self.inlined_params);
        let outer_fn_params = std::mem::take(&mut self.fn_params);
        let caller_inst = (self.cur_inst, self.anim_slot.row);
        if let super::FnOrigin::Action { inst, row } = origin {
            (self.cur_inst, self.anim_slot.row) = (*inst, *row);
        }
        self.inlining_ids.push(id.0);
        self.pure_depth += u32::from(pure);

        let (errors_before, diags_before, edits_before) = (
            self.errors.len(),
            self.bridge.diagnostics.borrow().len(),
            self.ctx.edits(),
        );
        let mut lowered_defaults = Vec::with_capacity(params.len());
        for (i, param) in params.iter().enumerate() {
            let def = defaults.get(i).and_then(|d| d.as_ref()).map(|expr| {
                let lowered = self.lower_value(expr, None);
                super::coerced_arg(self.fn_types.get(&id.0), i, lowered)
            });
            lowered_defaults.push(def);
            self.fn_params.push(param.clone());
        }
        let body_lowered = self.lower_value(body, None);
        let body_lowered = super::coerced_value(body_lowered, self.fn_rets.get(&id.0));
        let clean = self.errors.len() == errors_before
            && self.bridge.diagnostics.borrow().len() == diags_before
            && self.ctx.edits() == edits_before;

        self.pure_depth -= u32::from(pure);
        self.inlining_ids.pop();
        (self.cur_inst, self.anim_slot.row) = caller_inst;
        self.fn_params = outer_fn_params;
        self.inlined_params = outer_inlined;
        self.lambda_params = outer_lambda;
        if let Some(frame) = closure_frame {
            self.env.leave_closure(frame);
        }

        self.fn_cache.note_lowered();
        let shared =
            super::fn_cache::SharedFn::new(lowered_defaults, body_lowered, free_env, in_action);
        if clean {
            self.fn_cache.insert(id.0, shared)
        } else {
            std::rc::Rc::new(std::cell::RefCell::new(shared))
        }
    }

    /// Lowers the body of a one-parameter list lambda. At the top (no event
    /// payload, no enclosing lambda parameter of another name) the item goes
    /// through the single payload slot. Inside another lambda or an event
    /// handler the payload slot is taken, so the item is named on the
    /// [`LAMBDA_ARGS`] stack instead and the outer item stays readable.
    fn lower_item_body(
        &mut self,
        param: Option<Symbol>,
        body: &Expr,
        payload_name: Option<&Symbol>,
    ) -> (Lowered, Option<Symbol>) {
        match (&param, payload_name) {
            (Some(p), Some(outer)) if p != outer => {
                self.lambda_params.push(p.clone());
                let c = self.lower_value(body, payload_name);
                self.lambda_params.pop();
                (c, param)
            }
            _ => (self.lower_value(body, param.as_ref()), None),
        }
    }

    /// Whether a call made here runs once per item of a lambda or of a `for`
    /// key (or per event), or once per run of an action, so its arguments
    /// must be evaluated at each call: a memo would keep the first item's
    /// value, and in an action it would keep the first run's answer for
    /// anything that is not a signal, such as `now()`.
    fn per_call(&self, payload_name: Option<&Symbol>) -> bool {
        payload_name.is_some()
            || !self.lambda_params.is_empty()
            || self.bridge.action_depth > 0
            || self.key_depth > 0
            || !self.fn_params.is_empty()
    }

    /// Wraps a function body so its parameters are read from the
    /// [`LAMBDA_ARGS`] stack, each argument evaluated at every call. The
    /// arguments go on the stack unnamed first, so none of them can read a
    /// parameter that shares a name with a variable of the caller.
    fn call_with_args(
        mut arg_cs: Vec<Lowered>,
        names: Vec<Symbol>,
        mut defaults: Vec<(Symbol, Lowered)>,
        mut body: Lowered,
    ) -> Lowered {
        let blank = Symbol::intern("");
        Box::new(move |ctx| {
            let base = LAMBDA_ARGS.with(|a| a.borrow().len());
            for c in &mut arg_cs {
                let v = c(ctx);
                LAMBDA_ARGS.with(|a| a.borrow_mut().push((blank.clone(), v)));
            }
            LAMBDA_ARGS.with(|a| {
                for (slot, n) in a.borrow_mut()[base..].iter_mut().zip(&names) {
                    slot.0 = n.clone();
                }
            });
            // The defaults, once the arguments are bound: each reads the
            // parameters before it.
            for (name, c) in &mut defaults {
                let v = c(ctx);
                LAMBDA_ARGS.with(|a| a.borrow_mut().push((name.clone(), v)));
            }
            let out = body(ctx);
            LAMBDA_ARGS.with(|a| a.borrow_mut().truncate(base));
            out
        })
    }

    /// Lowers `now()` / `nowUtc()` (RFC-0049): a read of the interpreter's
    /// clock when the action runs. Only an action runs it more than once on
    /// purpose, so anywhere else (a `let`, an attribute, an interpolation, a
    /// `var` seed, a `fn`) is [`CompileError::ClockOutsideAction`].
    fn lower_clock_read(&mut self, name: &Symbol, span: Span) -> Lowered {
        // Inside a `fn` it was reported where the `fn` is defined
        // ([`Self::report_clock_in_fn`]), once, wherever it is called from.
        if self.pure_depth > 0 {
            return Box::new(|_| Value::Unit);
        }
        if self.bridge.action_depth == 0 {
            self.push_clock_error(span, name.as_str());
            return Box::new(|_| Value::Unit);
        }
        let clock = std::rc::Rc::clone(&self.clock);
        if name.as_str() == "nowUtc" {
            Box::new(move |_| Value::Str(clock.utc()))
        } else {
            Box::new(move |_| Value::Str(clock.local()))
        }
    }

    /// Reports a clock read, once for a given place.
    fn push_clock_error(&mut self, span: Span, name: &str) {
        let known = self
            .errors
            .iter()
            .any(|e| matches!(e, CompileError::ClockOutsideAction { span: at, .. } if *at == span));
        if !known {
            self.errors.push(CompileError::ClockOutsideAction {
                span,
                name: name.to_string(),
            });
        }
    }

    /// Reports every `now()` / `nowUtc()` in the body of a `fn` (RFC-0049 §3).
    /// A `fn` is pure, so none may read the clock whoever calls it, and a `fn`
    /// nothing calls is checked too.
    pub(super) fn report_clock_in_fn(&mut self, params: &[Symbol], body: &Expr) {
        let mut found = Vec::new();
        clock_calls(body, params, &mut found);
        for (span, name) in found {
            self.push_clock_error(span, &name);
        }
    }

    /// Lowers a call to a top-level function. Its arguments are lowered in
    /// the caller's environment; its body is lowered once per function into a
    /// shared compiled form with runtime parameter slots (except when
    /// probing or call-site-dependent, where it keeps inlining).
    fn inline_top_fn(
        &mut self,
        name: &Symbol,
        id: super::env::AstId,
        span: Span,
        args: &[crate::parser::ast::Arg],
        payload_name: Option<&Symbol>,
    ) -> Lowered {
        if self.inlining.contains(name) || self.inlining_ids.contains(&id.0) {
            self.errors.push(CompileError::RecursiveFunction {
                span,
                name: name.as_str().to_string(),
            });
            return Box::new(|_| Value::Unit);
        }
        // A callable must be in scope while lowering the body. Use the
        // same argument binding as a view function, even outside a handler.
        if self.fn_types.get(&id.0).is_some_and(|types| {
            types
                .iter()
                .any(|ty| matches!(ty, Some(Type::Function { .. })))
        }) {
            if let Some(call) = self.inline_fn_call(id, name, span, args, payload_name) {
                return call;
            }
        }
        let (params, body, _) = self.fn_table[id.0 as usize].clone();
        let defaults = self.fn_defaults.get(&id.0).cloned().unwrap_or_default();
        let default_of = |i: usize| defaults.get(i).cloned().flatten();
        // The arguments in the order of the parameters, whatever order they
        // were written in. A parameter none is given for takes its default;
        // one with no default was refused by the checker, and were it to get
        // here, it must not be read as its own name.
        let ordered = in_parameter_order(&params, args);
        let missing = ordered
            .iter()
            .enumerate()
            .any(|(i, a)| a.is_none() && default_of(i).is_none());
        if args.len() > params.len() || missing {
            self.errors.push(CompileError::ArityMismatch {
                span,
                name: name.as_str().to_string(),
                expected: params.len(),
                found: args.len(),
            });
            return Box::new(|_| Value::Unit);
        }
        let mut arg_cs: Vec<Option<Lowered>> = Vec::with_capacity(params.len());
        for (i, arg) in ordered.iter().enumerate() {
            arg_cs.push(arg.map(|arg| {
                let lowered = self.lower_value(&arg.value, payload_name);
                super::coerced_arg(self.fn_types.get(&id.0), i, lowered)
            }));
        }

        // Keep inlining when probing (`??` / `== none` suppresses runtime
        // faults via `fault_sink()`) or when the body uses call-site-dependent
        // forms (`window`/`screens`, `ControllerCall`).
        let shareable = self.probing == 0
            && super::fn_cache::is_shareable(&body, &params, true)
            && defaults.iter().enumerate().all(|(i, d)| {
                d.as_ref()
                    .is_none_or(|e| super::fn_cache::is_shareable(e, &params[..i], true))
            });
        if shareable {
            let action_flag = (super::fn_cache::has_action_check(&body)
                || defaults
                    .iter()
                    .flatten()
                    .any(super::fn_cache::has_action_check))
            .then_some(self.bridge.action_depth > 0);
            if let Some(shared) = self.fn_cache.get(id.0) {
                if shared.borrow().in_action == action_flag {
                    return super::fn_cache::call_shared(shared, arg_cs);
                }
            } else {
                let shared =
                    self.lower_shared_top_fn(name, id, &params, &defaults, &body, action_flag);
                return super::fn_cache::call_shared(shared, arg_cs);
            }
        }

        if !params.is_empty() && self.per_call(payload_name) {
            // Called inside a lambda, an event handler or an action: the
            // arguments depend on the item or the run, so they are evaluated
            // at each call, not memoised.
            let mut given: Vec<Lowered> = Vec::new();
            let mut names: Vec<Symbol> = Vec::new();
            for (param, arg) in params.iter().zip(arg_cs) {
                if let Some(lowered) = arg {
                    given.push(lowered);
                    names.push(param.clone());
                }
            }
            let caller = std::mem::replace(&mut self.env, Env::new());
            let outer = std::mem::replace(&mut self.lambda_params, params.clone());
            self.inlining.push(name.clone());
            self.inlining_ids.push(id.0);
            self.pure_depth += 1;
            // A default is the function's: it reads the parameters before it,
            // and is worked out after every argument the call gives.
            let mut filled: Vec<(Symbol, Lowered)> = Vec::new();
            for (i, (param, arg)) in params.iter().zip(&ordered).enumerate() {
                if arg.is_none() {
                    if let Some(default) = default_of(i) {
                        let lowered = self.lower_value(&default, None);
                        filled.push((
                            param.clone(),
                            super::coerced_arg(self.fn_types.get(&id.0), i, lowered),
                        ));
                    }
                }
            }
            let body_lowered = self.lower_value(&body, None);
            self.pure_depth -= 1;
            self.inlining_ids.pop();
            self.inlining.pop();
            self.lambda_params = outer;
            self.env = caller;
            self.fn_cache.note_lowered();
            let body_lowered = super::coerced_value(body_lowered, self.fn_rets.get(&id.0));
            return Self::call_with_args(given, names, filled, body_lowered);
        }
        let given: Vec<Option<crate::interp::reactive::ScopeId>> = arg_cs
            .into_iter()
            .map(|arg| arg.map(|c| self.ctx.open_memo(c)))
            .collect();
        let caller = std::mem::replace(&mut self.env, Env::new());
        self.inlining.push(name.clone());
        self.inlining_ids.push(id.0);
        self.pure_depth += 1;
        for (i, (param, scope)) in params.iter().zip(given).enumerate() {
            // One the call leaves out is its default, lowered among the
            // parameters bound so far.
            let scope = scope.unwrap_or_else(|| {
                let default = default_of(i).unwrap_or(Expr::Error(span));
                let lowered = self.lower_value(&default, None);
                let lowered = super::coerced_arg(self.fn_types.get(&id.0), i, lowered);
                self.ctx.open_memo(lowered)
            });
            self.env.push(param.clone(), Value::Memo(scope));
        }
        let body_lowered = self.lower_value(&body, None);
        self.pure_depth -= 1;
        self.inlining_ids.pop();
        self.inlining.pop();
        self.env = caller;
        self.fn_cache.note_lowered();
        super::coerced_value(body_lowered, self.fn_rets.get(&id.0))
    }

    /// Lowers a top-level `fn` body once using runtime parameter slots,
    /// caching it when lowering produced no errors, diagnostics, or reactive
    /// edits (so recursive and erroneous bodies keep lowering per call).
    fn lower_shared_top_fn(
        &mut self,
        name: &Symbol,
        id: super::env::AstId,
        params: &[Symbol],
        defaults: &[Option<Expr>],
        body: &Expr,
        in_action: Option<bool>,
    ) -> std::rc::Rc<std::cell::RefCell<super::fn_cache::SharedFn>> {
        let caller = std::mem::replace(&mut self.env, Env::new());
        let outer_lambda = std::mem::take(&mut self.lambda_params);
        let outer_inlined = std::mem::take(&mut self.inlined_params);
        let outer_fn_params = std::mem::take(&mut self.fn_params);
        self.inlining.push(name.clone());
        self.inlining_ids.push(id.0);
        self.pure_depth += 1;

        let (errors_before, diags_before, edits_before) = (
            self.errors.len(),
            self.bridge.diagnostics.borrow().len(),
            self.ctx.edits(),
        );
        let mut lowered_defaults = Vec::with_capacity(params.len());
        for (i, param) in params.iter().enumerate() {
            let def = defaults.get(i).and_then(|d| d.as_ref()).map(|expr| {
                let lowered = self.lower_value(expr, None);
                super::coerced_arg(self.fn_types.get(&id.0), i, lowered)
            });
            lowered_defaults.push(def);
            self.fn_params.push(param.clone());
        }
        let body_lowered = self.lower_value(body, None);
        let body_lowered = super::coerced_value(body_lowered, self.fn_rets.get(&id.0));
        let clean = self.errors.len() == errors_before
            && self.bridge.diagnostics.borrow().len() == diags_before
            && self.ctx.edits() == edits_before;

        self.pure_depth -= 1;
        self.inlining_ids.pop();
        self.inlining.pop();
        self.fn_params = outer_fn_params;
        self.inlined_params = outer_inlined;
        self.lambda_params = outer_lambda;
        self.env = caller;

        self.fn_cache.note_lowered();
        let shared =
            super::fn_cache::SharedFn::new(lowered_defaults, body_lowered, Vec::new(), in_action);
        if clean {
            self.fn_cache.insert(id.0, shared)
        } else {
            std::rc::Rc::new(std::cell::RefCell::new(shared))
        }
    }

    fn direct_source(&self, base: &Expr, payload: Option<&Symbol>) -> Option<Dep> {
        let Expr::Ident(name, _) = base else {
            return None;
        };
        if payload == Some(name) || self.is_local_param(name) {
            return None;
        }
        match self.env.lookup(name)? {
            Value::Signal(sig) => Some(Dep::Signal(*sig)),
            Value::Memo(m) => Some(Dep::Memo(*m)),
            _ => None,
        }
    }

    /// A direct source already has a shared snapshot. Keep indices through
    /// filter().map() so the predicate still finishes before any mapping
    /// begins, without cloning records that neither stage returns.
    fn lower_shared_list(
        &mut self,
        base: &Expr,
        method: &str,
        args: &[crate::parser::ast::Arg],
    ) -> Option<Lowered> {
        let (source, predicate) = match base {
            Expr::Call { callee, args, .. } if matches!(method, "map" | "sortBy") => {
                let Expr::Member { base, field, .. } = callee.as_ref() else {
                    return None;
                };
                if field.as_str() != "filter" {
                    return None;
                }
                let Expr::Lambda { params, body, .. } = &args.first()?.value else {
                    return None;
                };
                (base.as_ref(), Some((params.first(), body)))
            }
            _ => (base, None),
        };
        let source = self.direct_source(source, None)?;
        let Expr::Lambda { params, body, .. } = &args.first()?.value else {
            return None;
        };
        let mut filter = predicate.map(|(param, body)| self.lower_value(body, param));
        let mut run = self.lower_value(body, params.first());
        let find = method == "find";
        let map = method == "map";
        let sort = method == "sortBy";
        Some(Box::new(move |ctx| {
            let Snapshot::List(list) = ctx.source_snapshot(source).clone() else {
                return if find {
                    Value::Unit
                } else {
                    Value::List(Vec::new())
                };
            };
            let Some(items) = list.as_list() else {
                return Value::Unit;
            };
            let outer = ctx.list_item.replace((std::rc::Rc::clone(&list), 0));
            let payload = CURRENT_PAYLOAD.with(std::cell::RefCell::take);
            let mut call = |index, body: &mut Lowered| {
                if let Some((_, i)) = &mut ctx.list_item {
                    *i = index;
                }
                body(ctx)
            };
            let result = if sort || map {
                // Preserve the two evaluation phases, including fault order.
                let selected = filter.as_mut().map(|predicate| {
                    (0..items.len())
                        .filter(|&i| call(i, predicate).as_bool() == Some(true))
                        .collect::<Vec<_>>()
                });
                let len = selected.as_ref().map_or(items.len(), Vec::len);
                let indices = (0..len).map(|i| selected.as_ref().map_or(i, |v| v[i]));
                if sort {
                    let mut keys: Vec<_> = indices.map(|i| (call(i, &mut run), i)).collect();
                    keys.sort_by(|a, b| value_order(&a.0, &b.0));
                    Value::List(keys.into_iter().map(|(_, i)| items[i].clone()).collect())
                } else {
                    Value::List(indices.map(|i| call(i, &mut run)).collect())
                }
            } else {
                let mut matches = items.iter().enumerate().filter_map(|(i, item)| {
                    (call(i, &mut run).as_bool() == Some(true)).then_some(item)
                });
                if find {
                    matches.next().cloned().unwrap_or(Value::Unit)
                } else {
                    Value::List(matches.cloned().collect())
                }
            };
            CURRENT_PAYLOAD.with(|cell| cell.replace(payload));
            ctx.list_item = outer;
            result
        }))
    }

    /// Lowers a collection method call (RFC-0027 §4). Returns `None` for a
    /// non-collection method name so `anim.*` curve calls and other member calls
    /// keep their existing (non-data) handling.
    fn lower_collection_method(
        &mut self,
        base: &Expr,
        name: &Symbol,
        args: &[crate::parser::ast::Arg],
        payload_name: Option<&Symbol>,
    ) -> Option<Lowered> {
        // `store.set(k, v)` on an injected controller is its call, not a
        // collection's: a controller has methods of its own.
        if matches!(base, Expr::Ident(n, _)
            if matches!(self.env.lookup(n), Some(Value::Controller(_))))
        {
            return None;
        }
        if name.as_str() == "get"
            && let Some(source) = self.direct_source(base, payload_name)
        {
            let mut at = self.lower_expr(&args.first()?.value, payload_name);
            return Some(Box::new(move |ctx| {
                let index = at(ctx);
                index_value(ctx.source_snapshot(source).value(), &index, false)
            }));
        }
        if payload_name.is_none()
            && matches!(name.as_str(), "map" | "filter" | "find" | "sortBy")
            && let Some(run) = self.lower_shared_list(base, name.as_str(), args)
        {
            return Some(run);
        }
        let mut base_c = self.lower_expr(base, payload_name);
        match name.as_str() {
            "push" => {
                let mut arg = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let v = arg(ctx);
                    match base_c(ctx) {
                        Value::List(mut xs) => {
                            // An `Int` added to a list of `Float`s is one.
                            let v = match v {
                                #[allow(clippy::cast_precision_loss)]
                                Value::Int(i)
                                    if xs.iter().any(|x| matches!(x, Value::Float(_))) =>
                                {
                                    Value::Float(i as f64)
                                }
                                v => v,
                            };
                            xs.push(v);
                            Value::List(xs)
                        }
                        other => other,
                    }
                }))
            }
            "removeAt" => {
                let mut arg = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let i = arg(ctx).as_int().and_then(|i| usize::try_from(i).ok());
                    match base_c(ctx) {
                        Value::List(mut xs) => {
                            // Out-of-range → unchanged list (no panic on user data).
                            if let Some(i) = i.filter(|i| *i < xs.len()) {
                                xs.remove(i);
                            }
                            Value::List(xs)
                        }
                        other => other,
                    }
                }))
            }
            "slice" => {
                // `xs.slice(start)` or `xs.slice(start, end)`, end exclusive,
                // on a list or on text (by character). Out-of-range bounds
                // clamp: user data never panics.
                let mut start = self.lower_expr(&args.first()?.value, payload_name);
                let mut end = args.get(1).map(|a| self.lower_expr(&a.value, payload_name));
                let graphemes = self.counts_graphemes(base.span());
                Some(Box::new(move |ctx| {
                    let from = start(ctx).as_int();
                    let to = end.as_mut().map(|e| e(ctx).as_int());
                    let range = |len: usize| {
                        let clamp = |i: Option<i64>, default: usize| {
                            i.map_or(default, |i| {
                                usize::try_from(i.max(0)).unwrap_or(len).min(len)
                            })
                        };
                        let a = clamp(from, 0);
                        let b = to.map_or(len, |t| clamp(t, len));
                        a..b.max(a)
                    };
                    match base_c(ctx) {
                        Value::List(xs) => Value::List(xs[range(xs.len())].to_vec()),
                        Value::Str(s) => {
                            let units = text_units(&s, graphemes);
                            let r = range(units.len());
                            Value::Str(units[r].concat())
                        }
                        other => other,
                    }
                }))
            }
            // `text.urlEncoded()`: text made safe to put in a URL, as one
            // query value or one path segment.
            // `color.alpha(0.6)`: the colour at that opacity, so a theme token
            // gives its own translucent tints (`t.secondary.alpha(0.8)`)
            // instead of a hex written out beside it.
            "alpha" => {
                let mut amount = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let amount = match amount(ctx) {
                        Value::Float(f) => f,
                        #[allow(clippy::cast_precision_loss)]
                        Value::Int(n) => n as f64,
                        _ => return Value::Unit,
                    };
                    match base_c(ctx) {
                        Value::Int(color) => Value::Int(with_alpha(color, amount)),
                        _ => Value::Unit,
                    }
                }))
            }
            // `color.mix(other, 0.3)`, `color.lighten(0.2)`, `color.darken(0.2)`:
            // a colour that far towards another, towards white or towards black.
            "mix" | "lighten" | "darken" => {
                let kind = name.as_str().to_string();
                let mut other = if kind == "mix" {
                    Some(self.lower_expr(&args.first()?.value, payload_name))
                } else {
                    None
                };
                let at = usize::from(kind == "mix");
                let mut amount = self.lower_expr(&args.get(at)?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let towards = match (kind.as_str(), other.as_mut().map(|o| o(ctx))) {
                        ("lighten", _) => 0xFF_FFFF,
                        ("darken", _) => 0,
                        (_, Some(Value::Int(c))) => c,
                        _ => return Value::Unit,
                    };
                    let amount = match amount(ctx) {
                        Value::Float(f) => f,
                        #[allow(clippy::cast_precision_loss)]
                        Value::Int(n) => n as f64,
                        _ => return Value::Unit,
                    };
                    match base_c(ctx) {
                        Value::Int(color) => {
                            Value::Int(super::animation::mix_colors(color, towards, amount))
                        }
                        _ => Value::Unit,
                    }
                }))
            }
            "urlEncoded" => Some(Box::new(move |ctx| match base_c(ctx) {
                Value::Str(s) => Value::Str(url_encoded(&s)),
                other => other,
            })),
            // `iso.formatDate("ddd D MMM")`: an ISO date written out, or
            // nothing when the text is not one (so `?? "unknown"` reads naturally).
            "formatDate" => {
                let mut pattern = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let pattern = pattern(ctx);
                    match (base_c(ctx), pattern) {
                        (Value::Str(text), Value::Str(pattern)) => {
                            super::dates::format_date(&text, &pattern)
                                .map_or(Value::Unit, Value::Str)
                        }
                        _ => Value::Unit,
                    }
                }))
            }
            "trim" => Some(Box::new(move |ctx| match base_c(ctx) {
                Value::Str(s) => Value::Str(s.trim().to_string()),
                other => other,
            })),
            "toLower" => Some(Box::new(move |ctx| match base_c(ctx) {
                Value::Str(s) => Value::Str(s.to_lowercase()),
                other => other,
            })),
            "toUpper" => Some(Box::new(move |ctx| match base_c(ctx) {
                Value::Str(s) => Value::Str(s.to_uppercase()),
                other => other,
            })),
            "startsWith" | "endsWith" => {
                let ends = name.as_str() == "endsWith";
                let mut arg = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let part = arg(ctx);
                    match (base_c(ctx), part) {
                        (Value::Str(s), Value::Str(p)) => Value::Bool(if ends {
                            s.ends_with(&p)
                        } else {
                            s.starts_with(&p)
                        }),
                        _ => Value::Bool(false),
                    }
                }))
            }
            "replace" => {
                let mut from = self.lower_expr(&args.first()?.value, payload_name);
                let mut to = self.lower_expr(&args.get(1)?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let (from, to) = (from(ctx), to(ctx));
                    match (base_c(ctx), from, to) {
                        (Value::Str(s), Value::Str(f), Value::Str(t)) => {
                            Value::Str(replace_text(&s, &f, &t))
                        }
                        (other, _, _) => other,
                    }
                }))
            }
            "split" => {
                let graphemes = self.counts_graphemes(base.span());
                let mut sep = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let sep = sep(ctx);
                    match (base_c(ctx), sep) {
                        (Value::Str(s), Value::Str(sep)) => {
                            Value::List(split_text(&s, &sep, graphemes))
                        }
                        _ => Value::List(Vec::new()),
                    }
                }))
            }
            // The first `n` items, or all but them.
            "take" | "skip" => {
                let take = name.as_str() == "take";
                let mut n = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let n = match n(ctx) {
                        Value::Int(n) => usize::try_from(n.max(0)).unwrap_or(usize::MAX),
                        _ => 0,
                    };
                    match base_c(ctx) {
                        Value::List(xs) => Value::List(if take {
                            xs.into_iter().take(n).collect()
                        } else {
                            xs.into_iter().skip(n).collect()
                        }),
                        other => other,
                    }
                }))
            }
            // Each item once, where it was first.
            "unique" if args.is_empty() => Some(Box::new(move |ctx| match base_c(ctx) {
                Value::List(xs) => Value::List(
                    crate::interp::collections::SetData::from_items(xs)
                        .items()
                        .to_vec(),
                ),
                other => other,
            })),
            // Each item with its place: `{ index, item }`.
            "enumerate" if args.is_empty() => Some(Box::new(move |ctx| match base_c(ctx) {
                Value::List(xs) => Value::List(
                    xs.into_iter()
                        .enumerate()
                        .map(|(i, item)| {
                            Value::Record(vec![
                                (
                                    Symbol::intern("index"),
                                    Value::Int(i64::try_from(i).unwrap_or(i64::MAX)),
                                ),
                                (Symbol::intern("item"), item),
                            ])
                        })
                        .collect(),
                ),
                other => other,
            })),
            // The items of two lists side by side, `{ first, second }`, as
            // many as the shorter has.
            "zip" => {
                let mut other = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let ys = match other(ctx) {
                        Value::List(ys) => ys,
                        _ => Vec::new(),
                    };
                    match base_c(ctx) {
                        Value::List(xs) => Value::List(
                            xs.into_iter()
                                .zip(ys)
                                .map(|(a, b)| {
                                    Value::Record(vec![
                                        (Symbol::intern("first"), a),
                                        (Symbol::intern("second"), b),
                                    ])
                                })
                                .collect(),
                        ),
                        other => other,
                    }
                }))
            }
            // The items in lists of `n`, the last one shorter when they do not
            // divide; none for an `n` under one.
            "chunk" => {
                let mut n = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let n = match n(ctx) {
                        Value::Int(n) if n > 0 => usize::try_from(n).unwrap_or(usize::MAX),
                        _ => return Value::List(Vec::new()),
                    };
                    match base_c(ctx) {
                        Value::List(xs) => {
                            Value::List(xs.chunks(n).map(|c| Value::List(c.to_vec())).collect())
                        }
                        other => other,
                    }
                }))
            }
            // Each item to a list, and the lists one after another.
            "flatMap" | "groupBy" => {
                let (param, body) = match &args.first()?.value {
                    Expr::Lambda { params, body, .. } => (params.first().cloned(), body.clone()),
                    _ => return None,
                };
                let (mut body_c, named) = self.lower_item_body(param, &body, payload_name);
                let group = name.as_str() == "groupBy";
                Some(Box::new(move |ctx| {
                    let Value::List(xs) = base_c(ctx) else {
                        return if group {
                            Value::Map(crate::interp::collections::MapData::default())
                        } else {
                            Value::List(Vec::new())
                        };
                    };
                    if group {
                        let keyed: Vec<(Value, Value)> = xs
                            .into_iter()
                            .map(|x| with_item(named.as_ref(), x, || body_c(ctx)))
                            .collect();
                        return Value::Map(crate::interp::collections::MapData::grouped(keyed));
                    }
                    let mut out = Vec::new();
                    for x in xs {
                        match with_item(named.as_ref(), x, || body_c(ctx)).0 {
                            Value::List(ys) => out.extend(ys),
                            other => out.push(other),
                        }
                    }
                    Value::List(out)
                }))
            }
            // A map's keys, or its values, in its order.
            "keys" | "values" if args.is_empty() => {
                let keys = name.as_str() == "keys";
                Some(Box::new(move |ctx| match base_c(ctx) {
                    Value::Map(map) => Value::List(
                        map.pairs()
                            .iter()
                            .map(|(k, v)| if keys { k.clone() } else { v.clone() })
                            .collect(),
                    ),
                    _ => Value::List(Vec::new()),
                }))
            }
            "reverse" => Some(Box::new(move |ctx| match base_c(ctx) {
                Value::List(mut xs) => {
                    xs.reverse();
                    Value::List(xs)
                }
                other => other,
            })),
            "join" => {
                let mut sep = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let sep = sep(ctx);
                    let sep = match &sep {
                        Value::Str(s) => s.as_str(),
                        _ => "",
                    };
                    match base_c(ctx) {
                        Value::List(xs) => {
                            Value::Str(xs.iter().map(format_scalar).collect::<Vec<_>>().join(sep))
                        }
                        _ => Value::Str(String::new()),
                    }
                }))
            }
            "contains" => {
                let mut arg = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let needle = arg(ctx);
                    match base_c(ctx) {
                        Value::List(xs) => {
                            Value::Bool(xs.iter().any(|x| structural_eq(x, &needle)))
                        }
                        Value::Set(set) => Value::Bool(set.contains(&needle)),
                        Value::Str(s) => match needle {
                            Value::Str(part) => Value::Bool(s.contains(&part)),
                            _ => Value::Bool(false),
                        },
                        _ => Value::Bool(false),
                    }
                }))
            }
            "sort" => Some(Box::new(move |ctx| match base_c(ctx) {
                Value::List(mut xs) => {
                    xs.sort_by(value_order);
                    Value::List(xs)
                }
                other => other,
            })),
            // Text read as a number, or nothing (RFC-0048).
            "toInt" => Some(Box::new(move |ctx| match base_c(ctx) {
                Value::Str(s) => text_to_int(&s),
                _ => Value::Unit,
            })),
            // On text it reads a decimal; on an `Int` it widens.
            "toFloat" => Some(Box::new(move |ctx| match base_c(ctx) {
                Value::Str(s) => text_to_float(&s),
                #[allow(clippy::cast_precision_loss)]
                Value::Int(n) => Value::Float(n as f64),
                _ => Value::Unit,
            })),
            "round" | "floor" | "ceil" => {
                let which = name.as_str().to_string();
                Some(Box::new(move |ctx| match base_c(ctx) {
                    Value::Float(f) => float_to_int(match which.as_str() {
                        "round" => f.round(),
                        "floor" => f.floor(),
                        _ => f.ceil(),
                    }),
                    other => other,
                }))
            }
            // `angle.sin()`, `angle.cos()`, `n.sqrt()`: radians in, a `Float` out
            // (a `90deg` is one, so `(90deg).sin()` is 1). `y.atan2(x)` is the
            // angle of the point (x, y), in radians.
            "sin" | "cos" | "sqrt" => {
                let which = name.as_str().to_string();
                Some(Box::new(move |ctx| {
                    #[allow(clippy::cast_precision_loss)]
                    let x = match base_c(ctx) {
                        Value::Int(n) => n as f64,
                        Value::Float(f) => f,
                        _ => return Value::Unit,
                    };
                    Value::Float(match which.as_str() {
                        "sin" => x.sin(),
                        "cos" => x.cos(),
                        _ => x.sqrt(),
                    })
                }))
            }
            "atan2" if !args.is_empty() => {
                let mut other = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    #[allow(clippy::cast_precision_loss)]
                    let num = |v: Value| match v {
                        Value::Int(n) => Some(n as f64),
                        Value::Float(f) => Some(f),
                        _ => None,
                    };
                    match (num(base_c(ctx)), num(other(ctx))) {
                        (Some(y), Some(x)) => Value::Float(y.atan2(x)),
                        _ => Value::Unit,
                    }
                }))
            }
            "abs" => {
                let saturate = self.saturates(base.span());
                let (faults, at) = (self.faults.clone(), base.span());
                Some(Box::new(move |ctx| match base_c(ctx) {
                    Value::Int(i64::MIN) => {
                        faults.overflow("abs", at);
                        Value::Int(if saturate { i64::MAX } else { i64::MIN })
                    }
                    Value::Int(n) if saturate => Value::Int(n.saturating_abs()),
                    Value::Int(n) => Value::Int(n.wrapping_abs()),
                    Value::Float(f) => Value::Float(f.abs()),
                    _ => Value::Unit,
                }))
            }
            // `a.min(b)` on two numbers; `xs.min()` on a list.
            "min" | "max" if !args.is_empty() => {
                let is_max = name.as_str() == "max";
                let mut other = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let other = other(ctx);
                    number_extremum(base_c(ctx), other, is_max)
                }))
            }
            "min" | "max" => {
                let is_max = name.as_str() == "max";
                Some(Box::new(move |ctx| match base_c(ctx) {
                    Value::List(xs) => {
                        let pick = if is_max {
                            xs.into_iter().max_by(value_order)
                        } else {
                            xs.into_iter().min_by(value_order)
                        };
                        pick.unwrap_or(Value::Unit)
                    }
                    _ => Value::Unit,
                }))
            }
            // `m.set(k, v)` and `m.remove(k)` on a map, `s.add(x)` and
            // `s.remove(x)` on a set: a new one. A key set again keeps its
            // place; one that is not there is left as it was.
            "set" => {
                let mut key = self.lower_expr(&args.first()?.value, payload_name);
                let mut value = self.lower_expr(&args.get(1)?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let (key, value) = (key(ctx), value(ctx));
                    match base_c(ctx) {
                        Value::Map(map) => Value::Map(map.set(key, value)),
                        other => other,
                    }
                }))
            }
            "remove" => {
                let mut item = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let item = item(ctx);
                    match base_c(ctx) {
                        Value::Map(map) => Value::Map(map.remove(&item)),
                        Value::Set(set) => Value::Set(set.remove(&item)),
                        other => other,
                    }
                }))
            }
            "add" => {
                let mut item = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let item = item(ctx);
                    match base_c(ctx) {
                        Value::Set(set) => Value::Set(set.add(item)),
                        other => other,
                    }
                }))
            }
            "union" | "intersection" | "difference" => {
                let op = name.as_str().to_string();
                let mut other = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let other = other(ctx);
                    match (base_c(ctx), other) {
                        (Value::Set(a), Value::Set(b)) => Value::Set(match op.as_str() {
                            "union" => a.union(&b),
                            "intersection" => a.intersection(&b),
                            _ => a.difference(&b),
                        }),
                        (other, _) => other,
                    }
                }))
            }
            // `xs.first()` and `xs.last()`: the item at either end, or nothing.
            "first" | "last" => {
                let last = name.as_str() == "last";
                Some(Box::new(move |ctx| match base_c(ctx) {
                    Value::List(xs) if !xs.is_empty() => {
                        let at = if last { xs.len() - 1 } else { 0 };
                        xs[at].clone()
                    }
                    _ => Value::Unit,
                }))
            }
            // `xs.sum()`: the items added up; nothing to add is `0`.
            "sum" if args.is_empty() => {
                let saturate = self.saturates(base.span());
                let (faults, at) = (self.faults.clone(), base.span());
                Some(Box::new(move |ctx| match base_c(ctx) {
                    Value::List(xs) => xs.into_iter().fold(Value::Int(0), |acc, x| {
                        faults.arithmetic(BinOp::Add, &acc, &x, at);
                        eval_binary_in(BinOp::Add, acc, x, saturate)
                    }),
                    _ => Value::Int(0),
                }))
            }
            // `xs.insertAt(i, x)` and `xs.updateAt(i, x)`: a new list with `x`
            // put before the item at `i` (`i` may be the length, to put it
            // last), or in its place. A position the list does not have leaves
            // it as it was. `xs[i] = v` and `m[k] = v` come here too.
            "insertAt" | "updateAt" | PUT_ITEM | CHANGE_ITEM => {
                let insert = name.as_str() == "insertAt";
                let sets_key = name.as_str() == PUT_ITEM;
                let mut at = self.lower_expr(&args.first()?.value, payload_name);
                let mut item = self.lower_expr(&args.get(1)?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let key = at(ctx);
                    let at = key.as_int().and_then(|i| usize::try_from(i).ok());
                    let item = item(ctx);
                    match base_c(ctx) {
                        Value::Map(map) if sets_key => Value::Map(map.set(key, item)),
                        Value::List(mut xs) => {
                            // An `Int` put in a list of `Float`s is one.
                            let item = match item {
                                #[allow(clippy::cast_precision_loss)]
                                Value::Int(i)
                                    if xs.iter().any(|x| matches!(x, Value::Float(_))) =>
                                {
                                    Value::Float(i as f64)
                                }
                                item => item,
                            };
                            match at {
                                Some(i) if insert && i <= xs.len() => xs.insert(i, item),
                                Some(i) if !insert && i < xs.len() => xs[i] = item,
                                _ => {}
                            }
                            Value::List(xs)
                        }
                        other => other,
                    }
                }))
            }
            // `xs.get(i)`: the item at `i`, or nothing.
            "get" => {
                let mut at = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let at = at(ctx);
                    index_value(&base_c(ctx), &at, false)
                }))
            }
            "indexOf" => {
                let graphemes = self.counts_graphemes(base.span());
                let mut arg = self.lower_expr(&args.first()?.value, payload_name);
                Some(Box::new(move |ctx| {
                    let needle = arg(ctx);
                    let found = match (base_c(ctx), &needle) {
                        (Value::List(xs), _) => xs.iter().position(|x| structural_eq(x, &needle)),
                        (Value::Str(s), Value::Str(part)) => {
                            return Value::Int(index_of_text(&s, part, graphemes));
                        }
                        _ => None,
                    };
                    Value::Int(found.and_then(|i| i64::try_from(i).ok()).unwrap_or(-1))
                }))
            }
            // `xs.any(f)`, `xs.all(f)` and `xs.count(f)`: whether some, whether
            // every, or how many of the items `f` holds for. The first two stop
            // at the item that settles them.
            "any" | "all" | "count" => {
                let (param, body) = match &args.first()?.value {
                    Expr::Lambda { params, body, .. } => (params.first().cloned(), body.clone()),
                    _ => return None,
                };
                let (mut body_c, named) = self.lower_item_body(param, &body, payload_name);
                let which = name.clone();
                Some(Box::new(move |ctx| {
                    let items = match base_c(ctx) {
                        Value::List(xs) => xs,
                        _ => Vec::new(),
                    };
                    let mut items = items.into_iter();
                    let mut holds = |x| {
                        with_item(named.as_ref(), x, || body_c(ctx))
                            .0
                            .as_bool()
                            .unwrap_or(false)
                    };
                    match which.as_str() {
                        "any" => Value::Bool(items.any(holds)),
                        "all" => Value::Bool(items.all(holds)),
                        _ => Value::Int(items.fold(0, |held, x| held + i64::from(holds(x)))),
                    }
                }))
            }
            "sortBy" | "find" => {
                let (param, body) = match &args.first()?.value {
                    Expr::Lambda { params, body, .. } => (params.first().cloned(), body.clone()),
                    _ => return None,
                };
                let (mut body_c, named) = self.lower_item_body(param, &body, payload_name);
                let is_find = name.as_str() == "find";
                Some(Box::new(move |ctx| {
                    let Value::List(xs) = base_c(ctx) else {
                        return if is_find {
                            Value::Unit
                        } else {
                            Value::List(Vec::new())
                        };
                    };
                    if is_find {
                        return xs
                            .into_iter()
                            .find_map(|x| {
                                let (keep, item) = with_item(named.as_ref(), x, || body_c(ctx));
                                (keep.as_bool() == Some(true)).then_some(item)
                            })
                            .unwrap_or(Value::Unit);
                    }
                    // Each key computed once, then a stable sort by it.
                    let mut keyed: Vec<(Value, Value)> = xs
                        .into_iter()
                        .map(|x| with_item(named.as_ref(), x, || body_c(ctx)))
                        .collect();
                    keyed.sort_by(|a, b| value_order(&a.0, &b.0));
                    Value::List(keyed.into_iter().map(|(_, x)| x).collect())
                }))
            }
            "reduce" => {
                // `xs.reduce(init, (acc, x) => body)`: two parameters, bound by
                // name through `LAMBDA_ARGS` while the body is lowered.
                let mut init = self.lower_expr(&args.first()?.value, payload_name);
                let (params, body) = match &args.get(1)?.value {
                    Expr::Lambda { params, body, .. } if params.len() == 2 => {
                        (params.clone(), body.clone())
                    }
                    _ => return None,
                };
                let mark = self.lambda_params.len();
                self.lambda_params.extend(params.iter().cloned());
                let outer = payload_name.filter(|n| !params.contains(n));
                let mut body_c = self.lower_expr(&body, outer);
                self.lambda_params.truncate(mark);
                let (acc_name, elem_name) = (params[0].clone(), params[1].clone());
                Some(Box::new(move |ctx| {
                    let mut acc = init(ctx);
                    let Value::List(xs) = base_c(ctx) else {
                        return acc;
                    };
                    for x in xs {
                        let base = LAMBDA_ARGS.with(|a| {
                            let mut a = a.borrow_mut();
                            let base = a.len();
                            a.push((acc_name.clone(), acc));
                            a.push((elem_name.clone(), x));
                            base
                        });
                        acc = body_c(ctx);
                        LAMBDA_ARGS.with(|a| a.borrow_mut().truncate(base));
                    }
                    acc
                }))
            }
            "map" | "filter" => {
                // The predicate/transform must be a lambda (RFC-0027 §5). Lower
                // its body once with the parameter routed through the per-element
                // slot (like an event payload), evaluated per element below.
                let (param, body) = match &args.first()?.value {
                    Expr::Lambda { params, body, .. } => (params.first().cloned(), body.clone()),
                    _ => return None,
                };
                let (mut body_c, named) = self.lower_item_body(param, &body, payload_name);
                let is_map = name.as_str() == "map";
                Some(Box::new(move |ctx| {
                    let Value::List(xs) = base_c(ctx) else {
                        return Value::List(Vec::new());
                    };
                    // The receiver is owned. Reuse its storage across stages.
                    let mut xs = xs;
                    xs.retain_mut(|item| {
                        let owned = std::mem::replace(item, Value::Unit);
                        let (result, original) = with_item(named.as_ref(), owned, || body_c(ctx));
                        if is_map {
                            *item = result;
                            true
                        } else {
                            *item = original;
                            result.as_bool() == Some(true)
                        }
                    });
                    Value::List(xs)
                }))
            }
            _ => None,
        }
    }

    // ── actions (mutations & bare expressions) ──────────────────────────

    /// Evaluates an expression with no reactive scope active (an *action*, not a
    /// projection). Mutations route through the mark cascade; a mutation on a
    /// non-`var` l-value is [`CompileError::NotAssignable`].
    ///
    /// # Errors
    ///
    /// Returns [`CompileError::NotAssignable`] if a mutation targets something
    /// other than a `var`.
    pub fn eval_action(&mut self, expr: &Expr) -> Result<Value, CompileError> {
        if let Expr::Assign { target, .. } | Expr::Postfix { target, .. } = expr {
            if let Some(sig) = self.written_store_field(target) {
                let saturate = self.saturates(expr.span());
                match expr {
                    Expr::Assign { op, value, .. } => {
                        let rhs = if self.is_none_word(value) {
                            Value::Unit
                        } else {
                            self.eval_pure(value)
                        };
                        let (cur, at) = (self.ctx.peek_signal(sig), expr.span());
                        let new = assigned(*op, &cur, rhs, saturate, &self.faults, at);
                        self.ctx.write_signal(sig, new);
                    }
                    Expr::Postfix { op, .. } => {
                        let cur = self.ctx.peek_signal(sig).as_int().unwrap_or(0);
                        let new = stepped(*op, cur, saturate, &self.faults, expr.span());
                        self.ctx.write_signal(sig, Value::Int(new));
                    }
                    _ => {}
                }
                return Ok(Value::Unit);
            }
            if matches!(**target, Expr::Member { .. } | Expr::Index { .. })
                && self.resolve_theme_target(target).is_none()
            {
                if let Some(whole) = expr.field_write() {
                    return self.eval_action(&whole);
                }
            }
        }
        match expr {
            Expr::Postfix { target, op, span } => {
                let sig = self.resolve_var(target, *span)?;
                let cur = self.ctx.peek_signal(sig).as_int().unwrap_or(0);
                let saturate = self.saturates(expr.span());
                let new = stepped(*op, cur, saturate, &self.faults, expr.span());
                self.ctx.write_signal(sig, Value::Int(new));
                Ok(Value::Unit)
            }
            Expr::Assign {
                target,
                op,
                value,
                span,
            } => {
                let sig = self.resolve_var(target, *span)?;
                let rhs = if self.is_none_word(value) {
                    Value::Unit
                } else {
                    self.eval_pure(value)
                };
                let saturate = self.saturates(expr.span());
                let cur = self.ctx.peek_signal(sig);
                let new = assigned(*op, &cur, rhs, saturate, &self.faults, expr.span());
                self.ctx.write_signal(sig, new);
                Ok(Value::Unit)
            }
            // A brace action `=> { stmt* }` parses as a zero-parameter lambda
            // over a block (RFC-0019). Unwrap it and run each statement as an
            // action in order, so a multi-statement handler (e.g. the todo
            // "Add": `todos = todos.push(…)` then `draft = ""`) writes every
            // `var` it names, not just the last expression's value.
            Expr::Lambda { params, body, .. } if params.is_empty() => self.eval_action(body),
            // A `let` binds its value for the statements after it, as in a
            // lowered block: on the argument stack, under a name lowering
            // resolves there.
            Expr::Block(stmts, _) => {
                let shadowed = self.lambda_params.len();
                let base = LAMBDA_ARGS.with(|args| args.borrow().len());
                let mut last = Ok(Value::Unit);
                for (i, stmt) in stmts.iter().enumerate() {
                    if let Expr::Let { name, .. } = stmt {
                        let value = if asks_whether(stmt, stmts.get(i + 1)) {
                            self.probing(|s| s.eval_pure(stmt))
                        } else {
                            self.eval_pure(stmt)
                        };
                        LAMBDA_ARGS.with(|args| args.borrow_mut().push((name.clone(), value)));
                        self.lambda_params.push(name.clone());
                        last = Ok(Value::Unit);
                    } else {
                        last = self.eval_action(stmt);
                    }
                    if last.is_err() || RETURNING.with(std::cell::Cell::get) {
                        break;
                    }
                }
                self.lambda_params.truncate(shadowed);
                LAMBDA_ARGS.with(|args| args.borrow_mut().truncate(base));
                last
            }
            Expr::If {
                cond, then, els, ..
            } => {
                if self.eval_pure(cond).as_bool().unwrap_or(false) {
                    self.eval_action(then)
                } else if let Some(els) = els {
                    self.eval_action(els)
                } else {
                    Ok(Value::Unit)
                }
            }
            other => Ok(self.eval_pure(other)),
        }
    }

    /// Evaluates `expr` once, immediately, with no scope active (so nothing
    /// subscribes). Used to seed `var`s and to evaluate action operands.
    pub(super) fn eval_pure(&mut self, expr: &Expr) -> Value {
        // RFC-0028 §4: a call is an effect. `eval_pure` is every place a value
        // is *needed*, a `var` seed, an attribute, a memo body, so rejecting
        // it here rejects it in all of them at once, rather than in each of
        // them separately and eventually in all but one.
        if let Expr::ControllerCall { span, .. } = expr {
            self.errors.push(CompileError::EffectInPureContext {
                span: *span,
                context: "a value position".to_string(),
            });
            return Value::Unit;
        }
        // A `with` animation (RFC-0010) is driven here, at the single evaluation
        // chokepoint, so every animatable scalar prop (opacity/scale/translate/
        // rotate, all of which resolve through `eval_pure`) animates without
        // per-prop plumbing. A non-animated value takes the ordinary path.
        if let Expr::Animated { value, anim, span } = expr {
            return self.eval_animated(value, anim, self.anim_key(*span));
        }
        // An `anim.keyframes(…)` sequence (RFC-0025 §3) *is* the property value,
        // so it is driven at the same chokepoint: every animatable scalar (and
        // the coordinate pairs, which interpolate component-wise) gets keyframes
        // for free, with no per-prop plumbing.
        if crate::interp::anim::is_keyframes_call(expr) {
            return self.eval_keyframes(expr);
        }
        if let Some(value) = numeric_literal(expr) {
            return value;
        }
        // A tuple of numeric literals (`translate: (40, 0)`, an animation's
        // target or `from:`) is the commonest animated value. Lowering it would
        // box a closure per component only to call each once, so it is built
        // directly, the same value `lower_expr` would produce.
        if let Expr::Tuple(args, _) = expr {
            if args.iter().all(|arg| numeric_literal(&arg.value).is_some()) {
                return Value::Tuple(
                    args.iter()
                        .map(|arg| {
                            let value = numeric_literal(&arg.value).unwrap_or(Value::Unit);
                            (arg.name.clone(), value)
                        })
                        .collect(),
                );
            }
        }
        let mut compute = self.lower_expr(expr, None);
        compute(&mut self.ctx)
    }

    /// Evaluates `expr` as an `f32`, falling back to `default` for a
    /// non-numeric result (the checker restricts these positions to numbers).
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    pub(super) fn eval_number(&mut self, expr: &Expr, default: f32) -> f32 {
        match self.eval_pure(expr) {
            Value::Float(f) => f as f32,
            Value::Int(n) => n as f32,
            _ => default,
        }
    }

    /// A write (`=`, `+=`, `-=`, `++`, `--`) where it cannot be made: outside
    /// an action it is [`CompileError::EffectInPureContext`], and to something
    /// that is no `var` or binding (a `let`, a parameter, a loop variable, a
    /// literal) it is [`CompileError::NotAssignable`]. Either way it is told
    /// once, here, and what it would have done is nothing. `None` when the
    /// write is fine. A field or an item as the target is step 9's.
    fn refuse_write_here(&mut self, target: &Expr, span: Span) -> Option<Lowered> {
        if self.bridge.action_depth == 0 {
            // Lowered all the same, so what is wrong inside it is told too.
            self.errors.push(CompileError::EffectInPureContext {
                span,
                context: "a value position".to_string(),
            });
            return None;
        }
        if matches!(target, Expr::Member { .. } | Expr::Index { .. }) {
            return None;
        }
        // A name nothing binds is the checker's `UnknownName`, not this.
        if matches!(target, Expr::Ident(name, _) if self.env.lookup(name).is_none()) {
            return None;
        }
        if let Err(error) = self.resolve_var(target, span) {
            self.errors.push(error);
            return Some(Box::new(|_| Value::Unit));
        }
        None
    }

    /// The signal a write to `target` is for, when `target` is the field of
    /// the handle of a store.
    fn written_store_field(&self, target: &Expr) -> Option<SignalId> {
        let Expr::Member { base, field, .. } = target else {
            return None;
        };
        self.store_signal(base, field)
    }

    fn resolve_var(&self, target: &Expr, span: Span) -> Result<SignalId, CompileError> {
        if let Expr::Ident(name, _) = target {
            if let Some(Value::Signal(sig)) = self.env.lookup(name) {
                return Ok(*sig);
            }
        }
        // `theme.dark = …` writes the reactive scheme signal (RFC-0022 §1), so a
        // scheme flip drives Mark-and-Pull across every token reference, and
        // `theme.darkColors = …` the colours over it (RFC-0086).
        if let Some(sig) = self.resolve_theme_target(target) {
            return Ok(sig);
        }
        Err(CompileError::NotAssignable { span })
    }

    /// Lowers an action expression to an event handler closure, capturing any optional payload bindings.
    ///
    /// # Errors
    ///
    /// Returns a [`CompileError`] if variable resolution or assignment validation fails.
    #[allow(clippy::needless_pass_by_value)]
    pub fn lower_action(
        &mut self,
        expr: &Expr,
        payload_name: Option<Symbol>,
    ) -> Result<Action, CompileError> {
        // A brace action `=> { stmt* }` parses as a zero-parameter lambda over a
        // block (RFC-0019). Lower the block body directly, its statements each
        // lower to a signal write, so a multi-statement handler runs every
        // statement, not the inert lambda value (which lowers to `Unit`).
        let expr = match expr {
            Expr::Lambda { params, body, .. } if params.is_empty() => body.as_ref(),
            other => other,
        };
        let place = self.action_place(payload_name.as_ref());
        if let Some(kept) = self.action_cache.find(expr, &place, &self.env) {
            return Ok(kept);
        }
        let (errors, diagnostics, edits) = (
            self.errors.len(),
            self.bridge.diagnostics.borrow().len(),
            self.ctx.edits(),
        );
        let mut compute = self.in_action_position(|s| s.lower_expr(expr, payload_name.as_ref()));
        let action: Action = Box::new(move |ctx, payload| {
            CURRENT_PAYLOAD.with(|cell| {
                *cell.borrow_mut() = payload.cloned();
            });
            RETURNING.with(|r| r.set(false));
            let _ = compute(ctx);
            RETURNING.with(|r| r.set(false));
            CURRENT_PAYLOAD.with(|cell| {
                *cell.borrow_mut() = None;
            });
        });
        let pure = self.errors.len() == errors
            && self.bridge.diagnostics.borrow().len() == diagnostics
            && self.ctx.edits() == edits;
        Ok(if pure {
            self.action_cache.keep(expr, place, &self.env, action)
        } else {
            action
        })
    }

    /// Where an action is being lowered, besides the names in sight.
    fn action_place(&self, payload: Option<&Symbol>) -> super::action_cache::Place {
        super::action_cache::Place {
            payload: payload.cloned(),
            inst: self.cur_inst,
            row: self.anim_slot.row,
            leave: self.anim_slot.leave,
            action_depth: self.bridge.action_depth,
            pure_depth: self.pure_depth,
            lambda_params: self.lambda_params.clone(),
            inlining: self.inlining.clone(),
            inlined_params: self.inlined_params.clone(),
        }
    }
}

/// Whether `held` is the `let` of an `if let`, given the statement after it:
/// the parser writes one as the value held and then asked for.
fn asks_whether(held: &Expr, next: Option<&Expr>) -> bool {
    matches!(
        (held, next),
        (Expr::Let { span, .. }, Some(Expr::If { cond, .. }))
            if matches!(&**cond, Expr::Binary { op: BinOp::Ne, span: asked, .. } if asked == span)
    )
}

/// Every call to `now` / `nowUtc` in `expr` that names the built-in rather
/// than a parameter of the same name.
fn clock_calls(expr: &Expr, params: &[Symbol], out: &mut Vec<(Span, String)>) {
    if let Expr::Call { callee, span, .. } = expr {
        if let Expr::Ident(name, _) = callee.as_ref() {
            if matches!(name.as_str(), "now" | "nowUtc") && !params.contains(name) {
                out.push((*span, name.as_str().to_string()));
            }
        }
    }
    for child in super::measure::children(expr) {
        clock_calls(child, params, out);
    }
}

/// What a `var` holding `cur` holds after `var op= value`. A `Float` keeps
/// being one: an `Int` written to it is converted, and `+=` and `-=` add as
/// `Float`s when either side is.
/// `n++` and `n--`: one more or one less, wrapping or stopping at the end of
/// the range, as `+` does.
fn stepped(op: PostfixOp, cur: i64, saturate: bool, faults: &Faults, at: Span) -> i64 {
    match op {
        PostfixOp::Inc if cur == i64::MAX => faults.overflow("++", at),
        PostfixOp::Dec if cur == i64::MIN => faults.overflow("--", at),
        _ => {}
    }
    match (op, saturate) {
        (PostfixOp::Inc, true) => cur.saturating_add(1),
        (PostfixOp::Inc, false) => cur.wrapping_add(1),
        (PostfixOp::Dec, true) => cur.saturating_sub(1),
        (PostfixOp::Dec, false) => cur.wrapping_sub(1),
    }
}

fn assigned(
    op: AssignOp,
    cur: &Value,
    value: Value,
    saturate: bool,
    faults: &Faults,
    at: Span,
) -> Value {
    #[allow(clippy::cast_precision_loss)]
    let float = |v: &Value| match v {
        Value::Float(f) => Some(*f),
        Value::Int(i) => Some(*i as f64),
        _ => None,
    };
    match op {
        AssignOp::Assign => match (cur, value) {
            #[allow(clippy::cast_precision_loss)]
            (Value::Float(_), Value::Int(i)) => Value::Float(i as f64),
            (_, value) => value,
        },
        AssignOp::Add | AssignOp::Sub => {
            let sign = if op == AssignOp::Add { 1.0 } else { -1.0 };
            if matches!(cur, Value::Float(_)) || matches!(value, Value::Float(_)) {
                return Value::Float(
                    float(cur).unwrap_or(0.0) + sign * float(&value).unwrap_or(0.0),
                );
            }
            let (cur, value) = (cur.as_int().unwrap_or(0), value.as_int().unwrap_or(0));
            let fits = if op == AssignOp::Add {
                cur.checked_add(value)
            } else {
                cur.checked_sub(value)
            };
            if fits.is_none() {
                faults.overflow(if op == AssignOp::Add { "+=" } else { "-=" }, at);
            }
            Value::Int(match (op == AssignOp::Add, saturate) {
                (true, true) => cur.saturating_add(value),
                (true, false) => cur.wrapping_add(value),
                (false, true) => cur.saturating_sub(value),
                (false, false) => cur.wrapping_sub(value),
            })
        }
    }
}
