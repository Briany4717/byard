//! What the property panel shows of an element (RFC-0078 §2, "The property
//! panel"): its attributes, each with the value the file writes, what can be
//! done with it, and the change that writes a new one.
//!
//! For an intrinsic, the attributes are its catalogue entry's (RFC-0005,
//! RFC-0018); for a user view call, the view's parameters. A value the file
//! writes as a literal, a theme token or a tuple of literals can be edited;
//! any other expression is shown with its text and locked, since the canvas
//! cannot write an expression back. An attribute the file does not write is
//! shown unset, and setting it adds it.

use byard_compiler::diagnostics::Span;
use byard_compiler::edit::{Change, Document, NodeRef};
use byard_compiler::interp::intrinsics::{self, AttrClass, PropType};
use byard_compiler::interp::theme::Theme;
use byard_compiler::parser::ast::{
    Arg, AttrKind, ElementNode, Expr, Member, StrPart, Type, UnOp, ViewDecl,
};
use byard_compiler::resolve::ViewDeclaration;

use crate::words::{self, Arg as WordArg, Language};

/// The section of the panel an attribute is listed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    /// A user view's parameters.
    Parameters,
    /// Size, spacing, alignment.
    Layout,
    /// Colours, corners, borders, effects.
    Look,
    /// Content and typography.
    Text,
    /// Event handlers, shown with their text.
    Events,
    /// What the catalogue does not list (accessibility, the cursor).
    Other,
}

impl Group {
    /// The group's title in the panel.
    #[must_use]
    pub fn title(self) -> &'static str {
        self.title_in(Language::En)
    }

    /// The group's title in the panel, in `lang`.
    #[must_use]
    pub fn title_in(self, lang: Language) -> &'static str {
        let key = match self {
            Self::Parameters => "Parameters",
            Self::Layout => "Layout",
            Self::Look => "Look",
            Self::Text => return words::label(lang, "group|Text"),
            Self::Events => "Events",
            Self::Other => "Other",
        };
        words::tr(lang, key)
    }
}

/// What kind of control an attribute gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A number field, and a handle for the attributes that have one.
    Number,
    /// A text field.
    Text,
    /// A switch.
    Bool,
    /// A menu of these cases.
    Choice(Vec<String>),
    /// A colour: a literal, or one of the theme's colour tokens.
    Color,
    /// One of the theme's type styles.
    Typo,
    /// A length: a number, a tuple of numbers, or one of the theme's shapes
    /// (for `radius`).
    Length,
    /// An event: its handler's text, or **Add handler** when it has none.
    Event,
    /// Nothing the panel can edit: shown when written.
    Other,
}

/// The value the file writes.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// Not written: the default applies.
    Unset,
    /// A number literal.
    Number(f64),
    /// A string literal with no interpolation, as it reads.
    Text(String),
    /// `true` or `false`.
    Bool(bool),
    /// An enum case written bare (`align: center`).
    Case(String),
    /// A colour literal, `0xRRGGBB` or `0xAARRGGBB`.
    Color(i64),
    /// A theme token, `t.primary`: the token's name.
    Token(String),
    /// A tuple of number literals, `(vertical: 24, horizontal: 28)`: each
    /// part's name (its index for a positional one) and value.
    Tuple(Vec<(String, f64)>),
    /// Any other expression: the canvas does not write it back.
    Locked,
}

/// One attribute of the element.
#[derive(Clone, Debug, PartialEq)]
pub struct Prop {
    /// The attribute's name, `p`, or `text` for a `Text`'s content.
    pub name: String,
    /// Where it is listed.
    pub group: Group,
    /// What control it gets.
    pub kind: Kind,
    /// The value the file writes.
    pub value: Value,
    /// The value's text as written, and where; `None` when it is unset.
    pub written: Option<(String, Span)>,
    /// Whether it is the positional content (`Text("…")`'s text), written
    /// with [`Change::SetContent`] rather than as an attribute.
    pub content: bool,
    /// Whether it is a whole number of pixels or a count, which dragging its
    /// label changes a pixel at a time.
    pub whole: bool,
}

