//! What a page runs (RFC-0082 §7): a program that was resolved and checked on
//! the developer's machine, with everything it needs before its first frame.
//!
//! `byard build --web` writes one, and the module beside it reads it. Both are
//! of one version, which the file names first: the format has no other way to
//! say what it holds.

use std::sync::Arc;

use byard_compiler::diagnostics::Span;
use byard_compiler::interp::theme::{DeclaredFont, Theme};
use byard_compiler::resolve::SourceMap;
use byard_compiler::vector::MsdfGlyph;
use byard_compiler::wire::{FORMAT, Reader, Views, Wire, Writer};

/// The version of Byard that writes and reads these bundles.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How every bundle starts.
const MAGIC: &str = "byweb";

/// A program and what it needs to draw its first frame.
#[derive(Debug, Default)]
pub struct Bundle {
    /// What the program's `Store` is kept under: the `[bundle] id`, or the
    /// name.
    pub id: String,
    /// The views, checked.
    pub views: Views,
    /// The theme, with the faces it declares.
    pub theme: Theme,
    /// A face for text that names none, in a program whose theme declares no
    /// face for its body text.
    pub face: Option<Arc<[u8]>>,
    /// The `[http]` table.
    pub http: Http,
    /// `[system] open_schemes`.
    pub open_schemes: Vec<String>,
    /// The icons the program names, each as the field it is drawn from.
    pub icons: Vec<(String, MsdfGlyph)>,
    /// Where the program was written, to say where it faulted.
    pub sources: Sources,
}

/// Where the program's requests go.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Http {
    /// What a path on its own is asked of; the page's own origin if nothing.
    pub base_url: Option<String>,
    /// The other origins, by the name a view calls them.
    pub hosts: Vec<(String, String)>,
}

/// The files of a program, by name and by where their lines start, without
/// what is in them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Sources {
    /// The file's name, where its first line starts among the program's spans,
    /// and the length of each line.
    files: Vec<(String, (u32, Vec<u32>))>,
}

byard_compiler::wire_struct! {
    Bundle { id, views, theme, face, http, open_schemes, icons, sources }
    Http { base_url, hosts }
    Sources { files }
}

impl Sources {
    /// The files `map` has.
    #[must_use]
    pub fn new(map: &SourceMap) -> Self {
        let lengths = |source: &str| {
            let lines = source.split_inclusive('\n');
            lines
                .map(|line| u32::try_from(line.len()).unwrap_or(u32::MAX))
                .collect()
        };
        Self {
            files: map
                .entries()
                .iter()
                .map(|entry| {
                    (
                        entry.file.replace('\\', "/"),
                        (entry.base, lengths(&entry.source)),
                    )
                })
                .collect(),
        }
    }

    /// `main.byd:12` for the line `span` starts on, if it is in a file.
    #[must_use]
    pub fn place(&self, span: Span) -> Option<String> {
        let (name, (base, lines)) = self
            .files
            .iter()
            .rev()
            .find(|(_, (base, _))| *base <= span.start)?;
        let mut end = *base;
        let line = lines.iter().position(|length| {
            end = end.saturating_add(*length);
            span.start < end
        })?;
        Some(format!("{name}:{}", line + 1))
    }
}

/// The face `theme` draws body text in, if it declares one: a medium body's,
/// or that of any other token for body text.
#[must_use]
pub fn body_face(theme: &Theme) -> Option<&DeclaredFont> {
    let named = ["bodyMedium", "bodyMd", "body"];
    let others = theme
        .typo_tokens()
        .filter(|token| token.starts_with("body"));
    named.into_iter().chain(others).find_map(|token| {
        let family = theme.typo(token)?.family.as_deref()?;
        theme.font(family).filter(|font| !font.icons)
    })
}

/// Why bytes are not a bundle this version can run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BundleError {
    /// They are something else, or cut short.
    NotABundle,
    /// Another version of Byard wrote them.
    OtherVersion(String),
}

impl std::fmt::Display for BundleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotABundle => {
                f.write_str("this is not a Byard web bundle, or part of it is missing")
            }
            Self::OtherVersion(theirs) => write!(
                f,
                "this bundle was built by byard {theirs} and the page runs byard {}: build it \
                 again, and serve the files `byard build --web` writes together",
                version()
            ),
        }
    }
}

impl std::error::Error for BundleError {}

/// The version a bundle names, which is the crate's and the format's: a build
/// from the repository changes the second and not the first.
fn version() -> String {
    format!("{VERSION} (format {FORMAT})")
}

