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

`#[prop(layout)]` says that changing the prop can change the size the view wants, as
`gap` does. The engine uses it to decide whether a change needs a layout or only a redraw,
so leave it off for a prop that only changes pixels. A field marked `#[event]` instead
declares an event name the view raises.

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
  `cx.set_cursor(icon)` sets the pointer cursor while the pointer is over the view.
- **`on_mount`** and **`on_unmount`** mark the element appearing and going.
- **`attach`** runs once after mount on the logic thread and hands over an `AttachCtx` with
  a [`Wake`](https://docs.rs/byard/latest/byard/struct.Wake.html) handle.
- **`on_result`** receives the answer to a controller call the view made.

The context hands out no device, no queue and no texture to keep. A view that needs a frame
because something changed inside it, such as a hover that byld cannot see, calls
`cx.request_repaint()`.

A view that needs pixels no engine pipeline draws describes a shader of its own: the
instance record, its fields and the WGSL, registered with `App::shader`. The engine builds
the pipeline. The `Glow` view in the example does this. The shader's `fs_main` returns a
linear colour with straight alpha, as the engine's own do; the engine encodes it to sRGB on
the way out, so it blends like everything else. An error in the WGSL names `fs_main` and the
line you wrote.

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

`Wake` is `Send + Sync + Clone`. Calling `wake.view()` asks for this view to be rendered
again in the next frame; `wake.frame()` asks for a frame across the whole program. Calls
between two frames are coalesced into one frame, and a wake after the view unmounts or
after the app exits is a no-op with no panic and no leak. An app that never wakes keeps
zero idle work.

## Registering it

```rust,ignore,excerpt
fn app() -> byard::App {
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Sparkline, a native view")
        .size(760, 560)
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

The types are `int`, `float`, `bool`, `str`, `color`, `vec2` and `floats`, and `layout =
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
