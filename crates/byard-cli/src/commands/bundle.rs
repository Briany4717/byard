//! `byard bundle --bin <exe>`: an app packaged to run on a machine that has
//! neither its sources nor the Byard tools.
//!
//! An app reads its project when it starts: the views, the manifest, fonts and
//! pictures. A binary built with `App::new(env!("CARGO_MANIFEST_DIR"))` looks
//! for them where it was compiled, and when that path is not there it looks
//! beside itself, which is where this command puts a copy:
//!
//! ```text
//! macOS (--layout app)                 elsewhere (--layout dir)
//! Name.app/Contents/                   name/
//!   Info.plist                           exe
//!   MacOS/exe                            register.reg (URL schemes, file types and the notification id)
//!   Resources/icon.icns                  project/
//!   Resources/project/                     byard.toml, src/, fonts/, ...
//!     byard.toml, src/, fonts/, ...
//! ```
//!
//! `Info.plist` also carries the URL schemes and file types `[bundle]`
//! declares, and the Linux `.desktop` entry names them in `MimeType`
//! (RFC-0073 §6).
//!
//! `--layout linux` writes a freedesktop.org prefix instead (RFC-0045), which
//! `cp -r exe/* ~/.local/` installs for one user and a distribution package
//! maps onto `/usr` as it is:
//!
//! ```text
//! exe/
//!   bin/exe
//!   share/exe/project/                 byard.toml, src/, fonts/, ...
//!   share/applications/id.desktop
//!   share/icons/hicolor/NxN/apps/id.png
//!   share/metainfo/id.metainfo.xml
//! ```
//!
//! `--archive` also packs that tree, paths from its root, as
//! `exe-version-linux-arch.tar.gz` beside it.
//!
//! The copy is the project directory as it is, less what is not read at run
//! time: build output (`target/`), hidden entries (`.byard/`, `.git`), the Rust
//! half, which is already in the binary (`*.rs`, `Cargo.toml`, `Cargo.lock`),
//! and `byard.lock`. Dependencies are carried too. Each resolved package is
//! copied under the copy's `.byard/deps/` and every manifest that names it is
//! rewritten to that path, so the bundle needs neither `~/.byard/cache` nor
//! the `../` a path dependency named on the building machine. An icon named
//! from outside the project is carried the same way, under `.byard/icon/`.
//!
//! The bundle is then resolved as the app will resolve it, and a bundle that
//! does not is an error here rather than a blank window on someone else's
//! machine.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::deps::resolve_project;
use crate::manifest::{BundleConfig, Manifest};
use crate::style;
use byard_project::archive;

/// The shape of the package.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Layout {
    /// A macOS application bundle, `Name.app`.
    App,
    /// A directory holding the executable and `project/` beside it.
    Dir,
    /// A freedesktop.org prefix: `bin/`, the project under `share/<exe>/`, a
    /// `.desktop` entry, hicolor icons and `AppStream` metainfo.
    Linux,
}

impl Layout {
    /// The layout of the system this runs on.
    #[must_use]
    pub fn host() -> Self {
        if cfg!(target_os = "macos") {
            Self::App
        } else {
            Self::Dir
        }
    }
}

/// What a bundle is called, the defaults filled in.
struct Naming {
    name: String,
    id: String,
    version: String,
}

fn compile_native(
    manifest: &Manifest,
    program: &byard_compiler::resolve::ResolvedProgram,
) -> Result<PathBuf, String> {
    let icon = byard_project::native::icon(manifest).map_err(|e| e.to_string())?;
    let app = byard_project::native::app(manifest, &icon);
    let view = byard_compiler::aot::compile_project_with_includes(
        program,
        &manifest.theme,
        &manifest.project_root,
        &manifest.vector_includes,
    )?;
    let source = view.executable(&app)?;
    if manifest.name.is_empty()
        || !manifest
            .name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("native bundle names must contain only letters, numbers, '-' and '_'".into());
    }
    let compiled = manifest.project_root.join(".byard/bin").join(format!(
        "{}{}",
        manifest.name,
        std::env::consts::EXE_SUFFIX
    ));
    super::build::compile_window(&source, &compiled, view.uses_code_editor())?;
    Ok(compiled)
}

pub fn run(
    file: Option<&Path>,
    bin: Option<&Path>,
    aot: bool,
    out: Option<&Path>,
    layout: Layout,
    archive: bool,
) -> Result<(), String> {
    if archive && layout != Layout::Linux {
        return Err("--archive packs the Linux layout: add `--layout linux`".to_string());
    }
    let (manifest, provider, program) = load(file)?;
    let compiled;
    let bin = if let Some(bin) = bin {
        bin
    } else {
        compiled = compile_native(&manifest, &program)?;
        &compiled
    };
    if !bin.is_file() {
        return Err(format!(
            "--bin {}: there is no executable there\n\
             hint: build it first, e.g. `cargo build --release`",
            bin.display()
        ));
    }
    let exe = bin
        .file_name()
        .ok_or_else(|| format!("--bin {}: not a file", bin.display()))?
        .to_string_lossy()
        .into_owned();
    let naming = naming(&manifest, &exe, layout);
    let out = out.map_or_else(
        || manifest.project_root.join(".byard/bundle"),
        Path::to_path_buf,
    );
    let deps: Vec<(String, PathBuf)> = provider
        .resolved_roots()
        .iter()
        .map(|(name, root)| (name.clone(), root.clone()))
        .collect();

    let written = write_bundle(
        &manifest,
        &naming,
        (!aot).then_some(deps.as_slice()),
        bin,
        &out,
        layout,
    )?;

    // Load the copy as the app will, with the checks the original passed.
    if !aot {
        load(Some(&written.project)).map_err(|e| {
            format!(
                "the bundle's project does not load: {e}\n\
             hint: a bundle carries the project directory and its packages; \
             a file named by a path outside them stays behind"
            )
        })?;
    }

    style::fact("Bundle", &written.root.display().to_string());
    style::fact("Name", &naming.name);
    style::fact("Id", &naming.id);
    style::fact("Version", &naming.version);
    if !deps.is_empty() {
        style::fact("Packages", &deps.len().to_string());
    }
    for font in &written.fonts {
        let sizes = font.after.map_or_else(
            || format!("{} bytes, whole", font.before),
            |after| format!("{} -> {after} bytes", font.before),
        );
        style::fact(
            "Icon font",
            &format!("{} ({}): {sizes}; {}", font.family, font.path, font.detail),
        );
    }
    if layout == Layout::Linux {
        validate_linux_entries(&written.root, &naming.id);
    }
    if archive {
        let file = out.join(archive_name(&exe, &naming.version));
        let files = tree_files(&written.root)?;
        let bytes = archive::pack_tree(&files, |path| path.starts_with("bin/"))
            .map_err(|e| e.to_string())?;
        write_file(&file, bytes)?;
        style::fact("Archive", &file.display().to_string());
    }
    if manifest.bundle.id.is_none() {
        eprintln!(
            "note: no [bundle] id in byard.toml, so the app is `{}`; \
             set one before shipping, its settings are kept under it",
            naming.id
        );
    }
    Ok(())
}

