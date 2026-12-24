//! GPU readback of a promoted overlay (RFC-0069 §6): the copy handed to the
//! child surface is drawn in that surface's own coordinates, so an `Overlay`
//! above a platform view lands where it should, and a modal scrim really dims
//! what is under it. Skips when no GPU adapter is available.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{RenderFrame, Viewport};
use byard_core::render::{
    Host, NativeProps, PlatformView, PlatformViewError, PlatformViewInfo, PlatformViewMeta,
};
use std::sync::Arc;

/// A platform view with no OS half, enough to place one in the frame.
struct Probe;

impl NativeProps for Probe {}

impl PlatformView for Probe {
    fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
        Ok(())
    }
}

impl PlatformViewMeta for Probe {
    const INFO: PlatformViewInfo = PlatformViewInfo {
        name: "OverlayReadbackProbe",
        props: &[],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn PlatformView> {
        Box::new(Self)
    }
}

fn render(src: &str, width: f32, height: f32) -> RenderFrame {
    byard_core::render::platform::register::<Probe>();
    let parsed = parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    // A window that hosts platform views, which is where an overlay leaves it.
    let (input, _events) = crossbeam_channel::unbounded();
    interp.set_platform_channels(
        byard_core::relay::PlatformChangeSender::new(),
        byard_core::relay::InputSender::new(input),
    );
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let view = parsed
        .views
        .iter()
        .find(|v| v.name.as_str() == "V")
        .expect("V");
    let tree = interp.lower_view(view, &known);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, width, height);
    frame
}

/// What one pixel of an encoded target holds, RGBA.
fn encode_and_read(
    device: &Arc<wgpu::Device>,
    queue: &Arc<wgpu::Queue>,
    frame: &RenderFrame,
    logical: (f32, f32),
    at: (u32, u32),
) -> [u8; 4] {
    let scale = 1.0_f32;
    let phys_w = (logical.0 * scale) as u32;
    let phys_h = (logical.1 * scale) as u32;
    let fmt = wgpu::TextureFormat::Bgra8Unorm;
    let mut enc = pollster::block_on(EncoderSubsystem::init(
        Arc::clone(device),
        Arc::clone(queue),
        fmt,
        scale,
        phys_w,
        phys_h,
    ))
    .expect("encoder");
    enc.update_viewport(
        Viewport {
            width: logical.0,
            height: logical.1,
        },
        phys_w,
        phys_h,
        scale,
    );
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("promoted overlay target"),
        size: wgpu::Extent3d {
            width: phys_w,
            height: phys_h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: fmt,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let cmd = enc.encode_frame_from_relay(&target, frame).expect("encode");
    queue.submit(std::iter::once(cmd));

    let bpr = 256 * (phys_w * 4).div_ceil(256);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: u64::from(bpr) * u64::from(phys_h),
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
                rows_per_image: Some(phys_h),
            },
        },
        wgpu::Extent3d {
            width: phys_w,
            height: phys_h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(std::iter::once(ce.finish()));
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let data = slice.get_mapped_range();
    let idx = (at.1 * bpr + at.0 * 4) as usize;
    // BGRA byte order to RGBA.
    [data[idx + 2], data[idx + 1], data[idx], data[idx + 3]]
}

#[test]
fn a_promoted_overlay_is_drawn_where_it_belongs_in_its_child_surface() {
    let Some((device, queue, _turn)) = byard_test_gpu::device(byard_core::engine::device_limits)
    else {
        eprintln!("no GPU adapter, skipping readback");
        return;
    };
    let frame = render(
        "View V() {
            Column #[m: 50] {
                OverlayReadbackProbe #[width: 100, height: 100]
            }
            Overlay #[modal: false] {
                Box #[at: (x: 60, y: 60), width: 40, height: 40, bg: 0xFF0000] {}
            }
        }",
        300.0,
        200.0,
    );
    let promoted = frame.promoted().first().expect("the overlay is promoted");
    let size = (promoted.rect.width, promoted.rect.height);
    // The menu's top-left in the child surface: its window position minus the
    // surface origin.
    let inside = (
        (60.0 - promoted.rect.x) as u32 + 5,
        (60.0 - promoted.rect.y) as u32 + 5,
    );
    let pixel = encode_and_read(&device, &queue, &promoted.frame, size, inside);
    assert!(
        pixel[0] > 200 && pixel[1] < 40 && pixel[3] > 200,
        "the red menu is at its own place in the child surface, got {pixel:?}"
    );
    // A corner of the child surface away from the menu is transparent, so the
    // window under it still shows.
    let corner = encode_and_read(&device, &queue, &promoted.frame, size, (1, 1));
    assert!(
        corner[3] < 10,
        "outside what the overlay draws the child surface is transparent, got {corner:?}"
    );
}

#[test]
fn a_promoted_modal_scrim_dims_the_platform_view_under_it() {
    let Some((device, queue, _turn)) = byard_test_gpu::device(byard_core::engine::device_limits)
    else {
        eprintln!("no GPU adapter, skipping readback");
        return;
    };
    let frame = render(
        "View V() {
            Column #[m: 20] {
                OverlayReadbackProbe #[width: 100, height: 100]
            }
            Overlay {
                Box #[anchor: center, width: 60, height: 40, bg: 0xFFFFFF] {}
            }
        }",
        300.0,
        200.0,
    );
    let promoted = frame.promoted().first().expect("the modal is promoted");
    assert!(promoted.modal);
    assert_eq!(
        promoted.rect,
        byard_core::frame::Rect::new(0.0, 0.0, 300.0, 200.0)
    );
    // Over the platform view (at 20,20), away from the centred dialog: the
    // scrim's pixels carry alpha, which is what dims the OS view below.
    let pixel = encode_and_read(
        &device,
        &queue,
        &promoted.frame,
        (promoted.rect.width, promoted.rect.height),
        (25, 25),
    );
    assert!(
        pixel[3] > 10 && pixel[3] < 250,
        "the scrim is translucent over the platform view, got {pixel:?}"
    );
}
