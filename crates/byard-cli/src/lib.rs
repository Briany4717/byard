//! `byard`, the Byard UI framework CLI.
//!
//! The command is installed with `cargo install byard`: the `byard` crate's
//! binary calls [`main`]. This crate is that command as a library, so the
//! façade can carry it without a second copy, and so this repository's own
//! tests can run it as `byard-cli`.
//!
//! See RFC-0006 for the full design rationale.

#![allow(clippy::missing_errors_doc)]

use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};

mod capabilities;
use byard_project::{archive, manifest};
mod commands;
mod deps;
mod hud;
mod iconfont;
mod statusline;
mod style;
mod telemetry_overlay;

#[derive(Parser)]
#[command(
    name = "byard",
    version,
    about = "The Byard UI framework CLI",
    long_about = None,
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
#[allow(
    clippy::large_enum_variant,
    reason = "parsed once from the command line and matched once; boxing `shot`'s options would \
              cost a branch of indirection for nothing. It trips only on Windows, where a \
              `PathBuf` is larger"
)]
enum Command {
    /// Scaffold a new Byard project.
    New {
        /// Name of the project (used as the directory name).
        name: String,
        /// What it begins as: `screen`, a view with previews, `list`, a list that is
        /// kept between runs, or `blank`.
        #[arg(long, value_name = "STARTER")]
        starter: Option<String>,
    },
    /// Start the dev window with live hot-reload.
    Dev {
        /// Path to a `.byd` file. Defaults to `entry` in `byard.toml`.
        file: Option<PathBuf>,
        /// Deliver a deep-link URL at startup, as an OS intent would
        /// (RFC-0026): `--deep-link byard://item/42`.
        #[arg(long, value_name = "URL")]
        deep_link: Option<String>,
        /// Write a Chrome Trace Event file (RFC-0030 §V5). Open it in
        /// Perfetto, `chrome://tracing` or speedscope for a flame chart.
        #[arg(long, value_name = "PATH")]
        trace: Option<PathBuf>,
        /// Start with the expanded per-scope profile block instead of the
        /// one-line statusline (RFC-0030 §V1). Toggle at runtime with
        /// `Mod+Shift+P`.
        #[arg(long)]
        profile: bool,
        /// Run with no desktop: every service says what this file does, and
        /// what is called is written down. `sample` is an ordinary working
        /// day that comes with Byard.
        #[arg(long, value_name = "SCENE")]
        desktop: Option<String>,
    },
    /// Run a project that has no Rust of its own: its window or its panels,
    /// with the desktop's services it declares and no tools. A file that is
    /// saved is loaded, and one that does not check leaves what runs as it is.
    Run {
        /// The project directory, `byard.toml` or a `.byd` file. Defaults to
        /// the current project.
        path: Option<PathBuf>,
        /// Ask the instance that is running to end, and take its place.
        #[arg(long)]
        replace: bool,
        /// Run with no desktop: every service says what this file does, and
        /// what is called is written down. `sample` is an ordinary working
        /// day that comes with Byard.
        #[arg(long, value_name = "SCENE")]
        desktop: Option<String>,
    },
    /// Call a command of an app that is running (`desk --call volume 0.05`),
    /// and print what it answers. Exits 1 when there is no such command, 2
    /// when the app is not running and 3 when it takes more than 2 seconds.
    Call {
        /// The app: the project's name for one that `byard run` runs.
        app: String,
        /// The command and its arguments. Without them, lists the commands.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        words: Vec<String>,
    },
    /// Parse and validate without opening a window (CI-friendly).
    Check {
        /// One line per diagnostic, with no caret block beneath it, the
        /// pre-RFC-0030 shape, for scripts (RFC-0006 C3).
        #[arg(long)]
        short: bool,
        /// Path to a `.byd` file. Defaults to `entry` in `byard.toml`.
        file: Option<PathBuf>,
    },
    /// Format `.byd` files in place, with the one layout there is.
    Fmt {
        /// Files, or directories to format. A project directory covers its
        /// entry directory and its path dependencies; any other directory,
        /// every `.byd` under it. Defaults to the current project.
        paths: Vec<PathBuf>,
        /// Change nothing: list the files that are not formatted, and exit
        /// 1 if there are any.
        #[arg(long)]
        check: bool,
        /// Read one file's source from standard input and write it formatted
        /// to standard output. With `--check`, writes nothing and exits 1 if
        /// it is not formatted.
        #[arg(long, conflicts_with = "paths")]
        stdin: bool,
    },
    /// Move a project to the next byld edition: rewrite its sources so they
    /// mean what they meant, and name the edition in `byard.toml`.
    Fix {
        /// The project directory. Defaults to the current project.
        path: Option<PathBuf>,
    },
    /// Bake vector assets, compile a supported Byld view to native code, or
    /// build the program for a browser.
    #[command(group(clap::ArgGroup::new("whole").args(["aot", "web"])))]
    Build {
        /// Emit a strict native Rust view module on stdout instead of baking vectors.
        #[arg(long, conflicts_with = "aot")]
        emit_rust: bool,
        /// Emit a complete Rust entry point for a native Byard window on stdout.
        #[arg(long, conflicts_with_all = ["emit_rust", "aot"])]
        emit_window: bool,
        /// Compile a standalone native executable using the local Byard checkout.
        #[arg(long)]
        aot: bool,
        /// Build the program for a browser: a directory any static host can
        /// serve, `.byard/web` unless `--output` names another.
        #[arg(long, conflicts_with_all = ["emit_rust", "emit_window", "aot", "source_map"])]
        web: bool,
        /// The directory with the module for the web, instead of the one of
        /// this `byard`'s release or checkout.
        #[arg(long, value_name = "DIR", requires = "web")]
        engine: Option<PathBuf>,
        /// Destination executable for --aot, or directory for --web.
        #[arg(short, long, value_name = "PATH", requires = "whole")]
        output: Option<PathBuf>,
        /// Write source locations for the generated native code.
        #[arg(long, value_name = "PATH")]
        source_map: Option<PathBuf>,
        /// Path to a `.byd` file or project dir. Defaults to `byard.toml`.
        file: Option<PathBuf>,
    },
    /// Package a built app with its project, to run where its sources are
    /// not: a `.app` on macOS, a directory elsewhere, or with `--layout
    /// linux` a freedesktop.org prefix with a launcher entry and icons.
    Bundle {
        /// The project directory or `byard.toml`. Defaults to the current
        /// project.
        path: Option<PathBuf>,
        /// The app's executable, built (`cargo build --release`).
        #[arg(long, value_name = "EXE", required_unless_present = "aot")]
        bin: Option<PathBuf>,
        /// Leave the project out of the bundle: its view is native. Without `--bin`
        /// it is compiled here; with it, the executable has it already.
        #[arg(long)]
        aot: bool,
        /// Where to write the bundle. Defaults to the project's
        /// `.byard/bundle/`.
        #[arg(short, long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// The package's shape: `app`, `dir` or `linux`. Defaults to `app`
        /// on macOS and `dir` elsewhere.
        #[arg(long, value_enum)]
        layout: Option<commands::bundle::Layout>,
        /// Also pack the Linux layout as `<exe>-<version>-linux-<arch>.tar.gz`
        /// beside it, to unpack into a prefix (`tar xzf ... -C ~/.local`).
        #[arg(long)]
        archive: bool,
    },
    /// Add a dependency to byard.toml, then fetch and lock it (RFC-0008).
    #[command(alias = "install")]
    Add {
        /// Package name (a byld identifier, e.g. `material`).
        name: String,
        /// Use a local directory as the package source.
        #[arg(long)]
        path: Option<PathBuf>,
        /// Use a git repository as the package source.
        #[arg(long)]
        git: Option<String>,
        /// Pin the git source to a tag.
        #[arg(long, conflicts_with = "rev")]
        tag: Option<String>,
        /// Pin the git source to an exact commit.
        #[arg(long)]
        rev: Option<String>,
        /// Use a registry, a directory or an `http(s)://` URL.
        #[arg(long)]
        registry: Option<String>,
        /// The version requirement for `--registry` (Cargo's rules, e.g.
        /// `^0.3`). Defaults to `^` the newest version published.
        #[arg(long)]
        version: Option<String>,
    },
    /// Fetch dependencies and write byard.lock (the only lock writer).
    Get,
    /// Start Iris, the design and inspection tool, on the project
    /// (RFC-0077 §10). Says the command that installs it when it is missing.
    Iris {
        /// The project directory, `byard.toml` or a `.byd` file of it.
        /// Defaults to the start screen.
        path: Option<PathBuf>,
        /// Attach to the running app with this process id.
        #[arg(long, value_name = "PID")]
        attach: Option<u32>,
    },
    /// Start Estela, the studio for icons and drawings, on a file or on the
    /// start screen. Says the command that installs it when it is missing.
    Estela {
        /// The drawing file to open. Defaults to the start screen.
        file: Option<PathBuf>,
    },
    /// Render the project to a PNG, headlessly (no window).
    Shot {
        /// The project directory, `byard.toml` or `.byd`. Defaults to the
        /// current project.
        path: Option<PathBuf>,
        /// Draw this view instead of `Main`. It must take no required
        /// parameters.
        #[arg(long, value_name = "NAME")]
        view: Option<String>,
        /// Draw this preview instead of a view, by its address
        /// `View/name`, at its own size and scheme unless `--size`,
        /// `--dark` or `--light` says otherwise. Its `answer` clauses stand
        /// in for the controllers.
        #[arg(long, value_name = "VIEW/NAME", conflicts_with = "view")]
        preview: Option<String>,
        /// Draw every preview of the project into this directory, one PNG
        /// each, at `View/name.png`.
        #[arg(
            long,
            value_name = "DIR",
            conflicts_with_all = ["view", "preview", "out", "a11y"]
        )]
        previews: Option<PathBuf>,
        /// Where to write the PNG. Defaults to `shot.png`, unless `--a11y` is
        /// given: then no picture is drawn unless this asks for one.
        #[arg(short, long, value_name = "PNG")]
        out: Option<PathBuf>,
        /// Write the accessibility tree to a text file (role, name, value,
        /// state and bounds, one node a line; a control a screen reader could
        /// not name is marked `(unnamed)`).
        #[arg(long, value_name = "FILE")]
        a11y: Option<PathBuf>,
        /// Logical size, `WIDTHxHEIGHT`. Defaults to a preview's own size,
        /// else `1280x720`, as a window opens.
        #[arg(long, value_parser = parse_size)]
        size: Option<(u32, u32)>,
        /// Device pixels per logical pixel.
        #[arg(long, default_value_t = 2.0)]
        scale: f32,
        /// Milliseconds of app time to run first, so animations settle.
        #[arg(long, value_name = "MS", default_value_t = 1500)]
        at: u32,
        /// Fix the wall clock `now()` reads at this ISO time, such as
        /// `2026-11-05T09:00:00`. `--at` still advances it.
        #[arg(long, value_name = "ISO")]
        now: Option<String>,
        /// Force the dark scheme.
        #[arg(long, conflicts_with = "light")]
        dark: bool,
        /// Force the light scheme.
        #[arg(long)]
        light: bool,
        /// Draw it for a person who asked the system for less motion.
        #[arg(long)]
        reduced_motion: bool,
        /// Tap a logical point before the picture, `X,Y`; repeatable.
        #[arg(long, value_name = "X,Y", value_parser = parse_point)]
        tap: Vec<(f32, f32)>,
        /// Press at a point and keep the pointer down for the picture, `X,Y`,
        /// so `on pressed`, a press morph and a ripple show; use `--at` for
        /// how long it is held. Repeatable, in order with `--tap`.
        #[arg(long, value_name = "X,Y", value_parser = parse_point)]
        hold: Vec<(f32, f32)>,
        /// Release the pointer at a point, `X,Y`, ending a `--hold`: with a
        /// `--hover` between them, a drag. Repeatable, in order with `--tap`.
        #[arg(long, value_name = "X,Y", value_parser = parse_point)]
        release: Vec<(f32, f32)>,
        /// Move the pointer to a point without pressing, `X,Y`, so
        /// `on hover` shows. Repeatable, in order with `--tap`.
        #[arg(long, value_name = "X,Y", value_parser = parse_point)]
        hover: Vec<(f32, f32)>,
        /// Drag from one point to another before the picture, `X,Y:X,Y`:
        /// a press at the first, eight moves, a release at the second.
        /// Repeatable, in order with `--tap`.
        #[arg(long, value_name = "X,Y:X,Y", value_parser = parse_drag)]
        drag: Vec<commands::shot::Drag>,
        /// Drop something at a point before the picture,
        /// `KIND:VALUE@X,Y`: `files:a.txt,b.txt@10,20`,
        /// `urls:https://byard.dev@10,20`, `text:hello@10,20` or
        /// `image:1,2,3@10,20`. Repeatable, in order with `--tap`.
        #[arg(long, value_name = "KIND:VALUE@X,Y", value_parser = parse_drop)]
        drop: Vec<byard_core::DropData>,
        /// Press a key before the picture, like `Left`, `shift+Left` or
        /// `mod+a`; repeatable. Applied in order with `--tap` and `--type`.
        #[arg(long, value_name = "KEY", value_parser = parse_key)]
        key: Vec<commands::shot::Key>,
        /// Type text before the picture; repeatable. Applied in order with
        /// `--tap` and `--key`.
        #[arg(long = "type", value_name = "TEXT")]
        type_text: Vec<String>,
        /// Let this many milliseconds of app time pass before the next input
        /// (or the picture); repeatable, in order with `--tap`.
        #[arg(long, value_name = "MS")]
        wait: Vec<u32>,
        /// Pinch by this scale factor before the picture, as a whole gesture
        /// where the pointer is (the last pointer step, or the middle);
        /// repeatable, in order with `--tap` (RFC-0073 §3).
        #[arg(long, value_name = "SCALE")]
        pinch: Vec<f32>,
        /// Rotate by this many degrees before the picture; repeatable, in
        /// order with `--tap`.
        #[arg(long, value_name = "DEGREES")]
        rotate: Vec<f32>,
        /// Swipe in a direction before the picture, `left`, `right`, `up` or
        /// `down`; repeatable, in order with `--tap`.
        #[arg(long, value_name = "DIRECTION", value_parser = parse_swipe)]
        swipe: Vec<byard_core::SwipeDirection>,
        /// Smart zoom at a logical point before the picture, `X,Y`;
        /// repeatable, in order with `--tap`.
        #[arg(long = "smart-zoom", value_name = "X,Y", value_parser = parse_point)]
        smart_zoom: Vec<(f32, f32)>,
        /// In a program with several windows (`Window`), the one to draw: its
        /// `as` name, else its title. The taps and keys are for it too. A
        /// program with one window draws it with no flag; with several, this
        /// is required for a picture.
        #[arg(long, value_name = "NAME")]
        surface: Option<String>,
        /// The screens a program of windows and panels is drawn on,
        /// `NAME:WxH[@SCALE][+X+Y]`, separated by commas: `WxH` is the mode in
        /// device pixels, so the logical size is that divided by the scale,
        /// and a screen with no `+X+Y` sits right of the one before. The
        /// default is one `screen-1` of `--size`. Without `--surface` the
        /// picture is the screens side by side with every surface on them, over
        /// a checkerboard; taps and the rest are points of the screens.
        #[arg(long, value_name = "SCREENS", value_parser = parse_screens_arg)]
        screens: Option<ScreensArg>,
        /// The screen to draw alone, or, with `--surface`, whose instance of a
        /// surface made once per screen.
        #[arg(long, value_name = "NAME")]
        screen: Option<String>,
        /// Draw it with no desktop: every service says what this file does. `sample` is an ordinary working
        /// day that comes with Byard.
        #[arg(long, value_name = "SCENE")]
        desktop: Option<String>,
    },
    /// Run the project's scenario files, `tests/*.toml`, without a window or
    /// a GPU (RFC-0058).
    Test {
        /// The project directory or `byard.toml`. Defaults to the current
        /// project.
        path: Option<PathBuf>,
        /// Run only the tests whose `file::name` contains this text.
        #[arg(long, value_name = "TEXT")]
        filter: Option<String>,
        /// Also write each test's final picture to this directory, when
        /// there is a GPU.
        #[arg(long, value_name = "DIR")]
        shots: Option<PathBuf>,
        /// The scene of the tests that name none (`desktop = "day.json"`):
        /// every service says what this file does.
        #[arg(long, value_name = "SCENE")]
        desktop: Option<String>,
    },
    /// Publish the package in this directory to a registry (RFC-0008).
    Publish {
        /// The package directory. Defaults to the current directory.
        package: Option<PathBuf>,
        /// The registry directory. Defaults to `BYARD_REGISTRY`.
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,
    },
    /// Write or check `controllers/<Name>.json` descriptor files for the project's controllers
    Controllers {
        /// Exit 1 without writing if any descriptor file is missing or out of date
        #[arg(long)]
        check: bool,
        /// Binary target to run when the package has more than one
        #[arg(long)]
        bin: Option<String>,
        /// Project directory or `byard.toml` (defaults to the current directory)
        path: Option<PathBuf>,
    },
    /// Remove generated artifacts and caches under `.byard/` (RFC-0009 §5).
    Clean {
        /// Path to a `.byd` file or project dir. Defaults to `byard.toml`.
        file: Option<PathBuf>,
    },
    /// Write the Markdown page of the project or package: every view,
    /// function, type, enum, context, store and constant it makes public,
    /// with its signature and what its `///` comment says.
    Doc {
        /// The project directory or `byard.toml`. Defaults to the current
        /// project.
        path: Option<PathBuf>,
        /// Where to write the page. Defaults to printing it.
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Say what an error means: the name in its brackets, as in
    /// `error[UnknownAttribute]`, gives its section of the error index.
    Explain {
        /// The error's name (`UnknownAttribute`).
        name: String,
    },
}

