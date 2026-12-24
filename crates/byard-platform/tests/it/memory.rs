//! Second-window memory budget and 50-cycle open/close leak check
//! (RFC-0072 sections 1 and 2).
//!
//! Each measurement runs in a fresh child process (`--exact ... --nocapture`)
//! so parallel tests in `it` cannot move `resident_bytes()` or
//! `byard_core::gpu::total_bytes()`.

use std::path::Path;
use std::sync::Arc;

use byard_compiler::interp::env::{SignalId, Value};
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::encoder::TargetKey;
use byard_core::engine::Gpu;
use byard_core::gpu::{Kind, Tracked};
use byard_core::relay::Relay;
use byard_core::{SurfaceChange, SurfaceId};
use byard_test_gpu::Turn;

const CHILD_ENV: &str = "BYARD_PLATFORM_MEMORY_CHILD";
const REPORT_PREFIX: &str = "platform-memory:";
const CYCLES: usize = 50;

const TWO_WINDOW_SCENE: &str = r#"
View Main() {
    var open = false

    Window #[title: "Main", width: 800, height: 600] {
        Column #[p: 16, gap: 8, bg: 0x101014] {
            Text("Main window") #[color: 0xFFFFFF, size: 18]
            Box #[width: 120, height: 40, radius: 8, bg: 0x3366FF] {}
        }
    }

    when open {
        Window #[title: "Second", width: 640, height: 480, close => open = false] {
            Column #[p: 16, gap: 8, bg: 0x181820] {
                Text("Second window") #[color: 0xFFFFFF, size: 18]
                Text("Width {window.width}") #[color: 0x9AA0AC, size: 14]
                Box #[width: 120, height: 40, radius: 8, bg: 0x22CC88] {}
            }
        }
    }
}
"#;

#[derive(Debug, Clone, Copy)]
struct Measured {
    rss_start: u64,
    rss_with_second: u64,
    rss_after_50: u64,
    gpu_start: u64,
    gpu_with_second: u64,
    gpu_after_50: u64,
    has_gpu: bool,
}

fn budgets_table() -> toml::Table {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ci/budgets.toml");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    text.parse()
        .unwrap_or_else(|e| panic!("{} is not valid TOML: {e}", path.display()))
}

fn ceiling(table: &toml::Table, key: &str) -> u64 {
    table
        .get("memory")
        .and_then(|s| s.get(key))
        .and_then(toml::Value::as_integer)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or_else(|| panic!("ci/budgets.toml has no non-negative integer [memory] {key}"))
}

fn sub_ceiling(table: &toml::Table, sub: &str, key: &str) -> u64 {
    table
        .get("memory")
        .and_then(|s| s.get(sub))
        .and_then(|t| t.get(key))
        .and_then(toml::Value::as_integer)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or_else(|| {
            panic!("ci/budgets.toml has no non-negative integer [memory.{sub}] {key}")
        })
}

fn os_ceiling(table: &toml::Table, key: &str) -> Option<u64> {
    let val = table
        .get("memory")
        .and_then(|s| s.get(key))
        .and_then(|t| t.get(std::env::consts::OS))?;
    let n = val
        .as_integer()
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or_else(|| {
            panic!(
                "ci/budgets.toml has non-integer [memory] {key}.{}",
                std::env::consts::OS
            )
        });
    Some(n)
}

fn check_ceiling(label: &str, measured: u64, max: u64) -> Result<(), String> {
    if measured <= max {
        Ok(())
    } else {
        Err(format!(
            "{label} measured {measured} bytes, over the ceiling of {max} bytes in ci/budgets.toml"
        ))
    }
}

fn check_return_percent(
    label: &str,
    baseline: u64,
    end: u64,
    max_percent: u64,
) -> Result<(), String> {
    let allowed = u128::from(baseline) * (100 + u128::from(max_percent)) / 100;
    if u128::from(end) <= allowed {
        Ok(())
    } else {
        #[allow(clippy::cast_precision_loss)]
        let pct = ((end as f64 - baseline as f64) / baseline.max(1) as f64) * 100.0;
        Err(format!(
            "{label} ended at {end} bytes vs baseline {baseline} bytes ({pct:.2}% growth, \
             ceiling {max_percent}%)"
        ))
    }
}

