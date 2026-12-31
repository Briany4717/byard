//! Locale metadata, cardinal plural selection, regional number formatting,
//! and basic `BiDi` direction helpers.

use std::fmt::Write as _;

/// Writing and layout flow direction for containers and text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LayoutDirection {
    /// Left-to-right flow (default).
    #[default]
    Ltr,
    /// Right-to-left flow, mirroring horizontal flex order and spacing.
    Rtl,
}

impl LayoutDirection {
    /// Parses a Byld keyword (`"ltr"` or `"rtl"`).
    #[must_use]
    pub fn from_keyword(word: &str) -> Option<Self> {
        match word {
            "ltr" => Some(Self::Ltr),
            "rtl" => Some(Self::Rtl),
            _ => None,
        }
    }

    /// Returns the canonical Byld keyword.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Ltr => "ltr",
            Self::Rtl => "rtl",
        }
    }

    /// Returns `true` when flow is right-to-left.
    #[must_use]
    pub const fn is_rtl(self) -> bool {
        matches!(self, Self::Rtl)
    }
}

/// CLDR cardinal plural categories.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PluralCategory {
    /// Zero form (used in languages such as Arabic).
    Zero,
    /// Singular form.
    One,
    /// Dual form (used in languages such as Arabic).
    Two,
    /// Few form (used in Slavic and Arabic plural rules).
    Few,
    /// Many form (used in Slavic and Arabic plural rules).
    Many,
    /// General fallback form.
    #[default]
    Other,
}

/// Parsed BCP-47 locale identifier with normalized casing.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Locale {
    language: Box<str>,
    script: Option<Box<str>>,
    region: Option<Box<str>>,
}

impl Locale {
    /// Parses a BCP-47 locale tag such as `"en"`, `"es-MX"`, `"ar_SA"`, or
    /// `"zh-Hans-CN"`. Returns `None` for empty or malformed tags.
    #[must_use]
    pub fn parse(tag: &str) -> Option<Self> {
        let trimmed = tag.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut parts = trimmed.split(['-', '_']);
        let raw_lang = parts.next()?;
        if !(2..=3).contains(&raw_lang.len()) || !raw_lang.bytes().all(|b| b.is_ascii_alphabetic())
        {
            return None;
        }
        let language: Box<str> = raw_lang.to_ascii_lowercase().into_boxed_str();
        let mut script: Option<Box<str>> = None;
        let mut region: Option<Box<str>> = None;

        for part in parts {
            if part.is_empty() {
                return None;
            }
            if part.len() == 4 && part.bytes().all(|b| b.is_ascii_alphabetic()) {
                if script.is_some() || region.is_some() {
                    return None;
                }
                let mut normalized = part.to_ascii_lowercase();
                if let Some(first) = normalized.get_mut(0..1) {
                    first.make_ascii_uppercase();
                }
                script = Some(normalized.into_boxed_str());
            } else if (part.len() == 2 && part.bytes().all(|b| b.is_ascii_alphabetic()))
                || (part.len() == 3 && part.bytes().all(|b| b.is_ascii_digit()))
            {
                if region.is_some() {
                    return None;
                }
                region = Some(part.to_ascii_uppercase().into_boxed_str());
            } else {
                return None;
            }
        }

        Some(Self {
            language,
            script,
            region,
        })
    }

    /// Lowercase primary language subtag (for example `"es"` or `"ar"`).
    #[must_use]
    pub fn language(&self) -> &str {
        &self.language
    }

    /// Optional title-cased 4-letter ISO 15924 script subtag.
    #[must_use]
    pub fn script(&self) -> Option<&str> {
        self.script.as_deref()
    }

    /// Optional uppercase region subtag (ISO 3166-1 alpha-2 or UN M.49 3-digit).
    #[must_use]
    pub fn region(&self) -> Option<&str> {
        self.region.as_deref()
    }

    /// Formats the locale in canonical hyphenated BCP-47 casing.
    #[must_use]
    pub fn to_tag(&self) -> String {
        let mut out = String::from(&*self.language);
        if let Some(script) = &self.script {
            out.push('-');
            out.push_str(script);
        }
        if let Some(region) = &self.region {
            out.push('-');
            out.push_str(region);
        }
        out
    }

