//! A `let` over a list is worked out once for as long as what it reads stays the
//! same. A view is walked for every frame of a scroll, and one that filters or
//! sorts would do it all again each time.

use super::expr::{Kind, Value};
use super::{Lower, VarSlot};
use crate::parser::ast::{Expr, Member, ViewDecl};
use std::collections::BTreeSet;

/// Who reads a `let`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Readers {
    Any,
    /// Those of a branch that is there while it holds something.
    Narrowed,
    /// One other `let`, which has it written in this many places and goes through
    /// one of them. A list it is worked out from can be its own.
    Once(usize),
}

/// In how many places `expr` takes the value of `name`, of those of which it only
/// ever gets to one.
fn takes(expr: &Expr, name: &str) -> usize {
    match expr {
        Expr::Ident(word, _) => usize::from(word.as_str() == name),
        Expr::Ternary { then, els, .. } => takes(then, name) + takes(els, name),
        Expr::Member { base, .. } => takes(base, name),
        Expr::Call { callee, .. } if matches!(callee.as_ref(), Expr::Member { .. }) => {
            takes(callee, name)
        }
        _ => 0,
    }
}

/// How many times `text` has `name` and not only as a part of a longer one.
fn count(text: &str, name: &str) -> usize {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(name)
        .filter(|(at, _)| {
            !text[..*at].ends_with(part) && !text[at + name.len()..].starts_with(part)
        })
        .count()
}

/// What the code of a `let` reads that can change.
#[derive(Default)]
pub(super) struct Reads {
    /// The states, by the name of their slot.
    states: BTreeSet<String>,
    /// Whether one of them is a list, or has one in it.
    pub list: bool,
}

/// The names that only closures and blocks of the generated code bind.
const INNER: [&str; 13] = [
    "_", "_a", "_b", "_i", "_l", "_len", "_n", "_needle", "_v", "_x", "_xs", "_ys", "_t",
];

