//! Hover capability for inspecting components, attributes, and typed variables.

use byard_compiler::Symbol;
use byard_compiler::infer::{Inference, Ty};
use byard_compiler::interp::intrinsics;
use byard_compiler::resolve::ViewDeclaration;
use lsp_types::{Hover, HoverContents, MarkupContent, MarkupKind, Position};

use crate::semantic::symbols::{PackageIndex, qualified_target};
use crate::state::document::Document;
use crate::syntax::ast_utils::{HoverTarget, find_hover_target, span_contains};

/// Handles a hover request at a specific document position.
#[must_use]
pub fn handle_hover(
    doc: &Document,
    pos: Position,
    declarations: &[ViewDeclaration],
) -> Option<Hover> {
    let offset = doc.line_index.position_to_offset(&doc.content, pos)?;
    if let Some(value) = super::controllers::hover(doc.view(), offset) {
        return Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value,
            }),
            range: None,
        });
    }
    if let Some(docs) = preview_hover_docs(doc, offset) {
        return Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: docs,
            }),
            range: None,
        });
    }
    let target =
        preview_call_target(doc, offset).or_else(|| find_hover_target(&doc.parsed.views, offset));
    // A constant, an enum or one of its cases (RFC-0055), unless the cursor is
    // on an element or an attribute name, which can be spelled the same
    // (`gap: gap`).
    if !matches!(
        target,
        Some(HoverTarget::Intrinsic { .. } | HoverTarget::Attribute { .. })
    ) {
        if let Some(docs) = declaration_hover_docs(doc, offset) {
            return Some(Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: docs,
                }),
                range: None,
            });
        }
    }
    let target = target?;

    let docs = match target {
        HoverTarget::Intrinsic { name } if name.contains('.') => qualified_hover_docs(doc, &name)?,
        // An element of the engine, or a view of this file, with what its
        // `///` comment says.
        HoverTarget::Intrinsic { name } => {
            intrinsic_hover_docs(declarations, &name).or_else(|| {
                doc.parsed
                    .views
                    .iter()
                    .find(|v| v.name.as_str() == name)
                    .map(|v| byard_compiler::doc::view(&doc.content, v))
            })?
        }
        HoverTarget::Attribute {
            element_name,
            attr_name,
        } => attribute_hover_docs(declarations, &element_name, &attr_name)?,
        HoverTarget::VarIdent { name, .. } => binding_hover_docs(doc, offset, &name)
            .unwrap_or_else(|| var_hover_docs(&name, &doc.inference)),
    };

    Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: docs,
        }),
        range: None,
    })
}

/// What a hover on a preview's name or on one of its `answer` clauses says
/// (RFC-0077 §7): the preview's address and its options, or what the clause
/// answers and what the call would do unanswered.
fn preview_hover_docs(doc: &Document, offset: usize) -> Option<String> {
    let preview = doc
        .parsed
        .previews
        .iter()
        .find(|p| span_contains(p.span, offset))?;
    if span_contains(preview.name_span, offset) {
        let head = doc
            .content
            .get(preview.span.start as usize..preview.body_span.start as usize)?
            .trim_end();
        let address = format!("{}/{}", preview.call.name, preview.name);
        return Some(format!(
            "```byld\n{head}\n```\n\nThe preview `{address}`: the view `{}` with sample \
             values, drawn by `byard shot --preview \"{address}\"`. A preview is never part \
             of a shipped app.",
            preview.call.name
        ));
    }
    let answer = preview
        .answers
        .iter()
        .find(|a| span_contains(a.target_span, offset))?;
    let target = format!("{}.{}", answer.controller, answer.method);
    let unanswered = match answer.controller.as_str() {
        "Store" => "Unanswered, it reads and writes an empty store kept in memory.",
        "Json" => "Unanswered, it runs as it does in the app.",
        _ => "Unanswered, it does not run: it stays pending and is listed as not run.",
    };
    let methods = byard_compiler::preview::capability_methods(answer.controller.as_str())
        .map(|methods| format!(" The capability's methods: `{}`.", methods.join("`, `")))
        .unwrap_or_default();
    Some(format!(
        "```byld\nanswer {target}\n```\n\nWhat a call of `{target}` gives while this \
         preview runs; the first clause that matches the call's arguments answers it. \
         {unanswered}{methods}"
    ))
}

/// The view a preview draws, when the cursor is on the name of its call.
fn preview_call_target(doc: &Document, offset: usize) -> Option<HoverTarget> {
    let preview = doc
        .parsed
        .previews
        .iter()
        .find(|p| span_contains(p.call.spans.name, offset))?;
    Some(HoverTarget::Intrinsic {
        name: preview.call.name.to_string(),
    })
}

