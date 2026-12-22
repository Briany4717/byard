use super::*;
use crate::parser::parse;

/// Each highlight as the text it covers and its kind.
fn named(source: &str, highlights: &[Highlight]) -> Vec<(String, Kind)> {
    highlights
        .iter()
        .map(|h| {
            let text = &source[h.span.start as usize..h.span.end as usize];
            (text.to_string(), h.kind)
        })
        .collect()
}

#[test]
fn lexical_colours_keywords_literals_and_comments() {
    let source = "// a counter\nView Main() {\n    var n = 3\n    Text(\"{n}\") #[size: 1.5]\n}\n";
    let found = named(source, &lexical(source));
    assert!(found.contains(&("// a counter".to_string(), Kind::Comment)));
    assert!(found.contains(&("View".to_string(), Kind::Keyword)));
    assert!(found.contains(&("var".to_string(), Kind::Keyword)));
    assert!(found.contains(&("3".to_string(), Kind::Number)));
    assert!(found.contains(&("1.5".to_string(), Kind::Number)));
    assert!(found.contains(&("\"{n}\"".to_string(), Kind::String)));
    assert!(found.contains(&("#[".to_string(), Kind::Operator)));
    // A name that is no keyword is left to the semantic layer.
    assert!(
        !found
            .iter()
            .any(|(text, _)| text == "Main" || text == "Text")
    );
}

#[test]
fn lexical_reads_contextual_keywords_as_keywords() {
    let source = "View Main() {\n    var on = true\n    Text(\"x\")\n}\n";
    let found = named(source, &lexical(source));
    assert!(found.contains(&("true".to_string(), Kind::Keyword)));
    assert!(found.contains(&("on".to_string(), Kind::Keyword)));
}

#[test]
fn lexical_colours_a_file_that_does_not_parse() {
    let source = "View Main( {\n    Text(\"still coloured\")\n";
    let found = named(source, &lexical(source));
    assert!(found.contains(&("\"still coloured\"".to_string(), Kind::String)));
    assert!(found.contains(&("View".to_string(), Kind::Keyword)));
}

#[test]
fn lexical_spans_are_in_source_order() {
    let source = "View Main() {\n    Column #[gap: 8] { Text(\"a\") }\n}\n";
    let spans: Vec<u32> = lexical(source).iter().map(|h| h.span.start).collect();
    assert!(spans.windows(2).all(|w| w[0] <= w[1]), "{spans:?}");
}

#[test]
fn semantic_names_views_elements_attributes_and_events() {
    let source = "View Card(title: Str) {\n    var open = false\n    Column #[gap: 8, tap => open = !open] {\n        Text(title)\n    }\n}\n";
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let highlights = semantic(&parsed, source);
    let found = named(source, &highlights);
    assert!(found.contains(&("Card".to_string(), Kind::Class)));
    assert!(found.contains(&("Column".to_string(), Kind::Class)));
    assert!(found.contains(&("Text".to_string(), Kind::Class)));
    assert!(found.contains(&("gap".to_string(), Kind::Property)));
    assert!(found.contains(&("tap".to_string(), Kind::Event)));
    assert!(found.contains(&("title".to_string(), Kind::Variable)));
    let open = highlights
        .iter()
        .find(|h| &source[h.span.start as usize..h.span.end as usize] == "open")
        .expect("the var's name");
    assert!(open.modifiers.contains(Modifiers::DECLARATION));
    let spans: Vec<u32> = highlights.iter().map(|h| h.span.start).collect();
    assert!(spans.windows(2).all(|w| w[0] <= w[1]), "{spans:?}");
}

#[test]
fn semantic_reaches_inside_an_interpolation() {
    let source = "View Main() {\n    var rows = 2\n    Text(\"{rows} rows\")\n}\n";
    let parsed = parse(source);
    let found = named(source, &semantic(&parsed, source));
    // The string, and inside it the name it reads.
    assert!(
        found.contains(&("\"{rows} rows\"".to_string(), Kind::String)),
        "{found:?}"
    );
    assert!(
        found
            .iter()
            .filter(|(text, kind)| text == "rows" && *kind == Kind::Variable)
            .count()
            >= 2
    );
}

#[test]
fn kinds_are_in_legend_order() {
    for (i, kind) in Kind::ALL.iter().enumerate() {
        assert_eq!(kind.index() as usize, i);
    }
    assert_eq!(Kind::Event.name(), "event");
    assert_eq!(Modifiers::DECLARATION_READONLY.bits(), 3);
}

#[test]
fn semantic_calls_true_false_and_none_keywords() {
    let source = "View Main() {\n    var on = false\n    var x: Int? = none\n    Text(\"x\") #[visible: true]\n}\n";
    let found = named(source, &semantic(&parse(source), source));
    for word in ["false", "none", "true"] {
        assert!(
            found.contains(&(word.to_string(), Kind::Keyword)),
            "{word}: {found:?}"
        );
    }
}
