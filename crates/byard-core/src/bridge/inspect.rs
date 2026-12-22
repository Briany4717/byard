//! A controller's fields by value, for an inspect tool (RFC-0077 §5, Q4).
//!
//! [`InspectValue`] writes a Rust value the way the inspector shows a value of
//! the program, by reference: inspection must not move or clone what the app
//! holds, and it must never wait on it, so a [`Mutex`] or an [`RwLock`] is
//! read with `try_lock` and shown as locked while the app holds it. Lists and
//! maps are cut to their first [`LIST_PAGE`] items and texts to their first
//! [`TEXT_PAGE`](crate::inspect::TEXT_PAGE) bytes, with their full length beside them, as a program's
//! values are.
//!
//! With `byard`'s `inspect` feature, `#[byard_controller]` on a struct
//! implements [`InspectFields`] for it, writing each field through
//! [`InspectValue`] when its type has it and its type's name otherwise, and
//! the `impl` form overrides [`Controller::inspect_fields`] to call that
//! implementation when there is one. The choice is made per field, at compile
//! time, by autoref specialization: [`Probe`](specialize::Probe) and the traits of
//! [`specialize`]. Without the feature none of this is emitted, and a
//! controller shows its type's name and its methods' calls.
//!
//! [`Controller::inspect_fields`]: super::Controller::inspect_fields

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{
    AtomicBool, AtomicI8, AtomicI16, AtomicI32, AtomicI64, AtomicIsize, AtomicU8, AtomicU16,
    AtomicU32, AtomicU64, AtomicUsize, Ordering,
};
use std::sync::{Arc, Mutex, RwLock, TryLockError};

use super::HostValue;
use crate::inspect::{LIST_PAGE, Shown};

/// Where one value is written.
#[derive(Debug, Default)]
pub struct ValueWriter {
    shown: Option<Shown>,
}

impl ValueWriter {
    /// A writer with nothing written yet.
    #[must_use]
    pub const fn new() -> Self {
        Self { shown: None }
    }

    /// What was written: [`Shown::Unit`] when nothing was.
    #[must_use]
    pub fn finish(self) -> Shown {
        self.shown.unwrap_or(Shown::Unit)
    }

    /// Writes `shown` as the value.
    pub fn shown(&mut self, shown: Shown) {
        self.shown = Some(shown);
    }

    /// Nothing: the unit value, or `None`.
    pub fn unit(&mut self) {
        self.shown(Shown::Unit);
    }

    /// A boolean.
    pub fn bool(&mut self, b: bool) {
        self.shown(Shown::Bool(b));
    }

    /// An integer.
    pub fn int(&mut self, n: i64) {
        self.shown(Shown::Int(n));
    }

    /// A float.
    pub fn float(&mut self, f: f64) {
        self.shown(Shown::Float(f));
    }

    /// A text, cut to its first page.
    pub fn text(&mut self, text: &str) {
        self.shown(Shown::text(text));
    }

    /// Bytes, by their length.
    pub fn bytes(&mut self, len: usize) {
        self.shown(Shown::Bytes(len));
    }

    /// A list of `len` items, of which `items` gives at least the first
    /// [`LIST_PAGE`]; only those are read.
    pub fn list<'a, T: InspectValue + ?Sized + 'a>(
        &mut self,
        len: usize,
        items: impl IntoIterator<Item = &'a T>,
    ) {
        let items = items.into_iter().take(LIST_PAGE).map(written).collect();
        self.shown(Shown::List { items, len });
    }

    /// A map of `len` pairs, of which `pairs` gives at least the first
    /// [`LIST_PAGE`]; only those are read.
    pub fn map<'a, K: InspectValue + ?Sized + 'a, V: InspectValue + ?Sized + 'a>(
        &mut self,
        len: usize,
        pairs: impl IntoIterator<Item = (&'a K, &'a V)>,
    ) {
        let pairs = pairs
            .into_iter()
            .take(LIST_PAGE)
            .map(|(k, v)| (written(k), written(v)))
            .collect();
        self.shown(Shown::Map { pairs, len });
    }

    /// A record: what `fields` writes, field by field.
    pub fn record(&mut self, fields: impl FnOnce(&mut FieldsWriter)) {
        let mut writer = FieldsWriter::default();
        fields(&mut writer);
        self.shown(Shown::Record(writer.fields));
    }

    /// A value the app holds a lock on now, which is not waited for.
    pub fn locked(&mut self) {
        self.shown(Shown::Locked);
    }

    /// A value Byard cannot show, by its type's name.
    pub fn opaque(&mut self, type_name: &str) {
        self.shown(Shown::Opaque(type_name.to_owned()));
    }
}

