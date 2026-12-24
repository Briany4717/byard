//! GPU readback proofs for the `CanvasShape` pipeline (RFC-0020 Tier 1).
//!
//! Renders synthetic frames of programmatic shapes and reads pixels back, so
//! the analytic-SDF fragment shader's stroke/fill/sweep behaviour is pinned
//! down on a real device, the CPU-mirror tests in `byard-core` cover the
//! same geometry deterministically without a GPU.
//!
//! Skips cleanly when no GPU adapter is available.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{
    CANVAS_CAP_ROUND, CANVAS_SHAPE_ARC, CANVAS_SHAPE_CIRCLE, CANVAS_SHAPE_RECT, CanvasShape,
    RenderFrame, Viewport,
};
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
        label: Some("canvas-shape target"),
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
        label: Some("canvas-shape readback"),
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

/// RFC-0031 §S4: a group head draws from the **shape-record pool**, not from
/// its own `params`.
///
/// The load-bearing claim of the structural milestone, and the one no CPU test
/// can make: the records have to reach the GPU, at the right element index, and
/// be readable from the fragment stage. The head is given deliberately absurd
/// `params`, a zero-radius circle at the origin, so anything that painted
/// from the instance instead of from the buffer would paint nothing at all.
#[test]
#[allow(clippy::many_single_char_names)]
fn a_group_head_draws_its_member_record_and_not_its_own_params() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-shape readback");
        return;
    };

    let (w, h) = (200.0_f32, 200.0_f32);
    let member = byard_core::frame::ShapeRecord::from_shape(&CanvasShape {
        kind: CANVAS_SHAPE_CIRCLE,
        params: [100.0, 100.0, 50.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        fill_color: [0.0, 1.0, 0.0, 1.0],
        ..CanvasShape::default()
    });
    let mut frame = RenderFrame::new();
    frame.push_shape_group(
        CanvasShape {
            kind: CANVAS_SHAPE_CIRCLE,
            // §S4: a head's `params` size its *quad*, not its shape, here the
            // union of its members' bounds, ten px larger than the member and
            // in a colour the member does not use, so painting from the head
            // instead of from the record is visible twice over.
            params: [100.0, 100.0, 60.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            group_mode: byard_core::frame::GROUP_FUSE,
            group_param: 0.0,
            fill_color: [1.0, 0.0, 1.0, 1.0],
            stroke_color: [0.0; 4],
            ..CanvasShape::default()
        },
        &[member],
    );
    let rb = render(&device, &queue, &frame, w, h);

    // Inside the member circle: filled, in the *member's* colour.
    let (b, g, r, a) = rb.at(100.0, 100.0);
    assert!(a > 200, "the member's fill must paint, got alpha {a}");
    assert!(
        g > 200 && r < 60 && b < 60,
        "the colour must come from the record, not from the head, got BGR=({b},{g},{r})"
    );
    // Between the member's radius (50) and the head's (60): inside the quad,
    // outside the shape. A head painting itself would fill this magenta.
    let (_, _, _, oa) = rb.at(100.0, 45.0);
    assert!(
        oa < 10,
        "the head's own geometry must not paint, got alpha {oa}"
    );
}

/// RFC-0031 §"`ngon`": `r` is the circumradius, exactly, whatever `corner` is,
/// and `inner` pulls the notches in without moving the points.
///
/// The exactness matters beyond tidiness: two `ngon`s of the same `r` morph
/// into each other without the pair appearing to breathe, which is the whole
/// reason a shape set can share one radius.
#[test]
#[allow(clippy::many_single_char_names)]
fn an_ngon_reaches_its_circumradius_at_its_points_and_its_inner_ratio_between() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-shape readback");
        return;
    };
    let (w, h) = (200.0_f32, 200.0_f32);
    let ngon = |n: f32, inner: f32, corner: f32| {
        let mut frame = RenderFrame::new();
        frame.push_canvas_shape(CanvasShape {
            kind: byard_core::frame::CANVAS_SHAPE_NGON,
            params: [100.0, 100.0, 60.0, corner, inner, 0.0, n, 0.0],
            fill_color: [1.0, 1.0, 1.0, 1.0],
            stroke_color: [0.0; 4],
            ..CanvasShape::default()
        });
        render(&device, &queue, &frame, w, h)
    };

    // A vertex points straight up, so the reach along -Y is the circumradius.
    // Sampled just inside and just outside it.
    for corner in [0.0_f32, 12.0] {
        let rb = ngon(5.0, 1.0, corner);
        let (_, _, _, inside) = rb.at(100.0, 100.0 - 57.0);
        let (_, _, _, outside) = rb.at(100.0, 100.0 - 63.0);
        assert!(
            inside > 200,
            "corner {corner}: the point must reach r = 60, got alpha {inside}"
        );
        assert!(
            outside < 20,
            "corner {corner}: and not past it, got alpha {outside}"
        );
    }

    // `inner` moves the notch, not the point. The notch of a pentagon sits at
    // 36° from a vertex; with `inner: 0.4` its radius is 0.4·r·cos(36°) ≈ 19.4.
    let star = ngon(5.0, 0.4, 0.0);
    let notch = 36.0_f32.to_radians();
    let dir = [notch.sin(), -notch.cos()];
    let near = star.at(100.0 + dir[0] * 14.0, 100.0 + dir[1] * 14.0).3;
    let far = star.at(100.0 + dir[0] * 26.0, 100.0 + dir[1] * 26.0).3;
    assert!(near > 200, "inside the notch must be filled, got {near}");
    assert!(far < 20, "outside the notch must be clear, got {far}");
    // …while the vertex is unmoved.
    assert!(star.at(100.0, 100.0 - 57.0).3 > 200);
}

