//! Semantic highlighting: what each name in a parsed file is (RFC-0076 §8).
//!
//! A walk of the syntax tree that says, for every name it can place, whether
//! it is a keyword, a view, an element, an attribute, a variable and so on.
//! The language server encodes these as LSP semantic tokens; Glowjar paints
//! its code view with them. One walk, so the two cannot disagree.

use crate::Symbol;
use crate::diagnostics::Span;
use crate::parser::ParsedFile;
use crate::parser::ast::{
    AnswerPattern, AnswerResult, Attr, AttrKind, ElementNode, Expr, Member, Param, PreviewDecl,
    StrPart, ViewDecl,
};

use super::{Highlight, Kind, Modifiers, len32};

/// The semantic highlights of `parsed`, the file whose text is `source`, in
/// source order. A name the walk cannot place gets none, and is left to the
/// lexical layer ([`lexical`](super::lexical)).
#[must_use]
pub fn semantic(parsed: &ParsedFile, source: &str) -> Vec<Highlight> {
    let mut out = Vec::new();
    // 1. Package imports
    for import in &parsed.imports {
        out.push(Highlight {
            span: Span::new(import.span.start, import.span.start + 3), // "use"
            kind: Kind::Keyword,
            modifiers: Modifiers::NONE,
        });
        out.push(Highlight {
            span: Span::new(
                import.span.start + 4,
                import.span.start + 4 + len32(import.package.as_str()),
            ),
            kind: Kind::Class,
            modifiers: Modifiers::NONE,
        });
    }

    // 2. Top-level functions
    for decl in &parsed.fns {
        collect_fn_tokens(&decl.name, &decl.params, &decl.body, decl.span, &mut out);
    }

    // Constants and enums (RFC-0055). A declaration's span starts at its
    // keyword, as a view's and a function's do.
    for decl in &parsed.consts {
        out.push(Highlight {
            span: Span::new(decl.span.start, decl.span.start + 3), // "let"
            kind: Kind::Keyword,
            modifiers: Modifiers::NONE,
        });
        out.push(Highlight {
            span: Span::new(
                decl.span.start + 4,
                decl.span.start + 4 + len32(decl.name.as_str()),
            ),
            kind: Kind::Variable,
            modifiers: Modifiers::DECLARATION_READONLY,
        });
    }
    for decl in &parsed.enums {
        out.push(Highlight {
            span: Span::new(decl.span.start, decl.span.start + 4), // "enum"
            kind: Kind::Keyword,
            modifiers: Modifiers::NONE,
        });
        out.push(Highlight {
            span: Span::new(
                decl.span.start + 5,
                decl.span.start + 5 + len32(decl.name.as_str()),
            ),
            kind: Kind::Type,
            modifiers: Modifiers::DECLARATION,
        });
        for (_, span) in &decl.cases {
            out.push(Highlight {
                span: *span,
                kind: Kind::Property,
                modifiers: Modifiers::READONLY,
            });
        }
    }

    // 3. Views and their members
    for view in &parsed.views {
        collect_view_tokens(view, source, &mut out);
    }

    // Previews (RFC-0077 §7).
    for preview in &parsed.previews {
        collect_preview_tokens(preview, source, &mut out);
    }

    out.sort_by_key(|h| h.span.start);
    out
}

fn collect_view_tokens(view: &ViewDecl, content: &str, out: &mut Vec<Highlight>) {
    let view_kw_len = 4;
    out.push(Highlight {
        span: Span::new(view.span.start, view.span.start + view_kw_len),
        kind: Kind::Keyword,
        modifiers: Modifiers::NONE,
    });
    out.push(Highlight {
        span: Span::new(
            view.span.start + view_kw_len + 1,
            view.span.start + view_kw_len + 1 + len32(view.name.as_str()),
        ),
        kind: Kind::Class,
        modifiers: Modifiers::DECLARATION,
    });

    for param in &view.params {
        let mut name_start = param.span.start;
        if param.bind {
            // `bind name: Type` (RFC-0051): the word, then the name after the
            // blanks that follow it.
            out.push(Highlight {
                span: Span::new(param.span.start, param.span.start + 4),
                kind: Kind::Keyword,
                modifiers: Modifiers::NONE,
            });
            let after = (param.span.start + 4) as usize;
            let blanks = content
                .get(after..)
                .map_or(1, |rest| rest.len() - rest.trim_start().len());
            name_start = param.span.start + 4 + u32::try_from(blanks).unwrap_or(0);
        }
        out.push(Highlight {
            span: Span::new(name_start, name_start + len32(param.name.as_str())),
            kind: Kind::Variable,
            modifiers: Modifiers::DECLARATION,
        });
    }

    collect_member_tokens(&view.body, out);
}

