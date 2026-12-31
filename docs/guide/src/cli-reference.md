# CLI reference

```text
byard <COMMAND>
```

| Command | Does |
|---------|------|
| [`new`](#byard-new) | Scaffold a new project |
| [`dev`](#byard-dev) | Open the app in a window that reloads as you save |
| [`run`](#byard-run) | Run a project that has no Rust as a finished app |
| [`call`](#byard-call) | Call a command of an app that is running |
| [`check`](#byard-check) | Check the project without a window |
| [`shot`](#byard-shot) | Draw the project to a PNG without a window |
| [`test`](#byard-test) | Run the project's scenarios in `tests/` without a window or a GPU |
| [`fmt`](#byard-fmt) | Format `.byd` files in place |
| [`fix`](#byard-fix) | Move a project to the next edition |
| [`build`](#byard-build) | Bake the vector icon atlas |
| [`bundle`](#byard-bundle) | Package a built app with its project |
| [`add`](#byard-add) | Add a dependency, then fetch and lock it |
| [`get`](#byard-get) | Fetch dependencies and write `byard.lock` |
| [`publish`](#byard-publish) | Publish a package to a registry |
| [`controllers`](#byard-controllers) | Write or check `controllers/<Name>.json` descriptor files |
| [`clean`](#byard-clean) | Remove generated files and caches |
| [`explain`](#byard-explain) | Say what an error means |
| [`doc`](#byard-doc) | Write the page of a package from its `///` comments |
| [`estela`](#byard-estela) | Start Estela, the studio for icons and drawings |
| `help` | Print help for the program or a command |

`byard --help` and `byard <command> --help` print the same descriptions as this page. `byard
--version` prints the version.

Commands that read a project find it the same way. With no path, they look for `byard.toml` in the
current directory, then in each parent. If there is none, they fall back to a `main.byd` in the current
directory. With a path, it may be a project directory, a `byard.toml`, or a single `.byd` file. A
single `.byd` file is checked or run alone: its siblings are ignored, and it has no `[dependencies]`.

A command that fails exits with status 1 and says why. `check` exits 1 when it finds an error.

## `byard new`

```text
byard new [OPTIONS] <NAME>
```

Scaffolds a project in a new directory called `NAME`: a `byard.toml`, a starter `main.byd` and a
`.gitignore`. The manifest names the newest [edition](language-reference.md#editions). Iris makes
the same projects from its [start screen](iris.md#starting-it).

| Argument | |
|----------|-|
| `<NAME>` | The project's name, which is also the directory's. ASCII letters, digits, `-` and `_`, not starting with `.` or `-`. |
| `--starter <STARTER>` | What `main.byd` begins as: `screen`, a view of yours with two previews (the default), `list`, a list that is kept between runs, or `blank`, the window and a word in it. |

It refuses a directory that exists, and removes what it made if it fails part way.

## `byard dev`

```text
byard dev [OPTIONS] [FILE]
```

Opens the app in a window and reloads it as you save. Not available in a library package.

| Argument or flag | |
|------------------|-|
| `[FILE]` | The project or `.byd` file to run. Defaults to the entry in `byard.toml`. |
| `--deep-link <URL>` | Delivers a URL at startup, as an operating system intent would: `--deep-link byard://item/42`. |
| `--trace <PATH>` | Writes a Chrome Trace Event file of every frame. Open it in Perfetto, `chrome://tracing` or speedscope. |
| `--profile` | Starts with the expanded per-scope profile block instead of the one-line status. Toggle it at run time with `Mod+Shift+P`. |
| `--desktop <SCENE>` | Starts no [service of the desktop](desktop.md): each says what this file does, and what is called is written on the standard error. `sample` comes with Byard. The file is followed as the project's are. |

While it runs, `Mod+Shift+D` shows or hides the in-window HUD. The `[dev]` table in `byard.toml` sets
`frame_budget`, `hud` and `statusline`. See [the dev loop](dev-loop.md).

## `byard run`

```text
byard run [OPTIONS] [PATH]
```

Runs a project that has no Rust of its own as a finished app: no HUD, and nothing for a tool to attach
to. It follows the project's files as `dev` does. An edit that does not check is told on the standard
error, and the program that was running stays. One instance of a project runs at a time: a second one
says so and exits with status 1. Not available in a library package.

| Argument or flag | |
|------------------|-|
| `[PATH]` | The project directory, `byard.toml` or `.byd` file. Defaults to the current project. |
| `--replace` | Asks the instance that is running to end, waits up to 5 seconds for it, and takes its place. |
| `--desktop <SCENE>` | As for `dev`. |

## `byard call`

```text
byard call <APP> [COMMAND] [ARGUMENTS]...
```

Calls a [command](desktop.md#commands) of an app that is running, `byard call desk volume 5`, and prints
what it answers. Without a command it lists those there are. It exits with status 1 when there is no such
command, 2 when the app is not running and 3 when it takes more than 2 seconds.

| Argument | |
|----------|-|
| `<APP>` | The project's name, or the `app_id` of an app with a Rust half. |

## `byard check`

```text
byard check [OPTIONS] [FILE]
```

Parses and validates the project, its siblings and its packages, without opening a window. Fit for CI.
In a library package, it checks the package's own files.

| Argument or flag | |
|------------------|-|
| `[FILE]` | The project or `.byd` file to check. Defaults to the entry in `byard.toml`. |
| `--short` | One line per diagnostic, with no caret block beneath it, for scripts. |

Each diagnostic starts with `file:line:column: error[Kind]: message`, in plain text. A warning is
printed in full and counted apart, and does not fail the command. Exit status 0 is no errors.
The warnings about names, replies and shortcuts (`unused-variable`, `unused-parameter`, `unused-view`, `untyped-reply`,
`shadowed-shortcut`) can be switched off in `byard.toml` under `[lints]`, as `unused-variable = "allow"`; `"warn"`, the default, keeps one on.
The `Kind` in brackets is the error's name, which stays the same from release to release, and
`byard explain Kind` says what it means.

## `byard shot`

```text
byard shot [OPTIONS] [PATH]
```

Draws the project to a PNG, with no window. It runs the same check as `byard check` first: a program
with errors prints them the way `check` does and exits non-zero, and no PNG is written (a warning is
printed and the picture is drawn). It cannot draw an app with a Rust half. Not available in a
library package.

| Argument or flag | Default | |
|------------------|---------|-|
| `[PATH]` | the current project | The project directory, `byard.toml` or `.byd` file. A `.byd` path reads no manifest, so none of its packages. |
| `--view <NAME>` | the root, `Main` | Draws this view instead. An unknown name is an error listing the closest views; a view with a required parameter is an error naming the parameters. |
| `-o`, `--out <PNG>` | `shot.png` | Where to write the picture. |
| `--size <SIZE>` | `1280x720` | Logical size, as `WIDTHxHEIGHT`. |
| `--scale <SCALE>` | `2` | Device pixels per logical pixel. |
| `--at <MS>` | `1500` | Milliseconds of app time to run first, so animations settle. |
| `--now <ISO>` | the real clock | Fixes the time `now()` reads, such as `2026-11-05T09:00:00`. `--at` advances it. |
| `--dark` | | Forces the dark scheme. Conflicts with `--light`. |
| `--reduced-motion` | | Draws it for a person who asked the system for less motion. |
| `--light` | | Forces the light scheme. |
| `--tap <X,Y>` | | Taps a logical point before the picture. Repeat it to tap more than once. |
| `--hold <X,Y>` | | Presses at a logical point and keeps the pointer down for the picture, so a press, a morph and a ripple show. `--at` is how long it is held. Repeatable. |
| `--release <X,Y>` | | Releases the pointer at a logical point, ending a `--hold`. With a `--hover` between them, it is a drag. Repeatable. |
| `--hover <X,Y>` | | Moves the pointer to a logical point without pressing, so `on hover` shows. Repeatable. |
| `--drag <X,Y:X,Y>` | | Drags from one logical point to another: a press, eight moves a frame apart, a release. Repeatable. |
| `--key <KEY>` | | Presses a key before the picture, such as `Left`, `shift+Left` or `mod+a`. Repeat it to press more. |
| `--type <TEXT>` | | Types text before the picture. Repeat it to type more. |
| `--wait <MS>` | | Lets this many milliseconds of app time pass before the next input or the picture. Repeatable. |
| `--pinch <SCALE>` | | Pinches by a scale factor, as a whole gesture. Repeatable. |
| `--rotate <DEGREES>` | | Rotates, as a whole gesture. Repeatable. |
| `--swipe <DIRECTION>` | | Swipes `left`, `right`, `up` or `down`, as a whole gesture. Repeatable. |
| `--smart-zoom <X,Y>` | | Smart zooms at a logical point. Repeatable. |
| `--screens <SCREENS>` | one `screen-1` of `--size` | The screens a program of windows and panels is drawn on, `NAME:WxH[@SCALE][+X+Y]` separated by commas, like `"DP-1:2560x1440@1.5, HDMI-A-1:1920x1080"`. `WxH` is the mode in device pixels, so the logical size is that divided by the scale (1707 by 960 for the first); a screen with no `+X+Y` sits right of the one before it. They are what `screens` lists. A program with no `Window` or `Panel` refuses it. |
| `--screen <NAME>` | | The screen to draw alone, or, with `--surface`, the one whose instance of a surface made once per screen is meant. |
| `--surface <NAME>` | | In a program of windows and panels, the surface to draw alone: its `as` name, else its namespace (a panel) or its title (a window). It is drawn at its own size, `--size` is not used, and the taps and keys are for it, in its own coordinates. A surface made once per screen needs `--screen` too. A program with no `Window` or `Panel` refuses it. |
| `--desktop <SCENE>` | | Draws it in the [desktop a file describes](desktop.md#without-a-desktop), `sample` for the one that comes with Byard. Without it the services say nothing. |
| `--a11y <FILE>` | | Writes the accessibility tree to a text file, one node a line. A control a screen reader could not name is marked `(unnamed)`. In a program of windows and panels, each surface starts with a `Window "title"`, `Panel "namespace" @ DP-1` or `Popup "name" @ DP-1` line and its tree is indented below it. |

`--tap`, `--hold`, `--release`, `--hover`, `--drag`, `--key`, `--type`, `--wait`, `--pinch`, `--rotate`, `--swipe` and `--smart-zoom` run in the order they are written on the command line. A pinch, a
rotation or a swipe happens where the pointer is, as under a real cursor: where the last `--tap`,
`--hold`, `--release`, `--hover` or `--drag` left it, or the middle of the picture before any. A key is a single
character or one of `Left`, `Right`, `Up`, `Down`, `Home`, `End`, `PageUp`, `PageDown`, `Insert`, `Backspace`, `Delete`, `Enter`,
`Tab`, `Escape` and `Space`, with any of `shift`, `ctrl`, `alt`, `meta` and `mod` before it, joined
by `+`. `mod` is Command on macOS and Control elsewhere. With `--a11y`, the picture is drawn only if
`-o` is given too, and the tree needs no GPU. See [the dev loop](dev-loop.md#byard-shot) and
[accessibility](accessibility.md).

Text that starts with `-`, such as a negative number, would be read as another option. Join it to the
option with `=`: `--type=-1.5`.

### Screens

Without `--surface`, a program of windows and panels is drawn as the desktop would show it: the
screens side by side at their positions, over a checkerboard where nothing is, with every surface
composited in layer order (`background`, `bottom`, windows, `top`, `overlay`, popups). Panels are
placed by layer shell's rules, anchors, margins and exclusive zones in the order the compositor
applies them, windows are centred in the area the panels left, and popups are positioned and
flipped as an `xdg_positioner` does. The picture is at `--scale` on every screen; a screen's own
scale decides its logical size and what `screens` reports. A program whose only surface is one
`Window`, with no `--screens`, is drawn whole, as before.

`--tap`, `--hover`, `--drag` and the rest take points of the screens, in logical pixels, and go to
the topmost surface whose input region holds the point, so a tap on the transparent part of a
panel reaches what is below. A press outside the popup that has the grab is the compositor
taking the popup away: its `dismiss` runs and the press goes no further. `--key` and `--type` go
to the popup that has the grab, else to the surface last tapped.

```sh
byard shot shell/ --screens "DP-1:1600x900, HDMI-A-1:1280x720" --scale 1 -o screens.png
byard shot shell/ --screens "DP-1:1600x900, HDMI-A-1:1280x720" --surface bar --screen DP-1 -o bar.png
byard shot shell/ --screens "DP-1:1600x900" --scale 1 --tap 40,30 -o menu.png
```

## `byard test`

```text
byard test [OPTIONS] [PATH]
```

Runs the scenario files `tests/*.toml` of a project: each test draws a view headlessly, drives it
with the inputs `shot` takes, and checks the accessibility tree. It opens no window and never needs a
GPU. Output is one line per test and a summary, as `cargo test` prints; the exit status is 1 if any
test failed or any scenario file is wrong. A project with no `tests/*.toml` is an error. The format is
in [the dev loop](dev-loop.md#byard-test).

In a program of windows and panels, it sees every surface. The dump starts each with a
`Window "title"`, `Panel "namespace" @ DP-1` or `Popup "name" @ DP-1` line. A step that names an
element finds it on whichever surface it is and taps it there, and a step that gives a point is a
point of the screens. `--shots` writes the screens as `<file>-<name>.png` and a picture of each
surface at its own size (`<file>-<name>-<surface>.png`). A `screens = "DP-1:1600x900, …"` key, in
the file or in a test, says the screens, as `--screens` does. See [several windows](windows.md)
and [panels and screens](panels.md).

| Argument or flag | Default | |
|------------------|---------|-|
| `[PATH]` | the current project | The project directory or `byard.toml`. A `.byd` file is refused. |
| `--filter <TEXT>` | | Runs the tests whose `file::name` contains the text. A filter that matches none is an error. |
| `--desktop <SCENE>` | | The [scene](desktop.md#without-a-desktop) of the tests that name none. |
| `--shots <DIR>` | | Also writes each test's final picture, `<file>-<name>.png`, at scale 2 in the test's scheme. Without a GPU it says so once and skips the pictures. |

## `byard fmt`

```text
byard fmt [OPTIONS] [PATHS]...
```

Formats `.byd` files in place, with the one layout there is. See [the dev loop](dev-loop.md#byard-fmt).

| Argument or flag | |
|------------------|-|
| `[PATHS]...` | Files or directories to format. A project directory covers its entry directory and its path dependencies. Any other directory covers every `.byd` under it. Defaults to the current project. |
| `--check` | Changes nothing. Lists the files that are not formatted, and exits 1 if there are any. |
| `--stdin` | Reads one file's source from standard input and writes it formatted to standard output. Takes no paths. With `--check`, writes nothing and exits 1 if it is not formatted. |

A file that does not parse, or that formatting would change the meaning of, is reported and left as it
was, and the command exits 1. Finding no `.byd` file at all is an error.

## `byard fix`

```text
byard fix [PATH]
```

Moves a project to the next [edition](language-reference.md#editions): rewrites its `.byd` files so they
mean in the next edition what they mean in the one `byard.toml` names, prints each one it changed through
the formatter, and then writes the new `edition` into the manifest.

| Argument | |
|----------|-|
| `[PATH]` | The project directory. Defaults to the current project. |

Nothing is written until every file has been rewritten, so a file that does not parse leaves the project as
it was. Only the project's own files are rewritten: a path dependency is a project with an edition of its
own, and is fixed where it is. A project already on the newest edition says so and changes nothing.

## `byard build`

```text
byard build [--emit-rust | --emit-window | --aot] [--source-map PATH] [-o EXE] [FILE]
byard build --web [--engine DIR] [-o DIR] [FILE]
```

By default, bakes the project's vector icon atlas: it finds every `VectorIcon` the app uses, turns each into a
distance-field picture, packs them into one atlas, and writes it to `.byard/generated/`, as
`vector_atlas.bin` (the texels) and `vector_atlas.rs` (the coordinate table). An icon whose name is
worked out at run time is invisible to this, so list it under `[assets.vectors] include` in
`byard.toml`. Not available in a library package.

| Argument | |
|----------|-|
| `[FILE]` | The project or `.byd` file. Defaults to `byard.toml`. |
| `--emit-rust` | Write an experimental native view module to stdout and skip atlas generation. |
| `--emit-window` | Write a Rust program with a native window to stdout and skip atlas generation. |
| `--aot` | Compile a standalone native window executable using the local Byard checkout. |
| `--web` | Write the program as a directory for a static host. See [the web](web.md). |
| `--engine DIR` | With `--web`, take the module from `DIR` instead of downloading it, or building it in a checkout of Byard. |
| `-o, --output EXE` | With `--web`, the directory to write, `.byard/web` by default. Destination for `--aot`. Defaults to `.byard/bin/<project-name>` with the platform executable suffix. |
| `--source-map PATH` | Write source locations for native output. Available with all three native modes. |

### Build a standalone executable

Save the [standalone counter](#compile-a-view-to-rust) below as `counter.byd`.
From a CLI built in a Byard checkout, run

```sh
byard build --aot -o ./counter counter.byd
```

The first build compiles the window host with Cargo in release mode. Every build optimizes
the program as a whole, which makes it smaller and takes a minute or two. Build
artifacts are cached in the checkout's `target/` directory. Set `CARGO_TARGET_DIR`
to choose another Cargo compilation cache. The checkout used to build the CLI must
remain available during compilation. The resulting executable can run without
the checkout or Byld project files. Native builds support the subset described
below and fail on unsupported constructs. They embed the distance fields for supported literal SVG paths.

### Run a compiled window

In a checkout of Byard, run `cargo run --locked -p aot-counter`. The example compiles
`src/main.byd` into Rust in a Cargo build script. Click **Add one** to update the
counter and both keyed rows. Press Tab to move to **Reset**, then Enter to reset
the count. Shift+Tab moves backwards. Space also activates a focused button.

The executable links the window host and engine. It can run from another directory
without the compiler, manifest or Byld sources. This one opens its window at 480 × 360. Wheel and trackpad
scrolling reveal offscreen rows. Tab moves focus and scrolls the focused button into
view. The host exposes labels and button actions through the platform's `a11y` feature.

### Compile the view of an app with a Rust half

`--aot` has the services of Byard's own in it, `Store`, `Http`, `Json` and `System`, each only
if the view asks for it. A controller you wrote is in your own Cargo package, so the package
compiles the view. Its build script is one call, with `byard-project` among the
build dependencies.

```rust,ignore
fn main() -> Result<(), Box<dyn std::error::Error>> {
    byard_project::native::build_script()
}
```

It writes the view of the project beside the script to Cargo's output directory, and
writes it again when the project or a package of it changes. The program depends on
`byard-platform` and includes that file, which has `View`, `APP` and `services()`.

```rust,ignore
include!(concat!(env!("OUT_DIR"), "/window.rs"));

fn main() -> Result<(), byard_core::ByardError> {
    let mut registry = services();
    registry.insert(std::sync::Arc::new(History { label: "Counter" }));
    APP.run(View::with_clock(byard_platform::aot::local_now), registry)
}
```

`APP` is the window that `byard.toml` describes: `[bundle] name` or the project's name as its
title, `[bundle] id`, `[project] icon`, and 1280 × 720 to begin with. Start from it to change
one of them, as in `aot::App { size: (480, 360), ..APP }`. The data of `Store` is kept under
`[bundle] id`, or under the name of the executable without one. The window checks
the required methods against the registered descriptors before it opens.

A compiled window supports [platform views](rust-platform-views.md) with
scalar properties and commands that take scalar arguments. Register each
implementation through `byard_core::render::platform::register::<T>()` before
calling `APP.run` or `APP.run_windows`. Without a registered implementation,
the host draws the same labeled placeholder as a headless preview.

A platform view can emit an event named in its manifest. The compiler uses
assignments, conditions and typed function arguments in the handler to infer
the scalar value or record fields it reads. For example, assigning `hit.x`
to an integer variable requires an integer field named `x`. The host checks
the required fields before running the handler. A missing or mistyped field
leaves the view unchanged. An event from an old instance cannot update its
replacement.

For a [Rust widget](rust-native-views.md), call
`byard_core::render::registry::register::<T>()` before starting the compiled
window. The host keeps the widget across visits, passes its properties
(including numeric series), measures it and draws it into the frame. The
widget can capture a pointer and request controller data during rendering.
Unmounting cancels its pending requests. A command can return a scalar to
an `ok` handler or run an `err` handler on failure. An unregistered widget
uses the preview stand-in, so compiling a project alone does not verify its
Rust rendering or external services.

A compiled window can use a [menu bar](menus.md#a-menu-bar). The host presents
it through the system on macOS and Windows. On other desktops the window draws
the dropdowns itself. Both use the same item actions, shortcuts and reactive
labels, check marks and enabled states. In a standalone Rust module,
`View::menu_entries()` returns the current bar when the source declares one.
A `ContextMenu` on a container opens at the pointer on a secondary click or
a touch hold. Its commands belong to the window that opened it.

The [counter](https://github.com/Briany4717/byard/tree/main/examples/aot_counter) is the smallest
such app, and [Stockroom](https://github.com/Briany4717/byard/tree/main/examples/inventory) one
that has both programs, interpreted and native. To write the same file by hand, from the
workspace root, redirect `--emit-window` to a new one. Shell redirection truncates an existing file.

```sh
cargo run -q -p byard-cli -- build --emit-window examples/aot_counter > window.rs
```

### Compile a view to Rust

The first native backend compiles state, button actions and labels. A Rust host supplies layout,
drawing and event delivery. The emitted module needs only the Rust standard library. Try this
as a standalone `counter.byd` file.

```byld
View Main() {
    var count = 0
    Column {
        Text("Count {count}")
        Button("+") => count += 1
        for item in ["A", "B"] key item {
            Text("{item}: {count}")
        }
    }
}
```

Run `byard build --emit-rust counter.byd > native.rs`. Check the exit status before using the
file. An unsupported construct stops compilation with a source location on stderr. Save this
host as `main.rs` beside the module and run `rustc --edition=2024 main.rs -o counter`.

```rust,ignore
pub mod native;

fn main() {
    let mut view = native::View::default();
    for pass in 0..2 {
        let mut button = None;
        view.visit(|node| match node {
            native::Node::Text { label, .. } => println!("{label}"),
            native::Node::Button { action, .. } => button = Some(action),
            _ => {}
        });
        if pass == 0 && let Some(action) = button {
            let _ = view.tap(action);
        }
    }
}
```

The executable prints the counter and both rows at 0, then at 1. It can run without the project
or the Byld source. Consume labels during the callback or format them into owned strings.
The row identity pairs a loop site with its `Key` (`Str` borrowed for the callback or `Int`). Button IDs and integer state slots
are local to a build and a mounted view. A row button keeps its ID while its key
remains mounted, including across reordering. `tap` returns `None` for an unknown
or retired ID. `View::state()` exposes the fixed integer slots in mount order. A known action reports whether
state changed and the source byte range of any overflow. Integer arithmetic wraps in 2026
and saturates in 2027. `SCHEMA` identifies the generated interface and `EDITION` the input edition.

### Call a controller from native Byld

In either edition, put the [controller descriptor](rust-controllers.md#controller-descriptors)
in `controllers/<Name>.json`. The compiler already knows the interfaces of
`Store`, `Http`, `Json` and `System`. The host must provide the services the
view uses. A missing application descriptor stops the build at `inject`.
Use `ok` and `err` for a call and `each`, `done` and `err` for a stream.
A call with no arms can outlive the row or branch that started it. A stream
or a call marked `latest` stays tied to its scope. Repeating a `latest` call
discards the previous answer. A `complete` method continues working even
when the view discards its answer.

With `--emit-rust`, the host compares `CONTRACTS` and drains
`view.take_orders()` after construction and after every action, including
`answer`. Start or cancel each id in order. The numbered `Call` variants
identify methods in the generated source. Pass a frame's replies in arrival
order to `view.answer(Vec<(u64, Answer)>)`. A batch of late replies returns
`None`. Otherwise check `changed`, `overflow` and `unhandled` on the update.
The last field gives the source range of the first failure without an error
arm. The view settles its scopes once per batch.

The current subset takes positional arguments: scalars, flat records, and lists
of either, also where the parameter is an `Any`. A record is checked field by
field against the descriptor when it is compiled, and goes as it was when the
call was made. Supply the fallback explicitly in `store.get("rows", [])`.
Replies can also be flat records and lists of scalars or flat records.
For a method returning
`Any`, start the `ok` arm with a binding or assignment such as
`let reading = raw as Reading` or `rows = raw as List<Product>`, and with
`let forecast = reply.json as Forecast` for what `Http` answers. The type may be a
scalar, a record, a list of either, and records and lists in those at any depth.
A wrong shape runs `err` with kind `shape` and the place it is wrong at. Other uses of `Any` and calls with arms in `on unmount` stop the build.

### Native language support

Native schema 22 adds `layout_dir: ltr | rtl` (`Style::rtl` and `Props::rtl`)
for right-to-left horizontal flow and spacing mirroring. Schema 21 added table
and tree accessibility roles (`table`, `column_header`, `row_header`, `cell`,
`tree`, `tree_item`) and positional metadata (`a11y_set_size`, `a11y_pos_in_set`,
`a11y_level`, `a11y_row_count`, `a11y_col_count`, `a11y_row_index`,
`a11y_col_index`) in `Area::position`. Hosts using struct literals should supply
`rtl` and `position` (or use `Default::default()`). Regenerate native modules
together with their host.

The following constructs are supported.

- `VectorIcon("assets/check.svg")` with a literal project-relative path.
  The build embeds one distance field per distinct path. Size (24 by default),
  tint and opacity can change at runtime. A missing or invalid SVG fails the
  build. Rust hosts compiling a resolved view with icons use
  `byard_compiler::aot::compile_project` with the project root.

- A sized `Canvas` with circles, arcs, lines, rectangles, polygons, cubic
  Béziers and body paths. Paths accept `move`, `line`, `quad`, `cubic` and
  `close` with reactive coordinates, fills, strokes, gradients, opacity,
  winding rules, line caps and joins. A canvas can select shapes with `when`
  or repeat them over a list or a short literal range, and so can the body of a
  path its commands. `text` is drawn with its `typo`, and `fuse` and `morph` make
  one of the shapes of a canvas. The host receives each `Node::Drawing` and
  `Node::CanvasText` in order before the corresponding `Node::Canvas`.
  A literal SVG string in `path(d: …, fill: …)` requires literal canvas width and
  height. The host receives a `Node::CanvasVector` with the compiled field.
- `Image` with a fixed or computed source. The host resolves the source at runtime.
- Nested lists, `Map` and `Set` values, including map index assignment and
  iteration over entries in passive rows. Explicit keys and stateful rows
  over maps and sets are unsupported.
- `Clip` with `rrect` and with a `path`, whose shape comes in a `Node::ClipMask`
  right before its `Node::Open`.

- Scalar state and computed bindings with integers, floats (`f64`), booleans
  and strings, plus declared record types (`type Name = { field: Type, ... }`)
  whose fields are integers, floats, booleans, strings, supported lists or other
  supported records. Records support literals, spread updates, field reads
  (including nested reads), equality, component parameters and bindings, and
  pure file-level helper parameters and return values. Pure file-level helpers
  specialize once per argument signature, and a call may name what it gives them
  and leave out what has a default. A `fn` written in a view is one too, and reads
  the state of the view. A record is read as another type with `as` when it has
  its fields. Text read as an `enum` stops the build. Arithmetic (`+ - * / %`), unary minus,
  comparisons, short-circuit logic and conditional expressions compile to Rust,
  promoting mixed `Int`/`Float` operands to `Float` as the interpreter does.
  Float division or remainder by `0.0` yields `0.0`; when either operand of a
  scalar float comparison is `NaN`, every comparison including `!=` yields
  `false`. Numeric and text conversion methods (`abs`, `round`, `floor`,
  `ceil`, `sin`, `cos`, `sqrt`, `atan2`, two-argument `min`/`max`,
  `Int.toFloat`, `Str.toInt`, `Str.toFloat`) and `Str.formatDate` match the interpreter, returning
  optional values where the interpreter may return nothing (`round`, `floor`,
  `ceil` on `NaN` or out-of-range floats, `Str.toInt`, `Str.toFloat`).
  Interpolated strings and `+` with a string operand build new text, formatting
  integers, floats (using Rust `f64` Display, including `NaN`, `inf`, `-inf` and
  `-0`) and booleans as the interpreter does. Interpolating a record or list
  writes nothing in edition 2026 and formats it like the interpreter in edition
  2027 (records whose literals were written out of declaration order cannot be
  interpolated in 2027). Literal text is borrowed, and the generated `Str` type
  allocates only for computed text. Interpolation formats support fixed decimals
  (`.N`), thousands grouping (`,`), percentages (`%`), minimum width, zero
  padding (`0N`), alignment (`<`, `>`, `^`) and fill characters, matching the
  interpreter (decimals and percent convert integers through `f64` and strip a
  leading `-` when a fixed-decimal value rounds to zero; booleans and strings
  ignore decimals, grouping and percent and default to left alignment; records
  and lists format as empty text before padding).
- Plain and payload enum cases in state, bindings, helper signatures, record
  fields and lists. Equality compares the selected case and its fields. Plain
  cases interpolate as their names. Payload cases interpolate as records in
  edition 2027 and as empty text in edition 2026.
- Optional types (`T?`) in state, parameters, fields and list items. Use
  `none` for an absent value, `??` for a fallback, and `?.` for an optional
  field projection or method call. For example, `query?.trim() ?? ""` skips
  the method when the query is absent. An absent value interpolates as empty text. View
  `when let` and action `if let` can bind a present value.
- `match` in a value, view body or action uses the same pattern and
  exhaustiveness checks as interpreted code. Payload case patterns bind
  fields for the selected arm. Literal patterns can test integers, strings
  and absent values where the checker accepts them. An action arm is a
  statement, or several in braces.
- Components with scalar or record arguments and bindings, `when` branches,
  `Text` and `Button`. Each statically mounted component has independent
  state. Components and their nested components can also declare state inside
  `when`/`else`, inside keyed `for` loops, and in combinations of both, at any
  nesting depth. A `when` branch initializes lazily. Unmounting it discards
  local state, including a controlled slider’s pending value. A press on a
  hidden button returns `None`. Inserting or reordering keyed rows preserves every retained key's
  state and its inner loops and branches. Removing or changing a key drops its
  state (including nested loops and branches inside that row), and
  reintroducing that key creates fresh state. State initializers may read
  parameters, earlier state, `let` bindings and pure file-level functions;
  they run once at mount and do not follow later changes. Nested keyed `for`
  loops are supported at any depth over lists of scalars or records, including
  an inner list that is a field of the outer item; inner keys are scoped to
  their outer row.
- A button inside a keyed row, a `when` branch or a container can update its
  own component state, a parent component's state, and a bound parent list
  element (for example, calling `Editor(i, bind rows: rows)` from
  `for i, item in rows key item.id` and writing `rows[i].count += 1`). A press
  on an unmounted or retired button returns `None`.
- Button assignments (including whole-record assignments, record field writes,
  whole-list assignments and list element writes), float `+=` and `-=`,
  integer increments, decrements, local bindings, conditional blocks, `for` over a
  list or a range, `return` and named
  actions, with or without parameters. (`++` and `--` on floats are rejected.) A
  `let` of the view that an action reads after it wrote what the `let` comes from
  has its new value, as in the interpreter; a value bound by `when let` stops the
  build if it is read so.
- Callback parameters of components: `done: Fn()`, `pick: Fn(Int, Str)` and
  `label: Fn(Int) -> Str`, with a default (`= {}`, `= none`, a lambda) or
  without. A call gives one by its name, as braces, a lambda, a named action,
  another callback, handed on through any number of components, or `none`. Any
  action the backend compiles can run it: buttons, field handlers, `on mount`,
  `on unmount` and timers, as often as it is called, between writes and inside
  `if`. It reads and writes the names of the view that wrote it (state, `bind`
  parameters, constants, `let`s, the row or the route around the call, the state
  of a covered screen) as they are when it runs, and its writes, `changed` and
  `overflow` are those of the same code written in the caller. A callback that
  only works out a value can be called wherever a value is accepted; one that
  also runs an action gives its value to a `let` or a plain variable by itself
  (`let x = pick(1)`, `total += pick(1)`). Each call is compiled as the code of
  the callback in its place, so the module holds no closures, and a callback
  nothing calls leaves no code. Which callback a component gets has to be known
  when the module is made: one kept in state, a list or a record, chosen by a
  condition (`n > 0 ? up : down`) or passed down a recursive component stops the
  build with an `error[aot]` diagnostic, and so does a callback that takes a
  callback or runs itself. Give one that decides instead,
  `{ if n > 0 { up() } else { down() } }`.
- Lists of integers, floats, booleans, strings or supported records as `var`
  state, `let` constants, component parameters (including `bind`) and pure
  file-level helper parameters and return values. Constant literal lists borrow
  static storage on mount without allocating. Keyed loops accept `Str` or `Int`
  items (`for x in xs key x`, `for i, x in xs key x`) and record `Str`/`Int`
  fields (`for item in items key item.id`, `for i, item in items key item.id`);
  floats are not valid loop keys. Without a `key`, a row goes by its place in the
  list, as in the interpreter. Pure list operations include `.len`, index
  reads (`xs[i]`, `items[i].field`, matching the interpreter's `none`/empty
  fallback when out of range), `??` coalescing on optional results, `+`
  concatenation, `==`/`!=` (using `f64::EPSILON` tolerance for floats, matching
  the interpreter), `contains`, `indexOf`, `first`, `last`, `get`, `min`, `max`,
  `sum` (integers wrapping in 2026 and saturating in 2027, or floats), `join`,
  `reverse`, `sort` (total order on floats), `unique`, `take`, `skip`, `slice`,
  `push`, `removeAt`, `insertAt` and `updateAt`. Actions mutate lists in place
  with `push`, `removeAt`, `insertAt`, `updateAt`, indexed writes (`xs[i] = ...`,
  `xs[i] += n`, `items[i].field = ...`, `items[i].count += 1`) and whole-list
  assignment (including clearing with `xs = []`), setting `update.changed` only
  when state changes (comparing float bit patterns so `-0.0` updates `0.0`) and
  preserving no-op and overflow rules. The second of two items with one key is
  not shown.
- List methods that take a lambda: `map`, `filter`, `find`, `any`, `all`,
  `count`, `sortBy`, `flatMap` and `reduce`, over items of any supported kind
  (integers, floats, booleans, strings, enums, optional values and records),
  wherever a value is accepted: in text, in conditions, as the list of a keyed
  `for`, as an argument of a component or a helper, and in an action. They chain,
  and a lambda can read state, constants, component parameters, pure helpers and
  the items of the lambdas around it; a parameter hides an outer name. A method
  reads its list in place, through the `filter`s written before it, and copies
  only the items its result holds. Arithmetic, indexing and overflow inside a
  lambda follow the same rules as outside one: `total += xs.map(f).sum()` sets
  `update.overflow` when the `+=` overflows, and any other value wraps in 2026
  and saturates in 2027. A `sortBy` key must be a value that is never `none`, and
  not an enum with fields in some cases only. The result of a `reduce` is of the
  type it starts from, a `Float` when it starts from an `Int` and adds decimals,
  or an optional when its lambda may give nothing. Here a lambda that runs an
  action, a function given by name (`xs.map(double)`) and `groupBy`, which gives
  a map, stop the build, as does a lambda that is neither for a list method nor a
  callback.
- Records with a `type` and records without one, whose fields are their type.
  Two written with the same fields in another order are of one type. A field
  written `none` needs a `type`.
- A range of whole numbers, `a..b`, as the list it is.
- Editable controls `TextField`, `Toggle`, `Checkbox`, `RadioButton`
  and `Slider`, emitted as `Node::TextField`, `Node::Toggle`, `Node::Checkbox`,
  `Node::Radio` and `Node::Slider` and driven through `View::input(Input::...)`. By default a control
  requires a `bind` (or `value`) pointing to writable view state, component
  state inside a keyed `for` loop or `when` branch, a record field of writable
  state, or a component's `bind` parameter; any other target fails strictly with
  `error[aot]`. Inputs for unmounted, retired or disabled controls return
  `None`. `TextField` takes a `Str` bind, `placeholder`, `disabled`, `width`,
  `height`, `size`, `color`, and `input`/`change`/`submit` handlers (with an
  optional payload name bound to the current `Str` value), `invalid`,
  `placeholder_color`, and `lines` or `min_lines` and `max_lines` for one of
  several lines. Its node says how many in `lines`, the fewest and the most, with 0
  for no most. Without `bind` or `value` it shows its placeholder and takes no
  input, and its node has `interactive: false`. `Toggle` takes a `Bool`
  bind, `disabled`, `width`, `height` and `bg`. `Checkbox` adds `indeterminate`
  and `color`. Without `bind` or `value`, a checkbox displays its state without
  accepting focus or input. Omit `change` on these display-only checkboxes.
  A `RadioButton` takes a `Str` for its `value` and a `Str` bind. The ones that
  bind one place have the same `group`, which a host reads to move among them
  with the arrows, and `Input::Toggle` picks one.
  `Slider` takes an `Int` or `Float` bind, `min`, `max`, `step`,
  `disabled`, `width`, `height` and `bg`, clamping to `[min, max]` and rounding
  to `step` (or 3 decimal places without one), matching the interpreter.
  `Toggle`, `Checkbox` and `Slider` accept `change(v)`. From edition 2027
  this lets `value:` read an expression without writing it. Each controlled
  slider keeps its own displayed value in a branch, a keyed row or a navigation
  screen. Moving a row keeps its value with its key.

  `CodeEditor` and any unsupported control attribute stop the
  build with an `error[aot]` diagnostic. The native window host reuses
  `byard_core::edit` for text field focus, typing, caret, selection by a drag or by
  two and three presses, scrolling, clipboard,
  IME composition and commit, Backspace/Delete/arrows/Home/End, Space/click for
  toggles, checkboxes and radio buttons, drag/arrow keys for sliders, and exposes matching
  accessibility roles, values and actions while staying idle when nothing
  changes.
- A grid accepts column and row templates, including fractions, pixels, auto
  tracks and repeated tracks. Its children can set their row and column and
  span multiple cells. Templates and placements can change with state.
- `ScrollView` with `axis`, `offset` (whole, or an axis on its own), `windowed` and
  `row_height`. It comes in a `Node::Scroll`, right before its `Node::Open`, which
  says for each axis what moves it: nothing, the host, the view, or a control the
  host writes with `Input::Slide`. The list of a `windowed` one is a `Column` of one
  `for` with one element in it. It asks for its rows with `Node::Rows`, where a host
  writes the ones in view, and one that writes nothing is given all of them.
  The window host can snap to a page or an item, with `snap_align` and
  `snap_spring`. Bind `page` to an integer state to read and change the
  selected page. `page_count` limits how far it can advance.
  Use `end_reached` with `end_threshold` to request more rows and
  `pull_refresh: true` with `refresh` to reload them. With `collapse_header`,
  the first child stays at the top and can read `scroll_fraction` as the
  offset grows from zero to the header height minus `collapse_min`.
- `Overlay` with `modal`, `dismiss_on_outside`, `scrim`, `dismiss =>`, `a11y_label` and
  `a11y_hidden`, and `anchor` by one of its words on a container directly in it. A
  `Node::Overlay` comes before the container that is the layer, and a `Node::Anchor`
  before one that is put at a side of the window. The host draws the layers last, in
  the order written, keeps what is done over a modal one from the page, gives it the
  keyboard and gives that back. An overlay child can use `anchor_to` with a previously
  named element, an edge, alignment and gap.
- Layout containers `Grid`, `Column`, `Row`, `Box`, `ZStack` and `ScrollView`, nested to any depth and
  mixed with `Text`, `Button`, `Spacer`, `when`, `for` and components. The
  generated visitor streams `Node::Open`, `Node::Close`,
  `Node::Spacer`, `Node::Text`, `Node::Button`, `Node::TextField`,
  `Node::Toggle`, `Node::Checkbox` and `Node::Slider`, each with a plain-data
  `Props` value. Sizes and their least and most
  (`width`, `min_width`, `max_height`, …), `gap`, `row_gap`, `p` and `m` with
  their sides and tuples, `grow`, `shrink`, `basis`, `align`, `align_self`,
  `justify`, `alignment`, `direction`, `wrap`, `bg`, `radius`, `rrect`, `smooth`,
  `border`, `border_width`, `border_gap`, `opacity` and the lettering of a text (`size`,
  `weight`, `typo`, `color`, `max_lines`, `overflow`, `text_align`) are laid out
  and painted by the code the interpreter uses, so the picture is the same.
  They may read state and are read again on every visit, so `update.changed`
  says nothing of them. What a `let` makes of a list, by a `filter` or a `sortBy`,
  is kept until a state it reads changes. On a `Box`, `Column` or `Row`,
  `fuse` joins the opaque backgrounds of its direct children. Children with
  shadows, gradients or blur keep their own backgrounds.
- A declared project font selected by a theme style or a literal `font`, with up to
  six axes in `variations`, which may change with state or move `with` a curve. A
  `wght` among them is the weight.
  The generated module embeds the used faces in `FONTS`. Custom hosts use
  `Props.family` as an index into that table for both layout and paint.
- `translate`, `scale`, `rotate` and `origin`, `gradient` and `gradient_offset`,
  `blur`, `blur_saturation`, `blur_quality`, `backdrop_tint`,
  `ripple` with `ripple_active`, `ripple_duration` and `ripple_radius`,
  `overlay`, `outline` with its width and offset, and `shadow`. They come right
  before the element in a `Node::Effects` and a `Node::Shadows`, which an element
  without any does not send.
- `cursor` with a keyword or a conditional choice of keywords, including a pressed state.
- `light` with its halo, its look and the place it gathers at, `hand_light` and
  `aurora`, on any element with a box. They come in a `Node::Light`. The host
  follows the hand and keeps the clock of a press and of an aurora, in the
  colours `View::look` names.
- `with` a curve (`anim.linear`, `anim.ease` and its kin, `anim.spring`, and a
  curve named in the theme) on a number, a length, a colour, a corner, a side, a
  transform, a gradient or a shadow, also between the states of a style. The view
  keeps no clock for it: `Node::Move` hands the host the value it is going to and
  the curve, and the host writes over it where it is now. One that writes nothing
  shows every value at its goal.
- `repeat`, `reverse`, `delay`, `from`, `restart` and `anim.stagger`, which go
  with the value in `Plays`, and `anim.keyframes`, whose values are all sent in
  a `Node::Steps`. What a state writes and the element does not goes once and at
  once.
- `style { … }` values with `merge` and spreads, and their `on` blocks for
  `hover`, `pressed`, `focused`, `focus_visible`, `disabled`, `selected`,
  `invalid`, a window size and any of these together, on a container, a `Text`
  or a `Button`, and with `checked` and `indeterminate` on a value control.
  `dragging` is on an element a press moves. An accepted incoming drag sets
  `drop_target`. A named element can supply hover, press, focus, focus visibility,
  dragging and drop state in the same view. `focus_within` stops the build.
- `on enter` and `on leave`, on what a `when` or its `else` shows. `Node::Enter`
  asks the host whether the element that comes next is new, and one that writes
  nothing has it start at its own values. What leaves is drawn between a
  `Node::Leaving` and a `Node::Left`, with what it said last, until the host
  tells the view that nothing of it moves with `View::leave(&[id])`; its effects
  end as it begins to leave. A list in the departing branch keeps the rows it had
  when the branch closed. Keyed rows in a nonvirtual list can
  leave individually. A returning key keeps its row until the host acknowledges
  removal. Row unmount handlers run when the exit starts. A `when let` branch
  and nested navigation still restrict exit animations.
- The events `tap` (or `click`), `double_tap`, `long_press`, `pointer_enter`,
  `pointer_exit`, `pointer_down`, `pointer_up`, `pointer_move`, `drag_start`,
  `drag`, `drag_end`, `key_down`, `key_up`, `focus`, `blur`, `focus_in` and
  `focus_out` on a container, a `Text` or a `Button`, with `disabled` and
  `interactive`. A value control takes the ones about the pointer coming and
  going and about focus. A pointer event hands over `x`, `y`, `width` and
  `height`, a drag also `dx` and `dy`, and a key event the key. The `wheel` event carries
  `dx`, `dy`, `phase` and `precise`. The `pinch`, `rotate` and `swipe` events carry
  a phase and respectively `scale`, `angle` or `direction` and `progress`.
  A `smart_zoom` reports `at.x` and `at.y`. A `drag_end` adds `outside`,
  `screen.x` and `screen.y` at release. The screen position includes the
  window origin where the desktop provides it. The `secondary` and `chord`
  events stop the build.
- A container can offer a file, URL or text with `drag_out`. An incoming drag
  must match a kind in `drop_accept`. The `drag_over` and `drop` handlers can
  read `files`, `urls`, optional `text`, optional `image` bytes and local
  `at.x` and `at.y`. The host sends `drag_leave` when the offer moves away,
  stops matching or is released.
- `on measure` in a container, with `it.w`, `it.h`, `it.x` and `it.y`. The host
  runs the action in `Area::measured` when the element is given another place or
  size, and what it writes is drawn at the next frame. An animation that was
  only waiting for the first measure starts from it.
- The `a11y_*` attributes except `a11y_described_by`.
  A `radio_group`, `tab_list`, `menu` or `grid` takes one Tab stop. Arrows skip
  disabled members and wrap, but for those of a grid, which stop at its edges.
  Moving onto a radio selects it. A tab waits for
  activation and also accepts Home and End to move focus.
- A named `Slot` can be forwarded and checked against `none`. Layout attributes
  on a component call are evaluated in the caller and applied to the roots
  the component draws. Pass a component parameter in parentheses if its name
  is also a layout attribute.
- What an element is besides what it draws comes right before it in a
  `Node::Area`: its number, the action of each event, whether it takes input,
  and its `a11y_*` values. Give an action's number to `View::tap`, or to
  `View::act` with the `Details` its event hands over. If a state block can change the picture, tell the view what the pointer
  and the keyboard are on with `View::touch(Touch { … })`, which says whether to
  draw again.
- `context` declarations and `provide`, read and written from any depth, and
  the theme of the project: `theme.*` tokens, `t.dark`, colours by name and the
  sizes of `typo`.
- Explicit `Window` roots can appear in a `when` or a keyed loop. They share
  application variables and keep their own input and layout. A `close`
  handler decides when to remove its window. Without one, closing the
  window ends the program. See [several windows](windows.md).
  In a custom Rust entry point use `APP.run_windows(program(), registry)`.
  A standalone module exposes `View::windows` to enumerate mounted windows
  and `View::select_window` to choose one before visiting it. Re-enumerate
  after an action because a removed window's key expires.
- A [panel](panels.md) can follow a connected output in a keyed loop over
  `screens`. The native desktop host requires Wayland layer shell for these
  programs. It keeps running when the last panel disappears. The compositor
  assigns stretched dimensions. Other dimensions default to the measured
  content size. For a standalone module, call `View::set_screens` with
  tuples of connector name, description and `[x, y, width, height, scale]`
  before enumerating the roots and whenever the output configuration changes.
- What the window is like, by its fields: `window.width`, `window.height`,
  `window.focused`, `window.system_dark`, `window.reduced_motion` and
  `window.safe_insets`. The latter exposes `top`, `left`, `bottom` and `right`
  in logical pixels. Native hosts pass those four values in that order in
  `Window::safe_insets`. They default to zero. A container with
  `drag_region: true` moves the window when pressed outside its controls. A host of
  your own tells the view with `View::window(Window { … })`.
- Lifecycle effects (`on mount => …`, `on unmount => …`), timers (`every D => …`,
  `after D => …`) and the local clock (`now()`). Lifecycle blocks and timers
  work in the root view, in components, in `when` branches and in keyed `for`
  rows. `on mount` runs in source/mount order inside the same turn as its scope
  appears, so state it writes is visible immediately. `on unmount` runs once
  with the scope's state, row item and row index as they were when the scope
  left; a keyed row that only moves fires neither. Timer durations are numeric
  expressions evaluated when the scope mounts; a dynamic duration of zero or
  less is not armed, and a literal `0ms` fails strictly. Timers follow the
  caller's monotonic clock via `View::next_wake() -> Option<u64>` and
  `View::advance(now_ms: u64) -> Option<Update>`, never reading real time or
  spawning a thread. `every` drifts to `now_ms + period_ms` after a late tick
  or a large advance rather than bursting, matching the interpreter's test
  clock. Closing a `when` branch or removing a keyed row cancels its timers and
  ignores late ticks; reopening starts fresh. `now()` is allowed only inside
  actions and returns local ISO text (`YYYY-MM-DDTHH:MM:SS`) from a
  caller-supplied clock (`View::with_wall_clock`, `View::set_wall_clock`,
  `View::with_clock`, `View::set_clock`); the generated module stays `std`-only.
  The native window host feeds `now()` from the system local wall clock and
  sleeps until `next_wake()` (staying idle with no deadline when no timer is
  mounted). The host also dispatches `on notification_click`, `on memory_pressure`,
  `on change`, `on measure` and `shortcut`. Use `focused` and `chord` to capture
  a replacement key combination.
- Navigation containers `NavStack(path: …)` with `route "pattern" {|params| … }`
  and `NavHost(active: …)` with `tab "name" { … }`, including nesting inside
  components, `when` branches and tabs. Direct writes to the driving `var`,
  `navigate(var, path)`, `replace(var, path)` and `back(var)` (including
  `if back(var)` and `let ok = back(var)`) match the interpreter. Route patterns
  support literal segments, `:name` parameters (available as `params` and
  `route.params`) and trailing `*` wildcards in declaration order, with
  `route.path` set to the concrete path. An unmatched path keeps showing the
  last matched route. Each live stack entry or visited tab preserves its own
  state while covered and unmounts its lifecycle effects and timers while off
  screen; popping or replacing discards an entry, runs its `on unmount` once
  with its state, stops its timers and mounts fresh on the next visit.
  `max_depth` accepts an integer literal on `NavStack` (default `10`, `0`
  disables) and reflects the current path back when a push is refused.
  `transition` by its name, `swipe_back` and `gestures` written as `true` or
  `false`, and the layout and paint properties of a container are supported. A
  `Node::Turning` comes before the container and a `Node::Screen` before each
  screen that shows, two of them while one gives way to the other. The host keeps
  the clock and the finger: it says it does with `View::turns(true)`, and what
  became of the screens with `View::turn(id, Turn::…)`. Without the first, a screen
  is there at once. A `NavStack` with `deep_link: true` can receive a URL at
  startup or when the operating system opens one. `on open`, `route_change`, `max_depth`
  on `NavHost`, non-literal `max_depth` and any other unsupported property fail
  with an `error[aot]` diagnostic naming what to remove. The native window host
  clears focus and any active IME preedit when a text field leaves the screen.

- A persisted store reads and writes its data through the built-in store
  service. The host must handle those calls for data to survive a restart.

This backend still lacks recursive and uninstantiated generic types, `chunk`,
anonymous shapes (`enumerate`, `zip`),
`nowUtc()`, direct async I/O and multiple surfaces.
Some list methods that take no lambda require concrete scalar or record
elements. An `Int` kept in a list of `Float`s is divided as a whole number where the checker does not know the type of the value read
(`xs.max() / 2`), which only the running program can tell, so such an operation
stops the build unless one side is surely a decimal: write `xs.max() / 2.0`, or
name the value with its type, `let top: Float = xs.max() ?? 0`. In a list
literal, write an expression that produces an absent item, such as
`present ? value : none`. A bare `none` item is a text token in Byld.
In edition 2027, write payload constructor fields in declaration order if
the value will be interpolated. Unsupported operations stop the build with
a source diagnostic.
The optional source map starts with schema and edition, then package names and
tab-separated site records with kind, global start and end offsets, quoted filename,
line and column. Keep this file alongside debug symbols for diagnosing an overflow.

## `byard bundle`

```text
byard bundle [OPTIONS] (--bin <EXE> | --aot | --aot --bin <EXE>) [PATH]
```

Packages a built app with its project, to run where its sources are not: a `.app` on macOS, a
directory elsewhere, or with `--layout linux` a prefix with a launcher entry and icons. See
[shipping](shipping.md).

| Argument or flag | Default | |
|------------------|---------|-|
| `[PATH]` | the current project | The project directory or `byard.toml`. |
| `--aot` | | Leave the project out of the bundle, since the view is native. Without `--bin` the application is compiled here, by the same strict backend as `build --aot`. |
| `--bin <EXE>` | required unless using `--aot` | The app's executable, built, as by `cargo build --release`. |
| `-o`, `--out <DIR>` | `.byard/bundle/` in the project | Where to write the bundle. |
| `--layout <LAYOUT>` | the shape your system uses | `app`, a macOS application bundle, `dir`, a directory holding the executable and `project/` beside it, or `linux`, a freedesktop.org prefix with `bin/`, `share/`, a `.desktop` entry, icons and AppStream metainfo. |
| `--archive` | | Also packs the Linux layout as `<exe>-<version>-linux-<arch>.tar.gz` beside it. Needs `--layout linux`. |

## `byard add`

```text
byard add [OPTIONS] <NAME>
```

Adds a dependency to `byard.toml`, then runs `byard get` to fetch and lock it. `install` is another
name for it. Choose one source.

| Argument or flag | |
|------------------|-|
| `<NAME>` | The package's name, a byld identifier such as `kit`. |
| `--path <PATH>` | Use a local directory. |
| `--git <GIT>` | Use a git repository. Pin it with `--tag` or `--rev`. |
| `--tag <TAG>` | Pin the git source to a tag. Conflicts with `--rev`. |
| `--rev <REV>` | Pin the git source to an exact commit. |
| `--registry <REGISTRY>` | Use a registry, a directory or an `http(s)://` URL. |
| `--version <VERSION>` | The version requirement for `--registry`, by Cargo's rules, such as `^0.3`. Defaults to `^` the newest version published. |

`--version` applies only to `--registry`, and `--tag` and `--rev` only to `--git`. See
[packages](packages.md).

## `byard get`

```text
byard get
```

Fetches dependencies and writes `byard.lock`. It is the only command that writes the lockfile. A lock
that still satisfies `byard.toml` is kept, and no registry is contacted. It takes no arguments and works
on the project in the current directory.

## `byard publish`

```text
byard publish [OPTIONS] [PACKAGE]
```

Publishes the package in a directory to a registry directory. The package needs a `name` and a `version`
in `[package]`. It runs `byard check` on the package first and publishes nothing if that has errors; there is no
flag to skip it.

| Argument or flag | |
|------------------|-|
| `[PACKAGE]` | The package directory. Defaults to the current directory. |
| `--registry <DIR>` | The registry directory. Defaults to the `BYARD_REGISTRY` environment variable. |

Without either, it stops and says to pass `--registry` or set `BYARD_REGISTRY`.

## `byard controllers`

```text
byard controllers [OPTIONS] [PATH]
```

Writes or checks `controllers/<Name>.json` descriptor files for the Rust controllers registered
by the project. See [controller descriptors](rust-controllers.md#controller-descriptors).

The project directory must contain a `Cargo.toml`. The command runs `cargo run` in debug mode
with `BYARD_DESCRIBE` set to a temporary directory. In debug builds only, `App::run` and
`App::shot` write each described controller's JSON and exit before the engine, window or any
controller method runs.

| Argument or flag | |
|------------------|-|
| `[PATH]` | The project directory or `byard.toml`. Defaults to the current project. |
| `--check` | Writes nothing. Lists missing or out-of-date files under `controllers/` and exits 1 if there are any. |
| `--bin <NAME>` | Selects the binary target to run when the Cargo package has more than one. |

## `byard clean`

```text
byard clean [FILE]
```

Removes `.byard/cache` and `.byard/generated` from the project. Package checkouts are left alone.

| Argument | |
|----------|-|
| `[FILE]` | The project or `.byd` file. Defaults to `byard.toml`. |

## `byard doc`

```text
byard doc [OPTIONS] [PATH]
```

Writes the Markdown page of the project or package: every view, function, type, enum, context,
store and constant it makes public, by kind and by name, each with its signature as written and
what its `///` comment says (see [comments](language-reference.md#source-text)). A `private`
declaration is the package's own and is left out.

| Argument or flag | |
|------------------|-|
| `[PATH]` | The project directory or `byard.toml`. Defaults to the current project. |
| `-o`, `--out <OUT>` | Where to write the page. Without it, the page is printed. |

## `byard explain`

```text
byard explain <NAME>
```

Prints what the error `NAME` means, why it is one, and a program that has it: its section of the
[error index](errors.md). The name is the word in the brackets of a diagnostic, and
`byard explain error[UnknownAttribute]`, pasted as it was printed, works too. A name no error has is
an error that suggests the closest one.

| Argument | |
|----------|-|
| `<NAME>` | The error's name, as `UnknownAttribute`. |

## `byard estela`

```text
byard estela [FILE]
```

Starts [Estela](estela.md), Byard's studio for icons and drawings, on a file or on the start
screen.

| Argument | |
|----------|-|
| `[FILE]` | The drawing, icon family or SVG file to open. Defaults to the start screen. |

`byard` looks for Estela next to itself, on `PATH`, in cargo's `bin` folder and, on macOS, in
`Applications`. Set `BYARD_ESTELA` to point to a specific executable; if it is set and names no
file, `byard` stops and says so rather than searching further. When Estela is missing or cannot
run, `byard` prints the `cargo install` command for the matching version.

## `byard.toml` at a glance

| Table | Holds | Chapter |
|-------|-------|---------|
| `[project]` | `name`, `entry`, `icon`, `edition` | [Getting started](getting-started.md) |
| `[package]` | `name`, `version`, `edition`, for a library | [Packages](packages.md) |
| `[dependencies]` | Packages the project uses | [Packages](packages.md) |
| `[theme]` | Scheme, seed, colours, type, shapes, breakpoints | [Theming](theming.md) |
| `[assets.fonts]` | Typefaces | [Theming](theming.md) |
| `[assets.vectors]` | Icons to bake that no literal names | `byard build` above |
| `[desktop]`, `[desktop.files]`, `[desktop.processes]`, `[desktop.sockets]` | The services of the desktop the project uses, and what they may reach | [Desktop services](desktop.md) |
| `[desktop.notifications]` | `timeout`, `keep` and `replace`, for a shell that shows the notifications | [Desktop services](desktop.md#notifications) |
| `[http]`, `[http.hosts]` | Where requests go | [Data and I/O](data-and-io.md) |
| `[native_views.Name]` | Elements the Rust half draws | [Native views](rust-native-views.md) |
| `[platform_views.Name]` | OS views the app hosts | [Platform views](rust-platform-views.md) |
| `[bundle]` | `name`, `id`, `version`, and for Linux `categories`, `summary`, `license` | [Shipping](shipping.md) |
| `[dev]` | `frame_budget`, `hud`, `statusline` | [The dev loop](dev-loop.md) |
| `[lints]` | `unused-variable`, `unused-parameter`, `unused-view`, `untyped-reply`, `shadowed-shortcut`, each `"warn"` or `"allow"` | `byard check` above |

An unknown key is an error that names it and suggests the closest known one, at the top level and inside
`[project]`, `[package]`, `[assets]`, `[theme]` (and `[theme.color]`), `[dependencies]`, `[dev]`, `[http]`,
`[bundle]`, `[lints]`, `[native_views]` and `[platform_views]`.

Native and platform view declarations belong to the project that declares them.
Two projects open in the same editor can give `WebView` different properties,
events and commands. Save `byard.toml` to replace the declarations in a running
`byard dev` session. The app uses its registered Rust views and reports a
mismatch with the manifest at startup.
