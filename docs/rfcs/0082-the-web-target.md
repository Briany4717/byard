# RFC-0082: The web target, a byld program in the browser

- **Status:** Accepted
- **Author(s):** Briany4717
- **Created:** 2026-12-14
- **Last updated:** 2026-12-23
- **Depends on:** RFC-0001 (threads and the Relay), RFC-0002 (the resolver), RFC-0009 (the AOT
  vector atlas), RFC-0028 (controllers), RFC-0029 (capabilities), RFC-0034 (fonts),
  RFC-0040 (IME), RFC-0042 (the accessibility tree), RFC-0046 (budgets), RFC-0072 (hidden
  surfaces).

> **Placement:** `docs/rfcs/0082-the-web-target.md`

---

## Summary

A byld program runs in a browser tab: the same views, the same interpreter, the same encoder,
drawn on a `<canvas>` through WebGPU, or WebGL2 where there is no WebGPU.

1. **One thread.** On `wasm32` a step of the logic and a frame run one after the other on the
   page's main thread, and only when there is something to do.
2. **A host crate, `byard-web`.** It owns the canvas, turns DOM events into `InputEvent`s and
   gives the engine its surface. `byard-platform` stays a desktop crate.
3. **A web bundle.** `byard build --web` checks the project on the developer's machine and
   writes the checked program, its theme, its fonts and its icons as one file. The page reads it
   and runs it; there is no lexer, parser or checker in the module.
4. **The engine made portable.** Threads, clocks, files and the network go through one seam
   per concern, with a native and a web side.

## Motivation

There is no way to try Byard without installing a Rust toolchain. The site shows screenshots
from `byard shot`; a reader cannot press the button in them. A playground, an example that runs
inside the guide, and apps that ship as a link all need the same thing: the engine in a browser.

Less of it is missing than it looks. A probe on `main` at 158d1ca found that:

- `byard-core` and `byard-compiler` pass `cargo check --target wasm32-unknown-unknown` after
  three changes: Tokio without `rt-multi-thread` and `net` on `wasm32`, a current-thread runtime
  in `Relay::new`, and the compiler naming the `byard-core` features it uses.
- A runner of about 150 lines, which resolves one in-memory `.byd`, lowers it, and draws it with
  `EncoderSubsystem` into a canvas surface, builds and links. Release, `opt-level = "z"`, no
  `wasm-opt`: 5.56 MB, 1.71 MB gzipped with WebGPU only; 5.66 MB, 2.10 MB gzipped with WebGL2
  as well.
- `resolve_program` already takes `SourceFile`s and a `PackageProvider`; it never touches the
  file system (RFC-0008 Pillar C). Fonts reach the theme as bytes (`DeclaredFont::bytes`).

What fails is at run time, and it is the subject of this RFC:

| Where | What it does today | On `wasm32-unknown-unknown` |
|---|---|---|
| `Relay::spawn_logic_from_view`, `Engine::start_logic` | spawns `byard-logic-thread`, parks on `IdleGate` | `thread::spawn` fails |
| `vector::jit` | generates MSDF fields on `thread::spawn`, reads SVGs with `std::fs` | fails |
| `Relay::new` | multi-thread Tokio pool for I/O, timers and image decode | no worker threads, no reactor |
| `Instant::now`, `SystemTime::now`, `chrono::Local` | frame times, deadlines, `now()` | panics |
| `text::system_fonts` | scans the system's fonts once per process | finds none: text without a declared font is not drawn |
| `texture_sampler`, `cap::store` | read and write files | no file system |
| `cap::http` | `reqwest` with rustls | needs the browser's `fetch` |
| `canvas_shape.wgsl` | reads `var<storage>` records | WebGL2 has no storage buffers |
| `byard-platform` | winit, arboard, AccessKit | arboard does not build; AccessKit has no web adapter |
| `byard-project::deps` | fetches packages with `reqwest::blocking` | does not build |

## Guide-level explanation

### Building

```sh
byard build --web            # writes .byard/web/
python3 -m http.server -d .byard/web
```

The directory has everything the page needs:

```text
index.html                 the page
byard.js                   loads the module and runs the program
byard_web.js               the module, for WebGPU
byard_web_bg.wasm
byard_web_gl.js            the module, for WebGL2
byard_web_gl_bg.wasm
app.byweb                  the program
art/…                      its pictures, where the program names them
```

Any static host serves it, from any path; it needs no special headers. A visitor downloads one
of the two modules.

The project is written in byld only. It uses the module of the release `byard` is from, which
`byard build --web` downloads once (Q7), so it needs no Rust toolchain.

### Embedding

```html
<canvas data-byard="app.byweb"></canvas>
<script type="module" src="byard.js"></script>
```

or, from a script:

