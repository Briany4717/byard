//! GPU readback proofs for Tier-2 filled paths (RFC-0037).
//!
//! Three claims that only pixels can settle:
//!
//! 1. **A tessellated path fills its interior and nothing else.** The mesh is
//!    built on the CPU and drawn by a pipeline nothing else uses, so "the
//!    triangles are right" and "the triangles reached the screen" are separate
//!    questions, and this answers the second.
//! 2. **A path gradient fades across the path's own bounds**, in the direction
//!    the descriptor says. A `uv` measured against the wrong box is a fill
//!    that looks plausible and is wrong everywhere.
//! 3. **A path fill and a box fill with the same descriptor produce the same
//!    colour.** The anti-drift test the shared gradient block exists for: the
//!    two are compared to each other, not to a number somebody typed.
//!
//! Skips cleanly when no GPU adapter is available.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use byard_core::BoxInstance;
use byard_core::encoder::EncoderSubsystem;

use byard_core::frame::{
    CanvasFill, DecoratedBox, FillMesh, Gradient, GradientKind, RenderFrame, Stops, Transform,
    Viewport,
};
use std::sync::Arc;

const LOGICAL_W: f32 = 240.0;
const LOGICAL_H: f32 = 120.0;
const SCALE: f32 = 2.0;

/// The probe card: a wide 2:1 rect, so an aspect mistake is a large error
/// rather than a rounding one.
const CARD: [f32; 4] = [20.0, 20.0, 200.0, 80.0];

fn try_device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>, byard_test_gpu::Turn)> {
    byard_test_gpu::device(byard_core::engine::device_limits)
}

struct Readback {
    data: Vec<u8>,
    bpr: u32,
}

impl Readback {
    /// `(b, g, r, a)` at a logical point.
    fn at(&self, lx: f32, ly: f32) -> (u8, u8, u8, u8) {
        let px = (lx * SCALE) as u32;
        let py = (ly * SCALE) as u32;
        let idx = (py * self.bpr + px * 4) as usize;
        (
            self.data[idx],
            self.data[idx + 1],
            self.data[idx + 2],
            self.data[idx + 3],
        )
    }

    /// The green channel at a logical point, `0..1`.
    fn green(&self, lx: f32, ly: f32) -> f32 {
        f32::from(self.at(lx, ly).1) / 255.0
    }

    /// The green channel decoded back to linear space, which is the space the
    /// stops were mixed in. Comparing an sRGB-encoded byte against a linear
    /// expectation is how a correct falloff reads as a wrong number.
    fn green_linear(&self, lx: f32, ly: f32) -> f32 {
        let c = self.green(lx, ly);
        if c <= 0.040_45 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
}

fn render(device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>, frame: &RenderFrame) -> Readback {
    let phys_w = (LOGICAL_W * SCALE) as u32;
    let phys_h = (LOGICAL_H * SCALE) as u32;
    let fmt = wgpu::TextureFormat::Bgra8Unorm;
    let mut enc = pollster::block_on(EncoderSubsystem::init(
        Arc::clone(device),
        Arc::clone(queue),
        fmt,
        SCALE,
        phys_w,
        phys_h,
    ))
    .unwrap();
    enc.update_viewport(
        Viewport {
            width: LOGICAL_W,
            height: LOGICAL_H,
        },
        phys_w,
        phys_h,
        SCALE,
    );
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("canvas fill target"),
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
        label: Some("canvas fill readback"),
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
    buffer.unmap();
    Readback { data, bpr }
}

/// A rectangle as a mesh: the two triangles the tessellator produces for a
/// rectangular path.
fn quad_mesh(rect: [f32; 4]) -> FillMesh {
    let [x, y, w, h] = rect;
    let corners = [[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
    FillMesh::new(&corners, &[0, 1, 2, 0, 2, 3], rect)
}

fn fill(rect: [f32; 4], color: [f32; 4], gradient: Option<Gradient>) -> CanvasFill {
    CanvasFill {
        mesh: Arc::new(quad_mesh(rect)),
        color,
        gradient,
        transform: Transform::IDENTITY,
        opacity: 1.0,
        dirty: true,
    }
}

/// A vertical ramp, green at the top and black at the bottom, with the mid
/// stop exactly halfway so the profile is linear in `t`.
fn vertical_ramp() -> Gradient {
    Gradient {
        kind: GradientKind::Linear,
        stops: Stops::even(&[
            [0.0, 1.0, 0.0, 1.0],
            [0.0, 0.5, 0.0, 1.0],
            [0.0, 0.0, 0.0, 1.0],
        ]),
        ..Gradient::two_stop(std::f32::consts::FRAC_PI_2, [0.0; 4], [0.0; 4])
    }
}

#[test]
fn a_filled_path_paints_its_interior_and_leaves_the_rest_alone() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-fill readback");
        return;
    };
    let mut frame = RenderFrame::new();
    frame.push_fill(fill(CARD, [0.0, 1.0, 0.0, 1.0], None));
    frame.request_full_redraw();
    let rb = render(&device, &queue, &frame);

    let inside = rb.green(CARD[0] + CARD[2] * 0.5, CARD[1] + CARD[3] * 0.5);
    assert!(
        inside > 0.9,
        "the middle of the fill is its colour: {inside}"
    );
    let outside = rb.green(CARD[0] - 8.0, CARD[1] - 8.0);
    assert!(outside < 0.1, "and outside it is untouched: {outside}");
}

#[test]
fn a_filled_path_stops_at_the_clip_it_was_drawn_under() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-fill readback");
        return;
    };
    let mut frame = RenderFrame::new();
    // The path is the whole card; the clip is its left quarter.
    frame.begin_clip(byard_core::frame::Rect::new(
        CARD[0],
        CARD[1],
        CARD[2] * 0.25,
        CARD[3],
    ));
    frame.push_fill(fill(CARD, [0.0, 1.0, 0.0, 1.0], None));
    frame.end_clip();
    frame.request_full_redraw();
    let rb = render(&device, &queue, &frame);

    let y = CARD[1] + CARD[3] * 0.5;
    let kept = rb.green(CARD[0] + CARD[2] * 0.1, y);
    assert!(kept > 0.9, "inside the clip the fill is drawn: {kept}");
    let cut = rb.green(CARD[0] + CARD[2] * 0.6, y);
    assert!(cut < 0.1, "outside it the fill is cut: {cut}");
}

