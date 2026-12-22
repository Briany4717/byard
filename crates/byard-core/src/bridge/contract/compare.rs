//! Whether a controller still does what the views were written for (RFC-0080
//! §4).
//!
//! The comparison is by structure. What a method takes and what it gives back
//! are held to opposite rules: a controller may take more than it did, and may
//! give less. So every type is compared one way for a parameter and the other
//! for an answer, all the way down.

use std::fmt;

use super::Mode;
use super::interface::{Answer, Case, Field, Interface, Method, Range, Shape, Type};

/// What is different about one method, or about the whole controller, in the
/// words of the error that tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    /// The method, or `None` for the controller itself.
    pub method: Option<String>,
    /// Each thing that does not fit.
    pub what: Vec<String>,
    /// Where the views call the method: `src/main.byd:23:39`.
    pub calls: Vec<String>,
}

/// A controller that is not the one the views were written for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mismatch {
    /// The controller.
    pub controller: String,
    /// The file that says what the views were written for.
    pub file: String,
    /// The package whose file it is, or `None` for the app's own.
    pub package: Option<String>,
    /// Everything that does not fit.
    pub differences: Vec<Difference>,
}

/// How many places one difference names before it only counts them.
const CALLS_SHOWN: usize = 3;

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            controller,
            file,
            package,
            differences,
        } = self;
        write!(f, "the controller `{controller}` is not the one ")?;
        match package {
            Some(package) => write!(f, "the views of `{package}` were written for")?,
            None => f.write_str("the views were written for")?,
        }
        for Difference {
            method,
            what,
            calls,
        } in differences
        {
            let of = method.as_deref().unwrap_or("version");
            for what in what {
                write!(f, "\n  {of}: {what}")?;
            }
            let Some((first, rest)) = calls.split_first() else {
                continue;
            };
            let indent = of.chars().count() + 4;
            write!(f, "\n{:indent$}called at {first}", "")?;
            for call in rest.iter().take(CALLS_SHOWN - 1) {
                write!(f, ", {call}")?;
            }
            if calls.len() > CALLS_SHOWN {
                write!(f, " and {} more", calls.len() - CALLS_SHOWN)?;
            }
        }
        match package {
            Some(package) => write!(
                f,
                "\nhelp: `{package}` needs the `{controller}` its {file} describes: provide one \
                 that fits it, or use a version of the package written for this one"
            ),
            None => f.write_str("\nhelp: run `byard controllers`, then `byard check`"),
        }
    }
}

/// What would break for views written against `need` and run against `offer`,
/// looking only at the methods in `called`, each once, in that order. `file`
/// is how the text names where `need` was read from.
///
/// A called method `need` does not have is left alone: nothing was written
/// down about it, so there is nothing for it to differ from.
#[must_use]
pub fn differences<'a>(
    need: &Interface,
    offer: &Interface,
    called: impl IntoIterator<Item = &'a str>,
    file: &str,
) -> Vec<Difference> {
    let mut found = Vec::new();
    if need.version != offer.version {
        found.push(Difference {
            method: None,
            what: vec![format!(
                "{} in {file} and {} in the app",
                need.version, offer.version
            )],
            calls: Vec::new(),
        });
    }
    for name in called {
        let Some(needed) = need.method(name) else {
            continue;
        };
        let what = match offer.method(name) {
            Some(offered) => {
                let mut comparing = Comparing {
                    need,
                    offer,
                    file,
                    what: Vec::new(),
                    seen: Vec::new(),
                };
                comparing.method(needed, offered);
                comparing.what
            }
            None => vec![format!("the app's `{}` has no `{name}`", offer.name)],
        };
        if !what.is_empty() {
            found.push(Difference {
                method: Some(name.to_owned()),
                what,
                calls: Vec::new(),
            });
        }
    }
    found
}

/// Where in a method a type is.
#[derive(Clone, Copy)]
enum Place<'a> {
    /// A parameter, by its number from 1 and its name.
    Param(usize, &'a str),
    /// What a call answers.
    Answer,
    /// An item of a stream.
    Item,
    /// What it fails with.
    Error,
}

impl Place<'_> {
    /// Whether the views give the value, and the controller takes it.
    const fn is_given(self) -> bool {
        matches!(self, Self::Param(..))
    }
}

impl fmt::Display for Place<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Param(at, name) => write!(f, "parameter {at}, `{name}`,"),
            Self::Answer => f.write_str("what it answers"),
            Self::Item => f.write_str("each item"),
            Self::Error => f.write_str("its error"),
        }
    }
}