/// Half way through a morph the outline is that of the shape in between, whole:
/// from a circle of 30 to one of 60 it is a ring at 45.
#[test]
fn a_morph_keeps_its_outline_on_the_way() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-shape readback");
        return;
    };
    let circle = |r: f32| CanvasShape {
        kind: CANVAS_SHAPE_CIRCLE,
        params: [100.0, 100.0, r, 0.0, 0.0, 0.0, 0.0, 0.0],
        fill_color: [0.0; 4],
        stroke_color: [1.0; 4],
        stroke_width: 4.0,
        ..CanvasShape::default()
    };
    let mut frame = RenderFrame::new();
    frame.push_shape_group(
        CanvasShape {
            group_mode: byard_core::frame::GROUP_MORPH,
            group_param: 0.5,
            // The head is where the group may paint.
            ..circle(60.0)
        },
        &[30.0, 60.0].map(|r| byard_core::frame::ShapeRecord::from_shape(&circle(r))),
    );
    let picture = render(&device, &queue, &frame, 200.0, 200.0);
    assert!(picture.at(145.0, 100.0).3 > 200, "the ring is at 45");
    for x in [130.0, 138.0, 152.0, 160.0] {
        assert!(picture.at(x, 100.0).3 < 20, "and nowhere else, not at {x}");
    }
}

/// `notch` rounds what is between the points of a star: the corner fills with an
/// arc that touches both sides, and the points stay where they were.
#[test]
fn a_notch_fills_the_corner_between_two_points() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-shape readback");
        return;
    };
    let star = |notch: f32| {
        let mut frame = RenderFrame::new();
        frame.push_canvas_shape(CanvasShape {
            kind: byard_core::frame::CANVAS_SHAPE_NGON,
            params: [100.0, 100.0, 80.0, 0.0, 0.5, 0.0, 5.0, notch],
            fill_color: [1.0; 4],
            stroke_color: [0.0; 4],
            ..CanvasShape::default()
        });
        render(&device, &queue, &frame, 200.0, 200.0)
    };
    // The notch is 0.5 * 80 * cos(36°) = 32.4 from the centre, at 36°.
    let angle = 36.0_f32.to_radians();
    let past = [100.0 + angle.sin() * 35.0, 100.0 - angle.cos() * 35.0];
    let (sharp, round) = (star(0.0), star(12.0));
    assert!(
        sharp.at(past[0], past[1]).3 < 20,
        "a corner is empty past it"
    );
    assert!(round.at(past[0], past[1]).3 > 200, "an arc fills it");
    for picture in [&sharp, &round] {
        assert!(picture.at(100.0, 24.0).3 > 200, "the point is where it was");
        assert!(picture.at(100.0, 17.0).3 < 20);
    }
}

/// `halo` is light outside the outline, in the fill's colour, that fades with the
/// distance; the shape itself is drawn as it is without one.
#[test]
fn a_halo_fades_away_from_the_outline() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-shape readback");
        return;
    };
    let circle = |halo: f32| {
        let mut frame = RenderFrame::new();
        frame.push_canvas_shape(CanvasShape {
            kind: CANVAS_SHAPE_CIRCLE,
            params: [100.0, 100.0, 40.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            fill_color: [1.0; 4],
            stroke_color: [0.0; 4],
            halo,
            ..CanvasShape::default()
        });
        render(&device, &queue, &frame, 200.0, 200.0)
    };
    let (plain, lit) = (circle(0.0), circle(30.0));
    let across: Vec<u8> = [142.0, 150.0, 160.0, 195.0]
        .into_iter()
        .map(|x| lit.at(x, 100.0).3)
        .collect();
    assert!(
        across.windows(2).all(|w| w[0] > w[1]) && across[0] > 40 && across[3] < 3,
        "{across:?}"
    );
    assert!(plain.at(150.0, 100.0).3 < 3);
    assert_eq!(plain.at(100.0, 100.0), lit.at(100.0, 100.0));
}