/// What the Linux archive is called: `<exe>-<version>-linux-<arch>.tar.gz`,
/// as GitHub release assets and `cargo-dist` name theirs (RFC-0045).
fn archive_name(exe: &str, version: &str) -> String {
    format!("{exe}-{version}-linux-{}.tar.gz", std::env::consts::ARCH)
}

/// Every file under `root` as its path from `root`, `/`-separated, and its
/// contents: the entries of the archive, which unpacks into a prefix.
fn tree_files(root: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<(String, Vec<u8>)>) -> Result<(), String> {
        for entry in std::fs::read_dir(dir).map_err(|e| io(dir, &e))? {
            let entry = entry.map_err(|e| io(dir, &e))?;
            let path = entry.path();
            let name = format!("{rel}{}", entry.file_name().to_string_lossy());
            if path.is_dir() {
                walk(&path, &format!("{name}/"), out)?;
            } else {
                out.push((name, std::fs::read(&path).map_err(|e| io(&path, &e))?));
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(root, "", &mut files)?;
    Ok(files)
}

/// The project at `path`, resolved, an app's, and free of errors.
fn load(
    path: Option<&Path>,
) -> Result<
    (
        Manifest,
        crate::deps::FsProvider,
        byard_compiler::resolve::ResolvedProgram,
    ),
    String,
> {
    let manifest = Manifest::discover(path).map_err(|e| e.to_string())?;
    manifest.require_app("bundle").map_err(|e| e.to_string())?;
    let (program, provider) = resolve_project(&manifest).map_err(|e| e.to_string())?;
    let errors = program.errors.iter().filter(|e| !e.is_warning()).count();
    if errors > 0 {
        crate::commands::check::print_diagnostics(&program.errors, &program.source_map, false);
        return Err(format!("{errors} error(s), fix them before bundling"));
    }
    Ok((manifest, provider, program))
}

/// The names a bundle carries. With no `[bundle] id` the id is a local one,
/// except in the Linux layout, where it names the `.desktop` file and has to
/// be what the window announces: `dev.byard.<executable>`.
fn naming(manifest: &Manifest, exe: &str, layout: Layout) -> Naming {
    let name = manifest
        .bundle
        .name
        .clone()
        .unwrap_or_else(|| manifest.name.clone());
    let id = manifest.bundle.id.clone().unwrap_or_else(|| {
        if layout == Layout::Linux {
            return format!("dev.byard.{exe}");
        }
        let part: String = manifest
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        format!("local.byard.{part}")
    });
    let version = manifest
        .bundle
        .version
        .clone()
        .unwrap_or_else(|| "0.1.0".to_string());
    Naming { name, id, version }
}

/// Where a bundle was written.
struct Written {
    /// The bundle itself: `Name.app` or the directory.
    root: PathBuf,
    /// The project copy inside it.
    project: PathBuf,
    /// What became of each icon font (RFC-0054), for the report.
    fonts: Vec<IconFontReport>,
}

/// What `bundle` did to one icon font.
struct IconFontReport {
    /// Where it is in the project, from the unit's root.
    path: String,
    /// The family as the manifest names it.
    family: String,
    /// Its size before, and after if it was cut.
    before: usize,
    after: Option<usize>,
    /// Why it was shipped whole, or the icons it kept.
    detail: String,
}

fn write_bundle(
    manifest: &Manifest,
    naming: &Naming,
    deps: Option<&[(String, PathBuf)]>,
    bin: &Path,
    out: &Path,
    layout: Layout,
) -> Result<Written, String> {
    let exe = bin
        .file_name()
        .ok_or_else(|| format!("--bin {}: not a file", bin.display()))?;
    let (root, exe_dir, project) = match layout {
        Layout::App => {
            let root = out.join(format!("{}.app", naming.name));
            let contents = root.join("Contents");
            (
                root,
                contents.join("MacOS"),
                contents.join("Resources/project"),
            )
        }
        Layout::Dir => {
            let root = out.join(&manifest.name);
            (root.clone(), root.clone(), root.join("project"))
        }
        Layout::Linux => {
            // Named for the program, as the prefix's `bin/` and `share/` are.
            let root = out.join(exe);
            let project = root.join("share").join(exe).join("project");
            (root.clone(), root.join("bin"), project)
        }
    };
    // Only ever this command's own output: a bundle is rewritten whole.
    if root.exists() {
        std::fs::remove_dir_all(&root).map_err(|e| io(&root, &e))?;
    }
    std::fs::create_dir_all(&exe_dir).map_err(|e| io(&exe_dir, &e))?;
    std::fs::copy(bin, exe_dir.join(exe)).map_err(|e| io(bin, &e))?;

    let fonts = if let Some(deps) = deps {
        copy_project(&manifest.project_root, &project)?;
        rewrite_dependencies(&project.join("byard.toml"), |name| {
            format!(".byard/deps/{name}")
        })?;
        if let Some(icon) = &manifest.icon {
            carry_icon(icon, &manifest.project_root, &project)?;
        }
        for (name, dep_root) in deps {
            let to = project.join(".byard/deps").join(name);
            copy_project(dep_root, &to)?;
            rewrite_dependencies(&to.join("byard.toml"), |name| format!("../{name}"))?;
        }

        subset_icon_fonts(&project, deps)?
    } else {
        Vec::new()
    };

    if layout == Layout::App {
        let resources = root.join("Contents/Resources");
        std::fs::create_dir_all(&resources).map_err(|e| io(&resources, &e))?;
        let icns = icns_from(square_icon(manifest.icon.as_deref())?)?;
        write_file(&resources.join("icon.icns"), icns)?;
        let plist = info_plist(naming, &exe.to_string_lossy(), &manifest.bundle);
        let path = root.join("Contents/Info.plist");
        std::fs::write(&path, plist).map_err(|e| io(&path, &e))?;
    }
    if layout == Layout::Linux {
        write_linux_entries(manifest, naming, &exe.to_string_lossy(), &root)?;
    }
    if layout == Layout::Dir {
        let path = root.join("register.reg");
        write_file(
            &path,
            windows_registry(naming, &manifest.bundle, &exe.to_string_lossy()),
        )?;
    }
    Ok(Written {
        root,
        project,
        fonts,
    })
}

/// Writes `text` to `path`, its directory made.
fn write_file(path: &Path, text: impl AsRef<[u8]>) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io(dir, &e))?;
    }
    std::fs::write(path, text).map_err(|e| io(path, &e))
}

