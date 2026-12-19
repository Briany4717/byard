//! The steady-state frame budget, enforced.
//!
//! # Why this file is the one that matters
//!
//! An audit of the incremental paths and the memory model found three
//! incremental layers that had been built, validated in isolation, and then
//! silently bypassed for entire phases without anything failing. The fixes are
//! elsewhere; this file is the only part of that work that changes whether it
//! can happen *again*.
//!
//! Every layer had unit tests. Every layer had benchmarks. What none of them
//! had was an assertion that fails when production stops taking the path, so
//! the paths went inert, stayed inert, and the only reason anyone found out was
//! that someone eventually went looking.
//!
//! # The ratchet rule
//!
//! A ceiling below may be **lowered** by any PR that improves things, quietly,
//! as part of the change.
//!
//! A ceiling may be **raised only** by a PR whose description states the new
//! value, the old value, and why the regression is acceptable. A raise with no
//! justification is a review blocker, not a merge conflict. It will be
//! tempting exactly once: the first time this file goes red on a change that
//! "obviously" should not have made anything worse. That is the moment the file
//! exists for.
//!
//! # What is enforced where
//!
//! **Allocation and counter ceilings are enforced everywhere**, because they
//! are deterministic and they are the ones that actually caught these defects.
//!
//! **Timing ceilings are advisory on CI**, shared runners are noisy, and a
//! flaky budget test gets disabled, which is strictly worse than no budget
//! test. They are recorded here and read locally.
//!
//! # Why it lives in `byard-platform`
//!
//! The reference scene is a `.byd` file, so the suite needs the compiler; the
//! GPU counters need a device. `byard-platform` is the only crate that has
//! both, and it already owns this workspace's end-to-end GPU tests. It runs
//! under the existing `cargo test --workspace` CI job, no new wiring, which
//! is also one fewer thing that can be switched off.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::atlas::layout::path_counters;
use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{RenderFrame, Viewport};
use byard_core::inspect::InspectChannel;

// ── The ceilings ───────────────────────────────────────────────────────────
//
// Recorded on Apple M2, debug build. See this file's header for the rule that
// governs changing them, and this file's git history for how they moved.

/// Heap allocations during one steady-state frame (tick + render + encode).
///
/// Not zero, and that is the honest part: PR #148's erratum established that
/// "allocation-free hot path" was never true and was never measured. It is
/// **262** on this scene on Apple M2.
///
/// The ceiling is set well above that on purpose, and the reason is written
/// down rather than left as slack: CI runs this on Linux and Windows too, and
/// the font stack underneath `glyphon` differs per platform in ways that
/// cannot be measured from here. A budget test that goes flaky gets disabled,
/// which is strictly worse than a loose one. **Whoever first reads the printed
/// count on Linux and Windows should tighten this**, lowering a ceiling needs
/// no ceremony, which is the point of a ratchet.
const MAX_ALLOCATIONS_PER_FRAME: usize = 600;

/// GPU buffers created during one steady-state frame (RFC-0033 §G5).
///
/// **Zero, and this one is not a ratchet, it is an invariant.** Raising it
/// means a pipeline started allocating GPU memory at the display rate again,
/// which is the thing RFC-0001 §2's "sin spikes de VRAM" rules out.
const MAX_GPU_BUFFER_CREATIONS_PER_FRAME: u32 = 0;

/// Full layout passes during one steady-state frame (RFC-0032 §R7).
///
/// Zero. A rebuild on a frame where nothing structural happened means the
/// retained path's eligibility broke, and every one of its clauses has a test
/// in `byard-compiler`'s `incremental_paths.rs` that will say which.
const MAX_FULL_COMPUTES_PER_FRAME: u64 = 0;

/// Retained builds opened and then discarded, per steady-state frame
/// (RFC-0032 §R4).
///
/// Zero, and it measures something none of the counters above can. A frame the
/// §R4 whitelist wrongly admits is refused by `end_retained_build` and rebuilt,
/// which is *correct*, and lands on exactly the same `clears`,
/// `full_computes` and `retained_recomputes` as a frame the whitelist rejected
/// outright. The only difference is that the build walk ran twice. Without this
/// ceiling that difference is invisible, which is how a whitelist can quietly
/// stop rejecting anything.
const MAX_RETAINED_ROLLBACKS_PER_FRAME: u64 = 0;

const W: f32 = 640.0;
const H: f32 = 480.0;
const PHYS_W: u32 = 640;
const PHYS_H: u32 = 480;

const SCENE: &str = include_str!("../fixtures/budget_scene.byd");

// ── Counting allocator ─────────────────────────────────────────────────────

/// A `System` allocator that counts allocations while armed.
///
/// Armed around exactly the region being measured, so the harness's own
/// allocations, parsing, device setup, the readback buffers, are not billed
/// to the frame.
///
/// SAFETY: a thin pass-through wrapper around `System`. Every method forwards
/// its arguments unchanged to the corresponding `System` method, which is a
/// valid `GlobalAlloc`; the only addition is a relaxed counter bump. Same
/// shape, and the same justification, as the counting allocator in
/// `byard-core`'s `benches/atlas.rs`. Test-only.
#[allow(unsafe_code)]
struct CountingAllocator;

