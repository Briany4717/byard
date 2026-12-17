//! `textDocument/references` over the protocol: a view of `examples/inventory`
//! found in every file that draws it, a call followed back to the file that
//! declares it, and a package's view found through the alias an app imports
//! it by, never confused with a built-in or a value of the same name.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::client::{Client, position, uri};

fn inventory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/inventory/src")
        .canonicalize()
        .unwrap()
}

fn references(
    client: &mut Client,
    path: &Path,
    text: &str,
    offset: usize,
    include_declaration: bool,
) -> Vec<Value> {
    let found = client.request(
        "textDocument/references",
        json!({
            "textDocument": { "uri": uri(path) },
            "position": position(text, offset),
            "context": { "includeDeclaration": include_declaration }
        }),
    );
    found.as_array().cloned().unwrap_or_default()
}

/// Each location as `(uri, line, character)`.
fn places(found: &[Value]) -> BTreeSet<(String, u64, u64)> {
    found
        .iter()
        .map(|l| {
            let start = &l["range"]["start"];
            (
                l["uri"].as_str().unwrap().to_string(),
                start["line"].as_u64().unwrap(),
                start["character"].as_u64().unwrap(),
            )
        })
        .collect()
}

/// Where `needle` is written in `path`, as places.
fn written(path: &Path, needle: &str) -> BTreeSet<(String, u64, u64)> {
    let text = std::fs::read_to_string(path).unwrap();
    text.match_indices(needle)
        .map(|(at, _)| {
            let p = position(&text, at);
            (
                uri(path),
                p["line"].as_u64().unwrap(),
                p["character"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn a_view_of_parts_is_found_in_every_file_that_draws_it() {
    let src = inventory();
    let products = src.join("products.byd");
    let text = std::fs::read_to_string(&products).unwrap();
    let mut client = Client::start(false);
    client.open(&products, &text);
    let at = text.find("Heading(").unwrap();
    let found = references(&mut client, &products, &text, at, true);

    let mut expected = BTreeSet::new();
    for file in [
        "products.byd",
        "form.byd",
        "detail.byd",
        "dashboard.byd",
        "movements.byd",
        "settings.byd",
    ] {
        expected.extend(written(&src.join(file), "Heading("));
    }
    expected.extend(written(&src.join("parts.byd"), "Heading"));
    assert_eq!(places(&found), expected);

    let uses = references(&mut client, &products, &text, at, false);
    let parts = uri(&src.join("parts.byd"));
    assert_eq!(uses.len(), expected.len() - 1);
    assert!(uses.iter().all(|l| l["uri"] != json!(parts)));
}

#[test]
fn a_call_in_main_is_followed_to_the_declaration_and_back() {
    let src = inventory();
    let main = src.join("main.byd");
    let text = std::fs::read_to_string(&main).unwrap();
    let mut client = Client::start(false);
    client.open(&main, &text);
    let at = text.find("ProductList(").unwrap();
    let found = places(&references(&mut client, &main, &text, at, true));
    let mut expected = written(&main, "ProductList(");
    expected.extend(written(&src.join("products.byd"), "ProductList"));
    assert_eq!(found, expected);
}

#[test]
fn a_view_param_is_found_at_the_labels_that_name_it() {
    let src = inventory();
    let parts = src.join("parts.byd");
    let text = std::fs::read_to_string(&parts).unwrap();
    let mut client = Client::start(false);
    client.open(&parts, &text);
    // `title` of `View Heading(title: Str, content)`.
    let at = text.find("View Heading(title").unwrap() + "View Heading(".len();
    let found = places(&references(&mut client, &parts, &text, at, false));
    let labels: usize = [
        "products.byd",
        "form.byd",
        "detail.byd",
        "dashboard.byd",
        "movements.byd",
        "settings.byd",
    ]
    .iter()
    .map(|f| written(&src.join(f), "Heading(title:").len())
    .sum();
    let in_other_files = found.iter().filter(|(u, _, _)| *u != uri(&parts)).count();
    assert_eq!(in_other_files, labels, "{found:?}");
}

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("byld-lsp-references-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir.canonicalize().unwrap())
    }

    fn write(&self, rel: &str, text: &str) -> PathBuf {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_package_view_is_found_through_its_alias_and_its_own_name() {
    let dir = Dir::new();
    dir.write(
        "ds/byard.toml",
        "[package]\nname = \"ds\"\nversion = \"0.1.0\"\n",
    );
    let lib_text =
        "View Card(label: Str) {\n  Text(label)\n}\n\nView Pair() {\n  ds.Card(label: \"a\")\n}\n";
    let lib = dir.write("ds/src/lib.byd", lib_text);
    dir.write(
        "app/byard.toml",
        "[project]\nname = \"app\"\nentry = \"main.byd\"\n\n[dependencies]\nds = { path = \"../ds\" }\n",
    );
    let app_text =
        "use ds as m\n\nView Main() {\n  var Card = 1\n  m.Card(label: \"{Card}\")\n  Other()\n}\n";
    let app = dir.write("app/main.byd", app_text);
    let other_text = "View Other() {\n  let label = \"b\"\n  Text(label)\n}\n";
    dir.write("app/other.byd", other_text);

    let mut client = Client::start(false);
    client.open(&app, app_text);
    let at = app_text.find("m.Card").unwrap() + 2;
    let found = places(&references(&mut client, &app, app_text, at, true));
    let expected: BTreeSet<_> = [(uri(&app), 4, 4), (uri(&lib), 0, 5), (uri(&lib), 5, 5)]
        .into_iter()
        .collect();
    assert_eq!(found, expected);

    // `label` of the call is the package view's parameter, not `other.byd`'s
    // `let` of the same name.
    let at = app_text.find("label:").unwrap();
    let found = places(&references(&mut client, &app, app_text, at, true));
    let expected: BTreeSet<_> = [
        (uri(&app), 4, 9),
        (uri(&lib), 0, 10),
        (uri(&lib), 1, 7),
        (uri(&lib), 5, 10),
    ]
    .into_iter()
    .collect();
    assert_eq!(found, expected);
}
