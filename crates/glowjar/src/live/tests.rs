use std::borrow::Cow;

use byard_inspect_protocol::{Element, Span, Tree};

use super::*;

fn element(handle: u32, parent: u32, kind: u32, inst: u32, text: &str) -> Element<'static> {
    Element {
        handle,
        parent,
        kind,
        inst,
        span: Some(Span {
            file: 0,
            start: handle * 10,
            end: handle * 10 + 5,
        }),
        rect: [0.0, 0.0, 10.0, 10.0],
        text: Cow::Owned(text.to_owned()),
        row: None,
    }
}

fn row(of: u32, slot: u32) -> Row {
    Row {
        of: Some(Span {
            file: 0,
            start: of,
            end: of + 1,
        }),
        slot,
    }
}

/// Names: 0 `Column`, 1 `Text`, 2 `ProductList`, 3 `ProductRow`, 4 `Row`.
///
/// ```text
/// Column                       (Main)
///   ProductList (instance 1)
///     Column                   (inst 1)
///       for item 1
///         ProductRow (inst 2)
///           Row                (inst 2)
///             Text "9V"        (inst 2)
///       for item 2
///         ProductRow (inst 3)
///           Row                (inst 3)
/// ```
fn stockroom() -> Mirror {
    let mut rows = [
        element(4, 2, 4, 2, ""),
        element(5, 4, 1, 2, "9V battery"),
        element(6, 2, 4, 3, ""),
    ];
    rows[0].row = Some(row(100, 0));
    rows[2].row = Some(row(100, 1));
    let [first, label, second] = rows;
    let tree = Tree {
        frame: 3,
        window: Some([1100.0, 720.0]),
        names: ["Column", "Text", "ProductList", "ProductRow", "Row"]
            .map(String::from)
            .to_vec(),
        instances: vec![
            Instance {
                id: 1,
                parent: 0,
                view: 2,
                call: None,
            },
            Instance {
                id: 2,
                parent: 1,
                view: 3,
                call: None,
            },
            Instance {
                id: 3,
                parent: 1,
                view: 3,
                call: None,
            },
        ],
        elements: vec![
            element(1, 0, 0, 0, ""),
            element(2, 1, 0, 1, ""),
            first,
            label,
            second,
        ],
        ..Tree::default()
    };
    let mut mirror = Mirror::new();
    mirror.set_tree(tree).unwrap();
    mirror
}

fn outline(rows: &[LiveRow]) -> Vec<String> {
    rows.iter()
        .map(|r| {
            format!(
                "{}{} {}",
                "  ".repeat(usize::try_from(r.depth).unwrap()),
                r.kind,
                r.name
            )
        })
        .collect()
}

#[test]
fn instances_and_for_rows_are_groups_around_what_they_drew() {
    let mut out = Vec::new();
    rows(&stockroom(), &mut out);
    assert_eq!(
        outline(&out),
        [
            "element Column",
            "  view ProductList",
            "    element Column",
            "      row item 1",
            "        view ProductRow",
            "          element Row",
            "            element Text",
            "      row item 2",
            "        view ProductRow",
            "          element Row",
        ]
    );
    let label = out.iter().find(|r| r.name == "Text").unwrap();
    assert_eq!(label.detail, "9V battery");
    assert_eq!(
        label.ancestors,
        ["e1", "v2.0", "e2", "r4.0", "v4.1", "e4"],
        "the ids of every row above it"
    );
    assert_eq!(label.file, 0);
    assert_eq!((label.start, label.end), (50, 55));
    let expandable: Vec<bool> = out.iter().map(|r| r.expandable).collect();
    assert_eq!(
        expandable,
        [true, true, true, true, true, true, false, true, true, false]
    );
}

#[test]
fn content_passed_into_a_view_opens_none_of_its_instances() {
    // Card (instance 1) draws a Column; the Text inside it was written by
    // Main, the caller, as the card's content.
    let tree = Tree {
        frame: 1,
        names: ["Column", "Text", "Card"].map(String::from).to_vec(),
        instances: vec![Instance {
            id: 1,
            parent: 0,
            view: 2,
            call: None,
        }],
        elements: vec![element(1, 0, 0, 1, ""), element(2, 1, 1, 0, "inside")],
        ..Tree::default()
    };
    let mut mirror = Mirror::new();
    mirror.set_tree(tree).unwrap();
    let mut out = Vec::new();
    rows(&mirror, &mut out);
    assert_eq!(
        outline(&out),
        ["view Card", "  element Column", "    element Text"]
    );
}

#[test]
fn a_long_text_is_cut_to_one_line() {
    assert_eq!(cut("two\nlines"), "two lines");
    let long = "x".repeat(200);
    assert_eq!(cut(&long).chars().count(), DETAIL + 1);
    assert!(cut(&long).ends_with('…'));
}

#[test]
fn a_session_sends_only_to_the_app_it_is_attached_to() {
    let sessions = Sessions::new();
    assert!(!sessions.is_attached("stockroom-1"));
    assert_eq!(
        sessions.send("stockroom-1", |id| ClientMessage::Pick { id, on: true }),
        Err("Glowjar is not attached to stockroom-1".to_owned())
    );
}