thread_local! {
    /// Allocations on this thread while armed.
    ///
    /// **Thread-local, not global.** A process-wide counter also counts the
    /// other tests in this binary (they run in parallel), plus whatever
    /// `wgpu`'s and `tokio`'s own threads are doing, so the measurement moves
    /// depending on how the harness happens to schedule, which is the one
    /// thing a ratchet must not do. `const` initialisers keep the TLS
    /// non-lazy, so touching it from inside the allocator cannot itself
    /// allocate.
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
    static COUNTING: Cell<bool> = const { Cell::new(false) };
}

/// Bumps this thread's counter if it is armed.
///
/// `try_with` rather than `with`: during thread teardown the TLS slot is gone,
/// and a destructor that allocates must not panic the process.
fn note_allocation() {
    let armed = COUNTING.try_with(Cell::get).unwrap_or(false);
    if armed {
        let _ = ALLOCATIONS.try_with(|c| c.set(c.get() + 1));
    }
}

#[allow(unsafe_code)]
// SAFETY: see `CountingAllocator`'s doc comment.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_allocation();
        // SAFETY: forwarding an unchanged `layout` to the system allocator,
        // which is the only thing this wrapper does.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System.alloc` above with this `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note_allocation();
        // SAFETY: same contract as `dealloc`, plus a non-zero `new_size`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: CountingAllocator = CountingAllocator;

/// Runs `f` with allocation counting armed and returns how many it performed.
fn count_allocations<R>(f: impl FnOnce() -> R) -> (R, usize) {
    ALLOCATIONS.set(0);
    COUNTING.set(true);
    let out = f();
    COUNTING.set(false);
    (out, ALLOCATIONS.get())
}

// ── Harness ────────────────────────────────────────────────────────────────

fn try_device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>, byard_test_gpu::Turn)> {
    byard_test_gpu::device(byard_core::engine::device_limits)
}

fn build() -> (Interpreter, Vec<RenderNode>) {
    build_with(None)
}

