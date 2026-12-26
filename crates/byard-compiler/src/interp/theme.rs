//! Design-token theme runtime (RFC-0022, completing RFC-0008 Pillar D and
//! RFC-0005 §6 `Typo` resolution).
//!
//! A [`Theme`] is a package/project-declared, engine-resolved bundle of **color**
//! (per named scheme, `light`/`dark`), **typography**, and **shape** tokens. It
//! serves two roles:
//!
//! 1. **Theme-default layer** (RFC-0005 §6), any intrinsic prop not set by a class or inline
//!    attribute falls back to the theme (the pre-existing `Theme::light()` role).
//! 2. **Reactive token references**, `inject Theme as t` then `t.primary`,
//!    `t.titleLarge`, `t.cornerLg` in `.byd` resolve against the *active* scheme.
//!    Flipping the scheme (`t.dark = true`) is a single reactive write that
//!    marks every token-dependent binding dirty (RFC-0022 §1).
//!
//! Tokens are declared `snake_case` in `byard.toml` (TOML convention) and
//! referenced `camelCase` in `byld` (language convention); [`to_camel`] performs
//! the mapping at parse time so both maps share one canonical `camelCase` key.
//!
//! The engine ships a built-in [`Theme::byard_base`] (RFC-0022 §6): a neutral
//! gray palette, the M3 type scale, and the 0/4/8/12/16/28 shape scale. A
//! shape token is one radius for every corner or four of their own (see
//! [`ShapeToken`]), so a design system whose shapes mix round and sharp
//! corners names them like any other token. A
//! manifest theme layers on top, it overrides only the tokens it redefines;
//! everything else falls through to `byard-base`.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

/// A font weight, resolved from a manifest `weight = "…"` string or the M3
/// defaults. The numeric value is the CSS/OpenType weight axis (100–900).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FontWeight {
    /// 100.
    Thin,
    /// 300.
    Light,
    /// 400, the default.
    #[default]
    Regular,
    /// 500.
    Medium,
    /// 600.
    SemiBold,
    /// 700.
    Bold,
    /// 900.
    Black,
}

impl FontWeight {
    /// Parses a manifest weight string (case-insensitive). Unknown strings map
    /// to [`FontWeight::Regular`], the caller reports the diagnostic.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "thin" | "100" => Self::Thin,
            "light" | "300" => Self::Light,
            "regular" | "normal" | "400" => Self::Regular,
            "medium" | "500" => Self::Medium,
            "semibold" | "semi_bold" | "600" => Self::SemiBold,
            "bold" | "700" => Self::Bold,
            "black" | "900" => Self::Black,
            _ => return None,
        })
    }

    /// The numeric `OpenType` weight axis value (100–900).
    #[must_use]
    pub fn axis(self) -> u16 {
        match self {
            Self::Thin => 100,
            Self::Light => 300,
            Self::Regular => 400,
            Self::Medium => 500,
            Self::SemiBold => 600,
            Self::Bold => 700,
            Self::Black => 900,
        }
    }

    /// Maps a numeric `OpenType` weight axis value (`100..=900`) to the
    /// corresponding weight, defaulting to regular for unsupported values.
    #[must_use]
    pub fn from_axis(axis: u16) -> Self {
        match axis {
            100 => Self::Thin,
            300 => Self::Light,
            500 => Self::Medium,
            600 => Self::SemiBold,
            700 => Self::Bold,
            900 => Self::Black,
            _ => Self::Regular,
        }
    }
}

/// A resolved typography token (RFC-0022 §1, RFC-0005 `Typo`).
#[derive(Clone, Debug, PartialEq)]
pub struct TypoToken {
    /// The font family name (e.g. `"Roboto"`). `None` ⇒ the system font. A
    /// declared-but-unregistered family falls back to the system font with a
    /// `FontNotFound` warning (RFC-0022 §3-§4).
    pub family: Option<String>,
    /// Font size in logical pixels.
    pub size: f32,
    /// Font weight.
    pub weight: FontWeight,
    /// Letter tracking (spacing) in logical pixels.
    pub tracking: f32,
    /// Line height in logical pixels.
    pub line_height: f32,
}

impl TypoToken {
    /// The spacing of its lines and letters, as parts of its size.
    #[must_use]
    pub fn spacing(&self) -> byard_core::text::TypeSpacing {
        byard_core::text::TypeSpacing::of_style(self.size, self.line_height, self.tracking)
    }

    /// A plain token: a size, regular weight, and the usual line height.
    #[must_use]
    pub fn plain(size: f32) -> Self {
        Self {
            family: None,
            size,
            weight: FontWeight::Regular,
            tracking: 0.0,
            line_height: byard_core::text::TypeSpacing::default().line_px(size),
        }
    }
}

/// Maps a `snake_case` manifest key to the `camelCase` byld reference form
/// (RFC-0022 unresolved-question resolution: snake in TOML, camel in byld).
///
/// `primary_container` → `primaryContainer`; `title_large` → `titleLarge`. A key
/// already in `camelCase` (no underscores) is returned unchanged.
#[must_use]
pub fn to_camel(snake: &str) -> String {
    let mut out = String::with_capacity(snake.len());
    let mut upper_next = false;
    for ch in snake.chars() {
        if ch == '_' {
            upper_next = true;
        } else if upper_next {
            out.extend(ch.to_uppercase());
            upper_next = false;
        } else {
            out.push(ch);
        }
    }
    out
}

/// Reads a colour written as `#RRGGBB` or `#RGB`, the `#` optional, as
/// `0xRRGGBB`.
#[must_use]
pub fn parse_hex(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('#').unwrap_or(text);
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let rgb = i64::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        6 => Some(rgb),
        // Each digit counts twice.
        3 => Some(
            [8, 4, 0]
                .iter()
                .fold(0, |all, shift| (all << 8) | (((rgb >> shift) & 0xF) * 0x11)),
        ),
        _ => None,
    }
}

/// The Material 3 typography scale: `camelCase` token → (size, weight, tracking).
/// Line height is derived (`plain`) unless a manifest overrides the whole token.
/// Used both for `byard-base` typography and as the fallback for a bare
/// `typo: titleLarge` size (RFC-0005 §6).
const M3_TYPO: &[(&str, f32, FontWeight, f32)] = &[
    ("displayLarge", 57.0, FontWeight::Regular, -0.25),
    ("displayMedium", 45.0, FontWeight::Regular, 0.0),
    ("displaySmall", 36.0, FontWeight::Regular, 0.0),
    ("headlineLarge", 32.0, FontWeight::Regular, 0.0),
    ("headlineMedium", 28.0, FontWeight::Regular, 0.0),
    ("headlineSmall", 24.0, FontWeight::Regular, 0.0),
    ("titleLarge", 22.0, FontWeight::Regular, 0.0),
    ("titleMedium", 16.0, FontWeight::Medium, 0.15),
    ("titleSmall", 14.0, FontWeight::Medium, 0.1),
    ("bodyLarge", 16.0, FontWeight::Regular, 0.5),
    ("bodyMedium", 14.0, FontWeight::Regular, 0.25),
    ("bodySmall", 12.0, FontWeight::Regular, 0.4),
    ("labelLarge", 14.0, FontWeight::Medium, 0.1),
    ("labelMedium", 12.0, FontWeight::Medium, 0.5),
    ("labelSmall", 11.0, FontWeight::Medium, 0.5),
    // Short aliases used across byld samples.
    ("display", 36.0, FontWeight::Regular, 0.0),
    ("headline", 24.0, FontWeight::Regular, 0.0),
    ("title", 20.0, FontWeight::Regular, 0.0),
    ("body", 14.0, FontWeight::Regular, 0.0),
    ("caption", 12.0, FontWeight::Regular, 0.0),
    ("label", 11.0, FontWeight::Medium, 0.0),
];