    /// Returns `true` for right-to-left scripts or primary languages.
    #[must_use]
    pub fn is_rtl(&self) -> bool {
        if let Some(script) = self.script.as_deref() {
            return matches!(script, "Arab" | "Hebr" | "Syrc" | "Thaa" | "Nkoo" | "Adlm");
        }
        matches!(
            self.language.as_ref(),
            "ar" | "he" | "iw" | "fa" | "ur" | "yi" | "ps" | "sd" | "ug" | "dv" | "ku" | "ckb"
        )
    }

    /// Default layout direction for this locale.
    #[must_use]
    pub fn direction(&self) -> LayoutDirection {
        if self.is_rtl() {
            LayoutDirection::Rtl
        } else {
            LayoutDirection::Ltr
        }
    }

    /// Selects the CLDR cardinal plural category for integer `n`.
    #[must_use]
    pub fn plural_category(&self, n: i64) -> PluralCategory {
        let abs = n.unsigned_abs();
        let mod10 = abs % 10;
        let mod100 = abs % 100;
        match self.language.as_ref() {
            "ar" => match abs {
                0 => PluralCategory::Zero,
                1 => PluralCategory::One,
                2 => PluralCategory::Two,
                _ if (3..=10).contains(&mod100) => PluralCategory::Few,
                _ if (11..=99).contains(&mod100) => PluralCategory::Many,
                _ => PluralCategory::Other,
            },
            "pl" => {
                if abs == 1 {
                    PluralCategory::One
                } else if (2..=4).contains(&mod10) && !(12..=14).contains(&mod100) {
                    PluralCategory::Few
                } else {
                    PluralCategory::Many
                }
            }
            "ru" | "uk" | "be" | "sr" | "hr" | "bs" => {
                if mod10 == 1 && mod100 != 11 {
                    PluralCategory::One
                } else if (2..=4).contains(&mod10) && !(12..=14).contains(&mod100) {
                    PluralCategory::Few
                } else {
                    PluralCategory::Many
                }
            }
            "cs" | "sk" => match abs {
                1 => PluralCategory::One,
                2..=4 => PluralCategory::Few,
                _ => PluralCategory::Other,
            },
            "fr" | "pt" => {
                if abs <= 1 {
                    PluralCategory::One
                } else {
                    PluralCategory::Other
                }
            }
            "ja" | "zh" | "ko" | "vi" | "th" | "id" | "ms" | "tr" => PluralCategory::Other,
            _ => {
                if abs == 1 {
                    PluralCategory::One
                } else {
                    PluralCategory::Other
                }
            }
        }
    }

    /// Regional number, percent, and currency formatting rules.
    #[must_use]
    pub fn number_format(&self) -> NumberFormat {
        let lang = self.language.as_ref();
        let region = self.region.as_deref();
        match (lang, region) {
            ("es", Some("MX" | "US" | "PR" | "GT" | "HN" | "NI" | "PA" | "SV" | "DO")) => {
                NumberFormat {
                    decimal: '.',
                    grouping: ',',
                    percent_sep: "",
                    currency_suffix: false,
                    currency_sep: "",
                }
            }
            ("fr" | "ru" | "uk" | "pl" | "cs" | "sk" | "sv" | "fi", _) => NumberFormat {
                decimal: ',',
                grouping: '\u{a0}',
                percent_sep: "\u{a0}",
                currency_suffix: true,
                currency_sep: "\u{a0}",
            },
            ("de" | "es" | "it" | "pt", _) => NumberFormat {
                decimal: ',',
                grouping: '.',
                percent_sep: "\u{a0}",
                currency_suffix: true,
                currency_sep: "\u{a0}",
            },
            ("nl", _) => NumberFormat {
                decimal: ',',
                grouping: '.',
                percent_sep: "",
                currency_suffix: false,
                currency_sep: "\u{a0}",
            },
            ("ar", _) => NumberFormat {
                decimal: ',',
                grouping: '.',
                percent_sep: "",
                currency_suffix: true,
                currency_sep: "\u{a0}",
            },
            _ => NumberFormat::US,
        }
    }

