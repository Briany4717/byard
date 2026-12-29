//! `on enter` and `on leave`: how an element arrives, and what is still drawn
//! once it has gone (RFC-0066).
//!
//! A branch of a `when` with an `on leave` in it stays where it was until the
//! host says that nothing of it moves. Its effects end as it goes, and it says what
//! it said: only the values it is drawn from are brought up to date.

use std::collections::HashSet;
use std::fmt::Write as _;

use super::{Failure, Lower, ScopeKind};
use crate::parser::ast::{Attr, AttrKind, Expr, Member, StateBlock, StyleStateKind};
use crate::symbol::Symbol;

/// The field that has which of the branches that go have gone.
pub(super) const GONE: (&str, &str, &str) = ("gone", "Vec<usize>", "Vec::new()");

/// What the texts of a branch that may go say, in the order they are drawn.
pub(super) const TEXTS: &str = r"
#[derive(Default)]
struct ByldTexts {
    said: String,
    ends: Vec<usize>,
    at: usize,
}
impl ByldTexts {
    fn begin(&mut self, left: bool) {
        self.at = 0;
        if !left {
            self.said.clear();
            self.ends.clear();
        }
    }

    // Where what the next one says is: `now`, or what it said last once its branch
    // has gone.
    #[allow(dead_code)] // A static label needs no saved formatting.
    fn say(&mut self, left: bool, now: std::fmt::Arguments<'_>) -> std::ops::Range<usize> {
        if !left {
            let _ = std::fmt::Write::write_fmt(&mut self.said, now);
            self.ends.push(self.said.len());
        }
        let at = self.at;
        self.at += 1;
        let end = |at: usize| self.ends.get(at).copied().unwrap_or(self.said.len());
        at.checked_sub(1).map_or(0, end)..end(at)
    }
}
";

/// Whether an element says how it goes. `styles` are the names of the styles
/// that do.
pub(super) fn leaves(member: &Member, styles: &HashSet<&Symbol>) -> bool {
    matches!(member, Member::Element(el) if says(&el.attrs, styles))
}

fn says(attrs: &[Attr], styles: &HashSet<&Symbol>) -> bool {
    attrs.iter().any(|attr| match &attr.kind {
        AttrKind::Spread { value } => style_leaves(value, styles),
        _ => false,
    })
}

/// Whether a style says how what it is given to goes.
pub(super) fn style_leaves(style: &Expr, styles: &HashSet<&Symbol>) -> bool {
    let block = |block: &StateBlock| block.states.contains(&StyleStateKind::Leave);
    match style {
        Expr::StyleValue { attrs, states, .. } => states.iter().any(block) || says(attrs, styles),
        Expr::Merge { left, right, .. } => {
            style_leaves(left, styles) || style_leaves(right, styles)
        }
        Expr::Ident(name, _) => styles.contains(name),
        _ => false,
    }
}