/// What a hover on a constant, an enum or an enum case says: the constant's
/// type, the enum's cases, the case's enum. The word under the cursor is read
/// from the text, because a name can be written in a place no AST node marks.
fn declaration_hover_docs(doc: &Document, offset: usize) -> Option<String> {
    let text = &doc.content;
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let start = text
        .get(..offset)?
        .rfind(|c: char| !is_word(c))
        .map_or(0, |i| i + 1);
    let end = text[offset..]
        .find(|c: char| !is_word(c))
        .map_or(text.len(), |i| offset + i);
    let word = text.get(start..end).filter(|w| !w.is_empty())?;
    // The name before a dot, if the word follows one.
    let enum_before = text[..start].strip_suffix('.').and_then(|head| {
        let from = head.rfind(|c: char| !is_word(c)).map_or(0, |i| i + 1);
        doc.parsed
            .enums
            .iter()
            .find(|e| e.name.as_str() == &head[from..])
    });
    if let Some(decl) = enum_before {
        return decl.cases.iter().any(|(c, _)| c.as_str() == word).then(|| {
            format!(
                "```byld
{}.{word}
```

A case of the enum `{}`.",
                decl.name.as_str(),
                decl.name.as_str()
            )
        });
    }
    if let Some(decl) = doc.parsed.enums.iter().find(|e| e.name.as_str() == word) {
        let cases: Vec<&str> = decl.cases.iter().map(|(c, _)| c.as_str()).collect();
        return Some(with_comment(
            format!(
                "```byld
{}enum {word} {{ {} }}
```",
                if decl.private { "private " } else { "" },
                cases.join(", ")
            ),
            &doc.content,
            decl.span.start,
        ));
    }
    // A function, a `type`, a `context` or a `store` of this file, by its
    // name: its signature and its `///` comment.
    if let Some(decl) = doc.parsed.fns.iter().find(|f| f.name.as_str() == word) {
        return Some(byard_compiler::doc::function(&doc.content, decl));
    }
    if let Some(decl) = doc.parsed.records.iter().find(|r| r.name.as_str() == word) {
        return Some(byard_compiler::doc::record(&doc.content, decl));
    }
    let symbol = Symbol::intern(word);
    let decl = doc.parsed.consts.iter().find(|c| c.name == symbol)?;
    let ty = doc
        .inference
        .consts
        .iter()
        .find(|(n, _)| *n == symbol)
        .map_or_else(String::new, |(_, ty)| format!(": {}", format_ty(ty)));
    Some(with_comment(
        format!(
            "```byld
{}let {word}{ty}
```

A constant, evaluated once when the program loads.",
            if decl.private { "private " } else { "" }
        ),
        &doc.content,
        decl.span.start,
    ))
}

/// `hover` with the `///` comment of the declaration at `at` under it.
fn with_comment(hover: String, source: &str, at: u32) -> String {
    match byard_compiler::doc::comment_above(source, at as usize) {
        Some(comment) => format!("{hover}\n\n{comment}"),
        None => hover,
    }
}

/// A view reached by its package's name (`m.Button`, or `material.Button`
/// inside `material`): its signature and where it comes from.
fn qualified_hover_docs(doc: &Document, name: &str) -> Option<String> {
    let index = PackageIndex::build(doc.file_path().as_deref());
    let (pkg, rest) = qualified_target(name, &doc.parsed.imports, index.own_package.as_deref())?;
    let (view, origin) = match &pkg {
        Some(pkg) => (index.view(pkg, rest)?, format!("package `{pkg}`")),
        None => (
            doc.parsed.views.iter().find(|v| v.name.as_str() == rest)?,
            "this package".to_string(),
        ),
    };
    // A package's view lives in another file for an import: show its
    // parameter names, which is what a call site needs.
    let params: Vec<String> = view.params.iter().map(param_text).collect();
    Some(format!(
        "```byld\nView {rest}({})\n```\n\nA view of {origin}.",
        params.join(", ")
    ))
}

/// A parameter as a call site needs it: its name, and `bind` before it when it
/// is a binding (RFC-0051).
fn param_text(param: &byard_compiler::parser::ast::Param) -> String {
    if param.bind {
        format!("bind {}", param.name)
    } else {
        param.name.to_string()
    }
}

/// A binding of the view under the cursor, hovered by its declaration or any
/// use in the view: `bind on: Bool`, so that it is not mistaken for a copy.
fn binding_hover_docs(doc: &Document, offset: usize, name: &str) -> Option<String> {
    let view = doc
        .parsed
        .views
        .iter()
        .find(|v| crate::syntax::ast_utils::span_contains(v.span, offset))?;
    let param = view
        .params
        .iter()
        .find(|p| p.bind && p.name.as_str() == name)?;
    let ty = param.ty.as_ref().map(type_text).unwrap_or_default();
    Some(format!(
        "```byld\nbind {name}: {ty}\n```\n\nThe caller's `var`, read and written here as if \
         it were this view's own."
    ))
}

fn type_text(ty: &byard_compiler::parser::ast::Type) -> String {
    use byard_compiler::parser::ast::Type;
    match ty {
        Type::Named { name, args, .. } if args.is_empty() => name.to_string(),
        Type::Named { name, args, .. } => {
            let args: Vec<String> = args.iter().map(type_text).collect();
            format!("{name}<{}>", args.join(", "))
        }
        Type::Optional { inner, .. } => format!("{}?", type_text(inner)),
        Type::Function { params, ret, .. } => {
            let params: Vec<String> = params.iter().map(type_text).collect();
            let ret = ret
                .as_ref()
                .map(|r| format!(" -> {}", type_text(r)))
                .unwrap_or_default();
            format!("Fn({}){ret}", params.join(", "))
        }
    }
}

/// The catalogue entry of the intrinsic `name` (RFC-0005), as Markdown.
pub(crate) fn intrinsic_hover_docs(declarations: &[ViewDeclaration], name: &str) -> Option<String> {
    let info = intrinsics::lookup_in(declarations, name)?;
    let mut doc = format!("### Intrinsic `{name}`\n\n");
    if info.children {
        doc.push_str("- **Children**: Yes (expects `{ ... }`)\n");
    } else {
        doc.push_str("- **Children**: No\n");
    }
    if info.focusable {
        doc.push_str("- **Focusable**: Yes\n");
    }
    if info.interactive {
        doc.push_str("- **Interactive**: Yes\n");
    }
    doc.push_str("\n#### Accepted Properties:\n");
    let mut props: Vec<_> = info.properties().collect();
    props.sort_by_key(|(k, _)| *k);
    for (prop, ty) in props {
        doc.push_str(&format!("* `{prop}`: `{ty:?}`\n"));
    }
    doc.push_str("\n#### Accepted Events:\n");
    let mut events: Vec<_> = info.events().collect();
    events.sort_unstable();
    for event in events {
        doc.push_str(&format!("* `{event}`\n"));
    }
    Some(doc)
}

fn attribute_hover_docs(
    declarations: &[ViewDeclaration],
    element_name: &str,
    attr_name: &str,
) -> Option<String> {
    let info = intrinsics::lookup_in(declarations, element_name)?;
    let mut doc = format!("### Attribute `{attr_name}` on `{element_name}`\n\n");
    if let Some(prop_ty) = info.property_type(attr_name) {
        doc.push_str(&format!("Type: Property (`{prop_ty:?}`)\n"));
    } else if info.has_event(attr_name) {
        doc.push_str("Type: Event Callback (`=>`)\n");
    } else {
        return None;
    }
    Some(doc)
}

fn var_hover_docs(name: &str, inference: &Inference) -> String {
    let var_symbol = Symbol::intern(name);
    if let Some((_, ty)) = inference
        .bindings
        .iter()
        .find(|(sym, _)| *sym == var_symbol)
    {
        format!("```byld\nvar {name}: {}\n```", format_ty(ty))
    } else {
        format!("```byld\nvar {name}\n```")
    }
}

pub(crate) fn format_ty(ty: &Ty) -> String {
    match ty {
        Ty::Int => "Int".to_string(),
        Ty::Float => "Float".to_string(),
        Ty::Bool => "Bool".to_string(),
        Ty::Str => "Str".to_string(),
        Ty::List(inner) => format!("List<{}>", format_ty(inner)),
        Ty::Map(key, value) => format!("Map<{}, {}>", format_ty(key), format_ty(value)),
        Ty::Set(inner) => format!("Set<{}>", format_ty(inner)),
        Ty::Color => "Color".to_string(),
        Ty::Duration => "Duration".to_string(),
        Ty::Angle => "Angle".to_string(),
        Ty::Fn(params, ret) => {
            let params_str: Vec<String> = params.iter().map(format_ty).collect();
            let ret_str = match ret {
                Some(r) => format!(" -> {}", format_ty(r)),
                None => String::new(),
            };
            format!("Fn({}){}", params_str.join(", "), ret_str)
        }
        Ty::Optional(inner) => format!("{}?", format_ty(inner)),
        Ty::Named(sym) => sym.as_str().to_string(),
        Ty::Shape(fields) => {
            let fields: Vec<String> = fields
                .iter()
                .map(|(name, ty)| format!("{}: {}", name.as_str(), format_ty(ty)))
                .collect();
            format!("{{ {} }}", fields.join(", "))
        }
        Ty::Unknown => "Unknown".to_string(),
    }
}
