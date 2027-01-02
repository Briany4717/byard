//! Values made up for a view that has no preview (RFC-0077 §7), written as
//! the `preview` block the canvas draws it with and offers to write.
//!
//! Each parameter gets a value made from its type: a `Str` is the
//! parameter's own name (an empty text draws nothing and hides the layout
//! being looked at), a number is 0, a `Bool` false, a list empty, a record
//! each of its fields made the same way, an enum its first case, an `Fn` a
//! callback that does nothing, a slot a `Text` with its name. A parameter
//! with a default, or one that may be left out, is left out: the view's own
//! default is a better sample than one made up.

use byard_compiler::parser::ast::{Type, ViewDecl};

use crate::words::{self, Arg, Language};

/// The name a made-up preview has.
pub const NAME: &str = "made up";

/// How deep records inside records are made before a made-up preview gives
/// up: a record that holds itself has no finite value.
const MAX_DEPTH: usize = 6;

/// Why no values could be made for a view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CannotMake {
    /// A `bind` parameter needs a `var` of the caller's, which a preview has
    /// none of.
    Binding(String),
    /// A parameter's type is one no value can be made for here.
    Type {
        /// The parameter.
        param: String,
        /// Its type, as written.
        ty: String,
    },
}

impl CannotMake {
    /// Explains why no values could be made, in `lang`.
    #[must_use]
    pub fn message(&self, lang: Language) -> String {
        match self {
            Self::Binding(param) => words::say(
                lang,
                "`{param}` is a `bind` parameter, which needs a `var` a preview does not have",
                &[("param", Arg::from(param.as_str()))],
            ),
            Self::Type { param, ty } => words::say(
                lang,
                "no value can be made up for `{param}`, a `{ty}`",
                &[
                    ("param", Arg::from(param.as_str())),
                    ("ty", Arg::from(ty.as_str())),
                ],
            ),
        }
    }
}

impl std::fmt::Display for CannotMake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message(Language::En))
    }
}

/// The `preview "made up" { View(...) }` block for `view`, named `name`.
///
/// # Errors
///
/// [`CannotMake`] when a parameter that must be given has a type no value
/// can be made for.
pub fn preview_source(view: &ViewDecl, name: &str) -> Result<String, CannotMake> {
    let call = call(view)?;
    Ok(format!("preview \"{name}\" {{ {call} }}"))
}

/// The call of `view` with made-up values: what a preview without one
/// draws, and what the palette drops for a view.
///
/// # Errors
///
/// [`CannotMake`] when a parameter that must be given has a type no value
/// can be made for.
pub fn call(view: &ViewDecl) -> Result<String, CannotMake> {
    let mut args = Vec::new();
    let mut trailing = None;
    for param in &view.params {
        if param.default.is_some() || param.optional {
            continue;
        }
        if param.bind {
            return Err(CannotMake::Binding(param.name.as_str().to_string()));
        }
        let name = param.name.as_str();
        match &param.ty {
            // An untyped parameter is the trailing slot, `content`.
            None => trailing = Some(format!("{{ Text(\"{name}\") }}")),
            Some(ty) if is_named(ty, "Slot") => {
                args.push(format!("{name}: {{ Text(\"{name}\") }}"));
            }
            Some(ty) => args.push(format!("{name}: {}", value(view, name, ty, 0)?)),
        }
    }
    let mut out = view.name.as_str().to_string();
    out.push('(');
    out.push_str(&args.join(", "));
    out.push(')');
    if let Some(block) = trailing {
        out.push(' ');
        out.push_str(&block);
    }
    Ok(out)
}

fn is_named(ty: &Type, name: &str) -> bool {
    matches!(ty, Type::Named { name: n, .. } if n.as_str() == name)
}

/// A value of `ty` for the parameter (or field) `param` of `view`.
fn value(view: &ViewDecl, param: &str, ty: &Type, depth: usize) -> Result<String, CannotMake> {
    let cannot = || CannotMake::Type {
        param: param.to_string(),
        ty: type_text(ty),
    };
    if depth > MAX_DEPTH {
        return Err(cannot());
    }
    match ty {
        Type::Optional { .. } => Ok("none".to_string()),
        Type::Function { params, .. } => Ok(if params.is_empty() {
            "{}".to_string()
        } else {
            let names = vec!["_"; params.len()].join(", ");
            format!("{{|{names}| }}")
        }),
        Type::Named { name, args, .. } => match name.as_str() {
            "Str" => Ok(format!("\"{param}\"")),
            "Int" => Ok("0".to_string()),
            "Float" => Ok("0.0".to_string()),
            "Bool" => Ok("false".to_string()),
            "Color" => Ok("0x808080".to_string()),
            "List" | "Set" => Ok("[]".to_string()),
            "Map" => Ok("[:]".to_string()),
            _ if !args.is_empty() => Err(cannot()),
            other => record_or_enum(view, other, depth).ok_or_else(cannot)?,
        },
    }
}

