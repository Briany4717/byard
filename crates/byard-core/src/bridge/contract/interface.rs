//! The interface of a controller as data a program can hold and read: what is
//! compared, and what a project's `controllers/<Name>.json` says.

use std::borrow::Cow;
use std::fmt::{self, Write as _};

use super::descriptor::{AnswerRef, CaseRef, Descriptor, FieldRef, MethodRef, ShapeRef, TypeRef};
use super::{Mode, Need};

/// A name or a text of an interface: a constant when it comes from a
/// descriptor, and owned when it was read from a file.
pub type Text = Cow<'static, str>;

/// What a controller offers, with each of its types once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    /// The name an `inject` calls it by.
    pub name: Text,
    /// The author's number for what the types do not show.
    pub version: u32,
    /// What it touches outside the app.
    pub needs: Vec<Need>,
    /// Its records, enums and errors with their names, in the order its
    /// methods first name them. [`Type::Named`] is a place in this list.
    pub types: Vec<(Text, Shape)>,
    /// Its methods, in the order they are written.
    pub methods: Vec<Method>,
}

/// One method of an [`Interface`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Method {
    /// The name a view calls it by.
    pub name: Text,
    /// The first paragraph of its doc comment, or nothing.
    pub doc: Text,
    /// Its parameters, in order.
    pub params: Vec<Field>,
    /// Indices of parameters marked `secret` (RFC-0083 §7, §18).
    pub secret: Vec<usize>,
    /// What it gives back.
    pub answer: Answer,
    /// What it fails with, when it can fail.
    pub err: Option<Type>,
    /// What it says about itself.
    pub mode: Option<Mode>,
}

impl Method {
    /// Whether the parameter at `index` is marked `secret`.
    #[must_use]
    pub fn is_secret(&self, index: usize) -> bool {
        self.secret.contains(&index)
    }
}

/// What a method gives back: one answer, or a stream of items.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// A call, which answers once.
    Once(Type),
    /// A stream, by its item.
    Each(Type),
}

/// A name with a type: a parameter, or a field of a record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// The name.
    pub name: Text,
    /// The type.
    pub ty: Type,
}

/// One case of an enum, or one kind of an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Case {
    /// The name.
    pub name: Text,
    /// The values it carries.
    pub fields: Vec<Field>,
}

/// What a type with a name is made of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    /// A record, by its fields.
    Record(Vec<Field>),
    /// An enum, by its cases.
    Enum(Vec<Case>),
    /// An error, by its kinds.
    Error(Vec<Case>),
}

/// The numbers an `Int` may be, both ends included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    /// The smallest.
    pub min: i64,
    /// The largest.
    pub max: i64,
}

impl Range {
    /// Every `Int` there is.
    pub const FULL: Self = Self {
        min: i64::MIN,
        max: i64::MAX,
    };

    /// Whether every number of `other` is in this range too.
    #[must_use]
    pub const fn holds(self, other: Self) -> bool {
        self.min <= other.min && self.max >= other.max
    }
}

/// The type of a value that crosses the boundary. [`Interface::text`] writes it
/// as Byld does: `List<Item>`, `Str?`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Type {
    /// An answer that says nothing but that it is there. Only ever the whole
    /// of what a method answers.
    Nothing,
    /// `Bool`.
    Bool,
    /// `Int`, and which.
    Int(Range),
    /// `Float`.
    Float,
    /// `Str`.
    Str,
    /// `Duration`.
    Duration,
    /// Any value.
    Any,
    /// `T?`.
    Optional(Box<Self>),
    /// `List<T>`.
    List(Box<Self>),
    /// `Set<T>`.
    Set(Box<Self>),
    /// `Map<K, V>`.
    Map(Box<Self>, Box<Self>),
    /// A record, an enum or an error, by its place in [`Interface::types`].
    Named(usize),
}

/// A [`Type`] with the names its places stand for. What else is known of each
/// name, `S`, is not looked at.
struct Written<'a, S> {
    ty: &'a Type,
    types: &'a [(Text, S)],
}

