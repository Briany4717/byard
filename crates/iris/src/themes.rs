//! The themes Iris can wear: its own, a few that come with it (`themes/`), and
//! the ones in the user's folder.
//!
//! A theme is a TOML file with a name and the colours of one look or of two,
//! `[dark]` and `[light]`. Four colours are enough, and what a file leaves out
//! is mixed from them in the proportions of Iris's own:
//!
//! ```toml
//! name = "Fjord"
//! by = "You"
//!
//! [dark]
//! ground = "#0F1A1F"  # the window
//! sheet = "#16242B"   # what the work is on
//! ink = "#DCE7EA"     # what is read
//! accent = "#4FB6C6"  # what is chosen
//!
//! [dark.code]
//! keyword = "#E0A3C8"
//! ```
//!
//! A theme made for Zed, a JSON file, is read too.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use byard_compiler::interp::theme::{parse_hex, to_camel};
use serde_json::Value as Json;

use crate::plugins::Plugins;
use crate::words::{self, Arg, Language};

/// The theme Iris is drawn with when none is chosen, whose colours are those
/// of its `byard.toml`.
pub const OWN: &str = "Iris";

/// The themes that come with Iris, besides its own.
const SHIPPED: [&str; 13] = [
    include_str!("../themes/midnight.toml"),
    include_str!("../themes/dim.toml"),
    include_str!("../themes/paper.toml"),
    include_str!("../themes/contrast.toml"),
    include_str!("../themes/catppuccin.toml"),
    include_str!("../themes/dracula.toml"),
    include_str!("../themes/everforest.toml"),
    include_str!("../themes/gruvbox.toml"),
    include_str!("../themes/nord.toml"),
    include_str!("../themes/one.toml"),
    include_str!("../themes/rose-pine.toml"),
    include_str!("../themes/solarized.toml"),
    include_str!("../themes/tokyo-night.toml"),
];

/// One look of a theme: its colours by the names Iris's views read them by.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct Look {
    /// The theme's name.
    pub name: String,
    /// Who made it, or the empty text.
    pub by: String,
    /// Whether it is a dark one.
    pub dark: bool,
    /// Whether it is in the user's folder.
    pub own: bool,
    /// The name of the plugin that brings it, or the empty text.
    pub plugin: String,
    /// Its colours, `0xRRGGBB`, by token.
    pub colors: BTreeMap<String, i64>,
}

impl Look {
    /// Whether its file is one that may change while Iris runs.
    fn changes(&self) -> bool {
        self.own || !self.plugin.is_empty()
    }
}

/// Every theme there is, and what is wrong with the files that are none.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct Themes {
    /// The looks, the dark ones first and in each half Iris's own, those that
    /// come with it and the user's.
    pub looks: Vec<Look>,
    /// A line for each file of the user's folder that could not be read.
    pub problems: Vec<String>,
}

/// The looks Iris wears: one for each scheme.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct Worn {
    /// The colours of the light scheme.
    pub light: BTreeMap<String, i64>,
    /// The colours of the dark one.
    pub dark: BTreeMap<String, i64>,
    /// Whether the file of either may change while Iris runs.
    pub own: bool,
}

/// The user's folder of themes, and those the plugins bring.
pub struct Wardrobe {
    folder: PathBuf,
    plugins: Arc<Plugins>,
}

impl Wardrobe {
    /// The one in Iris's data directory.
    #[must_use]
    pub fn at(data_dir: &Path) -> Self {
        Self {
            folder: data_dir.join("themes"),
            plugins: Arc::default(),
        }
    }

    /// With the themes of `plugins` too.
    #[must_use]
    pub fn with(self, plugins: Arc<Plugins>) -> Self {
        Self { plugins, ..self }
    }

    /// The plugins whose themes are there too.
    #[must_use]
    pub const fn plugins(&self) -> &Arc<Plugins> {
        &self.plugins
    }

    /// Where the user's themes are.
    #[must_use]
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Every theme there is. One of a plugin's with the name of another takes
    /// its place, and one of the user's that of both.
    #[must_use]
    pub fn all(&self) -> Themes {
        self.all_in(Language::En)
    }

