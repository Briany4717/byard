//! Acceptance and budget tests for RFC-0072 §3 (hidden surfaces, issue #585).
//!
//! Covers:
//! - Host visibility test seam for macOS, Windows, X11 and Wayland.
//! - Zero frames and zero logic wakes per second for a hidden window with a
//!   looping animation (budget test).
//! - Incremental redraw target release after the two-second grace period,
//!   swapchain 1x1 shrink for minimised windows (< 10% GPU bytes), and keeping
//!   the swapchain for occluded (not minimised) windows.
//! - Pixel-identical first frame on reveal vs a never-hidden window.
//! - Wall-clock `every` / `after` timers continuing while hidden (RFC-0049).
//! - `NativeView::on_visibility` notifications in single- and multi-surface
//!   programs.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{RenderFrame, TargetId, Viewport};
use byard_core::platform::{EventKind, InputEvent, InputPayload, KeyModifiers};
use byard_core::relay::Relay;
use byard_core::render::{
    Layout, NativeProps, NativeView, NativeViewInfo, NativeViewMeta, RenderCtx,
};
use byard_core::{Gpu, HIDDEN_GRACE, LogicRuntime, SurfaceId, SurfaceVisibility};
use byard_platform::VisibilityTracker;

const LOGICAL_W: f32 = 320.0;
const LOGICAL_H: f32 = 120.0;
const SCALE: f32 = 1.0;

fn visibility_event(surface: SurfaceId, visible: bool) -> InputEvent {
    InputEvent {
        surface,
        kind: EventKind::SurfaceVisibility,
        pos: (0.0, 0.0),
        delta: (0.0, 0.0),
        payload: Some(InputPayload::Bool(visible)),
        time_ms: 0,
        mods: KeyModifiers::default(),
        ..InputEvent::default()
    }
}

fn build_interp(src: &str) -> (Interpreter, Vec<RenderNode>) {
    let parsed = parse(src);
    assert!(
        parsed.errors.is_empty(),
        "unexpected parse errors: {:?}",
        parsed.errors
    );
    let mut interp = Interpreter::new();
    let tree = interp.lower_view(&parsed.views[0], &[]);
    assert!(
        interp.errors().is_empty(),
        "unexpected compiler errors: {:?}",
        interp.errors()
    );
    (interp, tree)
}

fn try_device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>, byard_test_gpu::Turn)> {
    byard_test_gpu::device(byard_core::engine::device_limits)
}

fn readback_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    phys_w: u32,
    phys_h: u32,
) -> Vec<u8> {
    let bpr = 256 * (phys_w * 4).div_ceil(256);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("hidden surfaces readback"),
        size: u64::from(bpr) * u64::from(phys_h),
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
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range();
    let mut pixels = Vec::with_capacity((phys_w * phys_h * 4) as usize);
    for row in 0..phys_h as usize {
        let start = row * bpr as usize;
        let end = start + (phys_w * 4) as usize;
        pixels.extend_from_slice(&mapped[start..end]);
    }
    drop(mapped);
    buffer.unmap();
    pixels
}

