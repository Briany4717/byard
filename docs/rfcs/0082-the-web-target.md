# RFC-0074: The web target, a byld program in the browser

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-14
- **Last updated:** 2026-12-14
- **Depends on:** RFC-0001 (threads and the Relay), RFC-0002 (the resolver), RFC-0009 (the AOT
  vector atlas), RFC-0028 (controllers), RFC-0029 (capabilities), RFC-0034 (fonts),
  RFC-0040 (IME), RFC-0042 (the accessibility tree), RFC-0046 (budgets).

> **Placement:** `docs/rfcs/0074-the-web-target.md`

---

## Summary

A Byard app runs in a browser tab: the same `.byd` views, the same interpreter, the same
encoder, drawn on a `<canvas>` through WebGPU, or WebGL2 where WebGPU is missing.

1. **One thread.** On `wasm32` the logic tick and the frame run one after the other on the
   page's main thread, once per `requestAnimationFrame`, as `App::shot` already does.
2. **A host crate, `byard-web`.** It owns the canvas, turns DOM events into `InputEvent`s and
   gives the encoder its surface. `byard-platform` stays a desktop crate.
3. **A web bundle.** `byard build --web` resolves the project on the developer's machine and
   writes one archive with the program, the theme, its fonts, its assets and the baked vector
   atlas. The page fetches it and runs it.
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
byard build --web            # writes dist/web/
python3 -m http.server -d dist/web
```

`dist/web/` holds `index.html`, `byard.js`, `byard_bg.wasm` and `app.byweb`. Any static host
serves it; it needs no special headers.

A project written only in byld uses the prebuilt module for the CLI's own version, which
`byard build --web` takes from the release (see Q7). It needs no Rust toolchain.

An app with a Rust controller is already a Rust crate whose `main` calls `App` (RFC-0028 §2).
For the web it calls `byard_web::run` from a `#[wasm_bindgen(start)]` function instead, is
built with `cargo build --target wasm32-unknown-unknown` and `wasm-bindgen`, and uses
`byard build --web --bundle-only` for `app.byweb`.

### Embedding

```html
<canvas id="app"></canvas>
<script type="module">
  import { run } from "./byard.js";
  run({ canvas: "app", bundle: "./app.byweb" });
</script>
```

The canvas takes the size the page gives it; the app sees that size as its window and the
device pixel ratio as its scale factor. A program with more than one surface (RFC-0068) runs
its main surface only, and `byard build --web` says so as a warning.

### What a byld program sees

Nothing new. `every`, `after`, `Http`, `Store`, `Json`, `now()`, text fields with an IME, the
clipboard and focus behave as they do on the desktop, with the differences listed in §6.

## Reference-level explanation

### 1. One thread

The body of the loop in `Relay::spawn_logic_from_view`, from `take_wakes` to `publish`, moves
into a `LogicLoop` with one method:

```rust
impl<'a> LogicLoop<'a> {
    /// One tick: wakes, async results, input, evaluate, publish.
    /// Returns what the native loop uses to decide how long to park.
    pub fn step(&mut self) -> Pace;
}
```

On native targets the logic thread calls `step` and parks as it does now; the thread, the
`IdleGate` and every pacing rule stay where they are. On `wasm32`, `byard-web` calls `step` and
then `Engine::render_latest` from one `requestAnimationFrame` callback. The Relay's frame slot,
recycle pool and channels are unchanged: they are correct on one thread, and keeping them means
the encoder reads frames the same way on both.

When `step` reports that nothing moves (`Pace::Idle`), `byard-web` stops asking for animation
frames and resumes on the next DOM event, timer or I/O result. An idle tab costs nothing, which
is what `idle.logic_wakes_per_second = 0` in `ci/budgets.toml` asks of the desktop.

`Signal<T>` stays `!Send`. Nothing about the reactive model changes; the thread it lives on is
simply the only one.

### 2. Background work

| Work | Native | Web |
|---|---|---|
| I/O pool, timers | Tokio multi-thread | `wasm-bindgen-futures::spawn_local`, `setTimeout` |
| Image decode | Tokio blocking pool, `image` | `createImageBitmap`, then a texture copy |
| MSDF generation (JIT) | `thread::spawn` | none: the bundle carries the baked atlas |
| Store | one JSON file | one `localStorage` item, the same JSON |
| Http | `reqwest`, rustls | `fetch` |

`byard-core` gains a `spawn` seam in `bridge`: `Dispatcher` holds a `Spawner` instead of a
`tokio::runtime::Handle`. The native `Spawner` wraps the handle; the web one calls
`spawn_local`. Results still reach the logic side through the Relay's `io_result` channel, so
tick step 0 (RFC-0028 §6) is unchanged.

