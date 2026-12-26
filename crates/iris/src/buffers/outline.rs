//! The structure of a file as its language server tells it, as the rows the
//! tree shows under it.

use lsp_types::{DocumentSymbol, DocumentSymbolResponse, SymbolKind};

use crate::source::OutlineRow;

/// The rows of `symbols`, each under the one it is in. A server that gives
/// them with no order of theirs gives none.
pub(super) fn rows(symbols: DocumentSymbolResponse) -> Vec<OutlineRow> {
    let mut out = Vec::new();
    if let DocumentSymbolResponse::Nested(symbols) = symbols {
        under(&symbols, &[], &mut out);
    }
    out
}

fn under(symbols: &[DocumentSymbol], above: &[String], out: &mut Vec<OutlineRow>) {
    // Two of one name (`impl Card` twice) are told apart by how many came
    // before, which holds while lines are written above them.
    let mut seen: Vec<&str> = Vec::new();
    for symbol in symbols {
        let name = symbol.name.as_str();
        let before = seen.iter().filter(|n| **n == name).count();
        seen.push(name);
        let own = if before == 0 {
            name.to_owned()
        } else {
            format!("{name}~{before}")
        };
        let id = match above.last() {
            Some(over) => format!("{over}/{own}"),
            None => own,
        };
        let children = symbol.children.as_deref().unwrap_or_default();
        out.push(OutlineRow {
            id: id.as_str().to_owned(),
            name: name.to_owned(),
            says: String::new(),
            kind: kind_of(symbol.kind).to_owned(),
            depth: i64::try_from(above.len()).unwrap_or(i64::MAX),
            line: i64::from(symbol.selection_range.start.line) + 1,
            last: i64::from(symbol.range.end.line) + 1,
            ancestors: above.to_vec(),
            expandable: !children.is_empty(),
        });
        let mut inside = above.to_vec();
        inside.push(id);
        under(children, &inside, out);
    }
}

/// The word that picks the icon of `kind`.
fn kind_of(kind: SymbolKind) -> &'static str {
    match kind {
        SymbolKind::FUNCTION | SymbolKind::METHOD | SymbolKind::CONSTRUCTOR => "function",
        SymbolKind::STRUCT | SymbolKind::CLASS | SymbolKind::ENUM | SymbolKind::TYPE_PARAMETER => {
            "type"
        }
        SymbolKind::INTERFACE | SymbolKind::OBJECT => "trait",
        SymbolKind::MODULE | SymbolKind::NAMESPACE | SymbolKind::PACKAGE => "module",
        _ => "value",
    }
}

#[cfg(test)]
mod tests {
    use super::rows;
    use serde_json::json;

    #[test]
    fn what_is_inside_something_is_under_it() {
        let place = |a: u32, b: u32| json!({ "start": { "line": a, "character": 0 }, "end": { "line": b, "character": 1 } });
        let new = json!({ "name": "new", "kind": 6, "range": place(4, 6), "selectionRange": place(4, 4) });
        let imp = |a, b, children| {
            json!({ "name": "impl Card", "kind": 19, "range": place(a, b),
                "selectionRange": place(a, a), "children": children })
        };
        let symbols = json!([
            { "name": "Card", "kind": 23, "range": place(0, 2), "selectionRange": place(1, 1) },
            imp(3, 7, json!([new])),
            imp(8, 9, json!([])),
        ]);
        let rows = rows(serde_json::from_value(symbols).unwrap());
        let told: Vec<_> = rows
            .iter()
            .map(|r| {
                (
                    r.id.as_str(),
                    &*r.kind,
                    r.depth,
                    r.line,
                    r.last,
                    r.expandable,
                )
            })
            .collect();
        assert_eq!(
            told,
            [
                ("Card", "type", 0, 2, 3, false),
                ("impl Card", "trait", 0, 4, 8, true),
                ("impl Card/new", "function", 1, 5, 7, false),
                ("impl Card~1", "trait", 0, 9, 10, false),
            ]
        );
        assert_eq!(rows[2].ancestors, ["impl Card"]);
    }
}