/// A `gradient` ramps across the fill, from one side of the shape to the other.
#[test]
fn a_fill_ramps_across_the_shape() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-shape readback");
        return;
    };
    let mut frame = RenderFrame::new();
    frame.push_canvas_shape(CanvasShape {
        kind: CANVAS_SHAPE_CIRCLE,
        params: [100.0, 100.0, 60.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        fill_color: [1.0; 4],
        stroke_color: [0.0; 4],
        fill_gradient: Some(byard_core::frame::Gradient {
            kind: byard_core::frame::GradientKind::Linear,
            angle: 0.0,
            center: [0.5, 0.5],
            radius: 0.5,
            stops: byard_core::frame::Stops::even(&[
                [0.0, 0.0, 0.0, 1.0],
                [0.5, 0.5, 0.5, 1.0],
                [1.0; 4],
            ]),
            offset: 0.0,
        }),
        ..CanvasShape::default()
    });
    let picture = render(&device, &queue, &frame, 200.0, 200.0);
    let row = [50.0, 100.0, 150.0].map(|x| picture.at(x, 100.0).2);
    let column = [50.0, 100.0, 150.0].map(|y| picture.at(100.0, y).2);
    let rises = |v: [u8; 3]| v[0] < v[1] && v[1] < v[2];
    assert!(rises(row) || rises(column), "{row:?} {column:?}");
}

/// §S10: `morph` blends the *fields* of two members, and its phase **wraps**.
///
/// Three claims in one frame each, because they are the three ways the feature
/// can be wrong: an endpoint that is not the shape drawn alone, a midpoint that
/// is not between them, and a sweep that stalls on the last shape instead of
/// returning to the first (§Q9, the Material 3 loader is a loop).
#[test]
#[allow(clippy::many_single_char_names)]
fn a_morph_reaches_its_endpoints_blends_between_them_and_wraps() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-shape readback");
        return;
    };
    let (w, h) = (200.0_f32, 200.0_f32);
    // Deliberately two *different kinds*: a circle and a seven-pointed star.
    // §S9's whole claim is that field interpolation asks nothing of the shapes
    // being related.
    let member = |shape: CanvasShape| byard_core::frame::ShapeRecord::from_shape(&shape);
    let circle = CanvasShape {
        kind: CANVAS_SHAPE_CIRCLE,
        params: [100.0, 100.0, 60.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        fill_color: [1.0, 1.0, 1.0, 1.0],
        ..CanvasShape::default()
    };
    let star = CanvasShape {
        kind: byard_core::frame::CANVAS_SHAPE_NGON,
        params: [100.0, 100.0, 60.0, 4.0, 0.5, 0.0, 7.0, 0.0],
        fill_color: [1.0, 1.0, 1.0, 1.0],
        ..CanvasShape::default()
    };
    let at_phase = |phase: f32| {
        let mut frame = RenderFrame::new();
        frame.push_shape_group(
            CanvasShape {
                kind: CANVAS_SHAPE_RECT,
                params: [20.0, 20.0, 160.0, 160.0, 0.0, 0.0, 0.0, 0.0],
                fill_color: [1.0, 1.0, 1.0, 1.0],
                stroke_color: [0.0; 4],
                group_mode: byard_core::frame::GROUP_MORPH,
                group_param: phase,
                ..CanvasShape::default()
            },
            &[member(circle.clone()), member(star.clone())],
        );
        render(&device, &queue, &frame, w, h)
    };
    // The notch direction of the seven-pointed star, where the two shapes
    // differ most: the circle reaches 60, the star about 0.5·60·cos(π/7) ≈ 27.
    let notch = std::f32::consts::PI / 7.0;
    let dir = [notch.sin(), -notch.cos()];
    let reach = |rb: &Readback| {
        let mut t = 10.0_f32;
        while t < 90.0 {
            if rb.at(100.0 + dir[0] * t, 100.0 + dir[1] * t).3 < 128 {
                return t;
            }
            t += 0.25;
        }
        t
    };

    let circle_alone = {
        let mut frame = RenderFrame::new();
        frame.push_canvas_shape(circle.clone());
        reach(&render(&device, &queue, &frame, w, h))
    };
    let star_alone = {
        let mut frame = RenderFrame::new();
        frame.push_canvas_shape(star.clone());
        reach(&render(&device, &queue, &frame, w, h))
    };
    assert!(
        circle_alone > star_alone + 10.0,
        "the two members must differ where this test measures ({circle_alone} vs {star_alone})"
    );

    // t = 0 and t = 1 are the endpoint shapes drawn alone.
    let at0 = reach(&at_phase(0.0));
    let at1 = reach(&at_phase(1.0));
    assert!(
        (at0 - circle_alone).abs() < 1.0,
        "phase 0 must be the first member: {at0} vs {circle_alone}"
    );
    assert!(
        (at1 - star_alone).abs() < 1.0,
        "phase 1 must be the second member: {at1} vs {star_alone}"
    );
    // …and the midpoint is strictly between them, which a snap would not be.
    let mid = reach(&at_phase(0.5));
    assert!(
        mid > star_alone + 2.0 && mid < circle_alone - 2.0,
        "phase 0.5 must be between the two shapes, got {mid}"
    );

    // §Q9: the phase wraps at `count`, so sweeping 0 → 2 returns to the first
    // shape rather than stalling on the last.
    let wrapped = reach(&at_phase(2.0));
    assert!(
        (wrapped - at0).abs() < 1.0,
        "phase 2 of a 2-member group must be phase 0 again: {wrapped} vs {at0}"
    );
    // Halfway back is the mirror of halfway out.
    let back = reach(&at_phase(1.5));
    assert!(
        (back - mid).abs() < 2.0,
        "the return leg must blend the same way: {back} vs {mid}"
    );
    // A negative phase wraps too, an animation with a negative `from:` must
    // not fall off the front of the sequence.
    let negative = reach(&at_phase(-1.0));
    assert!(
        (negative - at1).abs() < 1.0,
        "phase -1 of a 2-member group is phase 1: {negative} vs {at1}"
    );
}