`vector::jit` keeps its thread on native. On `wasm32` it does not exist: `byard build --web`
bakes every icon the program can reach (RFC-0009 §4) and a handle that is not in the atlas is
the same diagnostic `byard build` gives today. A non-literal icon handle that `byard build`
would guard is an error in a web build.

### 3. Time

`std::time::Instant` and `SystemTime` are replaced with `web_time::Instant` and
`web_time::SystemTime` in `byard-core` and `byard-compiler`. On native targets `web-time`
re-exports `std`, so native code compiles to what it is now. `chrono` gets its `wasmbind`
feature on `wasm32`, which makes `Local::now` read the browser's `Date`.

### 4. Fonts

`text::system_fonts` returns an empty database on `wasm32`; it does not scan. A web bundle
always carries at least one face:

- the fonts the theme declares (RFC-0034), as on the desktop;
- when the theme declares none, the default face, Manrope (165 KB, variable), which
  `byard build --web` adds to the bundle and registers as the sans-serif family.

The face is in the bundle, not in the `.wasm`, so an app with its own fonts does not download
Manrope. There is no fallback for scripts or emoji the declared faces do not cover; see §6.

### 5. GPU

`byard-web` asks wgpu for `BROWSER_WEBGPU | GL` and takes the first adapter that is compatible
with the canvas. `device_limits` is unchanged; it already reads the adapter's limits.

The surface format is the canvas's preferred `Unorm` format. Byard already draws into `Unorm`
targets and blends in sRGB (RFC-0060), so no shader changes.

On GL the shape-record pool of `canvas_shape.wgsl` is uploaded to an `Rgba32Float` texture,
five texels per `ShapeRecord`, and read with `textureLoad`. The WGSL is generated from one
source with the record access behind a function, so the two variants cannot drift. Every other
pipeline uses uniforms, vertex attributes and textures only, and runs on GL as written.

`TIMESTAMP_QUERY` is asked for where the adapter has it, as now; browsers rarely expose it, and
the GPU lanes in a trace read as unavailable.

### 6. The host, `byard-web`

A new crate, `wasm32` only, depending on `byard-core`, `byard-compiler`, `wasm-bindgen`,
`web-sys` and `wgpu`. It is to the web what `byard-platform` is to the desktop, and implements
`PlatformHost` the same way.

| Concern | Web |
|---|---|
| Size and scale | `ResizeObserver` on the canvas, `devicePixelRatio`, `matchMedia` for its changes |
| Pointer | Pointer Events, captured on press so a drag that leaves the canvas still ends |
| Wheel | `wheel`, with `deltaMode` converted to pixels |
| Keys | `keydown` and `keyup` on a hidden `<textarea>` that holds focus while the app does |
| IME and mobile keyboards | `compositionstart`, `compositionupdate`, `compositionend` and `beforeinput` on the same `<textarea>`, which is moved under the caret so candidate windows open in the right place (RFC-0040) |
| Clipboard | `navigator.clipboard`, asynchronous; a paste arrives on the next tick |
| Scheme | `prefers-color-scheme` |
| Visibility | `visibilitychange`, mapped to RFC-0072's hidden surface |
| Cursor | the canvas's CSS `cursor` (RFC-0073 §4) |
| Accessibility | a DOM mirror of the accessibility tree, see below |

**Accessibility.** A canvas is opaque to screen readers. When an assistive technology may be
listening, `byard-web` keeps a tree of positioned, transparent DOM elements with ARIA roles,
names and states, built from the `AccessTree` each frame carries (RFC-0042), and updated by the
same content hash the desktop uses to decide whether anything changed. Focus moves between
those elements and the app in both directions. Browsers do not say whether a screen reader is
running, so the mirror is always on; its cost is one diff of the tree per changed frame.

Not supported on the web, and reported by `byard build --web`:

- more than one surface, and panels (RFC-0068): only the main surface runs;
- dragging out to other apps and dropping files (RFC-0073 §2): dropping files works through
  the DOM `drop` event, dragging out does not;
- native views and foreign content (RFC-0039, RFC-0069);
- polyglot controllers (RFC-0015): a controller is Rust compiled into the module;
- the window and title-bar attributes, which have no meaning inside a page.

### 7. The web bundle

`app.byweb` is the ustar-and-gzip archive `byard-project::archive` already writes, with the
same determinism, holding:

```text
manifest.toml         name, entry, edition, theme, http, bundle id, Byard version
src/**/*.byd          the project's sources
packages/<name>/...   every resolved package's sources, pinned by the lockfile
fonts/...             the declared faces, or Manrope
assets/...            images the program names
vector_atlas.bin      the baked atlas and its table
```