/// `value` written on its own.
fn written<T: InspectValue + ?Sized>(value: &T) -> Shown {
    let mut writer = ValueWriter::new();
    value.inspect(&mut writer);
    writer.finish()
}

/// Where the fields of a record or of a controller are written, in order.
#[derive(Debug, Default)]
pub struct FieldsWriter {
    fields: Vec<(String, Shown)>,
}

impl FieldsWriter {
    /// A writer with no fields yet.
    #[must_use]
    pub const fn new() -> Self {
        Self { fields: Vec::new() }
    }

    /// Writes the field `name` with `value`.
    pub fn field<T: InspectValue + ?Sized>(&mut self, name: &str, value: &T) {
        self.fields.push((name.to_owned(), written(value)));
    }

    /// Writes the field `name`, whose type `T` Byard cannot show, by that
    /// type's name without its paths (`Arc<Socket>`).
    pub fn opaque<T: ?Sized>(&mut self, name: &str) {
        self.fields.push((
            name.to_owned(),
            Shown::Opaque(short_type_name(std::any::type_name::<T>())),
        ));
    }

    /// The fields written.
    #[must_use]
    pub fn finish(self) -> Vec<(String, Shown)> {
        self.fields
    }
}

/// `full` (`std::sync::Arc<app::net::Socket>`) without its paths
/// (`Arc<Socket>`): each path keeps its last segment.
fn short_type_name(full: &str) -> String {
    let mut out = String::with_capacity(full.len());
    // Where the path being written starts in `out`.
    let mut path_start = 0;
    let mut rest = full;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("::") {
            // What came before is a module or a type the path goes through.
            out.truncate(path_start);
            rest = after;
            continue;
        }
        out.push(c);
        if !(c.is_alphanumeric() || c == '_') {
            path_start = out.len();
        }
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// A value an inspector can show, written by reference (RFC-0077 Q4).
///
/// Implemented for the types a controller hands the program
/// ([`IntoHostValue`](super::IntoHostValue)'s), for the containers a
/// controller keeps them in, and, with `byard`'s `inspect` feature, by
/// `#[derive(IntoHostValue)]` for a record.
pub trait InspectValue {
    /// Writes `self` to `out`. Never blocks, and never moves or clones what
    /// it reads beyond the page it writes.
    fn inspect(&self, out: &mut ValueWriter);
}

/// The fields of a controller, written for an inspector. `#[byard_controller]`
/// implements it on a struct with `byard`'s `inspect` feature.
pub trait InspectFields {
    /// Writes each field, in declaration order.
    fn write_fields(&self, out: &mut FieldsWriter);
}

macro_rules! ints {
    ($($t:ty),*) => {$(
        impl InspectValue for $t {
            fn inspect(&self, out: &mut ValueWriter) {
                out.int(i64::from(*self));
            }
        }
    )*};
}
ints!(i8, i16, i32, i64, u8, u16, u32);

macro_rules! wide_ints {
    ($($t:ty),*) => {$(
        impl InspectValue for $t {
            fn inspect(&self, out: &mut ValueWriter) {
                // Past `i64`, as the boundary converts it: the largest `Int`.
                out.int(i64::try_from(*self).unwrap_or(i64::MAX));
            }
        }
    )*};
}
wide_ints!(u64, usize, isize, i128, u128);

impl InspectValue for f32 {
    fn inspect(&self, out: &mut ValueWriter) {
        out.float(f64::from(*self));
    }
}

impl InspectValue for f64 {
    fn inspect(&self, out: &mut ValueWriter) {
        out.float(*self);
    }
}

impl InspectValue for bool {
    fn inspect(&self, out: &mut ValueWriter) {
        out.bool(*self);
    }
}

impl InspectValue for () {
    fn inspect(&self, out: &mut ValueWriter) {
        out.unit();
    }
}

impl InspectValue for str {
    fn inspect(&self, out: &mut ValueWriter) {
        out.text(self);
    }
}

impl InspectValue for String {
    fn inspect(&self, out: &mut ValueWriter) {
        out.text(self);
    }
}

impl InspectValue for HostValue {
    fn inspect(&self, out: &mut ValueWriter) {
        out.shown(Shown::from_host(self));
    }
}

impl<T: InspectValue + ?Sized> InspectValue for &T {
    fn inspect(&self, out: &mut ValueWriter) {
        (**self).inspect(out);
    }
}

impl<T: InspectValue + ?Sized> InspectValue for Box<T> {
    fn inspect(&self, out: &mut ValueWriter) {
        (**self).inspect(out);
    }
}

impl<T: InspectValue + ?Sized> InspectValue for Arc<T> {
    fn inspect(&self, out: &mut ValueWriter) {
        (**self).inspect(out);
    }
}

impl<T: InspectValue> InspectValue for Option<T> {
    fn inspect(&self, out: &mut ValueWriter) {
        match self {
            Some(value) => value.inspect(out),
            None => out.unit(),
        }
    }
}

impl<T: InspectValue> InspectValue for [T] {
    fn inspect(&self, out: &mut ValueWriter) {
        out.list(self.len(), self);
    }
}

impl<T: InspectValue> InspectValue for Vec<T> {
    fn inspect(&self, out: &mut ValueWriter) {
        out.list(self.len(), self);
    }
}

impl<K: InspectValue, V: InspectValue, S> InspectValue for HashMap<K, V, S> {
    fn inspect(&self, out: &mut ValueWriter) {
        out.map(self.len(), self);
    }
}

impl<T: InspectValue, S> InspectValue for HashSet<T, S> {
    fn inspect(&self, out: &mut ValueWriter) {
        out.list(self.len(), self);
    }
}

impl<T: InspectValue> InspectValue for BTreeSet<T> {
    fn inspect(&self, out: &mut ValueWriter) {
        out.list(self.len(), self);
    }
}

impl<K: InspectValue, V: InspectValue> InspectValue for BTreeMap<K, V> {
    fn inspect(&self, out: &mut ValueWriter) {
        out.map(self.len(), self);
    }
}

impl<T: InspectValue + ?Sized> InspectValue for Mutex<T> {
    fn inspect(&self, out: &mut ValueWriter) {
        match self.try_lock() {
            Ok(guard) => guard.inspect(out),
            // A thread that panicked holding it left the value as it was.
            Err(TryLockError::Poisoned(poisoned)) => poisoned.get_ref().inspect(out),
            Err(TryLockError::WouldBlock) => out.locked(),
        }
    }
}

impl<T: InspectValue + ?Sized> InspectValue for RwLock<T> {
    fn inspect(&self, out: &mut ValueWriter) {
        match self.try_read() {
            Ok(guard) => guard.inspect(out),
            Err(TryLockError::Poisoned(poisoned)) => poisoned.get_ref().inspect(out),
            Err(TryLockError::WouldBlock) => out.locked(),
        }
    }
}

macro_rules! atomics {
    ($($t:ty => $as:ident),*) => {$(
        impl InspectValue for $t {
            fn inspect(&self, out: &mut ValueWriter) {
                self.load(Ordering::Relaxed).inspect(out);
            }
        }
    )*};
}
atomics!(
    AtomicI8 => i8, AtomicI16 => i16, AtomicI32 => i32, AtomicI64 => i64,
    AtomicIsize => isize, AtomicU8 => u8, AtomicU16 => u16, AtomicU32 => u32,
    AtomicU64 => u64, AtomicUsize => usize, AtomicBool => bool
);

/// The autoref specialization `#[byard_controller]` writes each field and
/// each controller's fields through. Not for hand-written code.
#[doc(hidden)]
pub mod specialize {
    use super::{FieldsWriter, InspectFields, InspectValue};

    /// A field, or a controller, being looked at. A method call on
    /// `&Probe(x)` finds the implementation for `Probe` when `x`'s type has
    /// the trait, and the fallback for `&Probe` when it does not.
    pub struct Probe<'a, T: ?Sized>(pub &'a T);

    /// A field whose type has [`InspectValue`]: written by value.
    pub trait ByValue {
        /// Writes the field `name`.
        fn field_to(&self, name: &str, out: &mut FieldsWriter);
    }

    impl<T: InspectValue + ?Sized> ByValue for Probe<'_, T> {
        fn field_to(&self, name: &str, out: &mut FieldsWriter) {
            out.field(name, self.0);
        }
    }

    /// A field whose type has not: written by its type's name.
    pub trait ByType {
        /// Writes the field `name`.
        fn field_to(&self, name: &str, out: &mut FieldsWriter);
    }

    impl<T: ?Sized> ByType for &Probe<'_, T> {
        fn field_to(&self, name: &str, out: &mut FieldsWriter) {
            out.opaque::<T>(name);
        }
    }

    /// A controller that implements [`InspectFields`]: its fields.
    pub trait WithFields {
        /// Writes its fields.
        fn fields_to(&self, out: &mut FieldsWriter);
    }

    impl<T: InspectFields + ?Sized> WithFields for Probe<'_, T> {
        fn fields_to(&self, out: &mut FieldsWriter) {
            self.0.write_fields(out);
        }
    }

    /// A controller that does not: no fields.
    pub trait WithoutFields {
        /// Writes nothing.
        fn fields_to(&self, out: &mut FieldsWriter);
    }

    impl<T: ?Sized> WithoutFields for &Probe<'_, T> {
        fn fields_to(&self, _out: &mut FieldsWriter) {}
    }
}