/// §S7–§S8: two circles that bridge as they approach, blending colour by the
/// same factor that produced the geometry.
///
/// Four claims, in the order they can go wrong:
///
/// 1. **`fuse: 0` is ungrouped.** A zero smoothing radius degenerates to a hard
///    union, which is exactly the two shapes drawn separately, pixel for pixel.
/// 2. **Far apart, nothing bridges.** Fusion is local; two circles at opposite
///    ends of a canvas must not grow a bar between them.
/// 3. **Close, they bridge.** The midpoint between two shapes that neither
///    touches becomes solid.
/// 4. **Colour crosses the bridge.** Differently-coloured members blend through
///    it, which is what makes fusion look deliberate rather than like
///    z-fighting.
#[test]
#[allow(clippy::many_single_char_names)]
fn fusion_bridges_nearby_shapes_and_carries_their_colours_across() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-shape readback");
        return;
    };
    let (w, h) = (240.0_f32, 120.0_f32);
    let disc = |cx: f32, fill: [f32; 4]| {
        byard_core::frame::ShapeRecord::from_shape(&CanvasShape {
            kind: CANVAS_SHAPE_CIRCLE,
            params: [cx, 60.0, 24.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            fill_color: fill,
            ..CanvasShape::default()
        })
    };
    let red = [1.0, 0.0, 0.0, 1.0];
    let blue = [0.0, 0.0, 1.0, 1.0];
    let fused = |left: f32, right: f32, k: f32| {
        let mut frame = RenderFrame::new();
        frame.push_shape_group(
            CanvasShape {
                kind: CANVAS_SHAPE_RECT,
                params: [0.0, 0.0, 240.0, 120.0, 0.0, 0.0, 0.0, 0.0],
                fill_color: red,
                stroke_color: [0.0; 4],
                group_mode: byard_core::frame::GROUP_FUSE,
                group_param: k,
                ..CanvasShape::default()
            },
            &[disc(left, red), disc(right, blue)],
        );
        render(&device, &queue, &frame, w, h)
    };

    // 1. `fuse: 0`, the gap between two separated circles stays empty.
    let unfused = fused(70.0, 170.0, 0.0);
    assert!(
        unfused.at(120.0, 60.0).3 < 20,
        "fuse: 0 must be the plain union, got alpha {}",
        unfused.at(120.0, 60.0).3
    );
    assert!(unfused.at(70.0, 60.0).3 > 200 && unfused.at(170.0, 60.0).3 > 200);

    // 2. The same generous `k`, but the shapes are far apart: still no bridge.
    //    Fusion is local, and a group that bridged across a whole canvas would
    //    be unusable.
    let distant = fused(40.0, 200.0, 32.0);
    assert!(
        distant.at(120.0, 60.0).3 < 20,
        "widely separated shapes must not fuse, got alpha {}",
        distant.at(120.0, 60.0).3
    );

    // 3. Brought within reach of a `k` that spans the gap, the midpoint fills
    //, although neither circle covers it: their edges are 12 px apart.
    let (left, right) = (90.0_f32, 150.0);
    let bridged = fused(left, right, 32.0);
    let mid = bridged.at(120.0, 60.0);
    assert!(
        mid.3 > 200,
        "shapes within the smoothing radius must bridge, got alpha {}",
        mid.3
    );
    // The same pair unfused leaves that point empty, so the bridge is the
    // fusion's doing and not the circles overlapping.
    assert!(
        fused(left, right, 0.0).at(120.0, 60.0).3 < 20,
        "the test point must be outside both circles"
    );

    // 4. …and the bridge carries the colour across. Red on the left, blue on
    //    the right, something between them in the middle.
    let (lb, _, lr, _) = bridged.at(left, 60.0);
    let (rb, _, rr, _) = bridged.at(right, 60.0);
    let (mb, _, mr, _) = mid;
    assert!(lr > 200 && lb < 60, "the left body stays red");
    assert!(rb > 200 && rr < 60, "the right body stays blue");
    assert!(
        i32::from(mr) < i32::from(lr) && i32::from(mb) > i32::from(lb),
        "the bridge must blend towards the far member (BGR mid = ({mb}, _, {mr}))"
    );
}

