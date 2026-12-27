//! The languages Iris knows besides byld: how each is coloured, what begins a
//! comment and which files are in it.
//!
//! A language is a small TOML file (`languages/`), and a plugin brings its own
//! in the same form:
//!
//! ```toml
//! name = "Lox"
//! extensions = ["lox"]
//! comment = "//"
//! strings = ['"']
//! keywords = "class else for fun if print return var while"
//! values = "true false nil"
//! ```
//!
//! It is read a line at a time, as the editor colours its lines: comments,
//! strings, numbers and words by the lists of the file, and whatever else a
//! language has by its `patterns`, each an expression and the colour it takes.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, OnceLock, PoisonError, RwLock};

use byard_compiler::code::highlight::{Byld, Highlighter, Span, Style, style_of};
use byard_compiler::highlight::Kind;
use regex::Regex;
use serde::Deserialize;

use crate::words::{self, Arg, Language as Spoken};

/// Those that come with Iris.
const SHIPPED: [&str; 19] = [
    include_str!("../languages/rust.toml"),
    include_str!("../languages/toml.toml"),
    include_str!("../languages/json.toml"),
    include_str!("../languages/markdown.toml"),
    include_str!("../languages/wgsl.toml"),
    include_str!("../languages/javascript.toml"),
    include_str!("../languages/typescript.toml"),
    include_str!("../languages/python.toml"),
    include_str!("../languages/c.toml"),
    include_str!("../languages/cpp.toml"),
    include_str!("../languages/go.toml"),
    include_str!("../languages/swift.toml"),
    include_str!("../languages/kotlin.toml"),
    include_str!("../languages/java.toml"),
    include_str!("../languages/html.toml"),
    include_str!("../languages/css.toml"),
    include_str!("../languages/yaml.toml"),
    include_str!("../languages/shell.toml"),
    include_str!("../languages/sql.toml"),
];

/// A language's file.
// Each is one thing a file says, and none needs another.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    name: String,
    #[serde(default)]
    extensions: Vec<String>,
    /// Files that are known by their whole name.
    #[serde(default)]
    files: Vec<String>,
    /// What begins a comment that ends with its line.
    #[serde(default)]
    comment: String,
    /// What opens and what closes one that goes over lines.
    #[serde(default)]
    block: Option<(String, String)>,
    /// Whether one of those may be inside another.
    #[serde(default)]
    nested: bool,
    /// What a string that ends on its line is between.
    #[serde(default)]
    strings: Vec<String>,
    /// What one that goes over lines is between.
    #[serde(default)]
    long_strings: Vec<String>,
    /// Whether `\` before a quote is not the end of the string.
    #[serde(default = "yes")]
    escapes: bool,
    #[serde(default)]
    keywords: String,
    #[serde(default)]
    values: String,
    #[serde(default)]
    types: String,
    /// Whether its blocks are between braces.
    #[serde(default)]
    blocks: bool,
    /// Whether a word that begins with a capital is a type.
    #[serde(default)]
    capitals: bool,
    /// Whether a word before a `(` is a function.
    #[serde(default)]
    calls: bool,
    /// Whether its words are the same in capitals.
    #[serde(default)]
    any_case: bool,
    #[serde(default)]
    patterns: Vec<Pattern>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pattern {
    /// The colour, by the name of its kind.
    color: String,
    /// The expression.
    like: String,
}

const fn yes() -> bool {
    true
}

/// A language.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug)]
pub struct Language {
    /// Its name, `Rust`.
    pub name: String,
    extensions: Vec<String>,
    files: Vec<String>,
    /// What begins a comment that ends with its line, or the empty text.
    comment: Arc<str>,
    block: Option<(String, String)>,
    nested: bool,
    blocks: bool,
    /// What each kind of string is between, and whether it goes over lines, the
    /// longest first so that `"""` is not three times `"`.
    quotes: Vec<(String, bool)>,
    escapes: bool,
    words: HashMap<String, Style>,
    capitals: bool,
    calls: bool,
    any_case: bool,
    patterns: Vec<(Regex, Style)>,
    byld: bool,
}

impl Language {
    /// Reads one from its file.
    ///
    /// # Errors
    ///
    /// What is wrong with it.
    pub fn read(text: &str) -> Result<Self, String> {
        Self::read_in(Spoken::En, text)
    }

