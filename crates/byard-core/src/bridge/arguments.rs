//! The arguments of a call, checked before the method runs, and its answer,
//! checked before it is sent.
//!
//! A conversion is lenient about shapes (`FromHostValue::from_host` always gives
//! a value), but a call that hands a method a number its type cannot hold, or
//! the wrong number of arguments, is a mistake in the view, and running the
//! method on a number nobody wrote hides it. Such a call answers with an error
//! instead, of the kind `bad_argument`, that names the method and the argument.
//! An answer with a number no view can hold is an error of the kind `bad_reply`
//! in the same way.

use std::fmt;

use super::{FromHostValue, HostValue, IntoHostValue};

/// Why a value from a view cannot be a value of the Rust type it is for: what
/// [`FromHostValue::try_from_host`] answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostValueError {
    /// Where in the value, `address.zip` or `[2]`. Empty for all of it.
    path: String,
    message: String,
}

impl HostValueError {
    /// An error about the value itself. `message` says what is wrong with it,
    /// as in "300 is not a `u8`, which goes from 0 to 255".
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            path: String::new(),
            message: message.into(),
        }
    }

    /// The same error, of a value that is the field `name` of a record.
    #[must_use]
    pub fn in_field(mut self, name: &str) -> Self {
        let joint = if self.path.is_empty() || self.path.starts_with('[') {
            ""
        } else {
            "."
        };
        self.path = format!("{name}{joint}{}", self.path);
        self
    }

    /// The same error, of a value that is the item at `index` of a list.
    #[must_use]
    pub fn in_item(self, index: usize) -> Self {
        self.in_field(&format!("[{index}]"))
    }

    /// Where the value that does not fit is, from the outermost one:
    /// `address.zip`, `levels[2]`, or nothing for the value itself.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// What is wrong with it.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for HostValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.path.is_empty() {
            write!(f, "`{}`: ", self.path)?;
        }
        f.write_str(&self.message)
    }
}

impl std::error::Error for HostValueError {}

/// Whether `value`, when it is a number, is within the integer type `name`,
/// which goes from `min` to `max`. A fraction is cut off, so 255.9 is a `u8`.
/// Anything that is not a number is left to the conversion.
#[allow(
    clippy::cast_precision_loss,
    reason = "the ends of every type but `i64` are exact, and one past the end of `i64` is a power of two"
)]
pub(super) fn integer_fits(
    value: &HostValue,
    name: &str,
    min: i64,
    max: i64,
) -> Result<(), HostValueError> {
    let (fits, written) = match value {
        HostValue::Int(n) => ((min..=max).contains(n), n.to_string()),
        HostValue::Float(f) => {
            let whole = f.trunc();
            (
                whole >= min as f64 && whole < max as f64 + 1.0,
                f.to_string(),
            )
        }
        _ => return Ok(()),
    };
    if fits {
        return Ok(());
    }
    let article = if name.starts_with('i') { "an" } else { "a" };
    Err(HostValueError::new(format!(
        "{written} is not {article} `{name}`, which goes from {min} to {max}"
    )))
}

/// The arguments of one call, taken in order.
///
/// What `#[byard_controller]` writes at the start of a method's dispatch. A
/// controller written by hand can use it too:
///
/// ```
/// use byard_core::bridge::{Arguments, HostValue};
///
/// let values = vec![HostValue::Int(3), HostValue::Int(300)];
/// let mut args = Arguments::new("setVolume", &["channel", "level"], values)?;
/// let channel: u8 = args.take()?;
/// assert_eq!(channel, 3);
/// let level: Result<u8, HostValue> = args.take();
/// assert!(level.is_err(), "300 is no `u8`");
/// # Ok::<(), HostValue>(())
/// ```
#[derive(Debug)]
pub struct Arguments {
    method: &'static str,
    params: &'static [&'static str],
    values: std::vec::IntoIter<HostValue>,
    given: usize,
    taken: usize,
}

