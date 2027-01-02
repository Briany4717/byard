//! GPU readback proofs for the `Backdrop` blur pipeline (RFC-0023 §2).
//!
//! Renders synthetic frames of frosted-glass panes over known content and
//! reads pixels back, pinning down on a real device what the CPU-side tests
//! in `byard-compiler` cannot see: the pane genuinely softens a hard edge
//! behind it (the pass-split + copy + blur ran), the effect stays inside the
//! pane, `backdrop_tint` blends over the blurred sample, the rounded-corner
//! clip holds, and children emitted after the pane stay crisp above it.
//!
//! Skips cleanly when no GPU adapter is available.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use byard_core::BoxInstance;
use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{BLUR_QUALITY_AUTO, BackdropInstance, RenderFrame, Transform, Viewport};
use std::sync::Arc;

fn try_device() -> Option<(
    Arc<wgpu::Device>,
    Arc<wgpu::Queue>,
    bool,
    byard_test_gpu::Turn,
)> {
    let (device, queue, turn) = byard_test_gpu::device(byard_core::engine::device_limits)?;
    let (adapter, _same_turn) = byard_test_gpu::adapter()?;
    let info = adapter.get_info();
    // Microsoft's WARP (the DX12 software rasteriser) exhibits a readback
    // anomaly on the barrier-split pass sequence: pixels in *one* corner of a
    // discarded composite region come back as (0,0,0,0), an alpha-0 write
    // that is impossible through the pipeline's own ALPHA_BLENDING (out.a can
    // never drop below dst.a), while the three symmetric corners are correct.
    // Every hardware driver and lavapipe (Linux's software Vulkan) render it
    // correctly, so the corner-clip assertion is skipped on WARP only.
    let is_warp = info.backend == wgpu::Backend::Dx12
        && (info.device_type == wgpu::DeviceType::Cpu || info.name.contains("Basic Render"));
    Some((device, queue, is_warp, turn))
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

/// An encoder for a `logical_w` x `logical_h` target at the tests' 2x scale.
fn new_encoder(
    device: &Arc<wgpu::Device>,
    queue: &Arc<wgpu::Queue>,
    logical_w: f32,
    logical_h: f32,
) -> EncoderSubsystem {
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
    enc
}

/// Encodes `frame` into an off-screen target with a fresh encoder and reads
/// the whole thing back.
fn render(
    device: &Arc<wgpu::Device>,
    queue: &Arc<wgpu::Queue>,
    frame: &RenderFrame,
    logical_w: f32,
    logical_h: f32,
) -> Readback {
    let mut enc = new_encoder(device, queue, logical_w, logical_h);
    render_with(&mut enc, device, queue, frame, logical_w, logical_h)
}

/// Encodes `frame` with `enc`, which keeps whatever it cached from earlier
/// frames, and reads the target back.
fn render_with(
    enc: &mut EncoderSubsystem,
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

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("backdrop target"),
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
        label: Some("backdrop readback"),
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

/// A solid box helper.
fn solid(rect: [f32; 4], color: [f32; 4]) -> BoxInstance {
    BoxInstance {
        rect,
        color,
        radii: [0.0; 4],
        transform: Transform::IDENTITY,
        smooth: 0.0,
    }
}

/// A neutral glass pane (no tint, neutral saturation) over `rect`.
fn pane(rect: [f32; 4], radii: [f32; 4], blur: f32, tint: [f32; 4]) -> BackdropInstance {
    BackdropInstance {
        rect,
        radii,
        blur,
        refract: 0.0,
        tint,
        saturation: 1.0,
        quality: BLUR_QUALITY_AUTO,
        opacity: 1.0,
        transform: Transform::IDENTITY,
        depth: 0.0, // stamped by `push_backdrop`
        smooth: 0.0,
    }
}

/// The pane softens a hard black/white edge behind it while the same edge
/// stays crisp outside the pane, proof the pass split, region copy, and
/// blur actually ran and stayed inside the pane.
#[test]
fn the_pane_blurs_the_edge_behind_it_and_only_there() {
    let Some((device, queue, _is_warp, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping backdrop readback");
        return;
    };

    let (w, h) = (200.0_f32, 200.0_f32);
    let mut frame = RenderFrame::new();
    // A hard vertical edge at x = 100: black left half, white right half.
    frame.push_instance(solid([0.0, 0.0, 100.0, 200.0], [0.0, 0.0, 0.0, 1.0]));
    frame.push_instance(solid([100.0, 0.0, 100.0, 200.0], [1.0, 1.0, 1.0, 1.0]));
    // A square glass pane over the middle of the edge.
    frame.push_backdrop(pane([40.0, 40.0, 120.0, 120.0], [0.0; 4], 12.0, [0.0; 4]));
    let rb = render(&device, &queue, &frame, w, h);

    // Outside the pane (y = 20): the edge stays razor sharp.
    let (_, _, r_black, _) = rb.at(92.0, 20.0);
    let (_, _, r_white, _) = rb.at(108.0, 20.0);
    assert!(
        r_black < 15,
        "outside the pane, left of edge stays black: {r_black}"
    );
    assert!(
        r_white > 240,
        "outside the pane, right of edge stays white: {r_white}"
    );

    // Inside the pane (y = 100): the same offsets read intermediate, white
    // has bled left and black has bled right through the blur.
    let (_, _, in_black, _) = rb.at(92.0, 100.0);
    let (_, _, in_white, _) = rb.at(108.0, 100.0);
    assert!(
        in_black > 25,
        "inside the pane, the black side is lifted by bled white: {in_black}"
    );
    assert!(
        in_white < 240,
        "inside the pane, the white side is dimmed by bled black: {in_white}"
    );
    assert!(
        in_black < in_white,
        "the gradient still runs dark → light ({in_black} vs {in_white})"
    );
}

/// Thin things behind a wide blur are averaged and not skipped over: a grid of
/// lines one pixel wide becomes one flat grey, with no stripes in it.
#[test]
fn a_wide_blur_reads_every_pixel() {
    let Some((device, queue, _is_warp, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping backdrop readback");
        return;
    };
    let (w, h) = (240.0_f32, 240.0_f32);
    let mut frame = RenderFrame::new();
    frame.push_instance(solid([0.0, 0.0, w, h], [0.0, 0.0, 0.0, 1.0]));
    // One white pixel in five, which shares no factor with the powers of two
    // the picture is shrunk by.
    for i in 0..96_u8 {
        let x = f32::from(i) * 2.5;
        frame.push_instance(solid([x, 0.0, 0.5, h], [1.0; 4]));
    }
    frame.push_backdrop(pane([0.0, 0.0, w, h], [0.0; 4], 14.0, [0.0; 4]));
    let picture = render(&device, &queue, &frame, w, h);
    let row: Vec<u8> = (0..160_u8)
        .map(|i| picture.at(80.0 + f32::from(i) * 0.5, 120.0).2)
        .collect();
    let (low, high) = (row.iter().min().unwrap(), row.iter().max().unwrap());
    assert!(high - low <= 3, "stripes from {low} to {high}");
    assert!(*low > 20 && *high < 160, "neither black nor white: {low}");
}

/// `backdrop_tint` lightens the blurred sample, the rounded corner clips the
/// glass, and a child emitted after the pane stays crisp above it.
#[test]
fn tint_corner_clip_and_children_compose_over_the_glass() {
    let Some((device, queue, is_warp, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping backdrop readback");
        return;
    };

    let (w, h) = (200.0_f32, 200.0_f32);
    let mut frame = RenderFrame::new();
    // Uniform near-black backdrop content.
    frame.push_instance(solid([0.0, 0.0, 200.0, 200.0], [0.05, 0.05, 0.05, 1.0]));
    // A rounded, white-tinted pane; blurring a uniform field is identity, so
    // any brightening inside the shape is the tint's doing.
    frame.push_backdrop(pane(
        [40.0, 40.0, 120.0, 120.0],
        [30.0; 4],
        10.0,
        [1.0, 1.0, 1.0, 0.5],
    ));
    // A pure-blue child quad above the glass.
    frame.push_instance(solid([90.0, 90.0, 20.0, 20.0], [0.0, 0.0, 1.0, 1.0]));
    let rb = render(&device, &queue, &frame, w, h);

    // Inside the shape (but off the child): visibly lightened by the tint.
    let (_, _, tint_r, _) = rb.at(60.0, 100.0);
    let (_, _, bare_r, _) = rb.at(20.0, 100.0);
    assert!(
        i32::from(tint_r) > i32::from(bare_r) + 60,
        "the tint must lighten the pane: inside r={tint_r} vs outside r={bare_r}"
    );

    // Just inside the square corner but outside the 30px round: the glass
    // clips to the border radius, so the pixel reads as the *bare*
    // background, compare against the outside sample rather than an
    // absolute (0.05 linear encodes to ~63/255 in sRGB, not "near zero").
    // On failure, dump enough neighbourhood to see *what* was written: all
    // four rounded corners (BGRA, alpha included, an exact 0 smells like a
    // cleared/NaN write, a bright value like a failed clip) and an r-channel
    // grid marching diagonally out of the top-left corner arc.
    let (_, _, corner_r, _) = rb.at(44.0, 44.0);
    if is_warp {
        // See `try_device`: WARP zeroes one discarded corner of the split-pass
        // sequence in a way its own blend state cannot produce; every real
        // driver (and lavapipe) clips correctly, so only this sub-assertion
        // is skipped there, the tint and child checks above/below still run.
        eprintln!("WARP adapter, skipping the corner-clip sub-assertion");
    } else if (i32::from(corner_r) - i32::from(bare_r)).abs() > 8 {
        let grid: Vec<String> = (0..8u8)
            .map(|i| {
                let p = 40.0 + 2.0 * f32::from(i);
                format!("({p},{p})r={}", rb.at(p, p).2)
            })
            .collect();
        panic!(
            "the rounded corner must clip the glass to the bare background: \
             corner r={corner_r} vs bare r={bare_r}\n\
             corners BGRA: tl={:?} tr={:?} bl={:?} br={:?}\n\
             inside-shape BGRA at (60,100): {:?}; bare at (20,100): {:?}\n\
             diagonal r out of the tl corner: {}",
            rb.at(44.0, 44.0),
            rb.at(156.0, 44.0),
            rb.at(44.0, 156.0),
            rb.at(156.0, 156.0),
            rb.at(60.0, 100.0),
            rb.at(20.0, 100.0),
            grid.join(" ")
        );
    }

    // The child stays pure blue above the glass (no tint wash over it).
    let (cb, cg, cr, _) = rb.at(100.0, 100.0);
    assert!(
        cb > 200 && cr < 60 && cg < 60,
        "the child must stay crisp above the glass, got BGR=({cb},{cg},{cr})"
    );
}

/// One frame of the cache test: `extra` filler boxes under a pane at `rect`.
///
/// The filler is staged before the pane, so adding or removing some moves where
/// in the instance arena the pane's blur parameters sit without changing the
/// pane itself.
fn cache_scene(extra: usize, rect: [f32; 4]) -> RenderFrame {
    let mut frame = RenderFrame::new();
    frame.push_instance(solid([0.0, 0.0, 100.0, 200.0], [0.0, 0.0, 0.0, 1.0]));
    frame.push_instance(solid([100.0, 0.0, 100.0, 200.0], [1.0, 1.0, 1.0, 1.0]));
    for i in 0..extra {
        let x = (i % 40) as f32 * 5.0;
        let y = 180.0 + (i / 40 % 4) as f32 * 5.0;
        frame.push_instance(solid([x, y, 4.0, 4.0], [0.9, 0.2, 0.1, 1.0]));
    }
    frame.push_backdrop(pane(rect, [8.0; 4], 10.0, [0.1, 0.1, 0.3, 0.2]));
    frame
}

/// A frosted pane drawn for many frames on one encoder looks exactly like the
/// same frames drawn by a fresh encoder each time, and the encoder stops
/// creating bind groups once the pane is steady.
///
/// The sequence is the awkward part: it moves the pane, moves where its
/// parameters sit in the arena, resizes it (new scratch textures) and grows the
/// arena past its starting size (a new buffer), the four events that can make
/// a cached bind group stale. Pixels catch a bind group that is stale and
/// wrong; the counter catches one that is rebuilt for nothing.
#[test]
fn a_cached_pane_renders_like_a_fresh_one_and_stops_creating_bind_groups() {
    let Some((device, queue, _is_warp, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping backdrop readback");
        return;
    };
    let (w, h) = (200.0_f32, 200.0_f32);
    let mut cached = new_encoder(&device, &queue, w, h);

    let base = [40.0, 40.0, 120.0, 100.0];
    // (what, extra boxes, pane rect, whether it may create bind groups)
    let sequence: &[(&str, usize, [f32; 4], bool)] = &[
        ("first frame", 0, base, true),
        ("same again", 0, base, false),
        ("same again", 0, base, false),
        ("parameters move in the arena", 7, base, false),
        ("and back", 0, base, false),
        (
            "pane moves, same size",
            3,
            [52.0, 60.0, 120.0, 100.0],
            false,
        ),
        ("pane resized", 3, [52.0, 60.0, 90.0, 110.0], true),
        ("resized again, steady", 3, [52.0, 60.0, 90.0, 110.0], false),
        ("pane back to its first size", 3, base, true),
        // 2,500 filler boxes are far past the arena's 64 KiB start.
        ("the arena grows", 2_500, base, true),
        ("steady on the larger arena", 2_500, base, false),
        ("shrinks back, still the larger arena", 5, base, false),
    ];

    let mut previous = cached.backdrop_bind_groups_created();
    let mut rebuilt_total = 0;
    for (what, extra, rect, may_create) in sequence {
        let frame = cache_scene(*extra, *rect);
        let got = render_with(&mut cached, &device, &queue, &frame, w, h);
        let want = render(&device, &queue, &frame, w, h);
        assert_eq!(
            got.data, want.data,
            "{what}: the cached encoder drew different pixels from a fresh one"
        );

        let now = cached.backdrop_bind_groups_created();
        if *may_create {
            rebuilt_total += now - previous;
        } else {
            assert_eq!(
                now,
                previous,
                "{what}: a steady frame created {} bind group(s)",
                now - previous
            );
        }
        previous = now;
    }
    // Not vacuous: the events that should rebuild did (first frame creates the
    // composite and the two blur groups; each resize and the growth again).
    assert!(
        rebuilt_total >= 3 + 3 + 3 + 2,
        "only {rebuilt_total} bind groups were ever created"
    );
    eprintln!(
        "backdrop bind groups created over {} frames: {previous}",
        sequence.len()
    );
}

/// The edge of glass that refracts shows what is further in, by what it was told
/// at the very edge and nothing past twice that, with the picture as sharp as the
/// scene when there is no blur.
#[test]
fn the_edge_shows_what_is_further_in() {
    let Some((device, queue, _is_warp, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping backdrop readback");
        return;
    };
    let (w, h) = (200.0_f32, 200.0_f32);
    // A ramp: each logical pixel across is two steps brighter than the last.
    let scene = |turn: f32| {
        let mut frame = RenderFrame::new();
        for x in 0..100_u8 {
            let level = f32::from(x) * 2.0 / 255.0;
            frame.push_instance(solid(
                [f32::from(x) * 2.0, 0.0, 2.0, h],
                [level, level, level, 1.0],
            ));
        }
        let mut glass = pane([40.0, 40.0, 120.0, 120.0], [0.0; 4], 0.0, [0.0; 4]);
        glass.refract = 20.0;
        glass.transform = Transform {
            rotate: turn,
            origin: [100.0, 100.0],
            ..Transform::IDENTITY
        };
        frame.push_backdrop(glass);
        render(&device, &queue, &frame, w, h)
    };
    let bare = {
        let mut frame = RenderFrame::new();
        for x in 0..100_u8 {
            let level = f32::from(x) * 2.0 / 255.0;
            frame.push_instance(solid(
                [f32::from(x) * 2.0, 0.0, 2.0, h],
                [level, level, level, 1.0],
            ));
        }
        render(&device, &queue, &frame, w, h)
    };
    // Turned a quarter the pane is the same square, and so is what it shows.
    for turn in [0.0, std::f32::consts::FRAC_PI_2] {
        let glass = scene(turn);
        let shows = |x: f32, from: f32| {
            let (seen, there) = (glass.at(x, 100.0).2, bare.at(from, 100.0).2);
            assert!(
                seen.abs_diff(there) <= 3,
                "at {x}, turned {turn}: {seen} and not {there}, as at {from}"
            );
        };
        // At 1 from the edge: 1 + 20 * (1 - 1/40)^2 in.
        shows(41.0, 60.0);
        shows(50.0, 50.0 + 20.0 * 0.75 * 0.75);
        shows(150.0, 150.0 - 20.0 * 0.75 * 0.75);
        // Past the rim and out of the pane it is what is there.
        shows(85.0, 85.0);
        shows(100.0, 100.0);
        shows(36.0, 36.0);
    }
}