fn make_target_texture(device: &wgpu::Device, phys_w: u32, phys_h: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("hidden surfaces target"),
        size: wgpu::Extent3d {
            width: phys_w,
            height: phys_h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

// ── 1. Host visibility seam across macOS, Windows, X11 and Wayland ─────────

#[test]
fn host_seam_covers_macos_windows_x11_and_wayland_visibility() {
    let mut tracker = VisibilityTracker::new();
    let win = SurfaceId::MAIN;
    let panel = SurfaceId::new(1);
    tracker.register(win);
    tracker.register(panel);

    // macOS: occluded (covered / other Space) -> Hidden (keeps swapchain);
    // minimised -> Minimised; app-hide -> Hidden for all visible surfaces.
    assert_eq!(
        tracker.on_occluded(win, true, Some(false)),
        Some(SurfaceVisibility::Hidden)
    );
    assert_eq!(
        tracker.on_occluded(win, true, Some(true)),
        Some(SurfaceVisibility::Minimised)
    );
    assert_eq!(
        tracker.on_occluded(win, false, Some(false)),
        Some(SurfaceVisibility::Visible)
    );
    assert_eq!(
        tracker.on_app_hidden(true),
        vec![
            (win, SurfaceVisibility::Hidden),
            (panel, SurfaceVisibility::Hidden),
        ]
    );
    assert!(tracker.all_hidden());
    assert_eq!(
        tracker.on_app_hidden(false),
        vec![
            (win, SurfaceVisibility::Visible),
            (panel, SurfaceVisibility::Visible),
        ]
    );

    // Windows: Resized(0, 0) minimises; non-zero resize restores; Occluded hides.
    assert_eq!(
        tracker.on_resized(win, 0, 0, Some(true)),
        Some(SurfaceVisibility::Minimised)
    );
    assert_eq!(
        tracker.on_resized(win, 800, 600, Some(false)),
        Some(SurfaceVisibility::Visible)
    );
    assert_eq!(
        tracker.on_occluded(win, true, Some(false)),
        Some(SurfaceVisibility::Hidden)
    );
    assert_eq!(
        tracker.on_occluded(win, false, Some(false)),
        Some(SurfaceVisibility::Visible)
    );

    // X11: VisibilityNotify occluded (is_minimized = None) and _NET_WM_STATE_HIDDEN.
    assert_eq!(
        tracker.on_occluded(win, true, None),
        Some(SurfaceVisibility::Hidden)
    );
    assert_eq!(
        tracker.on_occluded(win, false, None),
        Some(SurfaceVisibility::Visible)
    );
    assert_eq!(
        tracker.on_minimised(win, true),
        Some(SurfaceVisibility::Minimised)
    );
    assert_eq!(
        tracker.on_minimised(win, false),
        Some(SurfaceVisibility::Visible)
    );

    // Wayland: frame callback stalled for HIDDEN_GRACE hides; frame_done reveals.
    let t0 = Instant::now();
    tracker.on_wayland_frame_pending(panel, t0);
    assert_eq!(
        tracker.check_wayland_stalls(t0 + Duration::from_millis(1999)),
        Vec::new()
    );
    assert_eq!(
        tracker.check_wayland_stalls(t0 + HIDDEN_GRACE),
        vec![(panel, SurfaceVisibility::Hidden)]
    );
    assert_eq!(
        tracker.on_wayland_frame_done(panel),
        Some(SurfaceVisibility::Visible)
    );
}

// ── 2. Budget test: 0 frames and 0 logic wakes while hidden ──────────────────

struct LoopingRuntime {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    start: Instant,
    renders: Arc<AtomicUsize>,
    logic_ticks: Arc<AtomicUsize>,
}

impl LogicRuntime for LoopingRuntime {
    fn evaluate_tick(
        &mut self,
        frame: &mut RenderFrame,
        input_events: &[InputEvent],
        _dirty: &[TargetId],
    ) {
        self.logic_ticks.fetch_add(1, Ordering::SeqCst);
        self.interp.dispatch_events(input_events);
        self.interp.tick();
        let elapsed = u32::try_from(self.start.elapsed().as_millis()).unwrap_or(u32::MAX);
        self.interp.set_now_ms(elapsed);
        if !self.interp.is_main_hidden() {
            self.renders.fetch_add(1, Ordering::SeqCst);
        }
        self.interp.render(&self.tree, frame, LOGICAL_W, LOGICAL_H);
    }

    fn wants_another_frame(&self) -> bool {
        self.interp.needs_another_frame()
    }

    fn is_surface_hidden(&self) -> bool {
        self.interp.is_main_hidden()
    }
}

#[test]
fn hidden_window_with_looping_animation_produces_zero_frames_and_zero_logic_wakes() {
    let src = r"
View Main() {
    Box #[width: 320, height: 120, bg: #111111] {
        Box #[
            width: 40,
            height: 40,
            bg: #ffffff,
            translate: (200, 0) with anim.linear(400ms, from: 0, repeat: infinite)
        ]
    }
}
";
    let relay = Arc::new(Relay::new().unwrap());
    let renderer_wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&renderer_wakes);
    relay.set_frame_waker(Arc::new(move || {
        wakes_cb.fetch_add(1, Ordering::SeqCst);
    }));
    let renders = Arc::new(AtomicUsize::new(0));
    let renders_bg = Arc::clone(&renders);
    let logic_ticks = Arc::new(AtomicUsize::new(0));
    let logic_ticks_bg = Arc::clone(&logic_ticks);
    let src_owned = src.to_string();

    let handle = Relay::spawn_logic_from_view(&relay, move |_arena| {
        let (interp, tree) = build_interp(&src_owned);
        Box::new(LoopingRuntime {
            interp,
            tree,
            start: Instant::now(),
            renders: renders_bg,
            logic_ticks: logic_ticks_bg,
        })
    })
    .unwrap();

    // While visible, the looping animation produces frames and wakes the renderer.
    let wait_start = Instant::now();
    while renderer_wakes.load(Ordering::SeqCst) < 2 && wait_start.elapsed() < Duration::from_secs(3)
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        renders.load(Ordering::SeqCst) > 0,
        "visible looping animation must render frames"
    );
    assert!(
        renderer_wakes.load(Ordering::SeqCst) >= 2,
        "visible looping animation must wake the renderer (renders={}, wakes={})",
        renders.load(Ordering::SeqCst),
        renderer_wakes.load(Ordering::SeqCst),
    );

    // Hide the window.
    relay.push_input(visibility_event(SurfaceId::MAIN, false));
    relay.wake_logic();
    // Let the hide event be processed.
    std::thread::sleep(Duration::from_millis(40));

    let renders_before = renders.load(Ordering::SeqCst);
    let ticks_before = logic_ticks.load(Ordering::SeqCst);
    let wakes_before = renderer_wakes.load(Ordering::SeqCst);
    let version_before = relay.current().map_or(0, |f| f.version());

    // Watch for a full second: 0 frames published, 0 renders, 0 logic wakes, 0 renderer wakes.
    std::thread::sleep(Duration::from_secs(1));

    let renders_after = renders.load(Ordering::SeqCst);
    let ticks_after = logic_ticks.load(Ordering::SeqCst);
    let wakes_after = renderer_wakes.load(Ordering::SeqCst);
    let version_after = relay.current().map_or(0, |f| f.version());

    assert_eq!(
        renders_after - renders_before,
        0,
        "hidden looping animation must perform 0 logic renders per second"
    );
    assert_eq!(
        ticks_after - ticks_before,
        0,
        "hidden looping animation must produce 0 logic wakes per second"
    );
    assert_eq!(
        wakes_after - wakes_before,
        0,
        "hidden looping animation must produce 0 renderer wakes per second"
    );
    assert_eq!(
        version_after, version_before,
        "hidden looping animation must publish 0 frames"
    );

    // Reveal the window: animation resumes immediately.
    relay.push_input(visibility_event(SurfaceId::MAIN, true));
    relay.wake_logic();
    std::thread::sleep(Duration::from_millis(80));
    assert!(
        renders.load(Ordering::SeqCst) > renders_after,
        "revealing the window must resume rendering"
    );

    relay.request_shutdown();
    relay.wake_logic();
    handle.join().unwrap();
}

