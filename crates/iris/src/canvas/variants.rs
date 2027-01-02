//! The variants a preview is shown in on the canvas: sizes and schemes, as
//! Xcode's variants are (RFC-0077 §7, "The grid").
//!
//! A variant is Iris's setting, not an edit: the file does not change.
//! The preview's own attributes are its first variant. The canvas shows each
//! preview in the variants its setting picks, and the matrix of one preview
//! in every size preset and both schemes, each labelled.
//!
//! Text scale and locale are not variants yet: the engine has neither a
//! scale nor a locale a run can be given (RFC-0077 §7, "As built (G08)").

use crate::words::{self, Arg, Language};

/// A size a preview can be shown at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizePreset {
    /// The preview's own `size`.
    Own,
    /// Three quarters of its width, for the narrow end of its range.
    Compact,
    /// One and a half times its width.
    Wide,
    /// A phone held upright, 390 by 844.
    Phone,
    /// A tablet held upright, 820 by 1180.
    Tablet,
    /// A desktop window, 1280 by 800.
    Desktop,
}

impl SizePreset {
    /// Every preset, in the order a matrix shows them.
    pub const ALL: [Self; 6] = [
        Self::Own,
        Self::Compact,
        Self::Wide,
        Self::Phone,
        Self::Tablet,
        Self::Desktop,
    ];

    /// Its name in a setting.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Own => "own",
            Self::Compact => "compact",
            Self::Wide => "wide",
            Self::Phone => "phone",
            Self::Tablet => "tablet",
            Self::Desktop => "desktop",
        }
    }

    /// The preset a setting names.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.key() == key)
    }

    /// The size this preset gives a preview whose own size is `own`.
    #[must_use]
    pub fn size(self, own: (u32, u32)) -> (u32, u32) {
        match self {
            Self::Own => own,
            Self::Compact => ((own.0 * 3).div_ceil(4).max(1), own.1),
            Self::Wide => ((own.0 * 3).div_ceil(2), own.1),
            Self::Phone => (390, 844),
            Self::Tablet => (820, 1180),
            Self::Desktop => (1280, 800),
        }
    }
}

/// Which schemes a preview is shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schemes {
    /// The preview's own (its `scheme`, else the project's).
    Own,
    /// Light only.
    Light,
    /// Dark only.
    Dark,
    /// Light, then dark.
    Both,
}

impl Schemes {
    /// The schemes a setting names.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "own" => Some(Self::Own),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    fn darks(self, own: bool) -> &'static [bool] {
        match (self, own) {
            (Self::Own, false) | (Self::Light, _) => &[false],
            (Self::Own, true) | (Self::Dark, _) => &[true],
            (Self::Both, _) => &[false, true],
        }
    }
}

/// The canvas's variants setting: the sizes and the schemes every preview
/// is shown in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantSet {
    /// The sizes, in order, without repeats.
    pub sizes: Vec<SizePreset>,
    /// The schemes.
    pub schemes: Schemes,
}

impl Default for VariantSet {
    /// Two sizes, its own and wide, in light and dark.
    fn default() -> Self {
        Self {
            sizes: vec![SizePreset::Own, SizePreset::Wide],
            schemes: Schemes::Both,
        }
    }
}

/// A setting that names no preset or scheme there is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownVariant(pub String);

impl UnknownVariant {
    /// Explains what was not a preset or scheme, in `lang`.
    #[must_use]
    pub fn message(&self, lang: Language) -> String {
        words::say(
            lang,
            "`{name}` is not a size or a scheme of the canvas",
            &[("name", Arg::from(self.0.as_str()))],
        )
    }
}

impl std::fmt::Display for UnknownVariant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message(Language::En))
    }
}