/// How many of the leading [`M3_TYPO`] entries are the fifteen M3 styles (the
/// rest are short aliases); only those have an emphasized twin.
const M3_STYLES: usize = 15;

/// The suffix of an emphasized type style (`labelLargeEmphasized`).
const EMPHASIZED: &str = "Emphasized";

/// The weight an emphasized style carries: regular becomes medium, medium
/// becomes bold, anything else is already heavy and stays.
fn emphasize(weight: FontWeight) -> FontWeight {
    match weight {
        FontWeight::Regular => FontWeight::Medium,
        FontWeight::Medium => FontWeight::Bold,
        other => other,
    }
}

/// The M3 shape scale: `camelCase` corner token → radius (RFC-0022 §6).
const BASE_SHAPES: &[(&str, f32)] = &[
    ("cornerNone", 0.0),
    ("cornerXs", 4.0),
    ("cornerSm", 8.0),
    ("cornerMd", 12.0),
    ("cornerLg", 16.0),
    ("cornerLgIncreased", 20.0),
    ("cornerXl", 28.0),
    ("cornerXlIncreased", 32.0),
    ("cornerXxl", 48.0),
    ("cornerFull", 9999.0),
];

/// A shape token: the corner radii a `radius:` reads from it.
///
/// `Uniform` is one radius for all four corners, which is every token of
/// `byard-base`. `Corners` is four, in the order a `radius:` quad takes them
/// (top left, top right, bottom right, bottom left), for a shape that is round
/// in some corners and sharp in others: `[theme.shape] ticket = [16, 16, 0, 16]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShapeToken {
    /// One radius for every corner.
    Uniform(f32),
    /// A radius for each corner: top left, top right, bottom right, bottom left.
    Corners([f32; 4]),
}

impl ShapeToken {
    /// The four corner radii, top left first and clockwise.
    #[must_use]
    pub fn corners(self) -> [f32; 4] {
        match self {
            Self::Uniform(r) => [r; 4],
            Self::Corners(c) => c,
        }
    }

    /// The one radius of a uniform token, `None` for one with four corners.
    #[must_use]
    pub fn uniform(self) -> Option<f32> {
        match self {
            Self::Uniform(r) => Some(r),
            Self::Corners(_) => None,
        }
    }
}

/// Material 3 Expressive's springs: `(token, stiffness, damping ratio)`.
/// The ratio is Material's `damping`; [`spring_damping`] turns it into the
/// engine's coefficient when the theme is built.
const BASE_SPRINGS: &[(&str, f32, f32)] = &[
    ("springSpatialFast", 800.0, 0.6),
    ("springSpatialDefault", 380.0, 0.8),
    ("springSpatialSlow", 200.0, 0.8),
    ("springEffectsFast", 3800.0, 1.0),
    ("springEffectsDefault", 1600.0, 1.0),
    ("springEffectsSlow", 800.0, 1.0),
];

/// Material 3's standard durations in milliseconds.
const BASE_DURATIONS: &[(&str, u32)] = &[
    ("durationShort1", 50),
    ("durationShort2", 100),
    ("durationShort3", 150),
    ("durationShort4", 200),
    ("durationMedium1", 250),
    ("durationMedium2", 300),
    ("durationMedium3", 350),
    ("durationMedium4", 400),
    ("durationLong1", 450),
    ("durationLong2", 500),
    ("durationLong3", 550),
    ("durationLong4", 600),
    ("durationExtraLong1", 700),
    ("durationExtraLong2", 800),
    ("durationExtraLong3", 900),
    ("durationExtraLong4", 1000),
];

/// A named piece of motion a theme declares (RFC-0053).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MotionToken {
    /// A spring, already in the engine's terms: the `stiffness` and the damping
    /// *coefficient* of `anim.spring(stiffness:, damping:)`.
    Spring {
        /// Spring stiffness.
        stiffness: f32,
        /// Damping coefficient (not the ratio).
        damping: f32,
    },
    /// A duration in whole milliseconds.
    Duration(u32),
}

impl MotionToken {
    /// What this token is, for a diagnostic: `a spring` or `a duration`.
    #[must_use]
    pub fn describe(self) -> &'static str {
        match self {
            Self::Spring { .. } => "a spring",
            Self::Duration(_) => "a duration",
        }
    }
}

/// The damping coefficient of a unit-mass spring with this stiffness and
/// damping ratio: `2 * ratio * sqrt(stiffness)`. The engine's `damping:` is the
/// coefficient; Material's `damping` is the ratio (RFC-0053 §2).
#[must_use]
pub fn spring_damping(stiffness: f32, ratio: f32) -> f32 {
    2.0 * ratio * stiffness.max(0.0).sqrt()
}

/// The token name for a manifest key: `prefix` followed by the key in
/// `camelCase` with its first letter raised (`spring` + `spatial_fast` is
/// `springSpatialFast`).
fn motion_token_name(prefix: &str, key: &str) -> String {
    let camel = to_camel(key);
    let mut chars = camel.chars();
    let mut out = String::from(prefix);
    if let Some(first) = chars.next() {
        out.extend(first.to_uppercase());
        out.push_str(chars.as_str());
    }
    out
}

