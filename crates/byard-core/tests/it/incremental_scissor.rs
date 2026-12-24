//! Incremental render correctness on a real GPU (RFC-0001 §3.3).
//!
//! These mirror `decorated_texture_pipelines.rs`'s GPU-dependent style: they request a real
//! adapter and **skip gracefully** when none is available (headless CI). They
//! exercise the actual `persistent_color` retain-across-frames behaviour that
//! the pure `compute_scissor` unit tests in `encoder` can only model.
#![allow(clippy::cast_precision_loss)]

use byard_core::encoder::EncoderSubsystem;
use byard_core::encoder::canvas_fill::FillVertex;
use byard_core::frame::{
    AtlasUpload, BoxInstance, CanvasFill, CanvasShape, DecoratedBox, FillMesh, PaintDigest, Rect,
    RenderFrame, RippleInstance, TextAlign, TextLine, Transform, VectorInstance, Viewport,
};
use std::sync::Arc;

/// Returns the shared `(device, queue)` and the turn to use them, for a real adapter, or `None` if no GPU is present.
fn try_device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>, byard_test_gpu::Turn)> {
    byard_test_gpu::device(byard_core::engine::device_limits)
}

/// The RGBA8 pixel at `(px, py)` of the picture [`render`] gives.
fn render_and_read(
    enc: &mut EncoderSubsystem,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    frame: &RenderFrame,
    size: u32,
    px: u32,
    py: u32,
) -> [u8; 4] {
    render(enc, device, queue, frame, size)[(py * size + px) as usize]
}

/// Encodes `frame` onto a fresh `size×size` target via the encoder (whose
/// internal `persistent_color` carries state across calls), then reads back its
/// RGBA8 pixels, row by row.
fn render(
    enc: &mut EncoderSubsystem,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    frame: &RenderFrame,
    size: u32,
) -> Vec<[u8; 4]> {
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("readback target"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let cmd = enc.encode_frame_from_relay(&target, frame).unwrap();
    queue.submit(std::iter::once(cmd));

    let bpr = 256u32 * size.div_ceil(64); // round 4*size up to 256.
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback buffer"),
        size: u64::from(bpr) * u64::from(size),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut ce = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    ce.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bpr),
                rows_per_image: Some(size),
            },
        },
        wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(std::iter::once(ce.finish()));

    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let data = slice.get_mapped_range();
    data.chunks_exact(bpr as usize)
        .flat_map(|row| row[..(size * 4) as usize].chunks_exact(4))
        .map(|p| [p[0], p[1], p[2], p[3]])
        .collect()
}

fn solid_box(rect: [f32; 4], color: [f32; 4]) -> BoxInstance {
    BoxInstance {
        rect,
        color,
        radii: [0.0; 4],
        transform: Transform::IDENTITY,
        smooth: 0.0,
    }
}

fn init_encoder(device: Arc<wgpu::Device>, queue: Arc<wgpu::Queue>, size: u32) -> EncoderSubsystem {
    let mut enc = pollster::block_on(EncoderSubsystem::init(
        device,
        queue,
        wgpu::TextureFormat::Rgba8Unorm,
        1.0,
        size,
        size,
    ))
    .expect("encoder init");
    enc.update_viewport(Viewport::new(size as f32, size as f32), size, size, 1.0);
    enc
}

/// Textless-scene regression at the pixel level: a **textless** scene whose only change
/// between two frames is a `BoxInstance`'s colour must show the new colour.
///
/// Before the fix, the second (incremental) frame produced `scissor == None`
/// (no dirty text) so `should_draw == false`, and the swapchain composite
/// blitted the *stale* `persistent_color`, the new colour never appeared.
#[test]
fn textless_box_colour_mutation_reaches_the_screen_on_an_incremental_frame() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping textless box mutation test");
        return;
    };
    let size = 64;
    let mut enc = init_encoder(Arc::clone(&device), Arc::clone(&queue), size);

    // Frame 1: a red box, no text. (First call is always a full redraw.)
    let mut f1 = RenderFrame::new();
    f1.push_instance(solid_box([0.0, 0.0, 64.0, 64.0], [1.0, 0.0, 0.0, 1.0]));
    let c1 = render_and_read(&mut enc, &device, &queue, &f1, size, 32, 32);
    assert!(
        c1[0] > 200 && c1[1] < 60,
        "frame 1 should be red, got {c1:?}"
    );

    // Frame 2: same box rect, now green. Same version, same primitive counts,
    // still no text → this is the exact case the bug silently dropped.
    let mut f2 = RenderFrame::new();
    f2.push_instance(solid_box([0.0, 0.0, 64.0, 64.0], [0.0, 1.0, 0.0, 1.0]));
    let c2 = render_and_read(&mut enc, &device, &queue, &f2, size, 32, 32);
    assert!(
        c2[1] > 200 && c2[0] < 60,
        "frame 2's green box must reach the screen, got {c2:?}"
    );
}