    /// As [`all`](Self::all), with problem messages spoken in `lang`.
    #[must_use]
    pub fn all_in(&self, lang: Language) -> Themes {
        let mut out = Themes::default();
        for look in shipped() {
            out.looks.push(look);
        }
        let plugged = self.plugins.themes();
        let files = plugged.iter().map(|(path, by)| (path, by.as_str()));
        let own = self.files();
        for (path, plugin) in files.chain(own.iter().map(|path| (path, ""))) {
            match read(lang, path, plugin) {
                Ok(looks) => {
                    for look in looks {
                        out.looks
                            .retain(|l| l.name != look.name || l.dark != look.dark);
                        out.looks.push(look);
                    }
                }
                Err(why) => {
                    let file = path.file_name().unwrap_or_default().to_string_lossy();
                    out.problems.push(format!("{file}: {why}"));
                }
            }
        }
        // A stable sort, which leaves each half in the order it was made in.
        out.looks.sort_by_key(|look| (!look.dark, look.name != OWN));
        out
    }

    /// The looks of the themes `light` and `dark`. One that is gone, or has no
    /// look of that scheme, is Iris's own.
    #[must_use]
    pub fn worn(&self, light: &str, dark: &str) -> Worn {
        let light = self.look(light, false);
        let dark = self.look(dark, true);
        Worn {
            own: [&light, &dark].iter().any(|look| look.changes()),
            light: light.colors,
            dark: dark.colors,
        }
    }

    fn look(&self, name: &str, dark: bool) -> Look {
        let is = |look: &Look| look.name == name && look.dark == dark;
        let find = |path: &Path, plugin: &str| {
            let looks = read(Language::En, path, plugin).unwrap_or_default();
            looks.into_iter().find(is)
        };
        let own = || self.files().iter().find_map(|path| find(path, ""));
        let plugged = || {
            let themes = self.plugins.themes();
            themes.iter().find_map(|(path, plugin)| find(path, plugin))
        };
        let shipped = || shipped().find(is);
        Some(name)
            .filter(|name| *name != OWN)
            .and_then(|_| own().or_else(plugged))
            .or_else(shipped)
            .unwrap_or_else(|| iris(dark))
    }

    /// Writes a theme with the colours of `name` to change, under a name of its
    /// own, and gives its file.
    ///
    /// # Errors
    ///
    /// The I/O error, when it cannot be written.
    pub fn copy(&self, name: &str, dark: bool) -> io::Result<(PathBuf, String)> {
        self.copy_in(Language::En, name, dark)
    }

    /// As [`copy`](Self::copy), with the generated theme title spoken in `lang`.
    ///
    /// # Errors
    ///
    /// The I/O error, when it cannot be written.
    pub fn copy_in(&self, lang: Language, name: &str, dark: bool) -> io::Result<(PathBuf, String)> {
        std::fs::create_dir_all(&self.folder)?;
        let look = self.look(name, dark);
        for n in 1.. {
            let (title, stem) = match n {
                1 => (
                    words::tr(lang, "My theme").to_owned(),
                    "my-theme".to_owned(),
                ),
                n => (
                    words::say(lang, "My theme {n}", &[("n", Arg::from(n))]),
                    format!("my-theme-{n}"),
                ),
            };
            let path = self.folder.join(format!("{stem}.toml"));
            let text = write(&look, &title);
            match std::fs::File::create_new(&path) {
                Ok(mut file) => {
                    io::Write::write_all(&mut file, text.as_bytes())?;
                    return Ok((path, title));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        unreachable!("the numbers do not end")
    }

    /// The files of the user's folder that may be themes, by name.
    fn files(&self) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(&self.folder) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| is_theme(p))
            .collect();
        files.sort_unstable();
        files
    }
}

/// Whether `path` is named as a theme's file is.
pub(crate) fn is_theme(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "toml" || e == "json")
}

/// Iris's own two looks and those that come with it.
fn shipped() -> impl Iterator<Item = Look> {
    let own = [true, false].map(iris).into_iter();
    own.chain(SHIPPED.iter().flat_map(|text| {
        // What is shipped is read by a test.
        looks(Language::En, text, false).unwrap_or_default()
    }))
}

