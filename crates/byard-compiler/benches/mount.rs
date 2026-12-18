//! Allocation profile for keyed and windowed lists. Run with
//! `cargo bench -p byard-compiler --bench mount`. Within each pair only the payload changes
//! between runs. The extra bytes expose copies of data the UI never displays.
//! Use the uninstrumented language and Stockroom benchmarks for timings.

use byard_compiler::edition::Edition;
use byard_compiler::interp::eval::Interpreter;
use byard_compiler::resolve::{PackageProvider, SourceFile, resolve_program_in};
use byard_core::frame::RenderFrame;

#[allow(unsafe_code)] // SAFETY: thin passthrough wrapper around `System`, bench-only.
mod counting_alloc {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static ALLOCS: AtomicUsize = AtomicUsize::new(0);
    static BYTES: AtomicUsize = AtomicUsize::new(0);

    /// `(allocations, bytes)` observed since process start. The bench is
    /// single-threaded, so a process-wide counter is exact here.
    pub fn counts() -> (usize, usize) {
        (
            ALLOCS.load(Ordering::Relaxed),
            BYTES.load(Ordering::Relaxed),
        )
    }

    pub struct CountingAllocator;

    // SAFETY: forwards every call unchanged to `System`, which is itself a
    // valid `GlobalAlloc`; the only addition is two relaxed counter bumps,
    // which have no effect on the allocation contract.
    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            BYTES.fetch_add(layout.size(), Ordering::Relaxed);
            // SAFETY: `layout` is passed through unchanged from the caller.
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: `ptr`/`layout` are passed through unchanged from the caller.
            unsafe { System.dealloc(ptr, layout) }
        }
    }
}

#[global_allocator]
static GLOBAL: counting_alloc::CountingAllocator = counting_alloc::CountingAllocator;

struct NoPackages;

impl PackageProvider for NoPackages {
    fn package_files(&mut self, _: &str, _: &str) -> Result<Vec<SourceFile>, String> {
        Err("this benchmark has no packages".into())
    }
}

fn measure<T>(phase: &str, run: impl FnOnce() -> T) -> T {
    let (calls, bytes) = counting_alloc::counts();
    let result = run();
    let (end, total) = counting_alloc::counts();
    println!(
        "{phase}: {} allocations, {} bytes",
        end - calls,
        total - bytes
    );
    result
}

#[path = "common/rows.rs"]
mod rows;

fn profile(payload: usize, windowed: bool) -> (usize, usize) {
    println!("1000 rows, {payload} bytes of payload per row");
    let source = rows::rows(payload, windowed);
    let program = resolve_program_in(
        vec![SourceFile {
            name: "main.byd".into(),
            source,
        }],
        &mut NoPackages,
        Edition::BASELINE,
    );
    assert!(program.errors.is_empty(), "{:?}", program.errors);
    let Some(main) = program.views.iter().find(|v| v.name.as_str() == "Main") else {
        panic!("missing Main");
    };
    let mut interp = Interpreter::new();
    measure("load", || {
        let errors = interp.load_views(&program.views);
        assert!(errors.is_empty(), "{errors:?}");
    });
    let tree = measure("lower", || interp.lower_view(main, &["Cell", "Main"]));
    let mut frame = RenderFrame::new();
    let mut mount_bytes = 0;
    let mut last_bytes = 0;
    for (tick, phase) in [(1, "mount after tick"), (2, "settle"), (3, "unchanged")] {
        interp.set_now_ms(tick * 16);
        if tick == 1 {
            measure("initial list tick", || interp.tick());
        }
        let start = counting_alloc::counts().1;
        measure(phase, || {
            // Include the cost of recycling the previous frame.
            frame.clear();
            if tick != 1 {
                interp.tick();
            }
            interp.render(&tree, &mut frame, 1280.0, 800.0);
            last_bytes = counting_alloc::counts().1 - start;
        });
        if tick == 1 {
            mount_bytes = last_bytes;
        }
        if windowed {
            assert!((80..=100).contains(&frame.texts().len()));
        } else {
            assert_eq!(frame.texts().len(), 2000);
        }
    }
    (mount_bytes, last_bytes)
}

#[path = "common/pipeline.rs"]
mod records;
use records::pipeline;

fn profile_pipeline(payload: usize) {
    use byard_compiler::interp::env::Value;
    use byard_compiler::symbol::Symbol;

    let program = resolve_program_in(
        vec![SourceFile {
            name: "main.byd".into(),
            source: pipeline(payload),
        }],
        &mut NoPackages,
        Edition::BASELINE,
    );
    assert!(program.errors.is_empty(), "{:?}", program.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&program.views);
    let tree = interp.lower_view(&program.views[0], &["Main"]);
    let Some(n) = interp.var_signal(&Symbol::intern("n")) else {
        panic!("missing n")
    };
    let mut frame = RenderFrame::new();
    for k in 0..3 {
        interp.write_var(n, Value::Int(k));
        frame.clear();
        let mut update = || {
            interp.tick();
            interp.render(&tree, &mut frame, 1280.0, 800.0);
        };
        if k == 2 {
            measure(&format!("pipeline {payload} B"), update);
        } else {
            update();
        }
        assert_eq!(
            frame.texts()[0].text,
            format!("200 {} {}", 10 - k, 1990 + k)
        );
    }
}

#[path = "common/views.rs"]
mod views;

fn profile_first_frame() {
    let program = resolve_program_in(
        vec![SourceFile {
            name: "main.byd".into(),
            source: views::program(200),
        }],
        &mut NoPackages,
        Edition::BASELINE,
    );
    assert!(program.errors.is_empty(), "{:?}", program.errors);
    let known: Vec<_> = program.views.iter().map(|v| v.name.as_str()).collect();
    let Some(main) = program.views.iter().find(|v| v.name.as_str() == "Main") else {
        panic!("missing Main");
    };
    let mut interp = Interpreter::new();
    let mut frame = RenderFrame::new();
    measure("load 200 views", || interp.load_views(&program.views));
    let tree = measure("lower 200 views", || interp.lower_view(main, &known));
    measure("initial tick", || interp.tick());
    measure("settle, layout and emit", || {
        interp.render(&tree, &mut frame, 1280.0, 800.0);
    });
    assert_eq!(frame.texts().len(), 1600);
}

fn profile_theme() {
    use byard_compiler::interp::theme::Theme;
    let base = Theme::byard_base();
    std::hint::black_box(measure("warm base theme", Theme::byard_base));
    std::hint::black_box(measure("clone theme", || base.clone()));
}

fn main() {
    profile_theme();
    profile_pipeline(8);
    profile_pipeline(1032);
    println!("Warm up shared caches");
    profile(8, false);
    profile_first_frame();
    for windowed in [false, true] {
        println!("windowed={windowed}");
        let (small_mount, small) = profile(8, windowed);
        let (large_mount, large) = profile(1032, windowed);
        println!(
            "Mount after tick, extra payload bytes allocated: {}",
            large_mount.saturating_sub(small_mount)
        );
        println!(
            "Unchanged frame, extra payload bytes allocated: {}",
            large.saturating_sub(small)
        );
    }
}
