//! Previews: a named use of a view with sample values (RFC-0077 §7).
//!
//! ```byld
//! preview "empty" { ProductList(products: []) }
//!
//! preview "export fails" #[size: (420, 800), scheme: dark] {
//!     answer Stockroom.exportCsv(_) after 800 => err("The disk is full")
//!     Settings(products: sampleProducts(), min_default: 5)
//! }
//! ```
//!
//! A preview is source, never part of the program an app runs: the resolver
//! checks it like a view call and hands it over in
//! [`ResolvedProgram::previews`](crate::resolve::ResolvedProgram::previews),
//! and nothing that runs an app reads that list.
//!
//! # Drawing one
//!
//! What `byard shot --preview` does, and what another tool (Glowjar) does to
//! draw a preview of its own:
//!
//! ```text
//! let program = resolve_program(files, &mut provider);
//! let preview = preview::find(&program.previews, "ProductList/empty")?;
//! let mut interp = Interpreter::new();
//! interp.set_theme(theme);
//! if let Some(scheme) = preview.scheme {
//!     interp.set_theme_dark(scheme.is_dark());
//! }
//! interp.load_views(&program.views);
//! interp.use_preview(preview);              // answers, an empty Store, the app clock
//! let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
//! let tree = interp.lower_view(&preview.root, &known);
//! interp.tick();
//! interp.render(&tree, &mut frame, w, h);   // at preview.size
//! interp.not_run_in_preview();               // calls nothing answered
//! ```

use std::borrow::Cow;
use std::sync::Arc;

use crate::diagnostics::Span;
use crate::parser::ast::{AnswerDecl, RecordDecl, ViewDecl};
use crate::symbol::Symbol;

/// The size a preview, a scenario and a shot are drawn at when they say none,
/// logical pixels: the one a window opens at
/// ([`SurfaceSpec::DEFAULT_SIZE`](byard_core::SurfaceSpec::DEFAULT_SIZE)).
pub const DEFAULT_SIZE: (u32, u32) = (1280, 720);

/// The attributes a preview takes.
pub const ATTRIBUTES: &[&str] = &["size", "scheme"];

/// Light or dark, as `byard.toml`, `byard shot --scheme` and scenario files
/// say it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    /// The light scheme.
    Light,
    /// The dark scheme.
    Dark,
}

impl Scheme {
    /// Whether this is the dark scheme.
    #[must_use]
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }
}

/// A checked preview of a program, ready to draw.
#[derive(Clone, Debug)]
pub struct Preview {
    /// Its name, as written.
    pub name: String,
    /// `View/name`, which picks it among the program's previews.
    pub address: String,
    /// The view its call draws, canonically named.
    pub view: Symbol,
    /// The size to draw it at, logical pixels.
    pub size: (u32, u32),
    /// The scheme it asks for, or `None` for the manifest's.
    pub scheme: Option<Scheme>,
    /// Its `answer` clauses, their values resolved as the program's are.
    pub answers: Vec<AnswerDecl>,
    /// What is drawn: a view with no parameters and no name a program can
    /// write, whose body is the preview's call. Lowered like any root view.
    pub root: ViewDecl,
    /// The whole declaration.
    pub span: Span,
    /// Its name.
    pub name_span: Span,
    /// Every controller a call in it can reach: the capabilities and each
    /// controller a view of the program injects, sorted. The runtime binds
    /// each, so an `inject` of a controller no answer names still resolves
    /// and its calls wait, as a call that has not been answered yet does.
    /// One list, shared by every preview of a program.
    pub controllers: Arc<[Symbol]>,
}

/// A controller call a preview did not answer, so it did not run: it waits
/// for a reply that never comes (RFC-0077 §7). `Store` and `Json` calls are
/// never in it: an unanswered `Store` call reads and writes an empty store
/// of the preview's own, and `Json` runs as it does in the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotRun {
    /// The controller called.
    pub controller: Symbol,
    /// The method called.
    pub method: String,
    /// The call.
    pub span: Span,
}