/// What the desktop reads of a Linux prefix: the launcher entry and the icons.
fn write_linux_entries(
    manifest: &Manifest,
    naming: &Naming,
    exe: &str,
    root: &Path,
) -> Result<(), String> {
    let share = root.join("share");
    let desktop = desktop_entry(naming, &manifest.bundle, exe);
    write_file(
        &share
            .join("applications")
            .join(format!("{}.desktop", naming.id)),
        desktop,
    )?;
    let icon = square_icon(manifest.icon.as_deref())?;
    write_hicolor_icons(&icon, &share, &naming.id)?;
    write_file(
        &share
            .join("metainfo")
            .join(format!("{}.metainfo.xml", naming.id)),
        metainfo(naming, &manifest.bundle),
    )
}

/// The `AppStream` component software centres and Flathub read: what the app
/// is, its licence and the `.desktop` file that launches it. The validator
/// requires a summary and a description of a desktop application, so an app
/// that sets no `[bundle] summary` is described by its name.
fn metainfo(naming: &Naming, bundle: &BundleConfig) -> String {
    let summary = bundle.summary.as_deref().unwrap_or(&naming.name);
    let summary = xml_escape(&summary.replace(['\r', '\n'], " "));
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<component type=\"desktop-application\">\n",
    );
    let _ = writeln!(out, "  <id>{}</id>", xml_escape(&naming.id));
    let _ = writeln!(out, "  <name>{}</name>", xml_escape(&naming.name));
    let _ = writeln!(out, "  <summary>{summary}</summary>");
    let _ = writeln!(
        out,
        "  <description>\n    <p>{summary}</p>\n  </description>"
    );
    out.push_str("  <metadata_license>CC0-1.0</metadata_license>\n");
    if let Some(license) = &bundle.license {
        let _ = writeln!(
            out,
            "  <project_license>{}</project_license>",
            xml_escape(license)
        );
    }
    if let Some(homepage) = &bundle.homepage {
        let _ = writeln!(
            out,
            "  <url type=\"homepage\">{}</url>",
            xml_escape(homepage)
        );
    }
    let _ = writeln!(
        out,
        "  <launchable type=\"desktop-id\">{}.desktop</launchable>",
        xml_escape(&naming.id)
    );
    out.push_str("</component>\n");
    out
}

/// Runs `desktop-file-validate` and `appstreamcli validate --no-net` on what
/// the Linux layout wrote, when they are installed, and prints what they
/// object to. A tool that is not there is skipped: the files come from a
/// fixed template that this command's tests validate.
fn validate_linux_entries(root: &Path, id: &str) {
    let share = root.join("share");
    let desktop = share.join("applications").join(format!("{id}.desktop"));
    let metainfo = share.join("metainfo").join(format!("{id}.metainfo.xml"));
    for (tool, args) in [
        ("desktop-file-validate", vec![desktop.as_path()]),
        (
            "appstreamcli",
            vec![
                Path::new("validate"),
                Path::new("--no-net"),
                metainfo.as_path(),
            ],
        ),
    ] {
        let Ok(output) = std::process::Command::new(tool)
            .args(&args)
            .env("LC_ALL", "C")
            .output()
        else {
            continue;
        };
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        for line in problems(tool, &text) {
            eprintln!("warning: {tool}: {line}");
        }
    }
}

/// The lines of a validator's output that are an error or a warning.
/// `desktop-file-validate` prints nothing else; `appstreamcli` marks them
/// `E:` and `W:` among its notes (`I:`, `P:`) and its verdict.
fn problems(tool: &str, output: &str) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter(|l| tool != "appstreamcli" || l.starts_with("E:") || l.starts_with("W:"))
        .map(str::to_string)
        .collect()
}

/// A value of a `.desktop` file: a backslash and a line break are written
/// escaped, which is all its string type reserves.
fn desktop_escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "")
}

/// One argument of an `Exec` line: bare when it is plain, else quoted with
/// the characters the entry specification reserves escaped (and then the
/// escapes escaped again, as a string value).
fn exec_argument(arg: &str) -> String {
    if arg
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'))
    {
        return arg.to_string();
    }
    let mut quoted = String::from("\"");
    for c in arg.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        if c == '%' {
            quoted.push('%');
        }
        quoted.push(c);
    }
    quoted.push('"');
    desktop_escape(&quoted)
}

/// The launcher entry. `Exec` is the bare executable name, found through
/// `PATH`, so the prefix can be anywhere on it; `StartupWMClass` is the id
/// the app's window announces, which is how a shell pairs the two.
///
/// An app that handles URLs or files takes `%u` and lists what it handles in
/// `MimeType`, which is what makes a desktop offer it for a link or a
/// double-clicked file (RFC-0073 §6).
fn desktop_entry(naming: &Naming, bundle: &BundleConfig, exe: &str) -> String {
    let categories = if bundle.categories.is_empty() {
        "Utility;".to_string()
    } else {
        bundle.categories.iter().fold(String::new(), |mut out, c| {
            let _ = write!(out, "{c};");
            out
        })
    };
    let mut out = String::from("[Desktop Entry]\nType=Application\n");
    let _ = writeln!(out, "Name={}", desktop_escape(&naming.name));
    if let Some(summary) = &bundle.summary {
        let _ = writeln!(out, "Comment={}", desktop_escape(summary));
    }
    let exec = exec_argument(exe);
    if bundle.handles_anything() {
        let _ = writeln!(out, "Exec={exec} %u");
    } else {
        let _ = writeln!(out, "Exec={exec}");
    }
    let _ = writeln!(out, "Icon={}", naming.id);
    let _ = writeln!(out, "Terminal=false");
    let _ = writeln!(out, "Categories={categories}");
    let _ = writeln!(out, "StartupWMClass={}", naming.id);
    let mime = desktop_mime_types(bundle);
    if !mime.is_empty() {
        let _ = writeln!(out, "MimeType={mime}");
    }
    out
}

/// The `MimeType` entries of the launcher: one per URL scheme, and one per
/// file type that names a MIME type.
fn desktop_mime_types(bundle: &BundleConfig) -> String {
    let mut types: Vec<String> = bundle
        .url_schemes
        .schemes
        .iter()
        .map(|scheme| format!("x-scheme-handler/{scheme}"))
        .collect();
    if bundle.url_schemes.default_browser {
        types.push("x-scheme-handler/http".to_string());
        types.push("x-scheme-handler/https".to_string());
    }
    types.extend(
        bundle
            .file_types
            .iter()
            .filter_map(|file_type| file_type.mime.clone()),
    );
    types.into_iter().fold(String::new(), |mut out, ty| {
        let _ = write!(out, "{ty};");
        out
    })
}