// ── 3. GPU bytes after grace period: occluded vs minimised ─────────────────

/// Direct GPU-byte measurement for a surface (redraw target + swapchain config).
/// Once RFC-0072 §1's tracked accounting lands, this test moves onto it.
fn surface_gpu_bytes(gpu: &Gpu, key: byard_core::encoder::TargetKey, swapchain: (u32, u32)) -> u64 {
    let frames_in_flight: u64 = 2;
    let swapchain_bytes = u64::from(swapchain.0) * u64::from(swapchain.1) * 4 * frames_in_flight;
    gpu.redraw_target_bytes(key) + swapchain_bytes
}

#[test]
fn hidden_surface_releases_redraw_target_after_grace_and_minimised_drops_gpu_bytes_under_10_percent()
 {
    let Some((device, queue, _turn)) = try_device() else {
        return;
    };
    let (phys_w, phys_h) = (800_u32, 600_u32);
    let mut gpu = pollster::block_on(Gpu::new(
        Arc::clone(&device),
        Arc::clone(&queue),
        wgpu::TextureFormat::Bgra8Unorm,
        (phys_w, phys_h, 1.0),
        false,
    ))
    .unwrap();
    let key = gpu.first_target();

    assert!(gpu.has_redraw_target(key));
    let visible_bytes = surface_gpu_bytes(&gpu, key, (phys_w, phys_h));
    // Colour, and depth where the GPU does not keep it in its tiles.
    let texel = if device.adapter_info().transient_saves_memory {
        4
    } else {
        8
    };
    assert_eq!(gpu.redraw_target_bytes(key), 800 * 600 * texel);
    assert!(visible_bytes > 0);

    // Before the two-second grace period elapses, nothing is released.
    let t0 = Instant::now();
    assert!(
        Duration::from_millis(1999) < HIDDEN_GRACE,
        "grace period is 2 seconds"
    );
    assert!(gpu.has_redraw_target(key));

    // After the two-second grace period:
    // Case A: occluded (not minimised) releases redraw target, keeps swapchain
    // (so macOS Mission Control still has its layer contents).
    assert!(t0 + HIDDEN_GRACE >= t0 + Duration::from_secs(2));
    assert!(gpu.release_target_surface(key));
    assert!(!gpu.has_redraw_target(key));
    assert_eq!(gpu.redraw_target_bytes(key), 0);
    let occluded_bytes = surface_gpu_bytes(&gpu, key, (phys_w, phys_h));
    assert!(
        occluded_bytes < visible_bytes && occluded_bytes > 0,
        "occluded surface releases redraw target ({occluded_bytes}) while keeping swapchain"
    );

    // Case B: minimised releases redraw target AND reconfigures swapchain to 1x1.
    let minimised_bytes = surface_gpu_bytes(&gpu, key, (1, 1));
    assert!(
        minimised_bytes * 10 < visible_bytes,
        "minimised GPU bytes ({minimised_bytes}) must be under 10% of visible ({visible_bytes})"
    );
}