/// How two types fit, leaving out what is inside the records and enums they
/// name, which is told where it is.
#[derive(Clone, Copy)]
enum Fit {
    Yes,
    /// They are not one type.
    No,
    /// They are both an `Int`, and the app takes fewer numbers.
    Narrower(Range, Range),
}

/// The comparison of one method.
struct Comparing<'a> {
    need: &'a Interface,
    offer: &'a Interface,
    file: &'a str,
    /// What was found.
    what: Vec<String>,
    /// The pairs of named types already compared, and whether as something
    /// given, so that a type that holds itself ends and one used twice is told
    /// once.
    seen: Vec<(usize, usize, bool)>,
}

impl<'a> Comparing<'a> {
    fn method(&mut self, need: &'a Method, offer: &'a Method) {
        self.params(need, offer);
        match (&need.answer, &offer.answer) {
            (Answer::Once(n), Answer::Once(o)) => self.at(Place::Answer, n, o),
            (Answer::Each(n), Answer::Each(o)) => self.at(Place::Item, n, o),
            (Answer::Once(_), Answer::Each(_)) => self.say(format!(
                "it is a call in {} and a stream in the app",
                self.file
            )),
            (Answer::Each(_), Answer::Once(_)) => self.say(format!(
                "it is a stream in {} and a call in the app",
                self.file
            )),
        }
        // A method that can now fail, or no longer can, is one whose kinds of
        // error changed.
        if let (Some(n), Some(o)) = (&need.err, &offer.err) {
            self.error(n, o);
        }
        if !mode_fits(need, offer) {
            self.say(format!(
                "its mode is {} in {} and {} in the app",
                mode_text(need.mode),
                self.file,
                mode_text(offer.mode)
            ));
        }
    }

    /// Parameters are given by position and are told apart by name, so both
    /// have to be the same; only something new at the end that may be left out
    /// goes unnoticed.
    fn params(&mut self, need: &'a Method, offer: &'a Method) {
        let same_names = need
            .params
            .iter()
            .zip(&offer.params)
            .all(|(n, o)| n.name == o.name);
        let added_fit = offer
            .params
            .iter()
            .skip(need.params.len())
            .all(|p| matches!(p.ty, Type::Optional(_)));
        if !same_names || !added_fit || offer.params.len() < need.params.len() {
            self.say(format!(
                "it is `{}` in {} and `{}` in the app",
                Signature(self.need, need),
                self.file,
                Signature(self.offer, offer)
            ));
        }
        for (at, n) in need.params.iter().enumerate() {
            if let Some(o) = offer.params.iter().find(|o| o.name == n.name) {
                self.at(Place::Param(at + 1, &n.name), &n.ty, &o.ty);
            }
        }
    }

    fn say(&mut self, what: String) {
        self.what.push(what);
    }

    /// Compares the whole of what is at `place`.
    fn at(&mut self, place: Place<'a>, need: &'a Type, offer: &'a Type) {
        let fit = self.fit(place, need, offer);
        self.tell(fit, &place, need, offer);
    }

    /// Compares the field `name` of a type called `of`.
    fn field(&mut self, place: Place<'a>, of: &str, name: &str, need: &'a Type, offer: &'a Type) {
        let fit = self.fit(place, need, offer);
        let subject = InType(format_args!("`{name}` of `{of}`"), place);
        self.tell(fit, &subject, need, offer);
    }

    fn tell(&mut self, fit: Fit, subject: &impl fmt::Display, need: &Type, offer: &Type) {
        let file = self.file;
        match fit {
            Fit::Yes => {}
            Fit::No => {
                let (need, offer) = (self.need.text(need), self.offer.text(offer));
                self.say(format!(
                    "{subject} is {need} in {file} and {offer} in the app"
                ));
            }
            Fit::Narrower(need, offer) => self.say(format!(
                "{subject} takes {} in {file} and {} in the app",
                Numbers(need),
                Numbers(offer)
            )),
        }
    }