#[cfg(test)]
mod tests {
    use super::specialize::{ByType as _, ByValue as _, Probe};
    use super::*;

    fn shown<T: InspectValue + ?Sized>(value: &T) -> Shown {
        written(value)
    }

    #[test]
    fn scalars_and_text_read_as_the_programs_values_do() {
        assert_eq!(shown(&3u8), Shown::Int(3));
        assert_eq!(shown(&u64::MAX), Shown::Int(i64::MAX));
        assert_eq!(shown(&1.5f32), Shown::Float(1.5));
        assert_eq!(shown(&true), Shown::Bool(true));
        assert_eq!(shown("fuse"), Shown::text("fuse"));
        assert_eq!(shown(&None::<i32>), Shown::Unit);
        assert_eq!(shown(&Some(Arc::new(String::from("a")))), Shown::text("a"));
    }

    #[test]
    fn a_long_list_is_cut_to_a_page_with_its_length() {
        let list: Vec<u32> = (0..1000).collect();
        let Shown::List { items, len } = shown(&list) else {
            panic!("a list");
        };
        assert_eq!(len, 1000);
        assert_eq!(items.len(), LIST_PAGE);
        let map: BTreeMap<String, i32> = [("a".to_owned(), 1)].into_iter().collect();
        assert_eq!(
            shown(&map),
            Shown::Map {
                pairs: vec![(Shown::text("a"), Shown::Int(1))],
                len: 1
            }
        );
    }

