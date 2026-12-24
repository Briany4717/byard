//! What a message carries.

use crate::signature;

/// A value of any D-Bus type.
///
/// Built from Rust values with `From`, and read with the accessors, which
/// answer `None` for a value of another type:
///
/// ```
/// # #[cfg(all(unix, not(target_os = "macos")))] {
/// use byard_dbus::Value;
///
/// let hints = Value::record([("urgency", Value::Byte(2)), ("transient", true.into())]);
/// assert_eq!(hints.get("urgency").and_then(Value::as_int), Some(2));
/// assert_eq!(hints.get("transient").and_then(Value::as_bool), Some(true));
/// # }
/// ```
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// `y`
    Byte(u8),
    /// `b`
    Bool(bool),
    /// `n`
    Int16(i16),
    /// `q`
    Uint16(u16),
    /// `i`
    Int32(i32),
    /// `u`
    Uint32(u32),
    /// `x`
    Int64(i64),
    /// `t`
    Uint64(u64),
    /// `d`
    Double(f64),
    /// `s`
    Str(String),
    /// `o`, the path of an object.
    Path(String),
    /// `g`, a type signature.
    Signature(String),
    /// `h`: which of the file descriptors sent beside the message. None ever
    /// are (see the crate's documentation), so there is nothing it leads to.
    Descriptor(u32),
    /// `ay`, which is what a picture is, kept as the bytes it is.
    Bytes(Vec<u8>),
    /// `a`, and the type of its items, which an empty one has too.
    Array(Array),
    /// `a{…}`
    Dict(Dict),
    /// `(…)`
    Struct(Vec<Value>),
    /// `v`: a value that says its type.
    Variant(Box<Value>),
}

/// An array, with the type of its items.
#[derive(Clone, Debug, PartialEq)]
pub struct Array {
    pub(crate) element: Box<str>,
    pub(crate) items: Vec<Value>,
}

/// A dictionary, with the types of its keys and values.
#[derive(Clone, Debug, PartialEq)]
pub struct Dict {
    /// The key's type and the value's, one after the other: `sv`.
    pub(crate) entry: Box<str>,
    pub(crate) entries: Vec<(Value, Value)>,
}

impl Value {
    /// An array whose items have the type `element`. Sending it fails when one
    /// of them has another.
    #[must_use]
    pub fn array(element: &str, items: Vec<Self>) -> Self {
        Self::Array(Array {
            element: element.into(),
            items,
        })
    }