impl Arguments {
    /// The arguments `values` of a call to `method`, whose parameters are named
    /// `params`.
    ///
    /// # Errors
    ///
    /// The error to answer the call with, when there are more arguments than
    /// parameters.
    pub fn new(
        method: &'static str,
        params: &'static [&'static str],
        values: Vec<HostValue>,
    ) -> Result<Self, HostValue> {
        let given = values.len();
        let args = Self {
            method,
            params,
            values: values.into_iter(),
            given,
            taken: 0,
        };
        if given > params.len() {
            let takes = counted(params.len());
            let message = format!("{} takes {takes}, and this call gives {given}", args.call());
            return Err(refused(BAD_ARGUMENT, &message, ""));
        }
        Ok(args)
    }

    /// The next argument.
    ///
    /// # Errors
    ///
    /// The error to answer the call with, when the argument is missing and may
    /// not be, or does not fit `T`.
    pub fn take<T: FromHostValue>(&mut self) -> Result<T, HostValue> {
        self.take_inner(false)
    }

    /// The next argument, marked `secret` (RFC-0083 §7): a conversion error
    /// uses `"invalid value"` so no secret value is echoed in `bad_argument`.
    ///
    /// # Errors
    ///
    /// The error to answer the call with, when the argument is missing and may
    /// not be, or does not fit `T`.
    pub fn take_secret<T: FromHostValue>(&mut self) -> Result<T, HostValue> {
        self.take_inner(true)
    }

    fn take_inner<T: FromHostValue>(&mut self, secret: bool) -> Result<T, HostValue> {
        let name = self.params.get(self.taken).copied().unwrap_or("argument");
        self.taken += 1;
        let Some(value) = self.values.next() else {
            return T::left_out().ok_or_else(|| {
                let given = counted(self.given);
                let message = format!(
                    "{} needs `{name}`, and this call gives {given}",
                    self.call()
                );
                refused(BAD_ARGUMENT, &message, name)
            });
        };
        T::try_from_host(value).map_err(|error| {
            let error = error.in_field(name);
            let reason = if secret {
                "invalid value"
            } else {
                error.message.as_str()
            };
            let message = format!(
                "`{}` cannot take its argument `{}`: {}",
                self.method, error.path, reason
            );
            refused(BAD_ARGUMENT, &message, &error.path)
        })
    }

    /// The method with its parameters, as in `` `moveTo(x, y)` ``.
    fn call(&self) -> String {
        format!("`{}({})`", self.method, self.params.join(", "))
    }
}

/// How many arguments, in words.
fn counted(n: usize) -> String {
    match n {
        0 => "no arguments".to_string(),
        1 => "1 argument".to_string(),
        n => format!("{n} arguments"),
    }
}

/// The kind of the error for an argument that does not fit.
const BAD_ARGUMENT: &str = "bad_argument";
/// The kind of the error for an answer that does not cross.
const BAD_REPLY: &str = "bad_reply";

/// What the controller method `method` answers with `value`: the value as it
/// crosses, or, for one that does not, the error the call is answered with.
///
/// What `#[byard_controller]` writes around an answer and around each item of a
/// stream.
///
/// # Errors
///
/// An error of the kind `bad_reply`, when `value` has no boundary value.
pub fn reply<T: IntoHostValue>(method: &str, value: T) -> Result<HostValue, HostValue> {
    value.try_into_host().map_err(|error| {
        let whose = if error.path.is_empty() {
            String::new()
        } else {
            format!(" in `{}`", error.path)
        };
        let message = format!(
            "`{method}` answered what no view can hold{whose}: {}",
            error.message
        );
        refused(BAD_REPLY, &message, &error.path)
    })
}

/// What a call to `method` that failed with `error` is answered with.
///
/// What `#[byard_controller]` writes around the error of a method.
pub fn failure<E: IntoHostValue>(method: &str, error: E) -> HostValue {
    reply(method, error).unwrap_or_else(|refusal| refusal)
}

