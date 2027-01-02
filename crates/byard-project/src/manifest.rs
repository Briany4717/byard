//! `byard.toml` discovery and parsing (RFC-0006 §2, decision C1/C2;
//! RFC-0008 Pillar C, the `[dependencies]` table).
//!
//! Dependency entries are parsed **strictly**: a malformed entry is an error,
//! never a warning-and-drop (RFC-0008 explicitly reverses the C2
//! warn-on-unknown policy for this table, silently ignoring a dependency is
//! a reproducibility hazard).

use byard_compiler::edition::Edition;
use byard_compiler::interp::theme::{DeclaredFont, FontWeight, Theme, TypoToken, parse_hex};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::desktop::DesktopConfig;
use crate::error::ProjectError;

/// How a dependency is acquired (RFC-0008 D-H: git + path first; a hosted
/// registry is deferred and layers onto the same lockfile later).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DepSource {
    /// A local package directory, relative to the declaring manifest.
    Path(PathBuf),
    /// A git repository pinned to an exact ref (`rev` or `tag`, D-H requires
    /// a pin; floating branches are not reproducible).
    Git {
        /// Clone URL.
        url: String,
        /// The pinned ref.
        reference: GitRef,
    },
    /// A published package in a registry (RFC-0008 D-H, D-K): the registry's
    /// `index.toml` names every published version, its archive, its checksum
    /// and its dependencies. `byard get` picks the version, the lock pins it.
    Registry {
        /// Where the registry is: a directory, or the same layout over HTTP.
        registry: RegistryLocation,
        /// The version requirement, Cargo's semantics: `"0.3"` and `"^0.3"`
        /// accept any `0.3.x`, `"~1.2"` any `1.2.x`, `"=1.2.3"` only that
        /// one, and comparators combine (`">=1.2, <1.5"`). Checked when the
        /// manifest is read.
        version: String,
    },
}

/// Where a registry lives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistryLocation {
    /// A registry directory, relative to the declaring manifest.
    Dir(PathBuf),
    /// A registry served over HTTP(S): `index.toml` and the archives it names
    /// are read from under this URL, which has no trailing slash.
    Http(String),
}

impl RegistryLocation {
    /// The location as written in a manifest.
    #[must_use]
    pub fn parse(written: &str) -> Self {
        if written.starts_with("https://") || written.starts_with("http://") {
            Self::Http(written.trim_end_matches('/').to_string())
        } else {
            Self::Dir(PathBuf::from(written))
        }
    }

    /// The location as it is written back (lock source strings, messages).
    #[must_use]
    pub fn as_written(&self) -> String {
        match self {
            Self::Dir(p) => p.display().to_string(),
            Self::Http(url) => url.clone(),
        }
    }
}

/// The pin of a git dependency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitRef {
    /// An exact commit hash.
    Rev(String),
    /// A tag name.
    Tag(String),
}

impl GitRef {
    /// The ref as written (for display and lockfile source strings).
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Rev(s) | Self::Tag(s) => s,
        }
    }
}

/// One `[dependencies]` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dependency {
    /// The package name (the `use` name in `byld` source).
    pub name: String,
    /// Where it comes from.
    pub source: DepSource,
    /// The desktop services its views may inject, out of those whoever wrote
    /// the entry has (RFC-0083 §3). None by default.
    pub services: Vec<String>,
}

/// The `[dev]` table (RFC-0030 §V2), dev-runner surface only.
///
/// Every field has a default and an absent `[dev]` table is not an error, so a
/// manifest written before this existed keeps working unchanged. Nothing here
/// reaches a shipped application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevConfig {
    /// `frame_budget = "8ms"`, what the profile block's bars and the
    /// statusline's sparkline are drawn against.
    ///
    /// `None` means "the display's refresh interval", which is the default and
    /// the right one: the budget answers *"will this app drop frames on this
    /// machine"*, and on a 120 Hz panel that threshold is 8.3 ms. Bars drawn
    /// against a fixed 16.7 ms there would report a comfortable frame for one
    /// that visibly stutters, lying on exactly the hardware where the frame
    /// budget matters most (§Q3).
    ///
    /// Cross-machine comparability is a different job, served by `--trace` and
    /// by pinning this value in CI. Both are explicit, which is the point.
    pub frame_budget_ns: Option<u64>,
    /// `hud = true`, start with the in-window HUD visible.
    pub hud: bool,
    /// `statusline = false`, suppress the anchored line even on a TTY, for a
    /// terminal that renders it badly.
    pub statusline: bool,
}

impl Default for DevConfig {
    fn default() -> Self {
        Self {
            frame_budget_ns: None,
            hud: false,
            statusline: true,
        }
    }
}

/// Parsed project manifest (or a synthetic one for bare-file usage).
pub struct Manifest {
    /// The directory holding `byard.toml` (or the bare entry's directory).
    pub project_root: PathBuf,
    /// Absolute path to the `.byd` entry file.
    pub entry: PathBuf,
    /// `[project] name`, or the directory's name when there is none.
    pub name: String,
    /// Declared dependencies (RFC-0008 Pillar C). Empty for bare-file usage.
    pub dependencies: Vec<Dependency>,
    /// True when this is a lone `.byd` entry (`byard check foo.byd`), not a
    /// project: only the entry file is compiled, sibling `.byd`s are ignored.
    /// A real project (a `byard.toml`) treats every sibling as one namespace.
    pub single_file: bool,
    /// True for a library package: a `[package]` table and no `[project]`,
    /// and no entry file. Its views are meant to be used through `use` by an
    /// app, so it can be checked but not run, and its sources are the files a
    /// consumer gets (`src/`, or the package root without one). `entry` is
    /// then the package directory.
    pub library: bool,
    /// `[assets.vectors] include`, the RFC-0009 §4 escape hatch: handles the
    /// AOT packer must bake even though no `VectorIcon("literal")` names them
    /// (e.g. a `VectorIcon(someVar)` resolved at runtime). Empty by default.
    pub vector_includes: Vec<String>,
    /// The resolved design-token theme (RFC-0022): the built-in `byard-base`
    /// with any `[theme]` / `[assets.fonts]` declarations from `byard.toml`
    /// layered on top. Bare-file usage gets `byard-base` unchanged.
    pub theme: Theme,
    /// The `[dev]` table (RFC-0030 §V2).
    pub dev: DevConfig,
    /// The `[http]` table (RFC-0029): where a request that names only a
    /// path goes.
    pub http: HttpConfig,
    /// The `[system]` table (RFC-0073 §5): the URL schemes the `System`
    /// capability may hand to the platform besides `http` and `https`.
    pub system: SystemConfig,
    /// The `[desktop]` table (RFC-0083 §3): the services the project uses and
    /// what each may reach. `None` for a project without one.
    pub desktop: Option<Arc<DesktopConfig>>,
    /// The files outside the source tree the project is built from: the
    /// manifest itself and a `[theme] seed = { image = "…" }` picture. What a
    /// dev runner watches besides the sources, so editing either applies
    /// live. Empty for bare-file usage.
    pub watch_files: Vec<PathBuf>,
    /// The words the project's own sources are read with, when they are not to
    /// be the ones it is written in. The file says nothing of it: who reads the
    /// project does.
    pub words: Option<Arc<byard_compiler::words::Catalog>>,
    /// The `[native_views]` table (RFC-0039): the elements the app's Rust
    /// half draws, declared so that tools which cannot link that Rust
    /// (`byard check`, `byard dev`, the editor) still know them.
    pub native_views: Vec<ViewDeclaration>,
    /// The `[platform_views]` table (RFC-0069 §2): the OS views the app hosts,
    /// declared for the same reason `[native_views]` is, with the same keys.
    pub platform_views: Vec<ViewDeclaration>,
    /// `[project] icon`: the picture the app's window and taskbar show, an
    /// absolute path. `None` when the project names none, and the app has
    /// Byard's ([`crate::icon`]).
    pub icon: Option<PathBuf>,
    /// The `[bundle]` table: what `byard bundle` writes into the package an
    /// app ships as.
    pub bundle: BundleConfig,
    /// `edition` in `[project]` or `[package]`. A manifest that names none is
    /// the baseline edition, the language as it was before editions, and
    /// stays that until `byard fix` moves it.
    pub edition: Edition,
    /// The kinds of warning `[lints]` switches off (`name = "allow"`), as the
    /// diagnostics name them (`UnusedVariable`). Empty when every lint is on.
    pub allowed_lints: Vec<String>,
    /// The `[controllers]` table: external processes that serve controller
    /// interfaces. Empty in single-file mode and when `[controllers]` is
    /// absent.
    pub controllers: Vec<ProcessControllerConfig>,
}

/// When a process controller declared under `[controllers.<Name>]` starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControllerStart {
    /// Start as soon as the app starts (the default).
    #[default]
    First,
    /// Start on the first call to the controller.
    Lazy,
}

/// One `[controllers.<Name>]` entry: an external process that serves a
/// controller interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessControllerConfig {
    /// The controller's name, as views address it (`Stock`).
    pub name: String,
    /// Command and arguments used to launch the controller process.
    pub run: Vec<String>,
    /// Whether the process starts with the app or on first call.
    pub start: ControllerStart,
    /// Directories or files to watch for live restarts in `byard dev`.
    pub watch: Vec<PathBuf>,
    /// 1-based line number of `[controllers.<Name>]` in `byard.toml`.
    pub line: usize,
}

/// The `[bundle]` table: how the app is named to the operating system once
/// it is packaged. Every field is optional, and `byard bundle` says what it
/// chose for each one left out.
///
/// ```toml
/// [bundle]
/// name = "Aura Weather"
/// id = "dev.byard.aura-weather"
/// version = "1.2.0"
/// categories = ["Utility", "Weather"]
/// summary = "Weather with a map"
/// license = "MIT OR Apache-2.0"
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BundleConfig {
    /// `name`: what the system shows for the app, its Finder and Dock name.
    pub name: Option<String>,
    /// `id`: the reverse-DNS identifier the system knows the app by, which
    /// its settings and permissions are kept under.
    pub id: Option<String>,
    /// `version`: the version the package reports.
    pub version: Option<String>,
    /// `categories`: where a Linux launcher files the app, names from the
    /// freedesktop.org menu specification (`"Utility"`, `"Game"`). Empty when the
    /// manifest sets none.
    pub categories: Vec<String>,
    /// `summary`: one line saying what the app is, a Linux launcher's comment
    /// and the store listing's summary.
    pub summary: Option<String>,
    /// `license`: the app's licence as an SPDX expression
    /// (`"MIT OR Apache-2.0"`). Not checked beyond being written.
    pub license: Option<String>,
    /// `homepage`: the app's web page, an `http` or `https` URL. `AppStream`
    /// warns about a component without one, and Flathub refuses it.
    pub homepage: Option<String>,
    /// `[bundle.url_schemes]`: the URL schemes the app handles, and whether it
    /// also claims `http` and `https` (RFC-0073 §6).
    pub url_schemes: UrlSchemes,
    /// `[bundle.file_types.<name>]`: the file types the app opens, in the order
    /// they were written.
    pub file_types: Vec<FileType>,
    /// `single_instance`: whether a second launch forwards its arguments to the
    /// running instance on Windows and Linux (RFC-0073 §6). Defaults to `true`
    /// when the bundle declares URL schemes or file types, `false` otherwise.
    pub single_instance: Option<bool>,
}

/// `[bundle.url_schemes]`: what a link can name the app by.
///
/// ```toml
/// [bundle.url_schemes]
/// schemes = ["myapp"]
/// default_browser = false
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UrlSchemes {
    /// The schemes the app owns, besides `http` and `https`.
    pub schemes: Vec<String>,
    /// Whether the app also claims `http` and `https`, which makes it
    /// eligible to be chosen as the default browser.
    pub default_browser: bool,
}

/// One `[bundle.file_types.<name>]`: a kind of file the app opens.
///
/// ```toml
/// [bundle.file_types.html]
/// extensions = ["html", "htm"]
/// mime = "text/html"
/// role = "viewer"
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileType {
    /// The table's key, the name the system shows for the type.
    pub name: String,
    /// The file extensions, without their dot.
    pub extensions: Vec<String>,
    /// The MIME type, when the manifest names one.
    pub mime: Option<String>,
    /// Whether the app views or edits the type.
    pub role: FileTypeRole,
}

/// What an app does with a file type it opens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileTypeRole {
    /// It shows the file: the default.
    #[default]
    Viewer,
    /// It changes the file.
    Editor,
}

impl FileTypeRole {
    /// The role as the macOS document type names it (`Viewer`, `Editor`).
    #[must_use]
    pub fn macos(self) -> &'static str {
        match self {
            Self::Viewer => "Viewer",
            Self::Editor => "Editor",
        }
    }
}

/// The `[system]` table: what the `System` capability may open.
///
/// ```toml
/// [system]
/// open_schemes = ["mailto", "myapp"]
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemConfig {
    /// Schemes `system.openUrl` may hand to the platform besides `http` and
    /// `https`, which are always allowed.
    pub open_schemes: Vec<String>,
}

pub use byard_compiler::resolve::{NativeViewDecl, ViewDeclaration};

/// The `[http]` table: the origins an app's requests resolve against, so its
/// views name paths and the hosts live in one place. A test points the same
/// views at a loopback server by swapping these.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HttpConfig {
    /// `base_url`: what `http.get("/path")` resolves against. `None` means a
    /// request with no host names its whole URL.
    pub base_url: Option<String>,
    /// `[http.hosts]`: named origins, `http.get("air:/path")` resolving
    /// against the one named `air`. In declaration order.
    pub hosts: Vec<(String, String)>,
}

impl BundleConfig {
    /// Whether the app declares a URL scheme or a file type, so the system may
    /// start it with one and a bundle writes the metadata for it.
    #[must_use]
    pub fn handles_anything(&self) -> bool {
        !self.url_schemes.schemes.is_empty()
            || self.url_schemes.default_browser
            || !self.file_types.is_empty()
    }

    /// Whether a second launch forwards its arguments to the running instance
    /// instead of opening a second window (RFC-0073 §6).
    ///
    /// True by default when [`handles_anything`](Self::handles_anything) is
    /// true, and overridable with `[bundle] single_instance`.
    #[must_use]
    pub fn is_single_instance(&self) -> bool {
        self.single_instance
            .unwrap_or_else(|| self.handles_anything())
    }
}

impl Manifest {
    /// All view contracts visible to this project, in declaration order.
    #[must_use]
    pub fn declared_views(&self) -> Vec<ViewDeclaration> {
        self.native_views
            .iter()
            .chain(&self.platform_views)
            .map(std::sync::Arc::clone)
            .collect()
    }

    /// Where the project's own `.byd` files are named from, relative to
    /// [`project_root`](Self::project_root) and with `/` between parts:
    /// `src` for the usual layout, empty when the entry sits at the root.
    ///
    /// The resolver names a project file from the entry's directory
    /// (`main.byd`); this prefix turns that name into one a tool finds from
    /// the project root (`src/main.byd`, RFC-0077 §2).
    #[must_use]
    pub fn source_dir(&self) -> String {
        let Some(dir) = self.entry.parent() else {
            return String::new();
        };
        let Ok(relative) = dir.strip_prefix(&self.project_root) else {
            return String::new();
        };
        relative
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    }