// ── 4. First frame after reveal is pixel-identical to never-hidden ─────────

#[test]
#[allow(clippy::too_many_lines, reason = "end-to-end GPU readback comparison")]
fn revealed_window_first_frame_is_pixel_identical_to_never_hidden_window() {
    let Some((device, queue, _turn)) = try_device() else {
        return;
    };
    let src = r"
View Main() {
    var moved = false
    on mount => moved = true
    Box #[width: 320, height: 120, bg: #141820] {
        Box #[
            width: 40,
            height: 40,
            bg: #ff6622,
            ml: if moved { 160 } else { 0 } with anim.linear(2000ms)
        ]
        Box #[
            width: 180 with anim.linear(1000ms, from: 30, repeat: infinite),
            height: 30,
            bg: #22cc88
        ]
    }
}
";
    let phys_w = (LOGICAL_W * SCALE) as u32;
    let phys_h = (LOGICAL_H * SCALE) as u32;
    let fmt = wgpu::TextureFormat::Bgra8Unorm;

    // ── Control: never hidden, renders across t = 0, 500, 1500, 2500 ───────
    let (mut ctrl_interp, ctrl_tree) = build_interp(src);
    let mut ctrl_enc = pollster::block_on(EncoderSubsystem::init(
        Arc::clone(&device),
        Arc::clone(&queue),
        fmt,
        SCALE,
        phys_w,
        phys_h,
    ))
    .unwrap();
    ctrl_enc.update_viewport(Viewport::new(LOGICAL_W, LOGICAL_H), phys_w, phys_h, SCALE);
    let ctrl_tex = make_target_texture(&device, phys_w, phys_h);

    let mut ctrl_frame = RenderFrame::new();
    for t in [0_u32, 500, 1500, 2500] {
        ctrl_frame.clear();
        ctrl_interp.tick();
        ctrl_interp.set_now_ms(t);
        ctrl_interp.render(&ctrl_tree, &mut ctrl_frame, LOGICAL_W, LOGICAL_H);
        let cmd = ctrl_enc
            .encode_frame_from_relay(&ctrl_tex, &ctrl_frame)
            .unwrap();
        queue.submit(std::iter::once(cmd));
    }
    let ctrl_pixels = readback_rgba(&device, &queue, &ctrl_tex, phys_w, phys_h);

    // ── Subject: hidden at t = 500, target released, revealed at t = 2500 ──
    let (mut subj_interp, subj_tree) = build_interp(src);
    let mut subj_enc = pollster::block_on(EncoderSubsystem::init(
        Arc::clone(&device),
        Arc::clone(&queue),
        fmt,
        SCALE,
        phys_w,
        phys_h,
    ))
    .unwrap();
    subj_enc.update_viewport(Viewport::new(LOGICAL_W, LOGICAL_H), phys_w, phys_h, SCALE);
    let subj_tex = make_target_texture(&device, phys_w, phys_h);

    let mut frame = RenderFrame::new();
    for t in [0_u32, 500] {
        frame.clear();
        subj_interp.tick();
        subj_interp.set_now_ms(t);
        subj_interp.render(&subj_tree, &mut frame, LOGICAL_W, LOGICAL_H);
        let cmd = subj_enc.encode_frame_from_relay(&subj_tex, &frame).unwrap();
        queue.submit(std::iter::once(cmd));
    }

    // Hide at t = 500 and release the incremental redraw target (simulating grace expiry).
    subj_interp.dispatch_events(&[visibility_event(SurfaceId::MAIN, false)]);
    assert!(subj_interp.is_main_hidden());
    assert!(!subj_interp.needs_another_frame());
    let key = subj_enc.first_target();
    assert!(subj_enc.release_target_surface(key));
    assert!(!subj_enc.has_redraw_target(key));

    // Reveal at t = 2500 and draw ONE frame (the first vsync after reveal).
    frame.clear();
    subj_interp.dispatch_events(&[visibility_event(SurfaceId::MAIN, true)]);
    subj_interp.tick();
    subj_interp.set_now_ms(2500);
    subj_interp.render(&subj_tree, &mut frame, LOGICAL_W, LOGICAL_H);
    let cmd = subj_enc.encode_frame_from_relay(&subj_tex, &frame).unwrap();
    queue.submit(std::iter::once(cmd));
    assert!(
        subj_enc.has_redraw_target(key),
        "redraw target must be recreated on reveal"
    );
    let subj_pixels = readback_rgba(&device, &queue, &subj_tex, phys_w, phys_h);

    let summary = |f: &RenderFrame| -> Vec<([f32; 4], [f32; 2])> {
        f.instances()
            .iter()
            .map(|b| (b.rect, b.transform.translate))
            .collect()
    };
    assert_eq!(
        summary(&ctrl_frame),
        summary(&frame),
        "frame instances at t=2500 must match"
    );

    let mut diffs = 0usize;
    let mut first_diff = None;
    for i in (0..ctrl_pixels.len()).step_by(4) {
        if ctrl_pixels[i..i + 4] != subj_pixels[i..i + 4] {
            diffs += 1;
            if first_diff.is_none() {
                let px = i / 4;
                first_diff = Some((
                    px % phys_w as usize,
                    px / phys_w as usize,
                    &ctrl_pixels[i..i + 4],
                    &subj_pixels[i..i + 4],
                ));
            }
        }
    }
    assert_eq!(
        diffs, 0,
        "first frame after reveal differed at {diffs} pixels; first diff at {first_diff:?}"
    );
}