/// No preview of the program has the address asked for (RFC-0077 §7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewNotFound {
    /// The address asked for.
    pub address: String,
    /// The program's addresses closest to it, closest first, at most five.
    /// Empty when the program has no preview at all.
    pub closest: Vec<String>,
}

impl std::fmt::Display for PreviewNotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let address = &self.address;
        if self.closest.is_empty() {
            return write!(
                f,
                "no preview `{address}`: this project has no `preview` declarations"
            );
        }
        write!(f, "no preview `{address}`")?;
        if !address.contains('/') {
            f.write_str(" (an address is `View/name`)")?;
        }
        f.write_str("; closest:")?;
        for (index, near) in self.closest.iter().enumerate() {
            let sep = if index == 0 { " " } else { ", " };
            write!(f, "{sep}`{near}`")?;
        }
        Ok(())
    }
}

impl std::error::Error for PreviewNotFound {}

/// How many of the closest addresses [`PreviewNotFound`] names.
const CLOSEST: usize = 5;

/// The preview at `address` (`View/name`).
///
/// # Errors
///
/// [`PreviewNotFound`] when no preview has that address, with the addresses
/// closest to it.
pub fn find<'a>(previews: &'a [Preview], address: &str) -> Result<&'a Preview, PreviewNotFound> {
    if let Some(found) = previews.iter().find(|p| p.address == address) {
        return Ok(found);
    }
    // The closest few, kept in order as they are found: no list of every
    // address is made and sorted to read five of them.
    let mut near: Vec<(usize, &str)> = Vec::with_capacity(CLOSEST + 1);
    for preview in previews {
        let candidate = (
            crate::util::levenshtein(address, &preview.address),
            preview.address.as_str(),
        );
        let at = near.partition_point(|kept| *kept <= candidate);
        if at < CLOSEST {
            near.insert(at, candidate);
            near.truncate(CLOSEST);
        }
    }
    Err(PreviewNotFound {
        address: address.to_string(),
        closest: near.into_iter().map(|(_, a)| a.to_string()).collect(),
    })
}

/// The controllers an `answer` may name in a program of `views` and
/// `records`, sorted: the type of every `inject` that is no context or store,
/// and every capability that has a controller (`Http`, `Json`, `Store`,
/// `System`). What the resolver checks an answer against, and what an editor
/// offers after `answer`.
#[must_use]
pub fn controllers(views: &[ViewDecl], records: &[RecordDecl]) -> Vec<Symbol> {
    crate::resolve::previews::sorted(&crate::resolve::previews::controllers(views, records))
}

/// The methods of the capability `name`, or `None` when `name` is no
/// capability: an app's own controller is written in Rust, and its methods
/// are not known to the compiler, so an answer to one is not checked by
/// method.
#[must_use]
pub fn capability_methods(name: &str) -> Option<Vec<&'static str>> {
    let methods = byard_core::cap::methods_of(name);
    (!methods.is_empty()).then(|| methods.iter().map(|m| m.name).collect())
}