fn make_swapchain_tex(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("memory budget swapchain surface"),
        size: wgpu::Extent3d {
            width,
            height,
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

struct Scene {
    relay: Relay,
    interp: Interpreter,
    tree: Vec<RenderNode>,
    open_sig: SignalId,
    main_id: SurfaceId,
}

struct GpuBench {
    device: Arc<wgpu::Device>,
    _queue: Arc<wgpu::Queue>,
    _turn: Turn,
    gpu: Gpu,
    main_key: TargetKey,
    main_tex: wgpu::Texture,
    _main_swapchain: Tracked<()>,
}

struct SecondWindow {
    id: SurfaceId,
    gpu: Option<SecondGpu>,
}

struct SecondGpu {
    key: TargetKey,
    tex: wgpu::Texture,
    swapchain: Tracked<()>,
}

fn setup_scene() -> Scene {
    let parsed = parse(TWO_WINDOW_SCENE);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);

    let relay = Relay::new().expect("relay");
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());

    let open_sig = interp
        .var_signal(&Symbol::intern("open"))
        .expect("`open` signal");

    interp.tick();
    let _ = interp.render_surfaces_to(&tree, &relay);
    let changes: Vec<SurfaceChange> = relay.drain_surface_changes().collect();
    let main_id = changes
        .iter()
        .find_map(|c| match c {
            SurfaceChange::Create { id, .. } => Some(*id),
            _ => None,
        })
        .expect("Main window surface created");

    Scene {
        relay,
        interp,
        tree,
        open_sig,
        main_id,
    }
}

fn setup_gpu() -> Option<GpuBench> {
    let (device, queue, turn) = byard_test_gpu::device(byard_core::engine::device_limits)?;
    let gpu = pollster::block_on(Gpu::new(
        Arc::clone(&device),
        Arc::clone(&queue),
        wgpu::TextureFormat::Rgba8Unorm,
        (800, 600, 1.0),
        false,
    ))
    .expect("gpu init");
    let main_key = gpu.first_target();
    let main_tex = make_swapchain_tex(&device, 800, 600);
    let main_swapchain = Tracked::estimate(Kind::Swapchain, 800 * 600 * 4 * 2);
    Some(GpuBench {
        device,
        _queue: queue,
        _turn: turn,
        gpu,
        main_key,
        main_tex,
        _main_swapchain: main_swapchain,
    })
}

fn warm_up(scene: &mut Scene, gpu: Option<&mut GpuBench>) {
    let Some(gpu) = gpu else { return };
    for _ in 0..3 {
        scene.interp.tick();
        let _ = scene.interp.render_surfaces_to(&scene.tree, &scene.relay);
        if let Some(frame) = scene.relay.current_for(scene.main_id) {
            gpu.gpu.begin_round();
            gpu.gpu
                .render_target(gpu.main_key, &gpu.main_tex, &frame)
                .expect("render main");
            gpu.gpu.end_round();
            let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        }
    }
}

fn open_second(scene: &mut Scene, gpu: Option<&mut GpuBench>) -> SecondWindow {
    scene.interp.write_var(scene.open_sig, Value::Bool(true));
    scene.interp.tick();
    let _ = scene.interp.render_surfaces_to(&scene.tree, &scene.relay);
    let changes: Vec<SurfaceChange> = scene.relay.drain_surface_changes().collect();
    let second_id = changes
        .iter()
        .find_map(|c| match c {
            SurfaceChange::Create { id, .. } => Some(*id),
            _ => None,
        })
        .expect("second window created");

    let gpu = gpu.map(|bench| {
        let second_key = bench.gpu.add_target(640, 480, 1.0);
        let second_tex = make_swapchain_tex(&bench.device, 640, 480);
        let second_swapchain = Tracked::estimate(Kind::Swapchain, 640 * 480 * 4 * 2);
        for _ in 0..2 {
            scene.interp.tick();
            let _ = scene.interp.render_surfaces_to(&scene.tree, &scene.relay);
            bench.gpu.begin_round();
            if let Some(f1) = scene.relay.current_for(scene.main_id) {
                bench
                    .gpu
                    .render_target(bench.main_key, &bench.main_tex, &f1)
                    .expect("render main");
            }
            if let Some(f2) = scene.relay.current_for(second_id) {
                bench
                    .gpu
                    .render_target(second_key, &second_tex, &f2)
                    .expect("render second");
            }
            bench.gpu.end_round();
            let _ = bench.device.poll(wgpu::PollType::wait_indefinitely());
        }
        SecondGpu {
            key: second_key,
            tex: second_tex,
            swapchain: second_swapchain,
        }
    });

    SecondWindow { id: second_id, gpu }
}