impl Bundle {
    /// The faces that stand in for the system's, which a page cannot read:
    /// first the one text that names none is drawn in, then the others the
    /// program has, for the characters that one lacks.
    pub fn faces(&self) -> impl Iterator<Item = &Arc<[u8]>> {
        let body = body_face(&self.theme);
        let others = self.theme.fonts().values().filter(move |font| {
            !font.icons && !body.is_some_and(|body| Arc::ptr_eq(&body.bytes, &font.bytes))
        });
        self.face
            .iter()
            .chain(body.map(|font| &font.bytes))
            .chain(others.map(|font| &font.bytes))
    }

    /// The bundle as bytes.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Writer::default();
        MAGIC.to_string().write(&mut out);
        version().write(&mut out);
        self.write(&mut out);
        out.finish()
    }

    /// Reads [`to_bytes`](Self::to_bytes) back.
    ///
    /// # Errors
    ///
    /// [`BundleError`] when the bytes are not one, or another version's.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, BundleError> {
        let mut input = Reader::new(bytes);
        if String::read(&mut input).as_deref() != Some(MAGIC) {
            return Err(BundleError::NotABundle);
        }
        let theirs = String::read(&mut input).ok_or(BundleError::NotABundle)?;
        if theirs != version() {
            return Err(BundleError::OtherVersion(theirs));
        }
        Self::read(&mut input)
            .filter(|_| input.is_done())
            .ok_or(BundleError::NotABundle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_compiler::resolve::{PackageProvider, SourceFile, resolve_program};

    struct NoPackages;

    impl PackageProvider for NoPackages {
        fn package_files(&mut self, _: &str, name: &str) -> Result<Vec<SourceFile>, String> {
            Err(format!("no package {name}"))
        }
    }

    fn bundle() -> (Bundle, SourceMap) {
        let source = "View Main() {\n    var n = 0\n    Text(\"{n}\")\n}\n";
        let program = resolve_program(
            vec![SourceFile {
                name: "src/main.byd".to_string(),
                source: source.to_string(),
            }],
            &mut NoPackages,
        );
        assert_eq!(program.errors, []);
        let bundle = Bundle {
            id: "dev.byard.counter".to_string(),
            views: Views(program.views),
            sources: Sources::new(&program.source_map),
            icons: vec![(
                "src/close.svg".to_string(),
                MsdfGlyph {
                    bitmap: vec![7; 16],
                    width: 2,
                    height: 2,
                    px_range: 4.0,
                },
            )],
            ..Bundle::default()
        };
        (bundle, program.source_map)
    }

    #[test]
    fn a_bundle_comes_back_whole() {
        let (bundle, _) = bundle();
        let back = Bundle::from_bytes(&bundle.to_bytes()).unwrap();
        assert_eq!(back.id, bundle.id);
        assert_eq!(back.views.0, bundle.views.0);
        assert_eq!(back.icons, bundle.icons);
        assert_eq!(back.sources, bundle.sources);
        assert!(back.theme.same_tokens(&bundle.theme));
    }

    #[test]
    fn a_bundle_of_another_version_is_named_not_read() {
        let mut out = Writer::default();
        MAGIC.to_string().write(&mut out);
        "0.0.1 (format 0)".to_string().write(&mut out);
        let error = Bundle::from_bytes(&out.finish()).unwrap_err();
        assert_eq!(
            error,
            BundleError::OtherVersion("0.0.1 (format 0)".to_string())
        );
        let said = error.to_string();
        assert!(said.contains("0.0.1") && said.contains(VERSION), "{said}");
    }

    #[test]
    fn a_page_where_a_bundle_should_be_is_no_bundle() {
        let page = b"<!doctype html><title>404</title>";
        assert_eq!(
            Bundle::from_bytes(page).unwrap_err(),
            BundleError::NotABundle
        );
        let mut bytes = bundle().0.to_bytes();
        bytes.pop();
        assert_eq!(
            Bundle::from_bytes(&bytes).unwrap_err(),
            BundleError::NotABundle
        );
    }

    #[test]
    fn a_span_is_told_by_its_file_and_line() {
        let (bundle, map) = bundle();
        let source = &map.entries()[0].source;
        let at = u32::try_from(source.find("Text").unwrap()).unwrap();
        assert_eq!(
            bundle.sources.place(Span::new(at, at + 4)).as_deref(),
            Some("src/main.byd:3")
        );
        assert_eq!(bundle.sources.place(Span::new(9_000, 9_001)), None);
    }
}
