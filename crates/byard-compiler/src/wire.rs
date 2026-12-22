//! A checked program as bytes (RFC-0082 §7): what `byard build --web` writes
//! and a page reads back, so a page needs no lexer, no parser and no checker,
//! and what runs in it is what was checked.
//!
//! The format is private to one version of Byard. There are no field names and
//! no types in it, only the values in the order the structs declare them, and
//! it changes whenever they do, so the bundle around it says which version
//! wrote it and a page refuses any other ([`FORMAT`]).
//!
//! Reading trusts nothing: a length is checked against what is left, a tag
//! against the cases there are, and a program that nests deeper than
//! [`MAX_DEPTH`] is refused, so bytes that are no program give `None`.

mod ast;

use std::collections::BTreeMap;
use std::sync::Arc;

use rustc_hash::FxHashMap;

use crate::diagnostics::Span;
use crate::parser::ast::ViewDecl;
use crate::symbol::Symbol;

/// The number of the format, raised by any change to what is written: a field,
/// a case or their order.
pub const FORMAT: u32 = 1;

/// How deep one value may be inside others: ten times what the deepest of the
/// shipped examples needs. Each level is a call, and a page's stack is a
/// megabyte.
const MAX_DEPTH: u32 = 256;

/// A value that is written to and read from a bundle.
pub trait Wire: Sized {
    /// Appends the value.
    fn write(&self, out: &mut Writer);

    /// Reads the value back, or `None` when the bytes hold no such value.
    fn read(input: &mut Reader<'_>) -> Option<Self>;
}

/// Bytes being written.
#[derive(Debug, Default)]
pub struct Writer {
    bytes: Vec<u8>,
    /// Each name already written, and its number. A name is written in full
    /// once and after that as the number, which is most of what a program is.
    names: FxHashMap<Symbol, u64>,
    /// The last offset written, which the next is close to.
    offset: u32,
}

impl Writer {
    /// What was written.
    #[must_use]
    pub fn finish(self) -> Vec<u8> {
        self.bytes
    }

    fn byte(&mut self, byte: u8) {
        self.bytes.push(byte);
    }

    /// Seven bits a byte, the low ones first.
    fn number(&mut self, mut n: u64) {
        while n >= 0x80 {
            #[allow(clippy::cast_possible_truncation, reason = "masked to seven bits")]
            self.byte((n & 0x7F) as u8 | 0x80);
            n >>= 7;
        }
        #[allow(clippy::cast_possible_truncation, reason = "below 0x80")]
        self.byte(n as u8);
    }

    /// A number of either sign, a small one of either in one byte.
    fn signed(&mut self, n: i64) {
        #[allow(clippy::cast_sign_loss, reason = "the bits are what is meant")]
        self.number(((n << 1) ^ (n >> 63)) as u64);
    }

    fn length(&mut self, length: usize) {
        self.number(length as u64);
    }

    fn slice(&mut self, bytes: &[u8]) {
        self.length(bytes.len());
        self.bytes.extend_from_slice(bytes);
    }
}

/// Bytes being read.
#[derive(Debug)]
pub struct Reader<'a> {
    left: &'a [u8],
    names: Vec<Symbol>,
    offset: u32,
    depth: u32,
}

impl<'a> Reader<'a> {
    /// Reads what [`Writer`] wrote.
    #[must_use]
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self {
            left: bytes,
            names: Vec::new(),
            offset: 0,
            depth: 0,
        }
    }

    /// Whether everything has been read.
    #[must_use]
    pub const fn is_done(&self) -> bool {
        self.left.is_empty()
    }

    fn byte(&mut self) -> Option<u8> {
        let (&byte, left) = self.left.split_first()?;
        self.left = left;
        Some(byte)
    }

    fn number(&mut self) -> Option<u64> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            n |= u64::from(byte & 0x7F) << shift;
            if byte < 0x80 {
                return Some(n);
            }
        }
        None
    }

    fn signed(&mut self) -> Option<i64> {
        let n = self.number()?;
        #[allow(clippy::cast_possible_wrap, reason = "the bits are what is meant")]
        Some((n >> 1) as i64 ^ -((n & 1) as i64))
    }

    /// The length of what follows, which is a byte or more for each item.
    fn length(&mut self) -> Option<usize> {
        let length = usize::try_from(self.number()?).ok()?;
        (length <= self.left.len()).then_some(length)
    }

    fn slice(&mut self) -> Option<&'a [u8]> {
        let length = self.length()?;
        let (slice, left) = self.left.split_at_checked(length)?;
        self.left = left;
        Some(slice)
    }

    /// Reads a value that others of its kind may be inside of.
    fn nested<T>(&mut self, read: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        if self.depth == MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        let value = read(self);
        self.depth -= 1;
        value
    }
}