/// §S8: a fused stroke is the outline of the **union**, not a union of the
/// members' outlines.
///
/// The difference is the whole point: per-member strokes would draw the seams
/// through the interior of a body whose entire purpose is not to have any.
#[test]
#[allow(clippy::many_single_char_names)]
fn a_fused_stroke_outlines_the_union_and_not_its_members() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-shape readback");
        return;
    };
    let (w, h) = (240.0_f32, 120.0_f32);
    // Two circles that genuinely overlap, so each one's own outline would run
    // straight through the other's interior.
    let disc = |cx: f32| {
        byard_core::frame::ShapeRecord::from_shape(&CanvasShape {
            kind: CANVAS_SHAPE_CIRCLE,
            params: [cx, 60.0, 30.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            fill_color: [0.0; 4],
            stroke_color: [1.0, 1.0, 1.0, 1.0],
            stroke_width: 4.0,
            ..CanvasShape::default()
        })
    };
    let mut frame = RenderFrame::new();
    frame.push_shape_group(
        CanvasShape {
            kind: CANVAS_SHAPE_RECT,
            params: [0.0, 0.0, 240.0, 120.0, 0.0, 0.0, 0.0, 0.0],
            fill_color: [0.0; 4],
            stroke_color: [1.0, 1.0, 1.0, 1.0],
            stroke_width: 4.0,
            group_mode: byard_core::frame::GROUP_FUSE,
            group_param: 10.0,
            ..CanvasShape::default()
        },
        &[disc(100.0), disc(140.0)],
    );
    let rb = render(&device, &queue, &frame, w, h);

    // The outer boundary of the union is stroked.
    assert!(
        rb.at(100.0 - 30.0 + 1.0, 60.0).3 > 150,
        "the union's left edge must be stroked"
    );
    // The interior, where each member's own circle would have run, is not.
    // (140 − 30 = 110 is the right circle's left edge, deep inside the left
    // circle, which reaches 130.)
    let seam = rb.at(110.0, 60.0);
    assert!(
        seam.3 < 40,
        "a member's own outline must not run through the fused body, got alpha {}",
        seam.3
    );
    // …and neither is the centre.
    assert!(
        rb.at(120.0, 60.0).3 < 40,
        "the fused body is hollow, not seamed"
    );
}