    /// Formats an integer with this locale's grouping separator.
    #[must_use]
    pub fn format_int(&self, value: i64) -> String {
        self.number_format().format_int(value)
    }

    /// Formats a decimal number with fixed fractional digits and locale separators.
    #[must_use]
    pub fn format_decimal(&self, value: f64, fraction_digits: usize) -> String {
        self.number_format().format_decimal(value, fraction_digits)
    }

    /// Formats a ratio (`0.25` -> `"25%"` or `"25\u{a0}%"`).
    #[must_use]
    pub fn format_percent(&self, ratio: f64, fraction_digits: usize) -> String {
        self.number_format().format_percent(ratio, fraction_digits)
    }

    /// Formats a currency amount using the supplied currency symbol.
    #[must_use]
    pub fn format_currency(&self, amount: f64, symbol: &str, fraction_digits: usize) -> String {
        self.number_format()
            .format_currency(amount, symbol, fraction_digits)
    }
}

/// Separator and affix rules for formatting numbers in a locale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NumberFormat {
    /// Decimal point character (`'.'` or `','`).
    pub decimal: char,
    /// Thousands grouping separator (`','`, `'.'`, or `'\u{a0}'`).
    pub grouping: char,
    /// Separator placed before `'%'`.
    pub percent_sep: &'static str,
    /// Whether currency symbols follow the numeric amount.
    pub currency_suffix: bool,
    /// Separator placed between currency symbol and numeric amount.
    pub currency_sep: &'static str,
}

impl NumberFormat {
    const US: Self = Self {
        decimal: '.',
        grouping: ',',
        percent_sep: "",
        currency_suffix: false,
        currency_sep: "",
    };

    /// Formats a signed 64-bit integer with 3-digit grouping.
    #[must_use]
    pub fn format_int(self, value: i64) -> String {
        let mut out = String::new();
        if value < 0 {
            out.push('-');
        }
        let digits = value.unsigned_abs().to_string();
        push_grouped(&mut out, &digits, self.grouping);
        out
    }

    /// Formats a floating-point number with `fraction_digits` digits after the
    /// locale decimal separator (clamped to `12`). Non-finite inputs return
    /// their standard Rust text form.
    #[must_use]
    pub fn format_decimal(self, value: f64, fraction_digits: usize) -> String {
        if !value.is_finite() {
            return value.to_string();
        }
        let digits = fraction_digits.min(12);
        let negative = value.is_sign_negative();
        let abs = value.abs();
        let raw = format!("{abs:.digits$}");
        let (int_part, frac_part) = match raw.split_once('.') {
            Some((i, f)) => (i, Some(f)),
            None => (raw.as_str(), None),
        };
        let all_zero = int_part.bytes().all(|b| b == b'0')
            && frac_part.is_none_or(|f| f.bytes().all(|b| b == b'0'));
        let mut out = String::with_capacity(raw.len() + raw.len() / 3 + 1);
        if negative && !all_zero {
            out.push('-');
        }
        push_grouped(&mut out, int_part, self.grouping);
        if let Some(frac) = frac_part {
            out.push(self.decimal);
            out.push_str(frac);
        }
        out
    }

    /// Formats a ratio (`0.25` -> `"25%"` or `"25\u{a0}%"`).
    #[must_use]
    pub fn format_percent(self, ratio: f64, fraction_digits: usize) -> String {
        if !ratio.is_finite() {
            return ratio.to_string();
        }
        let mut out = self.format_decimal(ratio * 100.0, fraction_digits);
        out.push_str(self.percent_sep);
        out.push('%');
        out
    }