/// Writes a struct field by field, in the order given. Naming every field is
/// checked by the compiler on both sides, so a new one cannot be forgotten.
#[macro_export]
macro_rules! wire_struct {
    ($($name:ident { $($field:ident),* $(,)? })*) => {$(
        impl $crate::wire::Wire for $name {
            fn write(&self, out: &mut $crate::wire::Writer) {
                let Self { $($field),* } = self;
                $($crate::wire::Wire::write($field, out);)*
            }

            fn read(input: &mut $crate::wire::Reader<'_>) -> Option<Self> {
                $(let $field = $crate::wire::Wire::read(input)?;)*
                Some(Self { $($field),* })
            }
        }
    )*};
}

/// Writes an enum as the number of its case and then the case's fields. A case
/// is numbered by its place in the list.
#[macro_export]
macro_rules! wire_enum {
    ($($name:ident { $($case:ident $(($($item:ident),*))? $({ $($field:ident),* })?),* $(,)? })*) => {$(
        impl $crate::wire::Wire for $name {
            fn write(&self, out: &mut $crate::wire::Writer) {
                #[repr(u8)]
                enum Tag { $($case),* }
                match self {
                    $(Self::$case $(($($item),*))? $({ $($field),* })? => {
                        $crate::wire::Wire::write(&(Tag::$case as u8), out);
                        $($($crate::wire::Wire::write($item, out);)*)?
                        $($($crate::wire::Wire::write($field, out);)*)?
                    })*
                }
            }

            fn read(input: &mut $crate::wire::Reader<'_>) -> Option<Self> {
                #[repr(u8)]
                enum Tag { $($case),* }
                let tag: u8 = $crate::wire::Wire::read(input)?;
                $(if tag == Tag::$case as u8 {
                    // Apart, or each level of a tree would take the stack of
                    // every case there is.
                    #[allow(unused_variables, reason = "a case may have no fields")]
                    fn case(input: &mut $crate::wire::Reader<'_>) -> Option<$name> {
                        $($(let $item = $crate::wire::Wire::read(input)?;)*)?
                        $($(let $field = $crate::wire::Wire::read(input)?;)*)?
                        Some($name::$case $(($($item),*))? $({ $($field),* })?)
                    }
                    return case(input);
                })*
                None
            }
        }
    )*};
}

pub use {wire_enum, wire_struct};

