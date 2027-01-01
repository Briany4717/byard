//! Runtime string translation table for compiled views (`byard::Words`).
//!
//! Plain strings return borrowed static slices when no table is active or when
//! no translation matches. Interpolated templates replace `{placeholder}` slots
//! in a single pass and unescape Byld escapes only in the template's literal
//! text segments.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use byard_core::i18n::{LayoutDirection, Locale, PluralForms};
use rustc_hash::FxHashMap;

#[derive(Debug)]
struct Entry {
    raw: Arc<str>,
    plain: Box<str>,
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw
    }
}

impl Eq for Entry {}

/// Read-only translation entries keyed by exact Byld source text between quotes.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Table {
    entries: FxHashMap<Box<str>, Entry>,
    locale: Option<Locale>,
    plurals: FxHashMap<Box<str>, PluralForms>,
}

impl Table {
    /// Builds a table from raw `(source_key, replacement)` pairs.
    pub fn from_entries(
        entries: impl IntoIterator<Item = (impl Into<Box<str>>, impl Into<Arc<str>>)>,
    ) -> Self {
        let entries = entries
            .into_iter()
            .map(|(k, v)| {
                let raw: Arc<str> = v.into();
                let plain = unescape_byld(&raw).into_boxed_str();
                (k.into(), Entry { raw, plain })
            })
            .collect();
        Self {
            entries,
            locale: None,
            plurals: FxHashMap::default(),
        }
    }

    /// Attaches a BCP-47 [`Locale`] to this table for plural selection and layout direction.
    #[must_use]
    pub fn with_locale(mut self, locale: Locale) -> Self {
        self.locale = Some(locale);
        self
    }

    /// Returns the attached [`Locale`], if any.
    #[must_use]
    pub fn locale(&self) -> Option<&Locale> {
        self.locale.as_ref()
    }

    /// Returns the layout direction implied by the attached locale (LTR when unset).
    #[must_use]
    pub fn direction(&self) -> LayoutDirection {
        self.locale
            .as_ref()
            .map_or(LayoutDirection::Ltr, Locale::direction)
    }

    /// Registers CLDR cardinal plural templates for `key`.
    #[must_use]
    pub fn with_plural(mut self, key: impl Into<Box<str>>, forms: PluralForms) -> Self {
        self.plurals.insert(key.into(), forms);
        self
    }

    /// Formats the plural entry for `key` and `count` using the table's locale
    /// (falling back to English rules when no locale is attached).
    #[must_use]
    pub fn plural(&self, key: &str, count: i64) -> Option<String> {
        let forms = self.plurals.get(key)?;
        let locale = self.locale.as_ref().unwrap_or_else(|| Locale::english());
        Some(forms.format(locale, count))
    }

    /// Returns the raw replacement text for `key`, if present.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Arc<str>> {
        self.entries.get(key).map(|entry| &entry.raw)
    }

    /// Returns `true` when the table has no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Shared slot holding the active translation table for a compiled runtime.
pub struct Slot {
    table: Mutex<Option<Arc<Table>>>,
    revision: AtomicU64,
    wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl Slot {
    /// Creates a slot with `initial` active at revision `0`.
    #[must_use]
    pub fn new(initial: Option<Arc<Table>>) -> Self {
        Self {
            table: Mutex::new(initial),
            revision: AtomicU64::new(0),
            wake: Mutex::new(None),
        }
    }

    /// Returns the current table, if any.
    #[must_use]
    pub fn table(&self) -> Option<Arc<Table>> {
        self.table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone)
    }

    /// Monotonic revision incremented on every [`Self::replace`].
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Replaces the active table, increments the revision, and wakes the host.
    pub fn replace(&self, next: Option<Arc<Table>>) {
        {
            let mut guard = self.table.lock().unwrap_or_else(PoisonError::into_inner);
            let same = match (guard.as_ref(), next.as_ref()) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
                (None, None) => true,
                _ => false,
            };
            if same {
                return;
            }
            *guard = next;
        }
        self.revision.fetch_add(1, Ordering::Release);
        let wake = self
            .wake
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone);
        if let Some(wake) = wake {
            wake();
        }
    }

    /// Installs the host wakeup callback invoked after [`Self::replace`].
    pub fn set_wake(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        *self.wake.lock().unwrap_or_else(PoisonError::into_inner) = Some(wake);
    }
}

thread_local! {
    static ACTIVE_SET: Cell<bool> = const { Cell::new(false) };
    static ACTIVE: RefCell<Option<Arc<Table>>> = const { RefCell::new(None) };
}

/// Restores the previously active translation table when dropped.
pub struct Guard {
    previous: Option<Arc<Table>>,
    touched: bool,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if !self.touched {
            return;
        }
        let prev = self.previous.take();
        ACTIVE_SET.with(|flag| flag.set(prev.is_some()));
        ACTIVE.with(|slot| {
            *slot.borrow_mut() = prev;
        });
    }
}

