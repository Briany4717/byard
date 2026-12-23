//! Values as bytes, in either byte order.
//!
//! The rules are those of "Marshaling (Wire Format)" in the D-Bus
//! specification: every value starts at a multiple of its own size from the
//! message's first byte, structures and dictionary entries at a multiple of
//! eight, and what fills the gap is zeros.

use crate::error::{Error, Malformed};
use crate::value::{Array, Dict, Value};
use crate::{names, signature};

/// The longest an array may be, in bytes (64 MiB).
const LONGEST_ARRAY: usize = 1 << 26;

/// How many containers may be inside one another, variants included.
const DEEPEST: u8 = 64;

/// Which end of a number comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// The smallest byte first, `l`.
    Little,
    /// The largest byte first, `B`.
    Big,
}

impl Order {
    /// This computer's own, which costs nothing to write.
    pub const NATIVE: Self = if cfg!(target_endian = "big") {
        Self::Big
    } else {
        Self::Little
    };
}

type Read<T> = Result<T, Malformed>;

const SHORT: Malformed = Malformed::Broken("a value ends after its message");

/// Reads values from a message, or from a part of it that starts at a multiple
/// of eight bytes.
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    order: Order,
    /// How many values may still be made, so that a small message cannot
    /// become a large tree.
    left: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8], order: Order, values: usize) -> Self {
        Self {
            bytes,
            at: 0,
            order,
            left: values,
        }
    }

    pub(crate) fn is_at_end(&self) -> bool {
        self.at == self.bytes.len()
    }

    pub(crate) fn align(&mut self, to: usize) -> Read<()> {
        let gap = self.at.next_multiple_of(to) - self.at;
        if self.take(gap)?.iter().any(|&b| b != 0) {
            return Err(Malformed::Broken("a gap between two values is not zeros"));
        }
        Ok(())
    }

    /// Goes past `count` bytes that were read already.
    pub(crate) fn skip(&mut self, count: usize) -> Read<()> {
        self.take(count).map(|_| ())
    }

    fn take(&mut self, count: usize) -> Read<&'a [u8]> {
        let end = self.at.checked_add(count).ok_or(SHORT)?;
        let taken = self.bytes.get(self.at..end).ok_or(SHORT)?;
        self.at = end;
        Ok(taken)
    }

    /// The next `N` bytes, a number, smallest byte first.
    fn number<const N: usize>(&mut self) -> Read<[u8; N]> {
        self.align(N)?;
        let mut bytes: [u8; N] = self.take(N)?.try_into().map_err(|_| SHORT)?;
        if self.order == Order::Big {
            bytes.reverse();
        }
        Ok(bytes)
    }

    pub(crate) fn byte(&mut self) -> Read<u8> {
        Ok(self.number::<1>()?[0])
    }

    pub(crate) fn uint32(&mut self) -> Read<u32> {
        self.number().map(u32::from_le_bytes)
    }

    /// A text of `length` bytes and the zero after it.
    fn text(&mut self, length: usize) -> Read<&'a str> {
        let bytes = self.take(length)?;
        if self.take(1)? != [0] || bytes.contains(&0) {
            return Err(Malformed::Broken("a text does not end where it says"));
        }
        std::str::from_utf8(bytes).map_err(|_| Malformed::Broken("a text is not UTF-8"))
    }

    pub(crate) fn string(&mut self) -> Read<&'a str> {
        let length = self.uint32()? as usize;
        self.text(length)
    }

    pub(crate) fn path(&mut self) -> Read<&'a str> {
        let path = self.string()?;
        if !names::is_path(path) {
            return Err(Malformed::Broken("an object's path is not one"));
        }
        Ok(path)
    }

    pub(crate) fn signature(&mut self) -> Read<&'a str> {
        let length = self.byte()?.into();
        let signature = self.text(length)?;
        if !signature::is_valid(signature) {
            return Err(Malformed::Broken("a signature is not one"));
        }
        Ok(signature)
    }

    /// The type of the value in a variant, which comes before it.
    pub(crate) fn variant(&mut self) -> Read<&'a str> {
        let signature = self.signature()?;
        if !signature::is_single(signature) {
            return Err(Malformed::Broken("a variant is not of one type"));
        }
        Ok(signature)
    }

    /// One value of each type in `signature`, which is valid.
    pub(crate) fn values(&mut self, signature: &str, depth: u8) -> Read<Vec<Value>> {
        let mut values = Vec::new();
        let mut rest = signature;
        while let Some((one, after)) = signature::split(rest) {
            values.push(self.value(one, depth)?);
            rest = after;
        }
        Ok(values)
    }

    /// A value of the single complete type `signature`, inside `depth`
    /// containers.
    pub(crate) fn value(&mut self, signature: &str, depth: u8) -> Read<Value> {
        self.left = self.left.checked_sub(1).ok_or(Malformed::TooLarge)?;
        let (code, inner) = signature.split_at_checked(1).ok_or(SHORT)?;
        Ok(match code {
            "y" => Value::Byte(self.byte()?),
            "b" => Value::Bool(match self.uint32()? {
                0 => false,
                1 => true,
                _ => return Err(Malformed::Broken("a boolean is neither 0 nor 1")),
            }),
            "n" => Value::Int16(self.number().map(i16::from_le_bytes)?),
            "q" => Value::Uint16(self.number().map(u16::from_le_bytes)?),
            "i" => Value::Int32(self.number().map(i32::from_le_bytes)?),
            "u" => Value::Uint32(self.uint32()?),
            "x" => Value::Int64(self.number().map(i64::from_le_bytes)?),
            "t" => Value::Uint64(self.number().map(u64::from_le_bytes)?),
            "d" => Value::Double(self.number().map(f64::from_le_bytes)?),
            "h" => Value::Descriptor(self.uint32()?),
            "s" => Value::Str(self.string()?.into()),
            "o" => Value::Path(self.path()?.into()),
            "g" => Value::Signature(self.signature()?.into()),
            _ if depth == DEEPEST => {
                return Err(Malformed::Broken("a value is too deep inside others"));
            }
            "v" => {
                let signature = self.variant()?;
                Value::Variant(Box::new(self.value(signature, depth + 1)?))
            }
            "(" => {
                self.align(8)?;
                let fields = inner.strip_suffix(')').ok_or(SHORT)?;
                Value::Struct(self.values(fields, depth + 1)?)
            }
            _ => self.array(inner, depth + 1)?,
        })
    }

    /// An array of `element`s, the type after its `a`.
    fn array(&mut self, element: &str, depth: u8) -> Read<Value> {
        let length = self.uint32()? as usize;
        if length > LONGEST_ARRAY {
            return Err(Malformed::Broken("an array is longer than 64 MiB"));
        }
        self.align(signature::alignment(element))?;
        if element == "y" {
            return Ok(Value::Bytes(self.take(length)?.into()));
        }
        // The items may not go past the end the array says it has.
        let end = self.at + length;
        let whole = self.bytes;
        self.bytes = whole.get(..end).ok_or(SHORT)?;
        let value = self.items(element, depth)?;
        self.bytes = whole;
        Ok(value)
    }

    fn items(&mut self, element: &str, depth: u8) -> Read<Value> {
        let entry = element
            .strip_prefix('{')
            .and_then(|entry| entry.strip_suffix('}'));
        let Some(entry) = entry else {
            let mut items = Vec::new();
            while !self.is_at_end() {
                items.push(self.value(element, depth)?);
            }
            return Ok(Value::Array(Array {
                element: element.into(),
                items,
            }));
        };
        let (key, value) = signature::split(entry).ok_or(SHORT)?;
        let mut entries = Vec::new();
        while !self.is_at_end() {
            self.align(8)?;
            entries.push((self.value(key, depth)?, self.value(value, depth)?));
        }
        Ok(Value::Dict(Dict {
            entry: entry.into(),
            entries,
        }))
    }
}

