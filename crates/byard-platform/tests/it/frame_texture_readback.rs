//! A frame drawn into a native view's texture, in pixels (RFC-0077 §7).
//!
//! `RenderCtx::draw_frame` hands the engine another program's frame; the
//! encoder draws it into the view's persistent texture before the window's
//! frame, which samples it where the view is. The claims: the picture lands
//! where the view is and nowhere else, it stays when a later frame hands no
//! new picture, a new picture replaces it, and unmounting the view frees the
//! surface it was drawn through.
//!
//! Skips cleanly when no GPU adapter is available.
#![allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]

use std::sync::Arc;

use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{RenderFrame, Viewport};
use byard_core::render::{
    FrameSize, Layout, NativeProps, NativeView, NativeViewId, RenderCtx, TextureKey,
};

const SIZE: u32 = 128;

/// A view that shows a picture it is handed, as Iris's preview canvas
/// shows a preview.
struct Picture {
    next: Option<Arc<RenderFrame>>,
    size: FrameSize,
}

impl NativeProps for Picture {}

impl NativeView for Picture {
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let next = self.next.take();
        cx.draw_frame(TextureKey::new(1), next.as_ref(), self.size, layout);
    }
}

/// A frame of `w` by `h` logical pixels filled with `color`.
fn picture(w: f32, h: f32, color: [f32; 4]) -> Arc<RenderFrame> {
    let mut frame = RenderFrame::new();
    frame.request_full_redraw();
    frame.push_instance(byard_core::BoxInstance {
        rect: [0.0, 0.0, w, h],
        color,
        radii: [0.0; 4],
        transform: byard_core::frame::Transform::IDENTITY,
        smooth: 0.0,
    });
    Arc::new(frame)
}

fn target(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("frame texture target"),
        size: wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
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
    })
}

fn read(device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::Texture) -> Vec<u8> {
    let bpr = 256 * (SIZE * 4).div_ceil(256);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("frame texture readback"),
        size: u64::from(bpr) * u64::from(SIZE),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut ce = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    ce.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bpr),
                rows_per_image: Some(SIZE),
            },
        },
        wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(std::iter::once(ce.finish()));
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let data = slice.get_mapped_range();
    let mut out = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        let src = (y * bpr) as usize;
        let dst = (y * SIZE * 4) as usize;
        out[dst..dst + (SIZE * 4) as usize].copy_from_slice(&data[src..src + (SIZE * 4) as usize]);
    }
    out
}

fn pixel(px: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * SIZE + x) * 4) as usize;
    [px[i], px[i + 1], px[i + 2]]
}

/// One window frame: a dark ground (linear 0.2 blue, 124 once encoded) and the view at `[40, 30, 60, 40]`.
fn window_frame(view: &mut Picture, id: NativeViewId) -> RenderFrame {
    let mut frame = RenderFrame::new();
    frame.request_full_redraw();
    frame.push_instance(byard_core::BoxInstance {
        rect: [0.0, 0.0, SIZE as f32, SIZE as f32],
        color: [0.0, 0.0, 0.2, 1.0],
        radii: [0.0; 4],
        transform: byard_core::frame::Transform::IDENTITY,
        smooth: 0.0,
    });
    frame.render_native(id, view, Layout::new([40.0, 30.0, 60.0, 40.0]));
    frame
}

#[test]
fn a_frame_handed_to_a_view_is_drawn_where_the_view_is_and_kept() {
    let Some((device, queue, _turn)) = byard_test_gpu::device(byard_core::engine::device_limits)
    else {
        eprintln!("no GPU adapter, skipping frame texture readback");
        return;
    };
    let mut enc = pollster::block_on(EncoderSubsystem::init(
        Arc::clone(&device),
        Arc::clone(&queue),
        wgpu::TextureFormat::Rgba8Unorm,
        1.0,
        SIZE,
        SIZE,
    ))
    .unwrap();
    enc.update_viewport(
        Viewport {
            width: SIZE as f32,
            height: SIZE as f32,
        },
        SIZE,
        SIZE,
        1.0,
    );
    let out = target(&device);
    let id = NativeViewId::new(9);
    // The picture is 30 by 20 logical pixels, shown at twice that size and
    // drawn at that scale.
    let mut view = Picture {
        next: Some(picture(30.0, 20.0, [1.0, 0.0, 0.0, 1.0])),
        size: FrameSize::new((30.0, 20.0), 2.0),
    };
    let draw = |view: &mut Picture, enc: &mut EncoderSubsystem| {
        let frame = window_frame(view, id);
        let cmd = enc.encode_frame_from_relay(&out, &frame).unwrap();
        enc.submit(cmd);
        read(&device, &queue, &out)
    };

    let px = draw(&mut view, &mut enc);
    assert_eq!(
        pixel(&px, 70, 50),
        [255, 0, 0],
        "the picture, inside the view"
    );
    assert_eq!(
        pixel(&px, 42, 32),
        [255, 0, 0],
        "near the view's top left corner"
    );
    assert_eq!(
        pixel(&px, 20, 20),
        [0, 0, 124],
        "the window, outside the view"
    );
    assert_eq!(
        pixel(&px, 110, 90),
        [0, 0, 124],
        "the window, outside the view"
    );
    assert_eq!(enc.frame_texture_count(), 1);

    // No new picture: the texture keeps the last one.
    let px = draw(&mut view, &mut enc);
    assert_eq!(pixel(&px, 70, 50), [255, 0, 0], "kept without a new frame");

    // A new picture replaces it, through the same surface, and a colour
    // between black and full comes out as the window itself draws it.
    view.next = Some(picture(30.0, 20.0, [0.0, 0.0, 0.2, 1.0]));
    let px = draw(&mut view, &mut enc);
    assert_eq!(pixel(&px, 70, 50), [0, 0, 124], "the new picture");
    assert_eq!(enc.frame_texture_count(), 1);
    let targets = enc.target_count();

    // What it leaves half clear, or clear, shows the window as much as if it were drawn
    // in it: white by half over blue, and nothing over it.
    view.next = Some(picture(30.0, 10.0, [1.0, 1.0, 1.0, 0.5]));
    let px = draw(&mut view, &mut enc);
    let [r, g, b] = pixel(&px, 70, 40);
    assert!(
        r.abs_diff(128) <= 1 && g.abs_diff(128) <= 1 && b.abs_diff(190) <= 1,
        "half of it: {r} {g} {b}"
    );
    assert_eq!(pixel(&px, 70, 60), [0, 0, 124], "none of it");

    // The view unmounts: its texture and its surface go.
    let mut frame = RenderFrame::new();
    frame.request_full_redraw();
    frame.release_native_textures(id);
    let cmd = enc.encode_frame_from_relay(&out, &frame).unwrap();
    enc.submit(cmd);
    assert_eq!(enc.frame_texture_count(), 0);
    assert_eq!(enc.target_count(), targets - 1);
    assert_eq!(enc.persistent_texture_count(), 0);
}

#[test]
fn a_size_past_the_largest_side_draws_at_a_lower_scale() {
    let size = FrameSize::new((3000.0, 100.0), 2.0);
    assert_eq!(size.physical(), (4096, 137));
    assert!(size.effective_scale() < 2.0);
    assert_eq!(FrameSize::new((0.0, 10.0), 1.0).physical(), (0, 0));
    assert_eq!(FrameSize::new((10.0, 10.0), f32::NAN).physical(), (0, 0));
    assert_eq!(FrameSize::new((10.5, 4.0), 1.0).physical(), (11, 4));
}