/// Iris's own look, as its `byard.toml` declares it.
fn iris(dark: bool) -> Look {
    let manifest: toml::Table = toml::from_str(include_str!("../byard.toml")).unwrap_or_default();
    let scheme = if dark { "dark" } else { "light" };
    let table = manifest
        .get("theme")
        .and_then(|theme| theme.get("color")?.get(scheme)?.as_table());
    Look {
        name: OWN.to_string(),
        by: "Byard".to_string(),
        dark,
        own: false,
        plugin: String::new(),
        colors: table
            .into_iter()
            .flatten()
            .filter_map(|(token, hex)| Some((to_camel(token), parse_hex(hex.as_str()?)?)))
            .collect(),
    }
}

/// The looks of the file at `path`, of the plugin named `plugin` when it is
/// not the user's own.
fn read(lang: Language, path: &Path, plugin: &str) -> Result<Vec<Look>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut read = if path.extension().is_some_and(|e| e == "json") {
        from_zed(lang, &text)?
    } else {
        looks(lang, &text, true)?
    };
    if !plugin.is_empty() {
        for look in &mut read {
            look.own = false;
            plugin.clone_into(&mut look.plugin);
        }
    }
    Ok(read)
}

// ── the colours ──────────────────────────────────────────────────────────

type Rgb = [f32; 3];

fn channels(rgb: i64) -> Rgb {
    #[allow(clippy::cast_precision_loss)]
    [16, 8, 0].map(|shift| ((rgb >> shift) & 0xFF) as f32)
}

fn packed(rgb: Rgb) -> i64 {
    #[allow(clippy::cast_possible_truncation)]
    rgb.iter().fold(0, |all, c| {
        (all << 8) | i64::from(c.round().clamp(0.0, 255.0) as i32)
    })
}

/// `a` with `share` of `b` in it, as a design tool mixes them.
fn mix(a: i64, b: i64, share: f32) -> i64 {
    let (a, b) = (channels(a), channels(b));
    packed(std::array::from_fn(|i| a[i] + (b[i] - a[i]) * share))
}