```js
import { run } from "./byard.js";
const app = await run(document.querySelector("canvas"), "app.byweb");
app.stop();
```

The canvas takes the size the page gives it. The program sees that size as its window's and the
device pixel ratio as its scale. A page can hold several, which share the module.

### What a byld program sees

Nothing new. `every`, `after`, `Http`, `Store`, `Json`, `now()`, text fields with an IME, the
clipboard and focus behave as they do on the desktop, with the differences listed in §6.

## Reference-level explanation

### 1. One thread

The body of the native loop, from its wakes to publishing a frame, is `LogicLoop::step`, which
returns a `Pace`. On native targets the logic thread calls it and parks as before; the thread and
every pacing rule stay where they were. In a page, `byard-web` calls `step` and then
`Engine::render_latest` from one `requestAnimationFrame` callback.

The page asks for a callback only when something is due: an event arrived, a timer or an answer
woke the logic, a frame was published, or the program says it still moves. A program at rest asks
for none and has no timer, which is what `idle.logic_wakes_per_second = 0` in `ci/budgets.toml`
asks of the desktop. A hidden tab gets no animation frames, so there the logic turns on a timeout
and nothing is drawn.

`Signal<T>` stays `!Send`. Nothing about the reactive model changes; the thread it lives on is
the only one.

### 2. Background work

`byard_core::task` is the seam: spawning, sleeping, deadlines and `yield_now`. On native targets
it is Tokio. In a page a task is a promise and every timer there is shares one `setTimeout`.

| Work | Native | Web |
|---|---|---|
| I/O, timers | Tokio's pool | `spawn_local`, one `setTimeout` |
| Image decode | decode threads, `image` | `createImageBitmap`, then a texture copy |
| Icon fields | a thread of their own | none: the bundle carries them |
| `Store` | a JSON file | the same JSON, one `localStorage` item |
| `Http` | `reqwest`, rustls | `fetch` |

Results reach the logic through the Relay's channel on both, so the order inside a tick
(RFC-0028 §6) is unchanged. `Store` reads its document again for each operation, because another
tab may have written it.

### 3. Time and size

The clocks are named in `byard_core::time`. On native targets they are `std`'s types themselves;
in a page they are `web-time`'s, which read `performance.now()` and `Date`.

The module is built with a profile of its own, `web`: the release profile, optimized for size,
except `byard-core` and `taffy`, which run in every frame. Measured on 2026-12-23 against
everything at `opt-level = 3`, the module is 16% smaller to download and a frame of
`examples/plan` takes 6.1 ms of the page's thread instead of 5.7.

### 4. Fonts and pictures

A browser does not let a page read the system's fonts, so the program's are all there are: the
faces its theme declares (RFC-0034), and Manrope for body text when it declares none, which
`byard build --web` then puts in the bundle. A character no face has is not drawn, and
`byard build --web` lists the ones the program writes.

Pictures are served beside the bundle under the paths the program names. The browser decodes
them, off the page's thread.

### 5. GPU

There are two modules, because WebGL2 needs a shader translator and a second graphics layer that
a visitor with WebGPU would download for nothing. `byard.js` asks for a WebGPU adapter and loads
the module for WebGPU if there is one that is a graphics card. An adapter that draws on the
processor (`isFallbackAdapter`, what Chrome offers on many Linux machines) is passed over: WebGL2
there often has the card.

WebGL2 differs in five places:

- It has no storage buffers. The shape records of `canvas_shape.wgsl` go to an `Rgba32Float`
  texture, five texels to a record. The shader is one source with the read behind a function.
- A buffer holds indices or vertices, not both, so the instance arena keeps its indices in a
  second buffer.
- A surface cannot be copied to, so the finished picture is drawn on it. Only its colour: the
  canvas is opaque, as WebGPU makes it.
- A uniform is a multiple of 16 bytes, so the viewport's is a `vec4`, on every target.
- A draw cannot add to its indices, so a clip mask's are written with the sum done, on every
  target.

A browser may take the graphics device back. The program then ends and starts again, from its
beginning and what it stored. With WebGL2 it waits for the browser to return the context. If a
device is lost within ten seconds of starting, the page says so instead of trying for ever.

### 6. The host, `byard-web`

| Concern | Web |
|---|---|
| Size and scale | `ResizeObserver`, in the screen's own pixels where the browser tells them |
| Pointer | Pointer Events, captured on press so a drag that leaves the canvas still ends |
| Wheel | `wheel`; it scrolls the page when nothing under it in the program can move |
| Keys | `keydown` and `keyup` on whatever stands for the focused element |
| Text, IME and phone keyboards | a `<textarea>` over the caret while a field has the focus (RFC-0040) |
| Clipboard | the `copy`, `cut` and `paste` events |
| Scheme | `prefers-color-scheme` |
| Visibility | `visibilitychange`, as RFC-0072's hidden surface |
| Cursor | the canvas's CSS `cursor` (RFC-0073 §4) |