fn collect_member_tokens(members: &[Member], out: &mut Vec<Highlight>) {
    for member in members {
        match member {
            Member::Var {
                name, init, span, ..
            } => {
                out.push(Highlight {
                    span: Span::new(span.start, span.start + 3), // "var"
                    kind: Kind::Keyword,
                    modifiers: Modifiers::NONE,
                });
                out.push(Highlight {
                    span: Span::new(span.start + 4, span.start + 4 + len32(name.as_str())),
                    kind: Kind::Variable,
                    modifiers: Modifiers::DECLARATION,
                });
                collect_expr_tokens(init, out);
            }
            Member::Let {
                name, init, span, ..
            } => {
                out.push(Highlight {
                    span: Span::new(span.start, span.start + 3), // "let"
                    kind: Kind::Keyword,
                    modifiers: Modifiers::NONE,
                });
                out.push(Highlight {
                    span: Span::new(span.start + 4, span.start + 4 + len32(name.as_str())),
                    kind: Kind::Variable,
                    modifiers: Modifiers::DECLARATION_READONLY,
                });
                collect_expr_tokens(init, out);
            }
            Member::Fn {
                name,
                params,
                body,
                span,
                ..
            } => collect_fn_tokens(name, params, body, *span, out),
            Member::Element(el) => {
                collect_element_tokens(el, out);
            }
            Member::For {
                var,
                iter,
                key,
                body,
                span,
                ..
            } => {
                out.push(Highlight {
                    span: Span::new(span.start, span.start + 3), // "for"
                    kind: Kind::Keyword,
                    modifiers: Modifiers::NONE,
                });
                out.push(Highlight {
                    span: Span::new(span.start + 4, span.start + 4 + len32(var.as_str())),
                    kind: Kind::Variable,
                    modifiers: Modifiers::DECLARATION,
                });
                collect_expr_tokens(iter, out);
                if let Some(key) = key {
                    collect_expr_tokens(key, out);
                }
                collect_member_tokens(body, out);
            }
            Member::Match {
                scrutinee, arms, ..
            } => {
                collect_expr_tokens(scrutinee, out);
                for arm in arms {
                    collect_member_tokens(&arm.body, out);
                }
            }
            Member::When {
                binding,
                cond,
                then,
                els,
                span,
            } => {
                out.push(Highlight {
                    span: Span::new(span.start, span.start + 4), // "when"
                    kind: Kind::Keyword,
                    modifiers: Modifiers::NONE,
                });
                if let Some((_, name_span)) = binding {
                    out.push(Highlight {
                        span: *name_span,
                        kind: Kind::Variable,
                        modifiers: Modifiers::DECLARATION,
                    });
                }
                collect_expr_tokens(cond, out);
                collect_member_tokens(then, out);
                if let Some(els_members) = els {
                    collect_member_tokens(els_members, out);
                }
            }
            Member::Style { rules, span } => {
                out.push(Highlight {
                    span: Span::new(span.start, span.start + 5), // "style"
                    kind: Kind::Keyword,
                    modifiers: Modifiers::NONE,
                });
                for rule in rules {
                    out.push(Highlight {
                        span: Span::new(
                            rule.span.start,
                            rule.span.start + 1 + len32(rule.class.as_str()),
                        ),
                        kind: Kind::Property,
                        modifiers: Modifiers::NONE,
                    });
                }
            }
            Member::Route { body, span, .. } => {
                out.push(Highlight {
                    span: Span::new(span.start, span.start + 5), // "route"
                    kind: Kind::Keyword,
                    modifiers: Modifiers::NONE,
                });
                collect_member_tokens(body, out);
            }
            Member::Expr(expr) => {
                collect_expr_tokens(expr, out);
            }
            Member::Lifecycle { action, span, .. } => {
                // "on mount" / "on unmount": highlight the `on` keyword, then
                // the action body like any other expression.
                out.push(Highlight {
                    span: Span::new(span.start, span.start + 2), // "on"
                    kind: Kind::Keyword,
                    modifiers: Modifiers::NONE,
                });
                collect_expr_tokens(action, out);
            }
            Member::Timer {
                dur, action, span, ..
            } => {
                // "every" and "after" are both five characters, so the keyword
                // run is the same length either way.
                out.push(Highlight {
                    span: Span::new(span.start, span.start + 5),
                    kind: Kind::Keyword,
                    modifiers: Modifiers::NONE,
                });
                collect_expr_tokens(dur, out);
                collect_expr_tokens(action, out);
            }
            Member::Shortcut {
                attrs,
                action,
                span,
                ..
            } => {
                out.push(Highlight {
                    span: Span::new(span.start, span.start + 8), // "shortcut"
                    kind: Kind::Keyword,
                    modifiers: Modifiers::NONE,
                });
                collect_attr_tokens(attrs, out);
                collect_expr_tokens(action, out);
            }
            Member::Measure { action, span } => {
                out.push(Highlight {
                    span: Span::new(span.start, span.start + 2), // "on"
                    kind: Kind::Keyword,
                    modifiers: Modifiers::NONE,
                });
                collect_expr_tokens(action, out);
            }
            Member::Change {
                watched,
                action,
                span,
            } => {
                out.push(Highlight {
                    span: Span::new(span.start, span.start + 2), // "on"
                    kind: Kind::Keyword,
                    modifiers: Modifiers::NONE,
                });
                for value in watched {
                    collect_expr_tokens(value, out);
                }
                collect_expr_tokens(action, out);
            }
            Member::MemoryPressure {
                param_span,
                action,
                span,
                ..
            } => {
                out.push(Highlight {
                    span: Span::new(span.start, span.start + 2), // "on"
                    kind: Kind::Keyword,
                    modifiers: Modifiers::NONE,
                });
                out.push(Highlight {
                    span: *param_span,
                    kind: Kind::Variable,
                    modifiers: Modifiers::DECLARATION,
                });
                collect_expr_tokens(action, out);
            }
            Member::Provide { span, fields, .. } => {
                out.push(Highlight {
                    span: Span::new(span.start, span.start + 7), // "provide"
                    kind: Kind::Keyword,
                    modifiers: Modifiers::NONE,
                });
                for arg in fields {
                    collect_expr_tokens(&arg.value, out);
                }
            }
            Member::Inject { name, span, .. } => {
                out.push(Highlight {
                    span: Span::new(span.start, span.start + 6), // "inject"
                    kind: Kind::Keyword,
                    modifiers: Modifiers::NONE,
                });
                out.push(Highlight {
                    span: Span::new(span.start + 7, span.start + 7 + len32(name.as_str())),
                    kind: Kind::Variable,
                    modifiers: Modifiers::DECLARATION,
                });
            }
        }
    }
}

