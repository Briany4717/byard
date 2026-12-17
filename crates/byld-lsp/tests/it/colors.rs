//! `textDocument/documentColor` and `textDocument/colorPresentation` over the
//! protocol, in `examples/inventory`: a theme token and a literal both have a
//! swatch, a literal is written back in its own form, and a token offers
//! itself and the theme's other tokens before any literal.

use std::path::{Path, PathBuf};

use byard_project::manifest::Manifest;
use serde_json::{Value, json};

use crate::client::{Client, position, uri};

fn dashboard() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/inventory/src/dashboard.byd")
        .canonicalize()
        .unwrap()
}

/// The dashboard as the editor holds it, with a literal colour and the theme
/// tokens the test reads written in, so the test does not depend on which
/// tokens the example's own views happen to use.
fn buffer() -> String {
    let text = std::fs::read_to_string(dashboard()).unwrap();
    let at = text.find("Tile(label").unwrap();
    let mut text = text;
    text.insert_str(
        at,
        "Box #[bg: #2f6fed, color: t.primary, border: t.secondary] {\n                    Text(\"x\") #[font: t.title]\n                }\n                ",
    );
    text
}

/// The channels the inventory's theme gives `token`, as the editor's 0 to 1.
fn theme_color(token: &str) -> [f64; 4] {
    let project = dashboard()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let manifest = Manifest::discover(Some(&project)).unwrap();
    let theme = &manifest.theme;
    let value = theme.color(token, theme.active_dark).unwrap();
    let bits = u32::try_from(value & 0xFFFF_FFFF).unwrap();
    let alpha = if bits > 0x00FF_FFFF { bits >> 24 } else { 0xFF };
    [bits >> 16 & 0xFF, bits >> 8 & 0xFF, bits & 0xFF, alpha].map(|c| f64::from(c) / 255.0)
}

fn channels(color: &Value) -> [f64; 4] {
    ["red", "green", "blue", "alpha"].map(|c| color[c].as_f64().unwrap())
}

fn close(a: [f64; 4], b: [f64; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3)
}

#[test]
fn a_theme_token_and_a_literal_have_swatches() {
    let path = dashboard();
    let text = buffer();
    let mut client = Client::start(false);
    client.open(&path, &text);
    let colors = client.request(
        "textDocument/documentColor",
        json!({ "textDocument": { "uri": uri(&path) } }),
    );
    let colors = colors.as_array().unwrap();
    let at = |offset: usize| {
        let start = position(&text, offset);
        colors
            .iter()
            .find(|c| c["range"]["start"] == start)
            .unwrap_or_else(|| panic!("no swatch at {start}: {colors:?}"))
    };
    let literal = at(text.find("#2f6fed").unwrap());
    assert!(close(
        channels(&literal["color"]),
        [0x2F, 0x6F, 0xED, 0xFF].map(|c| f64::from(c) / 255.0)
    ));
    let token = at(text.find("t.primary").unwrap());
    assert!(close(channels(&token["color"]), theme_color("primary")));
    // A second colour token, resolved by the project's theme too.
    let secondary = at(text.find("t.secondary").unwrap());
    assert!(close(
        channels(&secondary["color"]),
        theme_color("secondary")
    ));
    // A typography token is not a colour.
    let typo = position(&text, text.find("t.title").unwrap());
    assert!(colors.iter().all(|c| c["range"]["start"] != typo));
}

fn presentations(client: &mut Client, path: &Path, range: &Value, color: &Value) -> Vec<String> {
    let found = client.request(
        "textDocument/colorPresentation",
        json!({
            "textDocument": { "uri": uri(path) },
            "color": color,
            "range": range
        }),
    );
    found
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            assert_eq!(&p["textEdit"]["range"], range);
            p["label"].as_str().unwrap().to_string()
        })
        .collect()
}

#[test]
fn picking_keeps_a_literals_form_and_offers_tokens_first_for_a_token() {
    let path = dashboard();
    let text = buffer();
    let mut client = Client::start(false);
    client.open(&path, &text);
    let colors = client.request(
        "textDocument/documentColor",
        json!({ "textDocument": { "uri": uri(&path) } }),
    );
    let range_at = |offset: usize| {
        let start = position(&text, offset);
        colors
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["range"]["start"] == start)
            .map(|c| c["range"].clone())
            .unwrap()
    };
    let half_red = json!({ "red": 1.0, "green": 0.0, "blue": 0.0, "alpha": 0.5 });

    let literal = range_at(text.find("#2f6fed").unwrap());
    assert_eq!(
        presentations(&mut client, &path, &literal, &half_red),
        ["#ff000080"]
    );

    let token = range_at(text.find("t.primary").unwrap());
    let offered = presentations(&mut client, &path, &token, &half_red);
    assert_eq!(offered[0], "t.primary");
    let tokens = offered.iter().take_while(|l| l.starts_with("t.")).count();
    assert!(tokens > 5, "{offered:?}");
    // After the tokens, a literal in the form the file writes colours in.
    assert_eq!(offered[tokens..], ["#ff000080"]);
}
