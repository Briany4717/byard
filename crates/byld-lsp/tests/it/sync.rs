//! Incremental text sync over the protocol: the server says it takes edits,
//! a long file typed into it a character at a time reads as the same file
//! opened whole, and every sample of the guide gets the same diagnostics
//! whether the editor sends edits or whole texts.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::client::{Client, uri};

struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("byld-lsp-sync-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir.canonicalize().unwrap())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn insert(line: u32, character: u32, text: &str) -> Value {
    json!({
        "range": {
            "start": { "line": line, "character": character },
            "end": { "line": line, "character": character }
        },
        "text": text
    })
}

/// What the server says of a document that depends on its text alone.
fn reading(client: &mut Client, path: &Path) -> Vec<Value> {
    let doc = json!({ "textDocument": { "uri": uri(path) } });
    [
        "textDocument/documentSymbol",
        "textDocument/semanticTokens/full",
        "textDocument/foldingRange",
        "textDocument/documentColor",
    ]
    .iter()
    .map(|method| client.request(method, doc.clone()))
    .collect()
}

/// A diagnostic without what names the file.
fn bare(diagnostics: Vec<Value>) -> Vec<Value> {
    diagnostics
        .into_iter()
        .map(|mut d| {
            if let Some(related) = d
                .get_mut("relatedInformation")
                .and_then(Value::as_array_mut)
            {
                for r in related {
                    r["location"]["uri"] = json!("");
                }
            }
            d
        })
        .collect()
}

#[test]
fn the_server_takes_edits() {
    let client = Client::start(false);
    assert_eq!(client.capabilities["textDocumentSync"], json!(2));
}

/// A file of 2,000 lines, of views with colours, comments, characters
/// outside the basic plane and lines that do not parse.
fn long_file() -> String {
    let mut text = String::new();
    for n in 0..250 {
        write!(
            text,
            "/// View {n}, caf\u{e9} \u{1F600}\n\
             View V{n}(label: Str = \"\u{4e2d}\u{6587} {n}\") {{\n\
             \x20   Column #[gap: 8, bg: 0x3B82F6] {{\n\
             \x20       Text(\"{{label}} \u{1F680}\") #[color: #FF8800]\n\
             \x20       Row {{ Spacer #[grow: 1] }}\n\
             \x20   }}\n\
             \x20   Text(\"x\") #[typo: {}]\n\
             }}\n",
            if n % 50 == 7 { "nope(" } else { "body" }
        )
        .unwrap();
    }
    text
}

#[test]
fn a_long_file_typed_a_character_at_a_time_reads_as_the_file_opened_whole() {
    let dir = Dir::new("typed");
    let typed = dir.path("typed.byd");
    let whole = dir.path("whole.byd");
    let text = long_file();
    assert_eq!(text.lines().count(), 2000);

    let mut client = Client::start(false);
    client.open(&whole, &text);
    client.open(&typed, "");
    // One change for each character, at the cursor the one before it left.
    // An editor sends the keys typed while the server was busy together, in
    // one notification; here those of 25 lines, so the test does not wait
    // for the file to be checked after every line. The store's own test
    // applies every key alone.
    let (mut line, mut column) = (0u32, 0u32);
    let mut version = 1;
    let mut keys = Vec::new();
    for c in text.chars() {
        keys.push(insert(line, column, &c.to_string()));
        if c == '\n' {
            line += 1;
            column = 0;
            if line % 25 == 0 {
                version += 1;
                client.edit(&typed, version, &std::mem::take(&mut keys));
            }
        } else {
            column += u32::try_from(c.len_utf16()).unwrap();
        }
    }
    if !keys.is_empty() {
        version += 1;
        client.edit(&typed, version, &keys);
    }
    let typed_diagnostics = bare(client.diagnostics_at(&typed, version));
    let whole_diagnostics = bare(client.diagnostics_at(&whole, 1));
    assert!(
        !whole_diagnostics.is_empty(),
        "the broken lines are reported"
    );
    assert_eq!(typed_diagnostics, whole_diagnostics);
    assert_eq!(reading(&mut client, &typed), reading(&mut client, &whole));
}