    /// An array of texts, `as`.
    #[must_use]
    pub fn texts<'a>(items: impl IntoIterator<Item = &'a str>) -> Self {
        Self::array("s", items.into_iter().map(Self::from).collect())
    }

    /// A dictionary from keys of the type `key` to values of the type `value`.
    /// Sending it fails when one of them has another.
    #[must_use]
    pub fn dict(key: &str, value: &str, entries: Vec<(Self, Self)>) -> Self {
        let mut entry = String::with_capacity(key.len() + value.len());
        entry.push_str(key);
        entry.push_str(value);
        Self::Dict(Dict {
            entry: entry.into(),
            entries,
        })
    }

    /// `a{sv}`, a value of any type for each name: what most of D-Bus calls
    /// properties, options or hints.
    #[must_use]
    pub fn record<'a>(fields: impl IntoIterator<Item = (&'a str, Self)>) -> Self {
        let entries = fields
            .into_iter()
            .map(|(name, value)| (name.into(), value.into_variant()))
            .collect();
        Self::dict("s", "v", entries)
    }

    /// This value inside a variant.
    #[must_use]
    pub fn into_variant(self) -> Self {
        Self::Variant(Box::new(self))
    }

    /// The value itself, out of the variants it came in.
    #[must_use]
    pub fn plain(&self) -> &Self {
        let mut value = self;
        while let Self::Variant(inner) = value {
            value = inner;
        }
        value
    }

    /// As [`plain`](Self::plain), taking the value.
    #[must_use]
    pub fn into_plain(self) -> Self {
        let mut value = self;
        while let Self::Variant(inner) = value {
            value = *inner;
        }
        value
    }

    /// The text of a string, an object's path or a signature.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self.plain() {
            Self::Str(text) | Self::Path(text) | Self::Signature(text) => Some(text),
            _ => None,
        }
    }

    /// The text of a string or an object's path, taking the value.
    #[must_use]
    pub fn into_string(self) -> Option<String> {
        match self.into_plain() {
            Self::Str(text) | Self::Path(text) => Some(text),
            _ => None,
        }
    }

    /// A boolean.
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match *self.plain() {
            Self::Bool(value) => Some(value),
            _ => None,
        }
    }

    /// A whole number of any width, which senders choose as they like. `None`
    /// for one that does not fit.
    #[must_use]
    pub fn as_int(&self) -> Option<i64> {
        Some(match *self.plain() {
            Self::Byte(v) => v.into(),
            Self::Int16(v) => v.into(),
            Self::Uint16(v) => v.into(),
            Self::Int32(v) => v.into(),
            Self::Uint32(v) => v.into(),
            Self::Int64(v) => v,
            Self::Uint64(v) => v.try_into().ok()?,
            _ => return None,
        })
    }

    /// A number with decimals.
    #[must_use]
    pub fn as_double(&self) -> Option<f64> {
        match *self.plain() {
            Self::Double(value) => Some(value),
            _ => None,
        }
    }

    /// The items of an array or the fields of a structure, in order.
    #[must_use]
    pub fn items(&self) -> Option<&[Self]> {
        match self.plain() {
            Self::Array(array) => Some(&array.items),
            Self::Struct(fields) => Some(fields),
            _ => None,
        }
    }

    /// As [`items`](Self::items), taking the value.
    #[must_use]
    pub fn into_items(self) -> Option<Vec<Self>> {
        match self.into_plain() {
            Self::Array(array) => Some(array.items),
            Self::Struct(fields) => Some(fields),
            _ => None,
        }
    }

    /// The bytes of an `ay`, taking the value, since they may be a picture's.
    #[must_use]
    pub fn into_bytes(self) -> Option<Vec<u8>> {
        match self.into_plain() {
            Self::Bytes(bytes) => Some(bytes),
            _ => None,
        }
    }

    /// The entries of a dictionary, in the order they came.
    #[must_use]
    pub fn entries(&self) -> Option<&[(Self, Self)]> {
        match self.plain() {
            Self::Dict(dict) => Some(&dict.entries),
            _ => None,
        }
    }

    /// As [`entries`](Self::entries), taking the value, since one of them may be
    /// a picture.
    #[must_use]
    pub fn into_entries(self) -> Option<Vec<(Self, Self)>> {
        match self.into_plain() {
            Self::Dict(dict) => Some(dict.entries),
            _ => None,
        }
    }

    /// The value a dictionary has for the text `key`, out of its variant.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Self> {
        self.entries()?
            .iter()
            .find(|(name, _)| name.as_str() == Some(key))
            .map(|(_, value)| value.plain())
    }

    /// This value's type, `a{sv}`.
    #[must_use]
    pub fn signature(&self) -> String {
        let mut out = String::new();
        self.sign(&mut out);
        out
    }

    /// Writes this value's type at the end of `out`.
    pub(crate) fn sign(&self, out: &mut String) {
        match self {
            Self::Byte(_) => out.push('y'),
            Self::Bool(_) => out.push('b'),
            Self::Int16(_) => out.push('n'),
            Self::Uint16(_) => out.push('q'),
            Self::Int32(_) => out.push('i'),
            Self::Uint32(_) => out.push('u'),
            Self::Int64(_) => out.push('x'),
            Self::Uint64(_) => out.push('t'),
            Self::Double(_) => out.push('d'),
            Self::Str(_) => out.push('s'),
            Self::Path(_) => out.push('o'),
            Self::Signature(_) => out.push('g'),
            Self::Descriptor(_) => out.push('h'),
            Self::Bytes(_) => out.push_str("ay"),
            Self::Variant(_) => out.push('v'),
            Self::Array(array) => {
                out.push('a');
                out.push_str(&array.element);
            }
            Self::Dict(dict) => {
                out.push_str("a{");
                out.push_str(&dict.entry);
                out.push('}');
            }
            Self::Struct(fields) => {
                out.push('(');
                for field in fields {
                    field.sign(out);
                }
                out.push(')');
            }
        }
    }
}

