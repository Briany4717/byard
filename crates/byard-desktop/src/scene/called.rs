//! The calls a scene was made, and how a test says which it expects.

use std::fmt;

use byard_core::bridge::HostValue;
use byard_core::cap::json::{host_to_json, json_to_host};
use serde_json::Value;

/// A call that acts, as a scene wrote it down.
#[derive(Clone, Debug, PartialEq)]
pub struct Called {
    /// The service.
    pub controller: String,
    /// The method.
    pub method: String,
    /// What it was called with.
    pub args: Vec<HostValue>,
}

/// `Audio.setVolume("output:analog", 0.5)`, which [`Expected::parse`] reads.
impl fmt::Display for Called {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}(", self.controller, self.method)?;
        for (at, arg) in self.args.iter().enumerate() {
            let comma = if at == 0 { "" } else { ", " };
            match arg {
                HostValue::Unit => write!(f, "{comma}none")?,
                arg => write!(f, "{comma}{}", host_to_json(arg))?,
            }
        }
        f.write_str(")")
    }
}

/// A call a test expects: `Audio.setVolume("output:analog", _)`.
#[derive(Clone, Debug, PartialEq)]
pub struct Expected {
    controller: String,
    method: String,
    /// `None` for `_`, any value.
    args: Vec<Option<HostValue>>,
    written: String,
}

impl fmt::Display for Expected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.written)
    }
}

impl Expected {
    /// Reads a call as it is written in a view, with values for its arguments
    /// and `_` for one that may be any.
    ///
    /// # Errors
    ///
    /// What of it is no such call.
    pub fn parse(text: &str) -> Result<Self, String> {
        let shape = || {
            format!(
                "`{text}` is no call: one is written `Audio.setVolume(\"output:analog\", _)`, with \
                 values as JSON has them and `_` for any"
            )
        };
        let (name, rest) = text.split_once('(').ok_or_else(shape)?;
        let (controller, method) = name.split_once('.').ok_or_else(shape)?;
        let is_name = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
        let (controller, method) = (controller.trim(), method.trim());
        if !is_name(controller) || !is_name(method) {
            return Err(shape());
        }
        let rest = rest.trim_end().strip_suffix(')').ok_or_else(shape)?;
        Ok(Self {
            controller: controller.into(),
            method: method.into(),
            args: arguments(rest).ok_or_else(shape)?,
            written: text.into(),
        })
    }

    /// Whether `call` is it.
    #[must_use]
    pub fn is(&self, call: &Called) -> bool {
        self.controller == call.controller
            && self.method == call.method
            && self.args.len() == call.args.len()
            && self
                .args
                .iter()
                .zip(&call.args)
                .all(|(expected, arg)| expected.as_ref().is_none_or(|value| same(value, arg)))
    }
}

/// Which of `expected`, in their order, `calls` does not have: `Err` with the
/// first of them. Others may be between them. `Ok` with how many calls it took
/// to find them all.
pub(super) fn find<'a>(expected: &'a [Expected], calls: &[Called]) -> Result<usize, &'a Expected> {
    let mut read = 0;
    for call in expected {
        let found = calls[read..].iter().position(|made| call.is(made));
        read += found.ok_or(call)? + 1;
    }
    Ok(read)
}

fn arguments(text: &str) -> Option<Vec<Option<HostValue>>> {
    let mut rest = text.trim_start();
    let mut args = Vec::new();
    while !rest.is_empty() {
        let word = |word: &str| {
            let rest = rest.strip_prefix(word)?.trim_start();
            (rest.is_empty() || rest.starts_with(',')).then_some(rest)
        };
        let (arg, after) = if let Some(after) = word("_") {
            (None, after)
        } else if let Some(after) = word("none") {
            (Some(HostValue::Unit), after)
        } else {
            let mut values = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
            let value = values.next()?.ok()?;
            (
                Some(json_to_host(&value)),
                rest[values.byte_offset()..].trim_start(),
            )
        };
        args.push(arg);
        rest = match after.strip_prefix(',') {
            Some(more) if !more.trim().is_empty() => more.trim_start(),
            None if after.is_empty() => after,
            _ => return None,
        };
    }
    Some(args)
}

/// Whether two values are one: `1` and `1.0` are, since a view that passes a
/// number to a `Float` may have either.
#[allow(
    clippy::cast_precision_loss,
    reason = "a number a test writes is far below where an `Int` and a `Float` part"
)]
fn same(a: &HostValue, b: &HostValue) -> bool {
    match (a, b) {
        (HostValue::Int(a), HostValue::Float(b)) | (HostValue::Float(b), HostValue::Int(a)) => {
            (*a as f64 - b).abs() < f64::EPSILON
        }
        (HostValue::List(a), HostValue::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (HostValue::Record(a), HostValue::Record(b)) => {
            a.len() == b.len()
                && a.iter().all(|(name, a)| {
                    b.iter()
                        .find(|(other, _)| other == name)
                        .is_some_and(|(_, b)| same(a, b))
                })
        }
        (a, b) => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(args: Vec<HostValue>) -> Called {
        Called {
            controller: "Audio".into(),
            method: "setVolume".into(),
            args,
        }
    }

    #[test]
    fn a_call_is_read_back_as_it_was_written_down() {
        let made = call(vec![
            HostValue::Str("a \"b\"".into()),
            HostValue::Float(0.5),
            HostValue::Unit,
            HostValue::List(vec![HostValue::Int(1), HostValue::Bool(true)]),
        ]);
        let written = made.to_string();
        assert_eq!(
            written,
            r#"Audio.setVolume("a \"b\"", 0.5, none, [1,true])"#
        );
        assert!(Expected::parse(&written).unwrap().is(&made));
    }

    #[test]
    fn an_argument_may_be_any_value_and_a_number_may_be_written_either_way() {
        let made = call(vec![HostValue::Str("x".into()), HostValue::Float(1.0)]);
        for (written, is) in [
            ("Audio.setVolume(\"x\", _)", true),
            ("Audio.setVolume(_, 1)", true),
            (" Audio . setVolume( _ , 1.0 ) ", true),
            ("Audio.setVolume(\"y\", _)", false),
            ("Audio.setVolume(_)", false),
            ("Audio.mute(_, _)", false),
            ("Radio.setVolume(_, _)", false),
        ] {
            assert_eq!(Expected::parse(written).unwrap().is(&made), is, "{written}");
        }
    }

    #[test]
    fn what_is_no_call_says_how_one_is_written() {
        for wrong in [
            "Audio",
            "Audio.mute",
            "mute()",
            "Audio.mute(",
            "Audio.mute(x)",
            "Audio.mute(1,)",
            "Audio.mute(1 2)",
        ] {
            let said = Expected::parse(wrong).unwrap_err();
            assert!(said.contains("is no call"), "{wrong}: {said}");
        }
        assert!(Expected::parse("Audio.mute()").is_ok());
    }

    #[test]
    fn calls_are_found_in_their_order_with_others_between_them() {
        let made = |n| call(vec![HostValue::Int(n)]);
        let calls = [made(1), made(2), made(3)];
        let expected = |written: &[&str]| {
            written
                .iter()
                .map(|w| Expected::parse(&format!("Audio.setVolume({w})")).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(find(&expected(&["1", "3"]), &calls), Ok(3));
        assert_eq!(find(&expected(&["_"]), &calls), Ok(1));
        let backwards = expected(&["2", "1"]);
        assert_eq!(find(&backwards, &calls), Err(&backwards[1]));
    }
}
