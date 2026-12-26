use std::fmt::Write as _;

use super::*;

fn of(file: &str) -> Arc<Language> {
    Languages::default().of(file.as_ref())
}

fn byld() -> Arc<Language> {
    of("a.byd")
}

fn line_text(line: &CodeLine) -> String {
    line.runs.iter().map(|r| r.text.as_str()).collect()
}

fn kind_of<'a>(line: &'a CodeLine, text: &str) -> &'a str {
    line.runs
        .iter()
        .find(|r| r.text.trim() == text)
        .map_or("missing", |r| r.kind.as_str())
}

const CARD: &str = "// A card.\nView Card(title: Str) {\n    var open = false\n    Column #[gap: 8] {\n        Text(\"{title}!\") #[tap => open = true]\n    }\n}\n";

#[test]
fn every_line_keeps_its_text() {
    let source = build(CARD, &byld());
    let lines: Vec<String> = source.lines.iter().map(line_text).collect();
    let expected: Vec<&str> = CARD.lines().collect();
    assert_eq!(lines, expected);
    assert_eq!(source.lines[0].number, 1);
    assert_eq!(source.lines.len(), 7);
}

#[test]
fn byld_is_coloured_by_the_compiler() {
    let source = build(CARD, &byld());
    assert_eq!(source.lines[0].runs[0].kind, "comment");
    let view = &source.lines[1];
    assert_eq!(view.runs[0].kind, "keyword");
    assert!(
        view.runs
            .iter()
            .any(|r| r.text == "Card" && r.kind == "class")
    );
    let var = &source.lines[2];
    assert_eq!(kind_of(var, "false"), "keyword");
    let column = &source.lines[3];
    assert!(
        column
            .runs
            .iter()
            .any(|r| r.text.contains("Column") && r.kind == "class")
    );
    assert!(
        column
            .runs
            .iter()
            .any(|r| r.text.contains("gap") && r.kind == "property")
    );
    assert!(
        column
            .runs
            .iter()
            .any(|r| r.text.contains('8') && r.kind == "number")
    );
    let text = &source.lines[4];
    assert!(
        text.runs
            .iter()
            .any(|r| r.text.contains("tap") && r.kind == "event")
    );
}

#[test]
fn a_name_inside_an_interpolation_is_not_coloured_as_the_string() {
    let source = build(CARD, &byld());
    let text = &source.lines[4];
    assert!(
        text.runs
            .iter()
            .any(|r| r.text == "title" && r.kind == "variable")
    );
    assert!(
        text.runs
            .iter()
            .any(|r| r.text.starts_with("\"{") && r.kind == "string")
    );
}

#[test]
fn each_line_knows_its_view_and_element() {
    let source = build(CARD, &byld());
    assert_eq!(source.lines[0].view, "");
    assert_eq!(source.lines[2].view, "Card");
    assert_eq!(source.lines[2].element, "");
    assert_eq!(source.lines[3].element, "Column");
    assert_eq!(source.lines[4].element, "Text");
}

#[test]
fn the_outline_is_the_element_tree() {
    let source = build(CARD, &byld());
    let rows: Vec<(&str, &str, i64)> = source
        .outline
        .iter()
        .map(|r| (r.name.as_str(), r.kind.as_str(), r.depth))
        .collect();
    assert_eq!(
        rows,
        [
            ("Card", "view", 0),
            ("open", "state", 1),
            ("Column", "element", 1),
            ("Text", "element", 2),
        ]
    );
    assert!(source.outline[0].expandable);
    assert!(source.outline[2].expandable);
    assert!(!source.outline[3].expandable);
    assert_eq!(source.outline[3].line, 5);
    assert_eq!((source.outline[2].line, source.outline[2].last), (4, 6));
    assert_eq!(source.outline[3].says, "{title}!");
    assert_eq!(source.outline[3].ancestors, ["Card", "Card/1"]);
}

#[test]
fn a_preview_at_the_start_of_a_line_is_marked() {
    let text =
        "View Card() {}\n\npreview \"Card, dark\" {\n    Card()\n}\n// preview \"not one\"\n";
    let source = build(text, &byld());
    let marked: Vec<(i64, &str)> = source
        .lines
        .iter()
        .filter(|l| !l.preview.is_empty())
        .map(|l| (l.number, l.preview.as_str()))
        .collect();
    assert_eq!(marked, [(3, "Card, dark")]);
}

#[test]
fn tabs_become_spaces_to_the_next_stop() {
    let source = build("a\tb\n\tc\n", &of("a.txt"));
    assert_eq!(line_text(&source.lines[0]), "a   b");
    assert_eq!(line_text(&source.lines[1]), "    c");
    assert_eq!(source.lines[0].runs[0].kind, "plain");
}