impl Lower<'_> {
    /// Whether the branch around here that may go is going, as code. `None` in one
    /// that is only there or not.
    pub(super) fn going(&self) -> Option<String> {
        self.goer().map(|id| format!("_left_{id}"))
    }

    /// The code that has a text in a branch that may go say `label` for as long as
    /// that is there, and what is left of the label.
    pub(super) fn kept_label(&mut self, label: String) -> (String, String) {
        let Some(id) = self.goer() else {
            return (String::new(), label);
        };
        let at = format!("_said_{}", self.expressions.next_code());
        (
            format!("let {at} = _s{id}.texts.borrow_mut().say(_left_{id}, {label});\n"),
            format!("format_args!(\"{{}}\", &_s{id}.texts.borrow().said[{at}])"),
        )
    }

    /// Draw live rows before the rows finishing their exit, in their old
    /// relative order. Only the live rows participate in action lookup.
    pub(super) fn draw_leaving_rows(&mut self, id: usize, parent: usize, prefix: &str) {
        let rows = format!("{prefix}r_{id}");
        let body = std::mem::take(&mut self.scopes[id].visit_body);
        let outer = self
            .going()
            .map_or_else(String::new, |on| format!("{on} || "));
        let vars = if self.scopes[id].vars.is_empty() {
            String::new()
        } else {
            format!("let _v{id} = &_s{id}.vars;")
        };
        let _ = writeln!(
            self.scopes[parent].visit_body,
            "
            for (_tok_{id}, _s{id}, _exiting_{id}) in {rows}.visible.iter().zip(&{rows}.state)
                .map(|(&(_, t), s)| (t, s, false))
                .chain({rows}.exiting.iter().map(|(_, t, s)| (*t, s, true))) {{
                {vars}
                let _item_{id} = &_s{id}.snap_item;
                let _idx_{id} = _s{id}.snap_idx;
                let _left_{id} = {outer}_exiting_{id};
                _s{id}.texts.borrow_mut().begin(_left_{id});
                if _exiting_{id} {{ send(Node::Leaving {{ id: _tok_{id} }}); }}
                {body}
                if _exiting_{id} {{ send(Node::Left); }}
            }}"
        );
    }

    /// The branch around here that may go.
    fn goer(&self) -> Option<usize> {
        let mut around = Some(self.cur_scope);
        while let Some(id) = around {
            let scope = &self.scopes[id];
            if matches!(scope.kind, ScopeKind::Branch | ScopeKind::Row { .. }) && scope.leaves {
                return Some(id);
            }
            around = scope.parent;
        }
        None
    }

    /// Whether it is the first frame of the element that comes next, as code, which
    /// `before` asks the host for.
    pub(super) fn arrival(&mut self, before: &mut String) -> String {
        let id = self.motion_id();
        let first = format!("_first_{}", self.expressions.next_code());
        let _ = writeln!(
            before,
            "let {first} = {{ let mut first = false; send(Node::Enter {{ id: {id}, first: &mut first }}); first }};"
        );
        first
    }

    /// The branch `id` as a visit draws it, there or on its way out.
    pub(super) fn drawn_until_gone(&self, id: usize, at: &str, on: &str, body: &str) -> String {
        // The one around it has gone with all that is in it.
        let around = self
            .going()
            .map_or_else(String::new, |on| format!("{on} || "));
        let vars = if self.scopes[id].vars.is_empty() {
            String::new()
        } else {
            format!("let _v{id} = &_s{id}.vars;\n")
        };
        format!(
            "if ({on} && {at}.mounted || {at}.leaving) && let Some(_s{id}) = &{at}.state {{\n{vars}let _left_{id} = {around}!{at}.mounted;\n_s{id}.texts.borrow_mut().begin(_left_{id});\nif !{at}.mounted {{ send(Node::Leaving {{ id: _s{id}.token }}); }}\n{body}if !{at}.mounted {{ send(Node::Left); }}\n}}\n"
        )
    }
}

/// Refuses what cannot go yet, at `failure`.
pub(super) const ROWS: &str = "native rows with `on leave` need a keyed list without virtualization, navigation or lifecycle effects";
pub(super) const LIST: &str =
    "a list in what leaves (`on leave`) has to be one that does not change, in native views";
pub(super) const SCREENS: &str =
    "screens in what leaves (`on leave`) are not supported in native views";
pub(super) const LET: &str =
    "a `when let` whose branch leaves (`on leave`) is not supported in native views";

/// Fails with `why` when `is` so.
pub(super) fn refuse(is: bool, span: crate::Span, why: &'static str) -> Result<(), Failure> {
    if is { Err((span, why)) } else { Ok(()) }
}

/// Writes the method the host says with that something has gone.
pub(super) fn methods(lower: &Lower<'_>, unhandled: &str, out: &mut String) {
    out.push_str(
        r"    /// Let go of the branches that a [`Node::Leaving`] said were on their way out, by the
    /// number that gave, once nothing in them moves.
    #[allow(clippy::needless_pass_by_ref_mut)]
    pub fn leave(&mut self, gone: &[usize]) -> Option<Update> {
",
    );
    if lower.leaving_styles.is_none() {
        out.push_str("let _ = (self, gone); None\n}\n");
        return;
    }
    let after = if lower.has_effects {
        "self.settle(&mut update);"
    } else {
        "self.sync_rows();"
    };
    let _ = writeln!(
        out,
        "self.vars.gone.extend_from_slice(gone);\n#[allow(unused_mut)]\nlet mut update = Update {{ changed: false, overflow: None{unhandled} }};\n{after}\nself.vars.gone.clear();\nSome(update)\n}}"
    );
}
