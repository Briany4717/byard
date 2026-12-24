//! What Iris keeps between runs: each project's layout, and the settings
//! and recent projects of the user.
//!
//! Both are JSON files under the app's data directory, written to a
//! temporary name and renamed so a crash never leaves half of one. A file
//! that cannot be read, or a field in it that is missing or of the wrong
//! type, gives the default for what it held: a layout is a convenience, and
//! losing one must never keep a project from opening.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

/// How many recent projects are kept.
pub const MAX_RECENT: usize = 12;

/// How a project's window was arranged.
// One flag for each part that can be open or closed: they are independent,
// and byld reads them by name.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, byard::FromHostValue, byard::IntoHostValue)]
pub struct Layout {
    /// The width of the tree at the left, in logical pixels.
    #[host(rename = "leftWidth")]
    pub left_width: f64,
    /// The width of the panel at the right.
    #[host(rename = "rightWidth")]
    pub right_width: f64,
    /// Whether the tree is open.
    #[host(rename = "leftOpen")]
    pub left_open: bool,
    /// Whether the panel at the right is open.
    #[host(rename = "rightOpen")]
    pub right_open: bool,
    /// What that panel shows: `attributes` of what is chosen on the canvas,
    /// or `live`, the app that runs.
    pub side: String,
    /// Whether the problems are open, under the file.
    #[host(rename = "problemsOpen")]
    pub problems_open: bool,
    /// How tall the problems are.
    #[host(rename = "bottomHeight")]
    pub bottom_height: f64,
    /// What the tree lists: `project` (every file), `views`
    /// (the `.byd` files and their views) or `open` (the files in tabs).
    pub scope: String,
    /// The editor's mode: `code`, `split` or `design`.
    pub mode: String,
    /// In split mode, the share of the editor the code takes, `0.2..=0.8`.
    pub split: f64,
    /// The files open in tabs, by tree id, in tab order.
    pub tabs: Vec<String>,
    /// The tab in front, or the empty text.
    pub active: String,
    /// The tree rows that are expanded, by id.
    pub expanded: Vec<String>,
    /// Whether the app that runs is drawn in a device frame.
    #[host(rename = "deviceFrame")]
    pub device_frame: bool,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            left_width: 248.0,
            right_width: 288.0,
            left_open: true,
            right_open: true,
            side: "attributes".to_string(),
            problems_open: false,
            bottom_height: 190.0,
            scope: "project".to_string(),
            mode: "design".to_string(),
            split: 0.5,
            tabs: Vec::new(),
            active: String::new(),
            expanded: vec![String::new()],
            device_frame: false,
        }
    }
}

impl Layout {
    /// The layout as its file holds it.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "left_width": self.left_width,
            "right_width": self.right_width,
            "left_open": self.left_open,
            "right_open": self.right_open,
            "side": self.side,
            "problems_open": self.problems_open,
            "bottom_height": self.bottom_height,
            "scope": self.scope,
            "mode": self.mode,
            "split": self.split,
            "tabs": self.tabs,
            "active": self.active,
            "expanded": self.expanded,
            "device_frame": self.device_frame,
        })
    }

    /// The layout a file holds, each field the default where the file has
    /// none that fits. Sizes are kept within what a window can show, and a
    /// mode this version does not know is the canvas.
    #[must_use]
    pub fn from_json(value: &Value) -> Self {
        let d = Self::default();
        let Some(o) = value.as_object() else {
            return d;
        };
        let mode = text(o, "mode").filter(|m| ["code", "split", "design"].contains(&m.as_str()));
        let side = text(o, "side").filter(|m| ["attributes", "live"].contains(&m.as_str()));
        let scope = text(o, "scope").filter(|m| ["project", "views", "open"].contains(&m.as_str()));
        Self {
            left_width: number(o, "left_width", 120.0, 900.0).unwrap_or(d.left_width),
            right_width: number(o, "right_width", 200.0, 1400.0).unwrap_or(d.right_width),
            left_open: flag(o, "left_open").unwrap_or(d.left_open),
            right_open: flag(o, "right_open").unwrap_or(d.right_open),
            side: side.unwrap_or(d.side),
            problems_open: flag(o, "problems_open").unwrap_or(d.problems_open),
            bottom_height: number(o, "bottom_height", 80.0, 1200.0).unwrap_or(d.bottom_height),
            scope: scope.unwrap_or(d.scope),
            mode: mode.unwrap_or(d.mode),
            split: number(o, "split", 0.2, 0.8).unwrap_or(d.split),
            tabs: texts(o, "tabs").unwrap_or(d.tabs),
            active: text(o, "active").unwrap_or(d.active),
            expanded: texts(o, "expanded").unwrap_or(d.expanded),
            device_frame: flag(o, "device_frame").unwrap_or(d.device_frame),
        }
    }
}

