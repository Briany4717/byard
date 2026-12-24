//! `byard build --web` (RFC-0082 §8): a program as a directory any static host
//! can serve.
//!
//! ```text
//! .byard/web/
//!   index.html          the page
//!   byard.js            loads the module, runs the program
//!   byard_web.js        the module: the engine and the interpreter, the same
//!   byard_web_bg.wasm   for every program of one version of Byard
//!   byard_web_gl…       the module for a browser with no WebGPU
//!   app.byweb           the program, checked, with its theme, fonts and icons
//!   assets/…            its pictures, where the program names them
//! ```
//!
//! What a page cannot do is refused here, with the place in the program that
//! asks for it, and what it may not be able to do is warned about.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use byard_compiler::CompileError;
use byard_compiler::diagnostics::Span;
use byard_compiler::interp::theme::Theme;
use byard_compiler::parser::ast::{Member, Type, walk_elements};
use byard_compiler::resolve::{ResolvedProgram, SourceMap};
use byard_compiler::vector::{bake_fields, collect_static_vector_refs};
use byard_compiler::wire::Views;
use byard_web::bundle::{Bundle, Http, Sources, body_face};
use byard_web::site::{self, Page, Paper};
use sha2::{Digest as _, Sha256};

use super::check::print_diagnostics;
use super::shot::Project;
use crate::manifest::Manifest;
use crate::style;

/// The face a program is given when its theme declares none for body text, in
/// place of the system's (Manrope, under the SIL Open Font License, which the
/// file carries in its names).
const FACE: &[u8] = include_bytes!("../../examples/assets/fonts/Manrope-Variable.ttf");

/// The kinds of picture `Image` reads.
const PICTURES: [&str; 3] = ["png", "jpg", "jpeg"];

/// The module's files, as `wasm-bindgen` names them: for WebGPU, and for
/// WebGL2. A page loads one of the two.
const MODULE: [&str; 4] = [
    "byard_web.js",
    "byard_web_bg.wasm",
    "byard_web_gl.js",
    "byard_web_gl_bg.wasm",
];

/// The name of the module's crate, and of the profile it is built with.
const CRATE: &str = "byard-web";

/// Builds the project at `file` for the web into `out`, with the module in
/// `engine` or, from a checkout, one built here.
pub fn run(file: Option<&Path>, out: Option<&Path>, engine: Option<&Path>) -> Result<(), String> {
    let (mut manifest, program, told) = Project::load(file, "build")?.into_parts();
    let refused = refusals(&manifest, &program, &told);
    if !refused.is_empty() {
        for why in &refused {
            style::err(why);
        }
        return Err(format!("not built: {} of these", refused.len()));
    }
    for why in warnings(&program, &manifest.theme) {
        style::warn(&why);
    }

    let default = manifest.project_root.join(".byard/web");
    let out = out.unwrap_or(&default);
    let title = manifest
        .bundle
        .name
        .take()
        .unwrap_or_else(|| String::from(&*manifest.name));
    let summary = manifest.bundle.summary.take();
    let (light, dark) = papers(&manifest.theme);

    let mut files = module(engine)?;
    files.push(("byard.js".to_string(), site::LOADER.into()));
    let (icon, picture) = manifest
        .icon
        .as_deref()
        .and_then(|icon| {
            let kind = icon.extension()?.to_str()?;
            Some((format!("icon.{kind}"), std::fs::read(icon).ok()?))
        })
        .unwrap_or_else(|| ("icon.png".to_string(), byard_project::icon::WINDOW.into()));
    files.push((String::from(&*icon), picture));
    for name in pictures(&manifest.project_root, &program.source_map) {
        let from = manifest.project_root.join(&name);
        let bytes = std::fs::read(&from).map_err(|e| format!("{}: {e}", from.display()))?;
        files.push((name, bytes));
    }
    files.push((
        "app.byweb".to_string(),
        bundle(manifest, program)?.to_bytes(),
    ));

    let build = fingerprint(&files);
    let page = site::index(Page {
        title: &title,
        summary: summary.as_deref(),
        icon: &icon,
        light,
        dark,
        build: &build,
    });
    files.push(("index.html".to_string(), page.into_bytes()));

    files.sort();
    // What a first visit downloads, with WebGPU and with WebGL2.
    let mut sent = [0, 0];
    style::fact("Web", &out.display().to_string());
    for (name, bytes) in &files {
        let to = out.join(name);
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        std::fs::write(&to, bytes).map_err(|e| format!("{}: {e}", to.display()))?;
        let zipped = zipped(bytes)?;
        if name.starts_with("byard_web_gl") {
            sent[1] += zipped;
        } else if name.starts_with("byard_web") {
            sent[0] += zipped;
        } else {
            sent = sent.map(|sum| sum + zipped);
        }
        println!(
            "  {name:<24} {:>9} kB {:>9} kB gzipped",
            kilobytes(bytes.len()),
            kilobytes(zipped)
        );
    }
    for (with, sent) in ["with WebGPU", "with WebGL2"].into_iter().zip(sent) {
        println!(
            "  {:<24} {:>9}    {:>9} kB gzipped",
            format!("a visit {with}"),
            "",
            kilobytes(sent)
        );
    }
    Ok(())
}

