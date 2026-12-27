//! What Search Everywhere searches: a project's files, the views and
//! previews its `.byd` files declare, the theme tokens its `byard.toml`
//! gives, and Iris's actions. Read once when the search opens, and again
//! only when the project's files changed since.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use byard_compiler::parser::parse;

use super::actions::ACTIONS;
use crate::globs::Globs;
use crate::plugins::Plugins;
use crate::settings::Prefs;
use crate::words::{self, Arg, Language};

/// The most files a project is searched in. Past it the rest are not read:
/// a project is a page of views, and a folder this large is not one.
pub const MAX_FILES: usize = 20_000;

/// What a found thing is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// A file of the project.
    File,
    /// A view a `.byd` file declares.
    View,
    /// A preview a `.byd` file declares.
    Preview,
    /// A token of the theme.
    Token,
    /// Something Iris does.
    Action,
}

impl Kind {
    /// Every kind, in the order Search Everywhere's tabs list them.
    pub const ALL: [Self; 5] = [
        Self::File,
        Self::View,
        Self::Preview,
        Self::Token,
        Self::Action,
    ];

    /// Its name as the view reads it, which is also its tab's.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::View => "view",
            Self::Preview => "preview",
            Self::Token => "token",
            Self::Action => "action",
        }
    }

    /// The heading its results are under in the All tab.
    #[must_use]
    pub const fn heading(self) -> &'static str {
        match self {
            Self::File => "Files",
            Self::View => "Views",
            Self::Preview => "Previews",
            Self::Token => "Theme tokens",
            Self::Action => "Actions",
        }
    }

    /// The heading its results are under in the All tab, in `lang`.
    #[must_use]
    pub fn heading_in(self, lang: Language) -> &'static str {
        words::tr(lang, self.heading())
    }

    /// The kind a tab shows, or `None` for All.
    #[must_use]
    pub fn of_tab(tab: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|k| tab.strip_suffix('s') == Some(k.name()))
    }
}

/// One thing that can be found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// What it is.
    pub kind: Kind,
    /// What the query is matched against first, and what is shown.
    pub name: String,
    /// What is shown beside it: a file's folder, where a view is written, a
    /// token's value, an action's shortcut.
    pub detail: String,
    /// What else the query is matched against, with less weight: a file's
    /// whole path, an action's other words.
    pub also: String,
    /// The file it opens, by its id in the project, or the empty text.
    pub file: String,
    /// The line it opens at, from 1, or 0.
    pub line: i64,
    /// For an action, its id.
    pub action: String,
}

/// When an index was read: the files it saw, each with when it changed.
type Stamp = BTreeMap<String, Option<SystemTime>>;

/// A project's things, read once.
#[derive(Debug)]
pub struct Index {
    root: PathBuf,
    stamp: Stamp,
    entries: Vec<Entry>,
    truncated: bool,
    /// The settings it was read with.
    prefs: Arc<Prefs>,
    /// Which plugins it was read with.
    plugged: u64,
    /// The language it was read for.
    lang: Language,
}

impl Index {
    /// Reads the project at `root`, what `prefs` list of it, with the actions
    /// of `plugins`, in `lang`.
    #[must_use]
    pub fn read(root: &Path, prefs: Arc<Prefs>, plugins: &Plugins, lang: Language) -> Self {
        let plugged = plugins.generation();
        let (files, truncated) = walk(root, &Globs::new(&prefs.scan_exclusions));
        let stamp = stamp_of(root, &files);
        let mut entries = Vec::with_capacity(files.len() + ACTIONS.len());
        for id in &files {
            entries.push(file_entry(id));
        }
        for id in files.iter().filter(|f| {
            Path::new(f)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("byd"))
        }) {
            if let Ok(text) = std::fs::read_to_string(root.join(id)) {
                declarations(id, &text, &mut entries);
            }
        }
        tokens(root, lang, &mut entries);
        entries.extend(ACTIONS.iter().map(|action| action.entry(&prefs, lang)));
        plugins.each_action(|id, title, plugin, keys| {
            entries.push(Entry {
                kind: Kind::Action,
                name: title.to_owned(),
                detail: keys,
                also: plugin.to_owned(),
                file: String::new(),
                line: 0,
                action: format!("plugin:{id}"),
            });
        });
        Self {
            root: root.to_path_buf(),
            stamp,
            entries,
            truncated,
            prefs,
            plugged,
            lang,
        }
    }

    /// Whether it was read with these settings, these plugins and this language.
    #[must_use]
    pub fn follows(&self, prefs: &Arc<Prefs>, plugins: &Plugins, lang: Language) -> bool {
        self.lang == lang
            && self.plugged == plugins.generation()
            && (Arc::ptr_eq(&self.prefs, prefs) || self.prefs == *prefs)
    }

    /// Whether this is still what the project at `root` holds: the same
    /// files, none changed since.
    #[must_use]
    pub fn is_current(&self, root: &Path) -> bool {
        if self.root != root {
            return false;
        }
        let (files, _) = walk(root, &Globs::new(&self.prefs.scan_exclusions));
        stamp_of(root, &files) == self.stamp
    }

    /// The project it was read from.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Everything it holds.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Whether the project had more files than are searched.
    #[must_use]
    pub const fn truncated(&self) -> bool {
        self.truncated
    }
}

