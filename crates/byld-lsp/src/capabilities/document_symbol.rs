//! Document Symbol capability for hierarchical outline navigation.

use byard_compiler::parser::ast::{ElementNode, Member};
use lsp_types::{DocumentSymbol, DocumentSymbolResponse, SymbolKind};

use crate::state::document::Document;

/// Handles a document symbol request, building a hierarchical outline of the document.
#[must_use]
pub fn handle_document_symbol(doc: &Document) -> Option<DocumentSymbolResponse> {
    let mut symbols = Vec::new();

    // Types and functions written at the top of the file stand beside the
    // views: they are as much a part of what the file declares.
    for record in &doc.parsed.records {
        let range = doc.line_index.span_to_range(&doc.content, record.span);
        // A field has no span of its own, so it is anchored at its type.
        let fields: Vec<DocumentSymbol> = record
            .fields
            .iter()
            .map(|field| {
                #[allow(deprecated)]
                DocumentSymbol {
                    name: field.name.to_string(),
                    detail: Some(if field.optional {
                        "Field (optional)".to_string()
                    } else {
                        "Field".to_string()
                    }),
                    kind: SymbolKind::FIELD,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                }
            })
            .collect();
        #[allow(deprecated)]
        symbols.push(DocumentSymbol {
            name: record.name.to_string(),
            detail: Some("Record type".to_string()),
            kind: SymbolKind::STRUCT,
            tags: None,
            deprecated: None,
            range,
            selection_range: range,
            children: if fields.is_empty() {
                None
            } else {
                Some(fields)
            },
        });
    }
    for decl in &doc.parsed.enums {
        let range = doc.line_index.span_to_range(&doc.content, decl.span);
        let cases: Vec<DocumentSymbol> = decl
            .cases
            .iter()
            .map(|(case, span)| {
                let range = doc.line_index.span_to_range(&doc.content, *span);
                #[allow(deprecated)]
                DocumentSymbol {
                    name: case.to_string(),
                    detail: Some("Case".to_string()),
                    kind: SymbolKind::ENUM_MEMBER,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                }
            })
            .collect();
        #[allow(deprecated)]
        symbols.push(DocumentSymbol {
            name: decl.name.to_string(),
            detail: Some("Enum".to_string()),
            kind: SymbolKind::ENUM,
            tags: None,
            deprecated: None,
            range,
            selection_range: range,
            children: if cases.is_empty() { None } else { Some(cases) },
        });
    }
    for decl in &doc.parsed.consts {
        let range = doc.line_index.span_to_range(&doc.content, decl.span);
        #[allow(deprecated)]
        symbols.push(DocumentSymbol {
            name: decl.name.to_string(),
            detail: Some("Constant".to_string()),
            kind: SymbolKind::CONSTANT,
            tags: None,
            deprecated: None,
            range,
            selection_range: range,
            children: None,
        });
    }
    for decl in &doc.parsed.fns {
        let range = doc.line_index.span_to_range(&doc.content, decl.span);
        #[allow(deprecated)]
        symbols.push(DocumentSymbol {
            name: decl.name.to_string(),
            detail: Some("Function".to_string()),
            kind: SymbolKind::FUNCTION,
            tags: None,
            deprecated: None,
            range,
            selection_range: range,
            children: None,
        });
    }

    for view in &doc.parsed.views {
        let view_range = doc.line_index.span_to_range(&doc.content, view.span);
        let mut view_children = Vec::new();

        // Parameter symbols
        for param in &view.params {
            let param_range = doc.line_index.span_to_range(&doc.content, param.span);
            #[allow(deprecated)]
            view_children.push(DocumentSymbol {
                name: param.name.to_string(),
                detail: Some("Parameter".to_string()),
                kind: SymbolKind::VARIABLE,
                tags: None,
                deprecated: None,
                range: param_range,
                selection_range: param_range,
                children: None,
            });
        }

        // Body member symbols
        collect_member_symbols(doc, &view.body, &mut view_children);

        #[allow(deprecated)]
        symbols.push(DocumentSymbol {
            name: view.name.to_string(),
            detail: Some("View Component".to_string()),
            kind: SymbolKind::INTERFACE,
            tags: None,
            deprecated: None,
            range: view_range,
            selection_range: view_range,
            children: if view_children.is_empty() {
                None
            } else {
                Some(view_children)
            },
        });
    }

    // A preview is listed by the address it is drawn by, `View/name`, with
    // its `answer` clauses under it.
    for preview in &doc.parsed.previews {
        let range = doc.line_index.span_to_range(&doc.content, preview.span);
        let selection_range = doc
            .line_index
            .span_to_range(&doc.content, preview.name_span);
        let answers: Vec<DocumentSymbol> = preview
            .answers
            .iter()
            .map(|answer| {
                let range = doc.line_index.span_to_range(&doc.content, answer.span);
                #[allow(deprecated)]
                DocumentSymbol {
                    name: format!("answer {}.{}", answer.controller, answer.method),
                    detail: Some("Answer".to_string()),
                    kind: SymbolKind::METHOD,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: doc
                        .line_index
                        .span_to_range(&doc.content, answer.target_span),
                    children: None,
                }
            })
            .collect();
        #[allow(deprecated)]
        symbols.push(DocumentSymbol {
            name: format!("{}/{}", preview.call.name, preview.name),
            detail: Some("Preview".to_string()),
            kind: SymbolKind::OBJECT,
            tags: None,
            deprecated: None,
            range,
            selection_range,
            children: if answers.is_empty() {
                None
            } else {
                Some(answers)
            },
        });
    }

    Some(DocumentSymbolResponse::Nested(symbols))
}