/// A static (clean) `DecoratedBox` plus a mutating `TextLine` must keep
/// the decoration on screen across incremental frames, the clear-quad +
/// scissor union, now driven by the text alone, must never wipe the
/// decoration's retained pixels in `persistent_color`.
#[test]
fn static_decorated_box_survives_unrelated_incremental_text_frames() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping decorated-box persistence test");
        return;
    };
    let size = 64;
    let mut enc = init_encoder(Arc::clone(&device), Arc::clone(&queue), size);

    // A decorated box (opaque blue fill) parked in the top-left corner, far
    // from where the text will live. It is dirty only on frame 1.
    let decorated_color = [0.0, 0.0, 1.0, 1.0];
    let make_frame = |text: &str, decorated_dirty: bool| {
        let mut f = RenderFrame::new();
        f.push_decorated(DecoratedBox {
            base: solid_box([0.0, 0.0, 16.0, 16.0], decorated_color),
            dirty: decorated_dirty,
            ..Default::default()
        });
        f.push_text(TextLine {
            align: byard_core::frame::TextAlign::Start,
            max_lines: 0,
            ellipsis: false,
            x: 40.0,
            y: 40.0,
            text: text.to_string(),
            font_size: 12.0,
            weight: 400,
            family: None,
            variations: None,
            spacing: byard_core::text::TypeSpacing::default(),
            color: [1.0, 1.0, 1.0, 1.0],
            dirty: true,
        });
        f
    };

    // Frame 1 (full redraw): decoration is painted.
    let f1 = make_frame("a", true);
    let d1 = render_and_read(&mut enc, &device, &queue, &f1, size, 4, 4);
    assert!(
        d1[2] > 200 && d1[0] < 60,
        "decoration must paint on frame 1, got {d1:?}"
    );

    // Frames 2 & 3 (incremental): only the text changes; the decoration is
    // clean. Its corner pixel must still read blue every frame.
    for text in ["b", "c"] {
        let f = make_frame(text, false);
        let d = render_and_read(&mut enc, &device, &queue, &f, size, 4, 4);
        assert!(
            d[2] > 200 && d[0] < 60,
            "clean decoration must persist on incremental frame (text={text:?}), got {d:?}"
        );
    }
}