#[test]
fn a_path_gradient_runs_across_the_paths_own_bounds() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-fill readback");
        return;
    };
    let mut frame = RenderFrame::new();
    frame.push_fill(fill(CARD, [0.0; 4], Some(vertical_ramp())));
    frame.request_full_redraw();
    let rb = render(&device, &queue, &frame);

    let x = CARD[0] + CARD[2] * 0.5;
    let top = rb.green_linear(x, CARD[1] + CARD[3] * 0.08);
    let middle = rb.green_linear(x, CARD[1] + CARD[3] * 0.5);
    let bottom = rb.green_linear(x, CARD[1] + CARD[3] * 0.92);
    assert!(
        top > middle && middle > bottom,
        "the ramp runs top to bottom across the path: {top} {middle} {bottom}"
    );
    assert!(
        (middle - 0.5).abs() < 0.12,
        "and the mid stop lands at the middle of the path, not of the canvas: {middle}"
    );
}

#[test]
fn a_path_gradient_and_a_box_gradient_agree() {
    // The reason the fragment block is shared rather than copied. Same
    // descriptor, same shape, same size: any difference here is drift, and
    // drift is what a second implementation guarantees eventually.
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-fill readback");
        return;
    };

    let mut box_frame = RenderFrame::new();
    box_frame.push_decorated(DecoratedBox {
        base: BoxInstance {
            rect: CARD,
            color: [0.0, 0.0, 0.0, 1.0],
            radii: [0.0; 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        },
        gradient: Some(vertical_ramp()),
        opacity: 1.0,
        dirty: true,
        ..Default::default()
    });
    box_frame.request_full_redraw();
    let from_box = render(&device, &queue, &box_frame);

    let mut path_frame = RenderFrame::new();
    path_frame.push_fill(fill(CARD, [0.0, 0.0, 0.0, 1.0], Some(vertical_ramp())));
    path_frame.request_full_redraw();
    let from_path = render(&device, &queue, &path_frame);

    let x = CARD[0] + CARD[2] * 0.5;
    for fraction in [0.15_f32, 0.35, 0.5, 0.65, 0.85] {
        let y = CARD[1] + CARD[3] * fraction;
        let (a, b) = (from_box.green_linear(x, y), from_path.green_linear(x, y));
        assert!(
            (a - b).abs() < 0.03,
            "at {fraction} of the way down, a box reads {a} and a path {b}"
        );
    }
}