impl<S> fmt::Display for Written<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let of = |ty| Written {
            ty,
            types: self.types,
        };
        match self.ty {
            Type::Nothing => f.write_str("nothing"),
            Type::Bool => f.write_str("Bool"),
            Type::Int(_) => f.write_str("Int"),
            Type::Float => f.write_str("Float"),
            Type::Str => f.write_str("Str"),
            Type::Duration => f.write_str("Duration"),
            Type::Any => f.write_str("Any"),
            Type::Optional(inner) => write!(f, "{}?", of(inner)),
            Type::List(inner) => write!(f, "List<{}>", of(inner)),
            Type::Set(inner) => write!(f, "Set<{}>", of(inner)),
            Type::Map(key, value) => write!(f, "Map<{}, {}>", of(key), of(value)),
            Type::Named(at) => f.write_str(self.types.get(*at).map_or("?", |(name, _)| name)),
        }
    }
}

/// Why a controller cannot be described: two of its types would be one name in
/// the description.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DescribeError {
    /// A type has the name of one of Byld's own.
    BuiltIn {
        /// The controller.
        controller: &'static str,
        /// The name.
        name: &'static str,
    },
    /// Two types that are not the same have one name.
    TwoOfAName {
        /// The controller.
        controller: &'static str,
        /// The name.
        name: Text,
    },
}

impl fmt::Display for DescribeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BuiltIn { controller, name } => write!(
                f,
                "a type the controller `{controller}` uses is called `{name}`, which is a type of \
                 Byld's own: give it another name"
            ),
            Self::TwoOfAName { controller, name } => write!(
                f,
                "two types the controller `{controller}` uses are called `{name}`, and they are \
                 not the same: give one of them another name"
            ),
        }
    }
}

impl std::error::Error for DescribeError {}

/// The names a type of the program cannot have in a description, since Byld
/// reads them as its own.
pub const BUILT_IN: [&str; 13] = [
    "Angle", "Any", "Bool", "Color", "Duration", "Float", "Fn", "Int", "List", "Map", "Set", "Str",
    "Text",
];

impl Interface {
    /// The interface `descriptor` describes.
    ///
    /// # Errors
    ///
    /// When two of its types would be one name.
    pub fn of(descriptor: &Descriptor) -> Result<Self, DescribeError> {
        let mut naming = Naming {
            controller: descriptor.name,
            types: Vec::new(),
            met: Vec::new(),
        };
        let methods = descriptor
            .methods
            .iter()
            .map(|m| naming.method(m))
            .collect::<Result<_, _>>()?;
        let needs = Need::ALL
            .into_iter()
            .filter(|need| descriptor.needs.contains(need))
            .collect();
        Ok(Self {
            name: Text::Borrowed(descriptor.name),
            version: descriptor.version,
            needs,
            types: naming.types()?,
            methods,
        })
    }

    /// The method called `name`.
    #[must_use]
    pub fn method(&self, name: &str) -> Option<&Method> {
        self.methods.iter().find(|m| m.name == name)
    }

    /// `ty`, a type of this interface, as Byld writes it.
    #[must_use]
    pub fn text(&self, ty: &Type) -> String {
        Written {
            ty,
            types: &self.types,
        }
        .to_string()
    }
}

/// Turns the constants of a descriptor into types by their place.
struct Naming {
    controller: &'static str,
    /// The types found so far. One has no shape while the types it is made of
    /// are being looked for, which is how a type may hold itself.
    types: Vec<(Text, Option<Shape>)>,
    /// Each constant met, with the place it was given. One type can be two
    /// constants, since the compiler may keep one for each part of the program
    /// that uses it, and so can two types of one name; which it is, is seen at
    /// the end.
    met: Vec<(usize, &'static ShapeRef)>,
}

impl Naming {
    fn method(&mut self, method: &MethodRef) -> Result<Method, DescribeError> {
        Ok(Method {
            name: Text::Borrowed(method.name),
            doc: Text::Borrowed(method.doc),
            params: self.fields(method.params)?,
            secret: Vec::from(method.secret),
            answer: match &method.answer {
                AnswerRef::Once(ty) => Answer::Once(self.answered(ty)?),
                AnswerRef::Each(ty) => Answer::Each(self.answered(ty)?),
            },
            err: method.err.as_ref().map(|e| self.answered(e)).transpose()?,
            mode: method.mode,
        })
    }

    fn fields(&mut self, fields: &[FieldRef]) -> Result<Vec<Field>, DescribeError> {
        fields
            .iter()
            .map(|field| {
                Ok(Field {
                    name: Text::Borrowed(field.name),
                    ty: self.ty(&field.ty)?,
                })
            })
            .collect()
    }

