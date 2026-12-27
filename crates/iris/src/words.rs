//! Iris's spoken language and translation helpers.
//!
//! English is the source language and never loads or parses the Spanish catalog.
//! Spanish reads `es.toml` once on first use and caches it in a `OnceLock`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, OnceLock};

/// The language Iris speaks.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Language {
    /// English, the language Iris is written in.
    #[default]
    En,
    /// Spanish.
    Es,
}

impl Language {
    /// Whether this language is Spanish.
    #[must_use]
    pub fn is_spanish(self) -> bool {
        matches!(self, Self::Es)
    }
}

/// Resolves the `language` setting and optional system locale into a [`Language`].
///
/// Explicit `"es"` and `"en"` win (case-insensitive ASCII). `"system"` and any
/// unrecognized value follow `system_locale`, choosing Spanish when it starts
/// with `"es"` (case-insensitive ASCII).
#[must_use]
pub fn resolve(setting: &str, system_locale: Option<&str>) -> Language {
    if setting.eq_ignore_ascii_case("es") {
        return Language::Es;
    }
    if setting.eq_ignore_ascii_case("en") {
        return Language::En;
    }
    match system_locale {
        Some(locale) if locale.len() >= 2 && locale.as_bytes()[..2].eq_ignore_ascii_case(b"es") => {
            Language::Es
        }
        _ => Language::En,
    }
}

/// Resolves the computer's locale into a [`Language`].
#[must_use]
pub fn system() -> Language {
    let locale = sys_locale::get_locale();
    resolve("system", locale.as_deref())
}

static SPANISH: OnceLock<Arc<byard::Catalog>> = OnceLock::new();

/// Parses a TOML string table into an ordered map.
///
/// # Errors
///
/// Returns the TOML parse error when the input is not a valid string table.
pub fn parse_catalog_map(text: &str) -> Result<BTreeMap<String, String>, toml::de::Error> {
    toml::from_str(text)
}

fn spanish_catalog() -> &'static Arc<byard::Catalog> {
    SPANISH.get_or_init(|| match parse_catalog_map(include_str!("es.toml")) {
        Ok(map) => Arc::new(map.into_iter().collect()),
        Err(e) => panic!("es.toml: {e}"),
    })
}

/// Returns the compiled catalog for `lang`, or `None` for English.
///
/// Calling this for English never initializes or parses `es.toml`.
#[must_use]
pub fn catalog(lang: Language) -> Option<Arc<byard::Catalog>> {
    match lang {
        Language::En => None,
        Language::Es => Some(Arc::clone(spanish_catalog())),
    }
}

/// Looks up a static UI string in `lang`, returning `key` unchanged for English
/// or when no Spanish entry exists.
#[must_use]
pub fn tr(lang: Language, key: &'static str) -> &'static str {
    match lang {
        Language::En => key,
        Language::Es => spanish_catalog().get(key).unwrap_or(key),
    }
}

/// A display label whose English spelling also occurs as a program identifier.
/// Keep the context in the catalog key only, so translating the label leaves
/// matching element names, keyboard keys and file kinds alone.
pub(crate) fn label(lang: Language, key: &'static str) -> &'static str {
    let english = key.split_once('|').map_or(key, |(_, text)| text);
    match lang {
        Language::En => english,
        Language::Es => spanish_catalog().get(key).unwrap_or(english),
    }
}

/// Looks up a dynamic UI string in `lang`, returning `key` unchanged for English
/// or when no Spanish entry exists.
#[must_use]
pub fn tr_dyn(lang: Language, key: &str) -> &str {
    match lang {
        Language::En => key,
        Language::Es => spanish_catalog().get(key).unwrap_or(key),
    }
}

/// A typed placeholder argument for [`say`].
#[derive(Copy, Clone, Debug)]
pub enum Arg<'a> {
    /// A text slice.
    Str(&'a str),
    /// A signed integer.
    Int(i64),
    /// An unsigned 64-bit integer.
    Uint(u64),
    /// A pointer-sized unsigned integer.
    Usize(usize),
}

impl Arg<'_> {
    fn write_to(self, out: &mut String) {
        match self {
            Self::Str(s) => out.push_str(s),
            Self::Int(n) => {
                let _ = write!(out, "{n}");
            }
            Self::Uint(n) => {
                let _ = write!(out, "{n}");
            }
            Self::Usize(n) => {
                let _ = write!(out, "{n}");
            }
        }
    }
}

impl<'a> From<&'a str> for Arg<'a> {
    fn from(value: &'a str) -> Self {
        Self::Str(value)
    }
}

impl From<i64> for Arg<'_> {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<i32> for Arg<'_> {
    fn from(value: i32) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<u64> for Arg<'_> {
    fn from(value: u64) -> Self {
        Self::Uint(value)
    }
}

impl From<u32> for Arg<'_> {
    fn from(value: u32) -> Self {
        Self::Uint(u64::from(value))
    }
}