/// [`build`], with inspection enabled before lowering when `inspect` is
/// given (RFC-0077), as `byard dev` does.
fn build_with(inspect: Option<&Arc<InspectChannel>>) -> (Interpreter, Vec<RenderNode>) {
    let parsed = parse(SCENE);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    if let Some(channel) = inspect {
        interp.enable_inspect(Arc::clone(channel));
    }
    let tree = interp.lower_view(&parsed.views[0], &[]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    interp.tick();
    (interp, tree)
}

fn flip(interp: &mut Interpreter, name: &str) {
    let sig = interp
        .var_signal(&Symbol::intern(name))
        .unwrap_or_else(|| panic!("the budget scene declares `{name}`"));
    let current = interp.peek(sig).as_bool().unwrap_or(false);
    interp.write_var(sig, Value::Bool(!current));
}

/// The whole per-frame path: tick, render into a fresh frame, encode, submit.
fn drive_frame(
    interp: &mut Interpreter,
    tree: &[RenderNode],
    enc: &mut EncoderSubsystem,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    frame: &mut RenderFrame,
) {
    drive_frame_with(
        interp,
        tree,
        enc,
        device,
        queue,
        target,
        frame,
        Wanted::default(),
    );
}

/// What the relay would have stamped on a frame: whether an assistive
/// technology listens (RFC-0042) and whether an inspect tool watches
/// (RFC-0077).
#[derive(Clone, Copy, Default)]
struct Wanted {
    access: bool,
    inspect: bool,
}

/// [`drive_frame`], with the flags the relay would have stamped on the frame.
#[allow(clippy::too_many_arguments)]
fn drive_frame_with(
    interp: &mut Interpreter,
    tree: &[RenderNode],
    enc: &mut EncoderSubsystem,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    frame: &mut RenderFrame,
    wanted: Wanted,
) {
    interp.tick();
    frame.clear();
    frame.set_access_wanted(wanted.access);
    frame.set_inspect_wanted(wanted.inspect);
    interp.render(tree, frame, W, H);
    let cmd = enc.encode_frame_from_relay(target, frame).unwrap();
    queue.submit(std::iter::once(cmd));
    device.poll(wgpu::PollType::wait_indefinitely()).ok();
}

fn make_target(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("frame budget target"),
        size: wgpu::Extent3d {
            width: PHYS_W,
            height: PHYS_H,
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

/// Everything a budget run needs, warmed up past the first-frame costs.
struct Warm {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    enc: EncoderSubsystem,
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    target: wgpu::Texture,
    frame: RenderFrame,
    /// Held for as long as the warmed-up encoder can draw.
    _turn: byard_test_gpu::Turn,
}

/// Builds the scene and drives enough frames that every cache, pool and arena
/// has reached this scene's high-water mark. Returns `None` with a printed
/// notice when there is no GPU.
fn warm_up() -> Option<Warm> {
    warm_up_with(None)
}

/// [`warm_up`], with inspection enabled when `inspect` is given. The warm-up
/// frames do not ask for a record.
fn warm_up_with(inspect: Option<&Arc<InspectChannel>>) -> Option<Warm> {
    let (device, queue, turn) = try_device()?;
    let mut enc = pollster::block_on(EncoderSubsystem::init(
        Arc::clone(&device),
        Arc::clone(&queue),
        wgpu::TextureFormat::Rgba8Unorm,
        1.0,
        PHYS_W,
        PHYS_H,
    ))
    .expect("encoder init");
    enc.update_viewport(Viewport::new(W, H), PHYS_W, PHYS_H, 1.0);

    let (mut interp, tree) = build_with(inspect);
    let target = make_target(&device);
    let mut frame = RenderFrame::new();

    // Warm-up must include at least one of each *kind* of change, or a cache
    // that only fills on the second colour would be billed to the first
    // measured frame.
    for i in 0..6 {
        if i % 2 == 1 {
            flip(&mut interp, "hot");
        }
        drive_frame(
            &mut interp,
            &tree,
            &mut enc,
            &device,
            &queue,
            &target,
            &mut frame,
        );
    }

    Some(Warm {
        interp,
        tree,
        enc,
        device,
        queue,
        target,
        frame,
        _turn: turn,
    })
}

macro_rules! skip_without_gpu {
    ($warm:expr) => {
        match $warm {
            Some(w) => w,
            None => {
                eprintln!("no GPU adapter, skipping the frame budget suite");
                return;
            }
        }
    };
}

// ── The ceilings, asserted ─────────────────────────────────────────────────

#[test]
fn a_steady_state_frame_stays_within_its_allocation_ceiling() {
    let mut w = skip_without_gpu!(warm_up());

    // A value-only frame: one colour changes, nothing moves.
    flip(&mut w.interp, "hot");
    let ((), allocations) = count_allocations(|| {
        drive_frame(
            &mut w.interp,
            &w.tree,
            &mut w.enc,
            &w.device,
            &w.queue,
            &w.target,
            &mut w.frame,
        );
    });

    assert!(
        allocations <= MAX_ALLOCATIONS_PER_FRAME,
        "a steady-state frame performed {allocations} heap allocations, over \
         the recorded ceiling of {MAX_ALLOCATIONS_PER_FRAME}.\n\n\
         If this is a deliberate regression, raise the ceiling *and say so in \
         the PR description*, the old value, the new value, and why. If it is \
         not deliberate, something on the per-frame path started allocating; \
         the usual causes are a `Vec` built per frame instead of reused, or a \
         cache that stopped hitting."
    );
    eprintln!("frame budget: {allocations} allocations (ceiling {MAX_ALLOCATIONS_PER_FRAME})");

    // RFC-0034: the font table rides every frame, so it is on the per-frame
    // path by construction. The reference scene declares no families, and a
    // project that declares none must pay nothing at all: the ceiling above
    // is what enforces that, and this says which table it was measuring, so a
    // later change that starts building a fresh one per frame is read as the
    // regression it is rather than as noise in the number.
    assert!(
        w.frame.fonts().is_empty(),
        "the reference scene declares no fonts; the ceiling above was \
         measured against a frame carrying some"
    );
}

#[test]
fn a_steady_state_frame_creates_no_gpu_buffers() {
    let mut w = skip_without_gpu!(warm_up());

    let before = w.enc.arena().buffer_creations();
    let grows_before = w.enc.arena().grows_this_session();
    for _ in 0..5 {
        flip(&mut w.interp, "hot");
        drive_frame(
            &mut w.interp,
            &w.tree,
            &mut w.enc,
            &w.device,
            &w.queue,
            &w.target,
            &mut w.frame,
        );
    }

    assert_eq!(
        w.enc.arena().buffer_creations() - before,
        MAX_GPU_BUFFER_CREATIONS_PER_FRAME,
        "a steady-state frame created a GPU buffer. This ceiling is not a \
         ratchet, it is RFC-0001 §2's 'sin spikes de VRAM' expressed as a \
         number, and the fix is to route the new pipeline through the instance \
         arena, not to raise it."
    );
    assert_eq!(
        w.enc.arena().grows_this_session(),
        grows_before,
        "the arena grew after warm-up on a scene of constant size"
    );
}

#[test]
fn idle_gpu_memory_stays_within_budget() {
    let _w = skip_without_gpu!(warm_up());
    let snap = byard_core::gpu::snapshot();
    let total = snap.total();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ci/budgets.toml");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    let budgets: toml::Table = text
        .parse()
        .unwrap_or_else(|e| panic!("{} is not valid TOML: {e}", path.display()));
    let ceiling = budgets
        .get("memory")
        .and_then(|s| s.get("gpu_idle_bytes"))
        .and_then(toml::Value::as_integer)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or_else(|| {
            panic!(
                "{} has no non-negative integer `gpu_idle_bytes` under [memory]",
                path.display()
            )
        });

    eprintln!(
        "idle GPU memory (frame_budget): {total} bytes \
         (redraw_target={}, instance_arena={}, glyph_atlas={}, vector_atlas={}, \
         image_cache={}, layers={}, textures={}, staging={}, package={}), \
         ceiling {ceiling} bytes",
        snap.redraw_target,
        snap.instance_arena,
        snap.glyph_atlas,
        snap.vector_atlas,
        snap.image_cache,
        snap.layers,
        snap.textures,
        snap.staging,
        snap.package,
    );
    assert!(
        total <= ceiling,
        "tracked GPU memory for the idle reference scene is {total} bytes, over the ceiling of \
         {ceiling} bytes in ci/budgets.toml [memory] gpu_idle_bytes. Raise the ceiling only on \
         purpose (see RELEASING.md), stating the old value, the new one, and why."
    );
}

#[test]
fn a_steady_state_frame_never_rebuilds_the_layout_tree() {
    let mut w = skip_without_gpu!(warm_up());

    for i in 0..5 {
        flip(&mut w.interp, "hot");
        path_counters::reset();
        drive_frame(
            &mut w.interp,
            &w.tree,
            &mut w.enc,
            &w.device,
            &w.queue,
            &w.target,
            &mut w.frame,
        );
        let counts = path_counters::snapshot();
        assert_eq!(
            counts.full_computes, MAX_FULL_COMPUTES_PER_FRAME,
            "frame {i} ran a full layout pass. Nothing structural changed, so \
             the retained path's eligibility broke, `byard-compiler`'s \
             `incremental_paths.rs` has one test per clause and will say which."
        );
        assert_eq!(counts.clears, 0, "frame {i} tore the atlas down");
        assert_eq!(counts.retained_recomputes, 1, "frame {i} skipped layout");
        assert_eq!(
            counts.retained_rollbacks, MAX_RETAINED_ROLLBACKS_PER_FRAME,
            "frame {i} opened a retained build and then threw it away, so the \
             tree was walked twice. The frame is correct and costs double; the \
             §R4 whitelist admitted something it should have rejected."
        );
        assert_eq!(
            counts.retained_attempts, 1,
            "frame {i} never opened a retained build at all"
        );
    }
}

#[test]
fn a_value_only_frame_takes_the_scissored_path() {
    let mut w = skip_without_gpu!(warm_up());

    flip(&mut w.interp, "hot");
    drive_frame(
        &mut w.interp,
        &w.tree,
        &mut w.enc,
        &w.device,
        &w.queue,
        &w.target,
        &mut w.frame,
    );

    assert!(
        w.enc.last_frame_scissored(),
        "a one-colour change repainted the whole window. The encoder's \
         incremental scissor is the third of the audit's inert layers, and a \
         timing cannot tell you it stopped being taken."
    );
    let dirty = w.frame.instances_dirty().iter().filter(|d| **d).count();
    assert_eq!(
        dirty,
        1,
        "exactly one solid box changed colour, so exactly one may be dirty; \
         {dirty} of {} were",
        w.frame.instances().len()
    );
    assert!(
        w.frame.texts().iter().all(|t| !t.dirty),
        "no text changed, so none may be re-shaped, this is the assertion \
         that stands between the scene costing 3 ms and costing 45 ms"
    );
}

#[test]
fn a_layout_affecting_frame_reaches_populate_frame_with_real_targets() {
    // RFC-0032 §R7's `targets_received > 0`, stated for the frame it is true
    // of. A *paint-only* frame correctly marks nothing, a colour is not a
    // layout input, so the criterion belongs to a frame that moves geometry.
    let mut w = skip_without_gpu!(warm_up());

    flip(&mut w.interp, "tall");
    path_counters::reset();
    drive_frame(
        &mut w.interp,
        &w.tree,
        &mut w.enc,
        &w.device,
        &w.queue,
        &w.target,
        &mut w.frame,
    );
    let counts = path_counters::snapshot();

    assert!(
        counts.populate_dirty_targets > 0,
        "a height change reached `populate_frame` with an empty dirty set, \
         the layer PR #148 found had no producer at all"
    );
    assert_eq!(
        counts.populate_dirty_matched, counts.populate_dirty_targets,
        "every target must match a live node. A ratio below 1 means the \
         targets are generation-stale, which is a different bug from passing \
         none and is why the matched count exists"
    );
    assert_eq!(counts.full_computes, 0, "and it must still not rebuild");
}

#[test]
fn an_idle_frame_marks_nothing_and_draws_nothing() {
    // The floor of the budget: a frame in which the app did nothing at all.
    // If this ever reports dirty primitives, every ceiling above is measuring
    // a frame that is doing work it should not be.
    let mut w = skip_without_gpu!(warm_up());

    path_counters::reset();
    drive_frame(
        &mut w.interp,
        &w.tree,
        &mut w.enc,
        &w.device,
        &w.queue,
        &w.target,
        &mut w.frame,
    );
    let counts = path_counters::snapshot();

    assert_eq!(counts.full_computes, 0);
    assert_eq!(counts.populate_dirty_targets, 0);
    assert!(
        w.frame.instances_dirty().iter().all(|d| !d),
        "nothing changed, so no box may be reported dirty"
    );
    assert!(w.frame.texts().iter().all(|t| !t.dirty));
}

/// RFC-0042 "Cost": with no assistive technology listening, a frame builds no
/// accessibility tree, allocates no storage for one, and allocates nothing
/// more than it did before the feature existed.
///
/// "Nothing more than before" is asserted three ways, none of which depends
/// on the machine's absolute allocation count: the build counter does not
/// move, neither the frame nor the interpreter has any accessibility storage,
/// and a frame after an assistive technology has come and gone allocates
/// exactly what a frame that never had one did. The same assertions are shown
/// able to fail by the frames that do ask, which build, allocate and leave
/// storage behind.
#[test]
fn a_frame_with_the_accessibility_flag_off_builds_no_tree_and_allocates_nothing_extra() {
    let mut w = skip_without_gpu!(warm_up());
    let drive = |w: &mut Warm, access: bool| {
        flip(&mut w.interp, "hot");
        count_allocations(|| {
            drive_frame_with(
                &mut w.interp,
                &w.tree,
                &mut w.enc,
                &w.device,
                &w.queue,
                &w.target,
                &mut w.frame,
                Wanted {
                    access,
                    inspect: false,
                },
            );
        })
        .1
    };

    let builds = byard_core::access::builds();
    let off = drive(&mut w, false);
    assert_eq!(
        byard_core::access::builds(),
        builds,
        "a frame with the flag off started building a tree"
    );
    assert!(w.frame.access().is_none());
    assert_eq!(w.frame.access_capacity(), 0, "storage for a tree was made");
    assert_eq!(w.interp.access_scratch_capacity(), 0);
    assert!(off <= MAX_ALLOCATIONS_PER_FRAME);

    // The frames that ask do build, allocate and leave storage behind, so
    // the assertions above are able to fail.
    drive(&mut w, true);
    let on = drive(&mut w, true);
    assert!(byard_core::access::builds() > builds);
    assert!(w.frame.access().is_some_and(|t| !t.nodes.is_empty()));
    assert!(w.frame.access_capacity() > 0);
    assert!(w.interp.access_scratch_capacity() > 0);
    assert!(
        on > off,
        "a frame with a tree allocated no more ({on} vs {off})"
    );

    // And when the assistive technology goes, so does the cost: the frames
    // after it allocate what they did before it came.
    let after_builds = byard_core::access::builds();
    drive(&mut w, false);
    drive(&mut w, false);
    let settled = drive(&mut w, false);
    assert_eq!(byard_core::access::builds(), after_builds);
    assert!(w.frame.access().is_none());
    assert_eq!(
        settled, off,
        "a frame after the flag went off allocates differently from one that never had it on"
    );
    eprintln!("accessibility: {off} allocations off, {on} on");
}

// ── Inspection (RFC-0077 §9) ───────────────────────────────────────────────

/// One integer of `ci/budgets.toml`, failing the test when it is missing.
fn budget(section: &str, key: &str) -> usize {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ci/budgets.toml");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    let budgets: toml::Table = text
        .parse()
        .unwrap_or_else(|e| panic!("{} is not valid TOML: {e}", path.display()));
    budgets
        .get(section)
        .and_then(|s| s.get(key))
        .and_then(toml::Value::as_integer)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or_else(|| {
            panic!(
                "{} has no non-negative integer `{key}` under [{section}]",
                path.display()
            )
        })
}

/// Flips the scene's colour and drives one frame with `wanted`, counting its
/// allocations. A frame that asked for a record has it taken and given back,
/// as the server does.
fn drive_counted(w: &mut Warm, wanted: Wanted, inspect: Option<&InspectChannel>) -> usize {
    flip(&mut w.interp, "hot");
    let ((), allocations) = count_allocations(|| {
        drive_frame_with(
            &mut w.interp,
            &w.tree,
            &mut w.enc,
            &w.device,
            &w.queue,
            &w.target,
            &mut w.frame,
            wanted,
        );
    });
    if let Some(channel) = inspect {
        if let Some(record) = channel.take() {
            channel.give_back(record);
        }
    }
    allocations
}

/// RFC-0077 §9, G05 and G06: an app with inspection enabled and no tool
/// watching pays for it nothing per frame. Its frames record nothing, hold
/// no storage for a record and allocate exactly what the same scene does in
/// an app that never enabled inspection.
#[test]
fn a_frame_with_inspect_off_records_nothing_and_allocates_nothing_extra() {
    let mut plain = skip_without_gpu!(warm_up());
    let channel = Arc::new(InspectChannel::detached());
    let mut enabled = skip_without_gpu!(warm_up_with(Some(&channel)));
    assert!(enabled.interp.inspect_enabled());
    assert!(
        enabled.interp.inspect_table_len() > 0,
        "lowering filled the table"
    );

    let base = drive_counted(&mut plain, Wanted::default(), None);
    let off = drive_counted(&mut enabled, Wanted::default(), Some(&channel));
    assert_eq!(
        channel.published(),
        0,
        "a frame nobody asked for was recorded"
    );
    assert_eq!(
        enabled.interp.inspect_record_capacity(),
        0,
        "storage for a record was made"
    );
    let ceiling = budget("inspect", "off_frame_allocations");
    let extra = off.saturating_sub(base);
    eprintln!(
        "inspect off: {off} allocations, {base} without inspect, {extra} extra (ceiling {ceiling})"
    );
    assert!(
        extra <= ceiling,
        "a frame of an app with inspection enabled and nobody watching made {extra} more \
         allocations than the same frame without it ({off} vs {base}); the ceiling is \
         {ceiling} (ci/budgets.toml [inspect] off_frame_allocations)"
    );
}

/// RFC-0077 §3 and §9: with a tool watching, the record reuses its buffers,
/// so a steady frame that records allocates what one that does not does.
/// The frames before it, which reach the record's high-water mark, are the
/// ones that may allocate, and are shown to.
#[test]
fn an_attached_steady_frame_allocates_nothing_extra() {
    let channel = Arc::new(InspectChannel::detached());
    let mut w = skip_without_gpu!(warm_up_with(Some(&channel)));
    channel.set_active(true);
    let on = Wanted {
        access: false,
        inspect: true,
    };
    let first = drive_counted(&mut w, on, Some(&channel));
    for _ in 0..4 {
        drive_counted(&mut w, on, Some(&channel));
    }
    assert!(
        w.interp.inspect_record_capacity() > 0,
        "the frames were recorded"
    );
    let off = drive_counted(&mut w, Wanted::default(), Some(&channel));
    let published = channel.published();
    let steady = drive_counted(&mut w, on, Some(&channel));
    assert_eq!(channel.published(), published + 1, "the frame was recorded");
    let ceiling = budget("inspect", "steady_frame_allocations");
    let extra = steady.saturating_sub(off);
    eprintln!(
        "inspect attached: {steady} allocations, {off} not recording, {extra} extra \
         (first recorded frame {first}, ceiling {ceiling})"
    );
    assert!(
        first > off,
        "the first record allocated nothing, so this test can not fail"
    );
    assert!(
        extra <= ceiling,
        "a steady recorded frame made {extra} more allocations than one that is not \
         recorded ({steady} vs {off}); the ceiling is {ceiling} \
         (ci/budgets.toml [inspect] steady_frame_allocations)"
    );
}

/// The interpreter's half of a frame (tick and render, no encoding), for
/// the inspect budgets on a machine with no GPU: what inspection adds is all
/// on this side, and a test that a missing adapter skips proves nothing
/// there.
struct CpuScene {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
}

impl CpuScene {
    /// The reference scene, warmed up as [`warm_up`] warms it.
    fn warm(inspect: Option<&Arc<InspectChannel>>) -> Self {
        let (interp, tree) = build_with(inspect);
        let mut scene = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
        };
        for _ in 0..6 {
            scene.drive(false, inspect.map(Arc::as_ref));
        }
        scene
    }

    /// Flips the colour and draws one frame, counting its allocations, then
    /// takes and gives back a record as the server does.
    fn drive(&mut self, inspect_wanted: bool, inspect: Option<&InspectChannel>) -> usize {
        flip(&mut self.interp, "hot");
        let ((), allocations) = count_allocations(|| {
            self.interp.tick();
            self.frame.clear();
            self.frame.set_inspect_wanted(inspect_wanted);
            self.interp.render(&self.tree, &mut self.frame, W, H);
        });
        if let Some(channel) = inspect {
            if let Some(record) = channel.take() {
                channel.give_back(record);
            }
        }
        allocations
    }
}

/// [`a_frame_with_inspect_off_records_nothing_and_allocates_nothing_extra`],
/// for the interpreter alone, which runs without a GPU.
#[test]
fn the_interpreter_with_inspect_off_allocates_nothing_extra() {
    let mut plain = CpuScene::warm(None);
    let channel = Arc::new(InspectChannel::detached());
    let mut enabled = CpuScene::warm(Some(&channel));
    let base = plain.drive(false, None);
    let off = enabled.drive(false, Some(&channel));
    assert_eq!(channel.published(), 0);
    assert_eq!(enabled.interp.inspect_record_capacity(), 0);
    let ceiling = budget("inspect", "off_frame_allocations");
    eprintln!(
        "inspect off, interpreter: {off} allocations, {base} without inspect (ceiling {ceiling} extra)"
    );
    assert!(
        off.saturating_sub(base) <= ceiling,
        "{off} allocations with inspection enabled and nobody watching, {base} without it; \
         the ceiling is {ceiling} more (ci/budgets.toml [inspect] off_frame_allocations)"
    );
}

/// [`an_attached_steady_frame_allocates_nothing_extra`], for the interpreter
/// alone, which runs without a GPU.
#[test]
fn the_interpreter_recording_a_steady_frame_allocates_nothing_extra() {
    let channel = Arc::new(InspectChannel::detached());
    let mut scene = CpuScene::warm(Some(&channel));
    channel.set_active(true);
    let first = scene.drive(true, Some(&channel));
    for _ in 0..4 {
        scene.drive(true, Some(&channel));
    }
    let off = scene.drive(false, Some(&channel));
    let published = channel.published();
    let steady = scene.drive(true, Some(&channel));
    assert_eq!(channel.published(), published + 1);
    let ceiling = budget("inspect", "steady_frame_allocations");
    eprintln!(
        "inspect attached, interpreter: {steady} allocations, {off} not recording \
         (first recorded frame {first}, ceiling {ceiling} extra)"
    );
    assert!(
        first > off,
        "the first record allocated nothing, so this test can not fail"
    );
    assert!(
        steady.saturating_sub(off) <= ceiling,
        "a steady recorded frame made {steady} allocations, one not recorded {off}; \
         the ceiling is {ceiling} more (ci/budgets.toml [inspect] steady_frame_allocations)"
    );
}

// ── The caret's blink (RFC-0041 §6) ────────────────────────────────────────
//
// The caret is the one animation a focused field runs, and it must not be an
// animation in the sense that costs anything: it is one repeating timer, one
// wake of the logic thread per phase. These tests count the wakes against the
// real timer driver, because a count taken under a fake clock says nothing
// about whether the reactor was asked for more.
//
// No GPU is involved: a wake is a result arriving for the logic thread, and
// what it costs on the GPU side is the frame the existing ceilings above
// already bound.

const FIELD_SCENE: &str = include_str!("../fixtures/text_field_scene.byd");

/// The most wakes a focused, idle field may cost per second: two, one per
/// phase of 530 ms. A ceiling, in the spirit of the ratchet above: lowering
/// it needs no ceremony and raising it needs a reason in the PR.
const MAX_FIELD_WAKES_PER_SECOND: f64 = 2.0;

/// A scene with two text fields, wired to a relay the way a window wires one.
struct FieldApp {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    relay: byard_core::relay::Relay,
    frame: RenderFrame,
}

impl FieldApp {
    fn new() -> Self {
        let parsed = parse(FIELD_SCENE);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let relay = byard_core::relay::Relay::new().expect("relay");
        let dispatcher = byard_core::bridge::Dispatcher::new(
            byard_core::bridge::ControllerRegistry::new(),
            relay.io_handle(),
            relay.io_result_sender(),
        );
        let mut interp = Interpreter::new();
        interp.set_dispatcher(dispatcher);
        interp.load_views(&parsed.views);
        let tree = interp.lower_view(&parsed.views[0], &["Main"]);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            relay,
            frame: RenderFrame::new(),
        };
        app.draw(&[]);
        app
    }

    fn draw(&mut self, events: &[byard_core::InputEvent]) {
        self.interp.dispatch_events(events);
        self.interp.tick();
        self.frame.clear();
        self.interp.render(&self.tree, &mut self.frame, W, H);
    }

    /// Puts the focus in the first field.
    fn focus(&mut self) {
        let at = |kind| byard_core::InputEvent {
            surface: byard_core::SurfaceId::MAIN,
            kind,
            pos: (100.0, 40.0),
            delta: (0.0, 0.0),
            payload: None,
            time_ms: 10,
            mods: byard_core::KeyModifiers::default(),
            ..byard_core::InputEvent::default()
        };
        self.draw(&[
            at(byard_core::EventKind::PointerDown),
            at(byard_core::EventKind::PointerUp),
        ]);
    }

    /// Everything that wakes the logic thread without input: the results the
    /// pool has delivered since the last call, applied as the logic thread
    /// would. Returns how many there were.
    fn wakes(&mut self) -> usize {
        let mut results = Vec::new();
        while let Some(r) = self.relay.try_recv_io_result() {
            results.push(r);
        }
        let n = results.len();
        if n > 0 {
            let _ = self.interp.apply_io_results(results);
            self.draw(&[]);
        }
        n
    }
}

/// Counts how many times each of `apps` is woken over `run`, polling as the
/// logic thread's loop would.
fn count_wakes(apps: &mut [&mut FieldApp], run: std::time::Duration) -> Vec<usize> {
    let start = std::time::Instant::now();
    let mut counts = vec![0; apps.len()];
    while start.elapsed() < run {
        for (app, count) in apps.iter_mut().zip(&mut counts) {
            *count += app.wakes();
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    counts
}

#[test]
fn a_focused_idle_field_wakes_the_logic_thread_at_most_twice_a_second_and_an_unfocused_one_never() {
    let mut focused = FieldApp::new();
    let mut unfocused = FieldApp::new();
    focused.focus();
    assert!(focused.interp.caret_is_blinking(), "focus starts the blink");
    assert!(
        !unfocused.interp.caret_is_blinking(),
        "a field without focus arms no timer at all"
    );

    // Two full seconds and a bit: long enough to see the rate and not one
    // lucky tick. Real time, because the claim is about the reactor.
    let run = std::time::Duration::from_millis(2300);
    let counts = count_wakes(&mut [&mut focused, &mut unfocused], run);
    let seconds = run.as_secs_f64();

    assert_eq!(counts[1], 0, "an unfocused field woke the logic thread");
    let rate = counts[0] as f64 / seconds;
    assert!(
        rate <= MAX_FIELD_WAKES_PER_SECOND,
        "a focused, idle field woke the logic thread {} times in {seconds:.1} s \
         ({rate:.2} a second), over the ceiling of {MAX_FIELD_WAKES_PER_SECOND}. The blink \
         is one timer wake per 530 ms phase and nothing in between; more means it became \
         an animation, or something else is waking it.",
        counts[0]
    );
    assert!(
        counts[0] >= 3,
        "the blink never ran: {} wakes in {seconds:.1} s",
        counts[0]
    );
    // And what a wake costs is a frame, not a stream of them: the interpreter
    // never asks for another one.
    assert!(!focused.interp.needs_another_frame());
}

#[test]
fn a_scene_with_no_text_field_keeps_no_editing_state_and_arms_nothing() {
    let (mut interp, tree) = build();
    let mut frame = RenderFrame::new();
    for _ in 0..4 {
        interp.tick();
        frame.clear();
        interp.render(&tree, &mut frame, W, H);
    }
    assert_eq!(interp.edit_state_count(), 0, "no field, no state");
    assert!(!interp.caret_is_blinking(), "no field, no timer");
    assert!(
        frame.text_input().is_none(),
        "and the platform is told there is no text input"
    );
}

/// A steady frame that draws a persistent texture allocates no more than one
/// that draws a solid box (RFC-0069 §10a).
///
/// The absolute per-frame allocation count belongs to wgpu and the font stack
/// (see [`MAX_ALLOCATIONS_PER_FRAME`]); what this can isolate is the engine's
/// own addition. The two frames below do the same amount of engine work, one
/// native view, one batch, one draw, and differ only in that the second draws
/// a persistent texture through `texture_quad` instead of a box through
/// `solid_box`. If keeping, touching or binding a persistent texture
/// allocated anything per frame, the second count would be the larger one.
#[test]
fn a_steady_frame_drawing_a_persistent_texture_allocates_no_more_than_a_plain_one() {
    use byard_core::frame::{BoxInstance, ImageFit, Transform};
    use byard_core::render::{
        Layout, NativeProps, NativeView, NativeViewId, RenderCtx, TextureDesc, TextureFormat,
        TextureKey,
    };

    /// One solid box, the baseline's whole emission.
    struct Solid;

    impl NativeProps for Solid {}

    impl NativeView for Solid {
        fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
            let pipeline = cx.pipeline::<byard_core::encoder::SolidBoxPipeline>();
            cx.emit(
                pipeline,
                &[BoxInstance {
                    rect: layout.rect,
                    color: [0.2, 0.4, 0.8, 1.0],
                    radii: [0.0; 4],
                    transform: Transform::IDENTITY,
                    smooth: 0.0,
                }],
            );
        }
    }

    /// One persistent texture, written once and drawn every frame.
    struct Textured {
        desc: TextureDesc,
        wrote: bool,
    }

    impl NativeProps for Textured {}

    impl NativeView for Textured {
        fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
            let texture = cx.texture(TextureKey::new(1), self.desc);
            if !self.wrote {
                cx.write_texture(texture.key(), (0, 0, 8, 8), vec![0x33u8; 8 * 8 * 4]);
                self.wrote = true;
            }
            cx.draw_texture(texture, layout, ImageFit::Fill);
        }
    }

    let Some((device, queue, _turn)) = try_device() else {
        eprintln!("no GPU adapter, skipping the persistent texture budget case");
        return;
    };
    let mut enc = pollster::block_on(EncoderSubsystem::init(
        Arc::clone(&device),
        Arc::clone(&queue),
        wgpu::TextureFormat::Rgba8Unorm,
        1.0,
        PHYS_W,
        PHYS_H,
    ))
    .expect("encoder init");
    enc.update_viewport(Viewport::new(W, H), PHYS_W, PHYS_H, 1.0);
    let target = make_target(&device);
    let layout = Layout::new([8.0, 8.0, 48.0, 48.0]);

    let solid_id = NativeViewId::new(1);
    let textured_id = NativeViewId::new(2);
    let mut solid = Solid;
    let mut textured = Textured {
        desc: TextureDesc::new((8, 8), TextureFormat::Rgba8Srgb),
        wrote: false,
    };
    let mut frame = RenderFrame::new();

    // Warm both paths: the first frames create the texture, the bind group and
    // the arena's buffers, which no steady frame after them pays again.
    for i in 0..4 {
        frame.clear();
        if i % 2 == 0 {
            frame.render_native(solid_id, &mut solid, layout);
        } else {
            frame.render_native(textured_id, &mut textured, layout);
        }
        frame.request_full_redraw();
        let cmd = enc
            .encode_frame_from_relay(&target, &frame)
            .expect("encode");
        queue.submit(std::iter::once(cmd));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }

    let measure = |enc: &mut EncoderSubsystem,
                   frame: &mut RenderFrame,
                   view: &mut dyn NativeView,
                   id: NativeViewId|
     -> usize {
        frame.clear();
        frame.render_native(id, view, layout);
        frame.request_full_redraw();
        count_allocations(|| {
            let cmd = enc.encode_frame_from_relay(&target, frame).expect("encode");
            queue.submit(std::iter::once(cmd));
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        })
        .1
    };

    let plain = measure(&mut enc, &mut frame, &mut solid, solid_id);
    let persistent = measure(&mut enc, &mut frame, &mut textured, textured_id);
    eprintln!("persistent texture frame: {persistent} allocations, plain: {plain}");
    assert!(
        persistent <= plain,
        "a steady frame drawing a persistent texture performed {persistent} \
         allocations against {plain} for a plain box: the texture path must add none"
    );
}

// ── A stream that says nothing (RFC-0070 §1, RFC-0046) ─────────────────────
//
// A subscription is not work while its stream is quiet: the pool task parks on
// the stream and the logic thread is not woken. This is the budget case for
// streams, beside the caret's, and like it needs no GPU: a wake is a result
// arriving on the relay, and what a frame costs once it is drawn is bounded by
// the ceilings above.

/// A stream that never yields anything.
struct Never;

impl byard_core::bridge::Stream for Never {
    type Item = Result<byard_core::bridge::HostValue, byard_core::bridge::HostValue>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::task::Poll::Pending
    }
}