/// A project opened before.
#[derive(Debug, Clone, PartialEq, Eq, byard::IntoHostValue)]
pub struct Recent {
    /// Its name.
    pub name: String,
    /// Its folder.
    pub path: String,
    /// Its folder as the welcome screen shows it, with `~` for home.
    pub shown: String,
}

/// The user's settings.
#[derive(Debug, Clone, PartialEq, Eq, byard::FromHostValue, byard::IntoHostValue)]
pub struct Settings {
    /// `dark`, `light` or `system`, for the one the system asks for.
    pub scheme: String,
    /// The theme worn in the light scheme, by name.
    #[host(rename = "themeLight")]
    pub theme_light: String,
    /// The one worn in the dark scheme.
    #[host(rename = "themeDark")]
    pub theme_dark: String,
    /// `default` or `compact`: how much room the bar, the heads of the panels
    /// and the rows take.
    pub density: String,
    /// How large the code is, in pixels: 13, 14, 15 or 17.
    #[host(rename = "codeSize")]
    pub code_size: i64,
    /// The command "Open in editor" runs, with `{file}`, `{line}` and
    /// `{column}` in it, or the empty text for the system's default.
    #[host(rename = "editorCommand")]
    pub editor_command: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scheme: "system".to_string(),
            theme_light: crate::themes::OWN.to_string(),
            theme_dark: crate::themes::OWN.to_string(),
            density: "default".to_string(),
            code_size: 14,
            editor_command: String::new(),
        }
    }
}

/// Where a project's layout and the user's settings live.
#[derive(Debug, Clone)]
pub struct Shelf {
    dir: PathBuf,
}

impl Shelf {
    /// The shelf in `dir`, the app's data directory.
    #[must_use]
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The file `root`'s layout is kept in: its folder's name, for a person
    /// looking in the directory, and a hash of its path, so two folders of
    /// one name do not share a layout.
    #[must_use]
    pub fn layout_file(&self, root: &Path) -> PathBuf {
        self.dir
            .join("projects")
            .join(format!("{}.json", project_stem(root)))
    }

    /// Where a traced run of the project at `root` writes its trace: a new
    /// file under `traces/`, named for the project and the time.
    #[must_use]
    pub fn trace_file(&self, root: &Path) -> PathBuf {
        let seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.dir
            .join("traces")
            .join(format!("{}-{seconds}.json", project_stem(root)))
    }

    /// The layout kept for `root`, or the default.
    #[must_use]
    pub fn layout(&self, root: &Path) -> Layout {
        read_json(&self.layout_file(root)).map_or_else(Layout::default, |v| Layout::from_json(&v))
    }

    /// Keeps `layout` for `root`.
    ///
    /// # Errors
    ///
    /// The I/O error, when the file cannot be written.
    pub fn save_layout(&self, root: &Path, layout: &Layout) -> std::io::Result<()> {
        write_json(&self.layout_file(root), &layout.to_json())
    }

    fn settings_file(&self) -> PathBuf {
        self.dir.join("settings.json")
    }

    /// The user's settings, or the defaults.
    #[must_use]
    pub fn settings(&self) -> Settings {
        let d = Settings::default();
        let Some(v) = read_json(&self.settings_file()) else {
            return d;
        };
        let Some(o) = v.as_object() else {
            return d;
        };
        let pick = |key: &str, allowed: &[&str], fallback: String| {
            text(o, key)
                .filter(|s| allowed.contains(&s.as_str()))
                .unwrap_or(fallback)
        };
        Settings {
            scheme: pick("scheme", &["dark", "light", "system"], d.scheme),
            theme_light: text(o, "theme_light").unwrap_or(d.theme_light),
            theme_dark: text(o, "theme_dark").unwrap_or(d.theme_dark),
            density: pick("density", &["default", "compact"], d.density),
            code_size: o
                .get("code_size")
                .and_then(Value::as_i64)
                .filter(|size| [13, 14, 15, 17].contains(size))
                .unwrap_or(d.code_size),
            editor_command: text(o, "editor_command").unwrap_or(d.editor_command),
        }
    }