**What is shared with the browser.** A window's keys are all the program's; a page's are not. The
host asks the interpreter whether a key was used and leaves to the browser what was not, so
`F5` and the browser's own shortcuts work. Tab leaves the canvas after the last thing in it and
comes back at the first.

**Accessibility.** A canvas is opaque to a screen reader. `byard-web` lays elements nobody sees
over it, one for each node of the `AccessTree` (RFC-0042), with its role, name, state and place,
and what is done to them is done in the program. No page can ask whether a screen reader is
there, so they always are. They follow the tree when the program is at rest or has moved for a
while, so an animation does not pay for them.

**Refused by `byard build --web`**, with the place in the program that asks for it:

- a program that writes its own `Window`s or `Panel`s (RFC-0068): a page is one surface;
- native and platform views (RFC-0039, RFC-0069), which are drawn in Rust;
- the app's own controllers and the desktop services (RFC-0083), which run beside a program.

**Warned about:** the calls of `System` that a browser keeps to itself, which answer
`unsupported`, and characters no face has.

**Not there:** dropping files on the program and dragging out of it (RFC-0073 §2). Dragging
inside the program works.

### 7. The web bundle

`app.byweb` holds the program after it was checked: the views as the checker left them, the theme
with its faces, the icons as distance fields, the `[http]` and `[system]` tables, and where each
line of the sources starts, so an error at run time names its file and line. The sources
themselves are not in it.

The format (`byard_compiler::wire`) is the values in the order the types declare them, with no
names. The structs and enums are listed field by field and the Rust compiler refuses a list that
is not complete, so a new field cannot be forgotten. It is private to one version of Byard: the
file begins with the version and the format's number, and a page refuses any other, naming both.
Reading trusts nothing: lengths, tags and depth are checked, and bytes that are no program are an
error, not a panic.

### 8. The site

`byard build --web` writes the files listed above. Each is asked for with the build's hash, so a
browser that kept one of another build asks again. `index.html` paints the theme's background
until the program draws, has a Content Security Policy that lets only the scripts beside it run,
and takes its title, description and icon from `byard.toml`.

### 9. CI

The `Web` job, on every pull request:

- runs clippy for `wasm32-unknown-unknown`, with and without `webgl`;
- measures what a visit downloads against `[web]` in `ci/budgets.toml`, for each module;
- measures the playground's modules the same way, and runs the guide's *Learn* examples in them;
- drives a program in headless Chrome through the DevTools protocol, once with WebGPU and once
  with WebGL2: that nothing runs at rest, input, text with an IME, focus, the accessibility
  elements, `Http`, `Store`, resizing, a hidden tab and a lost device, and that both draw the
  same picture.

### 10. The playground

A page can also check and run sources written in it. That needs the resolver, the checker and a
font in the module, 0.3 MB more gzipped, so it is a module of its own: `byard-web` with its
`playground` feature, which `byard build --web` never writes. `ci/playground.py OUT` builds it for
WebGPU and for WebGL2 and puts `byard.js` and `playground.js` beside them.

```js
import { check, run } from "./playground.js";

const { program, said } = await check(source);
const app = program && (await run(canvas, program));
```

- `check` takes the whole of a `main.byd` in the newest edition through the steps of
  `byard check`, which moved to `byard_compiler::check` for it, and answers with what the command
  would print. `program` is the bundle `byard build --web` would write, so there is one way to run
  a program. It is missing when there is an error.
- `app.replace(program)` goes on with another version as `byard dev` does after a save: a view
  whose variables are the same keeps what they hold. A source with a mistake gives no program, so
  the last one goes on running.
- A source has no `byard.toml`: no packages, no theme or fonts of its own, no pictures but those
  beside the page, and text in Manrope. A program that writes its own windows is refused.

The editor and its look belong to the page that has them. The guide does not use it yet.

## Cost

- Native builds: nothing at run time. The clocks are `std`'s and `task` is Tokio's.
- Web: one thread does logic and drawing, so a heavy step delays its own frame. The desktop
  hides that cost on a second core.
- The download, gzipped: 1.81 MB for the module with WebGPU and 2.53 MB with WebGL2, the same
  for every program, plus the program. Manrope is 67 KB of the smallest one.

## Drawbacks

- A third host to keep working, and a CI job that needs a browser.
- Two modules to build and to test, for one visitor's choice.
- The accessibility elements are a second rendering of the interface that has to stay in step
  with the first.
- Without system fonts, text in a script the declared faces do not cover shows nothing.

## Rationale and alternatives

