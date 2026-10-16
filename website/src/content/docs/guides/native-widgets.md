---
title: Native widgets
description: Write an element in Rust that draws with the GPU directly, handles its own input and is used from byld like any built-in element.
---

Most interfaces are compositions of built-in elements. Some things are not:
a chart with thousands of points, a map, a custom editor. A native widget is
an element written in Rust that draws through the same GPU pipelines the
engine uses, and is used from byld like `Text` or `Box`.

## A widget

```rust
use byard::render::{Handled, Layout, Measure, NativeView, RenderCtx};

/// Bars drawn from a series of numbers.
#[byard::native_view(name = "Sparkline")]
#[derive(Default)]
struct Sparkline {
    #[prop]
    data: Vec<f32>,
    #[prop]
    bar: u32,
    #[prop(layout)]
    gap: f32,
}

impl NativeView for Sparkline {
    /// Fill whatever room the layout gives it.
    fn measure(&self, known: Measure) -> Measure {
        known.keep()
    }

    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let peak = self.data.iter().copied().fold(1.0_f32, f32::max);
        let slot = layout.width() / self.data.len().max(1) as f32;
        let bars: Vec<byard::render::BoxInstance> = self
            .data
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let h = v / peak * layout.height();
                byard::render::BoxInstance {
                    rect: [
                        layout.rect[0] + slot * i as f32 + self.gap * 0.5,
                        layout.rect[1] + layout.height() - h,
                        (slot - self.gap).max(1.0),
                        h,
                    ],
                    color: byard::render::rgba(self.bar),
                    radii: [2.0; 4],
                    transform: byard::render::Transform::IDENTITY,
                    smooth: 0.0,
                }
            })
            .collect();
        // One batch, one draw call, however many bars.
        let pipeline = cx.pipeline::<byard::render::SolidBoxPipeline>();
        cx.emit(pipeline, &bars);
    }

    fn on_event(&mut self, _event: &byard::render::Event, _layout: Layout) -> Handled {
        Handled::No
    }
}
```

Register it on the app:

```rust
byard::App::new(env!("CARGO_MANIFEST_DIR"))
    .native_view::<Sparkline>()
    .run()
```

And use it:

```byld nocheck
View Main() {
    Sparkline #[data: [3.0, 7.0, 4.0, 9.0], bar: 0x3B82F6, gap: 4,
                width: 240, height: 80]
}
```

## Props

Fields marked `#[prop]` are attributes in byld, type-checked like any other.
`#[prop(layout)]` marks one that can change the widget's size, so changing it
relays out; every other prop only repaints.

## Input

`on_event` receives pointer events in the widget's own coordinates. Return
`Handled::Yes` to consume one (it stops there), `Handled::No` to let it
continue to what is behind. A widget receives pointer events by position,
and never keyboard or text input: those go to the focused element.

## Input, and what is drawn over it

What is on top gets the press: an element drawn over a widget that takes
presses there (a button over a map) gets the event first, and the widget is
offered it only where nothing over it does.

## A shader of your own

A widget can draw through a pipeline the app describes: an instance record,
its fields, and the WGSL that draws a quad per instance. The engine builds the
pipeline; the app never holds a GPU object.

```rust
use byard::render::{Lane, Shader};

#[repr(C)]
#[derive(Clone, Copy, byard::render::bytemuck::Pod, byard::render::bytemuck::Zeroable)]
#[bytemuck(crate = "byard::render::bytemuck")]
struct GlowInstance {
    rect: [f32; 4],
    tint: [f32; 4],
}

struct GlowShader;

impl Shader for GlowShader {
    const NAME: &'static str = "glow";
    type Instance = GlowInstance;

    fn lanes() -> &'static [Lane] {
        &[Lane::Vec4, Lane::Vec4]
    }

    fn wgsl() -> &'static str {
        "
struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) tint: vec4<f32>,
};

@vertex
fn vs_main(
    @location(0) quad: vec2<f32>,
    @location(1) rect: vec4<f32>,
    @location(2) tint: vec4<f32>,
    @location(15) depth: f32,
) -> Out {
    var out: Out;
    out.position = to_clip(rect.xy + quad * rect.zw, depth);
    out.uv = quad;
    out.tint = tint;
    return out;
}

@fragment
fn fs_main(in: Out) -> @location(0) vec4<f32> {
    let d = distance(in.uv, vec2<f32>(0.5));
    return vec4<f32>(in.tint.rgb, in.tint.a * (1.0 - smoothstep(0.0, 0.5, d)));
}
"
    }
}
```

The shader receives the unit quad at location 0, the record's fields at
locations 1 and up in the order `lanes` lists them, and the draw-order depth
at location 15, to pass to `to_clip` unchanged. Register it, then draw through
it from a widget:

```rust
byard::App::new(env!("CARGO_MANIFEST_DIR"))
    .shader::<GlowShader>()
    .native_view::<Glow>()
    .run()
```

```rust
let shader = cx.shader::<GlowShader>();
cx.emit(shader, &[GlowInstance { rect: layout.rect, tint: [0.2, 0.5, 1.0, 1.0] }]);
```

A record whose fields do not add up to its lanes is refused by name when the
window opens.

### Images: layers

A shader that samples images declares **layers**: one array texture of
equal-sized layers, sampled as `layers` with `layer_sampler`.

```rust
const LAYERS: Option<Layers> = Some(Layers { width: 256, height: 256, count: 48 });
```

The widget writes an image into a layer once, when it has the pixels, and
names the layer in its instances; any number of images then draw in one
batch:

```rust
cx.write_layer::<MapTiles>(layer, &rgba_pixels);
```

Which image is in which layer is the widget's own bookkeeping; the engine
keeps the pixels until the layer is written again.

## Asynchronous work

A widget does no I/O itself. It asks a controller through its render context
and draws what it has in the meantime; the frame never waits. The answer
arrives in `on_result`, keyed by the request. A controller hands back pixels
as `HostValue::Bytes`:

```rust
// In render: ask once for what is missing.
cx.call(RequestKey(id), "Tiles", "tile", vec![HostValue::Int(z), HostValue::Int(x), HostValue::Int(y)]);

// Later, on the logic thread:
fn on_result(&mut self, key: RequestKey, value: &HostValue) {
    if let HostValue::Bytes(pixels) = value {
        self.arrived.push((key, pixels.clone()));
    }
}
```

## Declaring it for the tools

`byard check`, `byard dev` and the editor read the project, not the app's
binary, so they do not know an element written in Rust. Declare it in
`byard.toml` under [`[native_views]`](/reference/manifest/#native_views) and
they check its properties and draw a panel in its place.

## Developing it live

`byard dev` cannot link the app's Rust, so it draws a panel where the widget
is. The app itself can follow its project instead, with its Rust linked in:

```rust
let dev = std::env::args().any(|a| a == "--dev");
byard::App::new(env!("CARGO_MANIFEST_DIR"))
    .native_view::<Map>()
    .hot_reload(dev)
    .run()
```

With `--dev`, an edit to a `.byd`, the manifest or the theme applies to the
open window, and state survives an edit that only changes how it is shown.
An edit to the Rust still needs a rebuild.

## Seeing it without a window

`App::shot` draws the whole app, Rust half included, to a PNG: its
controllers really run and their answers are applied.

```rust
app.shot("map.png", &byard::Shot::after(2000).tap(296.0, 850.0))?;
```

The repository's `sparkline_view` example has a widget drawing boxes, one fed
by a controller, and one with its own shader; Aura Weather's map draws
OpenStreetMap tiles through layers.