    /// As [`read`](Self::read), with user-facing errors spoken in `lang`.
    ///
    /// # Errors
    ///
    /// What is wrong with it.
    pub fn read_in(lang: Spoken, text: &str) -> Result<Self, String> {
        let w: Written = toml::from_str(text).map_err(|e| e.message().to_owned())?;
        if w.name.trim().is_empty() {
            return Err(words::tr(lang, "its name is empty").to_owned());
        }
        let mut words = HashMap::new();
        for (list, kind) in [
            (&w.types, Kind::Type),
            (&w.values, Kind::Number),
            (&w.keywords, Kind::Keyword),
        ] {
            let list = list.split_whitespace().map(|word| {
                let word = if w.any_case {
                    word.to_lowercase()
                } else {
                    word.to_owned()
                };
                (word, style_of(kind))
            });
            words.extend(list);
        }
        let mut patterns = Vec::with_capacity(w.patterns.len());
        for p in &w.patterns {
            let kind = kind_of(&p.color).ok_or_else(|| {
                words::say(
                    lang,
                    "no colour is \"{color}\"",
                    &[("color", Arg::from(p.color.as_str()))],
                )
            })?;
            let like = Regex::new(&p.like).map_err(|e| format!("\"{}\": {e}", p.like))?;
            patterns.push((like, style_of(kind)));
        }
        let short = w.strings.into_iter().map(|q| (q, false));
        let mut quotes: Vec<(String, bool)> = short
            .chain(w.long_strings.into_iter().map(|q| (q, true)))
            .filter(|(q, _)| !q.is_empty())
            .collect();
        quotes.sort_by_key(|(q, _)| std::cmp::Reverse(q.len()));
        Ok(Self {
            name: w.name,
            extensions: w.extensions,
            files: w.files,
            comment: Arc::from(w.comment),
            blocks: w.blocks,
            block: w.block.filter(|(a, z)| !a.is_empty() && !z.is_empty()),
            nested: w.nested,
            quotes,
            escapes: w.escapes,
            words,
            capitals: w.capitals,
            calls: w.calls,
            any_case: w.any_case,
            patterns,
            byld: false,
        })
    }

    /// One known by its name alone: byld, which the compiler reads, and text.
    fn named(name: &str, extensions: &[&str], comment: &str) -> Self {
        Self {
            name: name.to_owned(),
            extensions: extensions.iter().map(|e| (*e).to_owned()).collect(),
            files: Vec::new(),
            comment: Arc::from(comment),
            blocks: false,
            block: None,
            nested: false,
            quotes: Vec::new(),
            escapes: true,
            words: HashMap::new(),
            capitals: false,
            calls: false,
            any_case: false,
            patterns: Vec::new(),
            byld: name == "byld",
        }
    }

    /// Whether it is byld.
    #[must_use]
    pub const fn is_byld(&self) -> bool {
        self.byld
    }

    /// Whether its blocks are between braces.
    #[must_use]
    pub const fn has_blocks(&self) -> bool {
        self.blocks
    }

    /// What begins a comment that ends with its line, when there are any.
    #[must_use]
    pub fn comment(&self) -> Option<Arc<str>> {
        (!self.comment.is_empty()).then(|| Arc::clone(&self.comment))
    }

    /// What colours a document in it. Text has no colours.
    #[must_use]
    pub fn highlighter(self: &Arc<Self>) -> Option<Arc<dyn Highlighter>> {
        if self.byld {
            return Some(Arc::new(Byld));
        }
        let plain = self.words.is_empty() && self.patterns.is_empty() && self.quotes.is_empty();
        (!plain).then(|| Arc::new(Painter(Arc::clone(self))) as Arc<dyn Highlighter>)
    }

    /// The colours of a whole `text`, a line at a time.
    pub(crate) fn paint(self: &Arc<Self>, text: &str) -> Vec<Style> {
        let mut out = vec![0; text.len()];
        let Some(painter) = self.highlighter() else {
            return out;
        };
        let (mut state, mut at) = (0, 0);
        let mut spans = Vec::new();
        for line in text.split_inclusive('\n') {
            spans.clear();
            state = painter.line(state, line.trim_end_matches(['\n', '\r']), &mut spans);
            for s in &spans {
                out[at + s.start as usize..at + s.end as usize].fill(s.style);
            }
            at += line.len();
        }
        out
    }