    /// Whether `offer` can stand where `need` was. What is wrong inside a named
    /// type is told from here, since it has a better place than the whole.
    fn fit(&mut self, place: Place<'a>, need: &'a Type, offer: &'a Type) -> Fit {
        match (need, offer) {
            (Type::Optional(n), Type::Optional(o))
            | (Type::List(n), Type::List(o))
            | (Type::Set(n), Type::Set(o)) => self.fit(place, n, o),
            // What takes a `T?` takes a `T`, and what was written for a `T?`
            // is ready for a `T`.
            (n, Type::Optional(o)) if place.is_given() => self.fit(place, n, o),
            (Type::Optional(n), o) if !place.is_given() => self.fit(place, n, o),
            (Type::Map(nk, nv), Type::Map(ok, ov)) => match self.fit(place, nk, ok) {
                Fit::Yes => self.fit(place, nv, ov),
                not => not,
            },
            (Type::Int(n), Type::Int(o)) if place.is_given() && !o.holds(*n) => {
                Fit::Narrower(*n, *o)
            }
            (Type::Nothing, Type::Nothing)
            | (Type::Bool, Type::Bool)
            | (Type::Int(_), Type::Int(_))
            | (Type::Float, Type::Float)
            | (Type::Str, Type::Str)
            | (Type::Duration, Type::Duration)
            | (Type::Any, Type::Any) => Fit::Yes,
            (Type::Named(n), Type::Named(o)) => self.named(place, *n, *o),
            _ => Fit::No,
        }
    }

    /// Compares two types of the program. Their names may differ: a view never
    /// writes the name of a Rust type.
    fn named(&mut self, place: Place<'a>, need: usize, offer: usize) -> Fit {
        let (Some((_, n)), Some((name, o))) =
            (self.need.types.get(need), self.offer.types.get(offer))
        else {
            return Fit::No;
        };
        let pair = (need, offer, place.is_given());
        if self.seen.contains(&pair) {
            return Fit::Yes;
        }
        self.seen.push(pair);
        match (n, o) {
            (Shape::Record(n), Shape::Record(o)) => self.record(place, name, n, o),
            (Shape::Enum(n), Shape::Enum(o)) => self.cases(place, name, n, o),
            // The kinds of an error may change, whatever carries it.
            (Shape::Error(_), Shape::Error(_)) => {}
            _ => {
                let what = format!(
                    "{} is {} in {} and {} in the app",
                    InType(format_args!("`{name}`"), place),
                    n.word(),
                    self.file,
                    o.word()
                );
                self.say(what);
            }
        }
        Fit::Yes
    }

    fn record(&mut self, place: Place<'a>, of: &str, need: &'a [Field], offer: &'a [Field]) {
        for n in need {
            match offer.iter().find(|o| o.name == n.name) {
                Some(o) => self.field(place, of, &n.name, &n.ty, &o.ty),
                None => self.say(format!(
                    "{} has no `{}` in the app",
                    InType(format_args!("`{of}`"), place),
                    n.name
                )),
            }
        }
        if !place.is_given() {
            return;
        }
        // Nobody gives the views' records what they were not written with.
        for o in offer {
            let is_new = !need.iter().any(|n| n.name == o.name);
            if is_new && !matches!(o.ty, Type::Optional(_)) {
                self.say(format!(
                    "{} needs `{}` in the app, which is not in {}",
                    InType(format_args!("`{of}`"), place),
                    o.name,
                    self.file
                ));
            }
        }
    }

    fn cases(&mut self, place: Place<'a>, of: &str, need: &'a [Case], offer: &'a [Case]) {
        for n in need {
            let Some(o) = offer.iter().find(|o| o.name == n.name) else {
                if place.is_given() {
                    self.say(format!(
                        "{} has no case `{}` in the app",
                        InType(format_args!("`{of}`"), place),
                        n.name
                    ));
                }
                continue;
            };
            // A case with fields is a record, and one without is a text.
            if n.fields.is_empty() == o.fields.is_empty() {
                let of = format!("{of}.{}", n.name);
                self.record(place, &of, &n.fields, &o.fields);
            } else {
                let (then, now) = if n.fields.is_empty() {
                    ("no", "some")
                } else {
                    ("some", "none")
                };
                self.say(format!(
                    "{} has {then} fields in {} and {now} in the app",
                    InType(format_args!("`{}` of `{of}`", n.name), place),
                    self.file
                ));
            }
        }
        if place.is_given() {
            return;
        }
        for o in offer {
            if !need.iter().any(|n| n.name == o.name) {
                self.say(format!(
                    "{} has a case `{}` in the app that is not in {}",
                    InType(format_args!("`{of}`"), place),
                    o.name,
                    self.file
                ));
            }
        }
    }