/// The element the panel shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    /// The node, for the edits.
    pub node: NodeRef,
    /// `Column`, `Text`, `Tile`.
    pub name: String,
    /// The view it is written in.
    pub view: String,
    /// The name the view gives the theme (`inject Theme as t`), which a
    /// token is written with; `None` when it injects none.
    pub theme: Option<String>,
    /// Whether it is an intrinsic (else a user view call or a native view).
    pub intrinsic: bool,
    /// Its attributes, by group, written ones first.
    pub props: Vec<Prop>,
}

/// Why the element of a span has no properties to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unfound {
    /// The file does not parse.
    Syntax(String),
    /// No element of the file is written at the span.
    NoElement,
}

impl Unfound {
    /// Explains why no properties are shown, in `lang`.
    #[must_use]
    pub fn message(&self, lang: Language) -> String {
        match self {
            Self::Syntax(message) => words::say(
                lang,
                "the file does not parse: {message}",
                &[("message", WordArg::from(message.as_str()))],
            ),
            Self::NoElement => {
                String::from(words::tr(lang, "no element of the file is written there"))
            }
        }
    }
}

impl std::fmt::Display for Unfound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message(Language::En))
    }
}

/// The node of `doc` whose span is `span`: an element of a view body.
#[must_use]
pub fn node_at(doc: &Document, span: Span) -> Option<NodeRef> {
    doc.members()
        .into_iter()
        .filter_map(|path| doc.node(&path))
        .find(|node| node.span == span)
}

/// The element written at `span` of `doc`, with its attributes. `views`
/// are the program's views, for a user view call's parameters.
///
/// # Errors
///
/// [`Unfound::NoElement`] when no element of the file is written there.
pub fn describe(
    doc: &Document,
    span: Span,
    views: &[ViewDecl],
    declarations: &[ViewDeclaration],
) -> Result<Element, Unfound> {
    let node = node_at(doc, span).ok_or(Unfound::NoElement)?;
    let Some(Member::Element(el)) = doc.member(&node.path) else {
        return Err(Unfound::NoElement);
    };
    let source = doc.source();
    let view = node.path.view.as_str().to_string();
    let theme = doc
        .parsed()
        .views
        .iter()
        .find(|v| v.name == node.path.view)
        .and_then(theme_alias);
    let name = el.name.as_str().to_string();
    let (intrinsic, props) = match intrinsics::lookup_in(declarations, &name) {
        Some(entry) => (true, intrinsic_props(el, &entry, source, theme.as_deref())),
        None => (
            false,
            view_props(el, views, &doc.parsed().enums, source, theme.as_deref()),
        ),
    };
    Ok(Element {
        node,
        name,
        view,
        theme,
        intrinsic,
        props,
    })
}

/// The name `view` gives the theme: `t` in `inject Theme as t`.
fn theme_alias(view: &ViewDecl) -> Option<String> {
    view.body.iter().find_map(|m| match m {
        Member::Inject {
            ty: Type::Named { name, .. },
            name: alias,
            ..
        } if name.as_str() == "Theme" => Some(alias.as_str().to_string()),
        _ => None,
    })
}

/// The text attributes, which the panel lists under Text whatever their
/// class.
const TEXT_ATTRS: [&str; 10] = [
    "typo",
    "color",
    "size",
    "weight",
    "font",
    "variations",
    "wrap",
    "lines",
    "overflow",
    "selectable",
];

/// Whether a value of type `ty` is a whole number of pixels or a count.
fn is_whole(ty: Option<PropType>) -> bool {
    matches!(ty, Some(PropType::Int | PropType::Len))
}