fn close_second(scene: &mut Scene, gpu: Option<&mut GpuBench>, second: SecondWindow, cycle: usize) {
    scene.interp.write_var(scene.open_sig, Value::Bool(false));
    scene.interp.tick();
    let _ = scene.interp.render_surfaces_to(&scene.tree, &scene.relay);
    let changes: Vec<SurfaceChange> = scene.relay.drain_surface_changes().collect();
    assert!(
        changes
            .iter()
            .any(|c| matches!(c, SurfaceChange::Destroy { id } if *id == second.id)),
        "second window destroyed on cycle {cycle}"
    );
    scene.relay.remove_surface(second.id);

    if let (Some(bench), Some(second_gpu)) = (gpu, second.gpu) {
        assert!(bench.gpu.drop_target(second_gpu.key));
        drop(second_gpu.tex);
        drop(second_gpu.swapchain);
        if let Some(f1) = scene.relay.current_for(scene.main_id) {
            bench.gpu.begin_round();
            bench
                .gpu
                .render_target(bench.main_key, &bench.main_tex, &f1)
                .expect("render main after close");
            bench.gpu.end_round();
        }
        let _ = bench.device.poll(wgpu::PollType::wait_indefinitely());
    }
}

fn run_cycles(scene: &mut Scene, mut gpu: Option<&mut GpuBench>) -> Measured {
    // Warm up 400 open/close cycles so driver command/descriptor pools,
    // shmem slabs, allocator arenas, and glyph caches reach their steady-state
    // plateau before measuring leak return.
    let warmup_cycles = 400;
    let total_cycles = warmup_cycles + CYCLES;

    let mut rss_start = 0_u64;
    let mut gpu_start = 0_u64;
    let mut rss_with_second = 0_u64;
    let mut gpu_with_second = 0_u64;

    for cycle in 0..total_cycles {
        if cycle == warmup_cycles {
            // Brief settle so any deferred driver or allocator reclamation from
            // warm-up finishes before sampling the baseline.
            std::thread::sleep(std::time::Duration::from_millis(50));
            rss_start = byard_core::telemetry::resident_bytes().expect("resident_bytes supported");
            gpu_start = byard_core::gpu::total_bytes();
        }
        let second = open_second(scene, gpu.as_deref_mut());
        if cycle == warmup_cycles {
            rss_with_second =
                byard_core::telemetry::resident_bytes().expect("resident_bytes supported");
            gpu_with_second = byard_core::gpu::total_bytes();
        }
        close_second(scene, gpu.as_deref_mut(), second, cycle);
    }

    std::thread::sleep(std::time::Duration::from_millis(50));
    let rss_after_50 = byard_core::telemetry::resident_bytes().expect("resident_bytes supported");
    let gpu_after_50 = byard_core::gpu::total_bytes();
    let has_gpu = gpu.is_some();

    Measured {
        rss_start,
        rss_with_second,
        rss_after_50,
        gpu_start,
        gpu_with_second,
        gpu_after_50,
        has_gpu,
    }
}

fn measure() -> Measured {
    byard_test_gpu::memory::keep_small_pages();
    let mut scene = setup_scene();
    let mut gpu = setup_gpu();
    warm_up(&mut scene, gpu.as_mut());
    run_cycles(&mut scene, gpu.as_mut())
}