/// The list `--screens` takes, as one value (clap would read a `Vec` as
/// several).
#[derive(Clone, Debug)]
struct ScreensArg(Vec<byard_core::ScreenInfo>);

/// `NAME:WxH[@SCALE][+X+Y], …`, for `byard shot --screens`.
fn parse_screens_arg(s: &str) -> Result<ScreensArg, String> {
    commands::screens::parse_screens(s).map(ScreensArg)
}

/// `WIDTHxHEIGHT`, for `byard shot --size`.
fn parse_size(s: &str) -> Result<(u32, u32), String> {
    let (w, h) = s
        .split_once('x')
        .ok_or("expected WIDTHxHEIGHT, like 1280x720")?;
    Ok((
        w.trim()
            .parse()
            .map_err(|_| format!("`{w}` is not a width"))?,
        h.trim()
            .parse()
            .map_err(|_| format!("`{h}` is not a height"))?,
    ))
}

/// `X,Y`, for `byard shot --tap`.
fn parse_point(s: &str) -> Result<(f32, f32), String> {
    let (x, y) = s.split_once(',').ok_or("expected X,Y, like 120,840")?;
    Ok((
        x.trim()
            .parse()
            .map_err(|_| format!("`{x}` is not a number"))?,
        y.trim()
            .parse()
            .map_err(|_| format!("`{y}` is not a number"))?,
    ))
}

