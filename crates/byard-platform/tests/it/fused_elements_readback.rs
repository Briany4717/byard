//! GPU readback proofs for fused elements (RFC-0084).
//!
//! A group of fused element boxes is drawn by the `CanvasShape` pipeline in
//! its own combine mode; these read pixels back to pin down what the CPU tests
//! in `byard-core` and `byard-compiler` cannot see: that boxes of one colour
//! join, that boxes of two colours do not, and where the outline is.
//!
//! Skips cleanly when no GPU adapter is available.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{BoxInstance, RenderFrame, ShapeRecord, TextAlign, TextLine, Viewport};
use byard_core::text::TypeSpacing;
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
        label: Some("fused-elements target"),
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
        label: Some("fused-elements readback"),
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

const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const INK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// A 40 by 60 box at `x`, 30 down, square-cornered, with no border.
fn plain(x: f32, fill: [f32; 4]) -> ShapeRecord {
    ShapeRecord::fused_box([x, 30.0, 40.0, 60.0], [0.0; 4], 0.0, fill, [0.0; 4], 0.0)
}

/// One fused group of `members` with fillet radius `k`, read back.
fn draw(
    device: &Arc<wgpu::Device>,
    queue: &Arc<wgpu::Queue>,
    k: f32,
    members: &[ShapeRecord],
) -> Readback {
    let mut frame = RenderFrame::new();
    let slot = frame.reserve_fusion();
    frame.fill_fusion(slot, k, members);
    render(device, queue, &frame, 200.0, 120.0)
}

/// What a fused child draws is over the group down to its last pixel: where a round
/// corner covers part of one, the rest is the group and not what is behind it all.
#[test]
fn the_edges_of_a_box_over_a_group_let_nothing_through() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping fused-elements readback");
        return;
    };
    let mut frame = RenderFrame::new();
    let slot = frame.reserve_fusion();
    frame.push_instance(BoxInstance {
        rect: [60.3, 40.3, 60.0, 30.0],
        color: RED,
        radii: [12.0; 4],
        ..BoxInstance::default()
    });
    let body = ShapeRecord::fused_box(
        [20.0, 10.0, 160.0, 100.0],
        [0.0; 4],
        0.0,
        RED,
        [0.0; 4],
        0.0,
    );
    frame.fill_fusion(slot, 10.0, &[body]);
    let drawn = render(&device, &queue, &frame, 200.0, 120.0);
    for y in 36..76 {
        for x in 56..126 {
            let (x, y) = (x as f32, y as f32);
            let alpha = drawn.at(x, y).3;
            assert!(alpha >= 254, "{alpha} at {x}, {y}");
        }
    }
}

/// What was drawn before a group is under it, its text as much as its boxes.
#[test]
fn a_group_covers_the_text_drawn_before_it() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping fused-elements readback");
        return;
    };
    let words = || TextLine {
        align: TextAlign::Start,
        max_lines: 0,
        ellipsis: false,
        x: 40.0,
        y: 40.0,
        text: "Byard".to_string(),
        font_size: 32.0,
        weight: 400,
        family: None,
        variations: None,
        spacing: TypeSpacing::default(),
        color: [1.0; 4],
        dirty: true,
    };
    let green = |frame: &RenderFrame| {
        let drawn = render(&device, &queue, frame, 200.0, 120.0);
        (30..90)
            .flat_map(|y| (30..170).map(move |x| (x as f32, y as f32)))
            .map(|(x, y)| drawn.at(x, y).1)
            .max()
    };
    let mut frame = RenderFrame::new();
    frame.push_text(words());
    assert!(green(&frame) > Some(200), "the text alone is there");

    let body = ShapeRecord::fused_box(
        [20.0, 10.0, 160.0, 100.0],
        [0.0; 4],
        0.0,
        RED,
        [0.0; 4],
        0.0,
    );
    let mut frame = RenderFrame::new();
    frame.push_text(words());
    let slot = frame.reserve_fusion();
    frame.fill_fusion(slot, 10.0, &[body]);
    assert!(green(&frame) < Some(8), "nothing of it over the group");
}

/// RFC-0084 §3: boxes of one colour whose gap the fillet spans are one body,
/// and with no fillet they are two.
#[test]
fn boxes_of_one_colour_join_across_a_gap_the_fillet_spans() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping fused-elements readback");
        return;
    };
    // Edges at 80 and 92: a 12 px gap, which a circular fillet of radius
    // `k` closes when the gap is under about 0.59 k.
    let members = [plain(40.0, RED), plain(92.0, RED)];
    let joined = draw(&device, &queue, 24.0, &members);
    let (_, _, r, a) = joined.at(86.0, 60.0);
    assert!(
        a > 200 && r > 200,
        "the gap is filled with the body's colour: r {r}, a {a}"
    );
    let apart = draw(&device, &queue, 0.0, &members);
    assert!(
        apart.at(86.0, 60.0).3 < 20,
        "with no fillet the gap stays empty"
    );
    // Away from the gap the edges are where the boxes put them.
    assert!(joined.at(38.0, 60.0).3 < 20 && joined.at(42.0, 60.0).3 > 200);
}

/// RFC-0084 §3: boxes of different colours never join, however close.
#[test]
fn boxes_of_two_colours_stay_apart() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping fused-elements readback");
        return;
    };
    let back = draw(
        &device,
        &queue,
        24.0,
        &[plain(40.0, RED), plain(92.0, BLUE)],
    );
    assert!(back.at(86.0, 60.0).3 < 20, "no bridge between two colours");
    let (lb, _, lr, _) = back.at(60.0, 60.0);
    let (rb, _, rr, _) = back.at(112.0, 60.0);
    assert!(lr > 200 && lb < 40, "the left body stays red");
    assert!(rb > 200 && rr < 40, "the right body stays blue");
}

/// RFC-0084 §3: the outline follows the joined body, so there is none across
/// the bridge, and it is drawn inside the body's edge, as a border is.
#[test]
fn a_joined_body_is_outlined_around_the_union() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping fused-elements readback");
        return;
    };
    let bordered = ShapeRecord::fused_box([40.0, 30.0, 40.0, 60.0], [0.0; 4], 0.0, RED, INK, 2.0);
    let back = draw(&device, &queue, 40.0, &[bordered, plain(92.0, RED)]);
    let (b, g, r, a) = back.at(41.0, 60.0);
    assert!(
        a > 200 && r < 60 && g < 60 && b < 60,
        "the left edge is inked: ({b}, {g}, {r})"
    );
    let (_, _, r, _) = back.at(86.0, 60.0);
    assert!(
        r > 200,
        "no outline across the bridge, which is inside the body"
    );
    let (_, _, r, _) = back.at(60.0, 60.0);
    assert!(r > 200, "the inside of the body is its fill");
}