/// §Q8: a morph's colour blends in **`OKLab`**, matching RFC-0025's keyframes and
/// RFC-0010's `bg`/`color` transitions.
///
/// The claim is testable because the two spaces disagree measurably: the
/// midpoint of red → blue is a different colour in `OKLab` than a component-wise
/// linear mix, and RFC-0031 §Q8's stated reason for choosing one is that a morph
/// blending in the other beside a `with` clause blending the same two colours
/// would disagree *visibly inside one frame*.
#[test]
#[allow(clippy::many_single_char_names)]
fn a_morphs_colour_blends_in_oklab_not_linearly() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-shape readback");
        return;
    };
    let (w, h) = (200.0_f32, 200.0_f32);
    let disc = |fill: [f32; 4]| CanvasShape {
        kind: CANVAS_SHAPE_CIRCLE,
        params: [100.0, 100.0, 60.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        fill_color: fill,
        stroke_color: [0.0; 4],
        ..CanvasShape::default()
    };
    let red = [1.0, 0.0, 0.0, 1.0];
    let blue = [0.0, 0.0, 1.0, 1.0];
    let mut frame = RenderFrame::new();
    frame.push_shape_group(
        CanvasShape {
            kind: CANVAS_SHAPE_RECT,
            params: [30.0, 30.0, 140.0, 140.0, 0.0, 0.0, 0.0, 0.0],
            fill_color: red,
            stroke_color: [0.0; 4],
            group_mode: byard_core::frame::GROUP_MORPH,
            group_param: 0.5,
            ..CanvasShape::default()
        },
        &[
            byard_core::frame::ShapeRecord::from_shape(&disc(red)),
            byard_core::frame::ShapeRecord::from_shape(&disc(blue)),
        ],
    );
    let rb = render(&device, &queue, &frame, w, h);
    let (b, g, r, a) = rb.at(100.0, 100.0);
    assert!(a > 200, "the blended disc must paint, got alpha {a}");

    // The two spaces give measurably different answers, which is what makes
    // this assertion mean anything. Halfway from red to blue:
    //   linear:  sRGB (188,   0, 188), equal channels, no green at all
    //   OKLab:   sRGB (140,  83, 162), darker, leaning blue, with real green
    // Green is the sharpest separator: a component-wise mix of pure red and
    // pure blue has *exactly* none.
    assert!(
        g > 50,
        "an OKLab blend of red→blue passes through a real purple; a linear mix \
         would have no green at all (BGR = ({b}, {g}, {r}))"
    );
    assert!(
        r < 170 && b < 190,
        "…and is darker than the linear midpoint's 188 (BGR = ({b}, {g}, {r}))"
    );
    assert!(
        i32::from(r) < i32::from(b),
        "…and leans towards the blue endpoint (BGR = ({b}, {g}, {r}))"
    );
}

/// A stroked circle paints its ring and leaves its interior untouched.
#[test]
#[allow(clippy::many_single_char_names)]
fn circle_stroke_paints_the_ring_and_not_the_interior() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-shape readback");
        return;
    };

    let (w, h) = (200.0_f32, 200.0_f32);
    let mut frame = RenderFrame::new();
    frame.push_canvas_shape(CanvasShape {
        kind: CANVAS_SHAPE_CIRCLE,
        params: [100.0, 100.0, 50.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        stroke_color: [1.0, 0.0, 0.0, 1.0],
        stroke_width: 8.0,
        ..CanvasShape::default()
    });
    let rb = render(&device, &queue, &frame, w, h);

    // On the ring (east point): strongly red.
    let (b, g, r, a) = rb.at(150.0, 100.0);
    assert!(a > 200, "ring pixel must be opaque, got alpha {a}");
    assert!(
        r > 200 && g < 60 && b < 60,
        "ring pixel must be red, got BGR=({b},{g},{r})"
    );
    // The centre is untouched (no fill).
    let (_, _, _, ca) = rb.at(100.0, 100.0);
    assert!(ca < 10, "unfilled interior must stay clear, got alpha {ca}");
    // Well outside the ring is untouched too.
    let (_, _, _, oa) = rb.at(10.0, 10.0);
    assert!(oa < 10, "outside pixel must stay clear, got alpha {oa}");
}

/// A 90° arc covers its swept quadrant and leaves the opposite one empty; a
/// filled rect covers its interior.
#[test]
#[allow(clippy::many_single_char_names)]
fn arc_sweep_and_rect_fill_cover_exactly_their_regions() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping canvas-shape readback");
        return;
    };

    let (w, h) = (200.0_f32, 200.0_f32);
    let mut frame = RenderFrame::new();
    // Quarter arc: 0°..90° sweeps the +X → +Y quadrant (screen-space
    // clockwise from east through south).
    frame.push_canvas_shape(CanvasShape {
        kind: CANVAS_SHAPE_ARC,
        params: [
            100.0,
            100.0,
            60.0,
            0.0,
            std::f32::consts::FRAC_PI_2,
            0.0,
            0.0,
            0.0,
        ],
        stroke_color: [0.0, 1.0, 0.0, 1.0],
        stroke_width: 10.0,
        cap: CANVAS_CAP_ROUND,
        ..CanvasShape::default()
    });
    // Filled blue rect in the top-left corner.
    frame.push_canvas_shape(CanvasShape {
        kind: CANVAS_SHAPE_RECT,
        params: [10.0, 10.0, 40.0, 30.0, 4.0, 0.0, 0.0, 0.0],
        fill_color: [0.0, 0.0, 1.0, 1.0],
        stroke_width: 0.0,
        ..CanvasShape::default()
    });
    let rb = render(&device, &queue, &frame, w, h);

    // 45° into the sweep: on the ring, green.
    let mid = 45f32.to_radians();
    let (b, g, r, a) = rb.at(100.0 + 60.0 * mid.cos(), 100.0 + 60.0 * mid.sin());
    assert!(
        a > 200 && g > 200 && r < 60 && b < 60,
        "in-sweep ring pixel must be green, got BGRA=({b},{g},{r},{a})"
    );
    // The un-swept west point of the same ring stays clear.
    let (_, _, _, wa) = rb.at(100.0 - 60.0, 100.0);
    assert!(
        wa < 10,
        "out-of-sweep ring pixel must stay clear, got alpha {wa}"
    );
    // Inside the filled rect: blue.
    let (fb, fg, fr, fa) = rb.at(30.0, 25.0);
    assert!(
        fa > 200 && fb > 200 && fr < 60 && fg < 60,
        "rect interior must be blue, got BGRA=({fb},{fg},{fr},{fa})"
    );
}