const WRONG_TYPE: Error = Error::Invalid("a value is not of the type its container says");

/// Writes values into a message, at the end of what `out` has.
pub(crate) struct Writer<'a> {
    pub(crate) out: &'a mut Vec<u8>,
    /// Where the message starts in `out`, which is what values align to.
    start: usize,
    order: Order,
}

impl<'a> Writer<'a> {
    pub(crate) fn new(out: &'a mut Vec<u8>, order: Order) -> Self {
        Self {
            start: out.len(),
            out,
            order,
        }
    }

    /// How much of the message there is.
    pub(crate) fn len(&self) -> usize {
        self.out.len() - self.start
    }

    pub(crate) fn align(&mut self, to: usize) {
        let end = self.start + self.len().next_multiple_of(to);
        self.out.resize(end, 0);
    }

    /// A number, given smallest byte first.
    fn number<const N: usize>(&mut self, mut bytes: [u8; N]) {
        self.align(N);
        if self.order == Order::Big {
            bytes.reverse();
        }
        self.out.extend_from_slice(&bytes);
    }

    pub(crate) fn byte(&mut self, byte: u8) {
        self.out.push(byte);
    }

    pub(crate) fn uint32(&mut self, value: u32) {
        self.number(value.to_le_bytes());
    }

    /// Writes how many bytes there are since `from` into the four before `at`,
    /// where the length was left out until it was known.
    pub(crate) fn fill_length(
        &mut self,
        at: usize,
        from: usize,
        longest: usize,
    ) -> Result<(), Error> {
        let length = self.len() - from;
        if length > longest {
            return Err(Error::Invalid("the message is larger than D-Bus allows"));
        }
        let mut bytes = u32::try_from(length)
            .map_err(|_| Error::Invalid("the message is larger than D-Bus allows"))?
            .to_le_bytes();
        if self.order == Order::Big {
            bytes.reverse();
        }
        let at = self.start + at;
        self.out[at - 4..at].copy_from_slice(&bytes);
        Ok(())
    }

