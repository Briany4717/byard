//! The order the declarations of a view are made in.
//!
//! The members of a view may be written in any order, and any of them reads any
//! other. Making an instance goes down the list once, though, and what a value
//! reads has to be there by then. So a value is put after what it reads, once,
//! when the program is read, and making one costs nothing more. A body already in
//! such an order stays as it was written.
//!
//! A function, or an action with a name, is no value: what it reads is read where
//! it is called, so it is the value calling it that waits for that.

use std::collections::HashMap;

use crate::consts::reads_of;
use crate::parser::ast::{Expr, Member};
use crate::symbol::Symbol;

/// Puts every value `body` declares after what it reads. Two that read each
/// other have no such order, which the checks say (`ConstantCycle`).
pub(crate) fn by_reading(body: &mut Vec<Member>) {
    let names: Vec<Vec<Symbol>> = body.iter_mut().map(names_read).collect();
    let declared: HashMap<&Symbol, usize> = body
        .iter()
        .enumerate()
        .filter_map(|(at, member)| Some((declares(member)?, at)))
        .collect();
    let mut order = Order {
        reads: names
            .iter()
            .map(|names| names.iter().filter_map(|n| declared.get(n).copied()))
            .map(Iterator::collect)
            .collect(),
        called: body.iter().map(is_called).collect(),
        met: vec![false; body.len()],
        sequence: Vec::with_capacity(body.len()),
    };
    for at in 0..body.len() {
        order.place(at);
    }
    let sequence = order.sequence;
    if sequence.is_sorted() {
        return;
    }
    let mut members: Vec<Option<Member>> = std::mem::take(body).into_iter().map(Some).collect();
    body.extend(sequence.into_iter().filter_map(|at| members[at].take()));
}

/// The name `member` declares, if it declares one.
fn declares(member: &Member) -> Option<&Symbol> {
    match member {
        Member::Var { name, .. }
        | Member::Let { name, .. }
        | Member::Fn { name, .. }
        | Member::Inject { name, .. } => Some(name),
        _ => None,
    }
}

/// Whether what `member` declares is called, and read only then.
fn is_called(member: &Member) -> bool {
    matches!(
        member,
        Member::Fn { .. }
            | Member::Let {
                init: Expr::Lambda { .. },
                ..
            }
    )
}

/// The names `member` reads, itself or when it is called, that are not its own.
/// What is drawn is made after every declaration, so it reads none here.
fn names_read(member: &mut Member) -> Vec<Symbol> {
    match member {
        Member::Var { init, .. } | Member::Let { init, .. } | Member::Expr(init) => {
            reads_of(init).into_iter().map(|(name, _)| name).collect()
        }
        Member::Fn { params, body, .. } => {
            let mut read = reads_of(body);
            read.extend(
                params
                    .iter_mut()
                    .filter_map(|p| p.default.as_mut())
                    .flat_map(reads_of),
            );
            read.into_iter()
                .map(|(name, _)| name)
                .filter(|name| !params.iter().any(|p| p.name == *name))
                .collect()
        }
        _ => Vec::new(),
    }
}

/// The members of a body, by their place in it, as they are put in order.
struct Order {
    /// The members each one reads.
    reads: Vec<Vec<usize>>,
    /// Whether each one is a function.
    called: Vec<bool>,
    /// Those placed, or being placed.
    met: Vec<bool>,
    sequence: Vec<usize>,
}

impl Order {
    /// Places the member `at`, after what it reads if it is a value.
    fn place(&mut self, at: usize) {
        if std::mem::replace(&mut self.met[at], true) {
            return;
        }
        if !self.called[at] {
            self.place_reads(at, &mut Vec::new());
        }
        self.sequence.push(at);
    }

    /// Places what the member `at` reads, and what the functions it calls read.
    /// Those gone `through` already are not gone through again.
    fn place_reads(&mut self, at: usize, through: &mut Vec<usize>) {
        for i in 0..self.reads[at].len() {
            let read = self.reads[at][i];
            self.place(read);
            if self.called[read] && !through.contains(&read) {
                through.push(read);
                self.place_reads(read, through);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{by_reading, declares};

    /// The names of the declarations of a view of `body`, in the order they are made.
    fn made(body: &str) -> String {
        let source = format!("View Main() {{\n{body}\n}}\n");
        let mut parsed = crate::parser::parse(&source);
        assert_eq!(parsed.errors, []);
        let body = &mut parsed.views[0].body;
        by_reading(body);
        let names: Vec<&str> = body
            .iter()
            .map(|m| declares(m).map_or("-", |n| n.as_str()))
            .collect();
        names.join(" ")
    }

    #[test]
    fn a_value_is_made_after_what_it_reads() {
        assert_eq!(
            made("let a = b + c\nvar b = 1\nlet c = d\nvar d = 2"),
            "b d c a"
        );
        assert_eq!(made("let ink = t.ink\ninject Theme as t"), "t ink");
        assert_eq!(made("Text(\"{a}\")\nlet a = 1\nvar b = a"), "- a b");
    }

    /// What a function reads is wanted where a value calls it, and there alone.
    #[test]
    fn a_function_is_made_where_it_is() {
        assert_eq!(
            made(
                "let label = name(3)\nfn name(n: Int) -> Str => \"{before}{n}\"\nlet before = \"no. \""
            ),
            "name before label"
        );
        assert_eq!(made("let act = () => { n = n + 1 }\nvar n = 0"), "act n");
        assert_eq!(
            made("fn up(n: Int) -> Int => n == 0 ? 0 : up(n - 1)\nlet n = up(3)"),
            "up n"
        );
    }

    /// A name that a function takes or a loop gives is not the view's.
    #[test]
    fn a_name_of_its_own_is_no_reading() {
        assert_eq!(
            made("let big = xs.filter(n => n > 2)\nlet n = big.len\nvar xs = [1]"),
            "xs big n"
        );
    }
}