/// Something that is drawn one way in a frame and another way in the next.
type Scene = (&'static str, fn(&mut RenderFrame, bool));

fn turned(rotate: f32) -> Transform {
    Transform {
        rotate,
        origin: [32.0, 32.0],
        ..Transform::IDENTITY
    }
}

fn line(text: &str) -> TextLine {
    TextLine {
        align: TextAlign::Start,
        max_lines: 0,
        ellipsis: false,
        x: 4.0,
        y: 4.0,
        text: text.to_string(),
        font_size: 10.0,
        weight: 400,
        family: None,
        variations: None,
        spacing: byard_core::text::TypeSpacing::default(),
        color: [1.0; 4],
        dirty: true,
    }
}

const WHITE: [f32; 4] = [1.0; 4];
const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

/// Each pair of frames has the same number of boxes and of lines, which is all
/// that would make the second be drawn whole.
const SCENES: [Scene; 11] = [
    ("a box turned past its corners", |f, after| {
        f.push_instance(BoxInstance {
            transform: turned(if after { 0.8 } else { 0.0 }),
            ..solid_box([8.0, 28.0, 48.0, 8.0], WHITE)
        });
    }),
    ("a turned box laid flat", |f, after| {
        f.push_instance(BoxInstance {
            transform: turned(if after { 0.0 } else { 0.8 }),
            ..solid_box([8.0, 28.0, 48.0, 8.0], WHITE)
        });
    }),
    ("a shadow that goes", |f, after| {
        f.push_decorated(DecoratedBox {
            base: solid_box([20.0, 20.0, 16.0, 16.0], WHITE),
            shadow_color: if after { [0.0; 4] } else { RED },
            shadow_dy: 12.0,
            shadow_blur: 6.0,
            ..DecoratedBox::default()
        });
    }),
    ("a decoration that goes", |f, after| {
        if !after {
            f.push_decorated(DecoratedBox {
                base: solid_box([20.0, 20.0, 16.0, 16.0], WHITE),
                ..DecoratedBox::default()
            });
        }
    }),
    ("a paragraph cut to a word", |f, after| {
        let text = if after {
            "a"
        } else {
            "one two three four five six"
        };
        f.push_text_wrapped(line(text), Some(30.0));
    }),
    ("lines broken by hand", |f, after| {
        f.push_text(line(if after { "a" } else { "a\nb\nc" }));
    }),
    ("a ripple that ends", |f, after| {
        if !after {
            f.push_ripple(RippleInstance {
                rect: [8.0, 8.0, 40.0, 40.0],
                params: [28.0, 28.0, 16.0, 1.0],
                color: RED,
                radii: [0.0; 4],
                t_translate: [0.0; 2],
                t_scale: [1.0; 2],
                t_rotate: 0.0,
                t_origin: [0.0; 2],
                depth: 0.0,
                smooth: 0.0,
            });
        }
    }),
    ("a shape turned about the middle", |f, after| {
        f.push_canvas_shape(CanvasShape {
            params: [12.0, 32.0, 6.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            fill_color: WHITE,
            transform: turned(if after { 1.6 } else { 0.0 }),
            ..CanvasShape::default()
        });
    }),
    ("a filled path that moves", |f, after| {
        let corner = |x, y| FillVertex {
            pos: [x, y],
            uv: [0.0, 0.0],
        };
        f.push_fill(CanvasFill {
            mesh: Arc::new(FillMesh {
                vertices: vec![corner(4.0, 4.0), corner(24.0, 4.0), corner(4.0, 24.0)],
                indices: vec![0, 1, 2],
                bounds: [4.0, 4.0, 20.0, 20.0],
            }),
            color: WHITE,
            gradient: None,
            transform: Transform {
                translate: if after { [30.0, 30.0] } else { [0.0, 0.0] },
                ..Transform::IDENTITY
            },
            opacity: 1.0,
            dirty: true,
        });
    }),
    ("an icon that changes colour", |f, after| {
        if !after {
            f.push_atlas_upload(AtlasUpload {
                layer: 0,
                x: 0,
                y: 0,
                width: 32,
                height: 32,
                bytes: vec![255; 32 * 32 * 4],
                id: 1,
            });
        }
        f.push_vector(VectorInstance::new(
            Rect::new(16.0, 16.0, 32.0, 32.0),
            Rect::new(0.001, 0.001, 0.004, 0.004),
            if after { RED } else { WHITE },
            4.0,
            0,
        ));
    }),
    ("a group that fades", |f, after| {
        assert!(f.begin_group(if after { 0.8 } else { 0.2 }));
        f.push_instance(solid_box([8.0, 8.0, 30.0, 30.0], WHITE));
        f.push_text(line("fades"));
        f.end_group();
    }),
];

/// Drawing only what changed is a way to draw less, never another picture:
/// a frame drawn over the one before it is the frame drawn on its own.
#[test]
fn a_frame_drawn_over_the_last_is_the_frame_drawn_alone() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping the comparison with whole frames");
        return;
    };
    let size = 64;
    let mut wrong = Vec::new();
    for (name, draw) in SCENES {
        let mut digest = PaintDigest::new();
        let mut frame = |after| {
            let mut frame = RenderFrame::new();
            draw(&mut frame, after);
            digest.apply(&mut frame);
            frame
        };
        let (before, mut after) = (frame(false), frame(true));
        let mut enc = init_encoder(Arc::clone(&device), Arc::clone(&queue), size);
        let first = render(&mut enc, &device, &queue, &before, size);
        let over = render(&mut enc, &device, &queue, &after, size);
        assert!(!enc.last_frame_was_full_redraw(), "{name}: drawn whole");
        let mut enc = init_encoder(Arc::clone(&device), Arc::clone(&queue), size);
        render(&mut enc, &device, &queue, &before, size);
        after.request_full_redraw();
        let alone = render(&mut enc, &device, &queue, &after, size);
        assert_ne!(first, alone, "{name}: nothing to see");
        let differ = over.iter().zip(&alone).filter(|(a, b)| a != b).count();
        if differ > 0 {
            wrong.push(format!("{name}: {differ} pixels"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
