//! Rust source emission. Only compiler-owned names and numeric slots become
//! identifiers. User strings are always escaped as Rust string literals.

use super::{Action, AssignOp, Node, Part, View};
use std::fmt::Write as _;

pub(super) fn emit(view: &View<'_>) -> String {
    let mut out = String::from("pub const SCHEMA: u32 = 1;\n");
    let _ = writeln!(
        out,
        "pub const EDITION: &str = {:?};",
        view.edition.as_str()
    );
    out.push_str(
        r"
pub enum Node<'a> {
    Text { label: std::fmt::Arguments<'a>, row: Option<(usize, &'static str)> },
    Button { label: std::fmt::Arguments<'a>, action: usize },
}
pub struct Update {
    pub changed: bool,
    pub overflow: Option<std::ops::Range<u32>>,
}
",
    );
    let _ = writeln!(
        out,
        "pub struct View {{ state: [i64; {}] }}",
        view.initial.len()
    );
    let _ = writeln!(
        out,
        "impl Default for View {{ fn default() -> Self {{ Self {{ state: {:?} }} }} }}",
        view.initial
    );
    out.push_str("impl View {\n    pub fn state(&self) -> &[i64] { &self.state }\n    pub fn visit(&self, mut send: impl FnMut(Node<'_>)) {\n");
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
    out.push_str("    }\n    pub fn tap(&mut self, action: usize) -> Option<Update> {\n        match action {\n");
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