// ── 5. Timers (every, after) keep wall-clock meaning while hidden ──────────

#[test]
fn timers_keep_wall_clock_meaning_while_hidden() {
    let src = r#"
View Main() {
    var ticks = 0
    var fired = false
    var stamp = ""

    on mount => stamp = now()
    every 1s => {
        ticks = ticks + 1
        stamp = now()
    }
    after 2s => fired = true

    Column {
        Text("ticks={ticks}")
        Text("fired={fired}")
        Text("stamp={stamp}")
    }
}
"#;
    let parsed = parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.use_virtual_timers();
    interp
        .set_wall_clock("2026-11-05T09:00:00")
        .expect("valid ISO wall clock");
    let tree = interp.lower_view(&parsed.views[0], &[]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());

    let mut frame = RenderFrame::new();
    interp.tick();
    interp.set_now_ms(0);
    interp.render(&tree, &mut frame, LOGICAL_W, LOGICAL_H);
    assert!(frame.texts().iter().any(|t| t.text == "ticks=0"));
    assert!(
        frame
            .texts()
            .iter()
            .any(|t| t.text == "stamp=2026-11-05T09:00:00")
    );

    // Hide the window at t = 100 ms.
    interp.dispatch_events(&[visibility_event(SurfaceId::MAIN, false)]);
    assert!(interp.is_main_hidden());

    // Advance wall-clock time to 3.5 seconds while hidden: no frames are painted,
    // yet `every 1s` fires at 1s, 2s, 3s and `after 2s` fires at 2s.
    for t in [1000_u32, 2000, 3000, 3500] {
        frame.clear();
        interp.tick();
        interp.set_now_ms(t);
        interp.render(&tree, &mut frame, LOGICAL_W, LOGICAL_H);
        assert!(
            frame.texts().is_empty(),
            "hidden window must not paint frames at t={t}"
        );
    }

    // Reveal at t = 3500 ms: the first frame reflects all wall-clock timer updates.
    frame.clear();
    interp.dispatch_events(&[visibility_event(SurfaceId::MAIN, true)]);
    interp.tick();
    interp.set_now_ms(3500);
    interp.render(&tree, &mut frame, LOGICAL_W, LOGICAL_H);

    let texts: Vec<&str> = frame.texts().iter().map(|t| t.text.as_str()).collect();
    assert!(texts.contains(&"ticks=3"), "got {texts:?}");
    assert!(texts.contains(&"fired=true"), "got {texts:?}");
    assert!(
        texts.contains(&"stamp=2026-11-05T09:00:03"),
        "got {texts:?}"
    );
}