#[test]
fn a_file_in_no_language_is_plain() {
    let source = build("[project]\nname = \"x\"\n", &of("a.txt"));
    assert!(
        source
            .lines
            .iter()
            .flat_map(|l| &l.runs)
            .all(|r| r.kind == "plain")
    );
    assert_eq!(source.outline, []);
    assert_eq!(source.language, "Text");
}

#[test]
fn line_endings_and_indentation_are_read_from_the_file() {
    assert_eq!(build("a\r\nb\r\n", &of("a.txt")).line_ending, "CRLF");
    assert_eq!(build("a\nb\n", &of("a.txt")).line_ending, "LF");
    assert_eq!(build(CARD, &byld()).indent, "4 spaces");
    assert_eq!(
        build("a {\n  b {\n    c\n  }\n}\n", &of("a.txt")).indent,
        "2 spaces"
    );
    assert_eq!(build("a {\n\tb\n\tc\n}\n", &of("a.txt")).indent, "Tab");
    assert_eq!(build("flat\n", &of("a.txt")).indent, "4 spaces");
}

#[test]
fn a_crlf_line_drops_its_carriage_return() {
    let source = build("View A() {}\r\n", &byld());
    assert_eq!(line_text(&source.lines[0]), "View A() {}");
    assert_eq!(source.lines.len(), 1);
}

#[test]
fn a_file_that_does_not_parse_is_still_coloured() {
    let source = build("View A( {\n    var x = 1\n", &byld());
    assert_eq!(source.lines[0].runs[0].kind, "keyword");
    assert_eq!(kind_of(&source.lines[1], "1"), "number");
}

#[test]
fn read_refuses_what_is_not_text() {
    let dir = std::env::temp_dir().join(format!("iris-source-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let binary = dir.join("x.png");
    std::fs::write(&binary, [0x89, b'P', b'N', b'G', 0, 0xFF]).unwrap();
    let read = |path: &std::path::Path| super::read(path, &Languages::default());
    assert_eq!(read(&binary), Err(SourceError::NotText));
    let missing = read(&dir.join("missing.byd")).unwrap_err();
    assert!(matches!(missing, SourceError::Unreadable(_)));
    let ok = dir.join("a.byd");
    std::fs::write(&ok, "View A() {}\n").unwrap();
    assert_eq!(read(&ok).unwrap().language, "byld");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_scope_of_a_line_follows_siblings_and_a_second_view() {
    let text = "View A() {\n    Column {\n        Row {\n            Text(\"a\")\n        }\n        Text(\"b\")\n    }\n}\n\nView B() {\n    Box {}\n}\n";
    let source = build(text, &byld());
    let at = |n: usize| {
        let line = &source.lines[n - 1];
        (line.view.as_str(), line.element.as_str())
    };
    assert_eq!(at(1), ("A", ""));
    assert_eq!(at(3), ("A", "Row"));
    assert_eq!(at(4), ("A", "Text"));
    assert_eq!(at(6), ("A", "Text"));
    // The closing brace of Column is still Column's.
    assert_eq!(at(7), ("A", "Column"));
    assert_eq!(at(9), ("", ""));
    assert_eq!(at(11), ("B", "Box"));
}

#[test]
fn rows_under_one_parent_after_a_deep_sibling_are_still_its_children() {
    let text = "View A() {\n    Column {\n        Row {\n            Text(\"a\")\n        }\n        Text(\"b\")\n    }\n}\n";
    let source = build(text, &byld());
    let column = source.outline.iter().find(|r| r.name == "Column").unwrap();
    let row = source.outline.iter().find(|r| r.name == "Row").unwrap();
    assert!(column.expandable && row.expandable);
    let b = source
        .outline
        .iter()
        .rev()
        .find(|r| r.name == "Text")
        .unwrap();
    assert_eq!(b.depth, 2);
    assert_eq!(b.ancestors.last(), Some(&column.id));
    assert!(!b.expandable);
}

#[test]
fn a_large_file_is_built_line_for_line() {
    let mut text = String::from("View Big() {\n    Column {\n");
    for i in 0..20_000 {
        writeln!(text, "        Text(\"{i}\") #[p: 4]").unwrap();
    }
    text.push_str("    }\n}\n");
    let source = build(&text, &byld());
    assert_eq!(source.lines.len(), 20_004);
    assert_eq!(source.lines[10_002].element, "Text");
    assert_eq!(source.outline.len(), 20_002);
}