/// The program as the page reads it.
fn bundle(manifest: Manifest, program: ResolvedProgram) -> Result<Bundle, String> {
    let sources = Sources::new(&program.source_map);
    let failed = |errors: &[CompileError]| {
        print_diagnostics(errors, &program.source_map, false);
        format!("{} icon(s) cannot be drawn in a page", errors.len())
    };
    let (refs, errors) = collect_static_vector_refs(&program.views, &manifest.vector_includes);
    if !errors.is_empty() {
        return Err(failed(&errors));
    }
    let cache = manifest.project_root.join(".byard/cache/vectors");
    let icons = bake_fields(refs, &manifest.project_root, Some(&cache)).map_err(|e| failed(&e))?;
    Ok(Bundle {
        id: manifest.bundle.id.unwrap_or(manifest.name),
        views: Views(program.views),
        face: body_face(&manifest.theme).is_none().then(|| FACE.into()),
        theme: manifest.theme,
        http: Http {
            base_url: manifest.http.base_url,
            hosts: manifest.http.hosts,
        },
        open_schemes: manifest.system.open_schemes,
        icons,
        sources,
    })
}

/// What the program asks for that a page has no way to give, each with where.
fn refusals(manifest: &Manifest, program: &ResolvedProgram, told: &[CompileError]) -> Vec<String> {
    let map = &program.source_map;
    let mut out = Vec::new();
    let shape = byard_compiler::surfaces::surface_shape(&program.views);
    if shape.is_multi() {
        let what = if shape.has_panel { "Panel" } else { "Window" };
        out.push(format!(
            "this program writes its own `{what}`s, and a page is one surface: give the web a \
             view that draws the contents, without them"
        ));
    }
    let drawn: BTreeSet<&str> = manifest
        .native_views
        .iter()
        .chain(&manifest.platform_views)
        .map(|view| view.name.as_str())
        .collect();
    for view in &program.views {
        walk_elements(&view.body, &mut |el| {
            if el.declaration.is_some() || drawn.contains(el.name.as_str()) {
                out.push(format!(
                    "{}: `{}` is drawn in Rust (`[native_views]` or `[platform_views]`), and a \
                     page has no Rust of the app's",
                    place(map, el.span),
                    el.name.as_str()
                ));
            }
        });
        for member in &view.body {
            if let Member::Inject {
                ty: Type::Named { name, span, .. },
                ..
            } = member
                && (map
                    .controllers_at(*span)
                    .is_some_and(|known| known.contains_key(name.as_str()))
                    || told.iter().any(|e| {
                        matches!(e, CompileError::UncheckableInject { span: at, .. } if at.start <= span.start && span.end <= at.end)
                    }))
            {
                out.push(format!(
                    "{}: `{}` is the app's own controller, which runs in a program beside it, and \
                     a page has none: ask a server for it with `Http`",
                    place(map, *span),
                    name.as_str()
                ));
            }
        }
    }
    out
}

/// What the program asks for that will not be there in some or all pages.
fn warnings(program: &ResolvedProgram, theme: &Theme) -> Vec<String> {
    let map = &program.source_map;
    let mut out = Vec::new();
    for view in &program.views {
        for member in &view.body {
            let Member::Inject {
                ty: Type::Named { name, .. },
                name: handle,
                span,
            } = member
            else {
                continue;
            };
            let Some((entry, _)) = map.locate(*span) else {
                continue;
            };
            if name.as_str() != "System" {
                continue;
            }
            for method in NOT_IN_A_PAGE {
                if entry
                    .source
                    .contains(&format!("{}.{method}(", handle.as_str()))
                {
                    out.push(format!(
                        "{}: `System.{method}` answers `err` with the kind `unsupported` in a page",
                        entry.file
                    ));
                }
            }
        }
    }
    let lacking = undrawn(map, theme);
    if !lacking.is_empty() {
        let shown: String = lacking.iter().take(12).collect();
        out.push(format!(
            "no font of the program has {} of the characters it writes ({shown}), and a page has \
             no fonts of the system to look in: add one that does to `[assets.fonts]`",
            lacking.len()
        ));
    }
    out.sort();
    out.dedup();
    out
}

