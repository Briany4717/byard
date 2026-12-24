//! GPU readback proofs for the light of an edge (RFC-0085): what each part of
//! it paints, where, and in what order, on a real device.
//!
//! Skips cleanly when no GPU adapter is available.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use byard_core::BoxInstance;
use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{RenderFrame, Transform, Viewport};
use byard_core::light::{Light, LightLook};
use std::sync::Arc;

fn try_device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>, byard_test_gpu::Turn)> {
    byard_test_gpu::device(byard_core::engine::device_limits)
}

/// A read-back framebuffer: physical-pixel BGRA bytes plus the row stride.
struct Readback {
    data: Vec<u8>,
    bpr: u32,
    scale: f32,
}

impl Readback {
    /// Samples the BGRA pixel at a *logical* coordinate as `(b, g, r, a)`.
    fn at(&self, lx: f32, ly: f32) -> (u8, u8, u8, u8) {
        let px = (lx * self.scale) as u32;
        let py = (ly * self.scale) as u32;
        let idx = (py * self.bpr + px * 4) as usize;
        (
            self.data[idx],
            self.data[idx + 1],
            self.data[idx + 2],
            self.data[idx + 3],
        )
    }
}

/// Encodes `frame` into an off-screen target and reads the whole thing back.
fn render(
    device: &Arc<wgpu::Device>,
    queue: &Arc<wgpu::Queue>,
    frame: &RenderFrame,
    logical_w: f32,
    logical_h: f32,
) -> Readback {
    let scale = 2.0_f32;
    let phys_w = (logical_w * scale) as u32;
    let phys_h = (logical_h * scale) as u32;
    let fmt = wgpu::TextureFormat::Bgra8Unorm;
    let mut enc = pollster::block_on(EncoderSubsystem::init(
        Arc::clone(device),
        Arc::clone(queue),
        fmt,
        scale,
        phys_w,
        phys_h,
    ))
    .unwrap();
    enc.update_viewport(
        Viewport {
            width: logical_w,
            height: logical_h,
        },
        phys_w,
        phys_h,
        scale,
    );

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("light target"),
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
    let cmd = enc.encode_frame_from_relay(&target, frame).unwrap();
    queue.submit(std::iter::once(cmd));

    let bpr = 256 * (phys_w * 4).div_ceil(256);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("light readback"),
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
    let data = slice.get_mapped_range().to_vec();
    Readback { data, bpr, scale }
}

const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const WHITE: [f32; 4] = [1.0; 4];

/// A black piece 120 by 60 in the middle of a black 200 by 140 picture.
fn piece() -> BoxInstance {
    BoxInstance {
        rect: [40.0, 40.0, 120.0, 60.0],
        color: [0.0, 0.0, 0.0, 1.0],
        radii: [16.0; 4],
        transform: Transform::IDENTITY,
        smooth: 0.0,
    }
}

fn lit() -> Light {
    Light {
        color: BLUE,
        halo: BLUE,
        hot: WHITE,
        dark: true,
        ..Light::default()
    }
}

fn picture(light: Light) -> Option<Readback> {
    let (device, queue, _turn) = try_device()?;
    let mut frame = RenderFrame::new();
    frame.push_instance(piece());
    frame.push_light(piece(), 1.0, light);
    Some(render(&device, &queue, &frame, 200.0, 140.0))
}

#[test]
fn a_lit_piece_is_hot_at_two_corners_and_glows_in_and_out() {
    let Some(shot) = picture(lit()) else {
        eprintln!("skipping: no GPU adapter");
        return;
    };
    // The ramp: nearly white by the top left corner, blue half way along.
    let hot = shot.at(56.0, 40.75);
    let faint = shot.at(130.0, 40.75);
    assert!(hot.2 > faint.2 + 40, "{hot:?} against {faint:?}");
    // Light inwards, stronger by the edge than in the middle.
    let by_the_edge = shot.at(100.0, 44.0).0;
    let middle = shot.at(100.0, 70.0).0;
    assert!(by_the_edge > middle + 20, "{by_the_edge} against {middle}");
    // The halo, which goes out before the picture ends.
    let near = shot.at(100.0, 104.0).0;
    let far = shot.at(100.0, 118.0).0;
    assert!(near > far && far > 0, "{near} against {far}");
    assert_eq!(shot.at(2.0, 2.0).0, 0);
}

#[test]
fn a_gathered_light_stays_where_it_is_and_inside() {
    let Some(shot) = picture(Light {
        look: LightLook::Gathered,
        at: [-40.0, 0.0],
        reach: [30.0, 60.0],
        ..lit()
    }) else {
        eprintln!("skipping: no GPU adapter");
        return;
    };
    assert!(shot.at(60.0, 40.75).0 > 60, "the edge over the place");
    assert_eq!(shot.at(130.0, 40.75).0, 0, "the edge away from it");
    assert_eq!(shot.at(60.0, 34.0).0, 0, "no halo");
}

#[test]
fn a_press_starts_where_the_finger_is() {
    let Some(shot) = picture(Light {
        color: [0.0, 0.0, 1.0, 0.0],
        hand_colors: [WHITE; 5],
        press: [-50.0, 0.0],
        run: 0.3,
        press_alpha: 1.0,
        ..Light::default()
    }) else {
        eprintln!("skipping: no GPU adapter");
        return;
    };
    let finger = shot.at(52.0, 70.0).0;
    let away = shot.at(145.0, 70.0).0;
    assert!(finger > 60 && away < 10, "{finger} against {away}");
}

/// Two pieces, one over the other: the light of the one behind is covered by
/// the one in front, though both lights are drawn by one pipeline.
#[test]
fn lights_keep_the_paint_order() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("skipping: no GPU adapter");
        return;
    };
    let mut frame = RenderFrame::new();
    frame.push_instance(piece());
    frame.push_light(piece(), 1.0, lit());
    // A translucent scrim goes to the decorated pass, as the lights do.
    let scrim = BoxInstance {
        rect: [0.0, 0.0, 200.0, 140.0],
        color: [1.0, 0.0, 0.0, 1.0],
        radii: [0.0; 4],
        ..piece()
    };
    frame.push_decorated(byard_core::frame::DecoratedBox {
        base: scrim,
        opacity: 0.999,
        dirty: true,
        ..Default::default()
    });
    let shot = render(&device, &queue, &frame, 200.0, 140.0);
    let edge = shot.at(56.0, 40.75);
    assert!(edge.2 > 250 && edge.0 < 5, "the scrim is on top: {edge:?}");
}

#[test]
fn an_aurora_falls_from_the_top_and_stays_in_its_piece() {
    let Some(shot) = picture(Light::aurora([BLUE; 5], true, 1.0, 0.0, 3.0)) else {
        eprintln!("skipping: no GPU adapter");
        return;
    };
    let down = [42.0, 60.0, 80.0, 98.0].map(|y| shot.at(100.0, y).0);
    assert!(down[0] > 150, "{down:?}");
    assert!(down[0] > down[1] && down[1] > down[2], "{down:?}");
    assert!(down[3] < 8, "nothing is left at the foot: {down:?}");
    assert_eq!(shot.at(100.0, 38.0).0, 0, "above the piece");
    assert_eq!(shot.at(41.0, 41.0).0, 0, "outside its corner");
}