- **Threads in wasm (atomics and `SharedArrayBuffer`).** Keeps the logic thread. It needs a
  nightly toolchain with `build-std`, `Cross-Origin-Opener-Policy` and
  `Cross-Origin-Embedder-Policy` headers on every host (GitHub Pages cannot set them), and the
  main thread may not block, so every `recv` and `park` on it has to change anyway. The probe
  shows the single-thread path already works with what `App::shot` does.
- **winit's web backend inside `byard-platform`.** winit runs on the web, but `byard-platform`
  is the desktop: arboard, AccessKit, the Wayland shell, X11 and macOS drag and drop. Each would
  need a `cfg` around it, and the IME and accessibility parts would still be written from
  scratch. A separate crate keeps both readable.
- **Compile byld to Rust and ship that.** The Prod transpiler (RFC-0001 §7.3) does not exist.
  The interpreter does, it is what the probe ran, and it is what a playground needs anyway.
- **Embed the program in the `.wasm`.** One file, but every edit to a view rebuilds the module,
  and a playground has no module to rebuild. A bundle beside one shared module serves both.
- **Not doing it.** Byard stays something a reader can only see in pictures until they install
  Rust.

## Prior art

Flutter web's CanvasKit renderer, which draws to a canvas and keeps a semantics tree in the DOM
for accessibility. egui and eframe on the web, one thread with `requestAnimationFrame` and a
hidden text input for IME. Bevy's WebGPU and WebGL2 builds of the same wgpu renderer. Figma,
which draws its canvas with WebGL and WebGPU from compiled code. Slint's wasm target.

## Resolved questions

### Q1, one thread or worker threads

**Options.** (a) One thread, logic and drawing in turn. (b) The logic thread in a Web Worker
with shared memory. (c) The logic in a worker, frames sent by `postMessage`.

**Resolution: (a).** (b) needs cross-origin isolation, which static hosts like GitHub Pages
cannot provide, and a nightly toolchain. (c) copies every frame across, which is the cost the
Relay's `Arc<RenderFrame>` swap exists to avoid. The split between logic and drawing stays in the
code as `step` and `render_latest`, so (b) can be added later.

### Q2, a new crate or a winit backend

**Resolution: a new crate, `byard-web`.** See Rationale.

### Q3, is WebGL2 supported

**Options.** (a) WebGPU only. (b) One module with both. (c) A module for each.

**Resolution: (c).** WebGPU is missing or draws on the processor on many Linux desktops and
Android phones, a large share of the people a link reaches, so (a) loses them. (b) makes every
visitor with WebGPU download 0.7 MB more, measured.

### Q4, where the default face comes from

**Options.** (a) No default: a web app must declare a font. (b) A face in the `.wasm`. (c) A face
in the bundle, only when the theme declares none.

**Resolution: (c).** (a) would make every example show no text. (b) charges every app for a face
many of them replace. Manrope is under the OFL, so it can ship in any bundle.

### Q5, how `Store` persists

**Options.** (a) `localStorage`. (b) IndexedDB. (c) The Origin Private File System.

**Resolution: (a).** RFC-0029 O5 chose one JSON document on purpose; `localStorage` holds it
under the bundle's id, and is the same model. Its synchronous write is the size of a settings
file. (b) and (c) are asynchronous APIs for datasets, which `Store` is not.

### Q6, which programs a web build refuses

**Resolution: one that would not be itself in a page.** A window, a view drawn in Rust or a
controller of the app's that is left out leaves a hole in the program, so each is an error with
its place. What answers `err` and lets the program go on is a warning.

### Q7, where the module comes from

**Options.** (a) Built on the developer's machine. (b) Embedded in the `byard` binary. (c) A
release asset, fetched once per version.

**Resolution: (c).** (a) makes a Rust toolchain with the `wasm32` target a requirement for a
project with no Rust in it. (b) adds 4 MB to every `byard`, used by few of them. The release
workflow builds `byard-web-<version>.tar.gz` before the programs and compiles its SHA-256 into
`byard`, which downloads that archive into the cache `byard get` uses and refuses any other. The
hash is checked again each time the cached copy is used. A `byard` built in a checkout builds the
module from it, and one from anywhere else takes it with `--engine DIR`.

### Q8, sources or a checked program in the bundle

**Options.** (a) The sources, resolved and checked in the page. (b) The checked program.

**Resolution: (b).** What runs is what was checked, it starts sooner, the page's module has no
use for the front of the compiler, and the sources are not published by accident. A playground,
which needs (a), is a module of its own (§10).

## Future possibilities

- An editor in the guide and on the site, on top of §10.
- `byard dev --web`: hot reload over a WebSocket.
- The app's own controllers in a page, compiled into a module of the app's.
- Dropping files on the program.
- Running the logic in a worker once cross-origin isolation is common on static hosts.