/// The `byard-base` light color scheme (`camelCase` token → 0xRRGGBB).
///
/// The core tokens (`primary`/`surface`/`onSurface`/`secondary`/`error`) keep
/// the historical `Theme::light()` values so the *default* look, every
/// intrinsic that falls back to the theme, and the pixel-coupled render tests,
/// is unchanged; RFC-0022 adds the container/outline tokens and the dark scheme.
const BASE_LIGHT: &[(&str, i64)] = &[
    ("primary", 0x0000_6495),
    ("onPrimary", 0x00FF_FFFF),
    ("primaryContainer", 0x00D6_E3FF),
    ("onPrimaryContainer", 0x0000_1B3E),
    ("secondary", 0x004F_5D75),
    ("onSecondary", 0x00FF_FFFF),
    ("secondaryContainer", 0x00D9_E3F8),
    ("onSecondaryContainer", 0x0012_1C2B),
    ("tertiary", 0x0064_597B),
    ("onTertiary", 0x00FF_FFFF),
    ("tertiaryContainer", 0x00E8_DDFF),
    ("onTertiaryContainer", 0x0021_1632),
    ("surface", 0x00FF_FFFF),
    ("surfaceDim", 0x00DE_D8E1),
    ("surfaceBright", 0x00FF_FFFF),
    ("surfaceContainerLowest", 0x00FF_FFFF),
    ("surfaceContainerLow", 0x00F7_F2FA),
    ("surfaceContainer", 0x00F1_ECF4),
    ("surfaceContainerHigh", 0x00EC_E6EE),
    ("surfaceContainerHighest", 0x00E6_E0E9),
    ("onSurface", 0x001C_1B1F),
    ("surfaceVariant", 0x00E1_E2EA),
    ("onSurfaceVariant", 0x0043_474E),
    ("outline", 0x0073_777F),
    ("outlineVariant", 0x00C3_C7CF),
    ("background", 0x00FF_FFFF),
    ("onBackground", 0x001C_1B1F),
    ("error", 0x00B3_261E),
    ("onError", 0x00FF_FFFF),
    ("errorContainer", 0x00F9_DEDC),
    ("onErrorContainer", 0x0041_0E0B),
    ("inverseSurface", 0x0031_3033),
    ("inverseOnSurface", 0x00F4_EFF4),
    ("inversePrimary", 0x0090_CAF9),
    ("scrim", 0x0000_0000),
    ("shadow", 0x0000_0000),
    ("primaryFixed", 0x00C6_E7FF),
    ("primaryFixedDim", 0x0089_CEFF),
    ("onPrimaryFixed", 0x0000_1E31),
    ("onPrimaryFixedVariant", 0x0000_4B71),
    ("secondaryFixed", 0x00CD_E6F8),
    ("secondaryFixedDim", 0x00B1_CADC),
    ("onSecondaryFixed", 0x0009_1D2B),
    ("onSecondaryFixedVariant", 0x0034_4958),
    ("tertiaryFixed", 0x00E8_DDFF),
    ("tertiaryFixedDim", 0x00CD_C0E7),
    ("onTertiaryFixed", 0x0021_1632),
    ("onTertiaryFixedVariant", 0x004D_4162),
];

/// The `byard-base` dark color scheme (`camelCase` token → 0xRRGGBB). Core
/// tokens keep the historical `Theme::dark()` values.
const BASE_DARK: &[(&str, i64)] = &[
    ("primary", 0x0090_CAF9),
    ("onPrimary", 0x0000_3258),
    ("primaryContainer", 0x002E_4578),
    ("onPrimaryContainer", 0x00D6_E3FF),
    ("secondary", 0x00B0_BEC5),
    ("onSecondary", 0x0022_333B),
    ("secondaryContainer", 0x003D_4758),
    ("onSecondaryContainer", 0x00D9_E3F8),
    ("tertiary", 0x00CD_C0E7),
    ("onTertiary", 0x0036_2B49),
    ("tertiaryContainer", 0x004D_4162),
    ("onTertiaryContainer", 0x00E8_DDFF),
    ("surface", 0x001C_1B1F),
    ("surfaceDim", 0x0014_1416),
    ("surfaceBright", 0x003A_3B3E),
    ("surfaceContainerLowest", 0x000F_1012),
    ("surfaceContainerLow", 0x001A_1C1E),
    ("surfaceContainer", 0x001E_2022),
    ("surfaceContainerHigh", 0x0029_2A2D),
    ("surfaceContainerHighest", 0x0034_3538),
    ("onSurface", 0x00E6_E1E5),
    ("surfaceVariant", 0x0043_474E),
    ("onSurfaceVariant", 0x00C3_C7CF),
    ("outline", 0x008D_9199),
    ("outlineVariant", 0x0043_474E),
    ("background", 0x001C_1B1F),
    ("onBackground", 0x00E6_E1E5),
    ("error", 0x00F2_B8B5),
    ("onError", 0x0060_1410),
    ("errorContainer", 0x008C_1D18),
    ("onErrorContainer", 0x00F9_DEDC),
    ("inverseSurface", 0x00E6_E1E5),
    ("inverseOnSurface", 0x0031_3033),
    ("inversePrimary", 0x0000_6495),
    ("scrim", 0x0000_0000),
    ("shadow", 0x0000_0000),
    // The fixed roles are the same in both schemes.
    ("primaryFixed", 0x00C6_E7FF),
    ("primaryFixedDim", 0x0089_CEFF),
    ("onPrimaryFixed", 0x0000_1E31),
    ("onPrimaryFixedVariant", 0x0000_4B71),
    ("secondaryFixed", 0x00CD_E6F8),
    ("secondaryFixedDim", 0x00B1_CADC),
    ("onSecondaryFixed", 0x0009_1D2B),
    ("onSecondaryFixedVariant", 0x0034_4958),
    ("tertiaryFixed", 0x00E8_DDFF),
    ("tertiaryFixedDim", 0x00CD_C0E7),
    ("onTertiaryFixed", 0x0021_1632),
    ("onTertiaryFixedVariant", 0x004D_4162),
];

/// The default logical-pixel font size when no `titleLarge`-style token applies.
pub const DEFAULT_FONT_SIZE: f32 = 14.0;

/// The `byard-base` padding a `Button` puts around its label when the author
/// writes no `p:` (vertical, horizontal): the M3 common button's 24 px side
/// inset, and the vertical inset that centres a `labelLarge` line in
/// [`BUTTON_MIN_SIZE`].
pub const BUTTON_PADDING: (f32, f32) = (10.0, 24.0);

/// The `byard-base` minimum `Button` extent, applied to the height unless the
/// author writes `height:` and to the width unless they write `width:`: the M3
/// button container height, so a bare one-line label is still a target a
/// pointer or finger can hit, and a single-glyph button stays a square target
/// instead of a sliver.
pub const BUTTON_MIN_SIZE: f32 = 40.0;

/// The scheme name used for the light color scheme.
pub const SCHEME_LIGHT: &str = "light";
/// The scheme name used for the dark color scheme.
pub const SCHEME_DARK: &str = "dark";

/// A font family declared in `[assets.fonts]`, with its bytes loaded
/// (RFC-0034 §Reference "Asset side").
///
/// Holding the bytes here rather than a path is what makes the theme the
/// single source of truth the font-agreement rule asks for (see
/// `byard_core::frame::FontTable`): the measurement `FontSystem` and
/// the paint one are both fed from this record, so neither can be given a file
/// the other never saw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaredFont {
    /// The path as written in `byard.toml`, for diagnostics.
    pub path: String,
    /// The family name the face itself carries, which is what shaping matches
    /// on. Resolved once, when the bytes were read.
    pub resolved: std::sync::Arc<str>,
    /// The font file's bytes, shared with every `FontSystem` that loads them.
    pub bytes: std::sync::Arc<[u8]>,
    /// Declared as an icon font (`icons = true`, RFC-0054): its glyphs are
    /// ligature names, and `byard bundle` keeps only the ones the program uses.
    pub icons: bool,
    /// Names the program builds at run time and wants kept in the bundle
    /// (`icons_include`). Listing any silences the not-static warning.
    pub icons_include: Vec<String>,
}

