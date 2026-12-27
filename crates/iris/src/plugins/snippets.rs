//! The snippets of a plugin and the user's own: a file for each language, as
//! Zed and VS Code write them.
//!
//! ```json
//! { "Print a line": { "prefix": "pr", "body": "println!(\"$1\");$0" } }
//! ```

use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

use crate::settings::jsonc;
use crate::words::{self, Arg, Language};

/// The file of the ones that are for every language.
const EVERY: &str = "snippets";

/// One snippet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// What is typed for it.
    pub prefix: String,
    /// What it is, in a line.
    pub about: String,
    /// The text that goes in, with its places.
    pub body: String,
}

/// Those of each language, by its name in small letters.
pub type Snippets = HashMap<String, Vec<Written>>;

/// Adds the ones in `folder` to `into`, and what is wrong with a file to
/// `problems`.
pub fn read(folder: &Path, into: &mut Snippets, problems: &mut Vec<String>) {
    read_in(Language::En, folder, into, problems);
}

/// Adds the ones in `folder` to `into`, and what is wrong with a file to
/// `problems` in `lang`.
pub fn read_in(lang: Language, folder: &Path, into: &mut Snippets, problems: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut files: Vec<_> = entries.filter_map(|e| Some(e.ok()?.path())).collect();
    files.retain(|p| p.extension().is_some_and(|e| e == "json"));
    files.sort_unstable();
    for path in files {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let read = std::fs::read_to_string(&path).map_err(|e| e.to_string());
        match read.and_then(|text| parse_in(lang, &text)) {
            Ok(found) => into.entry(stem.to_lowercase()).or_default().extend(found),
            Err(why) => problems.push(format!("snippets/{stem}.json: {why}")),
        }
    }
}

/// Reads a file of them.
#[cfg(test)]
fn parse(text: &str) -> Result<Vec<Written>, String> {
    parse_in(Language::En, text)
}

fn parse_in(lang: Language, text: &str) -> Result<Vec<Written>, String> {
    let file = jsonc::read(text)?;
    let all = file
        .as_object()
        .ok_or_else(|| words::tr(lang, "it is not an object"))?;
    let mut out = Vec::with_capacity(all.len());
    for (name, snippet) in all {
        let body = lines(snippet.get("body")).ok_or_else(|| {
            words::say(
                lang,
                "\"{name}\" has no body",
                &[("name", Arg::from(name.as_str()))],
            )
        })?;
        let about = lines(snippet.get("description")).unwrap_or_else(|| name.to_owned());
        let one = |prefix: &str| Written {
            prefix: prefix.to_owned(),
            about: about.as_str().to_owned(),
            body: body.as_str().to_owned(),
        };
        match snippet.get("prefix") {
            Some(Value::String(prefix)) => out.push(one(prefix)),
            Some(Value::Array(some)) => out.extend(some.iter().filter_map(Value::as_str).map(one)),
            // One with none is found by its name.
            _ => out.push(one(name)),
        }
    }
    Ok(out)
}

/// A text, or several that are its lines.
fn lines(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.to_owned()),
        Value::Array(some) => {
            let some: Vec<&str> = some.iter().filter_map(Value::as_str).collect();
            Some(some.join("\n"))
        }
        _ => None,
    }
}

/// Those of `all` for `language` that begin as `word`, one typed whole first.
pub fn starting<'a>(
    all: &'a Snippets,
    language: &str,
    word: &'a str,
) -> impl Iterator<Item = &'a Written> {
    let of = |key: &str| all.get(key).into_iter().flatten();
    let typed = word.to_lowercase();
    let begins =
        move |s: &&Written| !typed.is_empty() && s.prefix.to_lowercase().starts_with(&typed);
    let mut found: Vec<&Written> = of(&language.to_lowercase())
        .chain(of(EVERY))
        .filter(begins)
        .collect();
    found.sort_by_key(|s| s.prefix != word);
    found.into_iter()
}

#[cfg(test)]
mod tests {
    use super::{Snippets, parse, starting};

    #[test]
    fn the_files_of_other_editors_are_read() {
        let read = parse(
            r#"{
                // One line, and several.
                "Print": { "prefix": ["pr", "print"], "body": "println!($1);" },
                "Test": { "prefix": "test", "body": ["fn t() {", "\t$0", "}"], "description": "A test" },
                "Bare": { "body": "x" },
            }"#,
        )
        .unwrap();
        let mut said: Vec<(&str, &str)> = read
            .iter()
            .map(|s| (s.prefix.as_str(), s.about.as_str()))
            .collect();
        said.sort_unstable();
        assert_eq!(
            said,
            [
                ("Bare", "Bare"),
                ("pr", "Print"),
                ("print", "Print"),
                ("test", "A test")
            ]
        );
        let test = read.iter().find(|s| s.prefix == "test").unwrap();
        assert_eq!(test.body, "fn t() {\n\t$0\n}");
        assert_eq!(parse(r#"{"A": {}}"#).unwrap_err(), "\"A\" has no body");
        assert_eq!(parse("[]").unwrap_err(), "it is not an object");
    }

    #[test]
    fn those_of_the_language_and_of_every_one_are_found_by_what_is_typed() {
        let mut all = Snippets::new();
        let read = |text: &str| parse(text).unwrap();
        all.insert(
            "rust".into(),
            read(r#"{"a": {"prefix": "test", "body": "1"}, "b": {"prefix": "te", "body": "2"}}"#),
        );
        all.insert(
            "snippets".into(),
            read(r#"{"c": {"prefix": "TeX", "body": "3"}}"#),
        );
        let found = |language: &str, word: &str| -> String {
            starting(&all, language, word)
                .map(|s| s.body.as_str())
                .collect()
        };
        assert_eq!(found("Rust", "te"), "213");
        assert_eq!(found("Go", "te"), "3");
        assert_eq!(found("Rust", ""), "");
    }
}