    /// The entry relative to [`project_root`](Self::project_root), with `/`
    /// between parts: `src/main.byd`, as a tool that opens the project names
    /// it (RFC-0077 §1). The whole path when the entry is outside the root.
    #[must_use]
    pub fn entry_from_root(&self) -> String {
        let entry = self
            .entry
            .strip_prefix(&self.project_root)
            .unwrap_or(&self.entry);
        entry
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Whether `[lints]` switches this diagnostic off: a warning of a kind it
    /// sets to `"allow"`. An error is never one, whatever the table says.
    #[must_use]
    pub fn allows(&self, diagnostic: &byard_compiler::CompileError) -> bool {
        diagnostic.is_warning() && self.allowed_lints.iter().any(|k| k == diagnostic.kind())
    }

    /// An error for the commands that run an app, when this is a library
    /// package: it has views but nothing to open.
    pub fn require_app(&self, command: &str) -> Result<(), ProjectError> {
        if self.library {
            return Err(ProjectError::manifest(
                &self.project_root.join("byard.toml"),
                format!(
                    "`{}` is a library package: it has no entry to {command}\n\
                     hint: run it through an app that depends on it; `byard check` works here",
                    self.name
                ),
            ));
        }
        Ok(())
    }

    /// Discover the manifest by walking up from `CWD`, or fall back to
    /// `main.byd` in the current directory (C1).  If `override_path` is given,
    /// it is used as the entry file directly (no manifest required).
    pub fn discover(override_path: Option<&Path>) -> Result<Self, ProjectError> {
        if let Some(p) = override_path {
            let p = p.canonicalize().map_err(|e| ProjectError::io(p, e))?;
            // Pointing at a project (a directory, or its `byard.toml`) reads the
            // manifest, including `[dependencies]`, rather than treating the
            // path as a lone entry file. Only a `.byd` path is a bare entry.
            if p.is_dir() {
                let manifest = p.join("byard.toml");
                if manifest.exists() {
                    return Self::from_toml(&manifest);
                }
                let main = p.join("main.byd");
                if main.exists() {
                    return Ok(Self::bare_entry(main));
                }
                return Err(ProjectError::NoManifest { searched_from: p });
            }
            if p.file_name().is_some_and(|n| n == "byard.toml") {
                return Self::from_toml(&p);
            }
            return Ok(Self::bare_entry(p));
        }

        let cwd = std::env::current_dir().map_err(|e| ProjectError::io(".", e))?;

        // Walk upward looking for byard.toml (C1).
        let mut dir = cwd.as_path();
        loop {
            let candidate = dir.join("byard.toml");
            if candidate.exists() {
                return Self::from_toml(&candidate);
            }
            match dir.parent() {
                Some(p) => dir = p,
                None => break,
            }
        }

        // CWD fallback: use main.byd if it exists.
        let fallback = cwd.join("main.byd");
        if fallback.exists() {
            let name = cwd
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("byard-project")
                .to_string();
            return Ok(Self {
                project_root: cwd.clone(),
                entry: fallback,
                name,
                dependencies: Vec::new(),
                single_file: false,
                library: false,
                vector_includes: Vec::new(),
                theme: Theme::byard_base(),
                dev: DevConfig::default(),
                http: HttpConfig::default(),
                system: SystemConfig::default(),
                desktop: None,
                watch_files: Vec::new(),
                words: None,
                native_views: Vec::new(),
                platform_views: Vec::new(),
                icon: None,
                bundle: BundleConfig::default(),
                edition: Edition::BASELINE,
                allowed_lints: Vec::new(),
                controllers: Vec::new(),
            });
        }

        Err(ProjectError::NoManifest { searched_from: cwd })
    }

    /// A manifest for a lone `.byd` entry file with no `[dependencies]`, the
    /// bare single-file path (`byard check foo.byd`). `entry` is assumed to
    /// already be canonicalized.
    fn bare_entry(entry: PathBuf) -> Self {
        let project_root = entry.parent().unwrap_or(Path::new(".")).to_path_buf();
        let name = project_root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("byard-project")
            .to_string();
        Self {
            project_root,
            entry,
            name,
            dependencies: Vec::new(),
            single_file: true,
            library: false,
            vector_includes: Vec::new(),
            theme: Theme::byard_base(),
            dev: DevConfig::default(),
            http: HttpConfig::default(),
            system: SystemConfig::default(),
            desktop: None,
            watch_files: Vec::new(),
            words: None,
            native_views: Vec::new(),
            platform_views: Vec::new(),
            icon: None,
            bundle: BundleConfig::default(),
            edition: Edition::BASELINE,
            allowed_lints: Vec::new(),
            controllers: Vec::new(),
        }
    }

    fn from_toml(path: &Path) -> Result<Self, ProjectError> {
        let src = std::fs::read_to_string(path).map_err(|e| ProjectError::io(path, e))?;
        let table: toml::Table = src
            .parse()
            .map_err(|e: toml::de::Error| ProjectError::toml(path, &src, &e))?;
        // The sections below say what is wrong with their own table; the
        // manifest they were read from is added here.
        let in_manifest = |message: String| ProjectError::manifest(path, message);

        let project_root = path.parent().unwrap_or(Path::new(".")).to_path_buf();

        let project = table.get("project");

        reject_unknown_manifest_keys(&table).map_err(in_manifest)?;

        // `[assets.vectors] include = ["a.svg", ...]`, the AOT escape hatch.
        let vector_includes = table
            .get("assets")
            .and_then(|a| a.get("vectors"))
            .and_then(|v| v.get("include"))
            .and_then(toml::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let name = project
            .or_else(|| table.get("package"))
            .and_then(|p| p.get("name"))
            .and_then(|v| v.as_str())
            .map_or_else(
                || {
                    project_root
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("byard-project")
                        .to_string()
                },
                str::to_string,
            );

        let entry_rel = project
            .and_then(|p| p.get("entry"))
            .and_then(|v| v.as_str())
            .unwrap_or("main.byd");

        // A manifest with `[package]` and no `[project]` is a library: no
        // entry to run, its views checked as the files a consumer gets.
        let library = project.is_none() && table.contains_key("package");
        let entry = if library {
            project_root.clone()
        } else {
            project_root.join(entry_rel)
        };
        if !library && !entry.exists() {
            return Err(in_manifest(format!(
                "entry file `{}` not found (set in byard.toml [project].entry)",
                entry.display()
            )));
        }

        let dependencies = match table.get("dependencies") {
            Some(deps) => parse_dependencies(deps, path)?,
            None => Vec::new(),
        };

        // RFC-0022: `[theme]` tokens + `[assets.fonts]` layer onto `byard-base`.
        let theme = parse_theme(&table, &project_root, &dependencies).map_err(in_manifest)?;
        let mut watch_files = vec![path.to_path_buf()];
        if let Some(image) = table
            .get("theme")
            .and_then(|t| t.get("seed"))
            .and_then(|s| s.get("image"))
            .and_then(toml::Value::as_str)
        {
            watch_files.push(project_root.join(image));
        }
        // RFC-0030 §V2: the dev runner's own surface.
        let dev = parse_dev(&table).map_err(in_manifest)?;
        let http = parse_http(&table).map_err(in_manifest)?;
        let system = parse_system(&table).map_err(in_manifest)?;
        let desktop = crate::desktop::parse(&table)
            .map_err(in_manifest)?
            .map(Arc::new);
        let native_views = parse_native_views(&table).map_err(in_manifest)?;
        let platform_views = parse_platform_views(&table).map_err(in_manifest)?;
        let icon = parse_icon(project, &project_root).map_err(in_manifest)?;
        let bundle = parse_bundle(&table).map_err(in_manifest)?;
        let edition = parse_edition(&table).map_err(in_manifest)?;
        let allowed_lints = parse_lints(&table).map_err(in_manifest)?;
        let controllers = parse_controllers(table, &src, path, &project_root)?;

        Ok(Self {
            project_root,
            entry,
            name,
            dependencies,
            single_file: false,
            library,
            vector_includes,
            theme,
            dev,
            http,
            system,
            desktop,
            watch_files,
            words: None,
            native_views,
            platform_views,
            icon,
            bundle,
            edition,
            allowed_lints,
            controllers,
        })
    }
}

/// `[lints]`: each lint by its name, set to `"warn"` (as it is without the
/// table) or `"allow"` (off). Returns the diagnostics that are off.
fn parse_lints(table: &toml::Table) -> Result<Vec<String>, String> {
    let mut allowed = Vec::new();
    let Some(lints) = table.get("lints") else {
        return Ok(allowed);
    };
    let Some(lints) = lints.as_table() else {
        return Err("byard.toml: [lints] is a table of lint names".to_string());
    };
    let names: Vec<&str> = byard_compiler::names::LINTS.iter().map(|l| l.0).collect();
    reject_unknown_keys(lints, "[lints]", &names)?;
    for (name, value) in lints {
        match value.as_str() {
            Some("allow") => {
                if let Some((_, kind)) = byard_compiler::names::LINTS
                    .iter()
                    .find(|l| l.0 == name.as_str())
                {
                    allowed.push((*kind).to_string());
                }
            }
            Some("warn") => {}
            _ => {
                return Err(format!(
                    "byard.toml: [lints] `{name}` is `\"warn\"` or `\"allow\"`"
                ));
            }
        }
    }
    Ok(allowed)
}

#[cfg(feature = "process-controllers")]
mod controllers_parser {
    use super::{ControllerStart, Path, PathBuf, ProcessControllerConfig, ProjectError};

    #[derive(Clone, Copy)]
    enum TomlSection<'a> {
        Root,
        Controllers,
        Controller(&'a str),
        Other,
    }

    fn split_toml_key_segment(s: &str) -> Option<(&str, &str)> {
        let s = s.trim_start();
        let bytes = s.as_bytes();
        let &first = bytes.first()?;
        if first == b'"' || first == b'\'' {
            let mut i = 1;
            while i < bytes.len() {
                if first == b'"' && bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == first {
                    return Some((&s[1..i], &s[i + 1..]));
                }
                i += 1;
            }
            return None;
        }
        let end = s
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(s.len());
        if end == 0 {
            return None;
        }
        Some((&s[..end], &s[end..]))
    }

    fn parse_toml_key_path(mut s: &str) -> ([&str; 4], usize, &str) {
        let mut parts = [""; 4];
        let mut len = 0;
        while len < parts.len() {
            let Some((seg, rest)) = split_toml_key_segment(s) else {
                break;
            };
            parts[len] = seg;
            len += 1;
            let trimmed = rest.trim_start();
            if let Some(after_dot) = trimmed.strip_prefix('.') {
                s = after_dot;
            } else {
                return (parts, len, trimmed);
            }
        }
        (parts, len, s.trim_start())
    }

    fn skip_quoted_string(bytes: &[u8], start: usize, quote: u8) -> usize {
        let mut i = start + 1;
        while i < bytes.len() {
            if quote == b'"' && bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == quote {
                return i + 1;
            }
            i += 1;
        }
        bytes.len()
    }

    fn advance_multiline_in_line(
        bytes: &[u8],
        mut i: usize,
        in_multiline: &mut Option<u8>,
    ) -> usize {
        let Some(quote) = *in_multiline else {
            return i;
        };
        let delim = [quote, quote, quote];
        while i < bytes.len() {
            if quote == b'"' && bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i..].starts_with(&delim) {
                while bytes.get(i + 3) == Some(&quote) {
                    i += 1;
                }
                *in_multiline = None;
                return i + 3;
            }
            i += 1;
        }
        bytes.len()
    }

    fn advance_toml_state(line: &str, in_multiline: &mut Option<u8>, bracket_depth: &mut usize) {
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if in_multiline.is_some() {
                i = advance_multiline_in_line(bytes, i, in_multiline);
                continue;
            }
            if bytes[i] == b'#' {
                return;
            }
            if bytes[i..].starts_with(b"\"\"\"") {
                *in_multiline = Some(b'"');
                i += 3;
            } else if bytes[i..].starts_with(b"'''") {
                *in_multiline = Some(b'\'');
                i += 3;
            } else if bytes[i] == b'"' || bytes[i] == b'\'' {
                i = skip_quoted_string(bytes, i, bytes[i]);
            } else if bytes[i] == b'[' || bytes[i] == b'{' {
                *bracket_depth += 1;
                i += 1;
            } else if bytes[i] == b']' || bytes[i] == b'}' {
                *bracket_depth = bracket_depth.saturating_sub(1);
                i += 1;
            } else {
                i += 1;
            }
        }
    }

    fn find_array_element_line<'a>(
        first_rest: &'a str,
        first_line: usize,
        rest_lines: &mut impl Iterator<Item = (usize, &'a str)>,
        target_idx: usize,
    ) -> Option<usize> {
        let mut started = false;
        let mut nested_depth: usize = 0;
        let mut in_multiline: Option<u8> = None;
        let mut elem_idx: usize = 0;
        let mut in_elem = false;

        for (line_no, text) in std::iter::once((first_line, first_rest)).chain(rest_lines) {
            let bytes = text.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if in_multiline.is_some() {
                    i = advance_multiline_in_line(bytes, i, &mut in_multiline);
                    continue;
                }
                if bytes[i].is_ascii_whitespace() {
                    i += 1;
                    continue;
                }
                if bytes[i] == b'#' {
                    break;
                }
                if !started {
                    if bytes[i] == b'[' {
                        started = true;
                        i += 1;
                        continue;
                    }
                    return None;
                }
                if nested_depth == 0 {
                    if bytes[i] == b']' {
                        return None;
                    }
                    if bytes[i] == b',' {
                        in_elem = false;
                        elem_idx += 1;
                        i += 1;
                        continue;
                    }
                    if !in_elem {
                        if elem_idx == target_idx {
                            return Some(line_no);
                        }
                        in_elem = true;
                    }
                }
                if bytes[i..].starts_with(b"\"\"\"") {
                    in_multiline = Some(b'"');
                    i += 3;
                } else if bytes[i..].starts_with(b"'''") {
                    in_multiline = Some(b'\'');
                    i += 3;
                } else if bytes[i] == b'"' || bytes[i] == b'\'' {
                    i = skip_quoted_string(bytes, i, bytes[i]);
                } else if bytes[i] == b'[' || bytes[i] == b'{' {
                    nested_depth += 1;
                    i += 1;
                } else if bytes[i] == b']' || bytes[i] == b'}' {
                    nested_depth = nested_depth.saturating_sub(1);
                    i += 1;
                } else {
                    i += 1;
                }
            }
        }
        None
    }

    fn matches_controller_header(
        parts: &[&str; 4],
        len: usize,
        controller: Option<&str>,
        key: Option<&str>,
    ) -> bool {
        if len == 0 || parts[0] != "controllers" {
            return false;
        }
        match (controller, key) {
            (None, None) => len == 1,
            (Some(ctrl), None) => len == 2 && parts[1] == ctrl,
            (Some(ctrl), Some(k)) => len == 3 && parts[1] == ctrl && parts[2] == k,
            (None, Some(_)) => false,
        }
    }

    fn match_controller_key_line<'a>(
        section: TomlSection<'a>,
        trimmed: &'a str,
        line_no: usize,
        rest_lines: &mut impl Iterator<Item = (usize, &'a str)>,
        controller: Option<&str>,
        key: Option<&str>,
        array_index: Option<usize>,
    ) -> Option<usize> {
        if matches!(section, TomlSection::Other) {
            return None;
        }
        let (kparts, klen, rest) = parse_toml_key_path(trimmed);
        if klen == 0 {
            return None;
        }
        let val_rest = rest.strip_prefix('=')?;

        let mut full = [""; 4];
        let mut flen = 0;
        match section {
            TomlSection::Root => {}
            TomlSection::Controllers => {
                full[0] = "controllers";
                flen = 1;
            }
            TomlSection::Controller(c) => {
                full[0] = "controllers";
                full[1] = c;
                flen = 2;
            }
            TomlSection::Other => return None,
        }
        for &seg in &kparts[..klen] {
            if flen < full.len() {
                full[flen] = seg;
                flen += 1;
            }
        }
        if flen == 0 || full[0] != "controllers" {
            return None;
        }

        let matched = match (controller, key) {
            (None, None) => flen >= 1,
            (Some(ctrl), None) => flen >= 2 && full[1] == ctrl,
            (Some(ctrl), Some(k)) => flen >= 3 && full[1] == ctrl && full[2] == k,
            (None, Some(_)) => false,
        };
        if !matched {
            return None;
        }
        if let Some(target_idx) = array_index {
            return Some(
                find_array_element_line(val_rest, line_no, rest_lines, target_idx)
                    .unwrap_or(line_no),
            );
        }
        Some(line_no)
    }

    fn find_controller_line(
        src: &str,
        controller: Option<&str>,
        key: Option<&str>,
        array_index: Option<usize>,
    ) -> usize {
        let mut section = TomlSection::Root;
        let mut in_multiline: Option<u8> = None;
        let mut bracket_depth: usize = 0;
        let mut lines = src.lines().enumerate().map(|(i, l)| (i + 1, l));

        while let Some((line_no, line)) = lines.next() {
            if in_multiline.is_some() || bracket_depth > 0 {
                advance_toml_state(line, &mut in_multiline, &mut bracket_depth);
                continue;
            }
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some(after_bracket) = trimmed.strip_prefix('[') {
                if after_bracket.starts_with('[') {
                    section = TomlSection::Other;
                    continue;
                }
                let (parts, len, rest) = parse_toml_key_path(after_bracket);
                if rest.starts_with(']') {
                    section = match len {
                        1 if parts[0] == "controllers" => TomlSection::Controllers,
                        2 if parts[0] == "controllers" => TomlSection::Controller(parts[1]),
                        _ => TomlSection::Other,
                    };
                    if matches_controller_header(&parts, len, controller, key)
                        && array_index.is_none()
                    {
                        return line_no;
                    }
                }
                continue;
            }
            if let Some(found) = match_controller_key_line(
                section,
                trimmed,
                line_no,
                &mut lines,
                controller,
                key,
                array_index,
            ) {
                return found;
            }
            advance_toml_state(trimmed, &mut in_multiline, &mut bracket_depth);
        }
        1
    }

    fn is_pascal_ident(name: &str) -> bool {
        let mut chars = name.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        first.is_ascii_uppercase() && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    }

    fn has_path_separator(arg: &str) -> bool {
        arg.contains('/') || arg.contains('\\')
    }

    /// Normalizes a relative path and returns its parent directory under
    /// `project_root` if it does not escape `project_root` via `..`.
    fn resolve_inside_root(project_root: &Path, candidate: &str) -> Option<PathBuf> {
        let rel = Path::new(candidate);
        if !rel.is_relative() {
            return None;
        }
        let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
        for comp in rel.components() {
            match comp {
                std::path::Component::CurDir => {}
                std::path::Component::Normal(part) => parts.push(part),
                std::path::Component::ParentDir => {
                    parts.pop()?;
                }
                std::path::Component::RootDir | std::path::Component::Prefix(_) => return None,
            }
        }
        if parts.is_empty() {
            return None;
        }
        let mut parent = project_root.to_path_buf();
        for part in &parts[..parts.len() - 1] {
            parent.push(part);
        }
        Some(parent)
    }

    fn default_watch_dir(project_root: &Path, run: &[String]) -> Vec<PathBuf> {
        let Some(program) = run.first() else {
            return Vec::new();
        };
        let prog_is_rel = Path::new(program).is_relative();
        let prog_has_sep = has_path_separator(program);
        let prog_exists = prog_is_rel && project_root.join(program).exists();

        if prog_is_rel && (prog_has_sep || prog_exists) {
            if let Some(dir) = resolve_inside_root(project_root, program) {
                return vec![dir];
            }
            return Vec::new();
        }

        if prog_is_rel && !prog_has_sep {
            for arg in &run[1..] {
                if arg.starts_with('-') || arg.is_empty() {
                    continue;
                }
                let arg_is_rel = Path::new(arg).is_relative();
                if arg_is_rel && (has_path_separator(arg) || project_root.join(arg).exists()) {
                    if let Some(dir) = resolve_inside_root(project_root, arg) {
                        return vec![dir];
                    }
                }
            }
        }

        Vec::new()
    }

    pub(super) fn parse_controllers(
        mut table: toml::Table,
        src: &str,
        path: &Path,
        project_root: &Path,
    ) -> Result<Vec<ProcessControllerConfig>, ProjectError> {
        let Some(controllers_val) = table.remove("controllers") else {
            return Ok(Vec::new());
        };

        let toml::Value::Table(controllers_table) = controllers_val else {
            return Err(ProjectError::manifest_at(
                path,
                find_controller_line(src, None, None, None),
                "[controllers] must be a table",
            ));
        };

        let mut out = Vec::new();
        for (name, entry_val) in controllers_table {
            out.push(parse_controller_entry(
                src,
                path,
                project_root,
                name,
                entry_val,
            )?);
        }

        Ok(out)
    }

    fn parse_controller_entry(
        src: &str,
        path: &Path,
        project_root: &Path,
        name: String,
        entry_val: toml::Value,
    ) -> Result<ProcessControllerConfig, ProjectError> {
        const KNOWN_KEYS: [&str; 3] = ["run", "start", "watch"];

        let name_line = find_controller_line(src, Some(&name), None, None);
        if !is_pascal_ident(&name) {
            return Err(ProjectError::manifest_at(
                path,
                name_line,
                format!(
                    "[controllers.{name}]: controller name must start with an ASCII uppercase \
                 letter and contain only ASCII letters, digits, or `_`"
                ),
            ));
        }
        if byard_core::cap::is_reserved(&name) {
            return Err(ProjectError::manifest_at(
                path,
                name_line,
                format!("[controllers.{name}]: `{name}` is a reserved built-in capability"),
            ));
        }

        let toml::Value::Table(entry_table) = entry_val else {
            return Err(ProjectError::manifest_at(
                path,
                name_line,
                format!("[controllers.{name}] must be a table"),
            ));
        };

        let mut run: Option<Vec<String>> = None;
        let mut start = ControllerStart::First;
        let mut watch: Option<Vec<PathBuf>> = None;

        for (key, val) in entry_table {
            let key_line = find_controller_line(src, Some(&name), Some(&key), None);
            match key.as_str() {
                "run" => {
                    run = Some(parse_controller_run(src, path, &name, key_line, val)?);
                }
                "start" => {
                    start = parse_controller_start(path, &name, key_line, val)?;
                }
                "watch" => {
                    watch = Some(parse_controller_watch(
                        src,
                        path,
                        project_root,
                        &name,
                        key_line,
                        val,
                    )?);
                }
                unknown => {
                    let hint = match byard_compiler::util::closest_match(
                        unknown,
                        KNOWN_KEYS.iter().copied(),
                    ) {
                        Some(near) => format!("; did you mean `{near}`?"),
                        None => String::new(),
                    };
                    return Err(ProjectError::manifest_at(
                        path,
                        key_line,
                        format!("[controllers.{name}]: unknown key `{unknown}`{hint}"),
                    ));
                }
            }
        }

        let Some(run) = run else {
            return Err(ProjectError::manifest_at(
                path,
                name_line,
                format!("[controllers.{name}]: missing required key `run`"),
            ));
        };
        let watch = match watch {
            Some(paths) => paths,
            None => default_watch_dir(project_root, &run),
        };

        Ok(ProcessControllerConfig {
            name,
            run,
            start,
            watch,
            line: name_line,
        })
    }

    fn parse_controller_run(
        src: &str,
        path: &Path,
        name: &str,
        key_line: usize,
        val: toml::Value,
    ) -> Result<Vec<String>, ProjectError> {
        let toml::Value::Array(items) = val else {
            return Err(ProjectError::manifest_at(
                path,
                key_line,
                format!("[controllers.{name}].run: must be a non-empty list of strings"),
            ));
        };
        if items.is_empty() {
            return Err(ProjectError::manifest_at(
                path,
                key_line,
                format!("[controllers.{name}].run: must not be empty"),
            ));
        }
        let mut cmd = Vec::with_capacity(items.len());
        for (idx, item) in items.into_iter().enumerate() {
            let toml::Value::String(text) = item else {
                let item_line = find_controller_line(src, Some(name), Some("run"), Some(idx));
                return Err(ProjectError::manifest_at(
                    path,
                    item_line,
                    format!("[controllers.{name}].run[{idx}]: expected a string"),
                ));
            };
            if idx == 0 && text.is_empty() {
                let item_line = find_controller_line(src, Some(name), Some("run"), Some(idx));
                return Err(ProjectError::manifest_at(
                    path,
                    item_line,
                    format!("[controllers.{name}].run[0]: program name must not be empty"),
                ));
            }
            cmd.push(text);
        }
        Ok(cmd)
    }

    fn parse_controller_start(
        path: &Path,
        name: &str,
        key_line: usize,
        val: toml::Value,
    ) -> Result<ControllerStart, ProjectError> {
        match val {
            toml::Value::String(s) if s == "first" => Ok(ControllerStart::First),
            toml::Value::String(s) if s == "lazy" => Ok(ControllerStart::Lazy),
            _ => Err(ProjectError::manifest_at(
                path,
                key_line,
                format!("[controllers.{name}].start: expected `\"first\"` or `\"lazy\"`"),
            )),
        }
    }

    fn parse_controller_watch(
        src: &str,
        path: &Path,
        project_root: &Path,
        name: &str,
        key_line: usize,
        val: toml::Value,
    ) -> Result<Vec<PathBuf>, ProjectError> {
        let toml::Value::Array(items) = val else {
            return Err(ProjectError::manifest_at(
                path,
                key_line,
                format!("[controllers.{name}].watch: must be a list of path strings"),
            ));
        };
        let mut paths = Vec::with_capacity(items.len());
        for (idx, item) in items.into_iter().enumerate() {
            let toml::Value::String(text) = item else {
                let item_line = find_controller_line(src, Some(name), Some("watch"), Some(idx));
                return Err(ProjectError::manifest_at(
                    path,
                    item_line,
                    format!("[controllers.{name}].watch[{idx}]: expected a string"),
                ));
            };
            if text.is_empty() {
                let item_line = find_controller_line(src, Some(name), Some("watch"), Some(idx));
                return Err(ProjectError::manifest_at(
                    path,
                    item_line,
                    format!("[controllers.{name}].watch[{idx}]: path must not be empty"),
                ));
            }
            paths.push(project_root.join(text));
        }
        Ok(paths)
    }
}