/// Color, typography, and shape design tokens for a view tree (RFC-0022 §1).
///
/// The runtime *active scheme* is not stored here, it lives in a reactive
/// signal owned by the interpreter, so a scheme flip participates in
/// Mark-and-Pull. [`active_dark`](Self::active_dark) mirrors it for the
/// non-reactive theme-default accessors ([`primary`](Self::primary) etc.).
#[derive(Clone, Debug)]
pub struct Theme {
    /// Theme name (`[theme].name`), for diagnostics.
    pub name: String,
    /// `scheme name → (camelCase token → 0xRRGGBB)`.
    schemes: Arc<BTreeMap<String, BTreeMap<String, i64>>>,
    /// The colours the running program put over those of `schemes`, in the
    /// same form (RFC-0086). Nothing a manifest declares.
    over: Arc<BTreeMap<String, BTreeMap<String, i64>>>,
    /// `camelCase token → typography`.
    typography: Arc<BTreeMap<String, TypoToken>>,
    /// `camelCase token → corner radii`.
    shapes: Arc<BTreeMap<String, ShapeToken>>,
    /// `camelCase token → spring or duration` (RFC-0053).
    motion: Arc<BTreeMap<String, MotionToken>>,
    /// Declared font families (RFC-0022 §3, RFC-0034): the name written in
    /// `[assets.fonts]` → the loaded face.
    ///
    /// The bytes are loaded when the manifest is read, not deferred: a family
    /// that resolves to nothing is a compile diagnostic, and a diagnostic that
    /// arrives at paint time is a square box nobody can act on.
    fonts: BTreeMap<String, DeclaredFont>,
    /// Named viewport widths for responsive style variants (RFC-0016):
    /// `camelCase` name → logical pixels. A design system's breakpoints are
    /// part of the design system, so they are declared here rather than baked
    /// into the language as a fixed `sm`/`md`/`lg`.
    breakpoints: BTreeMap<String, f32>,
    /// The active scheme mirror for default resolution (`true` ⇒ `dark`).
    pub active_dark: bool,
    /// Whether the scheme follows the system's appearance (`scheme =
    /// "system"`): the host reports it at start and whenever it changes.
    pub follows_system: bool,
    /// Default font size in logical pixels (the theme-default layer).
    pub font_size: f32,
    /// Padding a `Button` gets when no `p:`/side is written, as
    /// `(vertical, horizontal)` (the theme-default layer).
    pub button_padding: (f32, f32),
    /// Minimum `Button` width and height, each applied unless the matching
    /// `width:`/`height:` is written (the theme-default layer).
    pub button_min_size: f32,
    /// How long a scheme flip cross-fades the colour tokens, in milliseconds
    /// (RFC-0016 animated token transitions). `0` is the cut, which is what
    /// every theme did before this existed and what a theme that says nothing
    /// still gets.
    pub transition_ms: u32,
    /// `camelCase token → dependency` for tokens a dependency's `[theme]`
    /// declares that this theme did not take (it does not extend that
    /// dependency). Never read for a value; it lets `UnknownThemeToken` say
    /// where the token lives.
    unapplied: BTreeMap<String, String>,
    /// The dependency this theme extends, if any.
    extended: Option<String>,
}

// Written whole into a web bundle (RFC-0082 §7), so a page has a theme without
// a manifest to read one from.
crate::wire::wire_struct! {
    Theme {
        name, schemes, over, typography, shapes, motion, fonts, breakpoints, active_dark,
        follows_system, font_size, button_padding, button_min_size, transition_ms, unapplied,
        extended,
    }
    DeclaredFont { path, resolved, bytes, icons, icons_include }
    TypoToken { family, size, weight, tracking, line_height }
}
crate::wire::wire_enum! {
    FontWeight { Thin, Light, Regular, Medium, SemiBold, Bold, Black }
    ShapeToken { Uniform(radius), Corners(radii) }
    MotionToken { Spring { stiffness, damping }, Duration(ms) }
}

impl Theme {
    /// Whether `other` declares the same tokens, fonts and defaults as this
    /// theme. Floats compare by bits: both sides were read from a manifest,
    /// so "the same" means the same number, not a nearby one. `active_dark` is left out: it is the scheme the app is showing,
    /// which the running app flips, not something a manifest edit changes.
    ///
    /// What a dev reload asks before replacing the running theme: replacing
    /// it re-registers every font and rebuilds the layout, which a save that
    /// touched only a view should not pay for.
    #[must_use]
    pub fn same_tokens(&self, other: &Self) -> bool {
        self.name == other.name
            && self.schemes == other.schemes
            && self.typography == other.typography
            && self.shapes == other.shapes
            && self.motion == other.motion
            && self.fonts == other.fonts
            && self.breakpoints == other.breakpoints
            && self.font_size.to_bits() == other.font_size.to_bits()
            && self.button_padding.0.to_bits() == other.button_padding.0.to_bits()
            && self.button_padding.1.to_bits() == other.button_padding.1.to_bits()
            && self.button_min_size.to_bits() == other.button_min_size.to_bits()
            && self.transition_ms == other.transition_ms
    }

    /// The engine's built-in `byard-base` theme (RFC-0022 §6): a neutral gray
    /// palette, the M3 type scale, and the 0/4/8/12/16/28 shape scale.
    #[must_use]
    pub fn byard_base() -> Self {
        static BASE: OnceLock<Theme> = OnceLock::new();
        BASE.get_or_init(Self::build_base).clone()
    }

    fn build_base() -> Self {
        let mut schemes = BTreeMap::new();
        schemes.insert(
            SCHEME_LIGHT.to_string(),
            BASE_LIGHT
                .iter()
                .map(|(k, v)| ((*k).to_string(), *v))
                .collect(),
        );
        schemes.insert(
            SCHEME_DARK.to_string(),
            BASE_DARK
                .iter()
                .map(|(k, v)| ((*k).to_string(), *v))
                .collect(),
        );
        // The M3 scale, and an `...Emphasized` twin of each of its fifteen
        // styles at the next weight up (RFC-0053 §5).
        let typography = M3_TYPO
            .iter()
            .map(|&(name, size, weight, tracking)| (name.to_string(), weight, size, tracking))
            .chain(
                M3_TYPO
                    .iter()
                    .take(M3_STYLES)
                    .map(|&(name, size, weight, tracking)| {
                        (
                            format!("{name}{EMPHASIZED}"),
                            emphasize(weight),
                            size,
                            tracking,
                        )
                    }),
            )
            .map(|(name, weight, size, tracking)| {
                (
                    name,
                    TypoToken {
                        family: None,
                        size,
                        weight,
                        tracking,
                        line_height: byard_core::text::TypeSpacing::default().line_px(size),
                    },
                )
            })
            .collect();
        let motion = BASE_SPRINGS
            .iter()
            .map(|&(name, stiffness, ratio)| {
                (
                    name.to_string(),
                    MotionToken::Spring {
                        stiffness,
                        damping: spring_damping(stiffness, ratio),
                    },
                )
            })
            .chain(
                BASE_DURATIONS
                    .iter()
                    .map(|&(name, ms)| (name.to_string(), MotionToken::Duration(ms))),
            )
            .collect();
        let shapes = BASE_SHAPES
            .iter()
            .map(|(k, v)| ((*k).to_string(), ShapeToken::Uniform(*v)))
            .collect();
        Self {
            name: "byard-base".to_string(),
            schemes: Arc::new(schemes),
            over: Arc::default(),
            typography: Arc::new(typography),
            shapes: Arc::new(shapes),
            motion: Arc::new(motion),
            fonts: BTreeMap::new(),
            breakpoints: BTreeMap::new(),
            active_dark: false,
            follows_system: false,
            font_size: DEFAULT_FONT_SIZE,
            button_padding: BUTTON_PADDING,
            button_min_size: BUTTON_MIN_SIZE,
            transition_ms: 0,
            unapplied: BTreeMap::new(),
            extended: None,
        }
    }