/// The project's files, by id, sorted, and whether there were more than
/// [`MAX_FILES`]. Hidden entries and those of `left_out` are not there.
fn walk(root: &Path, left_out: &Globs) -> (Vec<String>, bool) {
    let mut files = Vec::new();
    let mut folders = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = folders.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.filter_map(Result::ok) {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let id = if prefix.is_empty() {
                name.to_string()
            } else {
                format!("{prefix}/{name}")
            };
            if left_out.name(&id) {
                continue;
            }
            match entry.file_type() {
                Ok(t) if t.is_dir() => folders.push((entry.path(), id)),
                Ok(t) if t.is_file() => {
                    if files.len() == MAX_FILES {
                        files.sort_unstable();
                        return (files, true);
                    }
                    files.push(id);
                }
                _ => {}
            }
        }
    }
    files.sort_unstable();
    (files, false)
}

fn stamp_of(root: &Path, files: &[String]) -> Stamp {
    files
        .iter()
        .map(|id| {
            let changed = std::fs::metadata(root.join(id))
                .and_then(|m| m.modified())
                .ok();
            (id.clone(), changed)
        })
        .collect()
}

fn file_entry(id: &str) -> Entry {
    let (folder, name) = id.rsplit_once('/').unwrap_or(("", id));
    Entry {
        kind: Kind::File,
        name: name.to_string(),
        detail: folder.to_string(),
        also: id.to_string(),
        file: id.to_string(),
        line: 1,
        action: String::new(),
    }
}

/// The views and previews of the `.byd` file `id`, whose text is `text`.
fn declarations(id: &str, text: &str, out: &mut Vec<Entry>) {
    let parsed = parse(text);
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let line_of = |at: u32| -> i64 {
        let at = usize::try_from(at).unwrap_or(usize::MAX);
        i64::try_from(starts.partition_point(|s| *s <= at).max(1)).unwrap_or(i64::MAX)
    };
    let base = id.rsplit_once('/').map_or(id, |(_, name)| name);
    for view in &parsed.views {
        let line = line_of(view.span.start);
        out.push(Entry {
            kind: Kind::View,
            name: view.name.as_str().to_string(),
            detail: format!("{base}:{line}"),
            also: String::new(),
            file: id.to_string(),
            line,
            action: String::new(),
        });
    }
    for preview in &parsed.previews {
        let line = line_of(preview.span.start);
        let view = preview.call.name.as_str();
        out.push(Entry {
            kind: Kind::Preview,
            name: preview.name.clone(),
            detail: format!("{view}, {base}:{line}"),
            also: format!("{view}/{}", preview.name),
            file: id.to_string(),
            line,
            action: String::new(),
        });
    }
}

/// The theme's colour, type and shape tokens, as byld names them, each
/// opening `byard.toml` where the project declares it. A token the project
/// takes from `byard-base` as it is opens nothing.
fn tokens(root: &Path, lang: Language, out: &mut Vec<Entry>) {
    let Ok(manifest) = byard_project::manifest::Manifest::discover(Some(root)) else {
        return;
    };
    let toml_text = std::fs::read_to_string(root.join("byard.toml")).unwrap_or_default();
    let declared = declared_lines(&toml_text);
    let theme = &manifest.theme;
    let place = |token: &str| -> (String, i64) {
        declared
            .get(token)
            .map_or((String::new(), 0), |line| ("byard.toml".to_string(), *line))
    };
    let color_also = if lang.is_spanish() {
        "colour color"
    } else {
        "colour"
    };
    let type_also = if lang.is_spanish() {
        "type tipografia fuente font"
    } else {
        "type"
    };
    let shape_also = if lang.is_spanish() {
        "shape forma"
    } else {
        "shape"
    };
    for token in theme.color_tokens() {
        let light = theme.color(token, false);
        let dark = theme.has_dark().then(|| theme.color(token, true)).flatten();
        let detail = match (light, dark) {
            (Some(l), Some(d)) if l != d => {
                let l_hex = hex(l);
                let d_hex = hex(d);
                words::say(
                    lang,
                    "{light} light, {dark} dark",
                    &[
                        ("light", Arg::from(l_hex.as_str())),
                        ("dark", Arg::from(d_hex.as_str())),
                    ],
                )
            }
            (Some(l), _) => hex(l),
            (None, Some(d)) => {
                let d_hex = hex(d);
                words::say(lang, "{dark} dark", &[("dark", Arg::from(d_hex.as_str()))])
            }
            (None, None) => String::new(),
        };
        let (file, line) = place(token);
        out.push(token_entry(token, detail, color_also, file, line));
    }
    for token in theme.typo_tokens() {
        let detail = theme.typo(token).map_or_else(String::new, |t| {
            let family = t
                .family
                .as_deref()
                .unwrap_or_else(|| words::tr(lang, "system font"));
            format!("{} px, {family}", t.size)
        });
        let (file, line) = place(token);
        out.push(token_entry(token, detail, type_also, file, line));
    }
    for token in theme.shape_tokens() {
        let (file, line) = place(token);
        out.push(token_entry(token, String::new(), shape_also, file, line));
    }
}