/// `fn name(params) => body`, in a view or at the top of a file.
fn collect_fn_tokens(
    name: &Symbol,
    params: &[Param],
    body: &Expr,
    span: Span,
    out: &mut Vec<Highlight>,
) {
    out.push(Highlight {
        span: Span::new(span.start, span.start + 2), // "fn"
        kind: Kind::Keyword,
        modifiers: Modifiers::NONE,
    });
    out.push(Highlight {
        span: Span::new(span.start + 3, span.start + 3 + len32(name.as_str())),
        kind: Kind::Function,
        modifiers: Modifiers::DECLARATION,
    });
    for param in params {
        out.push(Highlight {
            span: Span::new(
                param.span.start,
                param.span.start + len32(param.name.as_str()),
            ),
            kind: Kind::Variable,
            modifiers: Modifiers::DECLARATION,
        });
    }
    collect_expr_tokens(body, out);
}

/// A preview (RFC-0077 §7): `preview`, `answer` and the words of a clause
/// (`after`, `ok`, `err`, `items`, `every`) as keywords, the answered
/// controller as a class and its method as a function, and the options,
/// values and call as anywhere else. The clause's words are contextual and
/// have no node of their own, so each is found in the stretch of text the
/// grammar puts it in, where no other word can be.
fn collect_preview_tokens(preview: &PreviewDecl, content: &str, out: &mut Vec<Highlight>) {
    let keyword = |span: Span| Highlight {
        span,
        kind: Kind::Keyword,
        modifiers: Modifiers::NONE,
    };
    out.push(keyword(Span::new(
        preview.span.start,
        preview.span.start + len32(PREVIEW),
    )));
    collect_attr_tokens(&preview.attrs, out);
    for answer in &preview.answers {
        out.push(keyword(Span::new(
            answer.span.start,
            answer.span.start + len32(ANSWER),
        )));
        let target = answer.target_span;
        out.push(Highlight {
            span: Span::new(
                target.start,
                target.start + len32(answer.controller.as_str()),
            ),
            kind: Kind::Class,
            modifiers: Modifiers::NONE,
        });
        out.push(Highlight {
            span: Span::new(
                target.end.saturating_sub(len32(answer.method.as_str())),
                target.end,
            ),
            kind: Kind::Function,
            modifiers: Modifiers::NONE,
        });
        let mut after_patterns = target.end;
        for pattern in &answer.patterns {
            match pattern {
                AnswerPattern::Any(span) => after_patterns = span.end,
                AnswerPattern::Value(value) => {
                    after_patterns = value.span().end;
                    collect_expr_tokens(value, out);
                }
            }
        }
        let value = answer.result.value();
        let value_span = value.span();
        if answer.after_ms.is_some()
            && let Some(span) = word_between(content, after_patterns, value_span.start, "after")
        {
            out.push(keyword(span));
        }
        let opener = match &answer.result {
            AnswerResult::Ok(_) => "ok",
            AnswerResult::Err(_) => "err",
            AnswerResult::Items { .. } => "items",
        };
        if let Some(span) = word_between(content, after_patterns, value_span.start, opener) {
            out.push(keyword(span));
        }
        collect_expr_tokens(value, out);
        if let AnswerResult::Items {
            every_ms: Some(_), ..
        } = &answer.result
            && let Some(span) = word_between(content, value_span.end, answer.span.end, "every")
        {
            out.push(keyword(span));
        }
    }
    collect_element_tokens(&preview.call, out);
}

