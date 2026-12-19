//! Strict native lowering for the first Byld view subset.
//!
//! The checked syntax tree ends here. The emitter receives typed state slots,
//! operations and literal data, and never embeds source or interpreter objects.

mod rust;

use crate::Span;
use crate::edition::Edition;
use crate::infer::member_span;
use crate::parser::ast::{AssignOp, ElementNode, Expr, Member, StrPart, Type};
use crate::resolve::{ResolvedProgram, line_col};
use crate::symbol::Symbol;

struct View<'a> {
    edition: Edition,
    initial: Vec<i64>,
    nodes: Vec<Node<'a>>,
    actions: Vec<Action>,
}

enum Node<'a> {
    Text(Vec<Part<'a>>),
    Button(Vec<Part<'a>>, usize),
    Rows {
        keys: Vec<&'a str>,
        label: Vec<Part<'a>>,
    },
}

enum Part<'a> {
    Literal(&'a str),
    Integer(usize),
    Key,
}

struct Action {
    slot: usize,
    op: AssignOp,
    value: i64,
    span: Span,
}

type Failure = (Span, &'static str);

/// Emits a standalone Rust module for a resolved and checked application.
///
/// # Errors
///
/// Reports the first compilation error or unsupported construct. No source is
/// returned for a partially lowered view.
pub fn emit_rust(program: &ResolvedProgram) -> Result<String, String> {
    if let Some(error) = program.errors.iter().find(|e| !e.is_warning()) {
        return Err(program.source_map.render_line(error));
    }
    let view = lower(program).map_err(|(span, reason)| {
        let location = program.source_map.locate(span).map_or_else(
            || "project".to_owned(),
            |(file, local)| {
                let (line, column) = line_col(&file.source, local.start as usize);
                format!("{}:{line}:{column}", file.file)
            },
        );
        format!("{location}: error[aot]: {reason}")
    })?;
    Ok(rust::emit(&view))
}

fn lower(program: &ResolvedProgram) -> Result<View<'_>, Failure> {
    let [root] = program.views.as_slice() else {
        return Err((
            program.views.get(1).map_or(Span::new(0, 0), |v| v.span),
            "expected one view",
        ));
    };
    // The resolver also installs prelude declarations on each view.
    // No expression can access one unless it is explicitly lowered below.
    if !root.params.is_empty() {
        return Err((root.span, "expected a parameterless view"));
    }
    let mut view = View {
        edition: root.editions.at(root.span),
        initial: Vec::new(),
        nodes: Vec::new(),
        actions: Vec::new(),
    };
    let mut slots = Vec::new();
    let Some((last, declarations)) = root.body.split_last() else {
        return Err((root.span, "expected a Column"));
    };
    for member in declarations {
        let Member::Var {
            name,
            init: Expr::IntLit(n, _),
            ty,
            ..
        } = member
        else {
            return Err((
                member_span(member),
                "expected an integer var initialized with a literal",
            ));
        };
        if let Some(t) = ty
            && !matches!(t, Type::Named { name, args, .. } if name.as_str()=="Int" && args.is_empty())
        {
            return Err((member_span(member), "expected Int state"));
        }
        slots.push(name);
        view.initial.push(*n);
    }
    let Member::Element(column) = last else {
        return Err((member_span(last), "expected a Column"));
    };
    if column.name.as_str() != "Column"
        || !column.content.is_empty()
        || !column.attrs.is_empty()
        || column.action.is_some()
        || column.anchor_name.is_some()
        || column.children.is_empty()
    {
        return Err((column.span, "expected a nonempty Column without attributes"));
    }
    for member in &column.children {
        let node = match member {
            Member::Element(el) if el.name.as_str() == "Button" => {
                let action = el
                    .action
                    .as_ref()
                    .ok_or((el.span, "expected a button action"))?;
                let id = view.actions.len();
                view.actions.push(lower_action(action, &slots)?);
                Node::Button(label(el, &slots, None)?, id)
            }
            Member::Element(el) if el.name.as_str() == "Text" && el.action.is_none() => {
                Node::Text(label(el, &slots, None)?)
            }
            Member::For {
                var,
                index: None,
                iter: Expr::Array(items, _),
                key: Some(Expr::Ident(key, _)),
                body,
                span,
            } if key == var => {
                let [Member::Element(text)] = body.as_slice() else {
                    return Err((*span, "expected one Text per keyed row"));
                };
                if text.name.as_str() != "Text" || text.action.is_some() {
                    return Err((text.span, "expected one Text per keyed row"));
                }
                let mut keys = Vec::new();
                let mut seen = std::collections::HashSet::new();
                for item in items {
                    let Expr::StrLit(parts, _) = item else {
                        return Err((item.span(), "expected literal string keys"));
                    };
                    let value = match parts.as_slice() {
                        [] => "",
                        [StrPart::Text(value)] => value.as_str(),
                        _ => return Err((item.span(), "expected literal string keys")),
                    };
                    if !seen.insert(value) {
                        return Err((item.span(), "duplicate row key"));
                    }
                    keys.push(value);
                }
                if keys.is_empty() {
                    return Err((*span, "expected at least one row key"));
                }
                Node::Rows {
                    keys,
                    label: label(text, &slots, Some(var))?,
                }
            }
            _ => {
                return Err((
                    member_span(member),
                    "expected Text, Button or for item in [strings] key item",
                ));
            }
        };
        view.nodes.push(node);
    }
    Ok(view)
}

fn lower_action(expr: &Expr, slots: &[&Symbol]) -> Result<Action, Failure> {
    let error = (
        expr.span(),
        "expected an integer assignment (=, += or -=) with a literal",
    );
    let Expr::Assign {
        target,
        op,
        value,
        span,
    } = expr
    else {
        return Err(error);
    };
    let (Expr::Ident(name, _), Expr::IntLit(n, _)) = (&**target, &**value) else {
        return Err(error);
    };
    let slot = slots.iter().position(|s| *s == name).ok_or(error)?;
    Ok(Action {
        slot,
        op: *op,
        value: *n,
        span: *span,
    })
}

fn label<'a>(
    el: &'a ElementNode,
    slots: &[&Symbol],
    key: Option<&Symbol>,
) -> Result<Vec<Part<'a>>, Failure> {
    let error = (
        el.span,
        "expected one string label without attributes, anchors or children",
    );
    let [arg] = el.content.as_slice() else {
        return Err(error);
    };
    if arg.name.is_some()
        || arg.bind
        || !el.attrs.is_empty()
        || el.anchor_name.is_some()
        || !el.children.is_empty()
    {
        return Err(error);
    }
    let Expr::StrLit(parts, _) = &arg.value else {
        return Err(error);
    };
    parts
        .iter()
        .map(|part| match part {
            StrPart::Text(s) => Ok(Part::Literal(s)),
            StrPart::Interp(expr, format) => {
                let error = (
                    expr.span(),
                    "expected unformatted integer state or the current row key",
                );
                let Expr::Ident(name, _) = &**expr else {
                    return Err(error);
                };
                if format.is_some() {
                    return Err(error);
                }
                if Some(name) == key {
                    Ok(Part::Key)
                } else {
                    slots
                        .iter()
                        .position(|s| *s == name)
                        .map(Part::Integer)
                        .ok_or(error)
                }
            }
        })
        .collect()
}

/// Emits a complete Rust entry point for the single-window platform host.
///
/// The generated executable depends on `byard-platform` and needs neither the
/// compiler nor the project files at runtime.
///
/// # Errors
/// Returns the same source diagnostics as [`emit_rust`].
pub fn emit_window(program: &ResolvedProgram) -> Result<String, String> {
    let mut source = emit_rust(program)?;
    source.push_str(
        r#"
impl byard_platform::aot::View for View {
    fn draw(&self, column: &mut byard_platform::aot::Column<'_>) {
        self.visit(|node| match node {
            Node::Text { label, .. } => column.text(label),
            Node::Button { label, action } => column.button(label, action),
        });
    }

    fn activate(&mut self, action: usize) -> Option<std::ops::Range<u32>> {
        self.tap(action).and_then(|update| update.overflow)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    byard_platform::aot::run("Byard", 480, 360, View::default())?;
    Ok(())
}
"#,
    );
    Ok(source)
}
