//! Acceptance tests for RFC-0072 §4 (memory pressure, issue #583).
//!
//! Covers:
//! - Pixel-identical output after `Moderate` and `Critical` engine trims,
//!   with vector atlas compaction and next-frame rebuild within budget.
//! - Zero idle wakes and zero pressure events when `PressureMonitor::start`
//!   watches the OS without pressure.
//! - End-to-end `PressureMonitor` test-seam injection delivering
//!   `MemoryPressure` events into the interpreter.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::ast::root_view;
use byard_compiler::resolve::{PackageProvider, SourceFile, resolve_program};
use byard_core::MemoryPressure;
use byard_core::SurfaceId;
use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{RenderFrame, Viewport};
use byard_core::platform::{EventKind, InputEvent, InputPayload, KeyModifiers};
use byard_core::relay::Relay;
use byard_platform::PressureMonitor;

const LOGICAL_W: f32 = 360.0;
const LOGICAL_H: f32 = 200.0;
const SCALE: f32 = 1.0;

fn try_device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>, byard_test_gpu::Turn)> {
    byard_test_gpu::device(byard_core::engine::device_limits)
}

fn make_target_texture(device: &wgpu::Device, phys_w: u32, phys_h: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("memory pressure test target"),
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

fn readback_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    phys_w: u32,
    phys_h: u32,
) -> Vec<u8> {
    let bpr = 256 * (phys_w * 4).div_ceil(256);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("memory pressure readback"),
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

struct NoPackages;

impl PackageProvider for NoPackages {
    fn package_files(&mut self, _: &str, _: &str) -> Result<Vec<SourceFile>, String> {
        Err("no packages in this test".to_string())
    }
}

fn build_interp(src: &str) -> (Interpreter, Vec<RenderNode>) {
    let program = resolve_program(
        vec![SourceFile {
            name: "main.byd".to_string(),
            source: src.to_string(),
        }],
        &mut NoPackages,
    );
    assert!(
        program.errors.is_empty(),
        "unexpected resolve errors: {:?}",
        program.errors
    );
    let mut interp = Interpreter::new();
    interp.load_views(&program.views);
    let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
    let root = root_view(&program.views).expect("root view");
    let tree = interp.lower_view(root, &known);
    assert!(
        interp.errors().is_empty(),
        "unexpected compiler errors: {:?}",
        interp.errors()
    );
    (interp, tree)
}

fn assert_pixels_identical(before: &[u8], after: &[u8], phys_w: u32, label: &str) {
    assert_eq!(before.len(), after.len(), "{label}: buffer size mismatch");
    let mut diffs = 0usize;
    let mut first_diff = None;
    for i in (0..before.len()).step_by(4) {
        if before[i..i + 4] != after[i..i + 4] {
            diffs += 1;
            if first_diff.is_none() {
                let px = i / 4;
                first_diff = Some((
                    px % phys_w as usize,
                    px / phys_w as usize,
                    &before[i..i + 4],
                    &after[i..i + 4],
                ));
            }
        }
    }
    assert_eq!(
        diffs, 0,
        "{label}: differed at {diffs} pixels; first diff at {first_diff:?}"
    );
}

#[test]
fn pixel_identical_and_within_budget_after_moderate_and_critical_trim() {
    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("skipping GPU memory_pressure test: no adapter available");
        return;
    };
    let phys_w = (LOGICAL_W * SCALE) as u32;
    let phys_h = (LOGICAL_H * SCALE) as u32;

    let src = r#"
View Main() {
    Column #[bg: 0x161822, p: 16, gap: 10, grow: 1] {
        Row #[gap: 8, align: center] {
            Box #[width: 24, height: 24, radius: 12, bg: 0xFBBF24]
            Text("Memory Pressure") #[size: 20, weight: bold, color: 0xF8FAFC]
        }
        Box #[bg: 0x242838, radius: 12, p: 12] {
            Text("Glyphs, vectors and rounded boxes survive trim unchanged.") #[size: 13, color: 0xCBD5E1]
        }
    }
}
"#;

    let (mut interp, tree) = build_interp(src);
    let mut enc = pollster::block_on(EncoderSubsystem::init(
        Arc::clone(&device),
        Arc::clone(&queue),
        wgpu::TextureFormat::Bgra8Unorm,
        SCALE,
        phys_w,
        phys_h,
    ))
    .unwrap();
    enc.update_viewport(Viewport::new(LOGICAL_W, LOGICAL_H), phys_w, phys_h, SCALE);
    let target = make_target_texture(&device, phys_w, phys_h);

    let mut frame = RenderFrame::new();
    interp.tick();
    interp.render(&tree, &mut frame, LOGICAL_W, LOGICAL_H);

    // Warm up two frames so persistent targets and caches are settled.
    for _ in 0..2 {
        let cmd = enc.encode_frame_from_relay(&target, &frame).unwrap();
        queue.submit(std::iter::once(cmd));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    let before_pixels = readback_rgba(&device, &queue, &target, phys_w, phys_h);
    let atlas_before = enc.vector_atlas_size();

    // Moderate trim: pixel-identical next frame.
    enc.trim_memory_pressure(MemoryPressure::Moderate);
    let cmd = enc.encode_frame_from_relay(&target, &frame).unwrap();
    queue.submit(std::iter::once(cmd));
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let after_moderate = readback_rgba(&device, &queue, &target, phys_w, phys_h);
    assert_pixels_identical(
        &before_pixels,
        &after_moderate,
        phys_w,
        "after Moderate trim",
    );

    // Critical trim: compacts vector atlas, drops glyph cache, and rebuilds
    // pixel-identically within the frame budget.
    enc.trim_memory_pressure(MemoryPressure::Critical);
    let atlas_after = enc.vector_atlas_size();
    assert!(
        atlas_after <= atlas_before,
        "vector atlas did not shrink or stay bounded: before={atlas_before}, after={atlas_after}"
    );

    let rebuild_start = Instant::now();
    let cmd = enc.encode_frame_from_relay(&target, &frame).unwrap();
    queue.submit(std::iter::once(cmd));
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let rebuild_elapsed = rebuild_start.elapsed();
    eprintln!(
        "Critical trim rebuild frame took {:.2} ms (vector atlas {atlas_before} -> {atlas_after})",
        rebuild_elapsed.as_secs_f64() * 1000.0
    );
    assert!(
        rebuild_elapsed < Duration::from_millis(500),
        "rebuild after Critical trim took {rebuild_elapsed:?}, far past frame budget"
    );

    let after_critical = readback_rgba(&device, &queue, &target, phys_w, phys_h);
    assert_pixels_identical(
        &before_pixels,
        &after_critical,
        phys_w,
        "after Critical trim",
    );
}