    #[test]
    fn a_held_lock_is_shown_as_locked_and_never_waited_for() {
        let value = Mutex::new(vec![1i64, 2]);
        assert_eq!(
            shown(&value),
            Shown::List {
                items: vec![Shown::Int(1), Shown::Int(2)],
                len: 2
            }
        );
        let held = value.lock().unwrap();
        assert_eq!(shown(&value), Shown::Locked);
        drop(held);
        let rw = RwLock::new(7u16);
        let writing = rw.write().unwrap();
        assert_eq!(shown(&rw), Shown::Locked);
        drop(writing);
        assert_eq!(shown(&rw), Shown::Int(7));
        assert_eq!(shown(&AtomicBool::new(true)), Shown::Bool(true));
    }

    #[test]
    #[allow(
        clippy::needless_borrow,
        reason = "the borrow is what picks the implementation, as in what the macro writes"
    )]
    fn a_field_is_written_by_value_when_it_can_be_and_by_type_otherwise() {
        struct NotShown;
        let mut out = FieldsWriter::new();
        (&Probe(&5i32)).field_to("count", &mut out);
        (&Probe(&std::rc::Rc::new(NotShown))).field_to("socket", &mut out);
        assert_eq!(
            out.finish(),
            [
                ("count".to_owned(), Shown::Int(5)),
                (
                    "socket".to_owned(),
                    Shown::Opaque("Rc<NotShown>".to_owned())
                ),
            ]
        );
    }

    #[test]
    fn a_type_is_named_without_its_paths() {
        assert_eq!(
            short_type_name("std::sync::Arc<app::net::Socket>"),
            "Arc<Socket>"
        );
        assert_eq!(
            short_type_name("(core::option::Option<&str>, [u8; 4])"),
            "(Option<&str>, [u8; 4])"
        );
        assert_eq!(short_type_name("Socket"), "Socket");
    }
}