/// A swipe direction, for `byard shot --swipe`.
fn parse_swipe(s: &str) -> Result<byard_core::SwipeDirection, String> {
    match s.to_ascii_lowercase().as_str() {
        "left" => Ok(byard_core::SwipeDirection::Left),
        "right" => Ok(byard_core::SwipeDirection::Right),
        "up" => Ok(byard_core::SwipeDirection::Up),
        "down" => Ok(byard_core::SwipeDirection::Down),
        other => Err(format!(
            "`{other}` is not a swipe direction; use left, right, up or down"
        )),
    }
}

/// `X,Y:X,Y`, for `byard shot --drag`.
fn parse_drag(s: &str) -> Result<commands::shot::Drag, String> {
    let (from, to) = s
        .split_once(':')
        .ok_or("expected X,Y:X,Y, like 200,600:200,300")?;
    Ok((parse_point(from)?, parse_point(to)?))
}

/// `KIND:VALUE@X,Y`, for `byard shot --drop`: what is dropped, and where.
fn parse_drop(s: &str) -> Result<byard_core::DropData, String> {
    let shape = || "expected KIND:VALUE@X,Y, like files:a.txt@10,20".to_string();
    let (head, at) = s.rsplit_once('@').ok_or_else(shape)?;
    let at = parse_point(at)?;
    let (kind, value) = head.split_once(':').ok_or_else(shape)?;
    let mut data = byard_core::DropData {
        at,
        ..byard_core::DropData::default()
    };
    let list = |value: &str| -> Vec<String> {
        value
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
            .collect()
    };
    match kind {
        "files" => data.files = list(value),
        "urls" => data.urls = list(value),
        "text" => data.text = Some(value.to_string()),
        "image" => {
            data.image = Some(
                value
                    .split(',')
                    .map(|b| {
                        b.trim()
                            .parse::<u8>()
                            .map_err(|_| format!("`{b}` is not a byte (0 to 255)"))
                    })
                    .collect::<Result<Vec<u8>, String>>()?,
            );
        }
        other => {
            return Err(format!(
                "`{other}` is not a drop kind; use files, urls, text or image"
            ));
        }
    }
    if data.is_empty() {
        return Err("the drop carries nothing".to_string());
    }
    Ok(data)
}

