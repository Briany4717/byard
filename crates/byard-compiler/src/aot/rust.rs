//! Rust source emission. Only compiler-owned names and numeric slots become
//! identifiers. User strings are always escaped as Rust string literals.

use super::{Action, AssignOp, Node, Part, View};
use std::fmt::Write as _;

pub(super) fn emit(view: &View<'_>) -> String {
    let mut out = String::from("/// Native interface version.\npub const SCHEMA: u32 = 1;\n");
    let _ = writeln!(
        out,
        "/// Source language edition.\npub const EDITION: &str = {:?};",
        view.edition.as_str()
    );
    out.push_str(
        r"
/// One row of the compiled view.
pub enum Node<'a> {
    /// A noninteractive label.
    Text {
        /// Formatted during the visit.
        label: std::fmt::Arguments<'a>,
        /// Loop site and key for repeated rows.
        row: Option<(usize, &'static str)>,
    },
    /// A tappable row.
    Button {
        /// Formatted during the visit.
        label: std::fmt::Arguments<'a>,
        /// Identifier passed to the tap handler.
        action: usize,
    },
}
/// Result of an action.
pub struct Update {
    /// Whether state changed.
    pub changed: bool,
    /// Source byte range of an overflowing assignment.
    pub overflow: Option<std::ops::Range<u32>>,
}
",
    );
    // Default on arrays is only available through length 32.
    let derive_default = view.initial.len() <= 32 && view.initial.iter().all(|n| *n == 0);
    out.push_str("/// Integer state of one mounted view.\n");
    if derive_default {
        out.push_str("#[derive(Default)]\n");
    }
    let _ = writeln!(
        out,
        "pub struct View {{ state: [i64; {}] }}",
        view.initial.len()
    );
    if !derive_default {
        let _ = writeln!(
            out,
            "impl Default for View {{ fn default() -> Self {{ Self {{ state: {:?} }} }} }}",
            view.initial
        );
    }
    out.push_str("impl View {\n    /// Read state in declaration order.\n    #[must_use]\n    pub fn state(&self) -> &[i64] { &self.state }\n    /// Visit rows in source order.\n    pub fn visit(&self, mut send: impl FnMut(Node<'_>)) {\n");
    for (index, node) in view.nodes.iter().enumerate() {
        match node {
            Node::Text(parts) => {
                let _ = writeln!(
                    out,
                    "        send(Node::Text {{ label: {}, row: None }});",
                    label(parts)
                );
            }
            Node::Button(parts, id) => {
                let _ = writeln!(
                    out,
                    "        send(Node::Button {{ label: {}, action: {id} }});",
                    label(parts)
                );
            }
            Node::Rows { keys, label: parts } => {
                let _ = writeln!(out, "        for key in {keys:?} {{");
                let _ = writeln!(
                    out,
                    "            send(Node::Text {{ label: {}, row: Some(({index}, key)) }});",
                    label(parts)
                );
                out.push_str("        }\n");
            }
        }
    }
    out.push_str("    }\n    /// Apply a button action, returning None for an unknown ID.\n    pub fn tap(&mut self, action: usize) -> Option<Update> {\n        match action {\n");
    for (index, action) in view.actions.iter().enumerate() {
        emit_action(&mut out, index, action, view.edition.saturates());
    }
    out.push_str("            _ => None,\n        }\n    }\n}\n");
    out
}

fn label(parts: &[Part<'_>]) -> String {
    // Literal braces in Byld text must never become Rust format directives.
    let mut expr = format!("format_args!({:?}", "{}".repeat(parts.len()));
    for part in parts {
        match part {
            Part::Literal(s) => {
                let _ = write!(expr, ", {s:?}");
            }
            Part::Integer(slot) => {
                let _ = write!(expr, ", self.state[{slot}]");
            }
            Part::Key => expr.push_str(", key"),
        }
    }
    expr.push(')');
    expr
}

fn emit_action(out: &mut String, id: usize, action: &Action, saturates: bool) {
    let Action {
        slot,
        op,
        value,
        span,
    } = action;
    let _ = writeln!(
        out,
        "            {id} => {{\n                let old = self.state[{slot}];"
    );
    if *op == AssignOp::Assign {
        let _ = writeln!(
            out,
            "                let (next, overflow) = ({value}i64, None);"
        );
    } else {
        let operation = if *op == AssignOp::Add { "add" } else { "sub" };
        let _ = writeln!(
            out,
            "                let (next, fault) = old.overflowing_{operation}({value}i64);"
        );
        if saturates {
            let _ = writeln!(
                out,
                "                let next = if fault {{ old.saturating_{operation}({value}i64) }} else {{ next }};"
            );
        }
        let _ = writeln!(
            out,
            "                let overflow = fault.then_some({}..{});",
            span.start, span.end
        );
    }
    let _ = writeln!(out, "                self.state[{slot}] = next;");
    out.push_str(
        "                Some(Update { changed: next != old, overflow })\n            }\n",
    );
}
