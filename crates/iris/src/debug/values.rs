//! What the program knows where it is stopped, as a tree that is opened a part
//! at a time.

use std::collections::BTreeSet;

use serde_json::Value;

/// The most rows that are shown.
const MOST: usize = 2000;
/// The longest a value is shown in its row.
const LONGEST: usize = 400;

/// A value, as a row of the tree.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct ValueRow {
    /// What tells it from the others: the names on the way to it.
    pub path: String,
    /// Its name, or the expression that is watched.
    pub name: String,
    /// The value, as the debugger writes it.
    pub value: String,
    /// Its type.
    pub kind: String,
    /// How deep it is in another.
    pub depth: i64,
    /// Whether there is something inside it.
    pub opens: bool,
    /// Whether that is shown.
    pub open: bool,
    /// Whether it is an expression somebody asked for.
    pub watched: bool,
}

impl ValueRow {
    /// The row of an expression with nothing to ask it of.
    pub(super) fn watched(expression: &str) -> Self {
        Self {
            path: format!("={expression}"),
            name: expression.to_owned(),
            watched: true,
            ..Self::default()
        }
    }
}

/// A value, with what is known of what is inside it.
#[derive(Debug, Default)]
pub(super) struct Node {
    name: String,
    value: String,
    kind: String,
    /// What the debugger is asked with for what is inside, or 0.
    pub(super) reference: i64,
    pub(super) inside: Option<Vec<Node>>,
}

impl Node {
    pub(super) fn named(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            ..Self::default()
        }
    }

    /// What `expression` was found to be.
    pub(super) fn evaluated(expression: &str, answer: Result<Value, String>) -> Self {
        let text = |v: &Value, name: &str| cut(v[name].as_str().unwrap_or_default());
        match answer {
            Ok(v) => Self {
                name: expression.to_owned(),
                value: text(&v, "result"),
                kind: short(v["type"].as_str().unwrap_or_default()),
                reference: v["variablesReference"].as_i64().unwrap_or(0),
                inside: None,
            },
            Err(why) => Self {
                name: expression.to_owned(),
                value: cut(why.lines().next().unwrap_or_default()),
                ..Self::default()
            },
        }
    }
}

/// `text` on one line that is not too long.
fn cut(text: &str) -> String {
    let mut out: String = text.chars().take(LONGEST).collect();
    if out.len() < text.len() {
        out.push('…');
    }
    if out.contains('\n') {
        out = out.replace('\n', " ");
    }
    out
}

/// `name` without the folders of what is in it: `Vec<alloc::string::String>`
/// is `Vec<String>`, and a function has the last two of its own.
pub(super) fn short(name: &str) -> String {
    // What the compiler puts at the end to tell two apart.
    let name = match name.rsplit_once("::h") {
        Some((before, end)) if end.len() == 16 && end.bytes().all(|b| b.is_ascii_hexdigit()) => {
            before
        }
        _ => name,
    };
    let mut out = String::with_capacity(name.len());
    // Where the path that is being written began.
    let mut from = 0;
    let mut rest = name;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("::") {
            // One that follows `>` is of a type that is written already.
            if out.ends_with('>') || out.ends_with('}') {
                out.push_str("::");
                from = out.len();
            } else {
                let module = out[from..].chars().next();
                // A closure is told by the function it is in.
                let kept = after.starts_with('{');
                if !kept && module.is_some_and(|c| c.is_lowercase() || c == '_') {
                    out.truncate(from);
                } else {
                    out.push_str("::");
                    from = out.len();
                }
            }
            rest = after;
            continue;
        }
        out.push(c);
        if !(c.is_alphanumeric() || c == '_') {
            from = out.len();
        }
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// The values of an answer to `variables`.
pub(super) fn nodes(answer: Result<Value, String>) -> Vec<Node> {
    let answer = answer.unwrap_or_default();
    let all = answer["variables"].as_array().into_iter().flatten();
    all.filter_map(|v| {
        let name = v["name"].as_str()?;
        // The bytes under a value that is shown as it is written.
        if name == "[raw]" {
            return None;
        }
        Some(Node {
            name: name.to_owned(),
            value: cut(v["value"].as_str().unwrap_or_default()),
            kind: short(v["type"].as_str().unwrap_or_default()),
            reference: v["variablesReference"].as_i64().unwrap_or(0),
            inside: None,
        })
    })
    .collect()
}

/// What to ask for in place of `inside`, when that is only the way to what a
/// pointer is to: `*deck`, or gdb's `value`.
pub(super) fn only_step(inside: &[Node]) -> Option<i64> {
    let [one] = inside else {
        return None;
    };
    let is_step = one.name == "value" || one.name.starts_with('*');
    (is_step && one.reference > 0).then_some(one.reference)
}

fn under(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_owned()
    } else {
        format!("{path}\u{1f}{name}")
    }
}

