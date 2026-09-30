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

## Asynchronous work

A widget that needs data it does not have (map tiles, images) asks for it
through its render context and draws a placeholder in the meantime; the frame
never waits. The repository's `sparkline_view` example shows a full widget
with hover, and a second one fed by a controller.
