use std::path::Path;
use std::sync::Arc;

use byard_compiler::code::highlight::kind_of as kind;

use super::{Language, Languages, SHIPPED};

fn of(file: &str) -> Arc<Language> {
    Languages::default().of(Path::new(file))
}

/// The pieces of `text` that have a colour, each with its kind.
fn painted(file: &str, text: &str) -> Vec<String> {
    let styles = of(file).paint(text);
    let mut out: Vec<(u8, String)> = Vec::new();
    let mut last = 0;
    for (at, c) in text.char_indices() {
        let style = styles[at];
        match out.last_mut() {
            Some((s, piece)) if *s == style && style == last => piece.push(c),
            _ if style != 0 => out.push((style, c.to_string())),
            _ => {}
        }
        last = style;
    }
    out.into_iter()
        .map(|(style, piece)| format!("{:?} {piece}", kind(style).unwrap()))
        .collect()
}

#[test]
fn what_is_shipped_reads_and_each_file_has_its_language() {
    let mut names = Vec::new();
    for text in SHIPPED {
        let read = Language::read(text).unwrap_or_else(|e| panic!("{e} in\n{text}"));
        assert!(!read.extensions.is_empty(), "{}", read.name);
        names.push(read.name);
    }
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), SHIPPED.len());
    for (file, name) in [
        ("/p/src/main.byd", "byld"),
        ("/p/src/main.rs", "Rust"),
        ("/p/Cargo.lock", "TOML"),
        ("/p/README.MD", "Markdown"),
        ("/p/.zshrc", "Shell"),
        ("/p/LICENSE", "Text"),
    ] {
        assert_eq!(of(file).name, name, "{file}");
    }
    assert!(of("LICENSE").highlighter().is_none());
}

#[test]
fn rust_is_coloured() {
    assert_eq!(
        painted("a.rs", "pub fn run<'a>(n: u8) -> Vec<char> { // go"),
        [
            "Keyword pub",
            "Keyword fn",
            "Function run",
            "Keyword 'a",
            "Type u8",
            "Type Vec",
            "Type char",
            "Comment // go"
        ]
    );
    assert_eq!(
        painted(
            "a.rs",
            r##"#[test] let s = format!("a \" // {n}", 'x', '\n', r#"b"c"#, 0xFF_u8, 1.5);"##
        ),
        [
            "Event #[test]",
            "Keyword let",
            "Function format!",
            r#"String "a \" // {n}""#,
            "String 'x'",
            r"String '\n'",
            r##"String r#"b"c"#"##,
            "Number 0xFF_u8",
            "Number 1.5",
        ]
    );
}

#[test]
fn what_goes_over_lines_ends_where_it_does() {
    assert_eq!(
        painted("a.rs", "/* a /* b */\nc */ let x = \"one\ntwo\" + 1;"),
        [
            "Comment /* a /* b */",
            "Comment c */",
            "Keyword let",
            "String \"one",
            "String two\"",
            "Number 1",
        ]
    );
    assert_eq!(
        painted("a.py", "x = \"\"\"a\n\"b\"\n\"\"\" # c"),
        [
            "String \"\"\"a",
            "String \"b\"",
            "String \"\"\"",
            "Comment # c"
        ]
    );
    // One that does not go over lines ends with its own.
    assert_eq!(
        painted("a.js", "let a = 'b\nlet c"),
        ["Keyword let", "String 'b", "Keyword let"]
    );
}

#[test]
fn others_are_coloured() {
    assert_eq!(
        painted("a.toml", "[a.b] # c\nkey-1 = \"v\"\non = true"),
        [
            "Type [a.b]",
            "Comment # c",
            "Property key-1",
            "String \"v\"",
            "Property on",
            "Number true"
        ]
    );
    assert_eq!(
        painted("a.json", r#"{ "a\"b": [1, "c", null] }"#),
        [
            r#"Property "a\"b""#,
            "Number 1",
            "String \"c\"",
            "Number null"
        ]
    );
    assert_eq!(
        painted(
            "a.md",
            "# Title\ntext `code` **bold**\n```\nlet # x\n```\n- one"
        ),
        [
            "Keyword # Title",
            "String `code`",
            "Type **bold**",
            "String ```",
            "String let # x",
            "String ```",
            "Operator - ",
        ]
    );
    assert_eq!(
        painted("a.sql", "SELECT count(*) FROM t -- all"),
        [
            "Keyword SELECT",
            "Function count",
            "Keyword FROM",
            "Comment -- all"
        ]
    );
    assert_eq!(
        painted("a.html", "<a href=\"x\">b &amp; c</a>"),
        [
            "Keyword <a",
            "Property href",
            "String \"x\"",
            "Keyword >",
            "Number &amp;",
            "Keyword </a>"
        ]
    );
    assert_eq!(
        painted("a.sh", "echo ${A#b} \"$1\" # c"),
        ["Variable ${A#b}", "String \"$1\"", "Comment # c"]
    );
}

#[test]
fn a_language_that_is_brought_comes_first_and_what_is_wrong_is_said() {
    let all = Languages::default();
    let lox = Language::read(
        "name = \"Lox\"\nextensions = [\"lox\", \"rs\"]\ncomment = \"//\"\nkeywords = \"fun\"",
    );
    all.plug(vec![Arc::new(lox.unwrap())]);
    assert_eq!(all.of(Path::new("a.lox")).name, "Lox");
    assert_eq!(all.of(Path::new("a.rs")).name, "Lox");
    all.plug(Vec::new());
    assert_eq!(all.of(Path::new("a.rs")).name, "Rust");

    let said = |text: &str| Language::read(text).unwrap_err();
    assert!(said("name = \"\"").contains("name is empty"));
    assert!(said("name = \"A\"\nx = 1").contains("unknown field `x`"));
    let pattern = |color: &str, like: &str| {
        said(&format!(
            "name = \"A\"\n[[patterns]]\ncolor = \"{color}\"\nlike = \"{like}\""
        ))
    };
    assert_eq!(pattern("pink", "a"), "no colour is \"pink\"");
    assert!(pattern("type", "(").starts_with("\"(\": "));
}