impl Array {
    /// The type signature of each item in this array.
    #[must_use]
    pub fn element(&self) -> &str {
        &self.element
    }

    /// The items of this array.
    #[must_use]
    pub fn items(&self) -> &[Value] {
        &self.items
    }

    /// Takes the items out of this array.
    #[must_use]
    pub fn into_items(self) -> Vec<Value> {
        self.items
    }
}

impl Dict {
    /// The key's type and the value's, one after the other: `sv`.
    #[must_use]
    pub fn entry_signature(&self) -> &str {
        &self.entry
    }

    /// The entries of this dictionary.
    #[must_use]
    pub fn entries(&self) -> &[(Value, Value)] {
        &self.entries
    }

    /// Takes the entries out of this dictionary.
    #[must_use]
    pub fn into_entries(self) -> Vec<(Value, Value)> {
        self.entries
    }

    /// The key's type and the value's.
    pub(crate) fn types(&self) -> Option<(&str, &str)> {
        signature::split(&self.entry)
    }
}

/// The signature of `values`, one after another.
pub(crate) fn sign_all(values: &[Value]) -> String {
    let mut out = String::new();
    for value in values {
        value.sign(&mut out);
    }
    out
}

macro_rules! from {
    ($($from:ty => $variant:ident),* $(,)?) => {
        $(impl From<$from> for Value {
            fn from(value: $from) -> Self {
                Self::$variant(value.into())
            }
        })*
    };
}

from! {
    u8 => Byte,
    bool => Bool,
    i16 => Int16,
    u16 => Uint16,
    i32 => Int32,
    u32 => Uint32,
    i64 => Int64,
    u64 => Uint64,
    f64 => Double,
    &str => Str,
    String => Str,
    Vec<u8> => Bytes,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_knows_its_type() {
        for (value, signature) in [
            (Value::texts(["a"]), "as"),
            (Value::texts([]), "as"),
            (Value::record([("a", 1u32.into())]), "a{sv}"),
            (Value::Bytes(vec![1]), "ay"),
            (
                Value::Struct(vec![1i32.into(), Value::Path("/".into())]),
                "(io)",
            ),
            (Value::array("(iiay)", Vec::new()), "a(iiay)"),
            (Value::dict("o", "a{sv}", Vec::new()), "a{oa{sv}}"),
            (Value::from(1u8).into_variant(), "v"),
        ] {
            assert_eq!(value.signature(), signature);
        }
    }

    #[test]
    fn accessors_look_through_variants_and_refuse_other_types() {
        let twice = Value::from(1u32).into_variant().into_variant();
        assert_eq!(twice.as_int(), Some(1));
        assert_eq!(twice.as_str(), None);
        assert_eq!(twice.into_plain(), Value::Uint32(1));
        assert_eq!(Value::Uint64(u64::MAX).as_int(), None);
        assert_eq!(Value::from(0.5).as_double(), Some(0.5));

        let record = Value::record([("a", Value::texts(["x", "y"]))]).into_variant();
        let items = record.get("a").and_then(Value::items).unwrap();
        assert_eq!(items[1].as_str(), Some("y"));
        assert_eq!(record.get("b"), None);
        assert_eq!(Value::from("x").get("a"), None);
        assert_eq!(Value::from("x").into_entries(), None);
        assert_eq!(
            record.into_entries(),
            Some(vec![("a".into(), Value::texts(["x", "y"]).into_variant())])
        );
        assert_eq!(Value::from(vec![1, 2]).into_bytes(), Some(vec![1, 2]));
        assert_eq!(Value::from("x").into_string().as_deref(), Some("x"));
        let pair = Value::Struct(vec![true.into(), "x".into()]);
        assert_eq!(pair.items().unwrap()[0].as_bool(), Some(true));
        assert_eq!(pair.into_items().map(|items| items.len()), Some(2));
    }
}