    /// Formats a currency amount using the locale's symbol placement and sign.
    #[must_use]
    pub fn format_currency(self, amount: f64, symbol: &str, fraction_digits: usize) -> String {
        if !amount.is_finite() {
            return amount.to_string();
        }
        let digits = fraction_digits.min(12);
        let formatted_abs = self.format_decimal(amount.abs(), digits);
        let is_zero = formatted_abs
            .chars()
            .all(|ch| !ch.is_ascii_digit() || ch == '0');
        let negative = amount.is_sign_negative() && !is_zero;
        let mut out = String::with_capacity(formatted_abs.len() + symbol.len() + 4);
        if negative {
            out.push('-');
        }
        if self.currency_suffix {
            let _ = write!(out, "{formatted_abs}{}{symbol}", self.currency_sep);
        } else {
            let _ = write!(out, "{symbol}{}{formatted_abs}", self.currency_sep);
        }
        out
    }
}

fn push_grouped(out: &mut String, digits: &str, sep: char) {
    let len = digits.len();
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx) % 3 == 0 {
            out.push(sep);
        }
        out.push(ch);
    }
}

/// Localized templates keyed by CLDR cardinal plural category.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluralForms {
    zero: Option<Box<str>>,
    one: Option<Box<str>>,
    two: Option<Box<str>>,
    few: Option<Box<str>>,
    many: Option<Box<str>>,
    other: Box<str>,
}

impl PluralForms {
    /// Creates plural forms with the required fallback `other` template.
    #[must_use]
    pub fn new(other: impl Into<Box<str>>) -> Self {
        Self {
            other: other.into(),
            ..Self::default()
        }
    }

    /// Sets the `zero` template.
    #[must_use]
    pub fn with_zero(mut self, template: impl Into<Box<str>>) -> Self {
        self.zero = Some(template.into());
        self
    }

    /// Sets the `one` template.
    #[must_use]
    pub fn with_one(mut self, template: impl Into<Box<str>>) -> Self {
        self.one = Some(template.into());
        self
    }

    /// Sets the `two` template.
    #[must_use]
    pub fn with_two(mut self, template: impl Into<Box<str>>) -> Self {
        self.two = Some(template.into());
        self
    }

    /// Sets the `few` template.
    #[must_use]
    pub fn with_few(mut self, template: impl Into<Box<str>>) -> Self {
        self.few = Some(template.into());
        self
    }

    /// Sets the `many` template.
    #[must_use]
    pub fn with_many(mut self, template: impl Into<Box<str>>) -> Self {
        self.many = Some(template.into());
        self
    }

    /// Returns the template for `category`, falling back to `other`.
    #[must_use]
    pub fn select(&self, category: PluralCategory) -> &str {
        match category {
            PluralCategory::Zero => self.zero.as_deref().unwrap_or(&self.other),
            PluralCategory::One => self.one.as_deref().unwrap_or(&self.other),
            PluralCategory::Two => self.two.as_deref().unwrap_or(&self.other),
            PluralCategory::Few => self.few.as_deref().unwrap_or(&self.other),
            PluralCategory::Many => self.many.as_deref().unwrap_or(&self.other),
            PluralCategory::Other => &self.other,
        }
    }

    /// Picks the template matching `count` in `locale` and substitutes `{n}`
    /// and `{count}` with the locale-formatted integer.
    #[must_use]
    pub fn format(&self, locale: &Locale, count: i64) -> String {
        let template = self.select(locale.plural_category(count));
        let formatted = locale.format_int(count);
        template
            .replace("{n}", &formatted)
            .replace("{count}", &formatted)
    }
}

/// First-strong Unicode `BiDi` heuristic returning the base direction of `text`.
/// Falls back to [`LayoutDirection::Ltr`] when no strong letter is present.
#[must_use]
pub fn detect_text_direction(text: &str) -> LayoutDirection {
    for ch in text.chars() {
        if is_strong_rtl(ch) {
            return LayoutDirection::Rtl;
        }
        if ch.is_alphabetic() {
            return LayoutDirection::Ltr;
        }
    }
    LayoutDirection::Ltr
}