    /// A Material 3-inspired light-first theme, `byard-base` is close enough to
    /// serve as the historical `Theme::light()` default. Kept for the interpreter
    /// default and existing call sites.
    #[must_use]
    pub fn light() -> Self {
        Self::byard_base()
    }

    /// `byard-base` with the dark scheme active.
    #[must_use]
    pub fn dark() -> Self {
        let mut t = Self::byard_base();
        t.active_dark = true;
        t
    }

    /// Whether this theme declares a `dark` color scheme with any tokens.
    #[must_use]
    pub fn has_dark(&self) -> bool {
        self.schemes.get(SCHEME_DARK).is_some_and(|m| !m.is_empty())
    }

    /// The scheme name for the given dark flag, falling back to `light` when the
    /// theme has no dark scheme.
    #[must_use]
    pub fn scheme_name(&self, dark: bool) -> &str {
        if dark && self.has_dark() {
            SCHEME_DARK
        } else {
            SCHEME_LIGHT
        }
    }

    /// Resolves a `camelCase` color token in the given scheme, falling back to
    /// the light scheme, then to `byard-base`. Returns `None` for an unknown
    /// token. What the program put over the token comes first.
    #[must_use]
    pub fn color(&self, token: &str, dark: bool) -> Option<i64> {
        let scheme = if dark { SCHEME_DARK } else { SCHEME_LIGHT };
        let over = self.over.get(scheme).and_then(|m| m.get(token));
        over.copied().or_else(|| self.own_color(token, dark))
    }

    /// [`color`](Self::color) as the theme declares it.
    pub(crate) fn own_color(&self, token: &str, dark: bool) -> Option<i64> {
        let scheme = self.scheme_name(dark);
        self.schemes
            .get(scheme)
            .and_then(|m| m.get(token))
            .or_else(|| self.schemes.get(SCHEME_LIGHT).and_then(|m| m.get(token)))
            .copied()
    }

    /// Resolves a `camelCase` typography token (RFC-0005 `typo:`).
    #[must_use]
    pub fn typo(&self, token: &str) -> Option<&TypoToken> {
        let key = token.strip_prefix("m3.").unwrap_or(token);
        self.typography.get(key)
    }

    /// The size of a typography token, for the `typo:` size-only fast path.
    #[must_use]
    pub fn typo_size(&self, token: &str) -> Option<f32> {
        self.typo(token).map(|t| t.size)
    }

    /// The weight a typography token carries, on the CSS axis (RFC-0034).
    ///
    /// The `typo:`/`size:` pipeline projected only the size until now, so a
    /// theme that said its headline was semibold got a headline that was not.
    #[must_use]
    pub fn typo_weight(&self, token: &str) -> Option<u16> {
        self.typo(token).map(|t| t.weight.axis())
    }

    /// Resolves a `camelCase` motion token (RFC-0053): `springSpatialFast`,
    /// `durationShort2`.
    #[must_use]
    pub fn motion(&self, token: &str) -> Option<MotionToken> {
        self.motion.get(token).copied()
    }

    /// Declares a spring from a manifest key (`spatial_fast`), with the
    /// damping coefficient the engine's `anim.spring(damping:)` takes. The
    /// token is `springSpatialFast`.
    pub fn set_spring(&mut self, key: &str, stiffness: f32, damping: f32) {
        Arc::make_mut(&mut self.motion).insert(
            motion_token_name("spring", key),
            MotionToken::Spring { stiffness, damping },
        );
    }

    /// Declares a spring from a damping *ratio*, Material's `damping`
    /// (1.0 settles without overshoot).
    pub fn set_spring_ratio(&mut self, key: &str, stiffness: f32, ratio: f32) {
        self.set_spring(key, stiffness, spring_damping(stiffness, ratio));
    }

    /// Declares a duration in milliseconds from a manifest key (`short_2`).
    /// The token is `durationShort2`.
    pub fn set_duration(&mut self, key: &str, ms: u32) {
        Arc::make_mut(&mut self.motion).insert(
            motion_token_name("duration", key),
            MotionToken::Duration(ms),
        );
    }

    /// Resolves a `camelCase` shape (corner-radius) token: one radius for
    /// every corner, or four of their own.
    #[must_use]
    pub fn shape(&self, token: &str) -> Option<ShapeToken> {
        self.shapes.get(token).copied()
    }

    /// Whether a font family has been declared in `[assets.fonts]` (RFC-0022 §3).
    #[must_use]
    pub fn has_font(&self, family: &str) -> bool {
        self.font(family).is_some()
    }

    /// The declared face for `family`, under either the manifest's spelling or
    /// its `camelCase` byld reference form (RFC-0034 `font:` resolution).
    #[must_use]
    pub fn font(&self, family: &str) -> Option<&DeclaredFont> {
        self.fonts.get(family).or_else(|| {
            self.fonts
                .iter()
                .find(|(k, _)| to_camel(k) == family)
                .map(|(_, v)| v)
        })
    }

    /// The width in logical pixels a named breakpoint stands for, under
    /// either its manifest spelling or its `camelCase` form (RFC-0016).
    #[must_use]
    pub fn breakpoint(&self, name: &str) -> Option<f32> {
        self.breakpoints.get(name).copied().or_else(|| {
            self.breakpoints
                .iter()
                .find(|(k, _)| to_camel(k) == name)
                .map(|(_, v)| *v)
        })
    }

    /// Every declared breakpoint name, for diagnostics.
    #[must_use]
    pub fn breakpoint_names(&self) -> Vec<String> {
        self.breakpoints.keys().cloned().collect()
    }

    /// Declares a breakpoint (RFC-0016).
    pub fn set_breakpoint(&mut self, name: &str, px: f32) {
        self.breakpoints.insert(to_camel(name), px);
    }

    /// Declared font families (`declared name → loaded face`).
    #[must_use]
    pub fn fonts(&self) -> &BTreeMap<String, DeclaredFont> {
        &self.fonts
    }

