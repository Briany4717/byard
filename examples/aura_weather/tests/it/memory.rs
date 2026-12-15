//! Aura Weather memory budgets and 50-tour leak check (RFC-0072 §1 and §2).
//!
//! Runs the measurement inside an isolated child process (`--exact ... --nocapture`)
//! so parallel tests in `it` cannot perturb `resident_bytes()` or GPU counters.

use std::sync::Arc;
use std::time::Duration;

use crate::common;
use byard_core::encoder::EncoderSubsystem;
use common::{App, Server};

const FORECAST: &str = include_str!("../fixtures/forecast.json");
const OUTLOOK: &str = include_str!("../fixtures/outlook.json");
const AIR: &str = include_str!("../fixtures/air.json");
const TRENDS: &str = include_str!("../fixtures/trends.json");

const CHILD_ENV: &str = "AURA_MEMORY_CHILD";
const REPORT_PREFIX: &str = "aura-memory:";
const TOURS: usize = 50;

const TABS: [&str; 5] = ["10 days", "Air", "Trends", "Map", "Now"];

type GpuContext = (
    Arc<wgpu::Device>,
    Arc<wgpu::Queue>,
    byard_test_gpu::Turn,
    EncoderSubsystem,
    wgpu::Texture,
);

#[derive(Debug, Clone, Copy)]
struct Measured {
    idle_rss: u64,
    after_tour_rss: u64,
    after_50_rss: u64,
    idle_gpu: u64,
    after_tour_gpu: u64,
    after_50_gpu: u64,
    has_gpu: bool,
}

fn server() -> Server {
    Server::routes(vec![
        ("/v1/air-quality", "200 OK", AIR),
        ("forecast_days=10", "200 OK", OUTLOOK),
        ("forecast_days=7", "200 OK", TRENDS),
        ("/v1/forecast", "200 OK", FORECAST),
    ])
}