/// Activates `table` on the current thread until the returned guard drops.
#[must_use]
pub fn enter(table: Option<Arc<Table>>) -> Guard {
    if table.is_none() && !ACTIVE_SET.with(Cell::get) {
        return Guard {
            previous: None,
            touched: false,
        };
    }
    ACTIVE_SET.with(|flag| flag.set(table.is_some()));
    let previous = ACTIVE.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), table));
    Guard {
        previous,
        touched: true,
    }
}

/// Returns the layout direction of the active translation table, or LTR when
/// none is active.
#[inline]
#[must_use]
pub fn current_direction() -> LayoutDirection {
    if !ACTIVE_SET.with(Cell::get) {
        return LayoutDirection::Ltr;
    }
    ACTIVE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map_or(LayoutDirection::Ltr, |table| table.direction())
    })
}

/// Runs `run` with translations suspended so literals nested inside a matched
/// interpolated template keep their source text, matching `Catalog::put_in`.
pub fn with_plain<R>(run: impl FnOnce() -> R) -> R {
    let _guard = enter(None);
    run()
}

/// Translates a plain literal whose source text equals `fallback`.
#[inline]
#[must_use]
pub fn tr(fallback: &'static str) -> Cow<'static, str> {
    tr_key(fallback, fallback)
}

/// Translates a plain literal keyed by exact Byld source text `key`.
#[inline]
#[must_use]
pub fn tr_key(key: &str, fallback: &'static str) -> Cow<'static, str> {
    if !ACTIVE_SET.with(Cell::get) {
        return Cow::Borrowed(fallback);
    }
    let found = ACTIVE.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|table| table.entries.get(key))
            .map(|entry| String::from(&*entry.plain))
    });
    match found {
        Some(text) => Cow::Owned(text),
        None => Cow::Borrowed(fallback),
    }
}

/// Looks up a raw interpolated template by exact Byld source text `key`.
#[inline]
#[must_use]
pub fn template(key: &str) -> Option<Arc<str>> {
    if !ACTIVE_SET.with(Cell::get) {
        return None;
    }
    ACTIVE.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|table| table.get(key).map(Arc::clone))
    })
}

/// Substitutes `{placeholder}` entries in `template` in a single pass and
/// unescapes Byld escape sequences in literal segments only.
#[must_use]
pub fn fill(template: &str, args: &[(&str, String)]) -> String {
    let extra: usize = args.iter().map(|(_, v)| v.len()).sum();
    let mut out = String::with_capacity(template.len() + extra);
    let bytes = template.as_bytes();
    let mut at = 0usize;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => {
                at += write_escape(template, at, &mut out);
            }
            b'{' => {
                if let Some(close) = closing_brace(bytes, at + 1) {
                    let key = &template[at + 1..close];
                    if let Some((_, val)) = args.iter().find(|(k, _)| *k == key) {
                        out.push_str(val);
                    } else {
                        out.push('{');
                        out.push_str(key);
                        out.push('}');
                    }
                    at = close + 1;
                } else {
                    out.push('{');
                    at += 1;
                }
            }
            _ => {
                let start = at;
                at += 1;
                while at < bytes.len() && bytes[at] != b'\\' && bytes[at] != b'{' {
                    at += 1;
                }
                out.push_str(&template[start..at]);
            }
        }
    }
    out
}

/// Finds the matching `}` for an interpolation placeholder starting at `at`,
/// honoring nested braces and quoted literals inside the expression.
fn closing_brace(bytes: &[u8], mut at: usize) -> Option<usize> {
    let mut depth = 0usize;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => {
                at += 2;
                continue;
            }
            b'"' => {
                at += 1;
                while at < bytes.len() {
                    match bytes[at] {
                        b'\\' => {
                            at += 2;
                            continue;
                        }
                        b'"' => break,
                        _ => {}
                    }
                    at += 1;
                }
            }
            b'{' => depth += 1,
            b'}' if depth == 0 => return Some(at),
            b'}' => depth -= 1,
            _ => {}
        }
        at += 1;
    }
    None
}

fn unescape_byld(raw: &str) -> String {
    if !raw.contains('\\') {
        return String::from(raw);
    }
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut at = 0usize;
    while at < bytes.len() {
        if bytes[at] == b'\\' {
            at += write_escape(raw, at, &mut out);
        } else {
            let start = at;
            at += 1;
            while at < bytes.len() && bytes[at] != b'\\' {
                at += 1;
            }
            out.push_str(&raw[start..at]);
        }
    }
    out
}