/// The word that opens a preview.
const PREVIEW: &str = "preview";
/// The word that opens an `answer` clause.
const ANSWER: &str = "answer";

/// Where the last whole word `word` is in `content` between byte `from` and
/// byte `to`.
fn word_between(content: &str, from: u32, to: u32, word: &str) -> Option<Span> {
    let text = content.get(from as usize..to as usize)?;
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let at = text.rmatch_indices(word).map(|(at, _)| at).find(|&at| {
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        !before.is_some_and(is_word) && !after.is_some_and(is_word)
    })?;
    let start = from + len32(&text[..at]);
    Some(Span::new(start, start + len32(word)))
}

fn collect_element_tokens(el: &ElementNode, out: &mut Vec<Highlight>) {
    let name_len = len32(el.name.as_str());

    out.push(Highlight {
        span: Span::new(el.span.start, el.span.start + name_len),
        kind: Kind::Class,
        modifiers: Modifiers::NONE,
    });

    // `Text("{rows} rows")`, `Card(title: name)`: an argument's label is a
    // parameter's name, and its value is read like any expression. A `bind`
    // argument's span starts at `bind`, which the lexical layer colours, so
    // its label is left to that layer too.
    for arg in &el.content {
        if let (Some(name), false) = (&arg.name, arg.bind) {
            out.push(Highlight {
                span: Span::new(arg.span.start, arg.span.start + len32(name.as_str())),
                kind: Kind::Property,
                modifiers: Modifiers::NONE,
            });
        }
        collect_expr_tokens(&arg.value, out);
    }

    collect_attr_tokens(&el.attrs, out);

    if let Some(action) = &el.action {
        collect_expr_tokens(action, out);
    }

    collect_member_tokens(&el.children, out);
}

/// The tokens of an attribute list, `#[name: value, on_tap => action]`, on an
/// element or inside a `style { … }` value.
fn collect_attr_tokens(attrs: &[Attr], out: &mut Vec<Highlight>) {
    for attr in attrs {
        let attr_name_len = len32(attr.name.as_str());
        let kind = match attr.kind {
            AttrKind::Event { .. } => Kind::Event,
            _ => Kind::Property,
        };
        out.push(Highlight {
            span: Span::new(attr.span.start, attr.span.start + attr_name_len),
            kind,
            modifiers: Modifiers::NONE,
        });

        match &attr.kind {
            AttrKind::Prop { value } | AttrKind::Spread { value } => {
                collect_expr_tokens(value, out);
            }
            AttrKind::Event { action, .. } => {
                collect_expr_tokens(action, out);
            }
        }
    }
}