    /// Keeps `settings`, with the recent projects as they are.
    ///
    /// # Errors
    ///
    /// The I/O error, when the file cannot be written.
    pub fn save_settings(&self, settings: &Settings) -> std::io::Result<()> {
        let recent = self.recent_paths();
        self.write_settings(settings, &recent)
    }

    fn write_settings(
        &self,
        settings: &Settings,
        recent: &[(String, String)],
    ) -> std::io::Result<()> {
        let recent: Vec<Value> = recent
            .iter()
            .map(|(name, path)| json!({ "name": name, "path": path }))
            .collect();
        write_json(
            &self.settings_file(),
            &json!({
                "scheme": settings.scheme,
                "theme_light": settings.theme_light,
                "theme_dark": settings.theme_dark,
                "density": settings.density,
                "code_size": settings.code_size,
                "editor_command": settings.editor_command,
                "recent": recent,
            }),
        )
    }

    /// The recent projects, newest first, as `(name, path)`.
    fn recent_paths(&self) -> Vec<(String, String)> {
        let Some(Value::Object(mut settings)) = read_json(&self.settings_file()) else {
            return Vec::new();
        };
        let Some(Value::Array(recent)) = settings.remove("recent") else {
            return Vec::new();
        };
        recent
            .into_iter()
            .filter_map(|r| {
                let Value::Object(mut r) = r else {
                    return None;
                };
                match (r.remove("name"), r.remove("path")) {
                    (Some(Value::String(name)), Some(Value::String(path))) => Some((name, path)),
                    _ => None,
                }
            })
            .take(MAX_RECENT)
            .collect()
    }

    /// The recent projects, newest first, leaving out folders that are gone.
    #[must_use]
    pub fn recent(&self) -> Vec<Recent> {
        self.recent_paths()
            .into_iter()
            .filter(|(_, path)| Path::new(path).is_dir())
            .map(|(name, path)| Recent {
                shown: crate::tree::home_relative(Path::new(&path)),
                name,
                path,
            })
            .collect()
    }

    /// Puts the project `name` at `root` first among the recent projects.
    ///
    /// # Errors
    ///
    /// The I/O error, when the file cannot be written.
    pub fn remember(&self, name: &str, root: &Path) -> std::io::Result<()> {
        let path = root.to_string_lossy().into_owned();
        let mut recent = self.recent_paths();
        recent.retain(|(_, p)| *p != path);
        recent.insert(0, (name.to_string(), path));
        recent.truncate(MAX_RECENT);
        self.write_settings(&self.settings(), &recent)
    }

    /// Takes the project at `path` off the recent projects.
    ///
    /// # Errors
    ///
    /// The I/O error, when the file cannot be written.
    pub fn forget(&self, path: &str) -> std::io::Result<()> {
        let mut recent = self.recent_paths();
        recent.retain(|(_, p)| p != path);
        self.write_settings(&self.settings(), &recent)
    }
}

/// A number field within `lo..=hi`.
fn number(o: &Map<String, Value>, key: &str, lo: f64, hi: f64) -> Option<f64> {
    o.get(key)
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .map(|n| n.clamp(lo, hi))
}

fn flag(o: &Map<String, Value>, key: &str) -> Option<bool> {
    o.get(key).and_then(Value::as_bool)
}

fn text(o: &Map<String, Value>, key: &str) -> Option<String> {
    o.get(key).and_then(Value::as_str).map(str::to_string)
}

/// A list of texts; one that holds anything else is not one.
fn texts(o: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    o.get(key)?
        .as_array()?
        .iter()
        .map(|v| v.as_str().map(str::to_string))
        .collect()
}

/// The JSON in `path`, or `None` when there is no file or it is not JSON.
fn read_json(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Writes `value` to `path` whole: to a temporary name beside it, then
/// renamed over it.
fn write_json(path: &Path, value: &Value) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let text = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// A project's folder name, made safe for a file name, and a hash of its
/// whole path, so two folders of one name are told apart.
fn project_stem(root: &Path) -> String {
    let name: String = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("project")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{name}-{:016x}", fnv1a(root.to_string_lossy().as_bytes()))
}

/// The 64-bit FNV-1a hash of `bytes`: stable across runs and versions, which
/// the standard library's hasher does not promise.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests;