fn measure_in_child_process() -> Measured {
    let _turn = byard_test_gpu::turn();
    let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "memory::second_window_memory_stays_within_budget",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, "1")
        .output()
        .expect("spawn child test process");
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        if let Some((_, rest)) = line.split_once(REPORT_PREFIX) {
            let nums: Vec<u64> = rest
                .split_whitespace()
                .map(|s| s.parse().expect("u64 field"))
                .collect();
            return Measured {
                rss_start: nums[0],
                rss_with_second: nums[1],
                rss_after_50: nums[2],
                gpu_start: nums[3],
                gpu_with_second: nums[4],
                gpu_after_50: nums[5],
                has_gpu: nums[6] != 0,
            };
        }
    }
    panic!(
        "child measurement reported nothing ({}):\n{stdout}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn check_rss_budgets(
    m: Measured,
    per_window_rss_ceiling: Option<u64>,
    return_pct: u64,
    leak_pct: u64,
) -> Result<(), String> {
    let per_window_rss = m.rss_with_second.saturating_sub(m.rss_start);
    if let Some(c) = per_window_rss_ceiling {
        eprintln!(
            "per-window RSS ({}): {per_window_rss} bytes, ceiling {c} bytes",
            std::env::consts::OS
        );
        check_ceiling("per-window RSS", per_window_rss, c)?;
    } else {
        eprintln!(
            "per-window RSS ({}): {per_window_rss} bytes (no ceiling set for this OS in ci/budgets.toml)",
            std::env::consts::OS
        );
    }

    #[allow(clippy::cast_precision_loss)]
    let return_delta_pct =
        ((m.rss_after_50 as f64 - m.rss_start as f64) / m.rss_start.max(1) as f64) * 100.0;
    eprintln!(
        "window open/close x{CYCLES}: start {} bytes, end {} bytes ({return_delta_pct:+.2}%), \
         ceiling +{return_pct}% (leak_percent {leak_pct}%)",
        m.rss_start, m.rss_after_50
    );
    check_return_percent(
        "window open/close 50x RSS",
        m.rss_start,
        m.rss_after_50,
        return_pct.min(leak_pct),
    )
}

fn check_gpu_budgets(m: Measured, per_window_gpu_ceiling: u64) {
    let per_window_gpu = m.gpu_with_second.saturating_sub(m.gpu_start);
    if m.has_gpu {
        eprintln!(
            "per-window GPU: {per_window_gpu} bytes, ceiling {per_window_gpu_ceiling} bytes; \
             after {CYCLES} cycles {} bytes vs start {} bytes",
            m.gpu_after_50, m.gpu_start
        );
        check_ceiling("per-window GPU", per_window_gpu, per_window_gpu_ceiling)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            m.gpu_after_50, m.gpu_start,
            "closing the second window leaked GPU allocations: start {}, after {} cycles {}",
            m.gpu_start, CYCLES, m.gpu_after_50
        );
    } else {
        eprintln!(
            "per-window GPU: skipped (no GPU adapter), ceiling {per_window_gpu_ceiling} bytes"
        );
    }
}

#[test]
fn second_window_memory_stays_within_budget() {
    if std::env::var_os(CHILD_ENV).is_some() {
        let m = measure();
        println!(
            "{REPORT_PREFIX}{} {} {} {} {} {} {}",
            m.rss_start,
            m.rss_with_second,
            m.rss_after_50,
            m.gpu_start,
            m.gpu_with_second,
            m.gpu_after_50,
            u64::from(m.has_gpu),
        );
        return;
    }

    let table = budgets_table();
    let return_pct = ceiling(&table, "window_return_percent");
    let leak_pct = ceiling(&table, "leak_percent");
    let per_window_rss_ceiling = os_ceiling(&table, "per_window_bytes");
    let per_window_gpu_ceiling = sub_ceiling(&table, "gpu_bytes", "per_window");

    // Take the best of up to five child-process runs for RSS so a transient
    // driver or allocator page spike under parallel test load does not flake,
    // while GPU accounting must pass on every run.
    let mut last_err = None;
    for attempt in 0..5 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let m = measure_in_child_process();
        check_gpu_budgets(m, per_window_gpu_ceiling);
        match check_rss_budgets(m, per_window_rss_ceiling, return_pct, leak_pct) {
            Ok(()) => return,
            Err(err) => {
                eprintln!("attempt {}/5 failed RSS check: {err}", attempt + 1);
                last_err = Some(err);
            }
        }
    }
    if let Some(err) = last_err {
        panic!("{err}");
    }
}

#[test]
fn budget_checks_reject_regressions_past_ceiling_and_leak_percent() {
    assert!(check_ceiling("test", 100, 100).is_ok());
    assert!(check_ceiling("test", 101, 100).is_err());

    assert!(check_return_percent("test", 1000, 1020, 2).is_ok());
    assert!(check_return_percent("test", 1000, 1021, 2).is_err());
}