/// The tokens of an expression and of everything inside it.
///
/// Every kind of expression is named, with no catch-all: a new one must say
/// here what it contains, or the compiler says it was forgotten, rather than
/// the editor quietly leaving what is inside it uncoloured.
fn collect_expr_tokens(expr: &Expr, out: &mut Vec<Highlight>) {
    match expr {
        Expr::Ident(name, span) => {
            // `true`, `false` and `none` are parsed as names; the lexical
            // pass calls them keywords and so does this one.
            let kind = if matches!(name.as_str(), "true" | "false" | "none") {
                Kind::Keyword
            } else {
                Kind::Variable
            };
            out.push(Highlight {
                span: *span,
                kind,
                modifiers: Modifiers::NONE,
            });
        }
        Expr::IntLit(_, span)
        | Expr::FloatLit(_, span)
        | Expr::AngleLit(_, span)
        | Expr::DurationLit(_, span) => {
            out.push(Highlight {
                span: *span,
                kind: Kind::Number,
                modifiers: Modifiers::NONE,
            });
        }
        Expr::StrLit(parts, span) => {
            out.push(Highlight {
                span: *span,
                kind: Kind::String,
                modifiers: Modifiers::NONE,
            });
            for part in parts {
                if let StrPart::Interp(inner, _) = part {
                    collect_expr_tokens(inner, out);
                }
            }
        }
        Expr::Array(items, _) => {
            for item in items {
                collect_expr_tokens(item, out);
            }
        }
        Expr::Call { callee, args, .. } => {
            collect_expr_tokens(callee, out);
            for arg in args {
                collect_expr_tokens(&arg.value, out);
            }
        }
        Expr::Member { base, field, span } | Expr::OptionalMember { base, field, span } => {
            collect_expr_tokens(base, out);
            out.push(Highlight {
                span: Span::new(span.end.saturating_sub(len32(field.as_str())), span.end),
                kind: Kind::Property,
                modifiers: Modifiers::NONE,
            });
        }
        Expr::ClassRef(_, span) => {
            out.push(Highlight {
                span: *span,
                kind: Kind::Property,
                modifiers: Modifiers::NONE,
            });
        }
        Expr::Tuple(args, _) => {
            for arg in args {
                collect_expr_tokens(&arg.value, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_expr_tokens(lhs, out);
            collect_expr_tokens(rhs, out);
        }
        Expr::Merge { left, right, .. } => {
            collect_expr_tokens(left, out);
            collect_expr_tokens(right, out);
        }
        Expr::Unary { rhs, .. } => collect_expr_tokens(rhs, out),
        Expr::Ternary {
            cond, then, els, ..
        } => {
            collect_expr_tokens(cond, out);
            collect_expr_tokens(then, out);
            collect_expr_tokens(els, out);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_expr_tokens(scrutinee, out);
            for arm in arms {
                collect_expr_tokens(&arm.body, out);
            }
        }
        Expr::Cast { value, .. } => collect_expr_tokens(value, out),
        Expr::MapLit(pairs, _) => {
            for (k, v) in pairs {
                collect_expr_tokens(k, out);
                collect_expr_tokens(v, out);
            }
        }
        Expr::ForEach { iter, body, .. } => {
            collect_expr_tokens(iter, out);
            collect_expr_tokens(body, out);
        }
        Expr::If {
            cond, then, els, ..
        } => {
            collect_expr_tokens(cond, out);
            collect_expr_tokens(then, out);
            if let Some(els) = els {
                collect_expr_tokens(els, out);
            }
        }
        Expr::Index { base, index, .. } => {
            collect_expr_tokens(base, out);
            collect_expr_tokens(index, out);
        }
        Expr::Record { fields, spread, .. } => {
            if let Some(spread) = spread {
                collect_expr_tokens(spread, out);
            }
            for (_, value) in fields {
                collect_expr_tokens(value, out);
            }
        }
        Expr::SlotBlock { members, .. } => collect_member_tokens(members, out),
        Expr::Lambda { body, .. } => collect_expr_tokens(body, out),
        Expr::Block(statements, _) => {
            for statement in statements {
                collect_expr_tokens(statement, out);
            }
        }
        Expr::Let { value, .. } | Expr::KeyframeStep { value, .. } => {
            collect_expr_tokens(value, out);
        }
        Expr::Assign { target, value, .. } => {
            collect_expr_tokens(target, out);
            collect_expr_tokens(value, out);
        }
        Expr::Postfix { target, .. } => collect_expr_tokens(target, out),
        Expr::ControllerCall {
            call,
            each,
            done,
            ok,
            err,
            ..
        } => {
            collect_expr_tokens(call, out);
            for arm in [each, done, ok, err].into_iter().flatten() {
                collect_expr_tokens(&arm.action, out);
            }
        }
        Expr::Animated { value, anim, .. } => {
            collect_expr_tokens(value, out);
            collect_expr_tokens(anim, out);
        }
        Expr::StyleValue { attrs, states, .. } => {
            collect_attr_tokens(attrs, out);
            for state in states {
                collect_attr_tokens(&state.attrs, out);
            }
        }
        // Nothing was parsed here, so there is nothing to colour.
        Expr::Return(_) | Expr::Error(_) => {}
    }
}
