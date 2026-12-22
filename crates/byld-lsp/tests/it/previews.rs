//! Previews in the editor (RFC-0077 §7): a file with previews checks clean,
//! the outline lists each by its address with its answers, a preview folds,
//! hover tells what a preview and an `answer` are, completion offers the
//! controllers, a capability's methods and a preview's options, a preview's
//! call is a reference of the view it draws, its words are coloured, and
//! formatting lays it out.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::client::{Client, code, is_error, position, uri};

const SOURCE: &str = "/// A label in a box.
View Tile(label: Str) {
    inject Feed as feed
    var n = 0
    on mount => { feed.count() ok c => { n = c } }
    Text(\"{label} {n}\")
}

preview \"busy\" #[size: (200, 80), scheme: dark] {
    answer Feed.count() after 300 => ok(12)
    answer Http.get(_) => err({ kind: \"connect\", message: \"offline\" })
    Tile(label: \"Orders\")
}
";

fn file(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("byld-lsp-preview-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap().join("main.byd")
}

/// `text` opened as `tag`'s file, and the answer to `method` at the byte
/// `offset` of it.
fn ask(tag: &str, text: &str, method: &str, offset: usize) -> Value {
    let path = file(tag);
    let mut client = Client::start(false);
    client.open(&path, text);
    client.request(
        method,
        json!({
            "textDocument": { "uri": uri(&path) },
            "position": position(text, offset)
        }),
    )
}

fn hover_at(tag: &str, text: &str, offset: usize) -> String {
    ask(tag, text, "textDocument/hover", offset)["contents"]["value"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn labels(completion: &Value) -> Vec<String> {
    completion
        .as_array()
        .unwrap_or_else(|| panic!("no list of completions: {completion}"))
        .iter()
        .map(|item| item["label"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_file_with_a_preview_checks_clean() {
    let path = file("clean");
    let mut client = Client::start(false);
    client.open(&path, SOURCE);
    // `Feed` is a controller of the app's Rust side, which a lone file cannot
    // see: that is a warning, and the only thing said.
    let diagnostics = client.next_diagnostics(&path);
    let errors: Vec<&Value> = diagnostics
        .iter()
        .filter(|d| is_error(d) || code(d) != Some("UncheckableInject"))
        .collect();
    assert_eq!(errors.len(), 0, "{diagnostics:#?}");
}

#[test]
fn an_error_in_a_preview_is_shown_where_it_is_written() {
    let path = file("error");
    let text = SOURCE.replace("scheme: dark", "scheme: blue");
    let mut client = Client::start(false);
    client.open(&path, &text);
    let diagnostics = client.next_diagnostics(&path);
    assert!(
        diagnostics
            .iter()
            .any(|d| code(d) == Some("InvalidPreviewAttribute")
                && d["range"]["start"]["line"] == json!(8)),
        "{diagnostics:#?}"
    );
}

#[test]
fn the_outline_lists_a_preview_by_its_address_with_its_answers() {
    let path = file("outline");
    let mut client = Client::start(false);
    client.open(&path, SOURCE);
    let symbols = client.request(
        "textDocument/documentSymbol",
        json!({ "textDocument": { "uri": uri(&path) } }),
    );
    let preview = symbols
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == json!("Tile/busy"))
        .unwrap_or_else(|| panic!("no preview in the outline: {symbols:#}"));
    assert_eq!(preview["range"]["start"]["line"], json!(8));
    assert_eq!(preview["range"]["end"]["line"], json!(12));
    assert_eq!(preview["selectionRange"]["start"]["line"], json!(8));
    let answers: Vec<&str> = preview["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(answers, ["answer Feed.count", "answer Http.get"]);
}

#[test]
fn a_preview_folds_to_its_closing_line() {
    let path = file("fold");
    let mut client = Client::start(false);
    client.open(&path, SOURCE);
    let ranges = client.request(
        "textDocument/foldingRange",
        json!({ "textDocument": { "uri": uri(&path) } }),
    );
    assert!(
        ranges
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["startLine"] == json!(8) && r["endLine"] == json!(11)),
        "{ranges:#}"
    );
}

#[test]
fn hover_tells_the_preview_its_view_and_an_answer() {
    let at = |needle: &str| SOURCE.find(needle).unwrap() + 1;

    let text = hover_at("hover-name", SOURCE, at("\"busy\""));
    assert!(text.contains("The preview `Tile/busy`"), "{text}");
    assert!(text.contains("#[size: (200, 80), scheme: dark]"), "{text}");

    let text = hover_at("hover-view", SOURCE, at("Tile(label: \"Orders\")"));
    assert!(text.contains("A label in a box."), "{text}");

    let text = hover_at("hover-answer", SOURCE, at("Http.get"));
    assert!(text.contains("answer Http.get"), "{text}");
    assert!(text.contains("does not run"), "{text}");
    assert!(text.contains("`get`, `post`, `request`"), "{text}");
}

#[test]
fn completion_after_answer_offers_the_controllers() {
    let text = SOURCE.replace("    answer Http.get", "    answer \n    answer Http.get");
    let offset = text.find("answer \n").unwrap() + "answer ".len();
    let found = labels(&ask(
        "complete-controller",
        &text,
        "textDocument/completion",
        offset,
    ));
    assert_eq!(found, ["Feed", "Http", "Json", "Store", "System"]);
}

#[test]
fn completion_after_a_capabilitys_dot_offers_its_methods() {
    let text = SOURCE.replace(
        "    answer Http.get",
        "    answer Store.\n    answer Http.get",
    );
    let offset = text.find("Store.").unwrap() + "Store.".len();
    let found = labels(&ask(
        "complete-method",
        &text,
        "textDocument/completion",
        offset,
    ));
    assert_eq!(found, ["get", "set", "remove", "keys"]);

    // An app's own controller is written in Rust: nothing is known after
    // its dot.
    let text = SOURCE.replace("Feed.count() after", "Feed.co");
    let offset = text.find("Feed.co").unwrap() + "Feed.co".len();
    let found = labels(&ask(
        "complete-app-method",
        &text,
        "textDocument/completion",
        offset,
    ));
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn completion_in_a_previews_options_offers_size_and_scheme() {
    let text = SOURCE.replace("#[size: (200, 80), scheme: dark]", "#[s");
    let offset = text.find("#[s").unwrap() + "#[s".len();
    let found = labels(&ask(
        "complete-options",
        &text,
        "textDocument/completion",
        offset,
    ));
    assert_eq!(found, ["size", "scheme"]);
}

#[test]
fn completion_in_a_previews_body_offers_answer() {
    let text = SOURCE.replace(
        "    Tile(label: \"Orders\")",
        "    \n    Tile(label: \"Orders\")",
    );
    let offset = text.find("    \n    Tile(label").unwrap() + 4;
    let found = labels(&ask(
        "complete-body",
        &text,
        "textDocument/completion",
        offset,
    ));
    assert!(found.iter().any(|l| l == "answer"), "{found:?}");
    assert!(found.iter().any(|l| l == "Tile"), "{found:?}");
}

#[test]
fn signature_help_shows_the_previewed_views_parameters() {
    let text = SOURCE.replace("Tile(label: \"Orders\")", "Tile(");
    let offset = text.rfind("Tile(").unwrap() + "Tile(".len();
    let help = ask("signature", &text, "textDocument/signatureHelp", offset);
    assert_eq!(help["signatures"][0]["label"], json!("Tile(label: Str)"));
}

/// A preview is shown the way a file of a project is, so the parsing of a
/// whole example keeps its previews.
#[test]
fn the_inventory_parts_outline_lists_their_previews() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/inventory/src/parts.byd")
        .canonicalize()
        .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let mut client = Client::start(false);
    client.open(&path, &text);
    let symbols = client.request(
        "textDocument/documentSymbol",
        json!({ "textDocument": { "uri": uri(&path) } }),
    );
    let previews: Vec<&str> = symbols
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["detail"] == json!("Preview"))
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        previews,
        [
            "Tile/stock value",
            "Tile/out of stock, dark",
            "Pill/out",
            "Pill/low, dark",
            "Chip/off",
            "Chip/on, dark"
        ]
    );
}

#[test]
fn a_previews_call_is_a_reference_of_its_view() {
    let path = file("references");
    let mut client = Client::start(false);
    client.open(&path, SOURCE);
    let at = position(SOURCE, SOURCE.find("Tile(label: Str)").unwrap());
    let refs = client.request(
        "textDocument/references",
        json!({
            "textDocument": { "uri": uri(&path) },
            "position": at,
            "context": { "includeDeclaration": false }
        }),
    );
    let lines: Vec<&Value> = refs
        .as_array()
        .unwrap_or_else(|| panic!("no references: {refs:#}"))
        .iter()
        .map(|r| &r["range"]["start"]["line"])
        .collect();
    assert_eq!(lines, [&json!(11)], "{refs:#}");
}

/// The decoded semantic tokens of `text`: line, column, length and type.
fn tokens_of(tag: &str, text: &str) -> Vec<(u64, u64, u64, u64)> {
    let path = file(tag);
    let mut client = Client::start(false);
    client.open(&path, text);
    let result = client.request(
        "textDocument/semanticTokens/full",
        json!({ "textDocument": { "uri": uri(&path) } }),
    );
    let data: Vec<u64> = result["data"]
        .as_array()
        .unwrap_or_else(|| panic!("no tokens: {result:#}"))
        .iter()
        .map(|n| n.as_u64().unwrap())
        .collect();
    let (mut line, mut col) = (0, 0);
    data.chunks(5)
        .map(|t| {
            if t[0] > 0 {
                col = 0;
            }
            line += t[0];
            col += t[1];
            (line, col, t[2], t[3])
        })
        .collect()
}

#[test]
fn a_previews_words_are_coloured() {
    const KEYWORD: u64 = 0;
    const FUNCTION: u64 = 2;
    const CLASS: u64 = 9;
    let tokens = tokens_of("tokens", SOURCE);
    let has = |line: u64, col: u64, len: u64, kind: u64| tokens.contains(&(line, col, len, kind));
    assert!(has(8, 0, 7, KEYWORD), "preview: {tokens:?}");
    assert!(has(9, 4, 6, KEYWORD), "answer: {tokens:?}");
    assert!(has(9, 11, 4, CLASS), "Feed: {tokens:?}");
    assert!(has(9, 16, 5, FUNCTION), "count: {tokens:?}");
    assert!(has(9, 24, 5, KEYWORD), "after: {tokens:?}");
    assert!(has(9, 37, 2, KEYWORD), "ok: {tokens:?}");
    assert!(has(10, 26, 3, KEYWORD), "err: {tokens:?}");
    assert!(has(11, 4, 4, CLASS), "the call: {tokens:?}");

    let stream = "View M() { Text(\"a\") }\npreview \"s\" {\n    \
                  answer Feed.ticks() => items([1, 2]) every 100\n    M()\n}\n";
    let tokens = tokens_of("stream", stream);
    let has = |line: u64, col: u64, len: u64, kind: u64| tokens.contains(&(line, col, len, kind));
    assert!(has(2, 27, 5, KEYWORD), "items: {tokens:?}");
    assert!(has(2, 41, 5, KEYWORD), "every: {tokens:?}");
}

#[test]
fn formatting_lays_a_preview_out() {
    let text = "View M() { Text(\"a\") }\n\npreview   \"p\"#[size:(10,20)]{\nanswer Http.get( _ )=>ok(1)\nM()}\n";
    let path = file("format");
    let mut client = Client::start(false);
    client.open(&path, text);
    let edits = client.request(
        "textDocument/formatting",
        json!({
            "textDocument": { "uri": uri(&path) },
            "options": { "tabSize": 4, "insertSpaces": true }
        }),
    );
    let edits = edits
        .as_array()
        .unwrap_or_else(|| panic!("no edits: {edits:#}"));
    assert_ne!(edits.len(), 0, "nothing to format");
    let mut out = text.to_string();
    // The edits do not overlap: made from the last, each range is where it
    // was in the text sent.
    let mut sorted: Vec<&Value> = edits.iter().collect();
    sorted.sort_by_key(|e| {
        (
            e["range"]["start"]["line"].as_u64(),
            e["range"]["start"]["character"].as_u64(),
        )
    });
    for edit in sorted.iter().rev() {
        let offset = |p: &Value| {
            let line = usize::try_from(p["line"].as_u64().unwrap()).unwrap();
            let character = usize::try_from(p["character"].as_u64().unwrap()).unwrap();
            out.split_inclusive('\n')
                .take(line)
                .map(str::len)
                .sum::<usize>()
                + character
        };
        let (start, end) = (
            offset(&edit["range"]["start"]),
            offset(&edit["range"]["end"]),
        );
        out.replace_range(start..end, edit["newText"].as_str().unwrap());
    }
    assert_eq!(
        out,
        "View M() { Text(\"a\") }\n\npreview \"p\" #[size: (10, 20)] {\n    answer Http.get(_) => ok(1)\n    M()\n}\n"
    );
}