impl Wire for bool {
    fn write(&self, out: &mut Writer) {
        out.byte(u8::from(*self));
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        match input.byte()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

impl Wire for u8 {
    fn write(&self, out: &mut Writer) {
        out.byte(*self);
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        input.byte()
    }
}

/// The unsigned numbers wider than a byte.
macro_rules! wire_unsigned {
    ($($name:ident)*) => {$(
        impl Wire for $name {
            fn write(&self, out: &mut Writer) {
                out.number(u64::from(*self));
            }

            fn read(input: &mut Reader<'_>) -> Option<Self> {
                Self::try_from(input.number()?).ok()
            }
        }
    )*};
}

wire_unsigned! { u16 u32 u64 }

impl Wire for i64 {
    fn write(&self, out: &mut Writer) {
        out.signed(*self);
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        input.signed()
    }
}

impl Wire for f32 {
    fn write(&self, out: &mut Writer) {
        out.bytes.extend_from_slice(&self.to_le_bytes());
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        let (bytes, left) = input.left.split_first_chunk()?;
        input.left = left;
        Some(Self::from_le_bytes(*bytes))
    }
}

impl Wire for f64 {
    fn write(&self, out: &mut Writer) {
        out.bytes.extend_from_slice(&self.to_le_bytes());
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        let (bytes, left) = input.left.split_first_chunk()?;
        input.left = left;
        Some(Self::from_le_bytes(*bytes))
    }
}

impl Wire for char {
    fn write(&self, out: &mut Writer) {
        out.number(u64::from(u32::from(*self)));
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        Self::from_u32(u32::read(input)?)
    }
}

impl Wire for String {
    fn write(&self, out: &mut Writer) {
        out.slice(self.as_bytes());
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        std::str::from_utf8(input.slice()?).ok().map(Self::from)
    }
}

impl Wire for Arc<str> {
    fn write(&self, out: &mut Writer) {
        out.slice(self.as_bytes());
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        std::str::from_utf8(input.slice()?).ok().map(Self::from)
    }
}

impl Wire for Arc<[u8]> {
    fn write(&self, out: &mut Writer) {
        out.slice(self);
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        input.slice().map(Self::from)
    }
}

impl Wire for Symbol {
    fn write(&self, out: &mut Writer) {
        if let Some(&number) = out.names.get(self) {
            out.number(number);
            return;
        }
        // Zero says that the name itself follows; the names are counted from
        // one.
        let number = out.names.len() as u64 + 1;
        out.names.insert(Self::intern(self.as_str()), number);
        out.number(0);
        out.slice(self.as_str().as_bytes());
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        let number = usize::try_from(input.number()?).ok()?;
        if let Some(index) = number.checked_sub(1) {
            return input
                .names
                .get(index)
                .map(|name| Self::intern(name.as_str()));
        }
        let name = Self::intern(std::str::from_utf8(input.slice()?).ok()?);
        input.names.push(Self::intern(name.as_str()));
        Some(name)
    }
}

impl Wire for Span {
    /// As how far it starts from the last one, and how long it is: a tree is
    /// written in the order of its source, so both are small.
    fn write(&self, out: &mut Writer) {
        out.signed(i64::from(self.start) - i64::from(out.offset));
        out.signed(i64::from(self.end) - i64::from(self.start));
        out.offset = self.start;
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        let start = i64::from(input.offset).checked_add(input.signed()?)?;
        let end = start.checked_add(input.signed()?)?;
        let span = Self::new(u32::try_from(start).ok()?, u32::try_from(end).ok()?);
        input.offset = span.start;
        Some(span)
    }
}

impl<T: Wire> Wire for Option<T> {
    fn write(&self, out: &mut Writer) {
        self.is_some().write(out);
        if let Some(value) = self {
            value.write(out);
        }
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        if bool::read(input)? {
            T::read(input).map(Some)
        } else {
            Some(None)
        }
    }
}

impl<T: Wire> Wire for Box<T> {
    fn write(&self, out: &mut Writer) {
        T::write(self, out);
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        input.nested(T::read).map(Self::new)
    }
}

impl<T: Wire> Wire for Arc<T> {
    fn write(&self, out: &mut Writer) {
        T::write(self, out);
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        T::read(input).map(Self::new)
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn write(&self, out: &mut Writer) {
        out.length(self.len());
        for item in self {
            item.write(out);
        }
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        let length = input.length()?;
        input.nested(|input| (0..length).map(|_| T::read(input)).collect())
    }
}

impl<K: Wire + Ord, V: Wire> Wire for BTreeMap<K, V> {
    fn write(&self, out: &mut Writer) {
        out.length(self.len());
        for (key, value) in self {
            key.write(out);
            value.write(out);
        }
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        let length = input.length()?;
        (0..length)
            .map(|_| Some((K::read(input)?, V::read(input)?)))
            .collect()
    }
}

impl<A: Wire, B: Wire> Wire for (A, B) {
    fn write(&self, out: &mut Writer) {
        self.0.write(out);
        self.1.write(out);
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        Some((A::read(input)?, B::read(input)?))
    }
}

impl<T: Wire + Copy + Default, const N: usize> Wire for [T; N] {
    fn write(&self, out: &mut Writer) {
        for item in self {
            item.write(out);
        }
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        let mut items = [T::default(); N];
        for item in &mut items {
            *item = T::read(input)?;
        }
        Some(items)
    }
}

/// The views of a checked program, in the order they were in: the root is
/// found among them as before ([`root_view`](crate::parser::ast::root_view)).
#[derive(Debug, Default)]
pub struct Views(pub Vec<ViewDecl>);

#[cfg(test)]
mod tests {
    use super::*;

    fn written<T: Wire>(value: &T) -> Vec<u8> {
        let mut out = Writer::default();
        value.write(&mut out);
        out.finish()
    }

    fn read<T: Wire>(bytes: &[u8]) -> Option<T> {
        let mut input = Reader::new(bytes);
        let value = T::read(&mut input)?;
        input.is_done().then_some(value)
    }

    #[test]
    fn numbers_come_back_and_small_ones_take_a_byte() {
        for n in [0, 1, -1, 63, -64, 64, 300, i64::MAX, i64::MIN] {
            assert_eq!(read(&written(&n)), Some(n));
        }
        assert_eq!(written(&-64_i64).len(), 1);
        for n in [0, 127, 128, u32::MAX] {
            assert_eq!(read(&written(&n)), Some(n));
        }
        assert_eq!(read::<u16>(&written(&70_000_u32)), None, "does not fit");
    }

    #[test]
    fn a_name_is_written_once() {
        let names = ["counter", "counter", "t", "counter"].map(Symbol::intern);
        let bytes = written(&names.to_vec());
        assert_eq!(read(&bytes), Some(names.to_vec()));
        let times = bytes.windows(7).filter(|w| w == b"counter").count();
        assert_eq!(times, 1);
    }

    /// Whatever is wrong with the bytes, reading them says so: it does not
    /// panic, and it does not reserve memory for a length that cannot be.
    #[test]
    fn bytes_that_are_no_program_are_refused() {
        let program = crate::parser::parse(
            "View Main() { var n = 0 Button(\"{n}\") #[p: 8, tap => n = n > 9 ? 0 : n + 1] }",
        );
        assert_eq!(program.errors, []);
        let mut bytes = written(&Views(program.views));
        assert!(read::<Views>(&bytes).is_some());
        for end in 0..bytes.len() {
            assert!(read::<Views>(&bytes[..end]).is_none(), "cut at {end}");
        }
        for at in 0..bytes.len() {
            for flip in [0x01, 0x80, 0xFF] {
                bytes[at] ^= flip;
                let _ = read::<Views>(&bytes);
                bytes[at] ^= flip;
            }
        }
        let endless = [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F];
        assert!(read::<Vec<u64>>(&endless).is_none());
    }

    #[test]
    fn a_program_that_nests_without_end_is_refused() {
        // `Box<Expr>` of an array of one array of one array.
        let deep = [5_u8, 1].repeat(100_000);
        assert!(read::<crate::parser::ast::Expr>(&deep).is_none());
    }
}
