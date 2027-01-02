# Native views

A chart, a map, a gauge: some widgets need their own drawing. A *native view* is a Rust
type that lays out, draws and handles events like an element of the language, and is used
from byld by name. It is compiled into your binary and reaches the GPU the way the
engine's own boxes do, so it costs what they cost.

The example to read is
[`examples/sparkline_view`](https://github.com/Briany4717/byard/tree/main/examples/sparkline_view).
Run it with `cargo run -p sparkline-view`. Aura Weather's map is another.

## The view

A native view is a struct. Mark it with `#[byard::native_view(name = "…")]`, and mark each
field that byld may set with `#[prop]`:

```rust,ignore,excerpt
#[byard::native_view(name = "Sparkline")]
#[derive(Default)]
struct Sparkline {
    /// The series, in whatever units the caller likes; the view scales to fit.
    #[prop]
    data: Vec<f32>,
    /// Bar colour.
    #[prop]
    bar: u32,
    /// Colour of the bar under the pointer.
    #[prop]
    highlight: u32,
    /// Gap between bars, in logical pixels. Marked `layout` because it is the
    /// one prop that could change how much room the widget wants.
    #[prop(layout)]
    gap: f32,
    /// Which bar the pointer is over, if any. Not a prop: it is the view's own
    /// state, which is exactly the kind of thing a native view exists to keep.
    hovered: Option<usize>,
    /// Whether the hover moved since the last frame, so `render` can ask for
    /// the frame that shows it.
    repaint: bool,
}
```

The name is how byld writes it, and it defaults to the struct's own name. A field without `#[prop]` is the view's own state, such as
`hovered` above, which is what a native view exists to keep. The struct must be `Default`,
because one is made for every element that uses it.

A prop's type is one a byld value can fill:

| Rust type | byld | Declared as |
|-----------|------|-------------|
| `i8`, `i16`, `i32`, `i64`, `isize`, `u8`, `u16`, `u64`, `usize` | a number | `int` |
| `f32`, `f64` | a number | `float` |
| `bool` | `true` or `false` | `bool` |
| `String` | text | `str` |
| `u32` (the one `u32` is a colour, not a number) | a colour | `color` |
| `(f32, f32)` | a pair | `vec2` |
| `Vec` of a number type, such as `Vec<f32>` | a list | `floats` |
| `Vec<String>` | a list of texts | `strs` |

`#[prop(layout)]` says that changing the prop can change the size the view wants, as
`gap` does. The engine uses it to decide whether a change needs a layout or only a redraw,
so leave it off for a prop that only changes pixels.

A field marked `#[event]` declares an event the view raises. `cx.raise("picked", value)`, in
`render` or in `on_event`, runs the element's `picked(v) => …` with `value` once the frame is
drawn, and what the handler writes is shown on the next one.

## Drawing it

The macro writes the glue. What the view *is*, you write, by implementing `NativeView`.
Only `render` is required:

```rust,ignore,excerpt
impl NativeView for Sparkline {
    /// Fills whatever the layout gives it, which is what a chart wants: the
    /// card decides how much room the data gets, not the data.
    fn measure(&self, known: Measure) -> Measure {
        known.keep()
    }

    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        if std::mem::take(&mut self.repaint) {
            cx.request_repaint();
        }
        if self.data.is_empty() {
            return;
        }
        let peak = self.peak();
        let pipeline = cx.pipeline::<byard::render::SolidBoxPipeline>();
        // One batch for the whole series. A hundred bars is a hundred
        // instances and one draw, not a hundred elements.
        let bars: Vec<byard::render::BoxInstance> = (0..self.data.len())
            .map(|i| byard::render::BoxInstance {
                rect: self.bar_rect(layout, i, peak),
                color: byard::render::rgba(if self.hovered == Some(i) {
                    self.highlight
                } else {
                    self.bar
                }),
                radii: [2.0; 4],
                transform: byard::render::Transform::IDENTITY,
                smooth: 0.0,
```

- **`measure`** gives the view's size, given what layout has decided. The default fills what
  it is offered, which suits a chart: the card decides how much room the data gets.
- **`render`** draws, from the box layout resolved for the view. It does not draw pixels
  itself. It asks the context for a pipeline and emits instances into it. Here one batch holds
  every bar, so a hundred bars are a hundred instances and one draw, not a hundred elements.
- **`on_event`** handles a routed input event, in the view's own coordinates, and says
  whether it took it. Declining passes the event on to whatever is behind. Calling
  `cx.set_cursor(icon)` sets the pointer cursor while the pointer is over the view. `render`
  has the same call, for a cursor that changes while the pointer is still.
  `cx.capture_pointer()` on a `PointerDown` keeps that pointer for the view until it is let
  go, so a drag goes on over another element or out of the window. Without it, moves go to
  whatever is under the pointer, and the view it leaves gets a `PointerExit`. A press that no
  view took is of the element it was made on, and no view hears of it until it ends.
  Keys come while the view has the focus, which a `#[prop] focusable: bool` lets it take. A
  `#[prop] loose_keys: bool` gives it the keys that no element has the focus for.
- **`on_mount`** and **`on_unmount`** mark the element appearing and going.
- **`attach`** runs once after mount on the logic thread and hands over an `AttachCtx` with
  a [`Wake`](https://docs.rs/byard/latest/byard/struct.Wake.html) handle.
- **`on_memory_pressure`** runs after the engine trim, `.byd` handlers, and
  `App::on_memory_pressure` so the view can drop its own off-screen or expendable caches.
- **`on_result`** receives the answer to a controller call the view made.

The context hands out no device, no queue and no texture to keep. A view that needs a frame
because something changed inside it, such as a hover that byld cannot see, calls
`cx.request_repaint()`. It asks for one more frame after the one being drawn, so a view that
moves by itself calls it in each `render` while it moves, and not in the one where it stops.

`cx.text([x, y], "12 ms", TextStyle { size: 13.0, color, ..TextStyle::default() })` writes a
line of text, from its top left corner and in the same space as `Layout`. It is shaped and
drawn as a `Text` is, in the same pass, so a line that did not change costs no shaping, and
it is cut at the view's box. Text lies over everything else the view draws.
`cx.measure_text` gives the size the line will have, `cx.scale()` how many pixels a logical one
takes, for a picture made as large as it is shown, and `byard::render::monospace_family()`
the family the system writes code in.

A view that needs pixels no engine pipeline draws describes a shader of its own: the
instance record, its fields and the WGSL, registered with `App::shader`. The engine builds
the pipeline. The `Glow` view in the example does this. The shader's `fs_main` returns a
linear colour with straight alpha, as the engine's own do; the engine encodes it to sRGB on
the way out, so it blends like everything else. An error in the WGSL names `fs_main` and the
line you wrote.

## Focus, keys and the input method

A native view that shows something interactive can take keyboard focus. Say so with a
`focusable` bool prop, or by overriding `focusable` in your `impl NativeProps`:

```rust,ignore
#[byard::native_view(name = "Terminal")]
#[derive(Default)]
struct Terminal {
    /// Whether the view can take focus. Declared in `byard.toml` as a bool.
    #[prop]
    focusable: bool,
    // ...
}
```

A focusable view joins the Tab order and takes focus on a click, like a button. One with the
prop also takes `focused: at`, a `var` that says whether it has the keyboard and gives it. While
focused it receives `KeyDown`, `KeyUp`, `TextInput` and the input method's `Composition`,
`CompositionCommit` and `CompositionEnd` events in `on_event`, beside the pointer events
every view gets.

`Event` carries the whole gesture: `modifiers`, `button`, `pointer`, `clicks`, `phase` and
`precise` for a wheel, and `physical` and `repeat` for a key. Each is a small `Copy` value,
so the added fields allocate nothing per event.

In `render`, `cx.focused()` says whether the keyboard is the view's, for a caret or a ring.
For keys of its own to copy and paste with, a view takes the clipboard in `attach`, with
`cx.clipboard()`.

While focused, a view places the input method's candidate window with
`cx.set_ime_area([x, y, width, height])` in `render`, in its own coordinates, the same
space as `Event::local`. The engine adds the view's origin and hands the result to the
window. A view that does not call it leaves the IME where it was.

## What a screen reader reads

A native view is in the accessibility tree like any element: `a11y_label` names it and
`a11y_role` says what it is. A view that has more to say describes itself with
`accessibility`, and hears what a reader asks of it with `on_access_action`:

```rust,ignore,excerpt
fn accessibility(&self, layout: Layout) -> Option<byard::access::NativeAccessible> {
    use byard::access::{AccessRole, NativeAccessible};
    let mut chart = NativeAccessible::new(AccessRole::Image)
        .with_label(format!("Sparkline of {} bars", self.data.len()));
    if self.data.is_empty() {
        return Some(chart.with_description("no data"));
    }
    let peak = self.peak();
    for (i, value) in self.data.iter().enumerate() {
        let [x, y, w, h] = self.bar_rect(layout, i, peak);
        chart = chart.with_child(
            byard::access::Rect::new(x, y, w, h),
            NativeAccessible::new(AccessRole::Image)
                .with_label(format!("bar {}: {value}", i + 1)),
        );
    }
    Some(chart)
}
```

`NativeAccessible` is a small builder: a role, a label, a description, a value (a text, a
number with its range, a toggle, a scroll position), state flags, the actions a reader may
take, and children, each with the rectangle it is drawn at. `Layout` is the box the view was
laid out in, so a child's rectangle is the one the view computes for what it draws, in the
same logical pixels.

`a11y_label` on the element still wins over the view's own label: it is the author's name
for this use, where the view's is its default. The engine merges what the view returns with
what the element declared, and `a11y_role`, `a11y_value` and the rest of the `a11y_`
attributes apply on top.

`on_access_action` receives the reader's whole request for a node the view described:
`Press`, `Focus`, `SetText`, `SetNumber`, `Increment`, `Decrement`, `ScrollIntoView` or
`SetSelection`. It runs on the logic thread, in the same tick order as a tap.

The tree is only built while an assistive technology is connected, so a program with no
screen reader never calls either method: the cost is one flag per frame.

## Keeping a texture across frames

`cx.upload_texture` is for a picture shown once: it is uploaded again every frame it is
asked for, and the handle cannot outlive the frame. A favicon, a tab thumbnail, a decoded
frame or a map tile is shown for many frames, so it is a *persistent* texture instead.

```rust,ignore
// A sketch: `Thumbnail` is a native view holding one texture between frames.
struct Thumbnail {
    key: TextureKey,
    size: (u32, u32),
    pixels_to_write: Option<Vec<u8>>,
    kept: Option<PersistentTexture>,
}

impl NativeView for Thumbnail {
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let desc = TextureDesc::new(self.size, TextureFormat::Rgba8Srgb);
        let texture = cx.texture(self.key, desc);
        if let Some(pixels) = self.pixels_to_write.take() {
            // Only this rectangle is uploaded, not the whole texture.
            cx.write_texture(self.key, (0, 0, self.size.0, self.size.1), pixels);
        }
        cx.draw_texture(texture, layout, ImageFit::Contain);
        self.kept = Some(texture);
    }
}
```

- `cx.texture(key, desc)` makes the texture the first time and keeps it after that. Asking
  again with the same key and description is free. The key is yours, so use a different one
  for each picture; two views may use the same number, they are separate textures.
- `cx.write_texture(key, rect, pixels)` uploads only `rect`, so a blinking cursor or one
  changed tile costs a fraction of a full upload. `pixels` is tightly packed RGBA.
- `cx.draw_texture(texture, rect, fit)` draws it. `fit` is `Fill`, `Contain`, `Cover` or
  `None`.
- `cx.drop_texture(key)` frees it while the view stays mounted. Unmounting the view frees
  everything it kept, so there is nothing to remember at the end.
- When the engine is short of memory it may evict a texture of a view that is not on screen.
  `NativeView::on_texture_lost` is told which key went, and the view uploads it again the
  next time it has the pixels. The engine budgets them per view, so one view with many
  pictures does not spend every other view's share.

A view can also show another Byard frame, such as a preview of a view rendered on a thread
of the app's own: `cx.draw_frame(key, Some(&frame), FrameSize::new((w, h), scale), rect)`
hands an `Arc<RenderFrame>` to the engine, which draws it into the texture with the same
encoder a window uses, before the window's frame, and shows it in `rect`. `zoom` is how
many of the window's logical pixels one of the frame's takes; the engine multiplies it by the
window's own scale, so text stays sharp at any zoom. Pass `None` for the frame on the frames after, and the texture is
drawn as it was left.

`cx.capture(CaptureWhen::Now, |captured| ..)` gives a copy in memory of what the window shows,
once the GPU has drawn that frame, to save a picture of it or send it somewhere. With
`CaptureWhen::Changed` it waits for the next frame that draws something, so a recording of a
still window costs nothing. It is called on another thread, and `captured.pixels` lives only
for the call.

A view is made from `Default`, so what it needs from the rest of the app (the thread that
renders those frames) is shared with `App::share(Arc::new(thing))` and taken in `attach`
with `cx.shared::<Thing>()`. Each app has its own set; a view of an app that shared
nothing gets `None`.

## Sharing GPU memory without a copy (`external-textures`)

When another renderer (a web engine, a video decoder, a camera, or a separate GPU
device) already produces frames on the GPU, copying pixels through the CPU wastes
memory and bandwidth. Enable the opt-in `external-textures` feature on `byard` (apps that
do not enable it compile none of this code) and hand the shared GPU handle to
`RenderCtx::import_texture`, `RenderCtx::import`, or a double/triple-buffered
`ExternalChain`:

```rust,ignore
use byard::render::{ExternalChain, ImageFit, Layout, NativeView, RenderCtx};

struct SharedVideo {
    chain: ExternalChain,
}

impl NativeView for SharedVideo {
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        if let Some(frame) = cx.external(&self.chain) {
            cx.draw_texture(frame, layout, ImageFit::Fill);
        }
    }
}
```

- **Backends.** macOS imports `IOSurface` with `MTLSharedEvent` fences; Linux imports
  `dmabuf` with DRM format modifiers via `VK_EXT_external_memory_dma_buf` and `sync_file`
  or timeline semaphore fences; Windows imports DXGI shared NT handles with
  `ID3D12Fence`.
- **No blocking.** On the render thread, Byard checks the producer's fence without
  waiting and draws the newest completed buffer in the chain (or the previous complete
  frame if the producer stalls). When Byard's GPU work finishes reading a buffer
  (`Queue::on_submitted_work_done`), the chain notifies the producer's release callback so
  the slot can be reused safely.
- **Device loss and fallback.** If either side loses its GPU device, the view receives
  `NativeView::on_texture_lost`, draws a placeholder, and re-imports when the producer
  re-shares. When external import is unavailable (wrong backend, missing Vulkan
  extension, or a software adapter), `import_texture` and `import` return `ImportError`
  naming why; fall back to `RenderCtx::texture` and `write_texture`.

## Asking for data

A native view never waits or touches a thread. When it needs something, it calls a
[controller](rust-controllers.md) with `cx.call`, keyed by whatever it likes, and is
answered in `on_result` on the logic thread. The dashed mean line in the example does
exactly this: it notices its data changed, asks the `Stats` controller for the mean, and
draws the last answer it was given until a better one arrives. Nothing blocks the frame.

A controller hands a view a picture as `HostValue::Bytes`. The bytes are shared, not copied:
`Bytes::from(vec)` takes the decoded `Vec<u8>` over, and the same allocation goes from the
reply to `on_result` to `cx.write_layer` to the GPU. Keep the `Bytes` a view is given rather
than turning it back into a `Vec`.

## Decoding images

A controller that fetches a picture decodes it with `byard::image::decode`, not with the
`image` crate inside its async method:

```rust
#[byard::byard_controller]
impl Tiles {
    async fn tile(&self, z: i64, x: i64, y: i64) -> Result<HostValue, HostValue> {
        let body = self.client.get(url(z, x, y)).send().await?.bytes().await?;
        let image = byard::image::decode(body).await.map_err(failed)?;
        Ok(HostValue::Bytes(image.pixels))
    }
}
```

The fetch stays on the IO pool; the decode runs on Byard's own decode threads, so a page of
thumbnails never holds every IO worker. `image.pixels` is 8-bit sRGB RGBA, rows tightly
packed, in a buffer Byard keeps for the next image of that size: it goes back when the last
copy is dropped, after `write_layer` has put it on the GPU. `byard::image::decode_file`
does the same for a file. PNG and JPEG are decoded; an image past 16384 pixels a side or
256 MiB decoded is refused from its header, before anything is allocated. `Image`
elements decode through the same threads.

## Waking from another thread

`cx.request_repaint()` only exists inside `render`, on the logic thread. When another thread
produces values of its own, such as a decoder, a sensor or a stream of frames, ask for a
`Wake` in `attach`:

```rust,ignore,excerpt
#[byard::native_view(name = "LiveMeter")]
#[derive(Default)]
struct LiveMeter {
    #[prop]
    color: u32,
    latest: Arc<AtomicU64>,
    running: Arc<AtomicBool>,
}

impl NativeView for LiveMeter {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        let wake = cx.wake();
        let latest = Arc::clone(&self.latest);
        let running = Arc::clone(&self.running);
        running.store(true, Ordering::Release);
        std::thread::spawn(move || {
            let mut n = 1_u64;
            while running.load(Ordering::Acquire) {
                latest.store(n, Ordering::Release);
                wake.view();
                n += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
        });
    }

    fn on_unmount(&mut self) {
        self.running.store(false, Ordering::Release);
    }

    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let value = self.latest.load(Ordering::Acquire);
        // …
    }
}
```

A view that waits for a descriptor or a socket needs no thread: `cx.pool()` in `attach` is
the pool controllers run on, where a task waits for it and calls `wake.view()`. It is `None`
where nothing runs, as in `byard check`.

`Wake` is `Send + Sync + Clone`. Calling `wake.view()` asks for this view to be rendered
again in the next frame; `wake.frame()` asks for a frame across the whole program. Calls
between two frames are coalesced into one frame, and a wake after the view unmounts or
after the app exits is a no-op with no panic and no leak. An app that never wakes keeps
zero idle work.

## Commands

A prop is state pushed into the view and an event is state reported out. Some things are neither: go back, reload, find this text, seek to 1:20. Those are methods on the view, and a *command* is how byld calls one by name.

Declare the commands on the view's `impl NativeView` block, with `#[byard::commands]` around it and `#[command]` on each method:

```rust,ignore,excerpt
#[byard::commands]
impl NativeView for Sparkline {
    #[command]
    fn peak_value(&mut self) -> f32 {
        self.peak()
    }
}
```

A command takes `&mut self` and runs on the logic thread between frames, never inside `render`, so it may change the view and read its state without a lock. It may return a value byld can read, `()` or a `Result`: an `Ok` reaches the `ok` arm and an `Err` the `err` arm. A `String` error arrives as a record with `kind` and `message`, and so do the engine's own errors: a command on an element that is not mounted answers `kind: "not_mounted"` rather than failing, and one given a number its parameter cannot hold (300 for a `u8`) answers `kind: "bad_argument"` and does not run. A command that has to wait does it through the view's own async path, a controller call or a thread that wakes the view, and returns.

The Rust name is camelCase in byld, as a controller method is (`peak_value` is `peakValue`); `#[byard(rename = "…")]` overrides it.

Tell the tools as well, beside the props:

```toml,native_views
[native_views.PdfView]
path = "str"

[native_views.PdfView.commands]
goBack = { returns = "bool" }
find = { args = ["str"], returns = "int" }
```

The argument and return types are the prop types above, plus `unit` for a command that returns nothing.

Then it is called through the element's `as` name, the same tag `anchor_to` uses. The call is an ordinary action with `ok` and `err` arms, like a controller call; a command whose answer nobody reads is called without them:

```byld
View Main() {
    var matches = 0
    PdfView #[path: "manual.pdf"] as reader
    Button("Back") => reader.goBack()
    Button("Find") => reader.find("rust") ok n => { matches = n } err e => { matches = 0 }
    Text("matches: {matches}")
}
```

`byard check` checks a command's name, how many arguments it is given and their types, suggests the nearest name when one is misspelt, and says when an `as` name belongs to something that is not a native view:

```byld,fails
View Main() {
    PdfView as reader
    Button("Find") => reader.fnd("rust")
}
```

```diagnostic
error[UnknownCommand]: `PdfView` has no command `fnd`
```

The app refuses to start when a declaration stops matching the Rust view, as it does for props.

## Registering it

```rust,ignore,excerpt
fn app() -> byard::App {
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Sparkline, a native view")
        .shader::<GlowShader>()
        .native_view::<Glow>()
        .native_view::<Sparkline>()
        .native_view::<MeanLine>()
        .provide(Stats)
}
```

Registering two views under one name is an error, and `run` says so. Which widget appears
must not depend on the order two calls happened in.

## Telling the tools about it

`byard check`, `byard dev` and the editor are programs that never link your Rust. To them,
`Sparkline` would be an unknown element. So declare it in `byard.toml`, with the properties
it takes:

```toml
[native_views.Sparkline]
data = "floats"
bar = "color"
highlight = "color"
gap = { type = "float", layout = true }

[native_views.MeanLine]
of = "floats"
stroke = "color"
```

A prop keeps its field's name, as every attribute does (`row_height`, `border_width`), and
an `#[event]` its own (`key_down`, `route_change`): attributes and events are `snake_case` in
byld, and the manifest writes the same name.

The types are `int`, `float`, `bool`, `str`, `color`, `vec2`, `floats` and `strs`, and `layout =
true` is the manifest's way to say `#[prop(layout)]`. An element's name starts with a capital
letter.

With that, the tools check every use of the element, its properties included, and draw a
faint panel in its place. The app itself refuses to start if a declaration stops matching the
view registered under that name, so the two cannot drift apart.

## Using it

It reads like any element, and a mistake in it is an ordinary error with a span:

```byld,ignore
// Sparkline is declared in byard.toml and written in Rust, so this file needs both.
View Main() {
    var series = [12.0, 30.0, 18.0, 44.0, 26.0, 51.0, 33.0]

    Column #[bg: 0x14141C, p: 32, gap: 24] {
        Box #[bg: 0x1C1C26, radius: 16, p: 20] {
            Sparkline #[data: series, bar: 0x5B8DEF, highlight: 0xF9A8A8, gap: 6.0,
                        width: 680, height: 220]
        }
        Button("add") => series = series + [series.max() * 1.2]
    }
}
```

It takes `width`, `height`, `bg`, `opacity` and the rest of the layout and decoration
attributes, plus its own. `data: series` is re-evaluated every tick, so pressing the button
redraws the chart with no wiring: the view owns no signal.

A typo in a property is an error, and so is text given to a number property, for a native
view as for any element.

## A package can ship one

A native view in a package is how a design system or a library ships a widget. It is the same
Rust type, registered by the app that uses the package, and declared in that app's manifest.
