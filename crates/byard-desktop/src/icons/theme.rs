//! Index the directories in a theme once. A miss costs the same as a hit.
use crate::xdg;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Theme {
    names: HashMap<Box<str>, Vec<Choice>>,
    dirs: Vec<Directory>,
    files: usize,
    roots: Vec<PathBuf>,
    seen: HashSet<String>,
    index_dirs: Vec<PathBuf>,
}

struct Choice {
    dir: u16,
    svg: bool,
}

struct Directory {
    path: PathBuf,
    sizes: Sizes,
    theme: usize,
}

#[derive(Clone, Copy, Default)]
struct Sizes {
    min: u32,
    max: u32,
    scale: u32,
}

impl Sizes {
    fn read(fields: &HashMap<&str, &str>) -> Option<Self> {
        let number = |key: &str| fields.get(key)?.parse::<u32>().ok().filter(|n| *n <= 16384);
        let size = number("Size")?;
        let scale = number("Scale").unwrap_or(1).max(1);
        let threshold = number("Threshold").unwrap_or(2);
        let (min, max) = match fields.get("Type").copied() {
            Some("Scalable") => (
                number("MinSize").unwrap_or(size),
                number("MaxSize").unwrap_or(size),
            ),
            Some("Fixed") => (size, size),
            _ => (size.saturating_sub(threshold), size + threshold),
        };
        Some(Self {
            min: min * scale,
            max: max * scale,
            scale,
        })
    }
}

fn valid(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\', ':']) && !matches!(name, "." | "..")
}

pub fn selected() -> String {
    if let Ok(theme) = std::env::var("BYARD_ICON_THEME")
        && valid(&theme)
    {
        return theme;
    }
    if let Ok(dir) = crate::paths::expand("$XDG_CONFIG_HOME", Path::new("")) {
        for (path, key) in [
            ("kdeglobals", "Theme"),
            ("gtk-4.0/settings.ini", "gtk-icon-theme-name"),
            ("gtk-3.0/settings.ini", "gtk-icon-theme-name"),
        ] {
            let Some(bytes) = xdg::read(&dir.join(path), 1024 * 1024) else {
                continue;
            };
            let mut group = "";
            for line in String::from_utf8_lossy(&bytes).lines().map(str::trim) {
                if line.starts_with('[') {
                    group = line;
                }
                if matches!(group, "[Icons]" | "[Settings]")
                    && let Some((k, v)) = line.split_once('=')
                    && k.trim() == key
                {
                    let name = v.trim().trim_matches('"');
                    if valid(name) {
                        return name.into();
                    }
                }
            }
        }
    }
    "hicolor".into()
}

impl Theme {
    pub fn system() -> Self {
        let data = xdg::data();
        let mut roots: Vec<_> = data.iter().map(|p| p.join("icons")).collect();
        if let Some(home) = std::env::home_dir() {
            roots.insert(0, home.join(".icons"));
        }
        roots.extend(data.iter().map(|p| p.join("pixmaps")));
        Self::new(roots, &selected())
    }

    pub fn new(roots: Vec<PathBuf>, name: &str) -> Self {
        let mut theme = Self {
            roots,
            ..Self::default()
        };
        theme.add(name);
        theme.add("hicolor");
        for path in std::mem::take(&mut theme.roots) {
            theme.directory(
                path,
                Sizes {
                    min: 1,
                    max: 16384,
                    scale: 1,
                },
                usize::MAX,
            );
        }
        theme.seen.clear();
        theme
    }

    fn add(&mut self, name: &str) {
        if !valid(name) || self.seen.len() >= 64 || !self.seen.insert(name.into()) {
            return;
        }
        let order = self.seen.len();
        let Some(bytes) = self.roots.iter().find_map(|root| {
            let dir = root.join(name);
            let bytes = xdg::read(&dir.join("index.theme"), 2 * 1024 * 1024)?;
            self.index_dirs.push(dir);
            Some(bytes)
        }) else {
            return;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return;
        };
        let mut groups = HashMap::new();
        let mut group = "";
        for line in text.lines().map(str::trim) {
            if let Some(g) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                group = g;
            } else if let Some((k, v)) = line.split_once('=') {
                groups
                    .entry(group)
                    .or_insert_with(HashMap::new)
                    .insert(k.trim(), v.trim());
            }
        }
        let Some(head) = groups.get("Icon Theme") else {
            return;
        };
        for key in ["Directories", "ScaledDirectories"] {
            let Some(list) = head.get(key) else { continue };
            for dir in list.split(',').map(str::trim).take(4096) {
                if !dir.split('/').all(valid) {
                    continue;
                }
                let Some(sizes) = groups.get(dir).and_then(Sizes::read) else {
                    continue;
                };
                for i in 0..self.roots.len() {
                    let path = self.roots[i].join(name).join(dir);
                    self.directory(path, sizes, order);
                }
            }
        }
        if let Some(parents) = head.get("Inherits") {
            for parent in parents.split(',').map(str::trim) {
                self.add(parent);
            }
        }
    }

    fn directory(&mut self, path: PathBuf, sizes: Sizes, theme: usize) {
        let Ok(dir) = u16::try_from(self.dirs.len()) else {
            return;
        };
        let Ok(files) = path.read_dir() else { return };
        self.dirs.push(Directory { path, sizes, theme });
        for item in files.flatten() {
            if self.files >= 262_144 {
                break;
            }
            let filename = item.file_name();
            let Some((name, ext)) = filename.to_str().and_then(|s| s.rsplit_once('.')) else {
                continue;
            };
            if !matches!(ext, "png" | "svg") {
                continue;
            }
            let choice = Choice {
                dir,
                svg: ext == "svg",
            };
            if let Some(choices) = self.names.get_mut(name) {
                choices.push(choice);
            } else {
                self.names.insert(name.into(), vec![choice]);
            }
            self.files += 1;
        }
    }

    #[cfg(all(feature = "apps", target_os = "linux"))]
    pub fn directories(&self) -> impl Iterator<Item = &Path> {
        self.dirs
            .iter()
            .map(|dir| dir.path.as_path())
            .chain(self.index_dirs.iter().map(PathBuf::as_path))
    }

    pub fn lookup(&self, name: &str, side: u32, scale: u32) -> Option<PathBuf> {
        let choice = self.names.get(name)?.iter().min_by_key(|item| {
            let dir = &self.dirs[usize::from(item.dir)];
            let s = dir.sizes;
            (
                dir.theme,
                s.max < side,
                s.min.saturating_sub(side) + side.saturating_sub(s.max),
                s.scale.abs_diff(scale),
                item.svg,
            )
        })?;
        let ext = if choice.svg { "svg" } else { "png" };
        Some(
            self.dirs[usize::from(choice.dir)]
                .path
                .join(format!("{name}.{ext}")),
        )
    }
}