/// Which of `nodes`, that are inside the value at `path`, were open the last
/// time, with what they are asked for with.
pub(super) fn to_open(nodes: &[Node], path: &str, open: &BTreeSet<String>) -> Vec<(String, i64)> {
    let nodes = nodes.iter().filter(|n| n.reference > 0);
    nodes
        .map(|n| (under(path, &n.name), n.reference))
        .filter(|(path, _)| open.contains(path))
        .collect()
}

/// The value at `path`, of those that are watched and those of the call.
pub(super) fn at<'a>(
    watched: &'a mut [Node],
    locals: &'a mut [Node],
    path: &str,
) -> Option<&'a mut Node> {
    let (first, rest) = path
        .split_once('\u{1f}')
        .map_or((path, None), |(first, rest)| (first, Some(rest)));
    let mut node = match first.strip_prefix('=') {
        Some(expression) => watched.iter_mut().find(|n| n.name == expression)?,
        None => locals.iter_mut().find(|n| n.name == first)?,
    };
    for name in rest.into_iter().flat_map(|r| r.split('\u{1f}')) {
        node = node.inside.as_mut()?.iter_mut().find(|n| n.name == name)?;
    }
    Some(node)
}

/// The rows of the tree.
pub(super) fn rows(
    watched: &[Node],
    locals: &[Node],
    open: &BTreeSet<String>,
    to: &mut Vec<ValueRow>,
) {
    for node in watched {
        row(node, format!("={}", node.name), 0, open, to);
        if let Some(row) = to.iter_mut().rev().find(|r| r.depth == 0) {
            row.watched = true;
        }
    }
    for node in locals {
        row(node, node.name.as_str().to_owned(), 0, open, to);
    }
}

fn row(node: &Node, path: String, depth: i64, open: &BTreeSet<String>, to: &mut Vec<ValueRow>) {
    if to.len() >= MOST {
        return;
    }
    let opens = node.reference > 0;
    let is_open = opens && open.contains(&path);
    let inside = node.inside.iter().flatten().filter(|_| is_open);
    let at = to.len();
    to.push(ValueRow {
        name: node.name.as_str().to_owned(),
        value: node.value.as_str().to_owned(),
        kind: node.kind.as_str().to_owned(),
        depth,
        opens,
        open: is_open,
        ..ValueRow::default()
    });
    for n in inside {
        row(n, under(&path, &n.name), depth + 1, open, to);
    }
    to[at].path = path;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_name_loses_its_folders() {
        for (name, is) in [
            (
                "alloc::vec::Vec<alloc::string::String, alloc::alloc::Global>",
                "Vec<String, Global>",
            ),
            ("app::card", "card"),
            ("app::tests::bad::h0123456789abcdef", "bad"),
            ("app::Deck::draw", "Deck::draw"),
            (
                "<app::Deck as core::fmt::Debug>::fmt",
                "<Deck as Debug>::fmt",
            ),
            ("app::main::{{closure}}", "main::{{closure}}"),
            ("&mut [u8]", "&mut [u8]"),
            ("i32", "i32"),
        ] {
            assert_eq!(short(name), is, "{name}");
        }
    }

    #[test]
    fn what_was_open_is_found_again() {
        let answer = |vars: Value| nodes(Ok(json!({ "variables": vars })));
        let mut locals = answer(json!([
            { "name": "deck", "value": "Deck", "type": "app::Deck", "variablesReference": 3 },
            { "name": "[raw]", "value": "", "variablesReference": 9 },
            { "name": "n", "value": "2", "type": "i32", "variablesReference": 0 },
        ]));
        let mut watched = vec![Node::evaluated("n + 1", Err("no such\nthing".to_owned()))];
        let open: BTreeSet<String> = ["deck".to_owned(), "deck\u{1f}cards".to_owned()].into();
        assert_eq!(to_open(&locals, "", &open), [("deck".to_owned(), 3)]);
        at(&mut watched, &mut locals, "deck").unwrap().inside = Some(answer(json!([
            { "name": "cards", "value": "size=0", "type": "Vec<Card>", "variablesReference": 4 },
        ])));
        let mut shown = Vec::new();
        rows(&watched, &locals, &open, &mut shown);
        let told: Vec<_> = shown
            .iter()
            .map(|r| (&*r.name, &*r.value, r.depth, r.open, r.watched))
            .collect();
        assert_eq!(
            told,
            [
                ("n + 1", "no such", 0, false, true),
                ("deck", "Deck", 0, true, false),
                ("cards", "size=0", 1, true, false),
                ("n", "2", 0, false, false),
            ]
        );
        assert!(at(&mut watched, &mut locals, &shown[2].path).is_some());
        assert!(at(&mut watched, &mut locals, "deck\u{1f}none").is_none());

        let one = |name: &str, reference: i64| {
            answer(json!([{ "name": name, "value": "", "variablesReference": reference }]))
        };
        assert_eq!(only_step(&one("value", 7)), Some(7));
        assert_eq!(only_step(&one("*deck", 7)), Some(7));
        assert_eq!(only_step(&one("value", 0)), None);
        assert_eq!(only_step(&one("cards", 7)), None);
        assert_eq!(only_step(&locals), None);
    }
}