/// The file a picture of the preview at `address` is written to, under the
/// directory `byard shot --previews` is given: `View/name.png`, each part
/// with the characters a file name cannot hold on some system replaced by
/// `_`.
#[must_use]
pub fn picture_path(address: &str) -> std::path::PathBuf {
    let (view, name) = address.split_once('/').unwrap_or((address, ""));
    let clean = |part: &str| -> String {
        let cleaned: String = part
            .chars()
            .map(|c| {
                if c.is_control()
                    || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        // A name of dots, or one ending in a dot or a space, is not a file
        // name Windows keeps as written.
        let trimmed = cleaned.trim_end_matches(['.', ' ']);
        if trimmed.is_empty() {
            "_".to_string()
        } else {
            trimmed.to_string()
        }
    };
    std::path::Path::new(&clean(view)).join(format!("{}.png", clean(name)))
}

/// `source` with every preview replaced by as many empty lines as it took,
/// so a line in what is left is the same line as in `source` (RFC-0077 §7).
/// What `byard bundle` ships: a running app never reads a preview, and a line
/// in a fault report from a shipped app is still the line in the repository.
///
/// `source` as it is when it has no preview, or does not parse (then nothing
/// can say where a preview ends, and the bundle's own load reports it).
#[must_use]
pub fn without_previews(source: &str) -> Cow<'_, str> {
    // Most files have none, and the word is in every one that has: a file
    // without it is not parsed.
    if !source.contains("preview") {
        return Cow::Borrowed(source);
    }
    let parsed = crate::parser::parse(source);
    if parsed.previews.is_empty() || parsed.errors.iter().any(|e| !e.is_warning()) {
        return Cow::Borrowed(source);
    }
    let mut out = String::with_capacity(source.len());
    let mut at = 0usize;
    for preview in &parsed.previews {
        let start = (preview.span.start as usize).min(source.len());
        let end = (preview.span.end as usize).min(source.len()).max(start);
        out.push_str(&source[at..start]);
        // The line breaks it held, `\r\n` kept whole, and nothing else.
        let held = &source[start..end];
        let mut chars = held.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\n' => out.push('\n'),
                '\r' if chars.peek() == Some(&'\n') => out.push('\r'),
                _ => {}
            }
        }
        at = end;
    }
    out.push_str(&source[at..]);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_controllers_are_the_injected_types_and_the_capabilities() {
        let parsed = crate::parser::parse(
            "context Prefs { dense: Bool = false }\n\
             View Main() {\n    inject Feed as feed\n    inject Prefs as p\n    \
             inject Theme as t\n    Text(\"a\")\n}\n",
        );
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let found = controllers(&parsed.views, &parsed.records);
        let names: Vec<&str> = found.iter().map(Symbol::as_str).collect();
        assert_eq!(names, ["Feed", "Http", "Json", "Store", "System"]);
        assert_eq!(capability_methods("Feed"), None);
        assert_eq!(
            capability_methods("Store"),
            Some(vec!["get", "set", "remove", "keys"])
        );
    }

    #[test]
    fn a_shipped_file_keeps_every_line_where_it_was() {
        let source = "View Tile(label: Str) { Text(label) }\n\
                      preview \"one\" {\n    Tile(label: \"a\")\n}\n\
                      View Main() { Tile(\"b\") }\n\
                      preview \"two\" #[size: (100, 50)] { Tile(label: \"c\") }\n";
        let shipped = without_previews(source);
        assert_eq!(
            shipped,
            "View Tile(label: Str) { Text(label) }\n\n\n\n\
             View Main() { Tile(\"b\") }\n\n"
        );
        assert_eq!(
            shipped.lines().count(),
            source.lines().count(),
            "a line was lost"
        );
        let parsed = crate::parser::parse(&shipped);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        assert_eq!(parsed.previews.len(), 0, "{:?}", parsed.previews);
        assert_eq!(parsed.views.len(), 2);
    }

    #[test]
    fn crlf_line_breaks_are_kept_whole() {
        let source = "preview \"a\" {\r\n    Main()\r\n}\r\nView Main() { Text(\"x\") }\r\n";
        assert_eq!(
            without_previews(source),
            "\r\n\r\n\r\nView Main() { Text(\"x\") }\r\n"
        );
    }

    #[test]
    fn a_file_with_no_preview_is_not_copied() {
        let source = "View Main() { Text(\"x\") }\n";
        assert!(matches!(without_previews(source), Cow::Borrowed(_)));
        // Nor one that does not parse: nothing says where a preview ends.
        let broken = "preview \"a\" { Main( }\n";
        assert!(matches!(without_previews(broken), Cow::Borrowed(_)));
    }

    #[test]
    fn a_picture_is_named_after_its_address() {
        assert_eq!(
            picture_path("ProductList/sample, dark"),
            std::path::Path::new("ProductList").join("sample, dark.png")
        );
        assert_eq!(
            picture_path("kit.Card/a: b?"),
            std::path::Path::new("kit.Card").join("a_ b_.png")
        );
        assert_eq!(
            picture_path("Tile/.."),
            std::path::Path::new("Tile").join("_.png")
        );
    }
}