/// A controller with a silent stream.
struct Quiet;

impl byard_core::bridge::Controller for Quiet {
    fn type_name(&self) -> &'static str {
        "Quiet"
    }

    fn invoke(
        &self,
        _method: &str,
        _args: Vec<byard_core::bridge::HostValue>,
    ) -> byard_core::bridge::BoxFuture<
        'static,
        Result<byard_core::bridge::HostValue, byard_core::bridge::HostValue>,
    > {
        Box::pin(async { Ok(byard_core::bridge::HostValue::Unit) })
    }

    fn stream_methods(&self) -> &'static [&'static str] {
        &["events"]
    }

    fn invoke_stream(
        &self,
        method: &str,
        _args: Vec<byard_core::bridge::HostValue>,
    ) -> Option<byard_core::bridge::BoxStream> {
        (method == "events").then(|| Box::pin(Never) as byard_core::bridge::BoxStream)
    }
}

#[test]
fn a_silent_stream_subscription_wakes_the_logic_thread_zero_times() {
    let parsed = parse(
        r#"
View Main() {
    inject Quiet as quiet
    on mount => { quiet.events() each v => {} }
    Text("x")
}
"#,
    );
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let relay = byard_core::relay::Relay::new().expect("relay");
    let mut registry = byard_core::bridge::ControllerRegistry::new();
    registry.insert(Arc::new(Quiet));
    let dispatcher =
        byard_core::bridge::Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
    let mut interp = Interpreter::new();
    interp.set_dispatcher(dispatcher);
    interp.load_views(&parsed.views);
    let tree = interp.lower_view(&parsed.views[0], &["Main"]);
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, W, H);
    assert_eq!(
        interp.outstanding_continuations(),
        1,
        "the subscription must be live for the test to mean anything"
    );
    let start = std::time::Instant::now();
    let mut wakes = 0;
    while start.elapsed() < std::time::Duration::from_millis(300) {
        while relay.try_recv_io_result().is_some() {
            wakes += 1;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(
        wakes, 0,
        "a stream with nothing to say woke the logic thread {wakes} times"
    );
}