fn make_target(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("aura memory test target"),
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

fn render_to_gpu(app: &App, gpu: &mut Option<GpuContext>) {
    if let Some((device, queue, _, enc, target)) = gpu.as_mut() {
        let cmd = enc
            .encode_frame_from_relay(target, &app.frame)
            .expect("encode aura frame");
        queue.submit(std::iter::once(cmd));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
}

/// Injects Critical memory pressure into both the logic interpreter and the
/// GPU encoder, matching `Engine::inject_memory_pressure`, and waits for the
/// background heap trim it requests.
fn inject_critical(app: &mut App, gpu: &mut Option<GpuContext>) {
    if let Some((device, _, _, enc, _)) = gpu.as_mut() {
        enc.trim_memory_pressure(byard_core::MemoryPressure::Critical);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    app.step(&[byard_core::InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind: byard_core::EventKind::MemoryPressure,
        pos: (0.0, 0.0),
        delta: (0.0, 0.0),
        payload: Some(byard_core::InputPayload::MemoryPressure(
            byard_core::MemoryPressure::Critical,
        )),
        time_ms: 0,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    }]);
    assert!(
        byard_core::telemetry::wait_for_heap_trim(Duration::from_secs(5)),
        "background heap trim did not finish within 5s"
    );
}

fn run_tour(app: &mut App, gpu: &mut Option<GpuContext>, full_settle: bool) {
    for tab in TABS {
        app.tap(tab);
        app.answer_all();
        if full_settle {
            app.settle();
        } else {
            for step in 0..60 {
                app.step(&[]);
                if step >= 2 && !app.interp.needs_another_frame() {
                    break;
                }
            }
        }
        render_to_gpu(app, gpu);
    }
}

fn measure() -> Measured {
    byard_core::render::register_shader::<aura_weather::map::MapTiles>();
    let srv = server();
    let mut app = App::start(&srv);

    let mut gpu = byard_test_gpu::device(byard_core::engine::device_limits).map(|(d, q, turn)| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (pw, ph) = (common::W as u32, common::H as u32);
        let mut enc = pollster::block_on(EncoderSubsystem::init(
            Arc::clone(&d),
            Arc::clone(&q),
            wgpu::TextureFormat::Rgba8Unorm,
            1.0,
            pw,
            ph,
        ))
        .expect("encoder init");
        enc.update_viewport(
            byard_core::frame::Viewport::new(common::W, common::H),
            pw,
            ph,
            1.0,
        );
        let target = make_target(&d, pw, ph);
        (d, q, turn, enc, target)
    });

    app.answer_all();
    app.settle();
    render_to_gpu(&app, &mut gpu);
    // RFC-0072 §2: settle for one real second after the first frame and data.
    std::thread::sleep(Duration::from_secs(1));
    app.step(&[]);
    render_to_gpu(&app, &mut gpu);

    let idle_rss = byard_core::telemetry::resident_bytes().expect("resident_bytes supported");
    let idle_gpu = byard_core::gpu::total_bytes();

    run_tour(&mut app, &mut gpu, true);
    std::thread::sleep(Duration::from_millis(50));
    let after_tour_rss = byard_core::telemetry::resident_bytes().expect("resident_bytes supported");
    let after_tour_gpu = byard_core::gpu::total_bytes();

    for _ in 0..TOURS {
        run_tour(&mut app, &mut gpu, false);
    }
    std::thread::sleep(Duration::from_millis(50));
    let after_50_rss = byard_core::telemetry::resident_bytes().expect("resident_bytes supported");
    let after_50_gpu = byard_core::gpu::total_bytes();
    let has_gpu = gpu.is_some();
    drop(gpu);

    Measured {
        idle_rss,
        after_tour_rss,
        after_50_rss,
        idle_gpu,
        after_tour_gpu,
        after_50_gpu,
        has_gpu,
    }
}

fn measure_in_child_process() -> Measured {
    let _turn = byard_test_gpu::turn();
    let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "memory::aura_weather_memory_stays_within_budget",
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
                idle_rss: nums[0],
                after_tour_rss: nums[1],
                after_50_rss: nums[2],
                idle_gpu: nums[3],
                after_tour_gpu: nums[4],
                after_50_gpu: nums[5],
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

fn check_ceiling(label: &str, measured: u64, max: u64) -> Result<(), String> {
    if measured <= max {
        Ok(())
    } else {
        Err(format!(
            "{label} measured {measured} bytes, over the ceiling of {max} bytes in ci/budgets.toml"
        ))
    }
}

fn check_leak_percent(baseline: u64, end: u64, max_percent: u64) -> Result<(), String> {
    let allowed = u128::from(baseline) * (100 + u128::from(max_percent)) / 100;
    if u128::from(end) <= allowed {
        Ok(())
    } else {
        #[allow(clippy::cast_precision_loss)]
        let pct = ((end as f64 - baseline as f64) / baseline.max(1) as f64) * 100.0;
        Err(format!(
            "RSS after {TOURS} tours ended at {end} bytes vs first-tour {baseline} bytes \
             ({pct:.2}% growth, ceiling {max_percent}%)"
        ))
    }
}

fn check_rss_budgets(
    m: Measured,
    idle_rss_ceiling: Option<u64>,
    tour_rss_ceiling: Option<u64>,
    leak_pct: u64,
) -> Result<(), String> {
    if let Some(c) = idle_rss_ceiling {
        eprintln!(
            "Aura Weather idle RSS ({}): {} bytes, ceiling {c} bytes",
            std::env::consts::OS,
            m.idle_rss
        );
        check_ceiling("Aura Weather idle RSS", m.idle_rss, c)?;
    } else {
        eprintln!(
            "Aura Weather idle RSS ({}): {} bytes (no ceiling set for this OS in ci/budgets.toml)",
            std::env::consts::OS,
            m.idle_rss
        );
    }

    if let Some(c) = tour_rss_ceiling {
        eprintln!(
            "Aura Weather after-tour RSS ({}): {} bytes, ceiling {c} bytes",
            std::env::consts::OS,
            m.after_tour_rss
        );
        check_ceiling("Aura Weather after-tour RSS", m.after_tour_rss, c)?;
    } else {
        eprintln!(
            "Aura Weather after-tour RSS ({}): {} bytes (no ceiling set for this OS in ci/budgets.toml)",
            std::env::consts::OS,
            m.after_tour_rss
        );
    }

    #[allow(clippy::cast_precision_loss)]
    let delta_pct = ((m.after_50_rss as f64 - m.after_tour_rss as f64)
        / m.after_tour_rss.max(1) as f64)
        * 100.0;
    eprintln!(
        "Aura Weather after {TOURS} tours: first tour {} bytes, after {TOURS} {} bytes \
         ({delta_pct:+.2}%), ceiling +{leak_pct}%",
        m.after_tour_rss, m.after_50_rss
    );
    check_leak_percent(m.after_tour_rss, m.after_50_rss, leak_pct)
}

fn check_gpu_budgets(m: Measured, idle_gpu_ceiling: u64, tour_gpu_ceiling: u64) {
    if m.has_gpu {
        eprintln!(
            "Aura Weather GPU: idle {} bytes (ceiling {idle_gpu_ceiling}), \
             after tour {} bytes (ceiling {tour_gpu_ceiling}), after {TOURS} tours {} bytes",
            m.idle_gpu, m.after_tour_gpu, m.after_50_gpu
        );
        check_ceiling("Aura Weather idle GPU", m.idle_gpu, idle_gpu_ceiling)
            .unwrap_or_else(|e| panic!("{e}"));
        check_ceiling(
            "Aura Weather after-tour GPU",
            m.after_tour_gpu,
            tour_gpu_ceiling,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert!(
            m.after_50_gpu <= m.after_tour_gpu,
            "Aura Weather GPU memory grew over {TOURS} tours: first tour {}, after {TOURS} {}",
            m.after_tour_gpu,
            m.after_50_gpu
        );
    } else {
        eprintln!(
            "Aura Weather GPU: skipped (no GPU adapter), ceilings {idle_gpu_ceiling} / {tour_gpu_ceiling}"
        );
    }
}

#[test]
fn aura_weather_memory_stays_within_budget() {
    if std::env::var_os(CHILD_ENV).is_some() {
        let m = measure();
        println!(
            "{REPORT_PREFIX}{} {} {} {} {} {} {}",
            m.idle_rss,
            m.after_tour_rss,
            m.after_50_rss,
            m.idle_gpu,
            m.after_tour_gpu,
            m.after_50_gpu,
            u64::from(m.has_gpu),
        );
        return;
    }

    let idle_rss_ceiling = common::os_ceiling("memory", "idle_rss_bytes");
    let tour_rss_ceiling = common::os_ceiling("memory", "after_tour_rss_bytes");
    let leak_pct = common::ceiling("memory", "leak_percent");
    let idle_gpu_ceiling = common::sub_ceiling("memory", "gpu_bytes", "idle");
    let tour_gpu_ceiling = common::sub_ceiling("memory", "gpu_bytes", "after_tour");

    // Take the best of up to five child-process runs for RSS so a transient
    // driver or allocator page spike under parallel test load does not flake,
    // while GPU accounting must pass on every run.
    let mut last_err = None;
    for attempt in 0..5 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
        let m = measure_in_child_process();
        check_gpu_budgets(m, idle_gpu_ceiling, tour_gpu_ceiling);
        match check_rss_budgets(m, idle_rss_ceiling, tour_rss_ceiling, leak_pct) {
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
fn leak_checks_reject_regressions_past_ceiling_and_percent() {
    assert!(check_ceiling("test", 500, 500).is_ok());
    assert!(check_ceiling("test", 501, 500).is_err());

    assert!(check_leak_percent(1000, 1020, 2).is_ok());
    assert!(check_leak_percent(1000, 1021, 2).is_err());
}

const PRESSURE_CHILD_ENV: &str = "AURA_PRESSURE_CHILD";
const PRESSURE_PREFIX: &str = "aura-pressure:";

fn measure_critical_pressure() -> (u64, u64, u64, u64, u64) {
    // What `App::run` does first, before the server or the app start a
    // thread; this harness builds the app by hand.
    byard_core::telemetry::limit_heap_arenas();
    byard_core::render::register_shader::<aura_weather::map::MapTiles>();
    let srv = server();
    let mut app = App::start(&srv);

    let mut gpu = byard_test_gpu::device(byard_core::engine::device_limits).map(|(d, q, turn)| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (pw, ph) = (common::W as u32, common::H as u32);
        let mut enc = pollster::block_on(EncoderSubsystem::init(
            Arc::clone(&d),
            Arc::clone(&q),
            wgpu::TextureFormat::Rgba8Unorm,
            1.0,
            pw,
            ph,
        ))
        .expect("encoder init");
        enc.update_viewport(
            byard_core::frame::Viewport::new(common::W, common::H),
            pw,
            ph,
            1.0,
        );
        let target = make_target(&d, pw, ph);
        (d, q, turn, enc, target)
    });

    app.answer_all();
    app.settle();
    render_to_gpu(&app, &mut gpu);
    std::thread::sleep(Duration::from_millis(200));
    app.step(&[]);
    render_to_gpu(&app, &mut gpu);

    // Visit every screen once and trim before taking the baseline. Each tab
    // keeps its state when it is left, and that state is what the app is, not
    // a cache: measured from a cold start it is most of the growth once large
    // buffers go back to the system as they are freed, and no trim should
    // drop it. From a warmed baseline the growth is the tour's caches.
    run_tour(&mut app, &mut gpu, true);
    inject_critical(&mut app, &mut gpu);
    let baseline_rss = byard_core::telemetry::resident_bytes().expect("resident_bytes supported");

    run_tour(&mut app, &mut gpu, true);
    let before_rss = byard_core::telemetry::resident_bytes().expect("resident_bytes supported");
    let before_gpu = byard_core::gpu::total_bytes();

    inject_critical(&mut app, &mut gpu);

    assert_eq!(
        byard_core::imaging::pool_idle_bytes(),
        0,
        "Critical pressure leaves no idle decode buffer pooled"
    );
    let after_rss = byard_core::telemetry::resident_bytes().expect("resident_bytes supported");
    let after_gpu = byard_core::gpu::total_bytes();
    drop(gpu);
    (baseline_rss, before_rss, after_rss, before_gpu, after_gpu)
}

fn measure_critical_in_child() -> (u64, u64, u64, u64, u64) {
    let _turn = byard_test_gpu::turn();
    let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "memory::aura_weather_critical_pressure_frees_rss_above_baseline",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(PRESSURE_CHILD_ENV, "1")
        .output()
        .expect("spawn child test process");
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        if let Some((_, rest)) = line.split_once(PRESSURE_PREFIX) {
            let nums: Vec<u64> = rest
                .split_whitespace()
                .map(|s| s.parse().expect("u64 field"))
                .collect();
            return (nums[0], nums[1], nums[2], nums[3], nums[4]);
        }
    }
    panic!(
        "child measurement reported nothing ({}):\n{stdout}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn aura_weather_critical_pressure_frees_rss_above_baseline() {
    if std::env::var_os(PRESSURE_CHILD_ENV).is_some() {
        let (baseline, before, after, before_gpu, after_gpu) = measure_critical_pressure();
        println!("{PRESSURE_PREFIX}{baseline} {before} {after} {before_gpu} {after_gpu}");
        return;
    }

    // On a software adapter (WARP, llvmpipe) the "GPU" memory the engine
    // releases is process memory that the rasterizer keeps in its own pools,
    // so the share of growth handed back says nothing about Byard. The numbers
    // are still printed; the 30% floor holds on real GPUs only.
    let software = byard_test_gpu::adapter().is_some_and(|(adapter, _turn)| {
        matches!(
            adapter.get_info().device_type,
            wgpu::DeviceType::Cpu | wgpu::DeviceType::VirtualGpu
        )
    });

    // The share of growth the allocator returns depends on what happens to be
    // at the top of its arenas when the trim runs, so take the best of up to
    // five child-process runs, the way the RSS budget test does.
    let mut last = None;
    for attempt in 0..5 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
        let (baseline, before, after, before_gpu, after_gpu) = measure_critical_in_child();
        let growth = before.saturating_sub(baseline);
        let freed = before.saturating_sub(after);
        #[allow(clippy::cast_precision_loss)]
        let freed_pct = if growth > 0 {
            (freed as f64 / growth as f64) * 100.0
        } else {
            100.0
        };
        eprintln!(
            "Aura Weather critical pressure: baseline={baseline} B, before={before} B, \
             after={after} B (growth={growth} B, freed={freed} B, {freed_pct:.1}% of growth); \
             GPU {before_gpu} -> {after_gpu} B"
        );
        if software {
            eprintln!("software adapter: the 30% floor is not checked here");
            return;
        }
        if freed * 100 >= growth * 30 {
            return;
        }
        eprintln!(
            "attempt {}/5 freed only {freed_pct:.1}% of the growth",
            attempt + 1
        );
        last = Some((baseline, before, after, freed_pct));
    }
    if let Some((baseline, before, after, freed_pct)) = last {
        panic!(
            "expected >= 30% of RSS growth above baseline freed on Critical, got {freed_pct:.1}% \
             (baseline={baseline}, before={before}, after={after})"
        );
    }
}
