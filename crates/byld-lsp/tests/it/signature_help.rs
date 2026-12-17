//! `textDocument/signatureHelp` over the protocol, on `examples/inventory`: a
//! call of a view of `parts.byd` shows its parameters with their defaults and
//! the one being written, and an intrinsic shows its catalogue entry.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::client::{Client, position, uri};

fn dashboard() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/inventory/src/dashboard.byd")
        .canonicalize()
        .unwrap()
}

/// Opens the dashboard with `insert` written at the start of its first
/// `Tile(` line, and asks for help right after it.
fn help_after(insert: &str) -> Value {
    let path = dashboard();
    let original = std::fs::read_to_string(&path).unwrap();
    let line = original.find("Tile(label").unwrap();
    let mut text = original.clone();
    text.insert_str(line, insert);
    text.insert(line + insert.len(), '\n');
    let mut client = Client::start(false);
    client.open(&path, &text);
    client.request(
        "textDocument/signatureHelp",
        json!({
            "textDocument": { "uri": uri(&path) },
            "position": position(&text, line + insert.len())
        }),
    )
}

fn active(help: &Value) -> String {
    let signature = &help["signatures"][0];
    let n = usize::try_from(help["activeParameter"].as_u64().unwrap()).unwrap();
    let [start, end] = [0, 1].map(|i| {
        usize::try_from(signature["parameters"][n]["label"][i].as_u64().unwrap()).unwrap()
    });
    let label: Vec<u16> = signature["label"]
        .as_str()
        .unwrap()
        .encode_utf16()
        .collect();
    String::from_utf16(&label[start..end]).unwrap()
}

#[test]
fn a_tile_shows_its_parameters_and_the_one_after_the_comma() {
    let help = help_after("Tile(\"Stock\", ");
    assert_eq!(
        help["signatures"][0]["label"],
        json!("Tile(label: Str, value: Str, tone: Int = 0, grow: Int = 1)")
    );
    assert_eq!(active(&help), "value: Str");

    let help = help_after("Tile(");
    assert_eq!(active(&help), "label: Str");
    let help = help_after("Tile(\"a\", \"b\", grow: ");
    assert_eq!(active(&help), "grow: Int = 1");
}

#[test]
fn an_intrinsic_shows_its_catalogue_entry() {
    let help = help_after("Text(");
    assert_eq!(help["signatures"][0]["label"], json!("Text(Str)"));
    let docs = help["signatures"][0]["documentation"]["value"]
        .as_str()
        .unwrap();
    assert!(docs.contains("### Intrinsic `Text`"), "{docs}");
    assert!(docs.contains("Accepted Properties"), "{docs}");
}

#[test]
fn the_server_says_it_answers_both() {
    let client = Client::start(false);
    let caps = &client.capabilities;
    assert_eq!(caps["referencesProvider"], json!(true));
    assert_eq!(
        caps["signatureHelpProvider"]["triggerCharacters"],
        json!(["(", ",", ":"])
    );
}

#[test]
fn nothing_is_shown_outside_a_call() {
    let mut client = Client::start(false);
    let path = dashboard();
    client.open(&path, &std::fs::read_to_string(&path).unwrap());
    let help = client.request(
        "textDocument/signatureHelp",
        json!({
            "textDocument": { "uri": uri(&path) },
            "position": { "line": 0, "character": 0 }
        }),
    );
    assert!(help.is_null());
}