/// The kind of control `ty` gets.
fn kind_of(name: &str, ty: PropType) -> Kind {
    match ty {
        PropType::Int | PropType::Float => Kind::Number,
        PropType::Len | PropType::Vec2 => Kind::Length,
        PropType::Bool => Kind::Bool,
        PropType::Str if name != "shadow" && name != "gradient" => Kind::Text,
        PropType::Color => Kind::Color,
        PropType::Typo => Kind::Typo,
        PropType::Enum(cases) => Kind::Choice(cases.iter().map(|c| (*c).to_string()).collect()),
        PropType::WeightAxis => Kind::Choice(
            ["thin", "regular", "medium", "bold"]
                .into_iter()
                .map(str::to_string)
                .collect(),
        ),
        _ => Kind::Other,
    }
}

/// The attributes of an intrinsic: its content, the ones the file writes,
/// then the rest of its catalogue entry, unset.
fn intrinsic_props(
    el: &ElementNode,
    entry: &intrinsics::Intrinsic,
    source: &str,
    theme: Option<&str>,
) -> Vec<Prop> {
    let mut props = Vec::new();
    if let (Some(PropType::Str), Some(arg)) = (entry.content, el.content.first()) {
        props.push(Prop {
            name: "text".to_string(),
            group: Group::Text,
            kind: Kind::Text,
            value: read(&arg.value, &Kind::Text, theme),
            written: Some(written(source, arg.value.span())),
            content: true,
            whole: false,
        });
    }
    let group_of = |name: &str| {
        if TEXT_ATTRS.contains(&name) || (name == "align" && el.name.as_str() == "Text") {
            Group::Text
        } else if entry.has_event(name) {
            Group::Events
        } else {
            match entry.property_class(name) {
                Some(AttrClass::Layout) => Group::Layout,
                Some(AttrClass::Paint) => Group::Look,
                None => Group::Other,
            }
        }
    };
    for attr in el.attrs.iter().filter(|a| a.axis.is_none()) {
        let name = attr.name.as_str();
        let (kind, value) = match &attr.kind {
            AttrKind::Prop { value } => {
                let kind = entry
                    .property_type(name)
                    .map_or(Kind::Other, |ty| kind_of(name, ty));
                let read = read(value, &kind, theme);
                (kind, (read, value.span()))
            }
            AttrKind::Event { .. } => (Kind::Event, (Value::Locked, attr.span)),
            // A spread is the style's, shown with the styles.
            AttrKind::Spread { .. } => continue,
        };
        props.push(Prop {
            name: name.to_string(),
            group: if matches!(attr.kind, AttrKind::Event { .. }) {
                Group::Events
            } else {
                group_of(name)
            },
            kind,
            value: value.0,
            written: Some(written(source, value.1)),
            content: false,
            whole: is_whole(entry.property_type(name)),
        });
    }
    let mut unset: Vec<(&str, PropType)> = entry
        .properties()
        .filter(|(name, _)| !el.attrs.iter().any(|a| a.name.as_str() == *name))
        .collect();
    unset.sort_unstable_by_key(|(name, _)| *name);
    for (name, ty) in unset {
        let kind = kind_of(name, ty);
        if kind == Kind::Other {
            continue;
        }
        props.push(Prop {
            name: name.to_string(),
            group: group_of(name),
            kind,
            value: Value::Unset,
            written: None,
            content: false,
            whole: is_whole(Some(ty)),
        });
    }
    props.extend(event_props(el, entry, source));
    props.sort_by_key(|p| p.group);
    props
}

/// The element's events: its primary action, written after it
/// (`Button("Go") => go()`), then each event it has no handler for, which
/// the panel offers **Add handler** for.
fn event_props(el: &ElementNode, entry: &intrinsics::Intrinsic, source: &str) -> Vec<Prop> {
    let mut props = Vec::new();
    if let Some(action) = &el.action {
        props.push(Prop {
            name: "=>".to_string(),
            group: Group::Events,
            kind: Kind::Event,
            value: Value::Locked,
            written: Some(written(source, action.span())),
            content: false,
            whole: false,
        });
    }
    let mut events: Vec<&str> = entry
        .events()
        .filter(|name| !el.attrs.iter().any(|a| a.name.as_str() == *name))
        .collect();
    events.sort_unstable();
    props.extend(events.into_iter().map(|name| Prop {
        name: name.to_string(),
        group: Group::Events,
        kind: Kind::Event,
        value: Value::Unset,
        written: None,
        content: false,
        whole: false,
    }));
    props
}