#[cfg(feature = "process-controllers")]
use controllers_parser::parse_controllers;

#[cfg(not(feature = "process-controllers"))]
fn parse_controllers(
    mut table: toml::Table,
    _src: &str,
    path: &Path,
    _project_root: &Path,
) -> Result<Vec<ProcessControllerConfig>, ProjectError> {
    let Some(controllers_val) = table.remove("controllers") else {
        return Ok(Vec::new());
    };
    let toml::Value::Table(entries) = controllers_val else {
        return Err(ProjectError::manifest(
            path,
            "[controllers] must be a table",
        ));
    };
    Ok(entries
        .into_iter()
        .map(|(name, _)| ProcessControllerConfig {
            name,
            run: Vec::new(),
            start: ControllerStart::First,
            watch: Vec::new(),
            line: 1,
        })
        .collect())
}

/// `edition = "2027"` in `[project]` (or `[package]`): the edition the sources
/// are written in. Absent, the baseline.
pub(crate) fn parse_edition(table: &toml::Table) -> Result<Edition, String> {
    let written = ["project", "package"].into_iter().find_map(|section| {
        let value = table.get(section).and_then(|t| t.get("edition"))?;
        Some((section, value))
    });
    match written {
        None => Ok(Edition::BASELINE),
        Some((section, toml::Value::String(text))) => {
            Edition::parse(text).map_err(|e| format!("byard.toml: [{section}]: {e}"))
        }
        Some((section, _)) => Err(format!(
            "byard.toml: [{section}]: `edition` is text, the year, as in `edition = \"2026\"`"
        )),
    }
}