/// Whether `name` is one the generated code numbers for each closure.
fn numbered(name: &str) -> bool {
    ["_it", "_acc"].iter().any(|kind| {
        name.strip_prefix(kind)
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn word(code: &str) -> &str {
    let end = code.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
    &code[..end.unwrap_or(code.len())]
}

impl Lower<'_> {
    /// Writes the types of the states and of what is kept, those the program has.
    pub(super) fn emit_kept(&self, out: &mut String) {
        if self.holds {
            out.push_str(include_str!("held.in"));
        }
        if self.lets.iter().any(|entry| entry.kept.is_some()) {
            out.push_str(include_str!("kept.in"));
        }
    }

    /// Who reads the `let` `name` of `view`.
    pub(super) fn readers(&self, view: &ViewDecl, name: &str) -> Readers {
        let places = view.body.iter().find_map(|member| match member {
            Member::Let { init, .. } => Some(takes(init, name)).filter(|&n| n > 0),
            _ => None,
        });
        let Some(places) = places else {
            return Readers::Any;
        };
        let source = &self.program.source_map;
        let text = source
            .locate(view.span)
            .and_then(|(file, at)| file.source.get(at.start as usize..at.end as usize));
        // Its own name is there too. One in a comment only costs a copy.
        if text.is_some_and(|text| count(text, name) == places + 1) {
            Readers::Once(places)
        } else {
            Readers::Any
        }
    }

    /// `value` with each `let` it is the only reader of worked out in it.
    pub(super) fn take_in(&mut self, mut value: Value) -> Value {
        // Those of a `let` that is taken in are in its code already.
        let code = self.expressions.code(value);
        let taken = |(id, _): &&(usize, usize)| count(code, &format!("_l{id}")) > 0;
        let taken: Vec<_> = self.once.iter().filter(taken).copied().collect();
        for (id, places) in taken {
            let local = format!("_l{id}");
            let Some(code) = self.taken(value, &local, places) else {
                continue;
            };
            let from = self.expressions.code_by_id(self.lets[id].rhs_code);
            let code = format!("{{ let {local} = {from}; {code} }}");
            value = self.expressions.rewritten(value, code);
        }
        value
    }

    /// The same for what it is while its scope mounts, where each has a statement
    /// of its own.
    pub(super) fn take_in_init(&mut self, mut value: Value) -> Value {
        for at in 0..self.once.len() {
            let (id, places) = self.once[at];
            if let Some(code) = self.taken(value, &format!("_il{id}"), places) {
                value = self.expressions.rewritten(value, code);
            }
        }
        value
    }

    /// The code of `value` if it takes `local`, by copies when it was written in
    /// more places than the program has it.
    fn taken(&self, value: Value, local: &str, places: usize) -> Option<String> {
        let code = self.expressions.code(value);
        let found = count(code, local);
        if found == 0 {
            return None;
        }
        if found <= places {
            return Some(code.to_owned());
        }
        let copy = format!("ByldCopy::byld_copy(&{local})");
        let mut out = String::with_capacity(code.len() + copy.len() * found);
        let mut rest = code;
        while let Some(at) = rest.find(local) {
            let (before, after) = rest.split_at(at);
            out.push_str(before);
            rest = &after[local.len()..];
            let longer = before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                || rest.starts_with(|c: char| c.is_ascii_digit());
            out.push_str(if longer { local } else { &copy });
        }
        out.push_str(rest);
        Some(out)
    }

    /// The place of a state kept in `slot`, and what its field is: one that counts
    /// its changes, unless its value is told as fast as a count.
    pub(super) fn keep_state(
        &mut self,
        slot: &str,
        value: Value,
        (ty, init): (String, String),
    ) -> (String, String, String) {
        let list = matches!(value.kind, Kind::List(_) | Kind::Record(_));
        self.states.insert(slot.to_owned(), list);
        if matches!(value.kind, Kind::Bool | Kind::Int | Kind::Float) && !value.optional {
            return (slot.to_owned(), ty, init);
        }
        self.holds = true;
        (
            format!("(*{slot})"),
            format!("Held<{ty}>"),
            format!("Held::new({init})"),
        )
    }

    /// What `code` reads, or nothing when it reads more than the states of the
    /// view: the clock, a route, the item of a row.
    pub(super) fn reads_of(&self, code: &str) -> Option<Reads> {
        let mut reads = Reads::default();
        for (at, _) in code.match_indices('_') {
            if code[..at].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
                continue;
            }
            let name = word(&code[at..]);
            let rest = &code[at + name.len()..];
            if let Some(id) = name.strip_prefix("_l").and_then(|id| id.parse().ok()) {
                let of: &Option<Reads> = &self.lets.get::<usize>(id)?.reads;
                let of = of.as_ref()?;
                reads.states.extend(of.states.iter().map(String::to_owned));
                reads.list |= of.list;
                continue;
            }
            if INNER.contains(&name) || numbered(name) {
                continue;
            }
            let part = match rest.as_bytes().first() {
                Some(b'.') => 1 + word(&rest[1..]).len(),
                Some(b'[') => rest.find(']')? + 1,
                _ => return None,
            };
            let slot = &code[at..at + name.len() + part];
            reads.list |= *self.states.get(slot)?;
            reads.states.insert(slot.to_owned());
        }
        Some(reads)
    }

    /// The start of the statement that takes `value` from where it is kept, for one
    /// that goes through a list to be worked out.
    pub(super) fn keep_let(&mut self, value: Value, reads: Option<&Reads>) -> Option<String> {
        let reads = reads.filter(|reads| reads.list)?;
        let code = self.expressions.code(value);
        let walks = value.place && self.expressions.needs_copy(value.kind)
            || [".iter()", "byld_copy(", "byld_filter(", "byld_sort_by("]
                .iter()
                .any(|part| code.contains(part));
        if !walks {
            return None;
        }
        let ty = self.expressions.rust_value_type(value.kind, value.optional);
        let count = reads.states.len();
        let ty = format!("Kept<{ty}, {count}>");
        let init = "Kept::NEW".to_owned();
        let scope = self.cur_scope;
        let place = if scope == 0 {
            let id = self.model.fields.len();
            self.model.fields.push((format!("f{id}"), ty, init));
            format!("_rvars.f{id}")
        } else {
            let vars = &mut self.scopes[scope].vars;
            let field = format!("v{}", vars.len());
            let place = format!("_v{scope}.{field}");
            vars.push(VarSlot {
                field,
                rust_ty: ty,
                local: init,
            });
            place
        };
        let marks: Vec<String> = reads
            .states
            .iter()
            .map(|slot| format!("{slot}.mark()"))
            .collect();
        Some(format!("{place}.get([{}], || ", marks.join(", ")))
    }
}
