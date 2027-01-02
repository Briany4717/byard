//! Completion capability for context-aware suggestions in Byld DSL.

use byard_compiler::Symbol;
use byard_compiler::interp::intrinsics::{INTRINSIC_NAMES, lookup_in};
use byard_compiler::resolve::ViewDeclaration;
use lsp_types::{CompletionItem, CompletionItemKind, CompletionResponse, Position};

use crate::semantic::symbols::{PackageIndex, qualified_target, resolve_package_view};
use crate::state::document::Document;
use crate::syntax::ast_utils::{collect_locals_in_members, span_contains};

const STYLE_PROPS: &[(&str, &str)] = &[
    ("width", "Int (logical pixels)"),
    ("height", "Int (logical pixels)"),
    ("min_width", "Int (floor on the width)"),
    ("max_width", "Int (ceiling on the width)"),
    ("min_height", "Int (floor on the height)"),
    ("max_height", "Int (ceiling on the height)"),
    ("gap", "Int (logical pixels spacing)"),
    ("p", "Len (padding on all sides)"),
    ("m", "Len (margin on all sides)"),
    ("px", "Len (horizontal padding)"),
    ("py", "Len (vertical padding)"),
    ("pt", "Len (top padding)"),
    ("pr", "Len (right padding)"),
    ("pb", "Len (bottom padding)"),
    ("pl", "Len (left padding)"),
    ("mx", "Len (horizontal margin)"),
    ("my", "Len (vertical margin)"),
    ("mt", "Len (top margin)"),
    ("mr", "Len (right margin)"),
    ("mb", "Len (bottom margin)"),
    ("ml", "Len (left margin)"),
    ("align", "Enum: start | center | end | stretch | justify"),
    (
        "justify",
        "Enum: start | center | end | between | around | evenly",
    ),
    ("grow", "Int (flex grow factor)"),
    ("basis", "Int (flex basis size)"),
    ("shrink", "Int (flex shrink factor, 0 keeps the size)"),
    (
        "align_self",
        "Enum: start | center | end | stretch (this child's cross-axis alignment)",
    ),
    ("bg", "Color (background color hex)"),
    ("radius", "Len (border radius)"),
    ("opacity", "Float (0.0 to 1.0)"),
    ("border", "Color (border color)"),
    ("outline", "Color (a ring outside the shape, RFC-0059)"),
    ("outline_width", "Int (outline thickness, default 2)"),
    (
        "outline_offset",
        "Int (gap between the edge and the outline)",
    ),
    (
        "overlay",
        "Color or gradient (drawn over bg, under the children, RFC-0059)",
    ),
    ("shadow", "Str (shadow specification)"),
    ("ripple", "Color (ripple ink color, RFC-0023)"),
    ("ripple_active", "Bool (triggers the ripple, RFC-0023)"),
    (
        "ripple_radius",
        "Float (max ripple radius override, RFC-0023)",
    ),
    (
        "ripple_duration",
        "Int (ripple fade-out ms, default 300, RFC-0023)",
    ),
    (
        "light",
        "Color (light the edge holds, with its glow, RFC-0085)",
    ),
    (
        "light_halo",
        "Color (the wide glow's colour, default the light's, RFC-0085)",
    ),
    (
        "light_look",
        "lit | clear (all the edge, or glass lit at two corners, RFC-0085)",
    ),
    (
        "light_rest",
        "Float (how much of a clear edge shines, 0..1, RFC-0085)",
    ),
    (
        "light_at",
        "(x, y) (where the light gathers, in parts of the element, RFC-0085)",
    ),
    (
        "light_reach",
        "(x, y) (how far it reaches from there in px, RFC-0085)",
    ),
    (
        "hand_light",
        "Bool (the edge answers the pointer, focus and a press, RFC-0085)",
    ),
    (
        "aurora",
        "Bool (a field of light falls from the top while something works, RFC-0085)",
    ),
    (
        "aurora_light",
        "Int (which of the five lights the aurora starts at, 1..5, RFC-0085)",
    ),
    (
        "blur",
        "Float (backdrop blur radius in px, max 40, RFC-0023)",
    ),
    (
        "refract",
        "Float (how far the edge bends what is behind, in px)",
    ),
    (
        "backdrop_tint",
        "Color (tint over the blurred backdrop, RFC-0023)",
    ),
    (
        "blur_saturation",
        "Float (vibrancy boost, default 1.8, RFC-0023)",
    ),
    ("blur_quality", "Enum: auto | high | low (RFC-0023)"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum AttributeContext {
    StyleRule,
    Element(String),
}

/// Handles autocompletion request at a position.
#[must_use]
pub fn handle_completion(
    doc: &Document,
    pos: Position,
    declarations: &[ViewDeclaration],
) -> Option<CompletionResponse> {
    let offset = doc.line_index.position_to_offset(&doc.content, pos)?;
    if let Some(items) = super::controllers::complete(doc.view(), offset) {
        return Some(items);
    }
    let doc_path = doc.file_path();
    let index = PackageIndex::build(doc_path.as_deref());

    // `use <TAB>` -> manifest declared dependencies
    if in_use_decl(&doc.content, offset) {
        let items = index
            .declared
            .iter()
            .map(|name| CompletionItem {
                label: name.clone(),
                kind: Some(CompletionItemKind::MODULE),
                detail: Some("Package (byard.toml [dependencies])".to_string()),
                ..Default::default()
            })
            .collect();
        return Some(CompletionResponse::Array(items));
    }

    // `answer <TAB>`, `answer Http.<TAB>` and `preview "name" #[<TAB>`
    // (RFC-0077 §7).
    if let Some(items) = preview_completion(doc, offset) {
        return Some(CompletionResponse::Array(items));
    }

    // `Variant.<TAB>`, `m.Variant.<TAB>` and `m.<TAB>` (RFC-0055): the cases
    // of an enum, or what a package makes public.
    if let Some(items) = dotted_completion(doc, &index, offset) {
        return Some(CompletionResponse::Array(items));
    }

    if let Some(attr_context) = find_active_attribute_context(doc, offset) {
        let mut items = Vec::new();
        match attr_context {
            AttributeContext::StyleRule => {
                for &(prop, desc) in STYLE_PROPS {
                    items.push(CompletionItem {
                        label: prop.to_string(),
                        kind: Some(CompletionItemKind::PROPERTY),
                        detail: Some(desc.to_string()),
                        insert_text: Some(format!("{prop}: ")),
                        ..Default::default()
                    });
                }
            }
            AttributeContext::Element(el_name) => {
                if let Some(info) = lookup_in(declarations, &el_name) {
                    for (prop, ty) in info.properties() {
                        items.push(CompletionItem {
                            label: prop.to_string(),
                            kind: Some(CompletionItemKind::PROPERTY),
                            detail: Some(format!("Property ({ty:?})")),
                            insert_text: Some(format!("{prop}: ")),
                            ..Default::default()
                        });
                    }
                    for event in info.events() {
                        items.push(CompletionItem {
                            label: event.to_string(),
                            kind: Some(CompletionItemKind::EVENT),
                            detail: Some("Event Callback".to_string()),
                            insert_text: Some(format!("{event} => ")),
                            ..Default::default()
                        });
                    }
                } else {
                    let own = qualified_target(
                        &el_name,
                        &doc.parsed.imports,
                        index.own_package.as_deref(),
                    )
                    .filter(|(pkg, _)| pkg.is_none())
                    .map(|(_, rest)| rest);
                    let pkg_view = resolve_package_view(&el_name, &doc.parsed.imports, &index);
                    let local_name = own.unwrap_or(&el_name);
                    let local_view = doc
                        .parsed
                        .views
                        .iter()
                        .find(|v| v.name.as_str() == local_name);
                    if let Some(view) = pkg_view.or(local_view) {
                        for param in &view.params {
                            items.push(CompletionItem {
                                label: param.name.to_string(),
                                kind: Some(CompletionItemKind::PROPERTY),
                                detail: Some(
                                    if param.bind {
                                        "View Binding"
                                    } else {
                                        "View Parameter"
                                    }
                                    .to_string(),
                                ),
                                insert_text: Some(if param.bind {
                                    format!("bind {}: ", param.name)
                                } else {
                                    format!("{}: ", param.name)
                                }),
                                ..Default::default()
                            });
                        }
                    }
                }
            }
        }
        return Some(CompletionResponse::Array(items));
    }

    let mut items = Vec::new();

    let keywords = &[
        "use", "var", "let", "fn", "inject", "provide", "context", "for", "in", "when", "else",
        "style", "route", "tab", "enum", "private", "preview",
    ];
    for kw in keywords {
        items.push(CompletionItem {
            label: kw.to_string(),
            kind: Some(CompletionItemKind::KEYWORD),
            ..Default::default()
        });
    }
    // The clause only a preview's body takes.
    if doc
        .parsed
        .previews
        .iter()
        .any(|p| span_contains(p.body_span, offset))
    {
        items.push(CompletionItem {
            label: "answer".to_string(),
            kind: Some(CompletionItemKind::KEYWORD),
            detail: Some("What a controller call gives in this preview".to_string()),
            insert_text: Some("answer ".to_string()),
            ..Default::default()
        });
    }

    for intrinsic in INTRINSIC_NAMES
        .iter()
        .copied()
        .chain(declarations.iter().map(|d| d.name.as_str()))
    {
        items.push(CompletionItem {
            label: intrinsic.to_string(),
            kind: Some(CompletionItemKind::CLASS),
            detail: Some("Intrinsic Component".to_string()),
            ..Default::default()
        });
    }

    for view in &doc.parsed.views {
        // A package's view named like a built-in is reached by the package's
        // name; the bare name is the built-in.
        let label = match &index.own_package {
            Some(own) if lookup_in(declarations, view.name.as_str()).is_some() => {
                format!("{own}.{}", view.name)
            }
            _ => view.name.to_string(),
        };
        items.push(CompletionItem {
            label,
            kind: Some(CompletionItemKind::INTERFACE),
            detail: Some("User View".to_string()),
            ..Default::default()
        });
    }

    // The constants and enums this file declares (RFC-0055).
    for decl in &doc.parsed.consts {
        items.push(CompletionItem {
            label: decl.name.to_string(),
            kind: Some(CompletionItemKind::CONSTANT),
            detail: Some(const_detail(doc, &decl.name)),
            ..Default::default()
        });
    }
    for decl in &doc.parsed.enums {
        items.push(enum_item(&decl.name, decl, None));
    }

    for import in &doc.parsed.imports {
        let pkg = import.package.as_str();
        let Some(exports) = index.exports.get(pkg) else {
            continue;
        };
        if let Some(symbols) = &import.symbols {
            for (sym, _) in symbols {
                if let Some(view) = index.view(pkg, sym.as_str()) {
                    items.push(CompletionItem {
                        label: view.name.to_string(),
                        kind: Some(CompletionItemKind::INTERFACE),
                        detail: Some(format!("View · package `{pkg}`")),
                        ..Default::default()
                    });
                }
            }
        } else {
            let alias = import.alias.as_ref().map_or(pkg, Symbol::as_str);
            for decl in index.consts.get(pkg).into_iter().flatten() {
                items.push(CompletionItem {
                    label: format!("{alias}.{}", decl.name.as_str()),
                    kind: Some(CompletionItemKind::CONSTANT),
                    detail: Some(format!("Constant · package `{pkg}`")),
                    ..Default::default()
                });
            }
            for decl in index.enums.get(pkg).into_iter().flatten() {
                items.push(enum_item(&decl.name, decl, Some((alias, pkg))));
            }
            // A private view is not the consumer's to be offered.
            for view in exports.iter().filter(|v| !v.private) {
                items.push(CompletionItem {
                    label: format!("{alias}.{}", view.name.as_str()),
                    kind: Some(CompletionItemKind::INTERFACE),
                    detail: Some(format!("View · package `{pkg}`")),
                    ..Default::default()
                });
            }
        }
    }

    if let Some(active_view) = doc
        .parsed
        .views
        .iter()
        .find(|v| span_contains(v.span, offset))
    {
        let mut locals = Vec::new();
        for param in &active_view.params {
            locals.push((
                param.name.to_string(),
                CompletionItemKind::VARIABLE,
                if param.bind { "Binding" } else { "Parameter" }.to_string(),
            ));
        }
        collect_locals_in_members(&active_view.body, offset, &mut locals);

        for (name, kind, detail) in locals {
            items.push(CompletionItem {
                label: name,
                kind: Some(kind),
                detail: Some(detail),
                ..Default::default()
            });
        }
    }

    Some(CompletionResponse::Array(items))
}

/// The completions a preview takes, read from the text before the cursor so
/// that they are offered while the preview does not parse yet: the
/// controllers after `answer` (those this file's views inject, and the
/// capabilities), a capability's methods after `answer Http.`,
/// and the preview's options in `preview "name" #[`. `None` anywhere else.
fn preview_completion(doc: &Document, offset: usize) -> Option<Vec<CompletionItem>> {
    let before = doc.content.get(..offset)?;
    let line = before.rsplit('\n').next().unwrap_or(before);
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let typed = line.trim_end_matches(is_word);
    if let Some(head) = typed.strip_suffix('.') {
        let controller = &head[head.trim_end_matches(is_word).len()..];
        let rest = head[..head.len() - controller.len()].trim_end();
        if !controller.is_empty() && ends_with_word(rest, "answer") {
            // Described controllers were handled above. An unknown receiver
            // has no methods to suggest.
            let methods =
                byard_compiler::preview::capability_methods(controller).unwrap_or_default();
            return Some(
                methods
                    .into_iter()
                    .map(|method| CompletionItem {
                        label: method.to_string(),
                        kind: Some(CompletionItemKind::METHOD),
                        detail: Some(format!("Method of the capability `{controller}`")),
                        ..Default::default()
                    })
                    .collect(),
            );
        }
        return None;
    }
    if typed.ends_with(char::is_whitespace) && ends_with_word(typed.trim_end(), "answer") {
        let controllers =
            byard_compiler::preview::controllers(&doc.parsed.views, &doc.parsed.records);
        return Some(
            controllers
                .iter()
                .map(|name| CompletionItem {
                    label: name.to_string(),
                    kind: Some(CompletionItemKind::CLASS),
                    detail: Some(
                        if byard_compiler::preview::capability_methods(name.as_str()).is_some() {
                            "Capability"
                        } else {
                            "Controller"
                        }
                        .to_string(),
                    ),
                    insert_text: Some(format!("{name}.")),
                    ..Default::default()
                })
                .collect(),
        );
    }
    let attrs = unclosed_attr_start(&doc.content, offset)?;
    let head = doc.content.get(..attrs)?.trim_end().strip_suffix('"')?;
    let name_start = head.rfind('"')?;
    if !ends_with_word(head[..name_start].trim_end(), "preview") {
        return None;
    }
    Some(
        [
            (
                "size",
                "(width, height): logical pixels, 1280 x 720 when unsaid",
            ),
            ("scheme", "light | dark: the manifest's when unsaid"),
        ]
        .iter()
        .map(|&(name, detail)| CompletionItem {
            label: name.to_string(),
            kind: Some(CompletionItemKind::PROPERTY),
            detail: Some(format!("Preview option: {detail}")),
            insert_text: Some(format!("{name}: ")),
            ..Default::default()
        })
        .collect(),
    )
}

/// Whether `text` ends with the whole word `word`.
fn ends_with_word(text: &str, word: &str) -> bool {
    text.strip_suffix(word).is_some_and(|rest| {
        !rest
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The detail line of a constant: its type, as the checker found it.
fn const_detail(doc: &Document, name: &Symbol) -> String {
    doc.inference
        .consts
        .iter()
        .find(|(n, _)| n == name)
        .map_or_else(
            || "Constant".to_string(),
            |(_, ty)| format!("Constant: {}", crate::capabilities::hover::format_ty(ty)),
        )
}

/// An enum, as a completion item; `from` is the alias and package it is
/// reached through, for an enum of a dependency.
fn enum_item(
    name: &Symbol,
    decl: &byard_compiler::parser::ast::EnumDecl,
    from: Option<(&str, &str)>,
) -> CompletionItem {
    let cases: Vec<&str> = decl.cases.iter().map(|(c, _)| c.as_str()).collect();
    let (label, origin) = match from {
        Some((alias, pkg)) => (
            format!("{alias}.{}", name.as_str()),
            format!(" · package `{pkg}`"),
        ),
        None => (name.to_string(), String::new()),
    };
    CompletionItem {
        label,
        kind: Some(CompletionItemKind::ENUM),
        detail: Some(format!("Enum{origin}: {}", cases.join(" | "))),
        ..Default::default()
    }
}

/// The completions after a dot that follows a name this file or its imports
/// give a meaning to: an enum's cases, or a package's public names. `None`
/// when the dot follows anything else.
fn dotted_completion(
    doc: &Document,
    index: &PackageIndex,
    offset: usize,
) -> Option<Vec<CompletionItem>> {
    let before = doc.content.get(..offset)?;
    let word_start = before
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .map_or(0, |i| i + 1);
    let head = before[..word_start].strip_suffix('.')?;
    let path_start = head
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
        .map_or(0, |i| i + 1);
    let path: Vec<&str> = head[path_start..].split('.').collect();
    let cases = |decl: &byard_compiler::parser::ast::EnumDecl| -> Vec<CompletionItem> {
        decl.cases
            .iter()
            .map(|(case, _)| CompletionItem {
                label: case.to_string(),
                kind: Some(CompletionItemKind::ENUM_MEMBER),
                detail: Some(format!("Case of `{}`", decl.name.as_str())),
                ..Default::default()
            })
            .collect()
    };
    let package_of = |alias: &str| {
        doc.parsed
            .imports
            .iter()
            .find(|i| {
                i.symbols.is_none()
                    && i.alias.as_ref().map_or(i.package.as_str(), Symbol::as_str) == alias
            })
            .map(|i| i.package.as_str())
    };
    match path.as_slice() {
        [name] => {
            if let Some(decl) = doc.parsed.enums.iter().find(|e| e.name.as_str() == *name) {
                return Some(cases(decl));
            }
            let pkg = package_of(name)?;
            let mut items = Vec::new();
            for decl in index.consts.get(pkg).into_iter().flatten() {
                items.push(CompletionItem {
                    label: decl.name.to_string(),
                    kind: Some(CompletionItemKind::CONSTANT),
                    detail: Some(format!("Constant · package `{pkg}`")),
                    ..Default::default()
                });
            }
            for decl in index.enums.get(pkg).into_iter().flatten() {
                items.push(CompletionItem {
                    label: decl.name.to_string(),
                    kind: Some(CompletionItemKind::ENUM),
                    detail: Some(format!("Enum · package `{pkg}`")),
                    ..Default::default()
                });
            }
            for view in index
                .exports
                .get(pkg)
                .into_iter()
                .flatten()
                .filter(|v| !v.private)
            {
                items.push(CompletionItem {
                    label: view.name.to_string(),
                    kind: Some(CompletionItemKind::INTERFACE),
                    detail: Some(format!("View · package `{pkg}`")),
                    ..Default::default()
                });
            }
            Some(items)
        }
        [alias, name] => {
            let pkg = package_of(alias)?;
            let decl = index
                .enums
                .get(pkg)?
                .iter()
                .find(|e| e.name.as_str() == *name)?;
            Some(cases(decl))
        }
        _ => None,
    }
}

fn in_use_decl(content: &str, offset: usize) -> bool {
    let line_start = content[..offset.min(content.len())]
        .rfind('\n')
        .map_or(0, |i| i + 1);
    let line = &content[line_start..offset.min(content.len())];
    let trimmed = line.trim_start();
    trimmed == "use" || (trimmed.starts_with("use ") && !trimmed.contains('.'))
}

/// Where the `#[` the cursor at `offset` is inside of starts, if it is inside
/// one that is not closed before it.
fn unclosed_attr_start(content: &str, offset: usize) -> Option<usize> {
    let mut bracket_depth = 0;
    let mut i = offset;
    let bytes = content.as_bytes();
    while i > 0 {
        i -= 1;
        if i >= bytes.len() {
            continue;
        }
        let c = bytes[i];
        if c == b']' {
            bracket_depth += 1;
        } else if c == b'[' && i > 0 && bytes[i - 1] == b'#' {
            if bracket_depth == 0 {
                return Some(i - 1);
            }
            bracket_depth -= 1;
        }
    }
    None
}

fn find_active_attribute_context(doc: &Document, offset: usize) -> Option<AttributeContext> {
    let content = &doc.content;
    let start_offset = unclosed_attr_start(content, offset)?;

    if is_style_rule_before_attr(content, start_offset) {
        return Some(AttributeContext::StyleRule);
    }

    if let Some(el_name) = find_element_name_before_attr(content, start_offset) {
        return Some(AttributeContext::Element(el_name));
    }

    for view in &doc.parsed.views {
        if !span_contains(view.span, start_offset) {
            continue;
        }
        if let Some(name) =
            crate::syntax::ast_utils::find_element_at_offset(&view.body, start_offset)
        {
            return Some(AttributeContext::Element(name));
        }
    }
    None
}

fn is_style_rule_before_attr(content: &str, attr_start: usize) -> bool {
    let bytes = content.as_bytes();
    let mut i = attr_start;
    while i > 0 && bytes[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    if i == 0 {
        return false;
    }
    while i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') {
        i -= 1;
    }
    if i > 0 && bytes[i - 1] == b'.' {
        let qualified = i >= 2 && (bytes[i - 2].is_ascii_alphanumeric() || bytes[i - 2] == b'_');
        return !qualified;
    }
    false
}

fn find_element_name_before_attr(content: &str, attr_start: usize) -> Option<String> {
    let bytes = content.as_bytes();
    let mut i = attr_start;
    while i > 0 && bytes[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    if i == 0 {
        return None;
    }
    if bytes[i - 1] == b')' {
        i -= 1;
        let mut paren_depth = 1;
        while i > 0 && paren_depth > 0 {
            i -= 1;
            if i >= bytes.len() {
                break;
            }
            if bytes[i] == b')' {
                paren_depth += 1;
            } else if bytes[i] == b'(' {
                paren_depth -= 1;
            }
        }
        while i > 0 && bytes[i - 1].is_ascii_whitespace() {
            i -= 1;
        }
    }
    if i == 0 {
        return None;
    }
    let name_end = i;
    while i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') {
        i -= 1;
    }
    if i > 1 && bytes[i - 1] == b'.' {
        let mut j = i - 1;
        while j > 0 && (bytes[j - 1].is_ascii_alphanumeric() || bytes[j - 1] == b'_') {
            j -= 1;
        }
        if j < i - 1 {
            i = j;
        }
    }
    if i < name_end {
        let name = &content[i..name_end];
        if name.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return Some(name.to_string());
        }
    }
    None
}