In the page, an in-memory `PackageProvider` serves `packages/`, `resolve_program_in` runs as it
does in `byard check`, and the interpreter loads the result. The browser never fetches a
package; `byard-project`'s network code is not compiled for `wasm32`. A bundle built by one
Byard version is refused by another, with both versions named.

### 8. Size

`ci/budgets.toml` gains `[web] gzipped_bytes`, measured on the web build of `aura_weather`
after `wasm-opt -Oz`, in the same `budgets` job. The ceiling is set by the PR that adds the
job, from what it measures, plus 5%, as the native ceiling was.

### 9. CI

- `cargo check --target wasm32-unknown-unknown -p byard-core -p byard-compiler -p byard-web`
  on every pull request, so the portability seams cannot rot.
- A headless Chromium job draws `examples/` counter-style programs with `--use-angle=swiftshader`
  through the GL path and compares them with `byard shot` of the same program, within the
  tolerance the readback tests use.

## Cost

- Native builds: nothing at run time. `web-time` is a re-export of `std` there; the `Spawner`
  is one indirection on spawn, not per frame.
- Web: one thread does logic and drawing, so a heavy tick delays its own frame. The desktop
  hides that cost on a second core.
- The download: about 1.7 MB gzipped before `wasm-opt` for the engine and interpreter, plus the
  bundle.

## Drawbacks

- A third host to keep working, and a CI job that needs a browser.
- WebGPU is not yet available on Linux in Chrome or Firefox, or on many Android devices. Those
  readers get the GL path, which is slower for blur and backdrop effects.
- The accessibility mirror is a second rendering of the UI, in the DOM, that has to stay in
  step with the first.
- Without system fonts, text in a script the declared faces do not cover shows nothing. Apps
  that need that coverage have to declare a face for it.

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
Relay's `Arc<RenderFrame>` swap exists to avoid. (a) works on any host with a stable toolchain,
and the split between logic and drawing stays in the code as `step` and `render_latest`, so (b)
can be added later without touching the engine.

### Q2, a new crate or a winit backend

**Resolution: a new crate, `byard-web`.** See Rationale. The trait it implements,
`PlatformHost`, is the one RFC-0001 §6 made for exactly this.

### Q3, is WebGL2 supported

**Options.** (a) WebGPU only. (b) WebGPU, and WebGL2 where it is missing.

**Resolution: (b).** WebGPU is missing on Linux desktops and many Android phones, which is a
large share of the people a link reaches. Only one pipeline reads a storage buffer, and §5 gives
it a texture on GL. The cost is about 0.4 MB gzipped, measured.

### Q4, where the default face comes from

**Options.** (a) No default: a web app must declare a font. (b) A face in the `.wasm`. (c) A face
in the bundle, only when the theme declares none.

**Resolution: (c).** (a) would make every example and every playground snippet show no text.
(b) charges every app for a face many of them replace. Manrope is the body face of Byard's own
identity and is under the OFL, so it can ship in any bundle.

### Q5, how `Store` persists

**Options.** (a) `localStorage`. (b) IndexedDB. (c) The Origin Private File System.

**Resolution: (a).** RFC-0029 O5 chose one JSON document on purpose; `localStorage` holds one
string per key, under the bundle id, and is the same model. Its synchronous write is the size of
a settings file. (b) and (c) are asynchronous APIs for datasets, which `Store` is not; a
`storage-sqlite` style feature for the web would use one of them.

### Q6, which programs a web build refuses

**Resolution: none for using a desktop-only feature.** A program with panels, native views or
window attributes builds, with a warning for each, and runs its main surface. A program that a
web build cannot run correctly (a non-literal icon handle with no baked field, a polyglot
controller) is an error. A warning for what is absent and an error for what would be wrong is
the line `byard check` already draws between lints and errors.

### Q7, where a byld-only project's module comes from

**Options.** (a) Built on the developer's machine from crates.io. (b) Embedded in the `byard`
binary. (c) A release asset, fetched once per version.

**Resolution: (c).** (a) makes a Rust toolchain with the `wasm32` target a requirement for a
project with no Rust in it. (b) adds about 5 MB to every `byard` install, used by few of them.
The release workflow already publishes assets; it adds `byard-web-<version>.tar.gz` (module and
JS), the CLI records its SHA-256 when it is built, and `byard build --web` downloads it into
the same cache `byard get` uses and refuses a file whose hash differs. Offline, a cached copy
is used; with none, the error says which file is missing and where it comes from.

## Future possibilities

- A playground on the site: the editor, the resolver and the interpreter in the page, a view
  redrawn on every keystroke.
- `byard dev --web`: hot reload over a WebSocket, the same reload the desktop does from
  `notify`.
- Running the logic in a worker once cross-origin isolation is common on static hosts.
- Mobile browsers as a way to try an app before a native mobile host exists.
