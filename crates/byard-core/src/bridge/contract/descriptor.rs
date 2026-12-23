//! The descriptor of a controller as a constant: what the macro and the
//! derives write.

use super::{Mode, Need};

/// What a controller offers (RFC-0080 §2). `#[byard_controller]` writes one,
/// and [`Controller::descriptor`](crate::bridge::Controller::descriptor)
/// gives it out.
#[derive(Clone, Copy, Debug)]
pub struct Descriptor {
    /// The name an `inject` calls it by.
    pub name: &'static str,
    /// The author's number for what the types do not show: raised when a
    /// method means something else and its types stay the same.
    pub version: u32,
    /// What it touches outside the app.
    pub needs: &'static [Need],
    /// Its methods, in the order they are written.
    pub methods: &'static [MethodRef],
}

/// One method of a [`Descriptor`].
#[derive(Clone, Copy, Debug)]
pub struct MethodRef {
    /// The name a view calls it by.
    pub name: &'static str,
    /// The first paragraph of its doc comment. Empty with none, and in a
    /// release build, where nothing reads it.
    pub doc: &'static str,
    /// Its parameters, in order.
    pub params: &'static [FieldRef],
    /// Indices of parameters marked `secret` (RFC-0083 §7, §18).
    pub secret: &'static [usize],
    /// What it gives back.
    pub answer: AnswerRef,
    /// What it fails with, when it can fail.
    pub err: Option<TypeRef>,
    /// What it says about itself.
    pub mode: Option<Mode>,
}

impl MethodRef {
    /// Whether the parameter at `index` is marked `secret`.
    #[must_use]
    pub fn is_secret(&self, index: usize) -> bool {
        self.secret.contains(&index)
    }
}

/// What a method gives back: one answer, or a stream of items.
#[derive(Clone, Copy, Debug)]
pub enum AnswerRef {
    /// A call, which answers once.
    Once(TypeRef),
    /// A stream, by its item.
    Each(TypeRef),
}

/// A name with a type: a parameter, or a field of a record.
#[derive(Clone, Copy, Debug)]
pub struct FieldRef {
    /// The name.
    pub name: &'static str,
    /// The type.
    pub ty: TypeRef,
}

/// One case of an enum, or one kind of an error.
#[derive(Clone, Copy, Debug)]
pub struct CaseRef {
    /// The name.
    pub name: &'static str,
    /// The values it carries.
    pub fields: &'static [FieldRef],
}

/// What a type with a name is made of.
#[derive(Clone, Copy, Debug)]
pub enum ShapeRef {
    /// A struct that crosses as a record.
    Record(&'static [FieldRef]),
    /// An enum, by its cases.
    Enum(&'static [CaseRef]),
    /// An error, by its kinds.
    Error(&'static [CaseRef]),
}

/// The type of a value that crosses the boundary, in Byld's terms (RFC-0080
/// §5).
///
/// A type of the program refers to what it is made of through a function, so
/// a type that holds itself does not need a constant that contains itself.
#[derive(Clone, Copy, Debug)]
pub enum TypeRef {
    /// `()`: an answer that says nothing but that it is there.
    Nothing,
    /// `Bool`.
    Bool,
    /// `Int`, with the numbers the Rust type holds.
    Int {
        /// The smallest.
        min: i64,
        /// The largest.
        max: i64,
    },
    /// `Float`.
    Float,
    /// A Rust single-precision float, written as the same Byld `Float`.
    Float32,
    /// `Str`.
    Str,
    /// `Duration`.
    Duration,
    /// Any value: a [`HostValue`](crate::bridge::HostValue), or a type whose
    /// conversions are written by hand and do not say what it is.
    Any,
    /// `T?`.
    Optional(&'static Self),
    /// `List<T>`.
    List(&'static Self),
    /// `Set<T>`.
    Set(&'static Self),
    /// `Map<K, V>`.
    Map(&'static Self, &'static Self),
    /// A record, an enum or an error of the program.
    Named {
        /// Its name in Rust.
        name: &'static str,
        /// The types it is given, for one with parameters: `Page<Item>`.
        args: &'static [Self],
        /// Whether it is an enum with no fields, which a map can have as its
        /// key.
        key: bool,
        /// What it is made of.
        shape: fn() -> &'static ShapeRef,
    },
}

impl TypeRef {
    /// `T?` of `ty`.
    ///
    /// # Panics
    ///
    /// When `ty` is already optional (`Option<Option<T>>`), which does not
    /// cross to a view and stops the program that names it from compiling.
    #[must_use]
    pub const fn optional(ty: &'static Self) -> Self {
        assert!(
            !matches!(ty, Self::Optional(_)),
            "`Option<Option<T>>` (`T??`) does not cross to a view; use a record or enum instead"
        );
        Self::Optional(ty)
    }

    /// `Map<key, value>`.
    ///
    /// # Panics
    ///
    /// When `key` is not a type a map can have as its key, which stops the
    /// program that names such a map from compiling.
    #[must_use]
    pub const fn map(key: &'static Self, value: &'static Self) -> Self {
        assert!(
            matches!(
                key,
                Self::Str | Self::Int { .. } | Self::Named { key: true, .. }
            ),
            "the keys of a map that crosses to a view are `Str`, `Int` or an enum with no fields"
        );
        Self::Map(key, value)
    }
}

/// The two types of a `Result`, whatever name it goes by, for the macro.
#[doc(hidden)]
pub trait Outcome {
    /// What it holds when it went well.
    type Ok;
    /// What it holds when it did not.
    type Err;
}

impl<T, E> Outcome for Result<T, E> {
    type Ok = T;
    type Err = E;
}

/// `text` in a debug build, which is the one that writes a project's
/// `controllers/` files, and nothing in a release build, so that a shipped app
/// does not carry its doc comments.
#[doc(hidden)]
#[must_use]
pub const fn doc(text: &'static str) -> &'static str {
    if cfg!(debug_assertions) { text } else { "" }
}

/// Whether two types are one in Byld, where every whole number is an `Int`:
/// for `#[derive(HostError)]`, whose kinds share their fields.
#[doc(hidden)]
#[must_use]
pub const fn same(a: &TypeRef, b: &TypeRef) -> bool {
    match (a, b) {
        (TypeRef::Nothing, TypeRef::Nothing)
        | (TypeRef::Bool, TypeRef::Bool)
        | (TypeRef::Int { .. }, TypeRef::Int { .. })
        | (TypeRef::Float | TypeRef::Float32, TypeRef::Float | TypeRef::Float32)
        | (TypeRef::Str, TypeRef::Str)
        | (TypeRef::Duration, TypeRef::Duration)
        | (TypeRef::Any, TypeRef::Any) => true,
        (TypeRef::Optional(a), TypeRef::Optional(b))
        | (TypeRef::List(a), TypeRef::List(b))
        | (TypeRef::Set(a), TypeRef::Set(b)) => same(a, b),
        (TypeRef::Map(a, x), TypeRef::Map(b, y)) => same(a, b) && same(x, y),
        (
            TypeRef::Named {
                name: a, args: x, ..
            },
            TypeRef::Named {
                name: b, args: y, ..
            },
        ) => same_text(a, b) && same_all(x, y),
        _ => false,
    }
}

const fn same_all(a: &[TypeRef], b: &[TypeRef]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut at = 0;
    while at < a.len() {
        if !same(&a[at], &b[at]) {
            return false;
        }
        at += 1;
    }
    true
}

const fn same_text(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut at = 0;
    while at < a.len() {
        if a[at] != b[at] {
            return false;
        }
        at += 1;
    }
    true
}
