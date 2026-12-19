//! Glowjar's budgets that are times (RFC-0077 §9): ignored in the main run,
//! where other tests share the machine, and run alone by CI's budgets step.

use std::time::{Duration, Instant};

use glowjar::canvas::PreviewHost;

use crate::canvas::{drawn, inventory_copy, show, wait};
use crate::common::ceiling;

/// How many saves are timed; their median is held to the ceiling, so a
/// stall of the machine does not fail it and a slow path does.
const SAVES: usize = 9;

/// `[glowjar] preview_redraw_ms`: from a save of `parts.byd` that changes
/// `Tile`'s padding to every preview of `Tile` drawn again with it.
#[test]
#[ignore = "a time, measured alone by CI's budgets step"]
fn a_save_redraws_its_previews_within_budget() {
    let root = inventory_copy("budget-redraw");
    let host = PreviewHost::start().unwrap();
    host.show(show(&root, "src/parts.byd"));
    let state = wait(&host, "parts.byd drew", drawn);
    let tiles: Vec<String> = state
        .cells
        .iter()
        .filter(|c| c.view == "Tile")
        .map(|c| c.id.clone())
        .collect();
    assert_eq!(tiles.len(), 8);
    let file = root.join("src/parts.byd");
    let original = std::fs::read_to_string(&file).unwrap();
    let at = original.find("View Tile(").unwrap();
    let p = at + original[at..].find("p: 16,").unwrap();
    let mut timed = Vec::with_capacity(SAVES);
    for save in 0..SAVES {
        let padding = if save % 2 == 0 { "p: 24," } else { "p: 16," };
        let text = format!(
            "{}{padding}{}",
            &original[..p],
            &original[p + "p: 16,".len()..]
        );
        let versions: Vec<u64> = tiles
            .iter()
            .map(|id| host.frame_after(id, 0).map_or(0, |s| s.version))
            .collect();
        let saved = Instant::now();
        std::fs::write(&file, text).unwrap();
        loop {
            let all = tiles
                .iter()
                .zip(&versions)
                .all(|(id, v)| host.frame_after(id, *v).is_some());
            if all {
                break;
            }
            assert!(
                saved.elapsed() < Duration::from_secs(10),
                "save {save} was not redrawn"
            );
            std::thread::sleep(Duration::from_micros(200));
        }
        timed.push(saved.elapsed());
        // Lets the watcher's last events for this save settle.
        std::thread::sleep(Duration::from_millis(100));
    }
    timed.sort();
    let measured = timed[SAVES / 2];
    let limit = ceiling("glowjar", "preview_redraw_ms");
    println!(
        "a save redrew Tile's 8 previews in {measured:?} (median of {SAVES}: {timed:?}); \
         ceiling {limit} ms"
    );
    assert!(
        measured <= Duration::from_millis(limit),
        "{measured:?} is over the {limit} ms ceiling"
    );
}

/// The private resident memory of the process `pid`, as
/// `byard_core::telemetry::resident_bytes` counts its own: what is resident
/// less what is mapped from files, which other processes share.
#[cfg(target_os = "linux")]
fn private_resident(pid: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let kib = |field: &str| -> Option<u64> {
        status
            .lines()
            .find_map(|line| line.strip_prefix(field))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    };
    Some(kib("VmRSS:")?.saturating_sub(kib("RssFile:")?) * 1024)
}

/// `[glowjar] idle_rss_bytes.linux`: the `glowjar` program on its start
/// screen, in a window, once its memory has settled. The whole program as a
/// person starts it, with a home of its own, so nothing of the machine's
/// (recent projects, a language server running) is read.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "opens a window: run on a display by CI's budgets step"]
fn glowjar_idle_memory_stays_within_budget() {
    let limit = {
        let path = crate::common::repo().join("ci/budgets.toml");
        let budgets: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
        budgets["glowjar"]["idle_rss_bytes"]["linux"]
            .as_integer()
            .and_then(|n| u64::try_from(n).ok())
            .expect("[glowjar] idle_rss_bytes.linux is a byte count")
    };
    let home = std::env::temp_dir().join(format!("glowjar-idle-rss-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let runtime = home.join("run");
    std::fs::create_dir_all(&runtime).unwrap();
    let mut glowjar = std::process::Command::new(env!("CARGO_BIN_EXE_glowjar"))
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_RUNTIME_DIR", &runtime)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = glowjar.id();
    // Settled: two seconds of samples within 1% of each other, after the
    // first three seconds.
    let started = Instant::now();
    let mut samples: Vec<u64> = Vec::new();
    let settled = loop {
        if let Ok(Some(status)) = glowjar.try_wait() {
            panic!("glowjar exited before it settled: {status}");
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "glowjar's memory did not settle in a minute: {samples:?}"
        );
        if let Some(bytes) = private_resident(pid) {
            samples.push(bytes);
        }
        let last = &samples[samples.len().saturating_sub(8)..];
        if started.elapsed() > Duration::from_secs(3) && last.len() == 8 {
            let (low, high) = (last.iter().min().unwrap(), last.iter().max().unwrap());
            if (high - low) * 100 <= *low {
                break *high;
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    let _ = glowjar.kill();
    let _ = glowjar.wait();
    let _ = std::fs::remove_dir_all(&home);
    println!(
        "glowjar idle: {settled} bytes resident, ceiling {limit} bytes ({} to spare)",
        i128::from(limit) - i128::from(settled)
    );
    assert!(
        settled <= limit,
        "glowjar idle holds {settled} bytes, over the ceiling of {limit} in \
         ci/budgets.toml [glowjar] idle_rss_bytes.linux"
    );
}