/// How bright a colour is, from 0 to 1 (WCAG's relative luminance).
fn luminance(rgb: i64) -> f32 {
    let [r, g, b] = channels(rgb).map(|c| {
        let c = c / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// The contrast of two colours, from 1 to 21 (WCAG's).
fn contrast(a: i64, b: i64) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `color` brought towards `ink` until it reads on every one of `under`.
fn readable(color: i64, ink: i64, under: [i64; 2], least: f32) -> i64 {
    (0..=20_u8)
        .map(|step| mix(color, ink, f32::from(step) / 20.0))
        .find(|c| under.iter().all(|&u| contrast(*c, u) >= least))
        .unwrap_or(ink)
}

/// What a file says of one look, by the names of the format.
#[derive(Default)]
struct Written {
    colors: BTreeMap<&'static str, i64>,
    lights: Vec<i64>,
}

/// The names a look may give a colour to, and those of its `code`.
const NAMES: [&str; 24] = [
    "ground",
    "sheet",
    "raised",
    "raised_2",
    "line",
    "line_strong",
    "over",
    "ink",
    "read",
    "ink_2",
    "ink_3",
    "accent",
    "on_accent",
    "link",
    "chosen",
    "chosen_on_sheet",
    "lit",
    "lit_over",
    "good",
    "care",
    "bad",
    "bar",
    "shade",
    "error",
];
const CODE: [&str; 10] = [
    "keyword",
    "name",
    "string",
    "number",
    "property",
    "comment",
    "gutter",
    "selection",
    "found",
    "found_now",
];
/// The ones a look has to say.
const NEEDED: [&str; 4] = ["ground", "sheet", "ink", "accent"];

impl Written {
    /// Every colour Iris reads: those written, and the rest mixed from them in
    /// the proportions Iris's own look has.
    // One line for each colour, which is easier to read whole.
    #[allow(clippy::too_many_lines)]
    fn colors(&self, dark: bool) -> Option<BTreeMap<String, i64>> {
        let get = |name: &str| self.colors.get(name).copied();
        let [ground, sheet, ink, accent] =
            [get("ground")?, get("sheet")?, get("ink")?, get("accent")?];
        let by = |in_dark: f32, in_light: f32| if dark { in_dark } else { in_light };
        let own = iris(dark).colors;
        let of_iris = |token: &str| own.get(token).copied().unwrap_or(ink);
        let or = |name: &str, made: i64| get(name).unwrap_or(made);
        let on = [ground, sheet];

        let raised = or("raised", mix(sheet, ink, 0.045));
        let raised_2 = or("raised_2", mix(sheet, ink, 0.104));
        let line = or("line", mix(sheet, ink, by(0.069, 0.1)));
        let line_strong = or("line_strong", mix(sheet, ink, by(0.43, 0.53)));
        let ink_2 = or("ink_2", readable(mix(ink, sheet, 0.31), ink, on, 5.5));
        let ink_3 = or("ink_3", readable(mix(ink, sheet, 0.46), ink, on, 4.5));
        // White is what is written on an accent, unless it cannot be read.
        let on_accent = or(
            "on_accent",
            [0x00FF_FFFF, 0x0010_1418]
                .into_iter()
                .find(|c| contrast(*c, accent) >= 2.8)
                .unwrap_or(0x00FF_FFFF),
        );
        let state = |name: &str, token: &str| or(name, readable(of_iris(token), ink, on, 4.5));
        let (good, care) = (state("good", "good"), state("care", "care"));
        let bad = get("bad").or(get("error"));
        let bad = bad.unwrap_or_else(|| readable(of_iris("bad"), ink, on, 4.5));
        let lights: [i64; 5] = std::array::from_fn(|i| {
            let light = self.lights.get(i).copied();
            light.unwrap_or_else(|| match i {
                0 => accent,
                i => of_iris(&format!("light{}", i + 1)),
            })
        });
        let code = |name: &str, token: &str| or(name, readable(of_iris(token), ink, on, 4.5));
        let marked = if dark { care } else { lights[2] };

        let over = mix(mix(ink, accent, 0.28), sheet, by(0.15, 0.35));
        // A link is read, so it stands further from what is under it.
        let read_as_link = mix(accent, by_scheme(dark, 0x00FF_FFFF, ink), by(0.3, 0.22));

        let tokens = [
            ("ground", ground),
            ("sheet", sheet),
            ("surface2", raised),
            ("surface3", raised_2),
            ("line", line),
            ("lineStrong", line_strong),
            ("over", or("over", over)),
            ("ink", ink),
            ("read", or("read", mix(ink, sheet, 0.13))),
            ("ink2", ink_2),
            ("ink3", ink_3),
            ("azure", accent),
            ("link", or("link", readable(read_as_link, ink, on, 4.5))),
            ("onAzure", on_accent),
            ("tone", or("chosen", mix(ground, accent, by(0.17, 0.12)))),
            (
                "toneIn",
                or("chosen_on_sheet", mix(sheet, accent, by(0.17, 0.13))),
            ),
            ("lit", or("lit", mix(sheet, accent, by(0.27, 0.24)))),
            (
                "litOver",
                or("lit_over", mix(sheet, accent, by(0.335, 0.3))),
            ),
            ("good", good),
            ("care", care),
            ("bad", bad),
            ("bar", or("bar", mix(sheet, ink, by(0.24, 0.28)))),
            ("shade", or("shade", by_scheme(dark, 0, ink))),
            ("synKey", code("keyword", "synKey")),
            ("synName", code("name", "synName")),
            ("synString", code("string", "synString")),
            ("synNumber", code("number", "synNumber")),
            ("synProp", code("property", "synProp")),
            ("synDim", or("comment", ink_3)),
            (
                "gutter",
                or(
                    "gutter",
                    readable(mix(sheet, ink, 0.41), ink, [sheet; 2], 3.6),
                ),
            ),
            (
                "selection",
                or("selection", mix(sheet, accent, by(0.3, 0.23))),
            ),
            ("found", or("found", mix(sheet, marked, by(0.22, 0.28)))),
            (
                "foundNow",
                or("found_now", mix(sheet, marked, by(0.38, 0.53))),
            ),
            ("light1", lights[0]),
            ("light2", lights[1]),
            ("light3", lights[2]),
            ("light4", lights[3]),
            ("light5", lights[4]),
            // The names Byard's own controls read.
            ("primary", accent),
            ("onPrimary", on_accent),
            ("background", ground),
            ("onBackground", ink),
            ("surface", sheet),
            ("onSurface", ink),
            ("onSurfaceVariant", ink_2),
            ("surfaceContainer", raised),
            ("surfaceContainerHigh", raised_2),
            ("surfaceContainerHighest", raised_2),
            ("outline", line_strong),
            ("outlineVariant", line),
            ("error", bad),
            ("onError", by_scheme(dark, sheet, 0x00FF_FFFF)),
        ];
        Some(tokens.map(|(name, rgb)| (name.to_string(), rgb)).into())
    }
}

fn by_scheme(dark: bool, in_dark: i64, in_light: i64) -> i64 {
    if dark { in_dark } else { in_light }
}

// ── Iris's format ────────────────────────────────────────────────────────

/// The looks a theme's file has, or what is wrong with it.
fn looks(lang: Language, text: &str, own: bool) -> Result<Vec<Look>, String> {
    let file: toml::Table = toml::from_str(text).map_err(|e| {
        let line = e
            .span()
            .map(|at| text[..at.start.min(text.len())].matches('\n').count() + 1);
        match line {
            Some(line) => words::say(
                lang,
                "line {line}: {error}",
                &[("line", Arg::from(line)), ("error", Arg::from(e.message()))],
            ),
            None => e.message().to_owned(),
        }
    })?;
    for key in file.keys() {
        if !["name", "by", "dark", "light"].contains(&key.as_str()) {
            return Err(words::say(
                lang,
                "`{key}` is no part of a theme",
                &[("key", Arg::from(key.as_str()))],
            ));
        }
    }
    let name = file.get("name").and_then(toml::Value::as_str);
    let name = name.map(str::trim).filter(|n| !n.is_empty());
    let name = name.ok_or_else(|| words::tr(lang, "it has no `name`"))?;
    let by = file.get("by").and_then(toml::Value::as_str).unwrap_or("");
    let mut out = Vec::new();
    for dark in [true, false] {
        let scheme = if dark { "dark" } else { "light" };
        let Some(table) = file.get(scheme) else {
            continue;
        };
        let table = table.as_table().ok_or_else(|| {
            words::say(
                lang,
                "`{scheme}` is a table of colours, `[{scheme}]`",
                &[("scheme", Arg::from(scheme))],
            )
        })?;
        let written = written(lang, table, scheme)?;
        let missing = || {
            let lacks: Vec<_> = NEEDED
                .iter()
                .filter(|n| !written.colors.contains_key(*n))
                .map(|n| format!("`{n}`"))
                .collect();
            let keys = lacks.join(", ");
            words::say(
                lang,
                "`[{scheme}]` needs {keys}",
                &[
                    ("scheme", Arg::from(scheme)),
                    ("keys", Arg::from(keys.as_str())),
                ],
            )
        };
        out.push(Look {
            name: name.to_owned(),
            by: by.to_owned(),
            dark,
            own,
            plugin: String::new(),
            colors: written.colors(dark).ok_or_else(missing)?,
        });
    }
    if out.is_empty() {
        return Err(words::tr(lang, "it has neither a `[dark]` nor a `[light]`").to_owned());
    }
    Ok(out)
}

fn written(lang: Language, table: &toml::Table, scheme: &str) -> Result<Written, String> {
    let mut out = Written::default();
    let color = |at: &str, value: &toml::Value| {
        let hex = value.as_str().and_then(parse_hex);
        hex.ok_or_else(|| {
            words::say(
                lang,
                "`{at}` is no colour: write it as \"#RRGGBB\"",
                &[("at", Arg::from(at))],
            )
        })
    };
    for (key, value) in table {
        let at = format!("{scheme}.{key}");
        match (key.as_str(), value) {
            ("lights", toml::Value::Array(lights)) => {
                if lights.len() != 5 {
                    return Err(words::say(
                        lang,
                        "`{at}` has five colours",
                        &[("at", Arg::from(at.as_str()))],
                    ));
                }
                for light in lights {
                    out.lights.push(color(&at, light)?);
                }
            }
            ("code", toml::Value::Table(code)) => {
                for (key, value) in code {
                    let at = format!("{at}.{key}");
                    let known = CODE.iter().find(|n| *n == key);
                    let known = known.ok_or_else(|| unknown(lang, &at, key, &CODE))?;
                    out.colors.insert(known, color(&at, value)?);
                }
            }
            _ => {
                let known = NAMES.iter().find(|n| *n == key);
                let known = known.ok_or_else(|| unknown(lang, &at, key, &NAMES))?;
                out.colors.insert(known, color(&at, value)?);
            }
        }
    }
    Ok(out)
}

fn unknown(lang: Language, at: &str, key: &str, known: &[&str]) -> String {
    let near = byard_compiler::util::closest_match(key, known.iter().copied());
    match near {
        Some(near) => words::say(
            lang,
            "`{at}` is no colour of a theme, did you mean `{near}`?",
            &[("at", Arg::from(at)), ("near", Arg::from(near))],
        ),
        None => words::say(
            lang,
            "`{at}` is no colour of a theme",
            &[("at", Arg::from(at))],
        ),
    }
}

/// `look` as a file to change, under `name`.
fn write(look: &Look, name: &str) -> String {
    let scheme = if look.dark { "dark" } else { "light" };
    let hex = |token: &str| {
        let rgb = look.colors.get(token).copied().unwrap_or_default();
        format!("\"#{rgb:06X}\"")
    };
    let line = |name: &str, token: &str, says: &str| {
        let written = format!("{name} = {}", hex(token));
        if says.is_empty() {
            format!("{written}\n")
        } else {
            format!("{written:<28}# {says}\n")
        }
    };
    let mut out = format!(
        "# A theme for Iris. Save it to see it. The first four colours of a look are\n\
         # needed, and what you take out is mixed from them. It may have a [dark]\n\
         # look, a [light] one or both.\n\
         name = \"{name}\"\nby = \"\"\n\n[{scheme}]\n"
    );
    for (name, token, says) in [
        ("ground", "ground", "the window"),
        ("sheet", "sheet", "what the work is on"),
        ("ink", "ink", "what is read"),
        ("accent", "azure", "what is chosen, and Run"),
        ("raised", "surface2", "menus and fields"),
        ("raised_2", "surface3", ""),
        ("line", "line", "what parts one thing from another"),
        ("line_strong", "lineStrong", ""),
        ("over", "over", "what a hand is over, a tenth of it"),
        ("read", "read", "code and long text"),
        ("ink_2", "ink2", "what says less"),
        ("ink_3", "ink3", "what says least"),
        ("on_accent", "onAzure", "what is written on the accent"),
        ("link", "link", ""),
        ("chosen", "tone", "a row chosen on the window"),
        ("chosen_on_sheet", "toneIn", "and on the sheet"),
        ("lit", "lit", "the button a screen is for"),
        ("lit_over", "litOver", "with a hand over it"),
        ("good", "good", ""),
        ("care", "care", ""),
        ("bad", "bad", ""),
        ("bar", "bar", "a bar of a chart"),
        ("shade", "shade", "the shadow under a dialog"),
    ] {
        out.push_str(&line(name, token, says));
    }
    let lights = ["light1", "light2", "light3", "light4", "light5"].map(hex);
    out.push_str("# The five lights that come to a hand.\n");
    let lights = lights.join(", ");
    let _ = write!(out, "lights = [{lights}]\n\n[{scheme}.code]\n");
    for (name, token, says) in [
        ("keyword", "synKey", ""),
        ("name", "synName", "views, types and functions"),
        ("string", "synString", ""),
        ("number", "synNumber", ""),
        ("property", "synProp", ""),
        ("comment", "synDim", "and what joins the words"),
        ("gutter", "gutter", "the numbers of the lines"),
        ("selection", "selection", ""),
        ("found", "found", "what a search finds"),
        ("found_now", "foundNow", "and the one it is at"),
    ] {
        out.push_str(&line(name, token, says));
    }
    out
}

// ── Zed's format ─────────────────────────────────────────────────────────

/// The looks of a theme family made for Zed.
fn from_zed(lang: Language, text: &str) -> Result<Vec<Look>, String> {
    let file: Json = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let by = file.get("author").and_then(Json::as_str).unwrap_or("");
    let themes = file.get("themes").and_then(Json::as_array);
    let themes =
        themes.ok_or_else(|| words::tr(lang, "it is no theme made for Zed: it has no `themes`"))?;
    let looks: Vec<Look> = themes.iter().filter_map(|t| zed_look(t, by)).collect();
    if looks.is_empty() {
        return Err(words::tr(
            lang,
            "none of its themes says its background, its text and its accent",
        )
        .to_owned());
    }
    Ok(looks)
}

fn zed_look(theme: &Json, by: &str) -> Option<Look> {
    let dark = theme.get("appearance")?.as_str()? != "light";
    let style = theme.get("style")?;
    let first = |keys: &[&str], under: i64| {
        keys.iter()
            .find_map(|key| over(style.get(key)?.as_str()?, under))
    };
    let base = by_scheme(dark, 0, 0x00FF_FFFF);
    let ground = first(&["background", "title_bar.background"], base)?;
    let sheet = first(&["editor.background"], ground).unwrap_or(ground);
    let player = || {
        let player = style.get("players")?.as_array()?.first()?;
        Some((
            player.get("cursor")?.as_str()?,
            player.get("selection")?.as_str()?,
        ))
    };
    let mut out = Written::default();
    let mut put = |name: &'static str, color: Option<i64>| {
        if let Some(color) = color {
            out.colors.insert(name, color);
        }
    };
    put("ground", Some(ground));
    put("sheet", Some(sheet));
    let ink = first(&["text", "editor.foreground"], sheet)?;
    put("ink", Some(ink));
    let accent = first(&["text.accent", "icon.accent"], sheet);
    let accent = accent.or_else(|| over(player()?.0, sheet));
    put("accent", Some(accent?));
    put("raised", first(&["elevated_surface.background"], sheet));
    put("line", first(&["border.variant", "border"], sheet));
    put("read", first(&["editor.foreground"], sheet));
    let quiet =
        |keys: &[&str], least| first(keys, sheet).map(|c| readable(c, ink, [ground, sheet], least));
    put("ink_2", quiet(&["text.muted"], 4.5));
    put("ink_3", quiet(&["text.placeholder", "text.muted"], 4.5));
    put("good", quiet(&["success", "created"], 3.6));
    put("care", quiet(&["warning", "modified"], 3.6));
    put("bad", quiet(&["error", "deleted"], 3.6));
    put("gutter", quiet(&["editor.line_number"], 3.0));
    put("found", first(&["search.match_background"], sheet));
    put(
        "selection",
        player().and_then(|(_, selection)| over(selection, sheet)),
    );
    let syntax = |keys: &[&str]| {
        let styles = style.get("syntax")?;
        keys.iter()
            .find_map(|key| over(styles.get(key)?.get("color")?.as_str()?, sheet))
    };
    put("keyword", syntax(&["keyword"]));
    put("name", syntax(&["type", "function"]));
    put("string", syntax(&["string"]));
    put("number", syntax(&["number", "constant"]));
    put("property", syntax(&["property", "variable"]));
    put("comment", syntax(&["comment"]));
    Some(Look {
        name: theme.get("name")?.as_str()?.to_string(),
        by: by.to_string(),
        dark,
        own: true,
        plugin: String::new(),
        colors: out.colors(dark)?,
    })
}

/// `hex` (`#RRGGBB` or `#RRGGBBAA`) as it looks on `under`.
fn over(hex: &str, under: i64) -> Option<i64> {
    let digits = hex.strip_prefix('#').unwrap_or(hex);
    if digits.len() != 8 {
        return parse_hex(digits);
    }
    let (rgb, alpha) = (digits.get(..6)?, digits.get(6..)?);
    let alpha = f32::from(u8::from_str_radix(alpha, 16).ok()?) / 255.0;
    // One that does not show says nothing.
    (alpha > 0.0).then(|| parse_hex(rgb).map(|rgb| mix(under, rgb, alpha)))?
}

#[cfg(test)]
mod tests;