    /// The colour token names, `camelCase`, sorted: the light scheme's,
    /// which every other scheme falls back to.
    pub fn color_tokens(&self) -> impl Iterator<Item = &str> {
        self.schemes
            .get(SCHEME_LIGHT)
            .into_iter()
            .flat_map(BTreeMap::keys)
            .map(String::as_str)
    }

    /// The colour token names of either scheme, `camelCase` and possibly twice.
    pub(crate) fn declared_colors(&self) -> impl Iterator<Item = &str> {
        self.schemes
            .values()
            .flat_map(BTreeMap::keys)
            .map(String::as_str)
    }

    /// Puts `light` and `dark` over the colours each scheme declares, in place
    /// of what was put there before.
    pub(crate) fn put_over(&mut self, light: BTreeMap<String, i64>, dark: BTreeMap<String, i64>) {
        self.over = Arc::new(BTreeMap::from([
            (SCHEME_LIGHT.to_string(), light),
            (SCHEME_DARK.to_string(), dark),
        ]));
    }

    /// The typography token names, `camelCase`, sorted.
    pub fn typo_tokens(&self) -> impl Iterator<Item = &str> {
        self.typography.keys().map(String::as_str)
    }

    /// The shape (corner radius) token names, `camelCase`, sorted.
    pub fn shape_tokens(&self) -> impl Iterator<Item = &str> {
        self.shapes.keys().map(String::as_str)
    }

    /// Every colour, typography, shape and motion token name, `camelCase`, in no
    /// particular order and possibly repeated across schemes.
    pub fn token_names(&self) -> impl Iterator<Item = &str> {
        self.schemes
            .values()
            .flat_map(|tokens| tokens.keys())
            .chain(self.typography.keys())
            .chain(self.shapes.keys())
            .chain(self.motion.keys())
            .map(String::as_str)
    }

    /// Records that dependency `package`'s theme declares `token` (any
    /// spelling) though this theme did not take it. The first dependency to
    /// declare a token is the one named.
    pub fn note_unapplied_token(&mut self, token: &str, package: &str) {
        self.unapplied
            .entry(to_camel(token))
            .or_insert_with(|| package.to_string());
    }

    /// Records the dependency this theme extends.
    pub fn set_extended(&mut self, package: &str) {
        self.extended = Some(package.to_string());
    }

    /// The dependency this theme extends, if any.
    #[must_use]
    pub fn extended(&self) -> Option<&str> {
        self.extended.as_deref()
    }

    /// The dependency whose theme declares `token` without this theme having
    /// taken it, if any.
    #[must_use]
    pub fn unapplied_token_owner(&self, token: &str) -> Option<&str> {
        self.unapplied.get(token).map(String::as_str)
    }

    /// Registers a font family declared in `[assets.fonts]`, already loaded.
    pub fn add_font(&mut self, name: impl Into<String>, font: DeclaredFont) {
        self.fonts.insert(name.into(), font);
    }

    /// Replaces both schemes' colour roles with the ones derived from `seed`
    /// (`0xRRGGBB`, RFC-0022 §5, see [`crate::interp::seed`]). Only the roles
    /// a derivation fills are touched, so a token the base has and the seed
    /// does not keeps its value, and any `set_color` made *after* this wins,
    /// which is how an explicit `[theme.color.*]` entry overrides a seed.
    pub fn apply_seed(&mut self, seed: i64) {
        let (light, dark) = crate::interp::seed::derive(seed);
        for (scheme, table) in [("light", light), ("dark", dark)] {
            for (role, rgb) in table {
                self.set_color(scheme, role, rgb);
            }
        }
    }

    /// Sets (or overrides) a color token in a scheme. Keys are canonicalized to
    /// `camelCase`. Creates the scheme if absent.
    pub fn set_color(&mut self, scheme: &str, token: &str, rgb: i64) {
        Arc::make_mut(&mut self.schemes)
            .entry(scheme.to_string())
            .or_default()
            .insert(to_camel(token), rgb);
    }

    /// Sets (or overrides) a typography token. The key is canonicalized to
    /// `camelCase`.
    pub fn set_typo(&mut self, token: &str, tok: TypoToken) {
        Arc::make_mut(&mut self.typography).insert(to_camel(token), tok);
    }

    /// Sets (or overrides) a shape token. The key is canonicalized to
    /// `camelCase`.
    pub fn set_shape(&mut self, token: &str, radius: f32) {
        Arc::make_mut(&mut self.shapes).insert(to_camel(token), ShapeToken::Uniform(radius));
    }

    /// Sets (or overrides) a shape token with a radius for each corner, top
    /// left first and clockwise. The key is canonicalized to `camelCase`.
    pub fn set_shape_corners(&mut self, token: &str, corners: [f32; 4]) {
        Arc::make_mut(&mut self.shapes).insert(to_camel(token), ShapeToken::Corners(corners));
    }

    // ── Theme-default accessors (non-reactive; read `active_dark`) ──────────

    /// Primary brand color for the active scheme.
    #[must_use]
    pub fn primary(&self) -> i64 {
        self.color("primary", self.active_dark)
            .unwrap_or(0x0000_6495)
    }

    /// On-surface (default text/icon) color for the active scheme.
    #[must_use]
    pub fn on_surface(&self) -> i64 {
        self.color("onSurface", self.active_dark)
            .unwrap_or(0x001C_1B1F)
    }

    /// Surface (default background) color for the active scheme.
    #[must_use]
    pub fn surface(&self) -> i64 {
        self.color("surface", self.active_dark)
            .unwrap_or(0x00FF_FFFF)
    }
}

/// A colour role of the theme that Byard itself paints with, where no program
/// wrote one: the menus it builds (RFC-0071). Each names a token of the base
/// scheme, so a role cannot be misspelt into a lookup that finds nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// `surface`: a menu bar.
    Surface,
    /// `surfaceContainer`: an open menu.
    SurfaceContainer,
    /// `onSurface`: an item's label.
    OnSurface,
    /// `onSurfaceVariant`: an item's shortcut.
    OnSurfaceVariant,
    /// `outlineVariant`: a separator.
    OutlineVariant,
}

impl Role {
    /// Every role, for the test that each one is in the base scheme.
    pub const ALL: [Self; 5] = [
        Self::Surface,
        Self::SurfaceContainer,
        Self::OnSurface,
        Self::OnSurfaceVariant,
        Self::OutlineVariant,
    ];

    /// The token the role is looked up by.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Surface => "surface",
            Self::SurfaceContainer => "surfaceContainer",
            Self::OnSurface => "onSurface",
            Self::OnSurfaceVariant => "onSurfaceVariant",
            Self::OutlineVariant => "outlineVariant",
        }
    }
}