    fn is_of(&self, file: &str, extension: &str) -> bool {
        self.files.iter().any(|f| f == file)
            || self
                .extensions
                .iter()
                .any(|e| e.eq_ignore_ascii_case(extension))
    }
}

/// The kind of colour called `name`, as an editor's `syntax:` calls it.
fn kind_of(name: &str) -> Option<Kind> {
    Kind::ALL.iter().find(|k| k.name() == name).copied()
}

/// Inside nothing that goes over lines. In a comment, the state is how deep.
const NORMAL: u32 = 0;
/// Inside a string that goes over lines: the low bits are which.
const STRING: u32 = 0x1_0000;

struct Painter(Arc<Language>);

impl Highlighter for Painter {
    fn line(&self, state: u32, line: &str, out: &mut Vec<Span>) -> u32 {
        // What the line before left open goes on first.
        let (kind, end, left) = match state {
            NORMAL => return self.normal(line, 0, out),
            STRING.. => {
                let quote = self.0.quotes.get((state - STRING) as usize);
                let end = quote.map_or(Some(0), |(quote, _)| self.string_ends(line, 0, quote));
                let left = if end.is_some() { NORMAL } else { state };
                (Kind::String, end.unwrap_or(line.len()), left)
            }
            depth => {
                let (end, left) = self.comment_ends(line, 0, depth);
                (Kind::Comment, end, left)
            }
        };
        push(out, 0, end, style_of(kind));
        if left == NORMAL {
            self.normal(line, end, out)
        } else {
            left
        }
    }
}

impl Painter {
    /// Where the string open at `from` ends, past its quote.
    fn string_ends(&self, line: &str, from: usize, quote: &str) -> Option<usize> {
        let bytes = line.as_bytes();
        let mut at = from;
        while at < bytes.len() {
            if self.0.escapes && bytes[at] == b'\\' {
                at += 2;
            } else if bytes[at..].starts_with(quote.as_bytes()) {
                return Some(at + quote.len());
            } else {
                at += 1;
            }
        }
        None
    }

    /// Where the comment open at `from`, `depth` deep, ends on `line`, and how
    /// deep the next line begins.
    fn comment_ends(&self, line: &str, from: usize, mut depth: u32) -> (usize, u32) {
        let Some((open, close)) = &self.0.block else {
            return (from, NORMAL);
        };
        let bytes = line.as_bytes();
        let mut at = from;
        while at < bytes.len() {
            if bytes[at..].starts_with(close.as_bytes()) {
                at += close.len();
                depth -= 1;
                if depth == 0 {
                    return (at, NORMAL);
                }
            } else if self.0.nested && bytes[at..].starts_with(open.as_bytes()) {
                at += open.len();
                depth = (depth + 1).min(STRING - 1);
            } else {
                at += 1;
            }
        }
        (line.len(), depth)
    }