fn collect_member_symbols(doc: &Document, members: &[Member], out: &mut Vec<DocumentSymbol>) {
    for member in members {
        match member {
            Member::Var { name, span, .. } => {
                let range = doc.line_index.span_to_range(&doc.content, *span);
                #[allow(deprecated)]
                out.push(DocumentSymbol {
                    name: name.to_string(),
                    detail: Some("State (var)".to_string()),
                    kind: SymbolKind::VARIABLE,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            Member::Let { name, span, .. } => {
                let range = doc.line_index.span_to_range(&doc.content, *span);
                #[allow(deprecated)]
                out.push(DocumentSymbol {
                    name: name.to_string(),
                    detail: Some("Memo (let)".to_string()),
                    kind: SymbolKind::CONSTANT,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            Member::Fn { name, span, .. } => {
                let range = doc.line_index.span_to_range(&doc.content, *span);
                #[allow(deprecated)]
                out.push(DocumentSymbol {
                    name: name.to_string(),
                    detail: Some("Helper Function".to_string()),
                    kind: SymbolKind::FUNCTION,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            Member::Inject { name, span, ty } => {
                let range = doc.line_index.span_to_range(&doc.content, *span);
                #[allow(deprecated)]
                out.push(DocumentSymbol {
                    name: name.to_string(),
                    detail: Some(format!("Inject: {ty:?}")),
                    kind: SymbolKind::PROPERTY,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            Member::Element(el) => {
                collect_element_symbol(doc, el, out);
            }
            Member::Shortcut { chord, span, .. } => {
                let range = doc.line_index.span_to_range(&doc.content, *span);
                #[allow(deprecated)]
                out.push(DocumentSymbol {
                    name: format!("shortcut \"{chord}\""),
                    detail: Some("Shortcut".to_string()),
                    kind: SymbolKind::KEY,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            Member::Style { rules, span } => {
                let range = doc.line_index.span_to_range(&doc.content, *span);
                let mut style_children = Vec::new();
                for rule in rules {
                    let rule_range = doc.line_index.span_to_range(&doc.content, rule.span);
                    #[allow(deprecated)]
                    style_children.push(DocumentSymbol {
                        name: format!(".{}", rule.class.as_str()),
                        detail: Some("Style Rule".to_string()),
                        kind: SymbolKind::PROPERTY,
                        tags: None,
                        deprecated: None,
                        range: rule_range,
                        selection_range: rule_range,
                        children: None,
                    });
                }
                #[allow(deprecated)]
                out.push(DocumentSymbol {
                    name: "style".to_string(),
                    detail: Some("Style Block".to_string()),
                    kind: SymbolKind::NAMESPACE,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: if style_children.is_empty() {
                        None
                    } else {
                        Some(style_children)
                    },
                });
            }
            Member::For {
                var, span, body, ..
            } => {
                let range = doc.line_index.span_to_range(&doc.content, *span);
                let mut children = Vec::new();
                collect_member_symbols(doc, body, &mut children);
                #[allow(deprecated)]
                out.push(DocumentSymbol {
                    name: format!("for {var}"),
                    detail: Some("Loop".to_string()),
                    kind: SymbolKind::ARRAY,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: if children.is_empty() {
                        None
                    } else {
                        Some(children)
                    },
                });
            }
            Member::Route {
                pattern,
                span,
                body,
                ..
            } => {
                let range = doc.line_index.span_to_range(&doc.content, *span);
                let mut children = Vec::new();
                collect_member_symbols(doc, body, &mut children);
                #[allow(deprecated)]
                out.push(DocumentSymbol {
                    name: format!("route \"{pattern}\""),
                    detail: Some("Route Case".to_string()),
                    kind: SymbolKind::MODULE,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: if children.is_empty() {
                        None
                    } else {
                        Some(children)
                    },
                });
            }
            Member::Match { arms, span, .. } => {
                let range = doc.line_index.span_to_range(&doc.content, *span);
                let mut children = Vec::new();
                for arm in arms {
                    collect_member_symbols(doc, &arm.body, &mut children);
                }
                #[allow(deprecated)]
                out.push(DocumentSymbol {
                    name: "match".to_string(),
                    detail: Some("One arm of several".to_string()),
                    kind: SymbolKind::BOOLEAN,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: if children.is_empty() {
                        None
                    } else {
                        Some(children)
                    },
                });
            }
            Member::When {
                then, els, span, ..
            } => {
                let range = doc.line_index.span_to_range(&doc.content, *span);
                let mut children = Vec::new();
                collect_member_symbols(doc, then, &mut children);
                if let Some(els_members) = els {
                    collect_member_symbols(doc, els_members, &mut children);
                }
                #[allow(deprecated)]
                out.push(DocumentSymbol {
                    name: "when".to_string(),
                    detail: Some("Condition".to_string()),
                    kind: SymbolKind::BOOLEAN,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: if children.is_empty() {
                        None
                    } else {
                        Some(children)
                    },
                });
            }
            Member::Lifecycle { kind, span, .. } => {
                let range = doc.line_index.span_to_range(&doc.content, *span);
                #[allow(deprecated)]
                out.push(DocumentSymbol {
                    name: format!("on {}", kind.as_str()),
                    detail: Some("Lifecycle effect".to_string()),
                    kind: SymbolKind::EVENT,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            Member::Timer {
                every, dur, span, ..
            } => {
                let dur_text = match dur {
                    byard_compiler::parser::ast::Expr::IntLit(ms, _) => format!("{ms}ms"),
                    _ => "…".to_string(),
                };
                let range = doc.line_index.span_to_range(&doc.content, *span);
                #[allow(deprecated)]
                out.push(DocumentSymbol {
                    name: format!("{} {dur_text}", if *every { "every" } else { "after" }),
                    detail: Some("Timer effect".to_string()),
                    kind: SymbolKind::EVENT,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            Member::Change { span, .. } => {
                let range = doc.line_index.span_to_range(&doc.content, *span);
                #[allow(deprecated)]
                out.push(DocumentSymbol {
                    name: "on change".to_string(),
                    detail: Some("Change effect".to_string()),
                    kind: SymbolKind::EVENT,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            Member::MemoryPressure { span, .. } => {
                let range = doc.line_index.span_to_range(&doc.content, *span);
                #[allow(deprecated)]
                out.push(DocumentSymbol {
                    name: "on memory_pressure".to_string(),
                    detail: Some("Memory pressure effect".to_string()),
                    kind: SymbolKind::EVENT,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            Member::Measure { span, .. } => {
                let range = doc.line_index.span_to_range(&doc.content, *span);
                #[allow(deprecated)]
                out.push(DocumentSymbol {
                    name: "on measure".to_string(),
                    detail: Some("Self-measurement".to_string()),
                    kind: SymbolKind::EVENT,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            Member::Provide { .. } | Member::Expr(_) => {}
        }
    }
}

fn collect_element_symbol(doc: &Document, el: &ElementNode, out: &mut Vec<DocumentSymbol>) {
    let range = doc.line_index.span_to_range(&doc.content, el.span);
    let mut children = Vec::new();
    collect_member_symbols(doc, &el.children, &mut children);

    #[allow(deprecated)]
    out.push(DocumentSymbol {
        name: el.name.to_string(),
        detail: Some("Element".to_string()),
        kind: SymbolKind::CLASS,
        tags: None,
        deprecated: None,
        range,
        selection_range: range,
        children: if children.is_empty() {
            None
        } else {
            Some(children)
        },
    });
}