/// The Windows registry entries an installer runs, written beside the
/// executable in the directory layout (RFC-0073 §6).
///
/// `HKEY_CURRENT_USER` needs no administrator, which is why the entries are
/// there: a user installs an app for themselves, and the system asks them
/// which app opens a link or a file. `StartMenuInternet` capabilities make a
/// browser eligible to be chosen, exactly as `LSHandlerRank` does on macOS,
/// and the user still chooses.
#[allow(clippy::too_many_lines)]
fn windows_registry(naming: &Naming, bundle: &BundleConfig, exe: &str) -> String {
    let command = reg_string(&format!("{exe} \"%1\""));
    let mut out = String::from("Windows Registry Editor Version 5.00\n\n");
    let section = |out: &mut String, path: &str, entries: &[(&str, String)]| {
        let _ = writeln!(out, "[{path}]");
        for (key, value) in entries {
            if key.is_empty() {
                let _ = writeln!(out, "@={value}");
            } else {
                let _ = writeln!(out, "{}= {value}", reg_string(key));
            }
        }
        out.push('\n');
    };
    // The identity Windows shows a toast under (RFC-0073 §5), the same id the
    // window and the bundle carry.
    section(
        &mut out,
        &format!(
            "HKEY_CURRENT_USER\\Software\\Classes\\AppUserModelId\\{}",
            naming.id
        ),
        &[
            ("DisplayName", reg_string(&naming.name)),
            ("IconUri", reg_string(exe)),
        ],
    );
    for scheme in &bundle.url_schemes.schemes {
        let path = format!("HKEY_CURRENT_USER\\Software\\Classes\\{scheme}");
        section(
            &mut out,
            &path,
            &[
                ("", reg_string(&format!("URL:{}", naming.name))),
                ("URL Protocol", reg_string("")),
            ],
        );
        section(
            &mut out,
            &format!("{path}\\shell\\open\\command"),
            &[("", command.clone())],
        );
    }
    if bundle.url_schemes.default_browser {
        for scheme in ["http", "https"] {
            let path = format!(
                "HKEY_CURRENT_USER\\Software\\Classes\\{}.{scheme}",
                naming.id
            );
            section(
                &mut out,
                &path,
                &[
                    ("", reg_string(&format!("URL:{scheme}"))),
                    ("URL Protocol", reg_string("")),
                ],
            );
            section(
                &mut out,
                &format!("{path}\\shell\\open\\command"),
                &[("", command.clone())],
            );
        }
        let capabilities = format!("HKEY_CURRENT_USER\\Software\\{}\\Capabilities", naming.id);
        section(
            &mut out,
            &capabilities,
            &[
                ("ApplicationName", reg_string(&naming.name)),
                (
                    "ApplicationDescription",
                    reg_string(bundle.summary.as_deref().unwrap_or(&naming.name)),
                ),
            ],
        );
        section(
            &mut out,
            &format!("{capabilities}\\URLAssociations"),
            &[
                ("http", reg_string(&format!("{}.http", naming.id))),
                ("https", reg_string(&format!("{}.https", naming.id))),
            ],
        );
        let files: Vec<(&str, String)> = bundle
            .file_types
            .iter()
            .flat_map(|file_type| {
                file_type.extensions.iter().map(move |extension| {
                    (
                        extension.as_str(),
                        reg_string(&format!("{}.{}", naming.id, file_type.name)),
                    )
                })
            })
            .collect();
        if !files.is_empty() {
            section(
                &mut out,
                &format!("{capabilities}\\FileAssociations"),
                &files,
            );
        }
        section(
            &mut out,
            "HKEY_CURRENT_USER\\Software\\RegisteredApplications",
            &[(
                naming.name.as_str(),
                reg_string(&format!("Software\\{}\\Capabilities", naming.id)),
            )],
        );
    }
    for file_type in &bundle.file_types {
        let prog_id = format!("{}.{}", naming.id, file_type.name);
        for extension in &file_type.extensions {
            section(
                &mut out,
                &format!("HKEY_CURRENT_USER\\Software\\Classes\\.{extension}"),
                &[("", reg_string(&prog_id))],
            );
        }
        section(
            &mut out,
            &format!("HKEY_CURRENT_USER\\Software\\Classes\\{prog_id}"),
            &[("", reg_string(&file_type.name))],
        );
        section(
            &mut out,
            &format!("HKEY_CURRENT_USER\\Software\\Classes\\{prog_id}\\shell\\open\\command"),
            &[("", command.clone())],
        );
    }
    out
}

/// A value of a `.reg` file: backslashes and quotes escaped, in quotes.
fn reg_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn io(what: &Path, e: &std::io::Error) -> String {
    format!("{}: {e}", what.display())
}

/// Whether an entry of a project directory is left out of its copy. None of
/// it is a `.byd` the program is made of: the resolver skips hidden entries
/// and `target/` too, and Cargo's own directories (`tests/`, `benches/`,
/// `examples/`) are left out only from a crate whose views are in `src/`,
/// where the resolver does not look beyond.
fn left_out(name: &str, is_dir: bool, rust_crate: bool) -> bool {
    name.starts_with('.')
        || (is_dir && matches!(name, "target" | "__pycache__"))
        || (is_dir && rust_crate && matches!(name, "tests" | "benches" | "examples"))
        || (!is_dir
            && (Path::new(name).extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("rs") || ext.eq_ignore_ascii_case("pyc")
            }) || matches!(name, "Cargo.toml" | "Cargo.lock" | "byard.lock")))
}