    /// An arm that was written for the kinds of an error handles any of them,
    /// so two errors always fit. One that was a plain record or a text is
    /// something a view reads, as an answer is.
    fn error(&mut self, need: &'a Type, offer: &'a Type) {
        let shape = |of: &'a Interface, ty: &'a Type| match ty {
            Type::Named(at) => of.types.get(*at).map(|(name, shape)| (name, shape)),
            _ => None,
        };
        match (shape(self.need, need), shape(self.offer, offer)) {
            (Some((_, Shape::Error(_))), Some((_, Shape::Record(fields)))) => {
                let has = |name| fields.iter().any(|f| f.name == name && f.ty == Type::Str);
                if !has("kind") || !has("message") {
                    self.tell(Fit::No, &Place::Error, need, offer);
                }
            }
            (Some((_, Shape::Record(fields))), Some((name, Shape::Error(kinds)))) => {
                self.record_as_error(name, fields, kinds);
            }
            _ => self.at(Place::Error, need, offer),
        }
    }

    /// A record of the views against an error of the app, which reaches them
    /// as a record too: `kind`, `message`, and what each kind has, which is
    /// nothing for the others.
    fn record_as_error(&mut self, of: &str, need: &'a [Field], offer: &'a [Case]) {
        for n in need {
            if n.name == "kind" || n.name == "message" {
                self.field(Place::Error, of, &n.name, &n.ty, &Type::Str);
                continue;
            }
            let mut offered = offer.iter().flat_map(|kind| &kind.fields);
            match (&n.ty, offered.find(|o| o.name == n.name)) {
                (Type::Optional(ty), Some(o)) => {
                    let offered_ty = match &o.ty {
                        Type::Optional(inner) => inner,
                        other => other,
                    };
                    self.field(Place::Error, of, &n.name, ty, offered_ty);
                }
                (_, Some(o)) => {
                    let suffix = if matches!(o.ty, Type::Optional(_)) {
                        ""
                    } else {
                        "?"
                    };
                    self.say(format!(
                        "{} is {} in {} and {}{suffix} in the app",
                        InType(format_args!("`{}` of `{of}`", n.name), Place::Error),
                        self.need.text(&n.ty),
                        self.file,
                        self.offer.text(&o.ty)
                    ));
                }
                (_, None) => self.say(format!(
                    "{} has no `{}` in the app",
                    InType(format_args!("`{of}`"), Place::Error),
                    n.name
                )),
            }
        }
    }
}

impl Shape {
    const fn word(&self) -> &'static str {
        match self {
            Self::Record(_) => "a record",
            Self::Enum(_) => "an enum",
            Self::Error(_) => "an error",
        }
    }
}

/// Whether views written for the mode of `need` can count on the same from
/// `offer`.
fn mode_fits(need: &Method, offer: &Method) -> bool {
    match (need.mode, offer.mode) {
        (n, o) if n == o => true,
        // Both are a promise a view may count on.
        (Some(Mode::Complete | Mode::State), _) => false,
        // It may count on every item too, unless it is not a stream any more,
        // which is told by itself.
        (None, Some(o)) => !(o.is_of_a_stream() && matches!(need.answer, Answer::Each(_))),
        _ => true,
    }
}

const fn mode_text(mode: Option<Mode>) -> &'static str {
    match mode {
        None => "none",
        Some(mode) => mode.as_str(),
    }
}

/// Something inside a type, and where the type is.
struct InType<'a>(fmt::Arguments<'a>, Place<'a>);

impl fmt::Display for InType<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(what, place) = self;
        // A parameter brings the comma that closes it.
        let close = if place.is_given() { "" } else { "," };
        write!(f, "{what}, in {place}{close}")
    }
}

/// A method as a view would call it: `take(sku: Str, count: Int)`.
struct Signature<'a>(&'a Interface, &'a Method);

impl fmt::Display for Signature<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(of, method) = self;
        write!(f, "{}(", method.name)?;
        for (at, param) in method.params.iter().enumerate() {
            let comma = if at == 0 { "" } else { ", " };
            write!(f, "{comma}{}: {}", param.name, of.text(&param.ty))?;
        }
        f.write_str(")")
    }
}

/// A range, in words.
struct Numbers(Range);

impl fmt::Display for Numbers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(Range { min, max }) = self;
        match (*min == i64::MIN, *max == i64::MAX) {
            (true, true) => f.write_str("any Int"),
            (true, false) => write!(f, "{max} or less"),
            (false, true) => write!(f, "{min} or more"),
            (false, false) => write!(f, "{min} to {max}"),
        }
    }
}