/// The parameters of a user view call, from the view's declaration.
fn view_props(
    el: &ElementNode,
    views: &[ViewDecl],
    enums: &[byard_compiler::parser::ast::EnumDecl],
    source: &str,
    theme: Option<&str>,
) -> Vec<Prop> {
    let Some(decl) = views.iter().find(|v| v.name == el.name) else {
        // A native or platform view: its Rust has the parameters.
        return Vec::new();
    };
    let mut props = Vec::new();
    for (at, param) in decl.params.iter().enumerate() {
        let kind = param
            .ty
            .as_ref()
            .map_or(Kind::Other, |ty| param_kind(ty, enums));
        let arg = argument(el, param.name.as_str(), at);
        let (value, written) = match arg {
            Some(arg) if !arg.bind => (
                read(&arg.value, &kind, theme),
                Some(written(source, arg.value.span())),
            ),
            Some(arg) => (Value::Locked, Some(written(source, arg.span))),
            None => (Value::Unset, None),
        };
        let whole = matches!(&param.ty, Some(Type::Named { name, args, .. }) if args.is_empty() && name.as_str() == "Int");
        props.push(Prop {
            name: param.name.as_str().to_string(),
            group: Group::Parameters,
            kind,
            value,
            written,
            content: false,
            whole,
        });
    }
    props
}

/// The argument of `el` for parameter `name`, the `at`th: named, or
/// positional at that place.
fn argument<'e>(el: &'e ElementNode, name: &str, at: usize) -> Option<&'e Arg> {
    el.content
        .iter()
        .find(|a| a.name.as_ref().is_some_and(|n| n.as_str() == name))
        .or_else(|| el.content.get(at).filter(|a| a.name.is_none()))
}

/// The control a parameter of type `ty` gets.
fn param_kind(ty: &Type, enums: &[byard_compiler::parser::ast::EnumDecl]) -> Kind {
    let Type::Named { name, args, .. } = ty else {
        return Kind::Other;
    };
    if !args.is_empty() {
        return Kind::Other;
    }
    match name.as_str() {
        "Int" | "Float" => Kind::Number,
        "Str" => Kind::Text,
        "Bool" => Kind::Bool,
        "Color" => Kind::Color,
        other => enums
            .iter()
            .find(|e| e.name.as_str() == other)
            // A case that carries values is not a bare word to pick.
            .filter(|e| e.fields.is_empty())
            .map_or(Kind::Other, |e| {
                Kind::Choice(
                    e.cases
                        .iter()
                        .map(|(c, _)| c.as_str().to_string())
                        .collect(),
                )
            }),
    }
}

/// The text at `span` of `source`, and the span.
fn written(source: &str, span: Span) -> (String, Span) {
    let text = source
        .get(span.start as usize..span.end as usize)
        .unwrap_or("")
        .to_string();
    (text, span)
}