#[test]
fn idle_with_pressure_monitor_wakes_zero_times_and_inject_delivers_levels() {
    let src = r#"
View Main() {
    var seen = "none"
    on memory_pressure(level) => {
        match level {
            MemoryPressure.moderate => seen = "moderate"
            MemoryPressure.critical => seen = "critical"
        }
    }
    Text("{seen}")
}
"#;

    let (mut interp, tree) = build_interp(src);
    let relay = Relay::new().expect("relay");
    let mut frame = RenderFrame::new();
    interp.tick();
    interp.render(&tree, &mut frame, LOGICAL_W, LOGICAL_H);
    assert!(frame.texts().iter().any(|t| t.text == "none"));

    // Start the real OS pressure monitor (Linux PSI / macOS dispatch / Windows
    // notification) and verify zero wakeups while idle with no pressure.
    let os_events = Arc::new(AtomicUsize::new(0));
    let os_events_sink = Arc::clone(&os_events);
    let monitor = PressureMonitor::start(move |_| {
        os_events_sink.fetch_add(1, Ordering::Relaxed);
    });
    let idle_start = Instant::now();
    let mut io_wakes = 0usize;
    while idle_start.elapsed() < Duration::from_millis(250) {
        while relay.try_recv_io_result().is_some() {
            io_wakes += 1;
        }
        assert!(
            !interp.needs_another_frame(),
            "idle app must not request frames while waiting for pressure"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(os_events.load(Ordering::Relaxed), 0);
    assert_eq!(io_wakes, 0);
    drop(monitor);

    // Inject Moderate and Critical via PressureMonitor::for_testing seam.
    let queued: Arc<Mutex<Vec<InputEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let queued_sink = Arc::clone(&queued);
    let test_monitor = PressureMonitor::for_testing(move |level| {
        queued_sink.lock().unwrap().push(InputEvent {
            surface: SurfaceId::MAIN,
            kind: EventKind::MemoryPressure,
            pos: (0.0, 0.0),
            delta: (0.0, 0.0),
            payload: Some(InputPayload::MemoryPressure(level)),
            time_ms: 0,
            mods: KeyModifiers::default(),
            ..InputEvent::default()
        });
    });

    test_monitor.inject(MemoryPressure::Moderate);
    let mod_events: Vec<InputEvent> = queued.lock().unwrap().drain(..).collect();
    interp.dispatch_events(&mod_events);
    interp.tick();
    frame.clear();
    interp.render(&tree, &mut frame, LOGICAL_W, LOGICAL_H);
    assert!(
        frame.texts().iter().any(|t| t.text == "moderate"),
        "expected 'moderate', got {:?}",
        frame.texts().iter().map(|t| &t.text).collect::<Vec<_>>()
    );

    test_monitor.inject(MemoryPressure::Critical);
    let crit_events: Vec<InputEvent> = queued.lock().unwrap().drain(..).collect();
    interp.dispatch_events(&crit_events);
    interp.tick();
    frame.clear();
    interp.render(&tree, &mut frame, LOGICAL_W, LOGICAL_H);
    assert!(
        frame.texts().iter().any(|t| t.text == "critical"),
        "expected 'critical', got {:?}",
        frame.texts().iter().map(|t| &t.text).collect::<Vec<_>>()
    );
}