impl VariantSet {
    /// The setting `sizes` (presets by name, between commas) and `schemes`
    /// name. No size at all is the preview's own.
    ///
    /// # Errors
    ///
    /// [`UnknownVariant`] for a name that is no preset or scheme.
    pub fn parse(sizes: &str, schemes: &str) -> Result<Self, UnknownVariant> {
        let mut list = Vec::new();
        for key in sizes.split(',').map(str::trim).filter(|k| !k.is_empty()) {
            let preset = SizePreset::from_key(key).ok_or_else(|| UnknownVariant(key.into()))?;
            if !list.contains(&preset) {
                list.push(preset);
            }
        }
        if list.is_empty() {
            list.push(SizePreset::Own);
        }
        let schemes = Schemes::from_key(schemes.trim())
            .ok_or_else(|| UnknownVariant(schemes.trim().to_string()))?;
        Ok(Self {
            sizes: list,
            schemes,
        })
    }

    /// The matrix of one preview: every size preset, in light and dark.
    #[must_use]
    pub fn matrix() -> Self {
        Self {
            sizes: SizePreset::ALL.to_vec(),
            schemes: Schemes::Both,
        }
    }

    /// The variants of a preview of size `own` whose scheme is `own_dark`,
    /// in order: by size, then light before dark, without two of the same
    /// size and scheme.
    #[must_use]
    pub fn expand(&self, own: (u32, u32), own_dark: bool) -> Vec<Variant> {
        let mut out: Vec<Variant> = Vec::new();
        for preset in &self.sizes {
            let size = preset.size(own);
            for &dark in self.schemes.darks(own_dark) {
                let variant = Variant {
                    size,
                    dark,
                    preset: *preset,
                };
                if !out.iter().any(|v| v.size == size && v.dark == dark) {
                    out.push(variant);
                }
            }
        }
        out
    }
}

/// One way a preview is shown: a size and a scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Variant {
    /// Logical pixels.
    pub size: (u32, u32),
    /// Whether in the dark scheme.
    pub dark: bool,
    /// The preset the size came from.
    pub preset: SizePreset,
}

impl Variant {
    /// What the canvas writes under it: `240 × 120, dark`.
    #[must_use]
    pub fn label(&self) -> String {
        self.label_in(Language::En)
    }

    /// [`label`](Self::label) written in `lang`.
    #[must_use]
    pub fn label_in(&self, lang: Language) -> String {
        let pattern = if self.dark {
            "{w} \u{d7} {h}, dark"
        } else {
            "{w} \u{d7} {h}, light"
        };
        words::say(
            lang,
            pattern,
            &[("w", Arg::from(self.size.0)), ("h", Arg::from(self.size.1))],
        )
    }

    /// Its part of a cell's id: `240x120-d`.
    #[must_use]
    pub fn key(&self) -> String {
        let scheme = if self.dark { 'd' } else { 'l' };
        format!("{}x{}-{scheme}", self.size.0, self.size.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_shows_two_sizes_in_light_and_dark() {
        let variants = VariantSet::default().expand((240, 120), false);
        let labels: Vec<String> = variants.iter().map(Variant::label).collect();
        assert_eq!(
            labels,
            [
                "240 \u{d7} 120, light",
                "240 \u{d7} 120, dark",
                "360 \u{d7} 120, light",
                "360 \u{d7} 120, dark"
            ]
        );
        assert_eq!(variants[1].key(), "240x120-d");
    }

    #[test]
    fn a_matrix_has_every_size_in_both_schemes_without_repeats() {
        let variants = VariantSet::matrix().expand((390, 844), true);
        // The phone preset is the preview's own size here, so it is once.
        assert_eq!(variants.len(), 10);
        assert_eq!(variants.iter().filter(|v| v.size == (390, 844)).count(), 2);
    }

    #[test]
    fn a_setting_is_read_from_its_names_and_its_own_scheme_kept() {
        let set = VariantSet::parse("phone, own,phone", "own").unwrap();
        assert_eq!(set.sizes, [SizePreset::Phone, SizePreset::Own]);
        let dark = set.expand((100, 50), true);
        assert!(dark.iter().all(|v| v.dark));
        assert_eq!(
            VariantSet::parse("", "light").unwrap().sizes,
            [SizePreset::Own]
        );
        assert_eq!(
            VariantSet::parse("huge", "both").unwrap_err().to_string(),
            "`huge` is not a size or a scheme of the canvas"
        );
        assert!(VariantSet::parse("own", "sepia").is_err());
    }
}