/// A value of the record or enum `name` the view can see.
fn record_or_enum(view: &ViewDecl, name: &str, depth: usize) -> Option<Result<String, CannotMake>> {
    if let Some(record) = view.records.iter().find(|r| r.name.as_str() == name) {
        let mut fields = Vec::new();
        for field in &record.fields {
            if field.default.is_some() || field.optional {
                continue;
            }
            // A field is made as a parameter of its name would be.
            match value(view, field.name.as_str(), &field.ty, depth + 1) {
                Ok(v) => fields.push(format!("{}: {v}", field.name.as_str())),
                Err(e) => return Some(Err(e)),
            }
        }
        return Some(Ok(format!("{{ {} }}", fields.join(", "))));
    }
    let enumeration = view.enums.iter().find(|e| e.name.as_str() == name)?;
    // The first case that carries no fields, which a value names alone.
    let case = enumeration.cases.iter().find(|(case, _)| {
        enumeration
            .fields
            .iter()
            .all(|(c, fields)| c != case || fields.is_empty())
    })?;
    Some(Ok(format!(".{}", case.0.as_str())))
}

/// `ty` as it is written.
fn type_text(ty: &Type) -> String {
    match ty {
        Type::Named { name, args, .. } if args.is_empty() => name.as_str().to_string(),
        Type::Named { name, args, .. } => format!(
            "{}<{}>",
            name.as_str(),
            args.iter().map(type_text).collect::<Vec<_>>().join(", ")
        ),
        Type::Optional { inner, .. } => format!("{}?", type_text(inner)),
        Type::Function { params, ret, .. } => {
            let params = params.iter().map(type_text).collect::<Vec<_>>().join(", ");
            match ret {
                Some(ret) => format!("Fn({params}) -> {}", type_text(ret)),
                None => format!("Fn({params})"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_compiler::parser::parse;

    fn view(src: &str) -> ViewDecl {
        let parsed = parse(src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut v = parsed.views.into_iter().next().unwrap();
        v.records = std::sync::Arc::new(parsed.records);
        v.enums = std::sync::Arc::new(parsed.enums);
        v
    }

    #[test]
    fn each_type_gets_a_value_that_shows_the_layout() {
        let v = view(
            "type Item = { name: Str, qty: Int, note: Str? }\n\
             enum Tone { calm, loud }\n\
             View Row(label: Str, n: Int, ratio: Float, on: Bool, tags: List<Str>, \
             item: Item, tone: Tone, open: Fn(Int), close: Fn(), lead: Slot, \
             hint: Str = \"\", extra: Int?, content) { Text(label) }",
        );
        assert_eq!(
            preview_source(&v, NAME).unwrap(),
            "preview \"made up\" { Row(label: \"label\", n: 0, ratio: 0.0, on: false, \
             tags: [], item: { name: \"name\", qty: 0 }, tone: .calm, open: {|_| }, \
             close: {}, lead: { Text(\"lead\") }) { Text(\"content\") } }"
        );
    }

    #[test]
    fn a_view_with_no_parameters_is_called_as_it_is() {
        assert_eq!(
            preview_source(&view("View Logo() { Text(\"x\") }"), "made up").unwrap(),
            "preview \"made up\" { Logo() }"
        );
    }

    #[test]
    fn what_cannot_be_made_says_why() {
        let bind = view("View Field(bind value: Str) { Text(value) }");
        assert_eq!(
            preview_source(&bind, NAME),
            Err(CannotMake::Binding("value".to_string()))
        );
        let generic = view("View Pick(of: Thing<Int>) { Text(\"x\") }");
        assert_eq!(
            preview_source(&generic, NAME).unwrap_err().to_string(),
            "no value can be made up for `of`, a `Thing<Int>`"
        );
        let looping = view("type Node = { next: Node }\nView Tree(root: Node) { Text(\"x\") }");
        assert!(preview_source(&looping, NAME).is_err());
    }
}