/// What `System` does with the desktop, which a browser keeps to itself.
const NOT_IN_A_PAGE: [&str; 7] = [
    "reveal",
    "openFile",
    "saveFile",
    "pickFolder",
    "notify",
    "badge",
    "progress",
];

/// The characters the program writes that no face it carries has.
fn undrawn(map: &SourceMap, theme: &Theme) -> BTreeSet<char> {
    use fontcull_skrifa::{FontRef, MetadataProvider as _};

    let mut chars: BTreeSet<char> = map
        .entries()
        .iter()
        .flat_map(|entry| strings(&entry.source))
        .flat_map(str::chars)
        .filter(|c| !c.is_ascii() && !c.is_whitespace() && !c.is_control())
        .collect();
    let default = body_face(theme).is_none().then_some(FACE);
    let declared = theme.fonts().values().map(|font| &*font.bytes);
    for face in default.into_iter().chain(declared) {
        if let Ok(font) = FontRef::new(face) {
            let has = font.charmap();
            chars.retain(|c| has.map(*c).is_none());
        }
    }
    chars
}

/// The strings `source` writes, between their quotes.
fn strings(source: &str) -> impl Iterator<Item = &str> {
    use byard_compiler::lexer::{Token, lex};

    lex(source)
        .tokens
        .into_iter()
        .filter(|(token, _)| *token == Token::StrLit)
        .filter_map(|(_, span)| {
            let raw = source.get(span.start as usize..span.end as usize)?;
            raw.strip_prefix('"')?.strip_suffix('"')
        })
}

/// The project's pictures that the program names, by their path from the
/// project's root: `"art/cat.png"`, and for `"art/{name}.png"` every `.png` in
/// `art/`.
fn pictures(root: &Path, map: &SourceMap) -> Vec<String> {
    let written: Vec<&str> = map
        .entries()
        .iter()
        .flat_map(|entry| strings(&entry.source))
        .filter(|written| is_picture(written))
        .map(|written| written.trim_start_matches("./"))
        .collect();
    let mut there = Vec::new();
    if !written.is_empty() {
        picture_files(root, "", &mut there);
    }
    there.retain(|file| written.iter().any(|written| names(written, file)));
    there
}

fn is_picture(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, kind)| {
        PICTURES
            .iter()
            .any(|known| kind.eq_ignore_ascii_case(known))
    })
}

/// The pictures under `dir`, which is `at` from the project's root, leaving
/// out what is hidden and what was built.
fn picture_files(dir: &Path, at: &str, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name
            .to_str()
            .filter(|n| !n.starts_with('.') && *n != "target")
        else {
            continue;
        };
        let path = format!("{at}{name}");
        if entry.path().is_dir() {
            picture_files(&entry.path(), &format!("{path}/"), out);
        } else if is_picture(name) {
            out.push(path);
        }
    }
}

/// Whether the string `written` in a program may be the path `file` when it
/// runs: the same, with anything but a `/` where a value is written in.
fn names(written: &str, file: &str) -> bool {
    let Some((before, after)) = written.split_once('{') else {
        return written == file;
    };
    let Some(file) = file.strip_prefix(before) else {
        return false;
    };
    // The value may hold strings and braces of its own.
    let mut depth = 1;
    let end = after.find(|c| {
        depth += i32::from(c == '{') - i32::from(c == '}');
        depth == 0
    });
    let rest = end.map_or("", |end| &after[end + 1..]);
    let within = file.find('/').unwrap_or(file.len());
    (0..=within)
        .filter(|at| file.is_char_boundary(*at))
        .any(|at| names(rest, &file[at..]))
}