    fn text(&mut self, text: &str) -> Result<(), Error> {
        if text.as_bytes().contains(&0) {
            return Err(Error::Invalid("a text has a zero byte in it"));
        }
        self.out.extend_from_slice(text.as_bytes());
        self.out.push(0);
        Ok(())
    }

    pub(crate) fn string(&mut self, text: &str) -> Result<(), Error> {
        self.uint32(0);
        let at = self.len();
        self.out.reserve(text.len() + 1);
        self.text(text)?;
        // The zero at the end is not counted.
        self.fill_length(at, at + 1, usize::MAX)
    }

    /// `signature`, which is valid.
    pub(crate) fn signature(&mut self, signature: &str) -> Result<(), Error> {
        let length =
            u8::try_from(signature.len()).map_err(|_| Error::Invalid("a signature is too long"))?;
        self.byte(length);
        self.text(signature)
    }

    /// Writes `value`, which has to be of the single complete type
    /// `signature`, inside `depth` containers.
    pub(crate) fn value(&mut self, value: &Value, signature: &str, depth: u8) -> Result<(), Error> {
        let (code, inner) = signature.split_at_checked(1).ok_or(WRONG_TYPE)?;
        if matches!(code, "v" | "(" | "a") && depth == DEEPEST {
            return Err(Error::Invalid("a value is too deep inside others"));
        }
        match (code, value) {
            ("y", Value::Byte(v)) => self.byte(*v),
            ("b", Value::Bool(v)) => self.uint32((*v).into()),
            ("n", Value::Int16(v)) => self.number(v.to_le_bytes()),
            ("q", Value::Uint16(v)) => self.number(v.to_le_bytes()),
            ("i", Value::Int32(v)) => self.number(v.to_le_bytes()),
            ("u", Value::Uint32(v)) | ("h", Value::Descriptor(v)) => self.uint32(*v),
            ("x", Value::Int64(v)) => self.number(v.to_le_bytes()),
            ("t", Value::Uint64(v)) => self.number(v.to_le_bytes()),
            ("d", Value::Double(v)) => self.number(v.to_le_bytes()),
            ("s", Value::Str(text)) => self.string(text)?,
            ("o", Value::Path(path)) => {
                if !names::is_path(path) {
                    return Err(Error::Invalid("an object's path is not one"));
                }
                self.string(path)?;
            }
            ("g", Value::Signature(text)) => {
                if !signature::is_valid(text) {
                    return Err(Error::Invalid("a signature is not one"));
                }
                self.signature(text)?;
            }
            ("v", Value::Variant(value)) => {
                let signature = value.signature();
                if !signature::is_single(&signature) {
                    return Err(Error::Invalid("a value's type is not one D-Bus has"));
                }
                self.signature(&signature)?;
                self.value(value, &signature, depth + 1)?;
            }
            ("(", Value::Struct(fields)) => {
                self.align(8);
                let types = inner.strip_suffix(')').ok_or(WRONG_TYPE)?;
                self.values(fields, types, depth + 1)?;
            }
            ("a", _) => {
                self.uint32(0);
                let at = self.len();
                self.align(signature::alignment(inner));
                let from = self.len();
                self.items(value, inner, depth + 1)?;
                self.fill_length(at, from, LONGEST_ARRAY)?;
            }
            _ => return Err(WRONG_TYPE),
        }
        Ok(())
    }

    /// The items of an array of `element`s.
    fn items(&mut self, value: &Value, element: &str, depth: u8) -> Result<(), Error> {
        match value {
            Value::Bytes(bytes) if element == "y" => self.out.extend_from_slice(bytes),
            Value::Array(array) if *array.element == *element => {
                for item in &array.items {
                    self.value(item, element, depth)?;
                }
            }
            Value::Dict(dict) => {
                let entry = element
                    .strip_prefix('{')
                    .and_then(|entry| entry.strip_suffix('}'));
                if entry != Some(&dict.entry) {
                    return Err(WRONG_TYPE);
                }
                let (key, of) = dict.types().ok_or(WRONG_TYPE)?;
                for (name, value) in &dict.entries {
                    self.align(8);
                    self.value(name, key, depth)?;
                    self.value(value, of, depth)?;
                }
            }
            _ => return Err(WRONG_TYPE),
        }
        Ok(())
    }

    /// Each of `values`, of the types of `signature` in order.
    pub(crate) fn values(
        &mut self,
        values: &[Value],
        signature: &str,
        depth: u8,
    ) -> Result<(), Error> {
        let mut rest = signature;
        for value in values {
            let (one, after) = signature::split(rest).ok_or(WRONG_TYPE)?;
            self.value(value, one, depth)?;
            rest = after;
        }
        if rest.is_empty() {
            Ok(())
        } else {
            Err(WRONG_TYPE)
        }
    }
}