const fn is_strong_rtl(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0590..=0x05FF
            | 0x0600..=0x06FF
            | 0x0700..=0x08FF
            | 0xFB1D..=0xFDFF
            | 0xFE70..=0xFEFF
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_normalizes_bcp47_locales() {
        let loc = Locale::parse("  zh_hans_cn ").unwrap();
        assert_eq!(loc.language(), "zh");
        assert_eq!(loc.script(), Some("Hans"));
        assert_eq!(loc.region(), Some("CN"));
        assert_eq!(loc.to_tag(), "zh-Hans-CN");
        assert!(!loc.is_rtl());

        let ar = Locale::parse("AR-sa").unwrap();
        assert_eq!(ar.to_tag(), "ar-SA");
        assert!(ar.is_rtl());
        assert_eq!(ar.direction(), LayoutDirection::Rtl);

        let he = Locale::parse("he-IL").unwrap();
        assert!(he.is_rtl());
        let sr = Locale::parse("sr-Cyrl-RS").unwrap();
        assert_eq!(sr.to_tag(), "sr-Cyrl-RS");
        assert!(!sr.is_rtl());
        let sd_arab = Locale::parse("sd-Arab-PK").unwrap();
        assert!(sd_arab.is_rtl());
        let sd_deva = Locale::parse("sd-Deva-IN").unwrap();
        assert!(!sd_deva.is_rtl());

        for bad in [
            "",
            "e",
            "1234",
            "en-",
            "en-US-extra-bad",
            "en-12",
            "en-ABCD-EFGH",
        ] {
            assert_eq!(Locale::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn selects_cldr_cardinal_plural_categories() {
        let en = Locale::parse("en-US").unwrap();
        assert_eq!(en.plural_category(0), PluralCategory::Other);
        assert_eq!(en.plural_category(1), PluralCategory::One);
        assert_eq!(en.plural_category(-1), PluralCategory::One);
        assert_eq!(en.plural_category(2), PluralCategory::Other);

        let fr = Locale::parse("fr-FR").unwrap();
        assert_eq!(fr.plural_category(0), PluralCategory::One);
        assert_eq!(fr.plural_category(1), PluralCategory::One);
        assert_eq!(fr.plural_category(2), PluralCategory::Other);

        let ru = Locale::parse("ru-RU").unwrap();
        assert_eq!(ru.plural_category(1), PluralCategory::One);
        assert_eq!(ru.plural_category(21), PluralCategory::One);
        assert_eq!(ru.plural_category(2), PluralCategory::Few);
        assert_eq!(ru.plural_category(24), PluralCategory::Few);
        assert_eq!(ru.plural_category(11), PluralCategory::Many);
        assert_eq!(ru.plural_category(14), PluralCategory::Many);
        assert_eq!(ru.plural_category(5), PluralCategory::Many);

        let pl = Locale::parse("pl-PL").unwrap();
        assert_eq!(pl.plural_category(1), PluralCategory::One);
        assert_eq!(pl.plural_category(2), PluralCategory::Few);
        assert_eq!(pl.plural_category(22), PluralCategory::Few);
        assert_eq!(pl.plural_category(12), PluralCategory::Many);
        assert_eq!(pl.plural_category(21), PluralCategory::Many);

        let ar = Locale::parse("ar-SA").unwrap();
        assert_eq!(ar.plural_category(0), PluralCategory::Zero);
        assert_eq!(ar.plural_category(1), PluralCategory::One);
        assert_eq!(ar.plural_category(2), PluralCategory::Two);
        assert_eq!(ar.plural_category(3), PluralCategory::Few);
        assert_eq!(ar.plural_category(110), PluralCategory::Few);
        assert_eq!(ar.plural_category(11), PluralCategory::Many);
        assert_eq!(ar.plural_category(199), PluralCategory::Many);
        assert_eq!(ar.plural_category(100), PluralCategory::Other);

        let ja = Locale::parse("ja-JP").unwrap();
        for n in [0, 1, 2, 5, 100] {
            assert_eq!(ja.plural_category(n), PluralCategory::Other);
        }
    }

    #[test]
    fn formats_regional_numbers_percents_and_currencies() {
        let en = Locale::parse("en-US").unwrap();
        assert_eq!(en.format_int(1_234_567), "1,234,567");
        assert_eq!(en.format_int(-42_000), "-42,000");
        assert_eq!(en.format_decimal(1234.5, 2), "1,234.50");
        assert_eq!(en.format_decimal(-0.0, 2), "0.00");
        assert_eq!(en.format_percent(0.256, 1), "25.6%");
        assert_eq!(en.format_currency(-19.5, "$", 2), "-$19.50");
        assert_eq!(en.format_currency(-0.001, "$", 2), "$0.00");

        let es_mx = Locale::parse("es-MX").unwrap();
        assert_eq!(es_mx.format_decimal(1234.5, 2), "1,234.50");
        assert_eq!(es_mx.format_currency(99.9, "$", 2), "$99.90");

        let es_es = Locale::parse("es-ES").unwrap();
        assert_eq!(es_es.format_decimal(1234.5, 2), "1.234,50");
        assert_eq!(es_es.format_percent(0.5, 0), "50\u{a0}%");
        assert_eq!(es_es.format_currency(12.34, "€", 2), "12,34\u{a0}€");

        let de = Locale::parse("de-DE").unwrap();
        assert_eq!(de.format_int(1_000_000), "1.000.000");
        assert_eq!(de.format_decimal(9.876, 2), "9,88");

        let fr = Locale::parse("fr-FR").unwrap();
        assert_eq!(fr.format_int(1_234_567), "1\u{a0}234\u{a0}567");
        assert_eq!(fr.format_decimal(12.5, 1), "12,5");
        assert_eq!(fr.format_percent(0.125, 1), "12,5\u{a0}%");
        assert_eq!(fr.format_currency(7.5, "€", 2), "7,50\u{a0}€");

        let ar = Locale::parse("ar-SA").unwrap();
        assert_eq!(ar.format_decimal(1234.5, 2), "1.234,50");
        assert_eq!(ar.format_currency(50.0, "ر.س", 2), "50,00\u{a0}ر.س");

        let ja = Locale::parse("ja-JP").unwrap();
        assert_eq!(ja.format_currency(1500.0, "¥", 0), "¥1,500");

        assert_eq!(en.format_decimal(f64::NAN, 2), "NaN");
        assert_eq!(en.format_int(i64::MIN), "-9,223,372,036,854,775,808");
    }

    #[test]
    fn plural_forms_select_fallback_and_format() {
        let forms = PluralForms::new("{count} files")
            .with_zero("no files")
            .with_one("{n} file")
            .with_two("two files");
        let en = Locale::parse("en-US").unwrap();
        let ar = Locale::parse("ar-SA").unwrap();
        assert_eq!(forms.format(&en, 1), "1 file");
        assert_eq!(forms.format(&en, 1200), "1,200 files");
        assert_eq!(forms.format(&ar, 0), "no files");
        assert_eq!(forms.format(&ar, 2), "two files");
        assert_eq!(forms.format(&ar, 5), "5 files");
    }

    #[test]
    fn detects_text_direction_using_first_strong_char() {
        assert_eq!(detect_text_direction("Hello"), LayoutDirection::Ltr);
        assert_eq!(detect_text_direction("12345"), LayoutDirection::Ltr);
        assert_eq!(detect_text_direction("مرحبا بالعالم"), LayoutDirection::Rtl);
        assert_eq!(detect_text_direction("שלום עולם"), LayoutDirection::Rtl);
        assert_eq!(detect_text_direction("42 - مرحبا"), LayoutDirection::Rtl);
        assert_eq!(
            detect_text_direction("Order مرحبا 42"),
            LayoutDirection::Ltr
        );
    }

    #[test]
    fn layout_direction_keyword_roundtrips() {
        assert_eq!(
            LayoutDirection::from_keyword("ltr"),
            Some(LayoutDirection::Ltr)
        );
        assert_eq!(
            LayoutDirection::from_keyword("rtl"),
            Some(LayoutDirection::Rtl)
        );
        assert_eq!(LayoutDirection::from_keyword("auto"), None);
        assert_eq!(LayoutDirection::Ltr.keyword(), "ltr");
        assert_eq!(LayoutDirection::Rtl.keyword(), "rtl");
    }
}