    fn cases(&mut self, cases: &[CaseRef]) -> Result<Vec<Case>, DescribeError> {
        cases
            .iter()
            .map(|case| {
                Ok(Case {
                    name: Text::Borrowed(case.name),
                    fields: self.fields(case.fields)?,
                })
            })
            .collect()
    }

    fn shape(&mut self, shape: &ShapeRef) -> Result<Shape, DescribeError> {
        Ok(match shape {
            ShapeRef::Record(fields) => Shape::Record(self.fields(fields)?),
            ShapeRef::Enum(cases) => Shape::Enum(self.cases(cases)?),
            ShapeRef::Error(kinds) => Shape::Error(self.cases(kinds)?),
        })
    }

    /// The type of a whole answer, which may be nothing.
    fn answered(&mut self, ty: &TypeRef) -> Result<Type, DescribeError> {
        match ty {
            TypeRef::Nothing => Ok(Type::Nothing),
            ty => self.ty(ty),
        }
    }

    fn ty(&mut self, ty: &TypeRef) -> Result<Type, DescribeError> {
        Ok(match *ty {
            // A `()` inside something else takes whatever it is given.
            TypeRef::Nothing | TypeRef::Any => Type::Any,
            TypeRef::Bool => Type::Bool,
            TypeRef::Int { min, max } => Type::Int(Range { min, max }),
            TypeRef::Float | TypeRef::Float32 => Type::Float,
            TypeRef::Str => Type::Str,
            TypeRef::Duration => Type::Duration,
            TypeRef::Optional(inner) => Type::Optional(Box::new(self.ty(inner)?)),
            TypeRef::List(inner) => Type::List(Box::new(self.ty(inner)?)),
            TypeRef::Set(inner) => Type::Set(Box::new(self.ty(inner)?)),
            TypeRef::Map(key, value) => {
                Type::Map(Box::new(self.ty(key)?), Box::new(self.ty(value)?))
            }
            TypeRef::Named {
                name, args, shape, ..
            } => Type::Named(self.named(name, args, shape())?),
        })
    }

    /// The place of the type called `name`, made of what is at `shape`.
    fn named(
        &mut self,
        name: &'static str,
        args: &[TypeRef],
        shape: &'static ShapeRef,
    ) -> Result<usize, DescribeError> {
        if BUILT_IN.contains(&name) {
            return Err(DescribeError::BuiltIn {
                controller: self.controller,
                name,
            });
        }
        let name = self.name(name, args)?;
        if let Some(at) = self.types.iter().position(|(known, _)| *known == name) {
            let mut met = self.met.iter();
            if !met.any(|&(place, one)| place == at && std::ptr::eq(one, shape)) {
                self.met.push((at, shape));
            }
            return Ok(at);
        }
        let at = self.types.len();
        self.types.push((name, None));
        let shape = self.shape(shape)?;
        self.types[at].1 = Some(shape);
        Ok(at)
    }

    /// `Item`, or `Page<Item>` for a type with parameters.
    fn name(&mut self, name: &'static str, args: &[TypeRef]) -> Result<Text, DescribeError> {
        if args.is_empty() {
            return Ok(Text::Borrowed(name));
        }
        let mut text = format!("{name}<");
        for (at, arg) in args.iter().enumerate() {
            let ty = &self.ty(arg)?;
            let types = &self.types;
            let comma = if at == 0 { "" } else { ", " };
            // Writing to a string does not fail.
            let _ = write!(text, "{comma}{}", Written { ty, types });
        }
        text.push('>');
        Ok(Text::Owned(text))
    }

    /// The types found, once the constants that were given the place of an
    /// earlier one are seen to be the same type as it.
    fn types(mut self) -> Result<Vec<(Text, Shape)>, DescribeError> {
        // Looking at one may meet more.
        let mut at = 0;
        while let Some(&(place, shape)) = self.met.get(at) {
            let shape = self.shape(shape)?;
            if self.types[place].1.as_ref() != Some(&shape) {
                return Err(DescribeError::TwoOfAName {
                    controller: self.controller,
                    name: self.types.swap_remove(place).0,
                });
            }
            at += 1;
        }
        Ok(self
            .types
            .into_iter()
            .filter_map(|(name, shape)| Some((name, shape?)))
            .collect())
    }
}
