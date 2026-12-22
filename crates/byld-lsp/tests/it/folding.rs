//! `textDocument/foldingRange` over the protocol: every view and every
//! children block of `examples/inventory/src/products.byd` folds.

use std::path::Path;

use byard_compiler::parser::ast::Member;
use byard_compiler::parser::parse;
use serde_json::json;

use crate::client::{Client, uri};

/// The line of byte `offset` of `text`, from 0.
fn line_of(text: &str, offset: u32) -> u64 {
    text[..offset as usize].matches('\n').count() as u64
}

/// The lines each block of `members` spans, from its first line to the line
/// of its closing brace: elements with children, and `style` blocks.
fn blocks(text: &str, members: &[Member], out: &mut Vec<(u64, u64)>) {
    for member in members {
        match member {
            Member::Element(el) => {
                if !el.children.is_empty() {
                    out.push((line_of(text, el.span.start), line_of(text, el.span.end - 1)));
                }
                blocks(text, &el.children, out);
                for slot in el.slot_members() {
                    blocks(text, slot, out);
                }
            }
            Member::Style { span, .. } => {
                out.push((line_of(text, span.start), line_of(text, span.end - 1)));
            }
            Member::When { then, els, .. } => {
                blocks(text, then, out);
                if let Some(els) = els {
                    blocks(text, els, out);
                }
            }
            Member::For { body, .. } | Member::Route { body, .. } => blocks(text, body, out),
            Member::Match { arms, .. } => {
                for arm in arms {
                    blocks(text, &arm.body, out);
                }
            }
            _ => {}
        }
    }
}

#[test]
fn every_view_and_children_block_of_products_folds() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/inventory/src/products.byd")
        .canonicalize()
        .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let parsed = parse(&text);
    assert_eq!(parsed.errors.len(), 0);
    let mut expected = Vec::new();
    for view in &parsed.views {
        expected.push((
            line_of(&text, view.span.start),
            line_of(&text, view.span.end - 1),
        ));
        blocks(&text, &view.body, &mut expected);
    }
    // One line long blocks do not fold.
    expected.retain(|(first, last)| *last > first + 1);
    assert!(expected.len() > 10, "{expected:?}");

    let mut client = Client::start(false);
    client.open(&path, &text);
    let ranges = client.request(
        "textDocument/foldingRange",
        json!({ "textDocument": { "uri": uri(&path) } }),
    );
    let ranges: Vec<(u64, u64)> = ranges
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["startLine"].as_u64().unwrap(),
                r["endLine"].as_u64().unwrap(),
            )
        })
        .collect();
    for (first, last) in expected {
        // Folded from a line of its head down to the line above its brace.
        assert!(
            ranges
                .iter()
                .any(|(start, end)| *end == last - 1 && (first..last).contains(start)),
            "the block on lines {first} to {last} does not fold: {ranges:?}"
        );
    }
}