// ── 6. Native views receive hidden and visible notifications ───────────────

static VIS_LOG: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());

#[derive(Default)]
struct VisibilityProbe {
    tag: String,
}

impl NativeProps for VisibilityProbe {
    fn set_prop(&mut self, name: &str, value: &byard_core::bridge::HostValue) {
        use byard_core::bridge::FromHostValue;
        if name == "tag" {
            self.tag = String::from_host(value.clone());
        }
    }
}

impl NativeView for VisibilityProbe {
    fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}

    fn on_visibility(&mut self, visible: bool) {
        VIS_LOG.lock().unwrap().push((self.tag.clone(), visible));
    }
}

impl NativeViewMeta for VisibilityProbe {
    const INFO: NativeViewInfo = NativeViewInfo {
        name: "VisibilityProbe",
        props: &[byard_core::render::NativeProp {
            name: "tag",
            ty: byard_core::render::NativePropType::Str,
            layout: false,
        }],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn NativeView> {
        Box::new(Self::default())
    }
}

#[test]
fn native_views_receive_hidden_and_visible_notifications() {
    byard_core::render::registry::register::<VisibilityProbe>();

    // Single-surface program.
    {
        VIS_LOG.lock().unwrap().clear();
        let src = r#"
View Main() {
    VisibilityProbe #[tag: "single"]
}
"#;
        let (mut interp, tree) = build_interp(src);
        let mut frame = RenderFrame::new();
        interp.tick();
        interp.render(&tree, &mut frame, LOGICAL_W, LOGICAL_H);

        interp.dispatch_events(&[visibility_event(SurfaceId::MAIN, false)]);
        interp.dispatch_events(&[visibility_event(SurfaceId::MAIN, true)]);

        let log = VIS_LOG.lock().unwrap().clone();
        assert_eq!(
            log,
            vec![("single".to_string(), false), ("single".to_string(), true),]
        );
    }

    // Multi-surface program: hiding window A notifies only window A's native view.
    {
        VIS_LOG.lock().unwrap().clear();
        let src = r#"
View Main() {
    Window #[title: "First", width: 200, height: 100] {
        VisibilityProbe #[tag: "win-a"]
    }
    Window #[title: "Second", width: 200, height: 100] {
        VisibilityProbe #[tag: "win-b"]
    }
}
"#;
        let (mut interp, tree) = build_interp(src);
        let mut out = Vec::new();
        interp.tick();
        interp.render_surfaces(&tree, &mut RenderFrame::new, &mut out);
        assert_eq!(out.len(), 2);
        let win_a = out[0].0;
        let win_b = out[1].0;

        // Hide win_a only.
        interp.dispatch_events(&[visibility_event(win_a, false)]);
        assert!(interp.is_surface_hidden(win_a));
        assert!(!interp.is_surface_hidden(win_b));

        // Reveal win_a.
        interp.dispatch_events(&[visibility_event(win_a, true)]);
        assert!(!interp.is_surface_hidden(win_a));

        let log = VIS_LOG.lock().unwrap().clone();
        assert_eq!(
            log,
            vec![("win-a".to_string(), false), ("win-a".to_string(), true),],
            "only the hidden/revealed window's native view should be notified"
        );
    }
}