/// The module's files: those in `dir`, those of the release this command is
/// from, or built from the checkout it was built in.
fn module(dir: Option<&Path>) -> Result<Vec<(String, Vec<u8>)>, String> {
    if dir.is_none()
        && let Some(tag) = RELEASED
    {
        return released(tag);
    }
    let built;
    let dir = if let Some(dir) = dir {
        dir
    } else {
        built = build_module()?;
        &built
    };
    MODULE
        .into_iter()
        .map(|name| {
            let from = dir.join(name);
            std::fs::read(&from)
                .map(|bytes| (name.to_string(), bytes))
                .map_err(|e| {
                    format!(
                        "{}: {e}\nhint: `--engine` names the directory with {}",
                        from.display(),
                        MODULE.join(", ")
                    )
                })
        })
        .collect()
}

/// The `sha256:` tag of the archive with the module in the release this command
/// is from, which the release workflow builds first and says here. A command
/// from anywhere else has none.
const RELEASED: Option<&str> = option_env!("BYARD_WEB_MODULE");

/// The module of the release, downloaded the first time.
fn released(tag: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
    let version = byard_web::bundle::VERSION;
    let name = format!("byard-web-{version}.tar.gz");
    let url = format!(
        "{}/releases/download/v{version}/{name}",
        env!("CARGO_PKG_REPOSITORY")
    );
    let archive = byard_project::deps::fetch_pinned(&url, &name, tag).map_err(|e| {
        format!(
            "{e}\nhint: the module for the web is downloaded once; without a connection, \
             `--engine` names a directory with the files of that archive"
        )
    })?;
    byard_project::archive::files(&archive).map_err(|e| e.to_string())
}

/// Builds the module from the checkout, once for WebGPU and once for WebGL2,
/// which takes minutes the first time and nothing after that, and answers with
/// the directory both are in.
fn build_module() -> Result<PathBuf, String> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .filter(|dir| dir.join("crates/byard-web/Cargo.toml").is_file())
        .ok_or_else(|| {
            format!(
                "this `byard` is of no release and was not built in a checkout of Byard, so it \
                 has no module for the web to put in the build\nhint: `--engine` names a \
                 directory with {}, of byard {}",
                MODULE.join(", "),
                byard_web::bundle::VERSION
            )
        })?;
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| workspace.join("target"), PathBuf::from);
    let out = target.join("web-module");
    style::action("building the module for WebGPU");
    build_one(workspace, &target, &out, "byard_web", &[])?;
    style::action("building the module for WebGL2");
    build_one(
        workspace,
        &target,
        &out,
        "byard_web_gl",
        &["--features", "webgl"],
    )?;
    Ok(out)
}

/// Builds the module with `features` and writes it into `out` as `name`.
fn build_one(
    workspace: &Path,
    target: &Path,
    out: &Path,
    name: &str,
    features: &[&str],
) -> Result<(), String> {
    let status = std::process::Command::new("cargo")
        .current_dir(workspace)
        .args(["rustc", "--locked", "-p", CRATE, "--lib"])
        .args(["--profile", "web", "--target", "wasm32-unknown-unknown"])
        .args(["--crate-type", "cdylib"])
        .args(features)
        .arg("--target-dir")
        .arg(target)
        .status()
        .map_err(|e| format!("could not run cargo: {e}"))?;
    if !status.success() {
        return Err(
            "the module did not build\nhint: `rustup target add wasm32-unknown-unknown` if the \
             target is missing"
                .into(),
        );
    }
    let status = std::process::Command::new("wasm-bindgen")
        .args(["--target", "web", "--no-typescript"])
        .args(["--out-name", name, "--out-dir"])
        .arg(out)
        .arg(target.join("wasm32-unknown-unknown/web/byard_web.wasm"))
        .status()
        .map_err(|e| {
            format!(
                "could not run wasm-bindgen: {e}\nhint: `cargo install wasm-bindgen-cli --locked \
                 --version {WASM_BINDGEN}`"
            )
        })?;
    if !status.success() {
        return Err(format!(
            "wasm-bindgen could not read the module\nhint: it has to be version {WASM_BINDGEN}: \
             `cargo install wasm-bindgen-cli --locked --version {WASM_BINDGEN}`"
        ));
    }
    Ok(())
}

/// The version of `wasm-bindgen` in `Cargo.lock`, which the command that
/// writes the glue has to be of.
const WASM_BINDGEN: &str = "0.2.125";

/// What tells these files from any others.
fn fingerprint(files: &[(String, Vec<u8>)]) -> String {
    let mut hash = Sha256::new();
    for (name, bytes) in files {
        hash.update(name.as_bytes());
        hash.update(bytes.len().to_le_bytes());
        hash.update(bytes);
    }
    let whole = format!("{:x}", hash.finalize());
    String::from(&whole[..12])
}