impl Theme {
    /// The colour of `role`: the theme's own, else Byard's base scheme's, so a
    /// theme that leaves a token out still gets a readable colour for it.
    #[must_use]
    pub fn role_color(&self, role: Role, dark: bool) -> i64 {
        let token = role.token();
        self.color(token, dark).unwrap_or_else(|| {
            let base = if dark { BASE_DARK } else { BASE_LIGHT };
            base.iter()
                .find(|(k, _)| *k == token)
                .map_or(0, |(_, v)| *v)
        })
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::byard_base()
    }
}

impl Theme {
    /// Serializes the portable light and dark tokens into a `BYTH` snapshot buffer
    /// (RFC-0076 Phase 1 / Phase 2).
    #[must_use]
    pub fn to_shared_snapshot(&self, generation: u64, dark_mode: bool) -> Vec<u8> {
        let primary = self.color("primary", dark_mode).unwrap_or(0x0067_50A4);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let accent_argb = 0xFF00_0000_u32 | (primary as u32 & 0x00FF_FFFF);
        let mut builder = byard_shared::theme_snapshot::ThemeSnapshotBuilder::new(
            generation,
            dark_mode,
            accent_argb,
        );

        if let Some(light) = self.schemes.get(SCHEME_LIGHT) {
            for (name, &rgb) in light {
                builder.push_light_color(name.clone(), rgb_i64_to_rgba(rgb));
            }
        }
        if let Some(dark) = self.schemes.get(SCHEME_DARK) {
            for (name, &rgb) in dark {
                builder.push_dark_color(name.clone(), rgb_i64_to_rgba(rgb));
            }
        }
        for (name, shape) in self.shapes.iter() {
            builder.push_shape(name.clone(), shape.corners(), shape.uniform().is_some());
        }
        for (name, motion) in self.motion.iter() {
            match *motion {
                MotionToken::Spring { stiffness, damping } => {
                    builder.push_spring(name.clone(), stiffness, damping);
                }
                MotionToken::Duration(ms) => {
                    builder.push_duration(name.clone(), ms);
                }
            }
        }
        for (name, typo) in self.typography.iter() {
            builder.push_typo(
                name.clone(),
                typo.family.clone(),
                typo.size,
                typo.weight.axis(),
                typo.tracking,
                typo.line_height,
            );
        }

        builder.build()
    }

    /// Materializes portable tokens once. Clones share each table until edited.
    #[must_use]
    pub fn from_shared_snapshot(
        mapped: &byard_shared::theme_snapshot::MappedThemeSnapshot,
    ) -> Self {
        let mut theme = Self::byard_base();
        theme.active_dark = mapped.dark_mode();

        let light_map = Arc::make_mut(&mut theme.schemes)
            .entry(SCHEME_LIGHT.to_string())
            .or_default();
        for entry in mapped.light_colors() {
            if let Some(name) = mapped.string_at(entry.name_off, entry.name_len) {
                light_map.insert(name.to_string(), rgba_to_rgb_i64(entry.rgba));
            }
        }

        let dark_map = Arc::make_mut(&mut theme.schemes)
            .entry(SCHEME_DARK.to_string())
            .or_default();
        for entry in mapped.dark_colors() {
            if let Some(name) = mapped.string_at(entry.name_off, entry.name_len) {
                dark_map.insert(name.to_string(), rgba_to_rgb_i64(entry.rgba));
            }
        }

        for entry in mapped.shapes() {
            if let Some(name) = mapped.string_at(entry.name_off, entry.name_len) {
                let token = if entry.uniform != 0 {
                    ShapeToken::Uniform(entry.radii[0])
                } else {
                    ShapeToken::Corners(entry.radii)
                };
                Arc::make_mut(&mut theme.shapes).insert(name.to_string(), token);
            }
        }

        for entry in mapped.springs() {
            if let Some(name) = mapped.string_at(entry.name_off, entry.name_len) {
                Arc::make_mut(&mut theme.motion).insert(
                    name.to_string(),
                    MotionToken::Spring {
                        stiffness: entry.stiffness,
                        damping: entry.damping_ratio,
                    },
                );
            }
        }

        for entry in mapped.durations() {
            if let Some(name) = mapped.string_at(entry.name_off, entry.name_len) {
                Arc::make_mut(&mut theme.motion)
                    .insert(name.to_string(), MotionToken::Duration(entry.ms));
            }
        }

        for entry in mapped.typos() {
            if let Some(name) = mapped.string_at(entry.name_off, entry.name_len) {
                let family = if entry.has_family != 0 {
                    mapped
                        .string_at(entry.family_off, entry.family_len)
                        .map(ToOwned::to_owned)
                } else {
                    None
                };
                Arc::make_mut(&mut theme.typography).insert(
                    name.to_string(),
                    TypoToken {
                        family,
                        size: entry.size,
                        weight: FontWeight::from_axis(entry.weight),
                        tracking: entry.tracking,
                        line_height: entry.line_height,
                    },
                );
            }
        }

        theme
    }
}

#[allow(clippy::cast_precision_loss)]
fn rgb_i64_to_rgba(rgb: i64) -> [f32; 4] {
    let r = ((rgb >> 16) & 0xFF) as f32 / 255.0;
    let g = ((rgb >> 8) & 0xFF) as f32 / 255.0;
    let b = (rgb & 0xFF) as f32 / 255.0;
    [r, g, b, 1.0]
}

#[allow(clippy::cast_possible_truncation)]
fn rgba_to_rgb_i64(rgba: [f32; 4]) -> i64 {
    let r = (rgba[0].clamp(0.0, 1.0) * 255.0).round() as i64;
    let g = (rgba[1].clamp(0.0, 1.0) * 255.0).round() as i64;
    let b = (rgba[2].clamp(0.0, 1.0) * 255.0).round() as i64;
    (r << 16) | (g << 8) | b
}