/// What `expr` is, as the panel can edit it for `kind`.
fn read(expr: &Expr, kind: &Kind, theme: Option<&str>) -> Value {
    match (expr, kind) {
        (Expr::IntLit(n, _), Kind::Color) => Value::Color(*n),
        (
            Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::Unary { .. },
            Kind::Number | Kind::Length,
        ) => number(expr).map_or(Value::Locked, Value::Number),
        (Expr::Ident(word, _), Kind::Bool) if matches!(word.as_str(), "true" | "false") => {
            Value::Bool(word.as_str() == "true")
        }
        (Expr::Ident(word, _), Kind::Choice(cases)) if cases.iter().any(|c| c == word.as_str()) => {
            Value::Case(word.as_str().to_string())
        }
        (Expr::StrLit(parts, _), Kind::Text) => match parts.as_slice() {
            [] => Value::Text(String::new()),
            [StrPart::Text(text)] => Value::Text(text.clone()),
            _ => Value::Locked,
        },
        (Expr::Member { base, field, .. }, Kind::Color | Kind::Typo | Kind::Length) => {
            match (base.as_ref(), theme) {
                (Expr::Ident(alias, _), Some(theme)) if alias.as_str() == theme => {
                    Value::Token(field.as_str().to_string())
                }
                _ => Value::Locked,
            }
        }
        (Expr::Tuple(args, _), Kind::Length) => args
            .iter()
            .enumerate()
            .map(|(at, arg)| {
                let name = arg
                    .name
                    .as_ref()
                    .map_or_else(|| at.to_string(), |n| n.as_str().to_string());
                number(&arg.value).map(|n| (name, n))
            })
            .collect::<Option<Vec<_>>>()
            .map_or(Value::Locked, Value::Tuple),
        _ => Value::Locked,
    }
}

/// The number a literal, or a negated literal, is.
fn number(expr: &Expr) -> Option<f64> {
    match expr {
        // A layout value is far below 2^53, where an i64 stops being exact.
        #[allow(clippy::cast_precision_loss)]
        Expr::IntLit(n, _) => Some(*n as f64),
        Expr::FloatLit(n, _) => Some(*n),
        Expr::Unary {
            op: UnOp::Neg, rhs, ..
        } => number(rhs).map(|n| -n),
        _ => None,
    }
}

/// `text` as a byld string literal.
#[must_use]
pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// A number as byld writes it for `kind`: a whole number without a point.
#[must_use]
pub fn number_text(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        // Whole and in range, by the test above.
        #[allow(clippy::cast_possible_truncation)]
        let whole = value as i64;
        whole.to_string()
    } else {
        let text = format!("{value:.3}");
        text.trim_end_matches('0').to_string()
    }
}

/// A colour literal as the file wrote its form: `0xRRGGBB`, or with alpha
/// when the file wrote eight digits.
#[must_use]
pub fn color_text(rgb: i64, like: Option<&str>) -> String {
    let alpha = like.is_some_and(|w| w.trim_start_matches("0x").len() == 8);
    if alpha {
        format!("0x{rgb:08X}")
    } else {
        format!("0x{:06X}", rgb & 0x00FF_FFFF)
    }
}

/// The change that writes `value` (as byld) for `prop` of `element`.
#[must_use]
pub fn set(element: &Element, prop: &Prop, value: String) -> Change {
    if prop.content {
        Change::SetContent {
            element: element.node.clone(),
            index: 0,
            value,
        }
    } else {
        Change::SetAttr {
            element: element.node.clone(),
            name: prop.name.clone(),
            value,
            index: None,
        }
    }
}