#[test]
fn a_fill_with_no_alpha_paints_nothing() {
    // The fragment discards rather than blending a transparent colour over the
    // scene, which is what keeps an empty series from costing a full-screen
    // blend.
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-fill readback");
        return;
    };
    let mut frame = RenderFrame::new();
    frame.push_fill(fill(CARD, [0.0, 1.0, 0.0, 0.0], None));
    frame.request_full_redraw();
    let rb = render(&device, &queue, &frame);
    let inside = rb.green(CARD[0] + CARD[2] * 0.5, CARD[1] + CARD[3] * 0.5);
    assert!(
        inside < 0.05,
        "a zero-alpha fill leaves the frame alone: {inside}"
    );
}

/// How much of the target a frame of one white mesh covers, in pixels of the screen,
/// and how many of them are neither covered nor left alone.
fn covered(
    device: &Arc<wgpu::Device>,
    queue: &Arc<wgpu::Queue>,
    mesh: FillMesh,
    transform: Transform,
) -> (f32, usize) {
    let mut frame = RenderFrame::new();
    frame.request_full_redraw();
    frame.push_fill(CanvasFill {
        mesh: Arc::new(mesh),
        color: [1.0; 4],
        gradient: None,
        transform,
        opacity: 1.0,
        dirty: true,
    });
    let image = render(device, queue, &frame);
    let green = |px: u32, py: u32| {
        let of = |x, y| f32::from(image.data[(y * image.bpr + x * 4 + 1) as usize]);
        // What is behind is not black, so it is taken off.
        let behind = of(0, 0);
        (of(px, py) - behind) / (255.0 - behind)
    };
    let (w, h) = ((LOGICAL_W * SCALE) as u32, (LOGICAL_H * SCALE) as u32);
    let all = (0..h).flat_map(|y| (0..w).map(move |x| (x, y)));
    all.map(|(x, y)| green(x, y))
        .fold((0.0, 0), |(sum, soft), c| {
            (sum + c, soft + usize::from((0.02..0.98).contains(&c)))
        })
}

/// A leaning edge is soft, and the shape is no bigger for it: what the pixels are
/// covered adds up to the shape's area, at any scale and turn, mirrored too.
#[test]
fn a_paths_edge_is_soft_and_the_path_no_bigger_for_it() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas fill readback");
        return;
    };
    let around = |scale: [f32; 2], rotate| Transform {
        scale,
        rotate,
        origin: [120.0, 60.0],
        ..Transform::IDENTITY
    };
    for (scale, rotate) in [
        ([1.0_f32, 1.0], 0.3),
        ([0.5, 0.5], 0.3),
        ([1.6, 1.6], 1.1),
        ([-1.0, 1.0], 0.3),
        ([2.0, 1.0], 0.0),
    ] {
        let points = [[100.0, 40.0], [140.0, 50.0], [135.0, 80.0], [95.0, 70.0]];
        let mesh = FillMesh::new(&points, &[0, 1, 2, 0, 2, 3], [95.0, 40.0, 45.0, 40.0]);
        let area = 1_250.0 * (scale[0] * scale[1]).abs() * SCALE * SCALE;
        let (sum, soft) = covered(&device, &queue, mesh, around(scale, rotate));
        assert!(
            (sum - area).abs() < area * 0.01,
            "{sum} pixels covered of {area}, at {scale:?} and {rotate}"
        );
        assert!(soft > 60, "{soft} soft pixels at {scale:?} and {rotate}");
    }

    // On the lines between pixels there is nothing to soften.
    let square = quad_mesh([100.0, 40.0, 20.0, 20.0]);
    let (sum, soft) = covered(&device, &queue, square, Transform::IDENTITY);
    assert!((sum - 1_600.0).abs() < 1.0 && soft == 0, "{sum}, {soft}");
}

/// A line thinner than a pixel is as faint as it is thin, and not a row of dots.
#[test]
fn a_hairline_is_faint_and_whole() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas fill readback");
        return;
    };
    for width in [0.125_f32, 0.25, 0.5, 1.0, 3.0] {
        let (top, bottom) = (60.2 - width / 2.0, 60.2 + width / 2.0);
        let line = FillMesh {
            line: width,
            ..quad_mesh([40.0, top, 160.0, bottom - top])
        };
        let (sum, _) = covered(&device, &queue, line, Transform::IDENTITY);
        let area = 160.0 * width * SCALE * SCALE;
        assert!(
            (sum - area).abs() < area * 0.06,
            "{sum} pixels covered of {area} by a line {width} wide"
        );
    }
}