/// A key chord, for `byard shot --key`.
fn parse_key(s: &str) -> Result<commands::shot::Key, String> {
    let (mods, name) = byard_core::KeyModifiers::parse_chord(s)?;
    Ok(commands::shot::Key { name, mods })
}

/// The taps, keys and typed text of `byard shot`, in the order they were
/// written on the command line. clap collects each flag into its own list, so
/// the order between lists is read back from the positions it recorded.
#[allow(clippy::too_many_arguments)]
fn shot_steps(
    matches: &clap::ArgMatches,
    taps: &[(f32, f32)],
    holds: &[(f32, f32)],
    releases: &[(f32, f32)],
    hovers: &[(f32, f32)],
    drags: &[commands::shot::Drag],
    drops: &[byard_core::DropData],
    keys: &[commands::shot::Key],
    typed: &[String],
    waits: &[u32],
    pinches: &[f32],
    rotations: &[f32],
    swipes: &[byard_core::SwipeDirection],
    smart_zooms: &[(f32, f32)],
) -> Vec<commands::shot::Step> {
    use commands::shot::Step;
    let Some(shot) = matches.subcommand_matches("shot") else {
        return Vec::new();
    };
    let at = |id: &str| -> Vec<usize> {
        shot.indices_of(id)
            .map(Iterator::collect)
            .unwrap_or_default()
    };
    let mut steps: Vec<(usize, Step)> = Vec::new();
    steps.extend(
        at("tap")
            .into_iter()
            .zip(taps)
            .map(|(i, &(x, y))| (i, Step::Tap(x, y))),
    );
    steps.extend(
        at("hold")
            .into_iter()
            .zip(holds)
            .map(|(i, &(x, y))| (i, Step::Hold(x, y))),
    );
    steps.extend(
        at("release")
            .into_iter()
            .zip(releases)
            .map(|(i, &(x, y))| (i, Step::Release(x, y))),
    );
    steps.extend(
        at("hover")
            .into_iter()
            .zip(hovers)
            .map(|(i, &(x, y))| (i, Step::Hover(x, y))),
    );
    steps.extend(
        at("drag")
            .into_iter()
            .zip(drags)
            .map(|(i, &(from, to))| (i, Step::Drag(from, to))),
    );
    steps.extend(
        at("drop")
            .into_iter()
            .zip(drops)
            .map(|(i, d)| (i, Step::Drop(d.clone()))),
    );
    steps.extend(
        at("key")
            .into_iter()
            .zip(keys)
            .map(|(i, k)| (i, Step::Key(k.clone()))),
    );
    steps.extend(
        at("type_text")
            .into_iter()
            .zip(typed)
            .map(|(i, t)| (i, Step::Type(t.clone()))),
    );
    steps.extend(
        at("wait")
            .into_iter()
            .zip(waits)
            .map(|(i, &ms)| (i, Step::Wait(ms))),
    );
    steps.extend(
        at("pinch")
            .into_iter()
            .zip(pinches)
            .map(|(i, &scale)| (i, Step::Pinch(scale))),
    );
    steps.extend(
        at("rotate")
            .into_iter()
            .zip(rotations)
            .map(|(i, &degrees)| (i, Step::Rotate(degrees))),
    );
    steps.extend(
        at("swipe")
            .into_iter()
            .zip(swipes)
            .map(|(i, &direction)| (i, Step::Swipe(direction))),
    );
    steps.extend(
        at("smart_zoom")
            .into_iter()
            .zip(smart_zooms)
            .map(|(i, &(x, y))| (i, Step::SmartZoom(x, y))),
    );
    steps.sort_by_key(|(i, _)| *i);
    steps.into_iter().map(|(_, s)| s).collect()
}

