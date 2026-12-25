//! A language server for the tests: it answers what `rust-analyzer` would of
//! one small project, and the same each time. It is built by the test that
//! needs it, with nothing but the standard library, so what is asked and what
//! is answered is text here.

use std::io::{BufRead, Write};

fn main() {
    let mut from = std::io::stdin().lock();
    while let Some(message) = read(&mut from) {
        let method = text_of(&message, "method");
        let id = number_of(&message, "id");
        let uri = text_of(&message, "uri");
        let result = match method {
            "initialize" => CAN.to_owned(),
            "exit" => return,
            "textDocument/didOpen" if uri.ends_with("main.rs") => {
                say(&format!(
                    r#""method":"textDocument/publishDiagnostics","params":{{"uri":"{uri}","version":{},
                    "diagnostics":[{{"range":{},"severity":1,"code":"E0425","message":"cannot find `card`\nmore"}}]}}"#,
                    number_of(&message, "version").unwrap_or(0),
                    range(1, 4, 8),
                ));
                continue;
            }
            "textDocument/didSave" => {
                say(&format!(
                    r#""method":"textDocument/publishDiagnostics","params":{{"uri":"{uri}","diagnostics":[]}}"#
                ));
                continue;
            }
            // `fn` is a keyword already: `main` is what it adds.
            "textDocument/semanticTokens/full" => r#"{"data":[0,3,4,0,0]}"#.to_owned(),
            "textDocument/documentSymbol" => format!(
                r#"[{{"name":"main","kind":12,"range":{},"selectionRange":{}}}]"#,
                range(0, 0, 9),
                range(0, 3, 7)
            ),
            "textDocument/completion" => {
                r#"[{"label":"HashSet","kind":22,"sortText":"b"},
                    {"label":"HashMap","kind":22,"sortText":"a","detail":"a map","data":{"one":1}}]"#
                    .to_owned()
            }
            "completionItem/resolve" => format!(
                r#"{{"label":"HashMap","additionalTextEdits":[{{"range":{},"newText":"use std::collections::HashMap;\n"}}]}}"#,
                range(0, 0, 0)
            ),
            "textDocument/hover" => {
                r#"{"contents":{"kind":"markdown","value":"```rust\nfn card()\n```\nMakes a card."}}"#.to_owned()
            }
            "textDocument/definition" => at(&beside(uri), 1, 7, 11),
            "textDocument/references" => {
                format!("[{},{}]", at(&beside(uri), 1, 7, 11), at(uri, 1, 4, 8))
            }
            "textDocument/prepareRename" => {
                format!(r#"{{"range":{},"placeholder":"card"}}"#, range(1, 4, 8))
            }
            "textDocument/rename" => {
                let new = text_of(&message, "newName");
                format!(
                    r#"{{"documentChanges":[
                    {{"textDocument":{{"uri":"{}","version":null}},"edits":[{{"range":{},"newText":"{new}"}}]}},
                    {{"textDocument":{{"uri":"{uri}","version":null}},"edits":[{{"range":{},"newText":"{new}"}}]}}]}}"#,
                    beside(uri),
                    range(1, 7, 11),
                    range(1, 4, 8),
                )
            }
            "textDocument/codeAction" => format!(
                r#"[{{"title":"Turn it round","kind":"refactor","data":2}},
                    {{"title":"Import card","kind":"quickfix","data":"{uri}"}},
                    {{"title":"Only for others","command":"x"}}]"#
            ),
            "codeAction/resolve" => format!(
                r#"{{"title":"Import card","edit":{{"changes":{{"{}":[{{"range":{},"newText":"use app::card;\n"}}]}}}}}}"#,
                text_of(&message, "data"),
                range(0, 0, 0)
            ),
            _ => "null".to_owned(),
        };
        if let Some(id) = id {
            say(&format!(r#""id":{id},"result":{result}"#));
        }
    }
}

const CAN: &str = r#"{"capabilities":{
    "textDocumentSync":2,
    "completionProvider":{"resolveProvider":true},
    "hoverProvider":true,"definitionProvider":true,"referencesProvider":true,
    "renameProvider":{"prepareProvider":true},
    "codeActionProvider":{"resolveProvider":true},
    "documentSymbolProvider":true,
    "semanticTokensProvider":{"full":true,
        "legend":{"tokenTypes":["function"],"tokenModifiers":[]}}}}"#;

fn read(from: &mut impl BufRead) -> Option<String> {
    let mut length = 0;
    loop {
        let mut line = String::new();
        if from.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if let Some(n) = line.strip_prefix("Content-Length: ") {
            length = n.trim().parse().ok()?;
        }
        if line.trim().is_empty() {
            break;
        }
    }
    let mut body = vec![0; length];
    from.read_exact(&mut body).ok()?;
    String::from_utf8(body).ok()
}

fn say(what: &str) {
    let body = format!(r#"{{"jsonrpc":"2.0",{what}}}"#);
    let mut out = std::io::stdout().lock();
    let _ = write!(out, "Content-Length: {}\r\n\r\n{body}", body.len());
    let _ = out.flush();
}

/// The text the first `name` of `message` has.
fn text_of<'a>(message: &'a str, name: &str) -> &'a str {
    let start = message.find(&format!(r#""{name}":""#));
    let rest = start.map_or("", |at| &message[at + name.len() + 4..]);
    rest.split('"').next().unwrap_or("")
}

fn number_of(message: &str, name: &str) -> Option<i64> {
    let at = message.find(&format!(r#""{name}":"#))? + name.len() + 3;
    let rest = &message[at..];
    let end = rest.find(|c: char| !c.is_ascii_digit())?;
    rest[..end].parse().ok()
}

fn range(line: u32, from: u32, to: u32) -> String {
    format!(
        r#"{{"start":{{"line":{line},"character":{from}}},"end":{{"line":{line},"character":{to}}}}}"#
    )
}

fn at(uri: &str, line: u32, from: u32, to: u32) -> String {
    format!(r#"{{"uri":"{uri}","range":{}}}"#, range(line, from, to))
}

/// The library beside the program at `uri`.
fn beside(uri: &str) -> String {
    uri.replace("main.rs", "lib.rs")
}