impl From<usize> for Arg<'_> {
    fn from(value: usize) -> Self {
        Self::Usize(value)
    }
}

/// Translates `pattern` in `lang` and replaces `{name}` placeholders in a single pass.
///
/// Unmatched `{...}` placeholders are preserved verbatim so translations can
/// reorder or omit placeholders freely.
#[must_use]
pub fn say(lang: Language, pattern: &str, args: &[(&str, Arg<'_>)]) -> String {
    let template = tr_dyn(lang, pattern);
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let next_open = after_open.find('{');
        let next_close = after_open.find('}');
        match (next_open, next_close) {
            // Another `{` arrived before `}`, so treat the first `{` as literal text.
            (Some(o), Some(c)) if o < c => {
                out.push('{');
                out.push_str(&after_open[..o]);
                rest = &after_open[o..];
            }
            (_, Some(close)) => {
                let name = &after_open[..close];
                if let Some((_, arg)) = args.iter().find(|(k, _)| *k == name) {
                    arg.write_to(&mut out);
                } else {
                    out.push('{');
                    out.push_str(name);
                    out.push('}');
                }
                rest = &after_open[close + 1..];
            }
            (_, None) => {
                out.push('{');
                out.push_str(after_open);
                return out;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Lowercases `c` and folds common Spanish diacritics 1-to-1 to ASCII letters.
#[must_use]
pub fn fold_char(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    match c.to_lowercase().next().unwrap_or(c) {
        'á' | 'à' | 'ä' | 'â' => 'a',
        'é' | 'è' | 'ë' | 'ê' => 'e',
        'í' | 'ì' | 'ï' | 'î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' => 'o',
        'ú' | 'ù' | 'ü' | 'û' => 'u',
        'ñ' => 'n',
        other => other,
    }
}

/// Returns `s` lowercased with Spanish diacritics folded to ASCII letters.
#[must_use]
pub fn fold_str(s: &str) -> String {
    s.chars().map(fold_char).collect()
}

/// Parses and returns all entries in `es.toml` for tests.
///
/// # Panics
///
/// Panics if `es.toml` is not a valid TOML string table.
#[cfg(test)]
#[must_use]
pub fn spanish_entries() -> BTreeMap<String, String> {
    parse_catalog_map(include_str!("es.toml")).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_picks_language() {
        assert_eq!(resolve("es", None), Language::Es);
        assert_eq!(resolve("ES", Some("en-US")), Language::Es);
        assert_eq!(resolve("en", Some("es-MX")), Language::En);
        assert_eq!(resolve("EN", Some("es-ES")), Language::En);
        assert_eq!(resolve("system", Some("es-MX")), Language::Es);
        assert_eq!(resolve("system", Some("ES_419")), Language::Es);
        assert_eq!(resolve("system", Some("es")), Language::Es);
        assert_eq!(resolve("system", Some("en-US")), Language::En);
        assert_eq!(resolve("system", Some("fr-FR")), Language::En);
        assert_eq!(resolve("system", None), Language::En);
        assert_eq!(resolve("unknown", Some("es-AR")), Language::Es);
        assert_eq!(resolve("unknown", Some("de-DE")), Language::En);
        assert!(Language::Es.is_spanish());
        assert!(!Language::En.is_spanish());
    }

    #[test]
    fn fold_strips_spanish_accents_and_case() {
        assert_eq!(fold_char('Á'), 'a');
        assert_eq!(fold_char('É'), 'e');
        assert_eq!(fold_char('Í'), 'i');
        assert_eq!(fold_char('Ó'), 'o');
        assert_eq!(fold_char('Ú'), 'u');
        assert_eq!(fold_char('Ü'), 'u');
        assert_eq!(fold_char('Ñ'), 'n');
        assert_eq!(fold_char('Z'), 'z');
        assert_eq!(
            fold_str("Configuración de tamaño y diseño"),
            "configuracion de tamano y diseno"
        );
    }

    #[test]
    fn tr_english_returns_same_slice_without_loading_catalog() {
        let key = "Appearance";
        let out = tr(Language::En, key);
        assert!(std::ptr::eq(key, out));
        assert!(catalog(Language::En).is_none());
    }

    #[test]
    fn say_reorders_and_preserves_missing_placeholders() {
        let out = say(
            Language::En,
            "{count} items in {where} and {missing}",
            &[("where", Arg::from("docs")), ("count", Arg::from(3_usize))],
        );
        assert_eq!(out, "3 items in docs and {missing}");

        let unclosed = say(Language::En, "bad {open {n}", &[("n", Arg::from(7_i32))]);
        assert_eq!(unclosed, "bad {open 7");

        let trailing = say(Language::En, "end {x", &[("x", Arg::from(1_u64))]);
        assert_eq!(trailing, "end {x");
    }

    #[test]
    fn es_toml_parses_cleanly() {
        let entries = spanish_entries();
        assert!(entries.is_empty() || entries.keys().all(|k| !k.is_empty()));
    }
}