fn copy_project(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    let mut entries: Vec<_> = std::fs::read_dir(from)
        .map_err(|e| format!("{}: {e}", from.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", from.display()))?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    let rust_crate = from.join("Cargo.toml").is_file() && from.join("src").is_dir();
    for entry in entries {
        let path = entry.path();
        let is_dir = path.is_dir();
        let name = entry.file_name();
        if left_out(&name.to_string_lossy(), is_dir, rust_crate) {
            continue;
        }
        let dest = to.join(&name);
        if is_dir {
            copy_project(&path, &dest)?;
            // A directory of nothing but left-out files is not carried.
            let _ = std::fs::remove_dir(&dest);
        } else if path.extension().is_some_and(|e| e == "byd") {
            copy_source(&path, &dest)?;
        } else {
            std::fs::copy(&path, &dest).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// Brings an icon that lives outside the project into the copy, under
/// `.byard/icon/`, and points the copy's `[project] icon` at it. The icon is
/// the one file the manifest names that a project shares with others (a
/// family of apps wearing one icon), and it is read when the app starts, so
/// a bundle that left it behind would not load. One inside the project was
/// copied with it already.
fn carry_icon(icon: &Path, root: &Path, project: &Path) -> Result<(), String> {
    let real = |path: &Path| std::fs::canonicalize(path).map_err(|e| io(path, &e));
    if real(icon)?.starts_with(real(root)?) {
        return Ok(());
    }
    let name = icon
        .file_name()
        .ok_or_else(|| format!("{}: the icon is not a file", icon.display()))?;
    let dir = project.join(".byard/icon");
    std::fs::create_dir_all(&dir).map_err(|e| io(&dir, &e))?;
    std::fs::copy(icon, dir.join(name)).map_err(|e| io(icon, &e))?;

    let manifest = project.join("byard.toml");
    let text = std::fs::read_to_string(&manifest).map_err(|e| io(&manifest, &e))?;
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| format!("{}: {e}", manifest.display()))?;
    doc["project"]["icon"] = toml_edit::value(format!(".byard/icon/{}", name.to_string_lossy()));
    std::fs::write(&manifest, doc.to_string()).map_err(|e| io(&manifest, &e))
}

/// Copies the `.byd` file `from` to `to` without its previews (RFC-0077 §7):
/// they are for the people who write the app, and a shipped app never draws
/// one. Each line a preview took is left in place, empty, so a line in a
/// shipped app's fault report is the line in the repository. A file that is
/// not UTF-8, or that does not parse, is copied as it is: what is wrong with
/// it is the app's to report, as it would be without previews.
fn copy_source(from: &Path, to: &Path) -> Result<(), String> {
    let bytes = std::fs::read(from).map_err(|e| io(from, &e))?;
    let shipped = std::str::from_utf8(&bytes)
        .ok()
        .map(byard_compiler::preview::without_previews);
    let out = match &shipped {
        Some(std::borrow::Cow::Owned(text)) => text.as_bytes(),
        _ => bytes.as_slice(),
    };
    std::fs::write(to, out).map_err(|e| io(to, &e))
}

/// Points every `[dependencies]` entry of the manifest at `path_of(name)`.
fn rewrite_dependencies(manifest: &Path, path_of: impl Fn(&str) -> String) -> Result<(), String> {
    let text =
        std::fs::read_to_string(manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| format!("{}: {e}", manifest.display()))?;
    let Some(deps) = doc
        .get_mut("dependencies")
        .and_then(toml_edit::Item::as_table_like_mut)
    else {
        return Ok(());
    };
    let names: Vec<String> = deps.iter().map(|(k, _)| k.to_string()).collect();
    for name in names {
        let mut spec = toml_edit::InlineTable::new();
        spec.insert("path", path_of(&name).into());
        deps.insert(&name, toml_edit::value(spec));
    }
    std::fs::write(manifest, doc.to_string()).map_err(|e| format!("{}: {e}", manifest.display()))
}

/// The sizes an `.icns` holds and the type of each. Every one of these
/// accepts PNG data; the second of each pair of a size is the Retina version
/// of the one half its size (`ic11` is 16 pt at 2x).
const ICNS_SIZES: [(u32, &[u8; 4]); 10] = [
    (16, b"icp4"),
    (32, b"icp5"),
    (32, b"ic11"),
    (64, b"ic12"),
    (128, b"ic07"),
    (256, b"ic13"),
    (256, b"ic08"),
    (512, b"ic14"),
    (512, b"ic09"),
    (1024, b"ic10"),
];

/// The project's icon, read, and square (as an icon is), or Byard's when it has none.
fn square_icon(icon: Option<&Path>) -> Result<image::DynamicImage, String> {
    let Some(icon) = icon else {
        return image::load_from_memory(byard_project::icon::BUNDLE).map_err(|e| e.to_string());
    };
    let picture = image::open(icon).map_err(|e| format!("{}: {e}", icon.display()))?;
    let (w, h) = (picture.width(), picture.height());
    if w != h {
        return Err(format!(
            "{}: an app's icon is square, this one is {w}x{h}",
            icon.display()
        ));
    }
    Ok(picture)
}

/// The picture as a PNG `size` pixels square: resized with Lanczos3, or
/// as it is when it already has that size.
fn png_at(picture: &image::DynamicImage, size: u32) -> Result<Vec<u8>, String> {
    let mut png = Vec::new();
    let write = |img: &image::DynamicImage, png: &mut Vec<u8>| {
        img.write_to(&mut std::io::Cursor::new(png), image::ImageFormat::Png)
            .map_err(|e| e.to_string())
    };
    if picture.width() == size {
        write(picture, &mut png)?;
    } else {
        let scaled = picture.resize_exact(size, size, image::imageops::FilterType::Lanczos3);
        write(&scaled, &mut png)?;
    }
    Ok(png)
}

/// A macOS icon file from the app's icon, in the shape macOS gives every icon: at
/// every size up to the picture's own, so none is scaled up past what it holds.
fn icns_from(picture: image::DynamicImage) -> Result<Vec<u8>, String> {
    let w = picture.width();
    let icon = byard_platform::icon::MacIcon::new(picture.into_rgba8());
    let mut chunks = Vec::new();
    for (size, kind) in ICNS_SIZES {
        if size > w.max(16) {
            break;
        }
        let mut png = std::io::Cursor::new(Vec::new());
        icon.at(size)
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        chunks.push((kind, png.into_inner()));
    }
    icns(&chunks)
}

/// The sizes of a freedesktop.org icon theme a Linux desktop looks for.
const HICOLOR_SIZES: [u32; 7] = [16, 32, 48, 64, 128, 256, 512];

/// Writes the icon under `share/icons/hicolor/NxN/apps/<id>.png` at each of
/// the [`HICOLOR_SIZES`] up to the picture's own (and never fewer than 16).
fn write_hicolor_icons(
    picture: &image::DynamicImage,
    share: &Path,
    id: &str,
) -> Result<(), String> {
    let largest = picture.width().max(16);
    for size in HICOLOR_SIZES.into_iter().take_while(|&s| s <= largest) {
        let path = share
            .join("icons/hicolor")
            .join(format!("{size}x{size}/apps"))
            .join(format!("{id}.png"));
        write_file(&path, png_at(picture, size)?)?;
    }
    Ok(())
}

/// The `.icns` container: `icns`, its length, then each chunk as its type,
/// its length (header included) and its data, lengths big-endian.
fn icns(chunks: &[(&[u8; 4], Vec<u8>)]) -> Result<Vec<u8>, String> {
    let len = |n: usize| {
        u32::try_from(n)
            .map(u32::to_be_bytes)
            .map_err(|_| "icon exceeds 4 GiB".to_string())
    };
    let body: usize = chunks.iter().map(|(_, data)| 8 + data.len()).sum();
    let mut out = Vec::with_capacity(8 + body);
    out.extend_from_slice(b"icns");
    out.extend_from_slice(&len(8 + body)?);
    for (kind, data) in chunks {
        out.extend_from_slice(*kind);
        out.extend_from_slice(&len(8 + data.len())?);
        out.extend_from_slice(data);
    }
    Ok(out)
}

/// Text for an XML element's content.
fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn info_plist(naming: &Naming, exe: &str, bundle: &BundleConfig) -> String {
    let escape = xml_escape;
    let keys = [
        ("CFBundleName", escape(&naming.name)),
        ("CFBundleDisplayName", escape(&naming.name)),
        ("CFBundleIdentifier", escape(&naming.id)),
        ("CFBundleVersion", escape(&naming.version)),
        ("CFBundleShortVersionString", escape(&naming.version)),
        ("CFBundleExecutable", escape(exe)),
        ("CFBundleIconFile", "icon.icns".to_string()),
        ("CFBundlePackageType", "APPL".to_string()),
        ("CFBundleInfoDictionaryVersion", "6.0".to_string()),
    ];
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n",
    );
    for (key, value) in keys {
        let _ = write!(out, "    <key>{key}</key>\n    <string>{value}</string>\n");
    }
    if !bundle.url_schemes.schemes.is_empty() || bundle.url_schemes.default_browser {
        out.push_str("    <key>CFBundleURLTypes</key>\n    <array>\n");
        for scheme in &bundle.url_schemes.schemes {
            plist_url_type(&mut out, naming, &[scheme.as_str()], "Owner");
        }
        if bundle.url_schemes.default_browser {
            plist_url_type(&mut out, naming, &["http", "https"], "Default");
        }
        out.push_str("    </array>\n");
    }
    if !bundle.file_types.is_empty() {
        out.push_str("    <key>CFBundleDocumentTypes</key>\n    <array>\n");
        for file_type in &bundle.file_types {
            out.push_str("        <dict>\n");
            let _ = write!(
                out,
                "            <key>CFBundleTypeName</key>\n            <string>{}</string>\n",
                xml_escape(&file_type.name)
            );
            out.push_str("            <key>CFBundleTypeExtensions</key>\n            <array>\n");
            for extension in &file_type.extensions {
                let _ = writeln!(
                    out,
                    "                <string>{}</string>",
                    xml_escape(extension)
                );
            }
            out.push_str("            </array>\n");
            let _ = write!(
                out,
                "            <key>CFBundleTypeRole</key>\n            \
                 <string>{}</string>\n",
                file_type.role.macos()
            );
            let rank = match file_type.role {
                byard_project::manifest::FileTypeRole::Editor => "Owner",
                byard_project::manifest::FileTypeRole::Viewer => "Alternate",
            };
            let _ = write!(
                out,
                "            <key>LSHandlerRank</key>\n            <string>{rank}</string>\n"
            );
            if let Some(mime) = &file_type.mime {
                out.push_str("            <key>CFBundleTypeMIMETypes</key>\n            <array>\n");
                let _ = writeln!(out, "                <string>{}</string>", xml_escape(mime));
                out.push_str("            </array>\n");
            }
            out.push_str("        </dict>\n");
        }
        out.push_str("    </array>\n");
    }
    out.push_str("    <key>NSHighResolutionCapable</key>\n    <true/>\n</dict>\n</plist>\n");
    out
}

/// One `CFBundleURLTypes` entry: the schemes it claims and how strongly.
///
/// `Owner` is for a scheme the app defines; `Default` is what makes a browser
/// eligible to be chosen for `http` and `https`.
fn plist_url_type(out: &mut String, naming: &Naming, schemes: &[&str], rank: &str) {
    let name = format!("{}.{}", naming.id, schemes[0]);
    out.push_str("        <dict>\n");
    let _ = write!(
        out,
        "            <key>CFBundleURLName</key>\n            \
         <string>{}</string>\n",
        xml_escape(&name)
    );
    out.push_str("            <key>CFBundleURLSchemes</key>\n            <array>\n");
    for scheme in schemes {
        let _ = writeln!(
            out,
            "                <string>{}</string>",
            xml_escape(scheme)
        );
    }
    out.push_str("            </array>\n");
    let _ = write!(
        out,
        "            <key>LSHandlerRank</key>\n            <string>{rank}</string>\n"
    );
    out.push_str("        </dict>\n");
}

/// Cuts every icon font in the bundle (RFC-0054) down to the glyphs the
/// program uses.
///
/// An icon font is one declared `icons = true` in a manifest's
/// `[assets.fonts]`. The icons it needs are the string literals anywhere in
/// the bundle (the app and its packages) that the font draws as one ligature,
/// plus the manifest's `icons_include`. A `Text` in the font whose content is
/// built at run time has no literal, so without `icons_include` the font is
/// left whole and the report says why (`byard check` warns on the same text).
/// A font that cannot be cut is also left whole: a large font works.
fn subset_icon_fonts(
    project: &Path,
    deps: &[(String, PathBuf)],
) -> Result<Vec<IconFontReport>, String> {
    let mut units = vec![project.to_path_buf()];
    units.extend(
        deps.iter()
            .map(|(name, _)| project.join(".byard/deps").join(name)),
    );
    let mut declared = Vec::new();
    for unit in &units {
        let fonts = icon_fonts_of(unit)?;
        if !fonts.is_empty() {
            declared.push((unit, fonts));
        }
    }
    if declared.is_empty() {
        return Ok(Vec::new());
    }
    let mut literals = std::collections::BTreeSet::new();
    for unit in &units {
        for file in byd_files(unit) {
            if let Ok(source) = std::fs::read_to_string(&file) {
                literals.extend(byard_compiler::icons::string_literals(&source));
            }
        }
    }
    let mut reports = Vec::new();
    for (unit, fonts) in declared {
        let families: Vec<String> = fonts.iter().map(|f| f.family.clone()).collect();
        let mut dynamic = Vec::new();
        for file in byd_files(unit) {
            if let Ok(source) = std::fs::read_to_string(&file) {
                for view in byard_compiler::parser::parse(&source).views {
                    byard_compiler::icons::dynamic_icon_texts(&view.body, &families, &mut dynamic);
                }
            }
        }
        for font in fonts {
            let file = unit.join(&font.path);
            let bytes = std::fs::read(&file).map_err(|e| io(&file, &e))?;
            let mut report = IconFontReport {
                path: font.path.clone(),
                family: font.family.clone(),
                before: bytes.len(),
                after: None,
                detail: String::new(),
            };
            if font.include.is_empty() && !dynamic.is_empty() {
                report.detail = format!(
                    "{} `Text` in it cannot be read at build time; list the names in \
                     `icons_include` to cut it",
                    dynamic.len()
                );
                reports.push(report);
                continue;
            }
            let mut names: Vec<String> = literals.iter().cloned().collect();
            names.extend(font.include.iter().cloned());
            match crate::iconfont::subset(&bytes, &names) {
                Ok(cut) => {
                    std::fs::write(&file, &cut.bytes).map_err(|e| io(&file, &e))?;
                    report.after = Some(cut.bytes.len());
                    report.detail = format!("{} icons kept", cut.names.len());
                }
                Err(why) => report.detail = format!("left whole, it could not be cut: {why}"),
            }
            reports.push(report);
        }
    }
    Ok(reports)
}

/// One icon font a manifest declares.
struct IconFontDecl {
    family: String,
    path: String,
    include: Vec<String>,
}

/// The `icons = true` entries of the manifest in `unit`.
fn icon_fonts_of(unit: &Path) -> Result<Vec<IconFontDecl>, String> {
    let manifest = unit.join("byard.toml");
    let Ok(text) = std::fs::read_to_string(&manifest) else {
        return Ok(Vec::new());
    };
    let table: toml::Table = text
        .parse()
        .map_err(|e| format!("{}: {e}", manifest.display()))?;
    let Some(fonts) = table
        .get("assets")
        .and_then(|a| a.get("fonts"))
        .and_then(toml::Value::as_table)
    else {
        return Ok(Vec::new());
    };
    Ok(fonts
        .iter()
        .filter_map(|(family, v)| {
            let t = v.as_table()?;
            t.get("icons")?.as_bool()?.then_some(())?;
            Some(IconFontDecl {
                family: family.clone(),
                path: t.get("path")?.as_str()?.to_string(),
                include: t
                    .get("icons_include")
                    .and_then(toml::Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|n| n.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default(),
            })
        })
        .collect())
}

/// The `.byd` files under `dir`, not descending into hidden directories
/// (a package's own copies are separate units).
fn byd_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        if path.is_dir() {
            out.extend(byd_files(&path));
        } else if path.extension().is_some_and(|e| e == "byd") {
            out.push(path);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icns_container_is_typed_and_sized() {
        let bytes = icns(&[(b"ic07", vec![1, 2, 3]), (b"ic08", vec![4])]).unwrap();
        assert_eq!(&bytes[..4], b"icns");
        assert_eq!(
            u32::from_be_bytes(bytes[4..8].try_into().unwrap()),
            8 + 11 + 9
        );
        assert_eq!(bytes.len(), 28);
        assert_eq!(&bytes[8..12], b"ic07");
        assert_eq!(u32::from_be_bytes(bytes[12..16].try_into().unwrap()), 11);
        assert_eq!(&bytes[16..19], &[1, 2, 3]);
        assert_eq!(&bytes[19..23], b"ic08");
    }

    #[test]
    fn what_a_copy_leaves_out() {
        for (name, dir) in [
            (".git", true),
            (".byard", true),
            ("target", true),
            ("lib.rs", false),
            ("Cargo.toml", false),
            ("byard.lock", false),
        ] {
            assert!(left_out(name, dir, false), "{name}");
        }
        for (name, dir) in [
            ("src", true),
            ("main.byd", false),
            ("byard.toml", false),
            ("target.png", false),
        ] {
            assert!(!left_out(name, dir, false), "{name}");
        }
        // `tests/` is Cargo's only in a crate with its views in `src/`.
        assert!(left_out("tests", true, true));
        assert!(!left_out("tests", true, false));
        assert!(!left_out("tests.byd", false, true));
    }

    #[test]
    fn the_plist_names_the_app_and_escapes_what_it_writes() {
        let naming = Naming {
            name: "Tom & Jerry".to_string(),
            id: "com.example.tj".to_string(),
            version: "2.0.1".to_string(),
        };
        let plist = info_plist(&naming, "tj", &BundleConfig::default());
        assert!(
            plist.contains("<string>Tom &amp; Jerry</string>"),
            "{plist}"
        );
        assert!(
            plist.contains("<key>CFBundleIdentifier</key>\n    <string>com.example.tj</string>")
        );
        assert!(plist.contains("<key>CFBundleExecutable</key>\n    <string>tj</string>"));
        assert!(plist.contains("<key>CFBundleIconFile</key>"));
    }

    fn handling_bundle() -> BundleConfig {
        BundleConfig {
            url_schemes: crate::manifest::UrlSchemes {
                schemes: vec!["myapp".to_string()],
                default_browser: true,
            },
            file_types: vec![
                crate::manifest::FileType {
                    name: "html".to_string(),
                    extensions: vec!["html".to_string(), "htm".to_string()],
                    mime: Some("text/html".to_string()),
                    role: crate::manifest::FileTypeRole::Viewer,
                },
                crate::manifest::FileType {
                    name: "note".to_string(),
                    extensions: vec!["note".to_string()],
                    mime: None,
                    role: crate::manifest::FileTypeRole::Editor,
                },
            ],
            ..BundleConfig::default()
        }
    }

    #[test]
    fn the_plist_declares_the_schemes_file_types_and_browser_rank() {
        let naming = naming_of("com.example.tj");
        let plist = info_plist(&naming, "tj", &handling_bundle());
        for expected in [
            "<key>CFBundleURLTypes</key>",
            "<string>myapp</string>",
            "<string>http</string>",
            "<string>https</string>",
            "<key>LSHandlerRank</key>",
            "<string>Default</string>",
            "<key>CFBundleDocumentTypes</key>",
            "<string>html</string>",
            "<string>htm</string>",
            "<string>text/html</string>",
            "<string>Viewer</string>",
            "<string>Editor</string>",
            "<string>Alternate</string>",
        ] {
            assert!(plist.contains(expected), "{expected} missing:\n{plist}");
        }
        assert!(!info_plist(&naming, "tj", &BundleConfig::default()).contains("CFBundleURLTypes"));
    }

    fn naming_of(id: &str) -> Naming {
        Naming {
            name: "Tom & Jerry".to_string(),
            id: id.to_string(),
            version: "2.0.1".to_string(),
        }
    }

    #[test]
    fn the_desktop_entry_names_the_app_the_window_and_the_icon() {
        let bundle = BundleConfig {
            summary: Some("Cat\nand mouse".to_string()),
            categories: vec!["Game".to_string(), "Simulation".to_string()],
            ..BundleConfig::default()
        };
        let entry = desktop_entry(&naming_of("com.example.tj"), &bundle, "tj");
        for line in [
            "Name=Tom & Jerry",
            "Comment=Cat\\nand mouse",
            "Exec=tj",
            "Icon=com.example.tj",
            "Categories=Game;Simulation;",
            "StartupWMClass=com.example.tj",
        ] {
            assert!(entry.lines().any(|l| l == line), "{line}: {entry}");
        }
        // No categories, `Utility`; no summary, no comment.
        let bare = desktop_entry(&naming_of("a.b"), &BundleConfig::default(), "tj");
        assert!(!bare.contains("Comment="), "{bare}");
        assert!(bare.contains("Categories=Utility;\n"), "{bare}");
    }

    #[test]
    fn a_desktop_entry_that_handles_links_and_files_takes_urls_and_names_them() {
        let entry = desktop_entry(&naming_of("com.example.tj"), &handling_bundle(), "tj");
        for line in [
            "Exec=tj %u",
            "MimeType=x-scheme-handler/myapp;x-scheme-handler/http;x-scheme-handler/https;text/html;",
        ] {
            assert!(entry.lines().any(|l| l == line), "{line}: {entry}");
        }
        let plain = desktop_entry(&naming_of("com.example.tj"), &BundleConfig::default(), "tj");
        assert!(plain.lines().any(|l| l == "Exec=tj"), "{plain}");
        assert!(!plain.contains("MimeType"), "{plain}");
    }

    #[test]
    fn the_windows_registry_registers_schemes_files_and_browser_capabilities() {
        let reg = windows_registry(&naming_of("com.example.tj"), &handling_bundle(), "tj");
        for expected in [
            "Windows Registry Editor Version 5.00",
            "[HKEY_CURRENT_USER\\Software\\Classes\\AppUserModelId\\com.example.tj]",
            "\"DisplayName\"= \"Tom & Jerry\"",
            "[HKEY_CURRENT_USER\\Software\\Classes\\myapp]",
            "\"URL Protocol\"= \"\"",
            "[HKEY_CURRENT_USER\\Software\\Classes\\myapp\\shell\\open\\command]",
            "@=\"tj \\\"%1\\\"\"",
            "[HKEY_CURRENT_USER\\Software\\Classes\\.html]",
            "@=\"com.example.tj.html\"",
            "[HKEY_CURRENT_USER\\Software\\Classes\\com.example.tj.html\\shell\\open\\command]",
            "[HKEY_CURRENT_USER\\Software\\com.example.tj\\Capabilities\\URLAssociations]",
            "\"http\"= \"com.example.tj.http\"",
            "\"https\"= \"com.example.tj.https\"",
            "[HKEY_CURRENT_USER\\Software\\com.example.tj\\Capabilities\\FileAssociations]",
            "\"htm\"= \"com.example.tj.html\"",
            "[HKEY_CURRENT_USER\\Software\\RegisteredApplications]",
            "\"Tom & Jerry\"= \"Software\\\\com.example.tj\\\\Capabilities\"",
        ] {
            assert!(reg.contains(expected), "{expected} missing:\n{reg}");
        }
    }

    #[test]
    fn an_exec_with_spaces_or_reserved_characters_is_quoted() {
        assert_eq!(exec_argument("aura-weather"), "aura-weather");
        assert_eq!(exec_argument("my app"), "\"my app\"");
        assert_eq!(exec_argument("a$b"), "\"a\\\\$b\"");
        assert_eq!(exec_argument("50%"), "\"50%%\"");
    }

    #[test]
    fn the_metainfo_names_the_component_and_escapes_what_it_writes() {
        let bundle = BundleConfig {
            summary: Some("Cats & <mice>\nat play".to_string()),
            license: Some("MIT OR Apache-2.0".to_string()),
            homepage: Some("https://example.com/?a=1&b=2".to_string()),
            ..BundleConfig::default()
        };
        let info = metainfo(&naming_of("com.example.tj"), &bundle);
        assert!(info.contains("<name>Tom &amp; Jerry</name>"), "{info}");
        assert!(
            info.contains("<summary>Cats &amp; &lt;mice&gt; at play</summary>"),
            "{info}"
        );
        assert!(
            info.contains("<p>Cats &amp; &lt;mice&gt; at play</p>"),
            "{info}"
        );
        assert!(
            info.contains("<project_license>MIT OR Apache-2.0<"),
            "{info}"
        );
        assert!(
            info.contains(">com.example.tj.desktop</launchable>"),
            "{info}"
        );
        assert!(
            info.contains("<url type=\"homepage\">https://example.com/?a=1&amp;b=2</url>"),
            "{info}"
        );
        let bare = metainfo(&naming_of("a.b"), &BundleConfig::default());
        assert!(!bare.contains("project_license"), "{bare}");
        assert!(!bare.contains("<url"), "{bare}");
        assert!(
            bare.contains("<summary>Tom &amp; Jerry</summary>"),
            "{bare}"
        );
    }

    #[test]
    fn aot_bundles_omit_the_project_in_every_layout() {
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/aot_counter");
        let manifest = Manifest::discover(Some(&project)).unwrap();
        let dir = std::env::temp_dir().join(format!("byard-native-layouts-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let binary = dir.join("counter");
        std::fs::write(&binary, b"native").unwrap();
        for layout in [Layout::App, Layout::Dir, Layout::Linux] {
            let name = naming(&manifest, "counter", layout);
            let out = dir.join(format!("{layout:?}"));
            let written = write_bundle(&manifest, &name, None, &binary, &out, layout).unwrap();
            assert!(!written.project.exists());
            let files = tree_files(&written.root).unwrap();
            assert!(files.iter().any(|(_, data)| data == b"native"));
            assert!(files.iter().all(|(path, _)| {
                !Path::new(path)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("byd"))
                    && !path.ends_with("byard.toml")
            }));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_a_validators_complaints_are_kept() {
        let appstream = "I: x:~: content-rating-missing\nW: x:~: url-homepage-missing\n\
                         E: x:~: oops\n\n\u{2718} Validation failed: errors: 1\n";
        assert_eq!(
            problems("appstreamcli", appstream),
            ["W: x:~: url-homepage-missing", "E: x:~: oops"]
        );
        assert_eq!(
            problems("desktop-file-validate", "a.desktop: error: bad\n\n"),
            ["a.desktop: error: bad"]
        );
    }
}