// ── RFC-0035 §"Canvas arc strokes": a ramp along the stroke ────────────────

/// A conic stroke on a full circle ramps with the *angle* and not with the
/// position in the box.
///
/// The two halves are what separate an angular ramp from a linear one, and
/// only asserting the first would pass with a linear gradient pointing the
/// same way: two points at different angles differ, and two points at the same
/// angle and different radii do not.
#[test]
#[allow(clippy::many_single_char_names)]
fn a_conic_stroke_ramps_with_the_angle_and_not_with_the_radius() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping conic stroke readback");
        return;
    };

    let (w, h) = (240.0_f32, 240.0_f32);
    let ring = |r: f32, width: f32| CanvasShape {
        kind: CANVAS_SHAPE_CIRCLE,
        params: [120.0, 120.0, r, 0.0, 0.0, 0.0, 0.0, 0.0],
        stroke_width: width,
        stroke_gradient: Some(byard_core::frame::Gradient {
            kind: byard_core::frame::GradientKind::Conic,
            angle: 0.0,
            center: [0.5, 0.5],
            radius: 0.5,
            stops: byard_core::frame::Stops::even(&[
                [1.0, 0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0, 1.0],
                [0.0, 0.0, 1.0, 1.0],
            ]),
            offset: 0.0,
        }),
        ..CanvasShape::default()
    };

    // Two concentric rings of the same gradient: the inner one exists purely
    // so "same angle, different radius" can be sampled without leaving the
    // stroke, which is where the only pixels are.
    let mut frame = RenderFrame::new();
    frame.push_canvas_shape(ring(90.0, 24.0));
    frame.push_canvas_shape(ring(50.0, 24.0));
    let rb = render(&device, &queue, &frame, w, h);

    // East (t ≈ 0, the `from` stop) and south (t ≈ 0.25, between `from` and
    // `mid`) on the outer ring.
    let east = rb.at(210.0, 120.0);
    let south = rb.at(120.0, 210.0);
    let west = rb.at(30.0, 120.0);
    for (name, p) in [("east", east), ("south", south), ("west", west)] {
        assert!(p.3 > 200, "{name} must be on the ring, got alpha {}", p.3);
    }
    assert_ne!(
        (east.0, east.1, east.2),
        (south.0, south.1, south.2),
        "two angles on one ring must differ: the ramp is not angular"
    );
    assert_ne!(
        (east.0, east.1, east.2),
        (west.0, west.1, west.2),
        "opposite sides of the sweep must differ"
    );

    // Same angle, different radius. A *linear* gradient of any direction
    // gives these two different colours; a conic gives them the same one.
    let outer_east = rb.at(210.0, 120.0);
    let inner_east = rb.at(170.0, 120.0);
    assert!(
        inner_east.3 > 200,
        "the inner ring must be painted at the sample point, got alpha {}",
        inner_east.3
    );
    let close = |a: u8, b: u8| i32::from(a).abs_diff(i32::from(b)) <= 6;
    assert!(
        close(outer_east.0, inner_east.0)
            && close(outer_east.1, inner_east.1)
            && close(outer_east.2, inner_east.2),
        "one angle at two radii must be one colour: outer {outer_east:?} vs \
         inner {inner_east:?}, which is a linear ramp wearing a conic's name"
    );
}