/// Resolves a typography token name to a font size using the built-in M3 scale
/// (no theme override). Retained for callers without a [`Theme`] in hand.
#[must_use]
pub fn resolve_typo(token: &str) -> Option<f32> {
    let key = token.strip_prefix("m3.").unwrap_or(token);
    // An emphasized style is the same size as the style it emphasizes.
    let key = key
        .strip_suffix(EMPHASIZED)
        .filter(|plain| M3_TYPO.iter().take(M3_STYLES).any(|(n, ..)| n == plain))
        .unwrap_or(key);
    M3_TYPO
        .iter()
        .find(|(name, ..)| *name == key)
        .map(|(_, size, ..)| *size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_camel_maps_snake_and_leaves_camel() {
        assert_eq!(to_camel("primary_container"), "primaryContainer");
        assert_eq!(to_camel("title_large"), "titleLarge");
        assert_eq!(to_camel("primary"), "primary");
        assert_eq!(to_camel("onSurface"), "onSurface");
    }

    #[test]
    fn resolve_typo_known_tokens() {
        assert_eq!(resolve_typo("titleLarge"), Some(22.0));
        assert_eq!(resolve_typo("bodyMedium"), Some(14.0));
        assert_eq!(resolve_typo("display"), Some(36.0));
    }

    #[test]
    fn resolve_typo_m3_prefix_stripped() {
        assert_eq!(resolve_typo("m3.titleLarge"), Some(22.0));
        assert_eq!(resolve_typo("m3.headlineLarge"), Some(32.0));
    }

    #[test]
    fn resolve_typo_unknown_returns_none() {
        assert_eq!(resolve_typo("notAToken"), None);
    }

    #[test]
    fn base_light_and_dark_differ_on_surface() {
        let t = Theme::byard_base();
        assert_ne!(t.color("onSurface", false), t.color("onSurface", true));
        assert_ne!(t.color("surface", false), t.color("surface", true));
    }

    #[test]
    fn color_falls_back_to_light_when_dark_token_missing() {
        let mut t = Theme::byard_base();
        // A custom token defined only in light resolves in dark via fallback.
        t.set_color("light", "brand", 0x0012_3456);
        assert_eq!(t.color("brand", true), Some(0x0012_3456));
    }

    #[test]
    fn a_colour_is_read_whole_and_short() {
        assert_eq!(parse_hex("#6750A4"), Some(0x0067_50A4));
        assert_eq!(parse_hex("6750a4"), Some(0x0067_50A4));
        assert_eq!(parse_hex("#1F0"), Some(0x0011_FF00));
        for wrong in ["#12", "#GGGGGG", "+12345", "", "#é1"] {
            assert_eq!(parse_hex(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_colour_put_over_one_scheme_leaves_the_other_as_it_was() {
        let mut t = Theme::byard_base();
        let own = [false, true].map(|dark| t.color("primary", dark));
        let red = BTreeMap::from([("primary".to_string(), 0x00FF_0000)]);
        t.put_over(BTreeMap::new(), red);
        assert_eq!(t.color("primary", false), own[0]);
        assert_eq!(t.color("primary", true), Some(0x00FF_0000));
        assert_eq!(t.own_color("primary", true), own[1]);
        t.put_over(BTreeMap::new(), BTreeMap::new());
        assert_eq!(t.color("primary", true), own[1]);
    }

    #[test]
    fn shape_and_typo_tokens_resolve() {
        let t = Theme::byard_base();
        assert_eq!(t.shape("cornerLg"), Some(ShapeToken::Uniform(16.0)));
        assert_eq!(t.typo_size("titleLarge"), Some(22.0));
        assert!(t.shape("cornerNope").is_none());
    }

    #[test]
    fn the_tokens_of_each_kind_are_listed_sorted() {
        let mut t = Theme::byard_base();
        t.set_color("dark", "onlyDark", 0x0012_3456);
        let colors: Vec<&str> = t.color_tokens().collect();
        assert!(colors.contains(&"primary") && colors.contains(&"surface"));
        // A scheme other than the light one adds no name of its own.
        assert!(!colors.contains(&"onlyDark"));
        assert!(colors.windows(2).all(|w| w[0] < w[1]));
        assert!(t.typo_tokens().any(|n| n == "titleLarge"));
        assert!(t.shape_tokens().any(|n| n == "cornerLg"));
    }

    #[test]
    fn a_shape_token_can_give_each_corner_its_own_radius() {
        let mut t = Theme::byard_base();
        t.set_shape_corners("ticket", [16.0, 16.0, 0.0, 16.0]);
        let ticket = t.shape("ticket").unwrap();
        assert_eq!(ticket.corners(), [16.0, 16.0, 0.0, 16.0]);
        assert_eq!(ticket.uniform(), None);
        // A uniform token reads as the same radius in every corner.
        assert_eq!(t.shape("cornerXl").unwrap().corners(), [28.0; 4]);
        // Declaring a name again replaces it, whichever form it had.
        t.set_shape("ticket", 8.0);
        assert_eq!(t.shape("ticket"), Some(ShapeToken::Uniform(8.0)));
    }

    #[test]
    fn set_color_canonicalizes_snake_keys() {
        let mut t = Theme::byard_base();
        t.set_color("light", "primary_container", 0x00AB_CDEF);
        assert_eq!(t.color("primaryContainer", false), Some(0x00AB_CDEF));
    }

    #[test]
    fn default_is_base_light() {
        let t = Theme::default();
        assert!(!t.active_dark);
        assert_eq!(
            t.on_surface(),
            Theme::byard_base().color("onSurface", false).unwrap()
        );
    }

    #[test]
    fn font_weight_parse_and_axis() {
        assert_eq!(FontWeight::parse("medium"), Some(FontWeight::Medium));
        assert_eq!(FontWeight::parse("700"), Some(FontWeight::Bold));
        assert_eq!(FontWeight::parse("nope"), None);
        assert_eq!(FontWeight::Medium.axis(), 500);
    }

    #[test]
    fn every_role_byard_paints_with_is_in_both_base_schemes() {
        // A role missing here would fall back to black: the menus were drawn
        // black on black when they asked for `surface_container`.
        for role in Role::ALL {
            for (base, name) in [(BASE_LIGHT, "light"), (BASE_DARK, "dark")] {
                assert!(
                    base.iter().any(|(k, _)| *k == role.token()),
                    "{role:?} ({}) is not in the {name} base scheme",
                    role.token()
                );
            }
        }
    }

    #[test]
    fn a_theme_without_a_role_falls_back_to_the_base_scheme() {
        let mut t = Theme::byard_base();
        for scheme in Arc::make_mut(&mut t.schemes).values_mut() {
            scheme.remove("surfaceContainer");
        }
        assert_eq!(t.role_color(Role::SurfaceContainer, false), 0x00F1_ECF4);
        assert_eq!(t.role_color(Role::SurfaceContainer, true), 0x001E_2022);
    }

    #[test]
    fn base_themes_share_tables_until_a_local_override() {
        let base = Theme::byard_base();
        let mut other = Theme::byard_base();
        assert!(Arc::ptr_eq(&base.schemes, &other.schemes));
        other.set_color("light", "localAccent", 123);
        assert_eq!(base.color("localAccent", false), None);
        assert_eq!(other.color("localAccent", false), Some(123));
        assert!(Arc::ptr_eq(&base.typography, &other.typography));
    }

    #[test]
    fn shared_snapshot_round_trips_base_theme() {
        let base = Theme::byard_base();
        let bytes = base.to_shared_snapshot(42, true);
        let mapped = byard_shared::theme_snapshot::MappedThemeSnapshot::from_bytes(bytes)
            .expect("valid mapped snapshot");
        assert_eq!(mapped.generation(), 42);
        assert!(mapped.dark_mode());

        let restored = Theme::from_shared_snapshot(&mapped);
        assert!(restored.active_dark);
        assert_eq!(
            restored.color("primary", false),
            base.color("primary", false)
        );
        assert_eq!(restored.color("primary", true), base.color("primary", true));
        assert_eq!(restored.shape("cornerLg"), base.shape("cornerLg"));
        assert_eq!(restored.typo("titleLarge"), base.typo("titleLarge"));
        assert_eq!(
            restored.motion("springSpatialDefault"),
            base.motion("springSpatialDefault")
        );
        assert_eq!(
            restored.motion("durationMedium1"),
            base.motion("durationMedium1")
        );
    }
}