/// How many bytes a host that compresses sends for `bytes`.
fn zipped(bytes: &[u8]) -> Result<usize, String> {
    let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    out.write_all(bytes).map_err(|e| e.to_string())?;
    out.finish().map(|z| z.len()).map_err(|e| e.to_string())
}

fn kilobytes(bytes: usize) -> usize {
    bytes.div_ceil(1000)
}

/// What the page is painted with until the program draws, in the light and in
/// the dark.
fn papers(theme: &Theme) -> (Paper, Paper) {
    let rgb = |color: Option<i64>, or: u32| color.and_then(|c| u32::try_from(c).ok()).unwrap_or(or);
    let paper = |dark| Paper {
        background: rgb(
            theme
                .color("background", dark)
                .or_else(|| theme.color("surface", dark)),
            if dark { 0 } else { 0x00FF_FFFF },
        ),
        ink: rgb(
            theme.color("onSurface", dark),
            if dark { 0x00FF_FFFF } else { 0 },
        ),
    };
    if theme.follows_system {
        (paper(false), paper(true))
    } else {
        (paper(theme.active_dark), paper(theme.active_dark))
    }
}

/// `main.byd:12:5`, where `span` is.
fn place(map: &SourceMap, span: Span) -> String {
    let Some((entry, local)) = map.locate(span) else {
        return "somewhere".into();
    };
    let before = entry.source.get(..local.start as usize).unwrap_or_default();
    let line = before.matches('\n').count() + 1;
    let column = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
    format!("{}:{line}:{column}", entry.file)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A project in a directory of its own, gone when this is.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str, files: &[(&str, &str)]) -> Self {
            let dir = std::env::temp_dir().join(format!("byard_web_{name}_{}", std::process::id()));
            for (path, text) in files {
                let path = dir.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            Self(dir)
        }

        fn build(&self) -> Result<PathBuf, String> {
            let out = self.0.join("out");
            run(Some(&self.0), Some(&out), Some(&self.0.join("engine"))).map(|()| out)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const PROJECT: &str = "[project]\nname = \"cats\"\nentry = \"src/main.byd\"\n\n\
         [bundle]\nname = \"Cats & more\"\nid = \"dev.byard.cats\"\n";
    const ENGINE: [(&str, &str); 4] = [
        ("engine/byard_web_gl.js", "export {}"),
        ("engine/byard_web_gl_bg.wasm", "\0asm"),
        ("engine/byard_web.js", "export {}"),
        ("engine/byard_web_bg.wasm", "\0asm"),
    ];

    #[test]
    fn a_build_holds_the_program_and_the_pictures_it_names() {
        let main = "View Main() {\n    var which = \"tom\"\n    Column {\n        \
                    Image(\"art/{which}.png\") #[width: 8, height: 8]\n        \
                    Image(\"logo.jpg\") #[width: 8, height: 8]\n        \
                    VectorIcon(\"dot.svg\") #[size: 8]\n    }\n}\n";
        let mut files = vec![
            ("byard.toml", PROJECT),
            ("src/main.byd", main),
            ("art/tom.png", "tom"),
            ("art/kit.png", "kit"),
            ("art/more/deep.png", "not named"),
            ("art/notes.txt", "private"),
            ("logo.jpg", "logo"),
            ("other.png", "not named"),
            (
                "dot.svg",
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><path d="M1 1H7V7H1Z" fill="#000"/></svg>"##,
            ),
        ];
        files.extend(ENGINE);
        let project = Scratch::new("build", &files);
        let out = project.build().unwrap();

        let mut there = Vec::new();
        picture_files(&out, "", &mut there);
        there.sort();
        assert_eq!(
            there,
            ["art/kit.png", "art/tom.png", "icon.png", "logo.jpg"]
        );
        let icon = std::fs::read(out.join("icon.png")).unwrap();
        assert!(
            icon == byard_project::icon::WINDOW,
            "it names none of its own"
        );
        assert!(!out.join("art/notes.txt").exists());

        let page = std::fs::read_to_string(out.join("index.html")).unwrap();
        assert!(page.contains("<title>Cats &amp; more</title>"), "{page}");
        assert!(out.join("byard.js").is_file());
        assert!(out.join("byard_web_bg.wasm").is_file());
        assert!(out.join("byard_web_gl_bg.wasm").is_file());

        let bundle = std::fs::read(out.join("app.byweb")).unwrap();
        let bundle = Bundle::from_bytes(&bundle).unwrap();
        assert_eq!(bundle.id, "dev.byard.cats");
        assert_eq!(bundle.icons.len(), 1);
        assert_eq!(bundle.icons[0].0, "dot.svg");
        assert_eq!(bundle.faces().count(), 1, "a face for the text");
        assert_eq!(bundle.views.0[0].name.as_str(), "Main");
    }

    /// The refusals of a program with this in `main.byd`.
    fn refused(name: &str, manifest: &str, main: &str) -> Vec<String> {
        let files = [("byard.toml", manifest), ("src/main.byd", main)];
        let project = Scratch::new(name, &files);
        let (manifest, program, told) = Project::load(Some(&project.0), "build")
            .unwrap()
            .into_parts();
        refusals(&manifest, &program, &told)
    }

    #[test]
    fn what_a_page_cannot_give_is_refused_with_its_place() {
        let window = refused(
            "window",
            PROJECT,
            "View Main() {\n    Window #[title: \"a\"] { Text(\"a\") }\n    \
             Window #[title: \"b\"] { Text(\"b\") }\n}\n",
        );
        assert_eq!(window.len(), 1, "{window:?}");
        assert!(window[0].contains("`Window`"), "{window:?}");

        let native = format!("{PROJECT}\n[native_views.Map]\nzoom = \"float\"\n");
        let native = refused(
            "native",
            &native,
            "View Main() {\n    Map #[zoom: 2.0]\n}\n",
        );
        assert_eq!(native.len(), 1, "{native:?}");
        assert!(native[0].starts_with("main.byd:2:5: `Map`"), "{native:?}");

        let controller = refused(
            "controller",
            PROJECT,
            "View Main() {\n    inject Weather as w\n    Text(\"a\") #[tap => w.refresh()]\n}\n",
        );
        assert_eq!(controller.len(), 1, "{controller:?}");
        assert!(controller[0].contains("`Weather`"), "{controller:?}");

        let desktop = format!("{PROJECT}\n[desktop]\nservices = [\"Clock\"]\n");
        let service = "View Main() {\n    inject Clock as clock\n    Text(\"a\")\n}\n";
        let service = refused("service", &desktop, service);
        assert_eq!(service.len(), 1, "{service:?}");
        assert!(service[0].contains("`Clock`"), "{service:?}");

        let fine = "View Main() {\n    inject Http as http\n    inject Store as store\n    \
                    Text(\"a\") #[tap => store.set(\"a\", \"b\")]\n}\n";
        assert_eq!(refused("fine", PROJECT, fine), Vec::<String>::new());
    }

    #[test]
    fn what_may_be_missing_in_a_page_is_warned_about() {
        let main = "View Main() {\n    inject System as system\n    \
                    Text(\"猫 cat\") #[tap => system.badge(\"1\")]\n}\n";
        let project = Scratch::new("warn", &[("byard.toml", PROJECT), ("src/main.byd", main)]);
        let (manifest, program, _) = Project::load(Some(&project.0), "build")
            .unwrap()
            .into_parts();
        let warned = warnings(&program, &manifest.theme);
        assert_eq!(warned.len(), 2, "{warned:?}");
        assert!(warned[0].contains("`System.badge`"), "{warned:?}");
        assert!(
            warned[1].contains('猫') && !warned[1].contains("cat"),
            "{warned:?}"
        );
    }

    #[test]
    fn a_written_path_names_the_files_it_may_be() {
        assert!(names("art/cat.png", "art/cat.png"));
        assert!(!names("art/cat.png", "art/cat2.png"));
        assert!(names("art/{name}.png", "art/cat.png"));
        assert!(names("{dir}/{name}.png", "art/cat.png"));
        assert!(names("art/{of(\"{a}\")}-{n}.png", "art/cat-2.png"));
        assert!(!names("art/{name}.png", "art/more/cat.png"));
        assert!(!names("art/{name}.png", "art/cat.jpg"));
    }

    /// The hint names the version that can read the module, which is the one
    /// the workspace builds with.
    #[test]
    fn the_wasm_bindgen_to_install_is_the_one_in_the_lock_file() {
        let lock = include_str!("../../../../Cargo.lock");
        let entry = format!("name = \"wasm-bindgen\"\nversion = \"{WASM_BINDGEN}\"");
        assert!(lock.contains(&entry), "{WASM_BINDGEN} is not in Cargo.lock");
    }
}