/// The `byld` samples of the guide, as the guide's own test reads them: a
/// fragment is wrapped in a view.
fn guide_samples() -> Vec<(String, String)> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/guide/src");
    let mut files = Vec::new();
    let mut dirs = vec![src];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "md") {
                files.push(path);
            }
        }
    }
    files.sort();
    let mut samples = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let mut open: Option<(usize, bool, String, usize)> = None;
        for (n, raw) in text.lines().enumerate() {
            let trimmed = raw.trim_start();
            let indent = raw.len() - trimmed.len();
            match &mut open {
                None => {
                    if let Some(info) = trimmed.strip_prefix("```byld") {
                        let fragment = info.split(',').any(|t| t.trim() == "fragment");
                        open = Some((indent, fragment, String::new(), n + 1));
                    }
                }
                Some((_, fragment, body, at)) if trimmed.starts_with("```") => {
                    let body = if *fragment {
                        format!("View Main() {{\n{body}}}\n")
                    } else {
                        std::mem::take(body)
                    };
                    samples.push((format!("{}:{at}", file.display()), body));
                    open = None;
                }
                Some((indent, _, body, _)) => {
                    let cut = raw
                        .char_indices()
                        .take(*indent)
                        .take_while(|(_, c)| c.is_whitespace())
                        .count();
                    body.push_str(&raw[cut..]);
                    body.push('\n');
                }
            }
        }
    }
    samples
}

/// The edits that turn an empty buffer into `text`, as an editor might send
/// them: its lines from the last to the first, each put in at the top, then
/// the middle line cut and typed again.
fn edits_building(text: &str) -> Vec<Vec<Value>> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut edits: Vec<Vec<Value>> = Vec::new();
    for line in lines.iter().rev() {
        edits.push(vec![insert(0, 0, line)]);
    }
    let mid = lines.len() / 2;
    if let Some(middle) = lines.get(mid) {
        let n = u32::try_from(mid).unwrap();
        let content = middle.trim_end_matches(['\n', '\r']);
        let width = u32::try_from(content.encode_utf16().count()).unwrap();
        // Cut the line's text and put it back, half in one change and the
        // rest in a second sent with it.
        edits.push(vec![json!({
            "range": {
                "start": { "line": n, "character": 0 },
                "end": { "line": n, "character": width }
            },
            "text": ""
        })]);
        let half = content
            .char_indices()
            .map(|(i, _)| i)
            .nth(content.chars().count() / 2)
            .unwrap_or(content.len());
        let half_width = u32::try_from(content[..half].encode_utf16().count()).unwrap();
        edits.push(vec![
            insert(n, 0, &content[..half]),
            insert(n, half_width, &content[half..]),
        ]);
    }
    edits
}

#[test]
fn every_guide_sample_has_the_same_diagnostics_with_edits_and_with_whole_texts() {
    let samples = guide_samples();
    assert!(samples.len() > 250, "{} samples", samples.len());
    let dir = Dir::new("guide");
    let mut client = Client::start(false);
    for (n, (place, text)) in samples.iter().enumerate() {
        let full = dir.path(&format!("full{n}.byd"));
        let edited = dir.path(&format!("edited{n}.byd"));
        client.open(&full, "");
        client.change(&full, 2, text);
        client.open(&edited, "");
        let mut version = 1;
        for edit in edits_building(text) {
            version += 1;
            client.edit(&edited, version, &edit);
        }
        let by_whole = bare(client.diagnostics_at(&full, 2));
        let by_edits = bare(client.diagnostics_at(&edited, version));
        assert_eq!(by_edits, by_whole, "{place}");
        client.close(&full);
        client.close(&edited);
    }
}