/// `manifest` (the text of a `byard.toml`) with the edition it names set to
/// `edition`, and nothing else in it changed: its comments, its order and its
/// spacing stay. The key goes under `[project]`, or under `[package]` for a
/// library, replacing the one that is there or after the table's header when
/// there is none.
///
/// # Errors
///
/// A manifest with neither table has nowhere to put it.
pub fn with_edition(manifest: &str, edition: Edition) -> Result<String, String> {
    let line_of = |text: &str| format!("edition = \"{edition}\"{text}");
    let mut lines: Vec<String> = manifest.lines().map(str::to_string).collect();
    let header = |line: &str, name: &str| line.trim() == format!("[{name}]");
    let Some(at) = lines
        .iter()
        .position(|l| header(l, "project"))
        .or_else(|| lines.iter().position(|l| header(l, "package")))
    else {
        return Err(
            "byard.toml has no `[project]` or `[package]` table to name an edition in".to_string(),
        );
    };
    let end = lines[at + 1..]
        .iter()
        .position(|l| l.trim_start().starts_with('['))
        .map_or(lines.len(), |i| at + 1 + i);
    let existing = (at + 1..end).find(|&i| {
        let line = lines[i].trim_start();
        line.strip_prefix("edition")
            .is_some_and(|rest| rest.trim_start().starts_with('='))
    });
    match existing {
        Some(i) => {
            // Keep a comment that follows the value.
            let comment = lines[i]
                .find('#')
                .map(|c| format!("  {}", &lines[i][c..]))
                .unwrap_or_default();
            lines[i] = line_of(&comment);
        }
        None => lines.insert(at + 1, line_of("")),
    }
    let mut out = lines.join("\n");
    if manifest.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

/// `manifest` (the text of a `byard.toml`) with the entry of its project the one
/// `moved` gives for it, and nothing else in it changed. `None` when it gives
/// none, or the manifest names no entry.
pub fn with_entry(manifest: &str, moved: impl Fn(&str) -> Option<String>) -> Option<String> {
    let table: toml::Table = manifest.parse().ok()?;
    let entry = table.get("project")?.get("entry")?.as_str()?;
    let quoted = toml::Value::from(moved(entry)?).to_string();
    let mut inside = false;
    let mut from = 0;
    for line in manifest.split_inclusive('\n') {
        let text = line.trim_start();
        if text.starts_with('[') {
            inside = text.trim_end() == "[project]";
        }
        let value = text.strip_prefix("entry").map(str::trim_start);
        if let Some(value) = value.and_then(|v| v.strip_prefix('=')).filter(|_| inside) {
            let value = value.trim_start();
            let at = from + line.len() - value.len();
            // The text ends at its second quote: a path with one in it is
            // written by hand.
            let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            let end = at + 2 + value[1..].find(quote)?;
            return Some(format!("{}{quoted}{}", &manifest[..at], &manifest[end..]));
        }
        from += line.len();
    }
    None
}

/// Every table of a project or package manifest is read strictly: a key
/// nothing reads is a setting the author thinks is on (`[theme.motion]`, a
/// misspelt `[package]` key), so each is an error with the closest known one.
fn reject_unknown_manifest_keys(table: &toml::Table) -> Result<(), String> {
    reject_unknown_keys(
        table,
        "",
        &[
            "project",
            "dependencies",
            "package",
            "assets",
            "theme",
            "dev",
            "http",
            "system",
            "desktop",
            "native_views",
            "platform_views",
            "bundle",
            "lints",
            "controllers",
        ],
    )?;
    for (section, keys) in [
        ("project", &["name", "entry", "icon", "edition"][..]),
        ("package", &["name", "version", "edition"][..]),
        ("assets", &["fonts", "vectors"][..]),
    ] {
        if let Some(t) = table.get(section).and_then(toml::Value::as_table) {
            reject_unknown_keys(t, &format!("[{section}]"), keys)?;
        }
    }
    if let Some(t) = table
        .get("assets")
        .and_then(|a| a.get("vectors"))
        .and_then(toml::Value::as_table)
    {
        reject_unknown_keys(t, "[assets.vectors]", &["include"])?;
    }
    Ok(())
}

/// Errors on the first key of `table` that is not in `known`, naming the key
/// and the closest known one. `section` is how the table is written in the
/// manifest (`[package]`), or empty for the top level.
pub(crate) fn reject_unknown_keys(
    table: &toml::Table,
    section: &str,
    known: &[&str],
) -> Result<(), String> {
    let Some(key) = table.keys().find(|k| !known.contains(&k.as_str())) else {
        return Ok(());
    };
    let place = if section.is_empty() {
        String::new()
    } else {
        format!(" {section}:")
    };
    let hint = match byard_compiler::util::closest_match(key, known.iter().copied()) {
        Some(near) => format!("did you mean `{near}`?"),
        None => format!(
            "known keys: {}",
            known
                .iter()
                .map(|k| format!("`{k}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    Err(format!("byard.toml:{place} unknown key `{key}`; {hint}"))
}

/// Parses `[bundle]`. An identifier is reverse-DNS: dot-separated parts of
/// letters, digits and `-`, at least two of them, which is what every system
/// that keys an app's settings by it accepts.
fn parse_bundle(table: &toml::Table) -> Result<BundleConfig, String> {
    let mut bundle = BundleConfig::default();
    let Some(tbl) = table.get("bundle").and_then(toml::Value::as_table) else {
        return Ok(bundle);
    };
    for (key, value) in tbl {
        match key.as_str() {
            "url_schemes" => {
                bundle.url_schemes = parse_url_schemes(value)?;
                continue;
            }
            "file_types" => {
                bundle.file_types = parse_file_types(value)?;
                continue;
            }
            "single_instance" => {
                let flag = value.as_bool().ok_or_else(|| {
                    "byard.toml: [bundle] `single_instance` is true or false".to_string()
                })?;
                bundle.single_instance = Some(flag);
                continue;
            }
            "categories" => {
                let list = value
                    .as_array()
                    .and_then(|items| {
                        items
                            .iter()
                            .map(toml::Value::as_str)
                            .collect::<Option<Vec<_>>>()
                    })
                    .filter(|items| {
                        items
                            .iter()
                            .all(|c| !c.trim().is_empty() && !c.contains(';'))
                    })
                    .ok_or_else(|| {
                        "byard.toml: [bundle] `categories` is a list of names, \
                         like [\"Utility\"]"
                            .to_string()
                    })?;
                bundle.categories = list.into_iter().map(str::to_string).collect();
                continue;
            }
            _ => {}
        }
        let text = value
            .as_str()
            .ok_or_else(|| format!("byard.toml: [bundle] `{key}` is a string"))?
            .to_string();
        match key.as_str() {
            "name" => bundle.name = Some(text),
            "id" => {
                let parts: Vec<&str> = text.split('.').collect();
                let valid = parts.len() >= 2
                    && parts.iter().all(|p| {
                        !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                    });
                if !valid {
                    return Err(format!(
                        "byard.toml: [bundle] `id = \"{text}\"` is not a reverse-DNS \
                         identifier, like \"com.example.weather\""
                    ));
                }
                bundle.id = Some(text);
            }
            "version" => bundle.version = Some(text),
            "summary" | "license" if text.trim().is_empty() => {
                return Err(format!("byard.toml: [bundle] `{key}` is empty"));
            }
            "summary" => bundle.summary = Some(text),
            "license" => bundle.license = Some(text),
            "homepage" => {
                let rest = text
                    .strip_prefix("https://")
                    .or_else(|| text.strip_prefix("http://"));
                let host = rest.and_then(|r| r.split(['/', '?', '#']).next());
                if !host.is_some_and(|h| !h.is_empty() && !h.contains(char::is_whitespace))
                    || text.contains(char::is_whitespace)
                {
                    return Err(format!(
                        "byard.toml: [bundle] `homepage = \"{text}\"` is not a web address, \
                         like \"https://example.com/weather\""
                    ));
                }
                bundle.homepage = Some(text);
            }
            other => return Err(format!("byard.toml: [bundle]: unknown key `{other}`")),
        }
    }
    Ok(bundle)
}

/// A URL scheme as RFC 3986 writes it: a letter, then letters, digits, `+`,
/// `-` and `.`. Returned lowercase, which is how every system compares them.
fn parse_scheme(text: &str, where_: &str) -> Result<String, String> {
    let valid = text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !valid {
        return Err(format!(
            "byard.toml: {where_}: `{text}` is not a URL scheme, like `myapp` or `mailto`"
        ));
    }
    Ok(text.to_ascii_lowercase())
}

/// Reads a deduplicated, validated list of URL schemes from `tbl[key]`.
fn parse_scheme_list(tbl: &toml::Table, key: &str, section: &str) -> Result<Vec<String>, String> {
    let Some(schemes) = tbl.get(key) else {
        return Ok(Vec::new());
    };
    let list = schemes
        .as_array()
        .ok_or_else(|| format!("byard.toml: {section} `{key}` is a list of names"))?;
    let where_ = format!("{section} `{key}`");
    let mut out = Vec::new();
    for scheme in list {
        let text = scheme
            .as_str()
            .ok_or_else(|| format!("byard.toml: {where_} is a list of names"))?;
        let scheme = parse_scheme(text, &where_)?;
        if !out.contains(&scheme) {
            out.push(scheme);
        }
    }
    Ok(out)
}

/// `[bundle.url_schemes]`: the schemes the app handles.
fn parse_url_schemes(value: &toml::Value) -> Result<UrlSchemes, String> {
    let tbl = value
        .as_table()
        .ok_or_else(|| "byard.toml: [bundle.url_schemes] is a table".to_string())?;
    reject_unknown_keys(tbl, "[bundle.url_schemes]", &["schemes", "default_browser"])?;
    let schemes = parse_scheme_list(tbl, "schemes", "[bundle.url_schemes]")?;
    let default_browser = match tbl.get("default_browser") {
        None => false,
        Some(browser) => browser.as_bool().ok_or_else(|| {
            "byard.toml: [bundle.url_schemes] `default_browser` is true or false".to_string()
        })?,
    };
    Ok(UrlSchemes {
        schemes,
        default_browser,
    })
}

/// `[bundle.file_types.<name>]`: the kinds of file the app opens.
fn parse_file_types(value: &toml::Value) -> Result<Vec<FileType>, String> {
    let tbl = value
        .as_table()
        .ok_or_else(|| "byard.toml: [bundle.file_types] is a table of types".to_string())?;
    let mut out: Vec<FileType> = Vec::new();
    for (name, body) in tbl {
        let body = body
            .as_table()
            .ok_or_else(|| format!("byard.toml: [bundle.file_types.{name}] is a table"))?;
        reject_unknown_keys(
            body,
            &format!("[bundle.file_types.{name}]"),
            &["extensions", "mime", "role"],
        )?;
        let extensions = body
            .get("extensions")
            .and_then(toml::Value::as_array)
            .ok_or_else(|| {
                format!(
                    "byard.toml: [bundle.file_types.{name}] `extensions` is a list, \
                     like [\"html\"]"
                )
            })?;
        let mut clean = Vec::new();
        for extension in extensions {
            let text = extension.as_str().ok_or_else(|| {
                format!("byard.toml: [bundle.file_types.{name}] `extensions` holds names")
            })?;
            let text = text.strip_prefix('.').unwrap_or(text).to_ascii_lowercase();
            let valid = !text.is_empty()
                && text
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '_'));
            if !valid {
                return Err(format!(
                    "byard.toml: [bundle.file_types.{name}] `{text}` is not a file extension"
                ));
            }
            if !clean.contains(&text) {
                clean.push(text);
            }
        }
        if clean.is_empty() {
            return Err(format!(
                "byard.toml: [bundle.file_types.{name}] names no extension"
            ));
        }
        let mime = match body.get("mime") {
            None => None,
            Some(v) => {
                let text = v.as_str().ok_or_else(|| {
                    format!("byard.toml: [bundle.file_types.{name}] `mime` is a string")
                })?;
                if !text.contains('/') || text.contains(char::is_whitespace) {
                    return Err(format!(
                        "byard.toml: [bundle.file_types.{name}] `mime = \"{text}\"` is not a \
                         MIME type, like \"text/html\""
                    ));
                }
                Some(text.to_string())
            }
        };
        let role = match body.get("role") {
            None => FileTypeRole::Viewer,
            Some(v) => match v.as_str() {
                Some("viewer") => FileTypeRole::Viewer,
                Some("editor") => FileTypeRole::Editor,
                _ => {
                    return Err(format!(
                        "byard.toml: [bundle.file_types.{name}] `role` is \"viewer\" or \
                         \"editor\""
                    ));
                }
            },
        };
        out.push(FileType {
            name: name.clone(),
            extensions: clean,
            mime,
            role,
        });
    }
    Ok(out)
}

/// `[system]`: the schemes `system.openUrl` may open.
fn parse_system(table: &toml::Table) -> Result<SystemConfig, String> {
    let Some(tbl) = table.get("system").and_then(toml::Value::as_table) else {
        return Ok(SystemConfig::default());
    };
    reject_unknown_keys(tbl, "[system]", &["open_schemes"])?;
    let open_schemes = parse_scheme_list(tbl, "open_schemes", "[system]")?;
    Ok(SystemConfig { open_schemes })
}

/// `[project] icon`: a path relative to the project, which has to be there.
fn parse_icon(project: Option<&toml::Value>, root: &Path) -> Result<Option<PathBuf>, String> {
    let Some(value) = project.and_then(|p| p.get("icon")) else {
        return Ok(None);
    };
    let path = value.as_str().map(|rel| root.join(rel)).ok_or_else(|| {
        "byard.toml: [project] `icon` is a path, like \"assets/icon.png\"".to_string()
    })?;
    if !path.is_file() {
        return Err(format!(
            "byard.toml: [project] `icon` names {}, which is not there",
            path.display()
        ));
    }
    Ok(Some(path))
}

/// Parses `[native_views]`: one table per element, a property per key, an
/// optional `events` list and an optional `commands` table (RFC-0070 §4).
///
/// ```toml
/// [native_views.Map]
/// lat = "float"
/// zoom = { type = "float", layout = true }
/// events = ["moved"]
///
/// [native_views.Map.commands]
/// flyTo = { args = ["float", "float"], returns = "bool" }
/// ```
///
/// A property's type is one of `int`, `float`, `bool`, `str`, `color`, `vec2`,
/// `floats` or `strs`. `layout = true` says a change to it can change the
/// element's size, which is what the Rust side's `#[prop(layout)]` says. `events` lists
/// the events the element raises, which a handler in `byld` may name. A
/// command's `args` are those types, and its `returns` is one of them or
/// `unit`.
pub fn parse_native_views(table: &toml::Table) -> Result<Vec<ViewDeclaration>, String> {
    parse_declared_views(table, "native_views")
}

/// Parses `[platform_views]`: the same shape as `[native_views]`, for the OS
/// views a platform view hosts (RFC-0069 §2).
pub fn parse_platform_views(table: &toml::Table) -> Result<Vec<ViewDeclaration>, String> {
    parse_declared_views(table, "platform_views")
}

/// [`parse_native_views`] for either declared-view table: `key` is the table's
/// name in the manifest, so its errors name the one the author wrote.
fn parse_declared_views(table: &toml::Table, key: &str) -> Result<Vec<ViewDeclaration>, String> {
    use byard_core::render::registry::DeclaredProp;
    let table_key = key;
    let Some(value) = table.get(key) else {
        return Ok(Vec::new());
    };
    let err = |what: String| format!("byard.toml: [{key}]: {what}");
    let views = value
        .as_table()
        .ok_or_else(|| err("must be a table of elements".to_string()))?;
    let prop_type = |view: &str, prop: &str, written: &str| match native_type(written) {
        Some(ty) => Ok(ty),
        None => Err(err(format!(
            "`{view}.{prop}`: unknown type `{written}` (one of int, float, bool, str, color, \
             vec2, floats, strs)"
        ))),
    };
    let mut out = Vec::new();
    for (name, body) in views {
        if !name.chars().next().is_some_and(char::is_uppercase) {
            return Err(err(format!(
                "`{name}`: an element's name starts with a capital letter"
            )));
        }
        let body = body
            .as_table()
            .ok_or_else(|| err(format!("`{name}` must be a table of properties")))?;
        let mut props = Vec::new();
        let mut events = Vec::new();
        let mut commands = Vec::new();
        for (key, spec) in body {
            if key == "events" {
                let list = spec.as_array().ok_or_else(|| {
                    err(format!(
                        "`{name}.events` must be a list of event names, like [\"title\"]"
                    ))
                })?;
                for event in list {
                    let event = event
                        .as_str()
                        .ok_or_else(|| err(format!("`{name}.events` must hold event names")))?;
                    events.push(event.to_string());
                }
                continue;
            }
            if key == "commands" {
                commands = parse_commands(name, spec, table_key_allows_returns(table_key), &err)?;
                continue;
            }
            let (ty, layout) = match spec {
                toml::Value::String(written) => (prop_type(name, key, written)?, false),
                toml::Value::Table(spec) => {
                    for inner in spec.keys() {
                        if !matches!(inner.as_str(), "type" | "layout") {
                            return Err(err(format!("`{name}.{key}`: unknown key `{inner}`")));
                        }
                    }
                    let written = spec
                        .get("type")
                        .and_then(toml::Value::as_str)
                        .ok_or_else(|| err(format!("`{name}.{key}` needs a `type`")))?;
                    let layout = match spec.get("layout") {
                        None => false,
                        Some(toml::Value::Boolean(b)) => *b,
                        Some(_) => {
                            return Err(err(format!("`{name}.{key}`: `layout` is true or false")));
                        }
                    };
                    (prop_type(name, key, written)?, layout)
                }
                _ => {
                    return Err(err(format!(
                        "`{name}.{key}` is a type name, or `{{ type = …, layout = … }}`"
                    )));
                }
            };
            props.push(DeclaredProp {
                name: key.clone(),
                ty,
                layout,
            });
        }
        out.push(std::sync::Arc::new(NativeViewDecl {
            platform: key == "platform_views",
            name: name.clone(),
            props,
            events,
            commands,
        }));
    }
    Ok(out)
}

/// The value type one written type name is, if it is one.
fn native_type(written: &str) -> Option<byard_core::render::registry::NativePropType> {
    use byard_core::render::registry::NativePropType;
    match written {
        "int" => Some(NativePropType::Int),
        "float" => Some(NativePropType::Float),
        "bool" => Some(NativePropType::Bool),
        "str" => Some(NativePropType::Str),
        "color" => Some(NativePropType::Color),
        "vec2" => Some(NativePropType::Vec2),
        "floats" => Some(NativePropType::Floats),
        "strs" => Some(NativePropType::Strs),
        _ => None,
    }
}

/// Whether commands in `table_key` may declare a return type (`native_views`
/// may; `platform_views` run on the main thread and answer nothing).
fn table_key_allows_returns(table_key: &str) -> bool {
    table_key != "platform_views"
}

/// `[native_views.Name.commands]` or `[platform_views.Name.commands]`: each
/// byld name to its argument types and return type (RFC-0070 §4).
fn parse_commands(
    view: &str,
    value: &toml::Value,
    allow_returns: bool,
    err: &impl Fn(String) -> String,
) -> Result<Vec<byard_core::render::registry::DeclaredCommand>, String> {
    use byard_core::render::registry::DeclaredCommand;
    let table = value.as_table().ok_or_else(|| {
        err(format!(
            "`{view}.commands` must be a table of `name = {{ args = […], returns = … }}`"
        ))
    })?;
    let mut out = Vec::new();
    for (name, spec) in table {
        let spec = spec.as_table().ok_or_else(|| {
            err(format!(
                "`{view}.commands.{name}` is `{{ args = […], returns = \"…\" }}`"
            ))
        })?;
        for key in spec.keys() {
            if !matches!(key.as_str(), "args" | "returns") {
                return Err(err(format!(
                    "`{view}.commands.{name}`: unknown key `{key}` (the keys are args, returns)"
                )));
            }
        }
        let args = match spec.get("args") {
            None => Vec::new(),
            Some(toml::Value::Array(items)) => items
                .iter()
                .map(|item| {
                    let written = item.as_str().ok_or_else(|| {
                        err(format!(
                            "`{view}.commands.{name}`: each argument is a type name"
                        ))
                    })?;
                    native_type(written).ok_or_else(|| {
                        err(format!(
                            "`{view}.commands.{name}`: unknown argument type `{written}` \
                             (one of int, float, bool, str, color, vec2, floats, strs)"
                        ))
                    })
                })
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => {
                return Err(err(format!(
                    "`{view}.commands.{name}`: `args` is a list of type names"
                )));
            }
        };
        let returns = match spec.get("returns") {
            None => None,
            Some(toml::Value::String(written)) if written == "unit" => None,
            Some(toml::Value::String(written)) => {
                if !allow_returns {
                    return Err(err(format!(
                        "`{view}.commands.{name}`: a platform view command answers nothing, so \
                         `returns` can only be `\"unit\"` or omitted"
                    )));
                }
                Some(native_type(written).ok_or_else(|| {
                    err(format!(
                        "`{view}.commands.{name}`: unknown return type `{written}` \
                         (one of int, float, bool, str, color, vec2, floats, strs, unit)"
                    ))
                })?)
            }
            Some(_) => {
                return Err(err(format!(
                    "`{view}.commands.{name}`: `returns` is a type name"
                )));
            }
        };
        out.push(DeclaredCommand {
            name: name.clone(),
            args,
            returns,
        });
    }
    Ok(out)
}

/// Parses the `[http]` table: `base_url`, the origin a request that names
/// only a path resolves against, and `[http.hosts]`, named origins for an
/// app that talks to more than one host.
///
/// It exists so an app's requests name a path and not a host. The hosts then
/// live in one place, and a test can point the same views at a loopback
/// server without rewriting them.
fn parse_http(table: &toml::Table) -> Result<HttpConfig, String> {
    let mut http = HttpConfig::default();
    let Some(tbl) = table.get("http").and_then(toml::Value::as_table) else {
        return Ok(http);
    };
    for (key, value) in tbl {
        match key.as_str() {
            "base_url" => http.base_url = Some(http_origin("base_url", value)?),
            "hosts" => {
                let hosts = value.as_table().ok_or_else(|| {
                    "byard.toml: [http.hosts] must be a table of `name = \"https://...\"`"
                        .to_string()
                })?;
                for (name, origin) in hosts {
                    let valid = name.starts_with(|c: char| c.is_ascii_lowercase())
                        && name.chars().all(|c| {
                            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'
                        });
                    if !valid || matches!(name.as_str(), "http" | "https") {
                        return Err(format!(
                            "byard.toml: [http.hosts] `{name}` is not a host name: use \
                             lowercase letters, digits, `_` and `-`, starting with a letter \
                             (and not `http` or `https`)"
                        ));
                    }
                    let origin = http_origin(&format!("hosts.{name}"), origin)?;
                    http.hosts.push((name.clone(), origin));
                }
            }
            other => return Err(format!("byard.toml: [http]: unknown key `{other}`")),
        }
    }
    Ok(http)
}

/// One `[http]` origin: a string starting with `http://` or `https://`, read
/// without its trailing slash.
fn http_origin(key: &str, value: &toml::Value) -> Result<String, String> {
    let url = value
        .as_str()
        .ok_or_else(|| format!("byard.toml: [http] `{key}` must be a string"))?;
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(format!(
            "byard.toml: [http] `{key} = {url:?}` must start with `http://` or `https://`"
        ));
    }
    Ok(url.trim_end_matches('/').to_string())
}

/// Parses the `[dev]` table (RFC-0030 §V2).
///
/// Strict, like `[dependencies]` and unlike the forward-compatible top level: a
/// misspelt `frame_bugdet` that was silently ignored would leave a developer
/// staring at bars drawn against a budget they thought they had changed, which
/// is worse than a config error.
fn parse_dev(table: &toml::Table) -> Result<DevConfig, String> {
    let mut dev = DevConfig::default();
    let Some(tbl) = table.get("dev").and_then(toml::Value::as_table) else {
        return Ok(dev);
    };
    for (key, value) in tbl {
        match key.as_str() {
            "frame_budget" => {
                let s = value.as_str().ok_or_else(|| {
                    "byard.toml: [dev] `frame_budget` must be a string like \"8ms\"".to_string()
                })?;
                dev.frame_budget_ns = Some(parse_duration_ns(s).ok_or_else(|| {
                    format!(
                        "byard.toml: [dev] `frame_budget = {s:?}` is not a duration \
                         (use `\"8ms\"`, `\"16.7ms\"`, `\"8300us\"` or `\"0.008s\"`)"
                    )
                })?);
            }
            "hud" => {
                dev.hud = value
                    .as_bool()
                    .ok_or_else(|| "byard.toml: [dev] `hud` must be a boolean".to_string())?;
            }
            "statusline" => {
                dev.statusline = value.as_bool().ok_or_else(|| {
                    "byard.toml: [dev] `statusline` must be a boolean".to_string()
                })?;
            }
            other => {
                return Err(format!("byard.toml: [dev]: unknown key `{other}`"));
            }
        }
    }
    Ok(dev)
}

/// Parses `"8ms"` / `"16.7ms"` / `"8300us"` / `"0.008s"` into nanoseconds.
///
/// A hand-rolled parser rather than a duration crate, for the same reason
/// `style.rs` has no colour crate: this is one function over four suffixes, and
/// the dependency budget is better spent elsewhere.
pub(crate) fn parse_duration_ns(s: &str) -> Option<u64> {
    let s = s.trim();
    // Longest suffix first: `ms` and `ns` both end in `s`, so a bare `s` arm
    // that ran earlier would parse `"8ms"` as `8m` seconds.
    let (number, scale) = [
        ("ms", 1_000_000.0),
        ("us", 1_000.0),
        ("\u{b5}s", 1_000.0),
        ("ns", 1.0),
        ("s", 1_000_000_000.0),
    ]
    .into_iter()
    .find_map(|(suffix, scale)| s.strip_suffix(suffix).map(|n| (n, scale)))?;
    let value: f64 = number.trim().parse().ok()?;
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some((value * scale).round() as u64)
}

/// The seed colour of `seed = { image = "…" }`, the image read relative to
/// `root` (RFC-0022 §5). A missing, unreadable or empty image is an error
/// naming the file: a theme that silently fell back to grey would look like
/// a derivation bug.
fn seed_from_image(table: &toml::Table, root: &Path) -> Result<i64, String> {
    let (Some(rel), 1) = (
        table.get("image").and_then(toml::Value::as_str),
        table.len(),
    ) else {
        return Err(
            "byard.toml: [theme] `seed` as a table takes one key, `image`, like \
             `seed = { image = \"brand.png\" }`"
                .to_string(),
        );
    };
    let path = root.join(rel);
    let bytes = std::fs::read(&path).map_err(|e| {
        format!(
            "byard.toml: [theme] seed image `{rel}` could not be read ({}): {e}",
            path.display()
        )
    })?;
    let img = image::load_from_memory(&bytes)
        .map_err(|e| {
            format!("byard.toml: [theme] seed image `{rel}` is not a PNG or JPEG image: {e}")
        })?
        .into_rgba8();
    byard_compiler::interp::seed::seed_from_rgba(img.as_raw(), img.width(), img.height())
        .ok_or_else(|| {
            format!(
                "byard.toml: [theme] seed image `{rel}` has no pixel at least half opaque to take a colour from"
            )
        })
}

/// Parses the `[theme]` table and `[assets.fonts]` into a [`Theme`] layered over
/// the built-in `byard-base` (RFC-0022). Every malformed token is an **error**
/// (a silently-dropped theme token is a hard-to-debug visual regression); the
/// message names the exact `token`/scheme so the fix is obvious.
///
/// Tokens are declared `snake_case` here and canonicalized to the `camelCase`
/// byld reference form by [`Theme::set_color`] et al.
///
/// Packages come first (RFC-0008 pillar D): every dependency's
/// `[assets.fonts]` is read relative to *that package's* root and registered
/// as `"<package>/<Family>"`, and `extends = "<dependency>"` layers the
/// package's own `[theme]` under this one, so a design-system package can ship
/// its palette, type scale and typefaces together.
fn parse_theme(
    table: &toml::Table,
    project_root: &Path,
    dependencies: &[Dependency],
) -> Result<Theme, String> {
    let mut theme = Theme::byard_base();
    // A library package (`[package]`, no `[project]`) is read as its
    // consumers read it.
    let library_name = if table.contains_key("project") {
        None
    } else {
        table
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(toml::Value::as_str)
    };

    // The dependencies that are on disk, with their manifests. One that is
    // not (a git source before `byard get`) is skipped here: the module
    // resolver reports it with the fetch hint, and reporting it twice helps
    // nobody. Naming it in `extends` is the exception, handled below.
    // A registry package's version is the one the lock pins (D-I).
    let lock = crate::deps::Lockfile::read(project_root).ok().flatten();
    let mut packages: Vec<(&str, String, toml::Table, std::path::PathBuf)> = Vec::new();
    for dep in dependencies {
        let Ok(root) = crate::deps::dep_root(project_root, dep, lock.as_ref()) else {
            continue;
        };
        let Some(pkg) = read_package_manifest(&root)? else {
            continue;
        };
        // Fonts are named by the package's own `[package] name`, not by the
        // key this project gave the dependency: the package's views name
        // their fonts without knowing what a consumer calls them.
        let owner = pkg
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(toml::Value::as_str)
            .unwrap_or(&dep.name)
            .to_string();
        let in_package = |e: String| format!("package `{owner}`: {e}");
        for (family, font) in load_fonts(&pkg, &root, true).map_err(in_package)? {
            theme.add_font(format!("{owner}/{family}"), font);
        }
        packages.push((dep.name.as_str(), owner, pkg, root));
    }

    if let Some(theme_tbl) = table.get("theme").and_then(toml::Value::as_table) {
        match theme_tbl.get("extends").map(toml::Value::as_str) {
            None | Some(Some("byard-base")) => {}
            Some(None) => {
                return Err(
                    "byard.toml: [theme] `extends` must be a string naming a dependency".into(),
                );
            }
            Some(Some(base)) => {
                if let Some((_, owner, pkg, root)) = packages.iter().find(|(n, ..)| *n == base) {
                    if let Some(pkg_theme) = pkg.get("theme").and_then(toml::Value::as_table) {
                        apply_theme_table(&mut theme, pkg_theme, Some(owner), root)
                            .map_err(|e| format!("package `{owner}`: {e}"))?;
                    }
                } else if dependencies.iter().any(|d| d.name == base) {
                    // Declared but not on disk yet (a registry or git source
                    // before `byard get`). Not an error here: `byard get`
                    // loads this manifest too, and failing would block the
                    // one command that fixes it. The module resolver reports
                    // the missing package, with the fetch hint, everywhere
                    // else.
                } else {
                    let declared: Vec<&str> =
                        dependencies.iter().map(|d| d.name.as_str()).collect();
                    return Err(format!(
                        "byard.toml: [theme] extends `{base}`, which is neither `byard-base` nor a \
                         dependency{}",
                        if declared.is_empty() {
                            String::new()
                        } else {
                            format!(" (declared: {})", declared.join(", "))
                        }
                    ));
                }
            }
        }
        apply_theme_table(&mut theme, theme_tbl, library_name, project_root)?;
    }

    // The tokens of a dependency's theme this one did not take. The package's
    // views use them, so a consumer that did not extend it gets
    // `UnknownThemeToken` for each; remembering where they live lets the
    // error say what to add. Best effort: a theme that does not apply is
    // reported where it is extended, not here.
    let extended = table
        .get("theme")
        .and_then(|t| t.get("extends"))
        .and_then(toml::Value::as_str);
    if let Some(base) = extended.filter(|b| *b != "byard-base") {
        theme.set_extended(base);
    }
    {
        let base: std::collections::HashSet<String> = Theme::byard_base()
            .token_names()
            .map(str::to_string)
            .collect();
        for (name, owner, pkg, root) in packages.iter().filter(|(n, ..)| Some(*n) != extended) {
            let Some(pkg_theme) = pkg.get("theme").and_then(toml::Value::as_table) else {
                continue;
            };
            let mut scratch = Theme::byard_base();
            if apply_theme_table(&mut scratch, pkg_theme, Some(owner), root).is_err() {
                continue;
            }
            let mut names: Vec<&str> = scratch
                .token_names()
                .filter(|t| !base.contains(*t))
                .collect();
            names.sort_unstable();
            names.dedup();
            for token in names {
                theme.note_unapplied_token(token, name);
            }
        }
    }

    // The project's own fonts, relative to the project. A library package's
    // are named as its consumers name them, `"<package>/<Family>"`, and must
    // live inside it, so checking the package sees what a consumer will.
    for (family, font) in load_fonts(table, project_root, library_name.is_some())? {
        match library_name {
            Some(owner) => theme.add_font(format!("{owner}/{family}"), font),
            None => theme.add_font(family, font),
        }
    }

    Ok(theme)
}

/// A package's `byard.toml`, parsed; `None` when it has none.
fn read_package_manifest(root: &Path) -> Result<Option<toml::Table>, String> {
    let path = root.join("byard.toml");
    if !path.exists() {
        return Ok(None);
    }
    let src = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    src.parse()
        .map(Some)
        .map_err(|e: toml::de::Error| format!("{}: {e}", path.display()))
}

/// Errors on a `[theme]` key, or a `[theme.color]` scheme, nothing reads.
fn reject_unknown_theme_keys(theme_tbl: &toml::Table) -> Result<(), String> {
    reject_unknown_keys(
        theme_tbl,
        "[theme]",
        &[
            "name",
            "scheme",
            "transition",
            "seed",
            "extends",
            "color",
            "typography",
            "breakpoints",
            "shape",
            "motion",
        ],
    )?;
    if let Some(colors) = theme_tbl.get("color").and_then(toml::Value::as_table) {
        reject_unknown_keys(colors, "[theme.color]", &["light", "dark"])?;
    }
    Ok(())
}

/// One `[theme.shape]` entry: `token = <radius>` for every corner, or
/// `token = [top_left, top_right, bottom_right, bottom_left]` for a shape
/// that is round in some corners and sharp in others.
fn apply_shape_entry(theme: &mut Theme, token: &str, value: &toml::Value) -> Result<(), String> {
    let shape_error = || {
        format!(
            "byard.toml: theme shape `{token}` must be a corner radius, like \
             `{token} = 16`, or four, top left first and clockwise, like \
             `{token} = [16, 16, 0, 16]`"
        )
    };
    #[allow(clippy::cast_possible_truncation)]
    if let Some(corners) = value.as_array() {
        let corners: Vec<f32> = corners
            .iter()
            .map(|c| as_number(c).filter(|r| *r >= 0.0).map(|r| r as f32))
            .collect::<Option<_>>()
            .ok_or_else(shape_error)?;
        let corners: [f32; 4] = corners.try_into().map_err(|_| shape_error())?;
        theme.set_shape_corners(token, corners);
    } else {
        let radius = as_number(value)
            .filter(|r| *r >= 0.0)
            .ok_or_else(shape_error)?;
        theme.set_shape(token, radius as f32);
    }
    Ok(())
}

/// Applies one `[theme]` table's tokens onto `theme`. `package` names the
/// package the table came from, so a typography token's `family` resolves to
/// that package's own font when it declares one (`"Roboto"` inside
/// `material` means `"material/Roboto"`). `root` is the directory of the
/// manifest the table came from, which a seed image is read relative to.
fn apply_theme_table(
    theme: &mut Theme,
    theme_tbl: &toml::Table,
    package: Option<&str>,
    root: &Path,
) -> Result<(), String> {
    reject_unknown_theme_keys(theme_tbl)?;
    if let Some(name) = theme_tbl.get("name").and_then(toml::Value::as_str) {
        theme.name = name.to_string();
    }
    // `scheme = "dark"` (RFC-0022): the scheme the app starts in. Absent is
    // light, as it always was. The runtime flag (`t.dark`) still flips it.
    if let Some(v) = theme_tbl.get("scheme") {
        // "system" starts light and follows the system's appearance, which
        // the host reports as soon as it has a window.
        theme.follows_system = v.as_str() == Some("system");
        theme.active_dark = match v.as_str() {
            Some("light" | "system") => false,
            Some("dark") => true,
            _ => {
                return Err(
                    "byard.toml: [theme] `scheme` must be \"light\", \"dark\" or \"system\""
                        .to_string(),
                );
            }
        };
    }
    // `transition = <ms>` (RFC-0016): how long a scheme flip cross-fades
    // the colour tokens. Absent is the cut every theme has always had.
    if let Some(v) = theme_tbl.get("transition") {
        let ms = as_number(v)
            .filter(|ms| *ms >= 0.0)
            .ok_or_else(|| {
                "byard.toml: [theme] `transition` must be a duration in milliseconds, like `transition = 250`"
                    .to_string()
            })?;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            theme.transition_ms = ms.round() as u32;
        }
    }
    // `seed = "#RRGGBB"` or `seed = { image = "brand.png" }` (RFC-0022 §5):
    // derive both schemes' colour roles from one brand colour, or from the
    // dominant colour of an image. Applied before `[theme.color.*]` below, so
    // an explicitly declared token always beats the derived one.
    if let Some(v) = theme_tbl.get("seed") {
        let rgb = match v {
            toml::Value::Table(t) => seed_from_image(t, root)?,
            _ => v.as_str().and_then(parse_hex).ok_or_else(|| {
                "byard.toml: [theme] `seed` must be a hex colour string, like \
                 `seed = \"#6750A4\"`, or an image, like `seed = { image = \"brand.png\" }`"
                    .to_string()
            })?,
        };
        theme.apply_seed(rgb);
    }
    // `extends` beyond the built-in `byard-base` (multi-level, cross-package)
    // is deferred (RFC-0022 unresolved question); anything else is accepted
    // and simply layers onto `byard-base`, the only built-in base today.

    // [theme.color.<scheme>], a table of `token = "#RRGGBB"`.
    if let Some(colors) = theme_tbl.get("color").and_then(toml::Value::as_table) {
        for (scheme, tokens) in colors {
            let tokens = tokens.as_table().ok_or_else(|| {
                format!(
                    "byard.toml: [theme.color.{scheme}] must be a table of `token = \"#RRGGBB\"`"
                )
            })?;
            for (token, value) in tokens {
                let hex = value.as_str().ok_or_else(|| {
                    format!("byard.toml: theme color `{scheme}.{token}` must be a string like \"#6750A4\"")
                })?;
                let rgb = parse_hex(hex).ok_or_else(|| {
                    format!("byard.toml: theme color `{scheme}.{token} = {hex:?}` is not a valid `#RRGGBB` / `#RGB` hex color")
                })?;
                theme.set_color(scheme, token, rgb);
            }
        }
    }

    // [theme.typography], `token = { size, family?, weight?, tracking?, line_height? }`.
    if let Some(typo) = theme_tbl.get("typography").and_then(toml::Value::as_table) {
        for (token, value) in typo {
            let mut tok = parse_typo_token(token, value)?;
            // Inside a package, a family the package ships is that
            // package's font, not whatever the consumer calls the same.
            if let (Some(pkg), Some(family)) = (package, tok.family.as_ref()) {
                let scoped = format!("{pkg}/{family}");
                if theme.has_font(&scoped) {
                    tok.family = Some(scoped);
                }
            }
            theme.set_typo(token, tok);
        }
    }

    // [theme.breakpoints], `name = <logical px>` (RFC-0016 responsive
    // variants). Strict, like every other token table: a breakpoint that
    // is not a number would make every `on width >= name` block silently
    // never apply.
    if let Some(bps) = theme_tbl.get("breakpoints").and_then(toml::Value::as_table) {
        for (name, value) in bps {
            let px = as_number(value).ok_or_else(|| {
                format!(
                    "byard.toml: breakpoint `{name}` must be a width in logical pixels, like `md = 600`"
                )
            })?;
            #[allow(clippy::cast_possible_truncation)]
            theme.set_breakpoint(name, px as f32);
        }
    }

    if let Some(shapes) = theme_tbl.get("shape").and_then(toml::Value::as_table) {
        for (token, value) in shapes {
            apply_shape_entry(theme, token, value)?;
        }
    }

    // [theme.motion], `key = { stiffness, damping_ratio | damping }` for a
    // spring, `key = <ms>` for a duration (RFC-0053).
    if let Some(motion) = theme_tbl.get("motion") {
        let motion = motion.as_table().ok_or_else(|| {
            "byard.toml: [theme.motion] must be a table of springs and durations".to_string()
        })?;
        for (key, value) in motion {
            apply_motion_entry(theme, key, value)?;
        }
    }

    Ok(())
}

/// Parses one `[theme.motion]` entry onto `theme`: a spring table or a whole
/// number of milliseconds.
fn apply_motion_entry(theme: &mut Theme, key: &str, value: &toml::Value) -> Result<(), String> {
    let spring_hint = "like `{ stiffness = 800, damping_ratio = 0.6 }`";
    match value {
        toml::Value::Integer(ms) => {
            let ms = u32::try_from(*ms).map_err(|_| {
                format!(
                    "byard.toml: motion `{key}` is a duration and must be between 0 and {} milliseconds",
                    u32::MAX
                )
            })?;
            theme.set_duration(key, ms);
            Ok(())
        }
        toml::Value::Table(spring) => {
            reject_unknown_keys(
                spring,
                &format!("motion `{key}`"),
                &["stiffness", "damping_ratio", "damping"],
            )?;
            let number = |name: &str| -> Result<Option<f64>, String> {
                spring
                    .get(name)
                    .map(|v| {
                        as_number(v).filter(|n| n.is_finite()).ok_or_else(|| {
                            format!("byard.toml: motion `{key}`: `{name}` must be a number")
                        })
                    })
                    .transpose()
            };
            let stiffness = number("stiffness")?.filter(|k| *k > 0.0).ok_or_else(|| {
                format!(
                    "byard.toml: motion `{key}` is a spring and needs a `stiffness` above zero, {spring_hint}"
                )
            })?;
            #[allow(clippy::cast_possible_truncation)]
            let stiffness = stiffness as f32;
            match (number("damping_ratio")?, number("damping")?) {
                (Some(ratio), None) if ratio > 0.0 => {
                    #[allow(clippy::cast_possible_truncation)]
                    theme.set_spring_ratio(key, stiffness, ratio as f32);
                }
                (None, Some(damping)) if damping >= 0.0 => {
                    #[allow(clippy::cast_possible_truncation)]
                    theme.set_spring(key, stiffness, damping as f32);
                }
                (Some(_), Some(_)) => {
                    return Err(format!(
                        "byard.toml: motion `{key}` has both `damping_ratio` and `damping`; use one \
                         (`damping_ratio` is Material's, 1.0 settles without overshoot; `damping` is \
                         the `damping:` of `anim.spring`)"
                    ));
                }
                _ => {
                    return Err(format!(
                        "byard.toml: motion `{key}` is a spring and needs a `damping_ratio` above zero \
                         (or a `damping` of zero or more), {spring_hint}"
                    ));
                }
            }
            Ok(())
        }
        _ => Err(format!(
            "byard.toml: motion `{key}` must be a spring, {spring_hint}, or a duration in whole \
             milliseconds, like `{key} = 200`"
        )),
    }
}

/// Reads a manifest's `[assets.fonts]`, `family = "path/to/font.ttf"`
/// (RFC-0022 §3, RFC-0034), relative to `root`.
///
/// The bytes are read **here**, at manifest time, so an unreadable or
/// unparsable font file is a compile diagnostic naming the family and the
/// path. It used to be deferred, and deferring it is what made a
/// declared family a name with nothing behind it.
///
/// A package's assets must live inside the package (`in_package`): it is
/// fetched and published as one directory, and a path that climbs out of it
/// would name a file on the author's machine and nowhere else.
fn load_fonts(
    table: &toml::Table,
    root: &Path,
    in_package: bool,
) -> Result<Vec<(String, DeclaredFont)>, String> {
    let Some(fonts) = table
        .get("assets")
        .and_then(|a| a.get("fonts"))
        .and_then(toml::Value::as_table)
    else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(fonts.len());
    for (family, entry) in fonts {
        // `family = "path"`, or the table form `family = { path = "..",
        // icons = true, icons_include = [..] }` (RFC-0054).
        let (path, icons, icons_include) = match entry {
            toml::Value::String(path) => (path.as_str(), false, Vec::new()),
            toml::Value::Table(t) => {
                if let Some(bad) = t
                    .keys()
                    .find(|k| !matches!(k.as_str(), "path" | "icons" | "icons_include"))
                {
                    return Err(format!(
                        "byard.toml: [assets.fonts] `{family}` has an unknown key `{bad}`; \
                         a font takes `path`, `icons` and `icons_include`"
                    ));
                }
                let path = t.get("path").and_then(toml::Value::as_str).ok_or_else(|| {
                    format!("byard.toml: [assets.fonts] `{family}` needs a `path` to a font file")
                })?;
                let icons = match t.get("icons") {
                    None => false,
                    Some(v) => v.as_bool().ok_or_else(|| {
                        format!(
                            "byard.toml: [assets.fonts] `{family}` `icons` must be true or false"
                        )
                    })?,
                };
                let include = match t.get("icons_include") {
                    None => Vec::new(),
                    Some(v) => v
                        .as_array()
                        .and_then(|a| {
                            a.iter()
                                .map(|n| n.as_str().map(str::to_string))
                                .collect::<Option<Vec<_>>>()
                        })
                        .ok_or_else(|| {
                            format!(
                                "byard.toml: [assets.fonts] `{family}` `icons_include` must be a \
                                 list of icon names"
                            )
                        })?,
                };
                if !include.is_empty() && !icons {
                    return Err(format!(
                        "byard.toml: [assets.fonts] `{family}` lists `icons_include` but is not \
                         an icon font; add `icons = true`"
                    ));
                }
                (path, icons, include)
            }
            _ => {
                return Err(format!(
                    "byard.toml: [assets.fonts] `{family}` must be a string path to a font file, \
                     or a table with a `path`"
                ));
            }
        };
        if in_package && !is_inside_package(path) {
            return Err(format!(
                "byard.toml: [assets.fonts] `{family}` = {path:?} is outside the package; \
                 a package's assets must live inside it"
            ));
        }
        let mut font = load_font(family, path, root)?;
        font.icons = icons;
        font.icons_include = icons_include;
        out.push((family.clone(), font));
    }
    Ok(out)
}

/// Whether a declared asset path stays inside the directory it is relative
/// to: relative, and never climbing out with `..`.
#[must_use]
pub fn is_inside_package(path: &str) -> bool {
    let p = Path::new(path);
    !p.is_absolute()
        && !path.starts_with('/')
        && !path.starts_with('\\')
        && p.components().all(|c| {
            matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
}

/// Reads a file straight into the `Arc` every user of it shares.
///
/// `std::fs::read` into a `Vec` and then `Arc::from` allocates the file twice
/// and copies it once, which for the 15 MB Material Symbols font was as long
/// as the read. The `Arc` is sized from the file, filled in place, and never
/// copied.
fn read_shared(path: &Path) -> std::io::Result<std::sync::Arc<[u8]>> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let len = usize::try_from(file.metadata()?.len())
        .map_err(|_| std::io::Error::other("the file is too large"))?;
    let mut bytes: std::sync::Arc<[u8]> = std::sync::Arc::from(vec![0u8; len]);
    let buffer = std::sync::Arc::get_mut(&mut bytes)
        .ok_or_else(|| std::io::Error::other("shared buffer already aliased"))?;
    file.read_exact(buffer)?;
    Ok(bytes)
}

/// Reads one `[assets.fonts]` entry's bytes and resolves the family name the
/// face carries (RFC-0034 §Reference "Asset side").
///
/// Both failures are errors that name the family *and* the path, because the
/// author wrote one and the filesystem knows the other, and a message with
/// only one of them makes them go looking. A missing font must never surface
/// as a square box or as silence: by the time text is painted, nobody
/// can tell a missing file from a font that simply looks like that.
fn load_font(family: &str, path: &str, project_root: &Path) -> Result<DeclaredFont, String> {
    let full = project_root.join(path);
    let unreadable = |e: std::io::Error| {
        format!(
            "byard.toml: [assets.fonts] `{family}` points at `{}`, which could not be read: {e}",
            full.display()
        )
    };
    let bytes = read_shared(&full).map_err(unreadable)?;
    let resolved = byard_core::text::family_name(&bytes).ok_or_else(|| {
        format!(
            "byard.toml: [assets.fonts] `{family}` points at `{}`, which is not a font file this build can read",
            full.display()
        )
    })?;
    Ok(DeclaredFont {
        path: path.to_string(),
        resolved: std::sync::Arc::from(resolved),
        bytes,
        icons: false,
        icons_include: Vec::new(),
    })
}

/// Parses one `[theme.typography]` entry: an inline table `{ size, family?,
/// weight?, tracking?, line_height? }`. `size` is required.
fn parse_typo_token(token: &str, value: &toml::Value) -> Result<TypoToken, String> {
    let tbl = value.as_table().ok_or_else(|| {
        format!("byard.toml: typography token `{token}` must be a table like `{{ size = 22, weight = \"regular\" }}`")
    })?;
    for key in tbl.keys() {
        if !matches!(
            key.as_str(),
            "size" | "family" | "weight" | "tracking" | "line_height"
        ) {
            return Err(format!(
                "byard.toml: typography token `{token}`: unknown field `{key}`"
            ));
        }
    }
    let size = tbl
        .get("size")
        .and_then(as_number)
        .ok_or_else(|| format!("byard.toml: typography token `{token}` needs a numeric `size`"))?;
    #[allow(clippy::cast_possible_truncation)]
    let size = size as f32;
    let family = tbl
        .get("family")
        .and_then(toml::Value::as_str)
        .map(str::to_string);
    let weight = match tbl.get("weight") {
        Some(v) => {
            let s = v.as_str().ok_or_else(|| {
                format!("byard.toml: typography token `{token}`: `weight` must be a string")
            })?;
            FontWeight::parse(s).ok_or_else(|| {
                format!("byard.toml: typography token `{token}`: unknown weight `{s}` (use thin/light/regular/medium/semibold/bold/black)")
            })?
        }
        None => FontWeight::Regular,
    };
    #[allow(clippy::cast_possible_truncation)]
    let tracking = tbl.get("tracking").and_then(as_number).unwrap_or(0.0) as f32;
    #[allow(clippy::cast_possible_truncation)]
    let line_height = tbl.get("line_height").and_then(as_number).map_or_else(
        || byard_core::text::TypeSpacing::default().line_px(size),
        |lh| lh as f32,
    );
    Ok(TypoToken {
        family,
        size,
        weight,
        tracking,
        line_height,
    })
}

/// Reads a TOML value as a number, accepting either a float or an integer
/// (TOML distinguishes `12` from `12.0`; a token radius/size may be written
/// either way).
fn as_number(value: &toml::Value) -> Option<f64> {
    #[allow(clippy::cast_precision_loss)]
    value
        .as_float()
        .or_else(|| value.as_integer().map(|i| i as f64))
}

/// Parses a `[dependencies]` table (RFC-0008 Pillar C). Every malformed entry
/// is an **error**, this table is never warn-and-ignore. `manifest` is the
/// file `deps` was read from, which an error names.
pub fn parse_dependencies(
    deps: &toml::Value,
    manifest: &Path,
) -> Result<Vec<Dependency>, ProjectError> {
    let table = deps
        .as_table()
        .ok_or_else(|| ProjectError::manifest(manifest, "`[dependencies]` must be a table"))?;

    let mut out = Vec::with_capacity(table.len());
    for (name, value) in table {
        out.push(
            parse_dependency(name, value)
                .map_err(|message| ProjectError::manifest(manifest, message))?,
        );
    }
    Ok(out)
}

/// A `{ registry = "…", version = "…" }` entry.
fn parse_registry_dependency(
    name: &str,
    registry: &toml::Value,
    spec: &toml::Table,
    services: Vec<String>,
) -> Result<Dependency, String> {
    let err = |msg: &str| format!("byard.toml: dependency `{name}`: {msg}");
    if ["path", "git", "rev", "tag"]
        .iter()
        .any(|k| spec.contains_key(*k))
    {
        return Err(err("`registry` cannot be combined with `path` or `git`"));
    }
    let registry = registry
        .as_str()
        .ok_or_else(|| err("`registry` must be a string"))?;
    let version = spec
        .get("version")
        .ok_or_else(|| err("a registry dependency needs a `version = \"…\"` requirement"))?
        .as_str()
        .ok_or_else(|| err("`version` must be a string"))?;
    let req = semver::VersionReq::parse(version).map_err(|e| {
        err(&format!(
            "`version = {version:?}` is not a version requirement ({e}); \
             write one like \"0.3\", \"^1.2\", \"~1.2.3\" or \">=1.0, <2.0\""
        ))
    })?;
    if req.comparators.iter().any(|c| !c.pre.is_empty()) {
        return Err(err(&format!(
            "`version = {version:?}` names a pre-release; pre-release versions are \
             never chosen, so this would resolve to a release instead"
        )));
    }
    Ok(Dependency {
        name: name.to_string(),
        source: DepSource::Registry {
            registry: RegistryLocation::parse(registry),
            version: version.to_string(),
        },
        services,
    })
}

fn parse_dependency(name: &str, value: &toml::Value) -> Result<Dependency, String> {
    let err = |msg: &str| format!("byard.toml: dependency `{name}`: {msg}");

    if value.as_str().is_some() {
        return Err(err(
            "a bare version string does not say which registry to use; \
             write `{ registry = \"…\", version = \"…\" }`, `{ git = \"…\", tag|rev = \"…\" }` \
             or `{ path = \"…\" }`",
        ));
    }
    let spec = value.as_table().ok_or_else(|| {
        err("must be a table like `{ path = \"…\" }` or `{ git = \"…\", tag = \"…\" }`")
    })?;

    for key in spec.keys() {
        if !matches!(
            key.as_str(),
            "path" | "git" | "rev" | "tag" | "registry" | "version" | "services"
        ) {
            return Err(err(&format!("unknown key `{key}`")));
        }
    }
    let services = crate::desktop::granted_by_line(spec, name)?;

    if let Some(registry) = spec.get("registry") {
        return parse_registry_dependency(name, registry, spec, services);
    }
    if spec.contains_key("version") {
        return Err(err("`version` only applies to `registry` sources"));
    }

    let path = spec.get("path").map(|v| {
        v.as_str()
            .map(PathBuf::from)
            .ok_or_else(|| err("`path` must be a string"))
    });
    let git = spec.get("git").map(|v| {
        v.as_str()
            .map(str::to_string)
            .ok_or_else(|| err("`git` must be a string"))
    });

    match (path, git) {
        (Some(_), Some(_)) => Err(err("`path` and `git` are mutually exclusive")),
        (Some(path), None) => {
            if spec.contains_key("rev") || spec.contains_key("tag") {
                return Err(err("`rev`/`tag` only apply to `git` sources"));
            }
            Ok(Dependency {
                name: name.to_string(),
                source: DepSource::Path(path?),
                services,
            })
        }
        (None, Some(url)) => {
            let rev = spec.get("rev").map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| err("`rev` must be a string"))
            });
            let tag = spec.get("tag").map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| err("`tag` must be a string"))
            });
            let reference = match (rev, tag) {
                (Some(_), Some(_)) => return Err(err("`rev` and `tag` are mutually exclusive")),
                (Some(rev), None) => GitRef::Rev(rev?),
                (None, Some(tag)) => GitRef::Tag(tag?),
                (None, None) => {
                    return Err(err(
                        "a git dependency must pin `rev = \"…\"` or `tag = \"…\"` (D-H: \
                         floating refs are not reproducible)",
                    ));
                }
            };
            Ok(Dependency {
                name: name.to_string(),
                source: DepSource::Git {
                    url: url?,
                    reference,
                },
                services,
            })
        }
        (None, None) => Err(err("needs a `path`, a `git` or a `registry` source")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deps(src: &str) -> Result<Vec<Dependency>, String> {
        let table: toml::Table = src.parse().unwrap();
        parse_dependencies(table.get("dependencies").unwrap(), Path::new("byard.toml"))
            .map_err(|e| e.to_string())
    }

    #[test]
    fn path_and_pinned_git_dependencies_parse() {
        let parsed = deps(
            "[dependencies]\n\
             local = { path = \"../kit\" }\n\
             mat = { git = \"https://example.com/mat\", tag = \"v1.0.0\" }\n\
             exact = { git = \"https://example.com/x\", rev = \"abc123\" }\n",
        )
        .unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].source, DepSource::Path(PathBuf::from("../kit")));
        assert!(matches!(
            &parsed[2].source,
            DepSource::Git { reference: GitRef::Rev(r), .. } if r == "abc123"
        ));
    }

    #[test]
    fn unpinned_git_is_an_error_not_a_warning() {
        let err =
            deps("[dependencies]\nmat = { git = \"https://example.com/mat\" }\n").unwrap_err();
        assert!(err.contains("rev") && err.contains("tag"), "{err}");
    }

    #[test]
    fn a_pre_release_version_requirement_is_a_manifest_error() {
        let deps: toml::Value =
            toml::from_str("w = { registry = \"https://r.example\", version = \"=1.2.3-alpha\" }")
                .unwrap();
        let err = parse_dependencies(&deps, Path::new("byard.toml")).unwrap_err();
        assert!(matches!(err, ProjectError::Manifest { .. }), "{err:?}");
        assert!(err.to_string().contains("pre-release"), "{err}");
    }

    #[test]
    fn bare_version_string_points_at_the_deferred_registry() {
        let err = deps("[dependencies]\nmat = \"1.0\"\n").unwrap_err();
        assert!(err.contains("registry"), "{err}");
    }

    #[test]
    fn unknown_dependency_key_is_an_error() {
        let err = deps("[dependencies]\nmat = { path = \"x\", branch = \"main\" }\n").unwrap_err();
        assert!(err.contains("unknown key `branch`"), "{err}");
    }

    #[test]
    fn path_plus_git_is_rejected() {
        let err =
            deps("[dependencies]\nmat = { path = \"x\", git = \"https://e.com\" }\n").unwrap_err();
        assert!(err.contains("mutually exclusive"), "{err}");
    }

    // ── RFC-0022: [theme] / [assets.fonts] parsing ────────────────────────

    fn theme_of(src: &str) -> Result<Theme, String> {
        let table: toml::Table = src.parse().unwrap();
        parse_theme(&table, &examples_root(), &[])
    }

    /// The examples directory, which is where the shipped font assets live.
    /// Font paths in these tests resolve against it, so they exercise the real
    /// files rather than a fixture nothing ships.
    fn examples_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../byard-cli/examples")
    }

    /// A package's theme, extended by a consumer (RFC-0008 pillar D): its
    /// font is registered under the package's name with the bytes read from
    /// the package, its typography points at that font rather than at a
    /// family of the same name the consumer might declare, and the
    /// consumer's own tokens still win.
    #[test]
    fn an_extended_package_theme_brings_its_fonts_scoped_to_it() {
        let dir = std::env::temp_dir().join(format!("byard-pkgtheme-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("kit/fonts")).unwrap();
        std::fs::create_dir_all(dir.join("kit/src")).unwrap();
        std::fs::create_dir_all(dir.join("app")).unwrap();
        std::fs::copy(
            examples_root().join("assets/fonts/SpaceGrotesk-Variable.ttf"),
            dir.join("kit/fonts/Display.ttf"),
        )
        .unwrap();
        std::fs::write(
            dir.join("kit/byard.toml"),
            "[package]\nname = \"brand\"\nversion = \"0.1.0\"\n\
             [assets.fonts]\nDisplay = \"fonts/Display.ttf\"\n\
             [theme.color.light]\nprimary = \"#123456\"\nsecondary = \"#654321\"\n\
             [theme.typography]\nheadline = { size = 30, family = \"Display\" }\n",
        )
        .unwrap();
        std::fs::write(dir.join("kit/src/a.byd"), "View A() { Box {} }\n").unwrap();
        std::fs::write(dir.join("app/main.byd"), "View Main() { Box {} }\n").unwrap();
        std::fs::write(
            dir.join("app/byard.toml"),
            "[project]\nname = \"app\"\nentry = \"main.byd\"\n\
             [dependencies]\nkit = { path = \"../kit\" }\n\
             [theme]\nextends = \"kit\"\n\
             [theme.color.light]\nprimary = \"#ABCDEF\"\n",
        )
        .unwrap();

        let theme = Manifest::discover(Some(&dir.join("app"))).unwrap().theme;
        let font = theme
            .font("brand/Display")
            .expect("registered under the package name");
        assert!(!font.bytes.is_empty());
        assert_eq!(
            theme
                .typo("headline")
                .and_then(|t| t.family.clone())
                .as_deref(),
            Some("brand/Display"),
            "the package's typography names the package's font"
        );
        assert_eq!(
            theme.color("secondary", false),
            Some(0x0065_4321),
            "from the package"
        );
        assert_eq!(
            theme.color("primary", false),
            Some(0x00AB_CDEF),
            "the project wins"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn theme_colors_map_snake_to_camel_and_layer_on_base() {
        let theme = theme_of(
            "[theme]\nname = \"demo\"\n\
             [theme.color.light]\nprimary = \"#6750A4\"\nprimary_container = \"#EADDFF\"\n\
             [theme.color.dark]\nprimary = \"#D0BCFF\"\n",
        )
        .unwrap();
        assert_eq!(theme.name, "demo");
        assert_eq!(theme.color("primary", false), Some(0x0067_50A4));
        assert_eq!(theme.color("primaryContainer", false), Some(0x00EA_DDFF));
        assert_eq!(theme.color("primary", true), Some(0x00D0_BCFF));
        // An untouched base token still resolves (layering, not replacement).
        assert!(theme.color("onSurface", false).is_some());
    }

    #[test]
    fn malformed_theme_color_is_an_error_not_a_drop() {
        let err = theme_of("[theme.color.light]\nprimary = \"not-a-hex\"\n").unwrap_err();
        assert!(err.contains("primary") && err.contains("hex"), "{err}");
    }

    #[test]
    fn typography_token_parses_size_weight_and_defaults() {
        let theme = theme_of(
            "[theme.typography]\n\
             title_large = { size = 22, weight = \"medium\", tracking = 0.1 }\n",
        )
        .unwrap();
        let tok = theme.typo("titleLarge").unwrap();
        assert!((tok.size - 22.0).abs() < f32::EPSILON);
        assert_eq!(tok.weight, FontWeight::Medium);
        assert!((tok.tracking - 0.1).abs() < 1e-6);
        // Unset, a line is 1.2 times its size, as for a text with no style.
        assert!((tok.line_height - 26.4).abs() < 1e-4);
    }

    #[test]
    fn typography_without_size_is_an_error() {
        let err =
            theme_of("[theme.typography]\ntitle_large = { weight = \"regular\" }\n").unwrap_err();
        assert!(err.contains("size"), "{err}");
    }

    #[test]
    fn typography_unknown_weight_is_an_error() {
        let err = theme_of("[theme.typography]\ntitle_large = { size = 22, weight = \"ultra\" }\n")
            .unwrap_err();
        assert!(err.contains("weight") && err.contains("ultra"), "{err}");
    }

    /// `[theme] scheme` picks the scheme an app starts in; absent is light,
    /// and anything but the two names is an error rather than a guess.
    #[test]
    fn a_theme_can_start_dark() {
        assert!(!theme_of("[theme]\nname = \"x\"\n").unwrap().active_dark);
        assert!(
            theme_of("[theme]\nscheme = \"dark\"\n")
                .unwrap()
                .active_dark
        );
        assert!(
            !theme_of("[theme]\nscheme = \"light\"\n")
                .unwrap()
                .active_dark
        );
        let system = theme_of("[theme]\nscheme = \"system\"\n").unwrap();
        assert!(
            system.follows_system && !system.active_dark,
            "starts light, follows"
        );
        let err = theme_of("[theme]\nscheme = \"night\"\n").unwrap_err();
        assert!(err.contains("scheme"), "{err}");
    }

    /// A directory of its own for a test that writes files.
    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("byard-seed-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn theme_in(dir: &Path, src: &str) -> Result<Theme, String> {
        let table: toml::Table = src.parse().unwrap();
        parse_theme(&table, dir, &[])
    }

    /// `seed = { image = "…" }` (RFC-0022 §5): the image's dominant colour is
    /// the seed, so a one-colour image derives exactly what that colour as a
    /// hex seed does, and an explicit token still wins.
    #[test]
    fn an_image_seed_derives_what_its_colour_would() {
        let dir = scratch("solid");
        image::RgbaImage::from_pixel(32, 32, image::Rgba([0x1E, 0x8E, 0x3E, 255]))
            .save(dir.join("brand.png"))
            .unwrap();
        let from_image = theme_in(&dir, "[theme]\nseed = { image = \"brand.png\" }\n").unwrap();
        let from_hex = theme_in(&dir, "[theme]\nseed = \"#1E8E3E\"\n").unwrap();
        for dark in [false, true] {
            for role in ["primary", "onPrimary", "tertiary", "surface"] {
                assert_eq!(
                    from_image.color(role, dark),
                    from_hex.color(role, dark),
                    "{role}"
                );
            }
        }
        let pinned = theme_in(
            &dir,
            "[theme]\nseed = { image = \"brand.png\" }\n[theme.color.light]\nprimary = \"#123456\"\n",
        )
        .unwrap();
        assert_eq!(pinned.color("primary", false), Some(0x12_3456));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A seed image that is not there, or is not an image, is an error that
    /// names it, not a theme quietly left grey.
    #[test]
    fn a_missing_or_broken_seed_image_is_named() {
        let dir = scratch("broken");
        std::fs::write(dir.join("notes.png"), b"not a picture").unwrap();
        for (file, says) in [
            ("gone.png", "could not be read"),
            ("notes.png", "not a PNG or JPEG"),
        ] {
            let err =
                theme_in(&dir, &format!("[theme]\nseed = {{ image = \"{file}\" }}\n")).unwrap_err();
            assert!(err.contains(file) && err.contains(says), "{err}");
        }
        let err = theme_in(&dir, "[theme]\nseed = { picture = \"x.png\" }\n").unwrap_err();
        assert!(err.contains("`image`"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `[theme] transition = <ms>` sets how long a scheme flip cross-fades
    /// (RFC-0016); absent is the cut.
    #[test]
    fn a_theme_transition_parses_and_defaults_to_the_cut() {
        assert_eq!(
            theme_of("[theme]\nname = \"x\"\n").unwrap().transition_ms,
            0
        );
        assert_eq!(
            theme_of("[theme]\ntransition = 250\n")
                .unwrap()
                .transition_ms,
            250
        );
        let err = theme_of("[theme]\ntransition = \"slow\"\n").unwrap_err();
        assert!(
            err.contains("transition") && err.contains("milliseconds"),
            "{err}"
        );
    }

    /// `[theme] seed` derives the palette, both schemes, and an explicit
    /// `[theme.color.*]` token still wins over the derived one.
    #[test]
    fn a_seed_derives_both_schemes_and_explicit_tokens_win() {
        let base = theme_of("[theme]\nname = \"x\"\n").unwrap();
        let seeded = theme_of("[theme]\nseed = \"#1E8E3E\"\n").unwrap();
        for dark in [false, true] {
            assert_ne!(
                seeded.color("primary", dark),
                base.color("primary", dark),
                "dark={dark}"
            );
        }
        assert_ne!(
            seeded.color("primary", false),
            seeded.color("primary", true)
        );
        let overridden =
            theme_of("[theme]\nseed = \"#1E8E3E\"\n[theme.color.light]\nprimary = \"#123456\"\n")
                .unwrap();
        assert_eq!(overridden.color("primary", false), Some(0x12_3456));
        assert_eq!(
            overridden.color("onPrimary", false),
            seeded.color("onPrimary", false)
        );
        let err = theme_of("[theme]\nseed = 12\n").unwrap_err();
        assert!(err.contains("seed"), "{err}");
    }

    /// `[theme.breakpoints]` declares named widths for responsive variants
    /// (RFC-0016), canonicalised like every other token table.
    #[test]
    fn breakpoints_parse_and_canonicalize() {
        let theme = theme_of("[theme.breakpoints]\nmd = 600\nextra_wide = 1440.5\n").unwrap();
        assert_eq!(theme.breakpoint("md"), Some(600.0));
        assert_eq!(theme.breakpoint("extraWide"), Some(1440.5));
        assert_eq!(theme.breakpoint("lg"), None);
    }

    /// A breakpoint that is not a number is an error: read as anything else, it
    /// would make every block that names it silently never apply.
    #[test]
    fn a_breakpoint_that_is_not_a_number_is_an_error() {
        let err = theme_of("[theme.breakpoints]\nmd = \"wide\"\n").unwrap_err();
        assert!(
            err.contains("md") && err.contains("logical pixels"),
            "{err}"
        );
    }

    #[test]
    fn shape_tokens_parse_and_canonicalize() {
        use byard_compiler::interp::theme::ShapeToken;
        let theme = theme_of("[theme.shape]\ncorner_lg = 16\ncorner_xl = 28\n").unwrap();
        assert_eq!(theme.shape("cornerLg"), Some(ShapeToken::Uniform(16.0)));
        assert_eq!(theme.shape("cornerXl"), Some(ShapeToken::Uniform(28.0)));
    }

    /// A shape token can give each corner its own radius, top left first and
    /// clockwise, so a shape that mixes round and sharp corners is a token too.
    #[test]
    fn a_shape_token_can_name_four_corners() {
        use byard_compiler::interp::theme::ShapeToken;
        let theme =
            theme_of("[theme.shape]\nshape_ticket = [16, 16, 0, 16]\nleaf = [28, 0, 28.5, 0]\n")
                .unwrap();
        assert_eq!(
            theme.shape("shapeTicket"),
            Some(ShapeToken::Corners([16.0, 16.0, 0.0, 16.0]))
        );
        assert_eq!(
            theme.shape("leaf"),
            Some(ShapeToken::Corners([28.0, 0.0, 28.5, 0.0]))
        );
    }

    /// Three corners, a word, or a negative radius is an error that shows both
    /// forms, not a shape that silently draws square.
    #[test]
    fn a_shape_token_that_is_not_one_radius_or_four_is_an_error() {
        for bad in [
            "ticket = [16, 16, 0]",
            "ticket = [16, 16, 0, \"round\"]",
            "ticket = \"16\"",
            "ticket = -4",
            "ticket = [16, 16, -1, 16]",
        ] {
            let err = theme_of(&format!("[theme.shape]\n{bad}\n")).unwrap_err();
            assert!(
                err.contains("`ticket`") && err.contains("[16, 16, 0, 16]"),
                "{bad}: {err}"
            );
        }
    }

    /// `[theme.motion]` declares springs and durations (RFC-0053): a spring by
    /// its damping ratio (Material's) or its damping coefficient (the engine's),
    /// a duration in whole milliseconds, each named for its kind.
    #[test]
    fn motion_tokens_parse_and_name_themselves_by_kind() {
        use byard_compiler::interp::theme::{MotionToken, spring_damping};
        let theme = theme_of(
            "[theme.motion]\n\
             spatial_fast = { stiffness = 700, damping_ratio = 0.5 }\n\
             snappy = { stiffness = 300, damping = 24 }\n\
             short_2 = 120\n",
        )
        .unwrap();
        assert_eq!(
            theme.motion("springSpatialFast"),
            Some(MotionToken::Spring {
                stiffness: 700.0,
                damping: spring_damping(700.0, 0.5)
            }),
            "the project retunes a base spring"
        );
        assert_eq!(
            theme.motion("springSnappy"),
            Some(MotionToken::Spring {
                stiffness: 300.0,
                damping: 24.0
            })
        );
        assert_eq!(
            theme.motion("durationShort2"),
            Some(MotionToken::Duration(120))
        );
        assert_eq!(
            theme.motion("springSpatialSlow"),
            Theme::byard_base().motion("springSpatialSlow"),
            "what it does not redeclare stays the base's"
        );
    }

    #[test]
    fn a_motion_entry_that_is_wrong_says_how() {
        let err = |toml: &str| theme_of(&format!("[theme.motion]\n{toml}\n")).unwrap_err();
        let e = err("a = \"fast\"");
        assert!(e.contains("motion `a`") && e.contains("spring"), "{e}");
        let e = err("a = 1.5");
        assert!(e.contains("motion `a`") && e.contains("whole"), "{e}");
        let e = err("a = -4");
        assert!(
            e.contains("motion `a`") && e.contains("milliseconds"),
            "{e}"
        );
        let e = err("a = { damping_ratio = 0.5 }");
        assert!(e.contains("`stiffness`"), "{e}");
        let e = err("a = { stiffness = 200 }");
        assert!(e.contains("damping_ratio"), "{e}");
        let e = err("a = { stiffness = 200, damping_ratio = 0.5, damping = 10 }");
        assert!(e.contains("both"), "{e}");
        let e = err("a = { stiffness = 0, damping_ratio = 0.5 }");
        assert!(e.contains("stiffness"), "{e}");
        let e = err("a = { stiffness = 200, damping_ratio = 0 }");
        assert!(e.contains("damping_ratio"), "{e}");
        let e = err("a = { stiffness = 200, dampening = 0.5 }");
        assert!(
            e.contains("unknown key `dampening`") && e.contains("damping"),
            "{e}"
        );
    }

    /// A package's springs come in with `extends`, and the project's own win.
    #[test]
    fn an_extended_package_theme_brings_its_motion() {
        use byard_compiler::interp::theme::{MotionToken, spring_damping};
        let dir = std::env::temp_dir().join(format!("byard-pkgmotion-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("kit/src")).unwrap();
        std::fs::create_dir_all(dir.join("app")).unwrap();
        std::fs::write(
            dir.join("kit/byard.toml"),
            "[package]\nname = \"kit\"\nversion = \"0.1.0\"\n\
             [theme.motion]\nplayful = { stiffness = 250, damping_ratio = 0.4 }\n\
             lazy = { stiffness = 50, damping_ratio = 1.0 }\nbeat = 640\n",
        )
        .unwrap();
        std::fs::write(dir.join("kit/src/a.byd"), "View A() { Box {} }\n").unwrap();
        std::fs::write(dir.join("app/main.byd"), "View Main() { Box {} }\n").unwrap();
        let app = |theme: &str| {
            std::fs::write(
                dir.join("app/byard.toml"),
                format!(
                    "[project]\nname = \"app\"\nentry = \"main.byd\"\n\
                     [dependencies]\nkit = {{ path = \"../kit\" }}\n{theme}"
                ),
            )
            .unwrap();
            Manifest::discover(Some(&dir.join("app"))).unwrap().theme
        };
        let extended = app(
            "[theme]\nextends = \"kit\"\n[theme.motion]\nlazy = { stiffness = 60, damping = 14 }\n",
        );
        assert_eq!(
            extended.motion("springPlayful"),
            Some(MotionToken::Spring {
                stiffness: 250.0,
                damping: spring_damping(250.0, 0.4)
            }),
            "from the package"
        );
        assert_eq!(
            extended.motion("durationBeat"),
            Some(MotionToken::Duration(640))
        );
        assert_eq!(
            extended.motion("springLazy"),
            Some(MotionToken::Spring {
                stiffness: 60.0,
                damping: 14.0
            }),
            "the project wins"
        );
        assert!(
            extended.motion("springSpatialFast").is_some(),
            "and the base stays"
        );
        // Without `extends` the package's springs are not taken, and the theme
        // knows which package would have supplied them.
        let plain = app("");
        assert_eq!(plain.motion("springPlayful"), None);
        assert_eq!(plain.unapplied_token_owner("springPlayful"), Some("kit"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn font_assets_register_families() {
        let theme =
            theme_of("[assets.fonts]\ndisplay = \"assets/fonts/SpaceGrotesk-Variable.ttf\"\n")
                .unwrap();
        assert!(theme.has_font("display"));
        assert!(!theme.has_font("sfpro"));
    }

    /// RFC-0054: the table form declares an icon font and the names the
    /// program builds at run time.
    #[test]
    fn a_font_can_be_declared_as_an_icon_font() {
        let theme = theme_of(
            "[assets.fonts]\nsymbols = { path = \"assets/fonts/ByardIcons.ttf\", icons = true, \
             icons_include = [\"home\"] }\nbody = \"assets/fonts/Manrope-Variable.ttf\"\n",
        )
        .unwrap();
        let symbols = theme.font("symbols").unwrap();
        assert!(symbols.icons);
        assert_eq!(symbols.icons_include, ["home"]);
        assert!(
            !theme.font("body").unwrap().icons,
            "the string form is not an icon font"
        );
    }

    #[test]
    fn a_misdeclared_icon_font_says_what_is_wrong() {
        let err = theme_of(
            "[assets.fonts]\ns = { path = \"assets/fonts/ByardIcons.ttf\", icon = true }\n",
        )
        .unwrap_err();
        assert!(err.contains("unknown key `icon`"), "{err}");
        let err = theme_of(
            "[assets.fonts]\ns = { path = \"assets/fonts/ByardIcons.ttf\", icons_include = [\"a\"] }\n",
        )
        .unwrap_err();
        assert!(err.contains("add `icons = true`"), "{err}");
        let err = theme_of("[assets.fonts]\ns = { icons = true }\n").unwrap_err();
        assert!(err.contains("needs a `path`"), "{err}");
        let err = theme_of("[assets.fonts]\ns = 3\n").unwrap_err();
        assert!(err.contains("string path"), "{err}");
    }

    /// The bytes are loaded, not merely named, and the family name shaping
    /// will match on is resolved from them (RFC-0034).
    ///
    /// The declared name and the resolved one differ here on purpose: that
    /// difference is the reason the record carries both, and a loader that
    /// kept only the manifest's spelling would shape against a family no font
    /// answers to.
    #[test]
    fn a_declared_family_is_loaded_and_resolved() {
        let theme =
            theme_of("[assets.fonts]\ndisplay = \"assets/fonts/SpaceGrotesk-Variable.ttf\"\n")
                .unwrap();
        let font = theme.font("display").expect("declared");
        assert_eq!(font.resolved.as_ref(), "Space Grotesk");
        assert!(!font.bytes.is_empty(), "the bytes were actually read");
    }

    /// A font file that is not there is a diagnostic naming the family and the
    /// path. By paint time nobody can tell a missing file from a
    /// typeface that simply looks like that.
    #[test]
    fn a_missing_font_file_names_the_family_and_the_path() {
        let err = theme_of("[assets.fonts]\ndisplay = \"assets/fonts/NotHere.ttf\"\n").unwrap_err();
        assert!(err.contains("display"), "{err}");
        assert!(err.contains("NotHere.ttf"), "{err}");
    }

    /// And a file that is there but is not a font is the same kind of
    /// diagnostic, for the same reason.
    #[test]
    fn a_file_that_is_not_a_font_is_a_diagnostic() {
        let err = theme_of("[assets.fonts]\ndisplay = \"assets/fonts/README.md\"\n").unwrap_err();
        assert!(err.contains("display"), "{err}");
        assert!(err.contains("not a font file"), "{err}");
    }

    // ── RFC-0029: the [http] table ────────────────────────────────────────

    fn http_of(src: &str) -> Result<HttpConfig, String> {
        parse_http(&src.parse::<toml::Table>().unwrap())
    }

    #[test]
    fn http_base_url_is_optional_and_read_without_its_trailing_slash() {
        assert_eq!(
            http_of("[project]\nname = \"a\"\n"),
            Ok(HttpConfig::default())
        );
        assert_eq!(
            http_of("[http]\nbase_url = \"https://api.example.com/\"\n").map(|h| h.base_url),
            Ok(Some("https://api.example.com".to_string()))
        );
    }

    #[test]
    fn http_hosts_are_named_origins_in_declaration_order() {
        let http = http_of(
            "[http]\nbase_url = \"https://api.example.com\"\n\
             [http.hosts]\nair = \"https://air.example.com/\"\nmaps-2 = \"http://127.0.0.1:9\"\n",
        )
        .unwrap();
        assert_eq!(
            http.hosts,
            [
                ("air".to_string(), "https://air.example.com".to_string()),
                ("maps-2".to_string(), "http://127.0.0.1:9".to_string()),
            ]
        );
    }

    #[test]
    fn a_host_needs_a_plain_name_and_an_http_origin() {
        for (src, says) in [
            ("[http.hosts]\nAir = \"https://a.com\"\n", "not a host name"),
            (
                "[http.hosts]\nhttps = \"https://a.com\"\n",
                "not a host name",
            ),
            ("[http.hosts]\nair = \"a.com\"\n", "must start with"),
            ("[http]\nhosts = 3\n", "must be a table"),
        ] {
            let err = http_of(src).unwrap_err();
            assert!(err.contains(says), "{src}: {err}");
        }
    }

    #[test]
    fn http_base_url_must_be_an_http_origin() {
        let err = http_of("[http]\nbase_url = \"api.example.com\"\n").unwrap_err();
        assert!(err.contains("must start with"), "{err}");
        let err = http_of("[http]\nbase = \"https://a.com\"\n").unwrap_err();
        assert!(err.contains("unknown key `base`"), "{err}");
    }

    // ── RFC-0030 §V2: the [dev] table ─────────────────────────────────────

    fn dev_of(src: &str) -> Result<DevConfig, String> {
        let table: toml::Table = src.parse().unwrap();
        parse_dev(&table)
    }

    #[test]
    fn an_absent_dev_table_changes_nothing() {
        // A manifest written before `[dev]` existed must keep working, and the
        // budget must stay "ask the display" rather than becoming a number.
        let dev = dev_of("[project]\nname = \"x\"\n").unwrap();
        assert_eq!(dev, DevConfig::default());
        assert_eq!(dev.frame_budget_ns, None);
        assert!(dev.statusline);
        assert!(!dev.hud);
    }

    #[test]
    fn frame_budget_parses_every_unit_it_documents() {
        let ns = |src: &str| dev_of(src).unwrap().frame_budget_ns.unwrap();
        assert_eq!(ns("[dev]\nframe_budget = \"8ms\"\n"), 8_000_000);
        assert_eq!(ns("[dev]\nframe_budget = \"16.7ms\"\n"), 16_700_000);
        assert_eq!(ns("[dev]\nframe_budget = \"8300us\"\n"), 8_300_000);
        assert_eq!(ns("[dev]\nframe_budget = \"0.008s\"\n"), 8_000_000);
        assert_eq!(ns("[dev]\nframe_budget = \"500000ns\"\n"), 500_000);
    }

    #[test]
    fn a_misspelt_dev_key_is_an_error_not_a_shrug() {
        // The one place the forward-compatible warn-and-ignore policy would do
        // real harm: a developer who wrote `frame_bugdet` and had it silently
        // dropped is staring at bars drawn against a budget they believe they
        // changed.
        let err = dev_of("[dev]\nframe_bugdet = \"8ms\"\n").unwrap_err();
        assert!(err.contains("frame_bugdet"), "{err}");

        let err = dev_of("[dev]\nframe_budget = \"soon\"\n").unwrap_err();
        assert!(err.contains("duration"), "{err}");

        let err = dev_of("[dev]\nframe_budget = 8\n").unwrap_err();
        assert!(err.contains("string"), "{err}");

        let err = dev_of("[dev]\nstatusline = \"yes\"\n").unwrap_err();
        assert!(err.contains("boolean"), "{err}");
    }

    #[test]
    fn a_zero_or_negative_budget_is_rejected() {
        // Zero would make every bar full and every frame 100 % over budget,
        // which is a readout that is wrong rather than merely unhelpful.
        assert!(parse_duration_ns("0ms").is_none());
        assert!(parse_duration_ns("-8ms").is_none());
        assert!(parse_duration_ns("8").is_none());
        assert!(parse_duration_ns("").is_none());
    }

    #[test]
    fn dev_flags_round_trip() {
        let dev = dev_of("[dev]\nhud = true\nstatusline = false\n").unwrap();
        assert!(dev.hud);
        assert!(!dev.statusline);
    }

    #[test]
    fn no_theme_section_yields_byard_base() {
        let theme = theme_of("[project]\nname = \"x\"\n").unwrap();
        assert_eq!(theme.name, "byard-base");
        assert!(theme.color("primary", false).is_some());
    }
    fn native_views_of(src: &str) -> Result<Vec<ViewDeclaration>, String> {
        parse_native_views(&src.parse::<toml::Table>().unwrap())
    }

    #[test]
    fn native_views_are_read_with_their_property_types() {
        let views = native_views_of(
            "[native_views.Map]\nlat = \"float\"\npin = \"color\"\n\
             zoom = { type = \"float\", layout = true }\n",
        )
        .unwrap();
        let [map] = views.as_slice() else {
            panic!("{views:?}");
        };
        assert_eq!(map.name, "Map");
        let props: Vec<(&str, bool)> = map
            .props
            .iter()
            .map(|p| (p.name.as_str(), p.layout))
            .collect();
        assert_eq!(props, [("lat", false), ("pin", false), ("zoom", true)]);
        assert_eq!(
            map.props[1].ty,
            byard_core::render::registry::NativePropType::Color
        );
    }

    #[test]
    fn platform_views_are_read_from_their_own_table() {
        let table = "[platform_views.WebView]\nurl = \"str\"\nescape = \"bool\"\n"
            .parse::<toml::Table>()
            .unwrap();
        let views = parse_platform_views(&table).unwrap();
        let [web] = views.as_slice() else {
            panic!("{views:?}");
        };
        assert_eq!(web.name, "WebView");
        let props: Vec<&str> = web.props.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(props, ["url", "escape"]);
        // A manifest with none has none, and does not read the other table.
        assert_eq!(
            parse_platform_views(&"[native_views.Map]\nlat = \"float\"\n".parse().unwrap())
                .unwrap()
                .len(),
            0
        );
        let err = parse_platform_views(&"[platform_views.web]\n".parse().unwrap()).unwrap_err();
        assert!(err.contains("[platform_views]"), "{err}");
    }

    #[test]
    fn a_native_view_declaration_that_is_wrong_says_how() {
        for (src, says) in [
            (
                "[native_views.Map]\nlat = \"number\"\n",
                "unknown type `number`",
            ),
            ("[native_views.map]\nlat = \"float\"\n", "capital"),
            ("[native_views.Map]\nlat = 3\n", "is a type name"),
            (
                "[native_views.Map]\nlat = { type = \"float\", relayout = true }\n",
                "unknown key `relayout`",
            ),
            ("native_views = 3\n", "table of elements"),
        ] {
            let err = native_views_of(src).unwrap_err();
            assert!(err.contains(says), "{src}: {err}");
        }
    }

    #[test]
    fn native_view_commands_are_read_with_their_types() {
        let views = native_views_of(
            "[native_views.WebView]\nurl = \"str\"\n\
             [native_views.WebView.commands]\n\
             goBack = { returns = \"bool\" }\n\
             find = { args = [\"str\"], returns = \"int\" }\n\
             reset = {}\n\
             stop = { returns = \"unit\" }\n",
        )
        .unwrap();
        let [web] = views.as_slice() else {
            panic!("{views:?}");
        };
        assert_eq!(web.props.len(), 1);
        let names: Vec<&str> = web.commands.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["goBack", "find", "reset", "stop"]);
        let find = &web.commands[1];
        assert_eq!(
            find.args,
            [byard_core::render::registry::NativePropType::Str]
        );
        assert_eq!(
            find.returns,
            Some(byard_core::render::registry::NativePropType::Int)
        );
        assert_eq!(web.commands[2].returns, None, "`{{}}` returns nothing");
        assert_eq!(web.commands[3].returns, None, "`unit` returns nothing");
    }

    #[test]
    fn platform_view_commands_are_read_and_non_unit_returns_are_refused() {
        let views = parse_platform_views(
            &"[platform_views.WebView]\nurl = \"str\"\n\
              [platform_views.WebView.commands]\n\
              goBack = {}\n\
              find = { args = [\"str\"] }\n\
              reload = { returns = \"unit\" }\n"
                .parse::<toml::Table>()
                .unwrap(),
        )
        .unwrap();
        let [web] = views.as_slice() else {
            panic!("{views:?}");
        };
        let names: Vec<&str> = web.commands.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["goBack", "find", "reload"]);
        assert_eq!(
            web.commands[1].args,
            [byard_core::render::registry::NativePropType::Str]
        );
        assert_eq!(web.commands[1].returns, None);

        let err = parse_platform_views(
            &"[platform_views.WebView.commands]\n\
              goBack = { returns = \"bool\" }\n"
                .parse::<toml::Table>()
                .unwrap(),
        )
        .unwrap_err();
        assert!(err.contains("answers nothing"), "{err}");
    }

    #[test]
    fn a_command_declaration_that_is_wrong_says_how() {
        for (src, says) in [
            ("[native_views.Map.commands]\nflyTo = 3\n", "returns"),
            (
                "[native_views.Map.commands]\nflyTo = { args = [\"number\"] }\n",
                "unknown argument type `number`",
            ),
            (
                "[native_views.Map.commands]\nflyTo = { returning = \"bool\" }\n",
                "unknown key `returning`",
            ),
            (
                "[native_views.Map.commands]\nflyTo = { returns = \"number\" }\n",
                "unknown return type `number`",
            ),
            (
                "[native_views.Map.commands]\nflyTo = { args = \"float\" }\n",
                "args` is a list",
            ),
        ] {
            let err = native_views_of(src).unwrap_err();
            assert!(err.contains(says), "{src}: {err}");
        }
    }

    /// A project in a fresh directory with `extra` in its `[project]`.
    fn project_with(name: &str, extra: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("byard-icon-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("byard.toml"),
            format!("[project]\nname = \"x\"\nentry = \"main.byd\"\n{extra}\n"),
        )
        .unwrap();
        std::fs::write(dir.join("main.byd"), "View Main() { Text(\"x\") }").unwrap();
        for (file, bytes) in files {
            std::fs::write(dir.join(file), bytes).unwrap();
        }
        dir
    }

    #[test]
    fn the_entry_and_its_directory_are_named_from_the_root() {
        let flat = project_with("flat-entry", "", &[]);
        let manifest = Manifest::discover(Some(&flat)).unwrap();
        assert_eq!(manifest.entry_from_root(), "main.byd");
        assert_eq!(manifest.source_dir(), "");

        let nested = std::env::temp_dir().join(format!("byard-src-entry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&nested);
        std::fs::create_dir_all(nested.join("src")).unwrap();
        std::fs::write(
            nested.join("byard.toml"),
            "[project]\nname = \"x\"\nentry = \"src/main.byd\"\n",
        )
        .unwrap();
        std::fs::write(nested.join("src/main.byd"), "View Main() { Text(\"x\") }").unwrap();
        let manifest = Manifest::discover(Some(&nested)).unwrap();
        assert_eq!(manifest.entry_from_root(), "src/main.byd");
        assert_eq!(manifest.source_dir(), "src");
        std::fs::remove_dir_all(&nested).unwrap();
        std::fs::remove_dir_all(&flat).unwrap();
    }

    #[test]
    fn a_project_names_its_icon() {
        let dir = project_with("ok", "icon = \"icon.png\"", &[("icon.png", b"png")]);
        let manifest = Manifest::discover(Some(&dir)).unwrap();
        let icon = manifest.icon.expect("an icon");
        assert!(
            icon.ends_with("icon.png") && icon.is_file(),
            "{}",
            icon.display()
        );
        let none = project_with("none", "", &[]);
        assert_eq!(Manifest::discover(Some(&none)).unwrap().icon, None);
    }

    #[test]
    fn an_icon_that_is_not_there_or_not_a_path_is_an_error() {
        let missing = project_with("missing", "icon = \"nope.png\"", &[]);
        let err = Manifest::discover(Some(&missing))
            .err()
            .unwrap()
            .to_string();
        assert!(
            err.contains("nope.png") && err.contains("not there"),
            "{err}"
        );
        let number = project_with("number", "icon = 3", &[]);
        let err = Manifest::discover(Some(&number)).err().unwrap().to_string();
        assert!(err.contains("is a path"), "{err}");
    }

    #[test]
    fn the_bundle_table_names_the_packaged_app() {
        let dir = project_with(
            "bundle",
            "[bundle]\nname = \"X App\"\nid = \"com.example.x-app\"\nversion = \"1.2.0\"",
            &[],
        );
        let bundle = Manifest::discover(Some(&dir)).unwrap().bundle;
        assert_eq!(bundle.name.as_deref(), Some("X App"));
        assert_eq!(bundle.id.as_deref(), Some("com.example.x-app"));
        assert_eq!(bundle.version.as_deref(), Some("1.2.0"));
        let none = project_with("no-bundle", "", &[]);
        assert_eq!(
            Manifest::discover(Some(&none)).unwrap().bundle,
            BundleConfig::default()
        );
    }

    #[test]
    fn the_bundle_table_names_a_linux_listing() {
        let dir = project_with(
            "bundle-listing",
            "[bundle]\ncategories = [\"Utility\", \"Weather\"]\n\
             summary = \"Weather with a map\"\nlicense = \"MIT OR Apache-2.0\"",
            &[],
        );
        let bundle = Manifest::discover(Some(&dir)).unwrap().bundle;
        assert_eq!(bundle.categories, ["Utility", "Weather"]);
        assert_eq!(bundle.summary.as_deref(), Some("Weather with a map"));
        assert_eq!(bundle.license.as_deref(), Some("MIT OR Apache-2.0"));
    }

    #[test]
    fn a_bundle_homepage_is_a_web_address() {
        let dir = project_with(
            "homepage",
            "[bundle]\nhomepage = \"https://example.com/weather\"",
            &[],
        );
        let bundle = Manifest::discover(Some(&dir)).unwrap().bundle;
        assert_eq!(
            bundle.homepage.as_deref(),
            Some("https://example.com/weather")
        );
        for bad in [
            "example.com",
            "https://",
            "ftp://example.com",
            "https://exa mple.com",
            "",
        ] {
            let dir = project_with(
                "bad-homepage",
                &format!("[bundle]\nhomepage = \"{bad}\""),
                &[],
            );
            let err = Manifest::discover(Some(&dir)).err().unwrap().to_string();
            assert!(err.contains("not a web address"), "{bad}: {err}");
        }
    }

    #[test]
    fn a_bundle_listing_that_is_malformed_is_an_error() {
        for (bad, key) in [
            ("categories = \"Utility\"", "categories"),
            ("categories = [\"Utility\", 3]", "categories"),
            ("categories = [\"\"]", "categories"),
            ("summary = \"\"", "summary"),
            ("license = \"  \"", "license"),
            ("license = 4", "license"),
        ] {
            let dir = project_with("bad-listing", &format!("[bundle]\n{bad}"), &[]);
            let err = Manifest::discover(Some(&dir)).err().unwrap().to_string();
            assert!(err.contains(key), "{bad}: {err}");
        }
    }

    #[test]
    fn a_bundle_id_that_is_not_reverse_dns_is_an_error() {
        for bad in ["weather", "com..x", "com.ex ample", ".com.x"] {
            let dir = project_with("bad-id", &format!("[bundle]\nid = \"{bad}\""), &[]);
            let err = Manifest::discover(Some(&dir)).err().unwrap().to_string();
            assert!(err.contains("reverse-DNS"), "{bad}: {err}");
        }
        let dir = project_with("bad-key", "[bundle]\ncolour = \"red\"", &[]);
        let err = Manifest::discover(Some(&dir)).err().unwrap().to_string();
        assert!(err.contains("unknown key `colour`"), "{err}");
    }

    #[test]
    fn the_bundle_table_names_the_schemes_and_file_types_it_handles() {
        let dir = project_with(
            "bundle-handlers",
            "[bundle.url_schemes]\nschemes = [\"MyApp\", \"mailto\"]\ndefault_browser = true\n\
             \n[bundle.file_types.html]\nextensions = [\".HTML\", \"htm\"]\nmime = \"text/html\"\n\
             role = \"editor\"\n\
             \n[bundle.file_types.text]\nextensions = [\"txt\"]\n",
            &[],
        );
        let bundle = Manifest::discover(Some(&dir)).unwrap().bundle;
        assert_eq!(bundle.url_schemes.schemes, ["myapp", "mailto"]);
        assert!(bundle.url_schemes.default_browser);
        assert_eq!(bundle.file_types.len(), 2);
        let html = &bundle.file_types[0];
        assert_eq!(html.name, "html");
        assert_eq!(html.extensions, ["html", "htm"]);
        assert_eq!(html.mime.as_deref(), Some("text/html"));
        assert_eq!(html.role, FileTypeRole::Editor);
        assert_eq!(bundle.file_types[1].role, FileTypeRole::Viewer);
        assert_eq!(bundle.file_types[1].mime, None);
    }

    #[test]
    fn a_bundle_handler_that_is_malformed_is_an_error() {
        for (bad, what) in [
            (
                "[bundle.url_schemes]\nschemes = [\"1app\"]",
                "not a URL scheme",
            ),
            ("[bundle.url_schemes]\nschemes = \"app\"", "list of names"),
            (
                "[bundle.url_schemes]\ndefault_browser = \"yes\"",
                "true or false",
            ),
            ("[bundle.url_schemes]\ncolour = true", "unknown key"),
            (
                "[bundle.file_types.html]\nmime = \"text/html\"",
                "`extensions` is a list",
            ),
            (
                "[bundle.file_types.html]\nextensions = [\"ht ml\"]",
                "not a file extension",
            ),
            (
                "[bundle.file_types.html]\nextensions = [\"html\"]\nmime = \"html\"",
                "not a MIME type",
            ),
            (
                "[bundle.file_types.html]\nextensions = [\"html\"]\nrole = \"owner\"",
                "\"viewer\" or \"editor\"",
            ),
            (
                "[bundle.file_types.html]\nextensions = [\"html\"]\ncolour = 1",
                "unknown key",
            ),
        ] {
            let dir = project_with("bad-handlers", bad, &[]);
            let err = Manifest::discover(Some(&dir)).err().unwrap().to_string();
            assert!(err.contains(what), "{bad}: {err}");
        }
    }

    #[test]
    fn single_instance_defaults_to_whether_the_bundle_handles_anything() {
        let plain = project_with("si-plain", "", &[]);
        let plain_bundle = Manifest::discover(Some(&plain)).unwrap().bundle;
        assert!(!plain_bundle.handles_anything());
        assert!(!plain_bundle.is_single_instance());

        let handles = project_with(
            "si-handles",
            "[bundle.url_schemes]\nschemes = [\"myapp\"]\n",
            &[],
        );
        let handles_bundle = Manifest::discover(Some(&handles)).unwrap().bundle;
        assert!(handles_bundle.handles_anything());
        assert!(handles_bundle.is_single_instance());

        let opted_out = project_with(
            "si-opt-out",
            "[bundle]\nsingle_instance = false\n[bundle.url_schemes]\nschemes = [\"myapp\"]\n",
            &[],
        );
        let opted_out_bundle = Manifest::discover(Some(&opted_out)).unwrap().bundle;
        assert!(opted_out_bundle.handles_anything());
        assert!(!opted_out_bundle.is_single_instance());

        let opted_in = project_with("si-opt-in", "[bundle]\nsingle_instance = true\n", &[]);
        assert!(
            Manifest::discover(Some(&opted_in))
                .unwrap()
                .bundle
                .is_single_instance()
        );

        let bad = project_with("si-bad", "[bundle]\nsingle_instance = \"yes\"\n", &[]);
        let err = Manifest::discover(Some(&bad)).err().unwrap().to_string();
        assert!(err.contains("true or false"), "{err}");
    }

    #[test]
    fn the_system_table_lists_the_schemes_open_url_may_open() {
        let dir = project_with(
            "system",
            "[system]\nopen_schemes = [\"MailTo\", \"myapp\"]",
            &[],
        );
        let manifest = Manifest::discover(Some(&dir)).unwrap();
        assert_eq!(manifest.system.open_schemes, ["mailto", "myapp"]);
        let none = project_with("no-system", "", &[]);
        assert_eq!(
            Manifest::discover(Some(&none)).unwrap().system,
            SystemConfig::default()
        );
        for (bad, what) in [
            ("[system]\nopen_schemes = [\"a b\"]", "not a URL scheme"),
            ("[system]\nopen_schemes = \"mailto\"", "list of names"),
            ("[system]\nopen_scheme = [\"mailto\"]", "unknown key"),
        ] {
            let dir = project_with("bad-system", bad, &[]);
            let err = Manifest::discover(Some(&dir)).err().unwrap().to_string();
            assert!(err.contains(what), "{bad}: {err}");
        }
    }

    /// The manifest's error for `extra` appended to a valid project, or `None`.
    fn manifest_error(tag: &str, extra: &str) -> Option<String> {
        let dir = project_with(tag, extra, &[]);
        let result = Manifest::discover(Some(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        result.err().map(|e| e.to_string())
    }

    #[test]
    fn an_unknown_theme_table_is_an_error_naming_it() {
        let err = manifest_error("motion", "[theme.motionn]\nfast = 1\n").expect("an error");
        assert!(
            err.contains("[theme]") && err.contains("unknown key `motionn`"),
            "{err}"
        );
        let err = manifest_error("colour", "[theme.colour.light]\nprimary = \"#123456\"\n")
            .expect("an error");
        assert!(
            err.contains("unknown key `colour`; did you mean `color`?"),
            "{err}"
        );
        let err = manifest_error("scheme", "[theme.color.darker]\nprimary = \"#123456\"\n")
            .expect("an error");
        assert!(
            err.contains("[theme.color]") && err.contains("`darker`"),
            "{err}"
        );
    }

    fn lints_of(text: &str) -> Result<Vec<String>, String> {
        parse_lints(&text.parse::<toml::Table>().expect("toml"))
    }

    #[test]
    fn lints_are_switched_off_by_name_and_only_by_a_known_name() {
        assert_eq!(lints_of("[project]\nname = \"x\"\n"), Ok(vec![]));
        assert_eq!(
            lints_of("[lints]\nunused-variable = \"allow\"\nunused-view = \"warn\"\n"),
            Ok(vec!["UnusedVariable".to_string()])
        );
        assert_eq!(
            lints_of("[lints]\nshadowed-shortcut = \"allow\"\n"),
            Ok(vec!["ShortcutShadowedByTextEditing".to_string()])
        );
        let err = lints_of("[lints]\nunused-varible = \"allow\"\n").expect_err("a typo");
        assert!(err.contains("did you mean `unused-variable`"), "{err}");
        let err = lints_of("[lints]\nunused-view = \"deny\"\n").expect_err("not a level");
        assert!(err.contains("`\"warn\"` or `\"allow\"`"), "{err}");
    }

    fn edition_of(text: &str) -> Result<Edition, String> {
        parse_edition(&text.parse::<toml::Table>().expect("toml"))
    }

    #[test]
    fn a_manifest_names_its_edition_or_is_the_baseline() {
        assert_eq!(
            edition_of("[project]\nname = \"x\"\n"),
            Ok(Edition::BASELINE)
        );
        assert_eq!(
            edition_of("[project]\nedition = \"2027\"\n"),
            Ok(Edition::E2027)
        );
        assert_eq!(
            edition_of("[package]\nedition = \"2026\"\n"),
            Ok(Edition::E2026)
        );
        let err = edition_of("[project]\nedition = \"2099\"\n").expect_err("unknown");
        assert!(
            err.contains("`2099`") && err.contains("`2026`, `2027`"),
            "{err}"
        );
        let err = edition_of("[project]\nedition = 2026\n").expect_err("not text");
        assert!(err.contains("is text"), "{err}");
    }

    #[test]
    fn the_edition_is_written_into_the_manifest_and_nothing_else_moves() {
        let before = "# my app\n[project]\nname = \"x\"   # the name\nentry = \"main.byd\"\n\n[theme]\nscheme = \"dark\"\n";
        let after = with_edition(before, Edition::E2027).expect("a project");
        assert_eq!(
            after,
            "# my app\n[project]\nedition = \"2027\"\nname = \"x\"   # the name\nentry = \"main.byd\"\n\n[theme]\nscheme = \"dark\"\n"
        );
        // Again: the key is replaced, with its comment kept, and not repeated.
        let again = with_edition(
            "[project]\nname = \"x\"\nedition = \"2026\"  # old\n[dev]\nhud = true\n",
            Edition::E2027,
        )
        .expect("a project");
        assert_eq!(
            again,
            "[project]\nname = \"x\"\nedition = \"2027\"  # old\n[dev]\nhud = true\n"
        );
        // A library has `[package]`.
        let lib = with_edition("[package]\nname = \"k\"\nversion = \"1\"", Edition::E2027)
            .expect("a package");
        assert!(lib.starts_with("[package]\nedition = \"2027\"\n") && !lib.ends_with('\n'));
        assert!(with_edition("[dev]\nhud = true\n", Edition::E2027).is_err());
        // Whatever it writes is read back.
        assert_eq!(
            edition_of(&with_edition(before, Edition::E2027).unwrap()),
            Ok(Edition::E2027)
        );
    }

    #[test]
    fn an_unknown_key_in_package_project_or_assets_is_an_error() {
        let err =
            manifest_error("pkg", "[package]\nname = \"x\"\nversoin = \"1\"\n").expect("an error");
        assert!(
            err.contains("[package]")
                && err.contains("`versoin`")
                && err.contains("did you mean `version`?"),
            "{err}"
        );
        let err = manifest_error("proj", "foo = 1\n").expect("an error");
        assert!(err.contains("[project]") && err.contains("`foo`"), "{err}");
        let err = manifest_error("top", "[bogus]\nx = 1\n").expect("an error");
        assert!(err.contains("unknown key `bogus`"), "{err}");
        let err = manifest_error("assets", "[assets]\nfont = {}\n").expect("an error");
        assert!(err.contains("did you mean `fonts`?"), "{err}");
    }

    #[test]
    fn every_committed_manifest_still_parses() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut found = 0;
        let mut stack = vec![root.join("crates"), root.join("examples")];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if path
                        .file_name()
                        .is_some_and(|n| n != "target" && n != "node_modules")
                    {
                        stack.push(path);
                    }
                } else if path.file_name().is_some_and(|n| n == "byard.toml") {
                    found += 1;
                    // A manifest that does not resolve its dependencies yet
                    // is not this test's business; an unknown key is.
                    if let Err(e) = Manifest::from_toml(&path) {
                        let e = e.to_string();
                        assert!(!e.contains("unknown key"), "{}: {e}", path.display());
                    }
                }
            }
        }
        assert!(found > 20, "found only {found} manifests");
    }

    #[cfg(feature = "process-controllers")]
    fn manifest_from_toml(tag: &str, toml_src: &str) -> (PathBuf, Result<Manifest, ProjectError>) {
        let dir = scratch(tag);
        std::fs::write(dir.join("main.byd"), "View Main() { Text(\"ok\") }\n").unwrap();
        let toml_path = dir.join("byard.toml");
        std::fs::write(&toml_path, toml_src).unwrap();
        let result = Manifest::from_toml(&toml_path);
        (dir, result)
    }

    #[cfg(feature = "process-controllers")]
    fn assert_manifest_err_line(tag: &str, toml_src: &str, expected_line: usize, needle: &str) {
        let (dir, result) = manifest_from_toml(tag, toml_src);
        let _ = std::fs::remove_dir_all(&dir);
        let Err(err) = result else {
            panic!("{tag}: expected error on line {expected_line}, got Ok");
        };
        match err {
            ProjectError::Manifest { line, message, .. } => {
                assert_eq!(line, Some(expected_line), "{tag}: {message}");
                assert!(
                    message.contains(needle),
                    "{tag}: expected `{needle}` in `{message}`"
                );
            }
            other => panic!("{tag}: expected ProjectError::Manifest, got {other:?}"),
        }
    }

    #[cfg(feature = "process-controllers")]
    #[test]
    fn controllers_valid_defaults_and_watch_inference() {
        let toml = "\
[project]
name = \"app\"

[controllers.Stock]
run = [\"./bin/stock\"]

[controllers.Quotes]
run = [\"python3\", \"-u\", \"controllers/quotes.py\"]

[controllers.Daemon]
run = [\"stock-daemon\", \"--port\", \"8080\"]
";
        let (dir, result) = manifest_from_toml("ctrl-valid-defaults", toml);
        let manifest = match result {
            Ok(m) => m,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                panic!("unexpected error: {e}");
            }
        };
        assert_eq!(manifest.controllers.len(), 3);

        let stock = &manifest.controllers[0];
        assert_eq!(stock.name, "Stock");
        assert_eq!(stock.run, vec!["./bin/stock"]);
        assert_eq!(stock.start, ControllerStart::First);
        assert_eq!(stock.watch, vec![dir.join("bin")]);
        assert_eq!(stock.line, 4);

        let quotes = &manifest.controllers[1];
        assert_eq!(quotes.name, "Quotes");
        assert_eq!(quotes.run, vec!["python3", "-u", "controllers/quotes.py"]);
        assert_eq!(quotes.start, ControllerStart::First);
        assert_eq!(quotes.watch, vec![dir.join("controllers")]);
        assert_eq!(quotes.line, 7);

        let daemon = &manifest.controllers[2];
        assert_eq!(daemon.name, "Daemon");
        assert_eq!(daemon.run, vec!["stock-daemon", "--port", "8080"]);
        assert_eq!(daemon.start, ControllerStart::First);
        assert_eq!(
            daemon.watch,
            [] as [std::path::PathBuf; 0],
            "{:?}",
            daemon.watch
        );
        assert_eq!(daemon.line, 10);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "process-controllers")]
    #[test]
    fn controllers_explicit_start_and_watch() {
        let toml = "\
[project]
name = \"app\"

[controllers.Stock]
run = [\"python3\", \"controllers/stock.py\"]
start = \"lazy\"
watch = [\"a\", \"b\"]

[controllers.NoWatch]
run = [\"./bin/stock\"]
watch = []
";
        let (dir, result) = manifest_from_toml("ctrl-explicit", toml);
        let manifest = match result {
            Ok(m) => m,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                panic!("unexpected error: {e}");
            }
        };
        assert_eq!(manifest.controllers.len(), 2);

        let stock = &manifest.controllers[0];
        assert_eq!(stock.start, ControllerStart::Lazy);
        assert_eq!(stock.watch, vec![dir.join("a"), dir.join("b")]);
        assert_eq!(stock.line, 4);

        let no_watch = &manifest.controllers[1];
        assert_eq!(no_watch.start, ControllerStart::First);
        assert_eq!(no_watch.watch, [] as [std::path::PathBuf; 0]);
        assert_eq!(no_watch.line, 9);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "process-controllers")]
    #[test]
    fn controllers_errors_report_exact_lines() {
        assert_manifest_err_line(
            "ctrl-non-table",
            "\ncontrollers = \"nope\"\n\n[project]\nname = \"app\"\n",
            2,
            "[controllers] must be a table",
        );

        assert_manifest_err_line(
            "ctrl-bad-name",
            "[project]\nname = \"app\"\n\n[controllers.stock]\nrun = [\"x\"]\n",
            4,
            "ASCII uppercase",
        );

        assert_manifest_err_line(
            "ctrl-bad-name-dash",
            "[project]\nname = \"app\"\n\n[controllers.\"Stock-1\"]\nrun = [\"x\"]\n",
            4,
            "ASCII uppercase",
        );

        assert_manifest_err_line(
            "ctrl-reserved-cap",
            "[project]\nname = \"app\"\n\n[controllers.Http]\nrun = [\"x\"]\n",
            4,
            "reserved built-in capability",
        );

        assert_manifest_err_line(
            "ctrl-entry-non-table",
            "[project]\nname = \"app\"\n\n[controllers]\nStock = \"bad\"\n",
            5,
            "[controllers.Stock] must be a table",
        );

        assert_manifest_err_line(
            "ctrl-unknown-key",
            "[project]\nname = \"app\"\n\n[controllers.Stock]\nrun = [\"x\"]\nstrt = \"lazy\"\n",
            6,
            "did you mean `start`?",
        );

        assert_manifest_err_line(
            "ctrl-missing-run",
            "[project]\nname = \"app\"\n\n[controllers.Stock]\nstart = \"lazy\"\n",
            4,
            "missing required key `run`",
        );

        assert_manifest_err_line(
            "ctrl-empty-run",
            "[project]\nname = \"app\"\n\n[controllers.Stock]\nrun = []\n",
            5,
            "must not be empty",
        );

        assert_manifest_err_line(
            "ctrl-run-non-string",
            "[project]\nname = \"app\"\n\n[controllers.Stock]\nrun = [\n  \"python3\",\n  42,\n]\n",
            7,
            "expected a string",
        );

        assert_manifest_err_line(
            "ctrl-run-empty-prog",
            "[project]\nname = \"app\"\n\n[controllers.Stock]\nrun = [\n  \"\",\n]\n",
            6,
            "program name must not be empty",
        );

        assert_manifest_err_line(
            "ctrl-bad-start",
            "[project]\nname = \"app\"\n\n[controllers.Stock]\nrun = [\"x\"]\nstart = \"never\"\n",
            6,
            "expected `\"first\"` or `\"lazy\"`",
        );

        assert_manifest_err_line(
            "ctrl-watch-non-array",
            "[project]\nname = \"app\"\n\n[controllers.Stock]\nrun = [\"x\"]\nwatch = \"a\"\n",
            6,
            "must be a list of path strings",
        );

        assert_manifest_err_line(
            "ctrl-watch-non-string",
            "[project]\nname = \"app\"\n\n[controllers.Stock]\nrun = [\"x\"]\nwatch = [\n  123,\n]\n",
            7,
            "expected a string",
        );

        assert_manifest_err_line(
            "ctrl-watch-empty-entry",
            "[project]\nname = \"app\"\n\n[controllers.Stock]\nrun = [\"x\"]\nwatch = [\n  \"\",\n]\n",
            7,
            "path must not be empty",
        );
    }
}