/// The theme's tokens a control of `kind` offers.
#[must_use]
pub fn tokens(theme: &Theme, kind: &Kind, name: &str) -> Vec<String> {
    match kind {
        Kind::Color => theme.color_tokens().map(str::to_string).collect(),
        Kind::Typo => theme.typo_tokens().map(str::to_string).collect(),
        Kind::Length if name == "radius" => theme.shape_tokens().map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use byard_compiler::parser::parse;

    use super::*;

    const CARD: &str = "View Card(content) {
    inject Theme as t
    Column #[bg: t.surfaceContainer, radius: 14, p: (vertical: 24, horizontal: 28), gap: 10] {
        Text(\"Hi {1}\") #[color: tone == 0 ? t.onSurface : tone, typo: t.headline]
        Text(\"plain\") #[color: 0x1E8E3E, align: center, wrap: false]
        Tag(label: \"new\", level: 2, on: true)
    }
}

View Tag(label: Str, level: Int = 1, on: Bool, tone: Tone = .calm) {
    Text(label)
}

enum Tone { calm, loud }
";

    fn element(doc: &Document, path: &[usize]) -> Element {
        let mut node =
            byard_compiler::edit::NodePath::view(byard_compiler::symbol::Symbol::intern("Card"));
        for at in path {
            node = node.child(*at);
        }
        let span = doc.node(&node).unwrap().span;
        let views = parse(CARD).views;
        describe(doc, span, &views, &[]).unwrap()
    }

    fn prop<'e>(element: &'e Element, name: &str) -> &'e Prop {
        element.props.iter().find(|p| p.name == name).unwrap()
    }

    #[test]
    fn literals_tokens_and_tuples_are_editable_and_expressions_locked() {
        let doc = Document::new(CARD.to_string()).unwrap();
        let column = element(&doc, &[1]);
        assert_eq!(column.name, "Column");
        assert_eq!(column.theme.as_deref(), Some("t"));
        assert_eq!(prop(&column, "radius").value, Value::Number(14.0));
        assert_eq!(prop(&column, "radius").group, Group::Look);
        assert_eq!(
            prop(&column, "bg").value,
            Value::Token("surfaceContainer".to_string())
        );
        assert_eq!(
            prop(&column, "p").value,
            Value::Tuple(vec![
                ("vertical".to_string(), 24.0),
                ("horizontal".to_string(), 28.0)
            ])
        );
        assert_eq!(prop(&column, "gap").group, Group::Layout);
        // The catalogue's other attributes are there, unset.
        assert_eq!(prop(&column, "m").value, Value::Unset);

        let first = element(&doc, &[1, 0]);
        let color = prop(&first, "color");
        assert_eq!(color.value, Value::Locked);
        assert_eq!(
            color.written.as_ref().unwrap().0,
            "tone == 0 ? t.onSurface : tone"
        );
        assert_eq!(prop(&first, "text").value, Value::Locked);
        assert_eq!(
            prop(&first, "typo").value,
            Value::Token("headline".to_string())
        );

        let second = element(&doc, &[1, 1]);
        assert_eq!(
            prop(&second, "text").value,
            Value::Text("plain".to_string())
        );
        assert!(prop(&second, "text").content);
        assert_eq!(prop(&second, "color").value, Value::Color(0x1E_8E3E));
        assert_eq!(
            prop(&second, "align").value,
            Value::Case("center".to_string())
        );
        assert_eq!(prop(&second, "wrap").value, Value::Bool(false));
    }

    #[test]
    fn a_view_call_lists_its_parameters() {
        let doc = Document::new(CARD.to_string()).unwrap();
        let tag = element(&doc, &[1, 2]);
        assert!(!tag.intrinsic);
        let names: Vec<&str> = tag.props.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["label", "level", "on", "tone"]);
        assert_eq!(prop(&tag, "label").value, Value::Text("new".to_string()));
        assert_eq!(prop(&tag, "level").value, Value::Number(2.0));
        assert_eq!(prop(&tag, "on").value, Value::Bool(true));
        assert_eq!(prop(&tag, "tone").value, Value::Unset);
        assert_eq!(
            prop(&tag, "tone").kind,
            Kind::Choice(vec!["calm".to_string(), "loud".to_string()])
        );
    }

    #[test]
    fn values_are_written_as_the_file_writes_them() {
        assert_eq!(quote("a \"b\" {c}\\"), "\"a \\\"b\\\" \\{c\\}\\\\\"");
        assert_eq!(number_text(18.0), "18");
        assert_eq!(number_text(0.5), "0.5");
        assert_eq!(color_text(0x1E_8E3E, Some("0x1E8E3E")), "0x1E8E3E");
        assert_eq!(color_text(0x661E_8E3E, Some("0x661E8E3E")), "0x661E8E3E");
    }
}