fn token_entry(token: &str, detail: String, what: &str, file: String, line: i64) -> Entry {
    Entry {
        kind: Kind::Token,
        name: token.to_string(),
        detail,
        also: what.to_string(),
        file,
        line,
        action: String::new(),
    }
}

/// `0xRRGGBB` as `#RRGGBB`.
fn hex(color: i64) -> String {
    format!("#{:06X}", color & 0x00FF_FFFF)
}

/// The line of each token `byard.toml` declares under `[theme...]`, by the
/// name byld gives it (`text_1` is `text1`, `on_surface` is `onSurface`).
/// The first declaration of a name wins: a colour's light one.
fn declared_lines(text: &str) -> BTreeMap<String, i64> {
    let mut out = BTreeMap::new();
    let mut in_theme = false;
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if let Some(header) = line.strip_prefix('[') {
            in_theme = header.starts_with("theme");
            continue;
        }
        if !in_theme {
            continue;
        }
        let Some((key, _)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().trim_matches('"');
        if key.is_empty() || key.starts_with('#') {
            continue;
        }
        let number = i64::try_from(index + 1).unwrap_or(i64::MAX);
        out.entry(camel(key)).or_insert(number);
    }
    out
}

/// A `snake_case` key as byld names its token.
fn camel(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    let mut upper = false;
    for c in key.chars() {
        if c == '_' || c == '-' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_names_its_kind() {
        assert_eq!(Kind::of_tab("files"), Some(Kind::File));
        assert_eq!(Kind::of_tab("tokens"), Some(Kind::Token));
        assert_eq!(Kind::of_tab("all"), None);
        assert_eq!(Kind::of_tab("file"), None);
    }

    #[test]
    fn views_and_previews_are_found_at_their_lines() {
        let mut out = Vec::new();
        declarations(
            "src/parts.byd",
            "View Tile(name: Str) {\n    Text(name)\n}\n\npreview \"plain\" { Tile(name: \"a\") }\n",
            &mut out,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(
            (out[0].kind, out[0].name.as_str(), out[0].line),
            (Kind::View, "Tile", 1)
        );
        assert_eq!(out[0].detail, "parts.byd:1");
        assert_eq!(
            (out[1].kind, out[1].name.as_str(), out[1].line),
            (Kind::Preview, "plain", 5)
        );
        assert_eq!(out[1].also, "Tile/plain");
    }

    #[test]
    fn theme_keys_are_named_as_byld_names_them() {
        let lines = declared_lines(
            "[project]\nname = \"x\"\n\n[theme.color.dark]\ntext_1 = \"#DFE1E5\"\non_surface = \"#fff\"\n\n[theme.color.light]\ntext_1 = \"#000\"\n[bundle]\nname = \"y\"\n",
        );
        assert_eq!(lines.get("text1"), Some(&5));
        assert_eq!(lines.get("onSurface"), Some(&6));
        assert_eq!(lines.get("name"), None);
    }

    #[test]
    fn the_walk_leaves_out_hidden_and_build_folders() {
        let root = std::env::temp_dir().join(format!("iris-index-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["src", ".byard", "target/debug"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in ["byard.toml", "src/main.byd", ".byard/x", "target/debug/y"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        let prefs = Arc::new(Prefs::default());
        let left_out = Globs::new(&prefs.scan_exclusions);
        let (files, truncated) = walk(&root, &left_out);
        assert_eq!(
            files,
            vec!["byard.toml".to_string(), "src/main.byd".to_string()]
        );
        assert!(!truncated);
        let index = Index::read(&root, prefs, &Plugins::default(), Language::En);
        assert!(index.is_current(&root));
        std::fs::write(root.join("src/more.byd"), "").unwrap();
        assert!(!index.is_current(&root));
        let _ = std::fs::remove_dir_all(&root);
    }
}