    fn normal(&self, line: &str, from: usize, out: &mut Vec<Span>) -> u32 {
        let lang = &*self.0;
        // Where the patterns are, first come first served.
        let mut found: Vec<(usize, usize, Style)> = Vec::new();
        for (like, style) in &lang.patterns {
            let ranges = like
                .captures_iter(line)
                .filter_map(|c| c.get(1).or(c.get(0)));
            found.extend(ranges.map(|m| (m.start(), m.end(), *style)));
        }
        found.sort_by_key(|(start, ..)| *start);
        let mut found = found.into_iter().peekable();
        let bytes = line.as_bytes();
        let mut at = from;
        while let Some(c) = line[at..].chars().next() {
            while found.next_if(|(start, ..)| *start < at).is_some() {}
            let rest = &line[at..];
            if !lang.comment.is_empty() && rest.starts_with(&*lang.comment) {
                push(out, at, line.len(), style_of(Kind::Comment));
                return NORMAL;
            }
            if let Some((open, _)) = &lang.block {
                if rest.starts_with(open.as_str()) {
                    let (end, depth) = self.comment_ends(line, at + open.len(), 1);
                    push(out, at, end, style_of(Kind::Comment));
                    if depth > 0 {
                        return depth;
                    }
                    at = end;
                    continue;
                }
            }
            if let Some((_, end, style)) =
                found.next_if(|(start, end, _)| *start == at && end > start)
            {
                push(out, at, end, style);
                at = end;
                continue;
            }
            let quote = lang
                .quotes
                .iter()
                .position(|(q, _)| rest.starts_with(q.as_str()));
            if let Some(which) = quote {
                let (quote, goes_on) = &lang.quotes[which];
                let end = self.string_ends(line, at + quote.len(), quote);
                push(out, at, end.unwrap_or(line.len()), style_of(Kind::String));
                match end {
                    Some(end) => at = end,
                    None if *goes_on => return STRING + u32::try_from(which).unwrap_or(0),
                    None => return NORMAL,
                }
                continue;
            }
            if c.is_ascii_digit() {
                let len = number_len(rest);
                push(out, at, at + len, style_of(Kind::Number));
                at += len;
            } else if c.is_alphabetic() || c == '_' {
                let len = rest
                    .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .unwrap_or(rest.len());
                let next = bytes[at + len..].iter().find(|b| **b != b' ').copied();
                if let Some(style) = self.word(&rest[..len], next) {
                    push(out, at, at + len, style);
                }
                at += len;
            } else {
                at += c.len_utf8();
            }
        }
        NORMAL
    }

    fn word(&self, word: &str, next: Option<u8>) -> Option<Style> {
        let lang = &*self.0;
        let known = if lang.any_case {
            lang.words.get(&word.to_lowercase())
        } else {
            lang.words.get(word)
        };
        if let Some(style) = known {
            return Some(*style);
        }
        if lang.calls && next == Some(b'(') {
            return Some(style_of(Kind::Function));
        }
        let capital = word.trim_start_matches('_').chars().next()?.is_uppercase();
        (lang.capitals && capital).then(|| style_of(Kind::Type))
    }
}

fn push(out: &mut Vec<Span>, start: usize, end: usize, style: Style) {
    if start < end {
        out.push(Span::new(start, end, style));
    }
}

/// How long the number `text` begins with is: `1_000`, `0xFF`, `1.5e-3`, `16px`.
fn number_len(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut at = 1;
    while let Some(b) = bytes.get(at) {
        let after = bytes.get(at + 1).is_some_and(u8::is_ascii_digit);
        let sign = matches!(bytes[at - 1], b'e' | b'E') && matches!(b, b'-' | b'+');
        let hex = bytes.starts_with(b"0x");
        let goes_on = b.is_ascii_alphanumeric()
            || matches!(b, b'_' | b'%')
            || (after && (*b == b'.' || (sign && !hex)));
        if !goes_on {
            break;
        }
        at += 1;
    }
    at
}

/// The languages there are.
#[derive(Default)]
pub struct Languages {
    /// Those of the plugins that are on, which come before Iris's.
    plugged: RwLock<Vec<Arc<Language>>>,
}

impl Languages {
    /// Those that come with Iris, byld first and text last.
    fn shipped() -> &'static [Arc<Language>] {
        static ALL: OnceLock<Vec<Arc<Language>>> = OnceLock::new();
        ALL.get_or_init(|| {
            // What is shipped is read by a test.
            let read = SHIPPED.iter().filter_map(|text| Language::read(text).ok());
            std::iter::once(Language::named("byld", &["byd"], "//"))
                .chain(read)
                .chain([Language::named("Text", &[], "")])
                .map(Arc::new)
                .collect()
        })
    }

    /// The language of the file at `path`, by its name.
    #[must_use]
    pub fn of(&self, path: &Path) -> Arc<Language> {
        let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let plugged = self.plugged.read().unwrap_or_else(PoisonError::into_inner);
        let shipped = Self::shipped();
        plugged
            .iter()
            .chain(shipped)
            .find(|l| l.is_of(file, extension))
            .or(shipped.last())
            .map_or_else(|| Arc::new(Language::named("Text", &[], "")), Arc::clone)
    }

    /// Takes the languages of the plugins that are on.
    pub fn plug(&self, languages: Vec<Arc<Language>>) {
        *self.plugged.write().unwrap_or_else(PoisonError::into_inner) = languages;
    }
}

#[cfg(test)]
mod tests;