/// What `byard run` was asked.
pub struct Run {
    /// The project's `byard.toml`, or the `.byd` file it is.
    pub entry: PathBuf,
    /// Its name, which other programs call it by.
    pub name: String,
    /// Whether to take the place of the instance that is running.
    pub replace: bool,
    /// The desktop it is run in, when it is not the one there is.
    pub desktop: Option<byard_desktop::Scene>,
}

/// Runs a project as an app. The app's runner is above this crate, so whoever
/// calls [`main`] brings it.
pub type Runner = fn(Run) -> Result<(), String>;

/// Runs the `byard` command with the process's arguments, and exits with its
/// status. What the `byard` binary's `main` is. `runner` is what `byard run`
/// does.
#[allow(clippy::too_many_lines)]
pub fn main(runner: Runner) {
    // What an `AppView` starts is no command of a person's (RFC-0097).
    let mut args = std::env::args_os().skip(1);
    if args
        .next()
        .is_some_and(|arg| arg == byard_project::extension::INSIDE)
    {
        let project = args.next().map(std::path::PathBuf::from);
        if let Err(message) = commands::run::run(project.as_deref(), false, None, runner) {
            eprintln!("byard: {message}");
            std::process::exit(1);
        }
        return;
    }
    let matches = <Cli as clap::CommandFactory>::command().get_matches();
    let cli =
        <Cli as clap::FromArgMatches>::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    let result = match cli.command {
        Command::New { name, starter } => commands::new::run(&name, starter.as_deref()),
        Command::Dev {
            file,
            deep_link,
            trace,
            profile,
            desktop,
        } => commands::dev::run(commands::dev::Options {
            file: file.as_deref(),
            deep_link: deep_link.as_deref(),
            trace: trace.as_deref(),
            profile,
            desktop: desktop.as_deref(),
        }),
        Command::Run {
            path,
            replace,
            desktop,
        } => {
            let run = commands::run::run(path.as_deref(), replace, desktop.as_deref(), runner);
            run.map_err(|message| {
                // What it prints is the shell's own: a problem goes beside it.
                eprintln!("byard: {message}");
                String::new()
            })
        }
        Command::Call { app, words } => {
            std::process::exit(i32::from(byard_desktop::call(&app, &words)))
        }
        Command::Check { file, short } => commands::check::run(file.as_deref(), short),
        Command::Fmt {
            paths,
            check,
            stdin,
        } => {
            if stdin {
                commands::fmt::run_stdin(check)
            } else {
                commands::fmt::run(&paths, check)
            }
        }
        Command::Fix { path } => commands::fix::run(path.as_deref()),
        Command::Build {
            web: true,
            file,
            engine,
            output,
            ..
        } => commands::web::run(file.as_deref(), output.as_deref(), engine.as_deref()),
        Command::Build {
            file,
            emit_rust,
            emit_window,
            aot,
            output: destination,
            source_map,
            ..
        } => {
            use commands::build::Output;
            let output = if aot {
                Output::Executable
            } else if emit_window {
                Output::Window
            } else if emit_rust {
                Output::Module
            } else {
                Output::Atlas
            };
            commands::build::run_native(
                file.as_deref(),
                output,
                destination.as_deref(),
                source_map.as_deref(),
            )
            .map_err(|message| {
                if output == Output::Atlas && source_map.is_none() {
                    message
                } else {
                    // Keep redirected Rust output empty on any failure.
                    eprintln!("{message}");
                    String::new()
                }
            })
        }
        Command::Bundle {
            path,
            bin,
            aot,
            out,
            layout,
            archive,
        } => commands::bundle::run(
            path.as_deref(),
            bin.as_deref(),
            aot,
            out.as_deref(),
            layout.unwrap_or_else(commands::bundle::Layout::host),
            archive,
        ),
        Command::Controllers { check, bin, path } => {
            commands::controllers::run(path.as_deref(), bin.as_deref(), check)
        }
        Command::Clean { file } => commands::clean::run(file.as_deref()),
        Command::Iris { path, attach } => commands::iris::run(&commands::iris::IrisArgs {
            path: path.as_deref(),
            attach,
        }),
        Command::Estela { file } => commands::estela::run(&commands::estela::EstelaArgs {
            file: file.as_deref(),
        }),
        Command::Doc { path, out } => commands::doc::run(path.as_deref(), out.as_deref()),
        Command::Explain { name } => commands::explain::run(&name),
        Command::Add {
            name,
            path,
            git,
            tag,
            rev,
            registry,
            version,
        } => commands::add::run(&commands::add::AddArgs {
            name: &name,
            path: path.as_deref(),
            git: git.as_deref(),
            tag: tag.as_deref(),
            rev: rev.as_deref(),
            registry: registry.as_deref(),
            version: version.as_deref(),
        }),
        Command::Get => commands::get::run(),
        Command::Shot {
            path,
            view,
            preview,
            previews,
            out,
            a11y,
            size,
            scale,
            at,
            now,
            dark,
            light,
            reduced_motion,
            tap,
            hold,
            release,
            hover,
            drag,
            drop,
            key,
            type_text,
            wait,
            pinch,
            rotate,
            swipe,
            smart_zoom,
            surface,
            screens,
            screen,
            desktop,
        } => commands::shot::run(&commands::shot::ShotArgs {
            desktop: desktop.as_deref(),
            surface: surface.as_deref(),
            screens: screens.as_ref().map(|s| s.0.as_slice()),
            screen: screen.as_deref(),
            path: path.as_deref(),
            view: view.as_deref(),
            preview: preview.as_deref(),
            previews: previews.as_deref(),
            out: match (out.as_deref(), a11y.is_some()) {
                (Some(out), _) => Some(out),
                (None, true) => None,
                (None, false) => Some(Path::new("shot.png")),
            },
            a11y: a11y.as_deref(),
            size,
            scale,
            at_ms: at,
            wall_clock: now.as_deref(),
            dark: if dark {
                Some(true)
            } else if light {
                Some(false)
            } else {
                None
            },
            reduced_motion,
            steps: &shot_steps(
                &matches,
                &tap,
                &hold,
                &release,
                &hover,
                &drag,
                &drop,
                &key,
                &type_text,
                &wait,
                &pinch,
                &rotate,
                &swipe,
                &smart_zoom,
            ),
        }),
        Command::Test {
            path,
            filter,
            shots,
            desktop,
        } => commands::test::run(&commands::test::TestArgs {
            desktop: desktop.as_deref(),
            path: path.as_deref(),
            filter: filter.as_deref(),
            shots: shots.as_deref(),
        }),
        Command::Publish { package, registry } => {
            commands::publish::run(&commands::publish::PublishArgs {
                package: package.as_deref(),
                registry: registry.as_deref(),
            })
        }
    };
    if let Err(e) = result {
        // An empty message is a silent failure sentinel (e.g. `check` already
        // printed rustc-style diagnostics), just set the exit code.
        if !e.is_empty() {
            style::err(&e);
        }
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use commands::shot::Step;

    /// The steps `byard shot` would take for these arguments.
    fn steps_of(args: &[&str]) -> Vec<Step> {
        let matches = <Cli as clap::CommandFactory>::command()
            .try_get_matches_from(std::iter::once("byard").chain(args.iter().copied()))
            .expect("arguments clap accepts");
        let cli = <Cli as clap::FromArgMatches>::from_arg_matches(&matches).unwrap();
        let Command::Shot {
            tap,
            hold,
            release,
            hover,
            drag,
            drop,
            key,
            type_text,
            wait,
            pinch,
            rotate,
            swipe,
            smart_zoom,
            ..
        } = cli.command
        else {
            panic!("a shot");
        };
        shot_steps(
            &matches,
            &tap,
            &hold,
            &release,
            &hover,
            &drag,
            &drop,
            &key,
            &type_text,
            &wait,
            &pinch,
            &rotate,
            &swipe,
            &smart_zoom,
        )
    }

    fn key(chord: &str) -> Step {
        Step::Key(parse_key(chord).unwrap())
    }

    /// RFC-0041 §7: taps, keys and typed text run in the order they were
    /// written, whichever flag each one is, which clap alone would lose (it
    /// collects each flag into a list of its own).
    #[test]
    fn taps_keys_and_typed_text_run_in_the_order_they_were_written() {
        let steps = steps_of(&[
            "shot",
            "--tap",
            "200,120",
            "--type",
            "hello",
            "--key",
            "Left",
            "--key",
            "shift+Left",
            "--tap",
            "10,20",
            "--type",
            "!",
            "--key",
            "mod+a",
        ]);
        assert_eq!(
            steps,
            [
                Step::Tap(200.0, 120.0),
                Step::Type("hello".into()),
                key("Left"),
                key("shift+Left"),
                Step::Tap(10.0, 20.0),
                Step::Type("!".into()),
                key("mod+a"),
            ]
        );
    }

    /// RFC-0073 §3: each gesture is a step like a tap, in the order written.
    #[test]
    fn gestures_are_steps_in_the_order_written() {
        let steps = steps_of(&[
            "shot",
            "--pinch",
            "1.5",
            "--tap",
            "1,2",
            "--swipe",
            "left",
            "--rotate",
            "45",
            "--smart-zoom",
            "3,4",
        ]);
        assert_eq!(
            steps,
            [
                Step::Pinch(1.5),
                Step::Tap(1.0, 2.0),
                Step::Swipe(byard_core::SwipeDirection::Left),
                Step::Rotate(45.0),
                Step::SmartZoom(3.0, 4.0),
            ]
        );
        assert!(parse_swipe("sideways").is_err());
    }

    /// RFC-0056: a held press and a hover are steps like a tap, in the order
    /// written.
    #[test]
    fn hold_and_hover_are_steps_in_the_order_written() {
        let steps = steps_of(&[
            "shot", "--hover", "5,6", "--hold", "200,120", "--tap", "1,2", "--hover", "7,8",
        ]);
        assert_eq!(
            steps,
            [
                Step::Hover(5.0, 6.0),
                Step::Hold(200.0, 120.0),
                Step::Tap(1.0, 2.0),
                Step::Hover(7.0, 8.0),
            ]
        );
    }

    /// RFC-0063: a drag is a hold, a hover and a release.
    #[test]
    fn a_drag_is_a_hold_a_hover_and_a_release() {
        assert_eq!(
            steps_of(&[
                "shot",
                "--hold",
                "10,10",
                "--hover",
                "50,10",
                "--release",
                "50,10"
            ]),
            [
                Step::Hold(10.0, 10.0),
                Step::Hover(50.0, 10.0),
                Step::Release(50.0, 10.0)
            ]
        );
    }

    #[test]
    fn a_drag_is_one_step_in_the_order_written() {
        assert_eq!(
            steps_of(&[
                "shot",
                "--tap",
                "1,2",
                "--drag",
                "10,20:30,40",
                "--wait",
                "5"
            ]),
            [
                Step::Tap(1.0, 2.0),
                Step::Drag((10.0, 20.0), (30.0, 40.0)),
                Step::Wait(5)
            ]
        );
    }

    /// RFC-0073 §2: a drop is a step in the order written, carrying what it
    /// dropped and where.
    #[test]
    fn a_drop_is_a_step_in_the_order_written() {
        assert_eq!(
            steps_of(&[
                "shot",
                "--tap",
                "1,2",
                "--drop",
                "files:a.txt,b.txt@10,20",
                "--drop",
                "text:hello@3,4",
            ]),
            [
                Step::Tap(1.0, 2.0),
                Step::Drop(byard_core::DropData {
                    files: vec!["a.txt".into(), "b.txt".into()],
                    at: (10.0, 20.0),
                    ..byard_core::DropData::default()
                }),
                Step::Drop(byard_core::DropData {
                    text: Some("hello".into()),
                    at: (3.0, 4.0),
                    ..byard_core::DropData::default()
                }),
            ]
        );
        assert!(parse_drop("file:a.txt@1,2").is_err());
        assert!(parse_drop("files:a.txt").is_err());
    }

    /// RFC-0058: a wait is a step in the order written.
    #[test]
    fn a_wait_is_a_step_in_the_order_written() {
        assert_eq!(
            steps_of(&["shot", "--tap", "1,2", "--wait", "300", "--key", "Enter"]),
            [Step::Tap(1.0, 2.0), Step::Wait(300), key("Enter")]
        );
    }

    #[test]
    fn a_shot_with_no_steps_has_none() {
        assert_eq!(steps_of(&["shot"]).len(), 0);
    }

    #[test]
    fn a_key_names_the_platforms_key_and_what_is_held() {
        let Step::Key(k) = key("shift+Left") else {
            panic!("a key");
        };
        assert_eq!(k.name, "ArrowLeft");
        assert!(k.mods.shift && !k.mods.ctrl);
        assert!(parse_key("shift+Flibber").is_err());
    }
}