/// The error a call whose arguments or answer do not fit is answered with.
/// `path` is the argument, and where in it, as in an error of kind `shape`.
pub(super) fn refused(kind: &str, message: &str, path: &str) -> HostValue {
    let mut error = crate::cap::error(kind, message);
    if let HostValue::Record(fields) = &mut error {
        fields.push(("path".to_string(), HostValue::Str(path.to_string())));
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fits<T: FromHostValue>(value: HostValue) -> Result<T, String> {
        T::try_from_host(value).map_err(|e| e.to_string())
    }

    #[test]
    fn an_integer_out_of_range_does_not_fit() {
        assert_eq!(fits::<u8>(HostValue::Int(255)), Ok(255));
        assert_eq!(
            fits::<u8>(HostValue::Int(256)),
            Err("256 is not a `u8`, which goes from 0 to 255".to_string())
        );
        assert_eq!(fits::<i8>(HostValue::Int(-128)), Ok(-128));
        assert!(fits::<i8>(HostValue::Int(-129)).is_err());
        assert_eq!(fits::<u32>(HostValue::Int(0xFFFF_FFFF)), Ok(u32::MAX));
        assert!(fits::<u32>(HostValue::Int(-1)).is_err());
        assert_eq!(fits::<i64>(HostValue::Int(i64::MIN)), Ok(i64::MIN));
    }

    #[test]
    fn a_float_is_cut_to_its_whole_part_and_that_has_to_fit() {
        assert_eq!(fits::<u8>(HostValue::Float(255.9)), Ok(255));
        assert_eq!(fits::<u8>(HostValue::Float(-0.5)), Ok(0));
        for value in [256.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(fits::<u8>(HostValue::Float(value)).is_err(), "{value}");
        }
        // The largest float below 2^63 is an `i64`, and 2^63 is not.
        assert_eq!(
            fits::<i64>(HostValue::Float(9_223_372_036_854_774_784.0)),
            Ok(9_223_372_036_854_774_784)
        );
        assert!(fits::<i64>(HostValue::Float(9_223_372_036_854_775_808.0)).is_err());
        assert_eq!(
            fits::<i64>(HostValue::Float(-9_223_372_036_854_775_808.0)),
            Ok(i64::MIN)
        );
    }

    #[test]
    fn a_conversion_that_cannot_refuse_gives_the_nearest_number() {
        assert_eq!(u8::from_host(HostValue::Int(300)), 255);
        assert_eq!(u8::from_host(HostValue::Float(300.0)), 255);
        assert_eq!(u32::from_host(HostValue::Int(-1)), 0);
        assert_eq!(i16::from_host(HostValue::Int(-40_000)), i16::MIN);
    }

    #[test]
    fn what_does_not_fit_inside_a_list_or_an_option_says_where() {
        let list = |n| HostValue::List(vec![HostValue::Int(1), HostValue::Int(n)]);
        assert_eq!(fits::<Vec<u8>>(list(2)), Ok(vec![1, 2]));
        assert_eq!(
            fits::<Vec<u8>>(list(-2)),
            Err("`[1]`: -2 is not a `u8`, which goes from 0 to 255".to_string())
        );
        assert_eq!(fits::<Option<u8>>(HostValue::Unit), Ok(None));
        assert!(fits::<Option<u8>>(HostValue::Int(256)).is_err());
        let nested = HostValue::List(vec![list(1), list(999)]);
        assert_eq!(
            Vec::<Vec<u8>>::try_from_host(nested)
                .map_err(|e| e.in_field("rows").path().to_string()),
            Err("rows[1][1]".to_string())
        );
    }

    /// A value of another shape is still what its type makes of nothing: only a
    /// number has a range to be out of.
    #[test]
    fn another_shape_is_converted_as_before() {
        assert_eq!(fits::<u8>(HostValue::Str("old".into())), Ok(0));
        assert_eq!(fits::<Vec<u8>>(HostValue::Int(900)), Ok(Vec::new()));
        assert_eq!(fits::<String>(HostValue::Int(900)), Ok("900".to_string()));
    }

    #[test]
    fn only_an_option_may_be_left_out() {
        let none = || Vec::new();
        let args = |values| Arguments::new("find", &["name"], values);
        let Ok(mut left) = args(none()) else {
            panic!("no arguments are not too many");
        };
        assert_eq!(left.take::<Option<String>>(), Ok(None));
        let Ok(mut left) = args(none()) else {
            panic!("no arguments are not too many");
        };
        let error = left.take::<String>();
        let path = error.as_ref().err().and_then(|e| e.field("path"));
        assert_eq!(path, Some(&HostValue::Str("name".into())));
    }

    #[test]
    fn take_secret_does_not_echo_invalid_value() {
        let Ok(mut args) = Arguments::new("login", &["pin"], vec![HostValue::Int(999_999)]) else {
            panic!("one argument is not too many");
        };
        let Err(error) = args.take_secret::<u8>() else {
            panic!("999999 is not a u8");
        };
        assert_eq!(
            error.field("kind"),
            Some(&HostValue::Str("bad_argument".into()))
        );
        assert_eq!(error.field("path"), Some(&HostValue::Str("pin".into())));
        let Some(HostValue::Str(message)) = error.field("message") else {
            panic!("missing message");
        };
        assert!(
            !message.contains("999999"),
            "secret value leaked in error message: {message}"
        );
        assert!(
            message.contains("invalid value"),
            "unexpected message: {message}"
        );
    }
}