fn write_escape(raw: &str, at: usize, out: &mut String) -> usize {
    let rest = &raw[at + 1..];
    let Some(ch) = rest.chars().next() else {
        out.push('\\');
        return 1;
    };
    match ch {
        'n' => out.push('\n'),
        'r' => out.push('\r'),
        't' => out.push('\t'),
        '\\' => out.push('\\'),
        '"' => out.push('"'),
        '{' => out.push('{'),
        '}' => out.push('}'),
        '0' => out.push('\0'),
        other => {
            out.push('\\');
            out.push(other);
        }
    }
    1 + ch.len_utf8()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_lookup_returns_borrowed_fallback_when_inactive_or_missing() {
        assert!(matches!(tr("Save"), Cow::Borrowed("Save")));
        let table = Arc::new(Table::from_entries([("Save", "Guardar")]));
        let _g = enter(Some(table));
        assert_eq!(tr("Save").as_ref(), "Guardar");
        assert!(matches!(tr("Open"), Cow::Borrowed("Open")));
    }

    #[test]
    fn escapes_and_interpolated_reordering_match_byld_rules() {
        let table = Arc::new(Table::from_entries([
            (r"\nStopped.\n", r"\nDetenido.\n"),
            ("{n} files", "Archivos: {n}"),
            (
                r#"{gone?.app ?? "The app"} stopped"#,
                r#"{gone?.app ?? "The app"} se detuvo"#,
            ),
        ]));
        let _g = enter(Some(table));
        assert_eq!(
            tr_key(r"\nStopped.\n", "\nStopped.\n").as_ref(),
            "\nDetenido.\n"
        );
        let tpl = template("{n} files").unwrap();
        assert_eq!(fill(&tpl, &[("n", "3".to_owned())]), "Archivos: 3");
        let nested = template(r#"{gone?.app ?? "The app"} stopped"#).unwrap();
        assert_eq!(
            fill(&nested, &[(r#"gone?.app ?? "The app""#, "Iris".to_owned())]),
            "Iris se detuvo"
        );
    }

    #[test]
    fn with_plain_suspends_and_restores_active_table() {
        let table = Arc::new(Table::from_entries([("Save", "Guardar")]));
        let _g = enter(Some(table));
        assert_eq!(tr("Save").as_ref(), "Guardar");
        assert_eq!(with_plain(|| tr("Save").into_owned()), "Save");
        assert_eq!(tr("Save").as_ref(), "Guardar");
    }

    #[test]
    fn slot_bumps_revision_and_wakes_only_on_change() {
        let slot = Slot::new(None);
        let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = Arc::clone(&wakes);
        slot.set_wake(Arc::new(move || {
            seen.fetch_add(1, Ordering::Relaxed);
        }));
        let es = Arc::new(Table::from_entries([("Yes", "Sí")]));
        slot.replace(Some(Arc::clone(&es)));
        slot.replace(Some(Arc::clone(&es)));
        slot.replace(Some(Arc::new(Table::from_entries([("Yes", "Sí")]))));
        assert_eq!(slot.revision(), 1);
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        slot.replace(None);
        assert_eq!(slot.revision(), 2);
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn table_supports_locale_direction_and_plurals() {
        let ru = Locale::parse("ru-RU").unwrap();
        let he = Locale::parse("he-IL").unwrap();
        let table = Table::from_entries([("Save", "Сохранить")])
            .with_locale(ru)
            .with_plural(
                "files",
                PluralForms::new("{n} файлов")
                    .with_one("{n} файл")
                    .with_few("{n} файла")
                    .with_many("{n} файлов"),
            );
        assert_eq!(table.direction(), LayoutDirection::Ltr);
        assert_eq!(table.plural("files", 1).as_deref(), Some("1 файл"));
        assert_eq!(table.plural("files", 3).as_deref(), Some("3 файла"));
        assert_eq!(table.plural("files", 11).as_deref(), Some("11 файлов"));

        let rtl = Table::default().with_locale(he);
        assert_eq!(rtl.direction(), LayoutDirection::Rtl);

        let fallback = Table::default()
            .with_plural("items", PluralForms::new("{n} items").with_one("{n} item"));
        assert_eq!(fallback.plural("items", 1).as_deref(), Some("1 item"));
        assert_eq!(fallback.plural("items", 4).as_deref(), Some("4 items"));
    }

    #[test]
    fn inactive_enter_none_stays_borrowed_and_preserves_state() {
        assert!(!ACTIVE_SET.with(Cell::get));
        {
            let _g = enter(None);
            assert!(!ACTIVE_SET.with(Cell::get));
            assert!(matches!(tr("Hello"), Cow::Borrowed("Hello")));
            assert!(template("{n} items").is_none());
        }
        assert!(!ACTIVE_SET.with(Cell::get));
    }
}