/// A conic on an **arc** spends its whole ramp on the arc's own sweep.
///
/// This is the difference between the shared conic and the arc's own, and it
/// is the reason the arc does not simply use the shared one: over a 180° arc,
/// the shared conic reaches `t = 0.5` at the arc's far end, so half the ramp
/// is spent behind the shape. The arc's version reaches the `to` stop where
/// the arc stops.
#[test]
#[allow(clippy::many_single_char_names)]
fn a_conic_on_an_arc_spans_the_arcs_own_sweep() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping arc conic readback");
        return;
    };

    let (w, h) = (240.0_f32, 240.0_f32);
    // A half-turn arc from due east, sweeping clockwise through south to west.
    let mut frame = RenderFrame::new();
    frame.push_canvas_shape(CanvasShape {
        kind: CANVAS_SHAPE_ARC,
        params: [120.0, 120.0, 90.0, 0.0, std::f32::consts::PI, 0.0, 0.0, 0.0],
        stroke_width: 24.0,
        stroke_gradient: Some(byard_core::frame::Gradient {
            kind: byard_core::frame::GradientKind::Conic,
            angle: 0.0,
            center: [0.5, 0.5],
            radius: 0.5,
            // Pure red at the arc's start, pure blue at its end, with the mid
            // stop halfway between so the ramp has no third colour to confuse
            // the reading.
            stops: byard_core::frame::Stops::even(&[
                [1.0, 0.0, 0.0, 1.0],
                [0.5, 0.0, 0.5, 1.0],
                [0.0, 0.0, 1.0, 1.0],
            ]),
            offset: 0.0,
        }),
        ..CanvasShape::default()
    });
    let rb = render(&device, &queue, &frame, w, h);

    let start = rb.at(210.0, 120.0); // due east, the arc's first end
    let end = rb.at(30.0, 120.0); // due west, the arc's last end
    assert!(start.3 > 200 && end.3 > 200, "both ends must be painted");
    // Red at the start.
    assert!(
        start.2 > 180 && start.0 < 80,
        "the arc must begin at its `from` stop, got BGR={:?}",
        (start.0, start.1, start.2)
    );
    // Blue at the end. Under a *shared* conic this point is t = 0.5, which is
    // the mid stop, and the assertion fails with a purple pixel.
    assert!(
        end.0 > 180 && end.2 < 80,
        "the arc must reach its `to` stop where the arc ends, got BGR={:?}: \
         a ramp measured over a full turn stops halfway",
        (end.0, end.1, end.2)
    );
}

/// A round cap on a conic arc takes the colour of the end it caps.
///
/// The cap reaches a little past the arc's first angle, where the angle wraps
/// to the far end of the turn. Measured as a position along the sweep, that
/// is "almost 1", so the start cap used to be painted with the `to` stop: a
/// gauge ramping green to red showed a red dot at its green end.
#[test]
fn a_round_cap_takes_the_colour_of_its_own_end() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping arc cap readback");
        return;
    };

    let (w, h) = (240.0_f32, 240.0_f32);
    let mut frame = RenderFrame::new();
    // A half turn from due east, clockwise through south to west, red to blue.
    frame.push_canvas_shape(CanvasShape {
        kind: CANVAS_SHAPE_ARC,
        params: [120.0, 120.0, 90.0, 0.0, std::f32::consts::PI, 0.0, 0.0, 0.0],
        stroke_width: 24.0,
        cap: byard_core::frame::CANVAS_CAP_ROUND,
        stroke_gradient: Some(byard_core::frame::Gradient {
            kind: byard_core::frame::GradientKind::Conic,
            angle: 0.0,
            center: [0.5, 0.5],
            radius: 0.5,
            stops: byard_core::frame::Stops::even(&[
                [1.0, 0.0, 0.0, 1.0],
                [0.5, 0.0, 0.5, 1.0],
                [0.0, 0.0, 1.0, 1.0],
            ]),
            offset: 0.0,
        }),
        ..CanvasShape::default()
    });
    let rb = render(&device, &queue, &frame, w, h);

    // Inside the start cap: just north of the east end, before the arc's
    // first angle. And inside the end cap: just north of the west end, past
    // its last angle.
    let start_cap = rb.at(212.0, 112.0);
    let end_cap = rb.at(28.0, 112.0);
    assert!(
        start_cap.3 > 200 && end_cap.3 > 200,
        "both caps must be painted"
    );
    assert!(
        start_cap.2 > 180 && start_cap.0 < 80,
        "the start cap must be the `from` colour, got BGR={:?}",
        (start_cap.0, start_cap.1, start_cap.2)
    );
    assert!(
        end_cap.0 > 180 && end_cap.2 < 80,
        "the end cap must be the `to` colour, got BGR={:?}",
        (end_cap.0, end_cap.1, end_cap.2)
    );
}
