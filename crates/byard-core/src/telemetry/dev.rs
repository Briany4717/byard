//! The figures a developer reads about a running app's frames: the
//! `DevTelemetry` record the dev HUD draws (RFC-0030 §V3, §V4) and an inspect
//! tool is sent (RFC-0077 §6), and the functions that work them out of the
//! two threads' sample blocks.
//!
//! The record lives here, not in the dev runner, so that an app's own binary
//! can fill it for a tool, and so that every surface that shows these numbers
//! (the statusline, the HUD, Glowjar) computes them with the same functions
//! from the same samples. Two readouts of one session that disagree are worse
//! than either being wrong.
//!
//! Every figure about the app is built from [`Owner::App`] samples only. The
//! cost of the surfaces that measure it is its own figure: the HUD's under
//! [`Owner::DevTools`] and a tool's under [`Owner::Inspect`] (the
//! self-accounting erratum of RFC-0030).

use super::{Owner, Sample, SampleBlock, ScopeKind, find_scope};

/// How many bars the work sparkline holds, oldest first.
pub const SPARK_BARS: usize = 24;

/// The scope the render thread spends waiting for the display, which is not
/// work the app did (RFC-0030 §P6).
pub const IDLE_SCOPE: &str = "present.acquire";

/// One reading of a running app's frames, as the HUD draws it and an inspect
/// tool receives it.
///
/// Plain `Copy` data with nothing that allocates, so it crosses from the
/// render thread to the HUD's logic thread, or to the inspect server, without
/// a heap allocation of its own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DevTelemetry {
    /// Redraws in the last measured second.
    pub fps: u32,
    /// The frame period: the time since the frame before.
    pub frame_ns: u64,
    /// The budget the frames are measured against.
    pub budget_ns: u64,
    /// The pipeline's critical path: the longer of the two threads' app-owned
    /// work ([`work_ns`]).
    pub work_ns: u64,
    /// `interp.render`, inclusive, app-owned.
    pub interp_ns: u64,
    /// `layout.taffy`, inclusive, app-owned.
    pub layout_ns: u64,
    /// `encode.frame`, inclusive, app-owned.
    pub encode_ns: u64,
    /// Resolved GPU pass time, which arrives two frames late.
    pub gpu_ns: u64,
    /// Box-class draw instances in the last published frame.
    pub boxes: usize,
    /// Text lines.
    pub texts: usize,
    /// Vector glyphs.
    pub vectors: usize,
    /// Frames on the retained layout path, out of `window`.
    pub retained: u32,
    /// How many frames that window holds.
    pub window: u32,
    /// Per-frame work in microseconds, oldest first.
    pub spark: [u16; SPARK_BARS],
    /// What the dev runner's own surfaces cost last frame
    /// ([`Owner::DevTools`] on both threads), subtracted from everything
    /// above.
    pub hud_cost_ns: u64,
    /// What an attached inspect tool cost last frame ([`Owner::Inspect`] on
    /// both threads), subtracted from everything above as well.
    pub inspect_cost_ns: u64,
    /// Places the running program has faulted at since its last reload.
    pub faults: u32,
}

/// The inclusive time of every depth-0, app-owned sample named `scope`.
///
/// The owner filter is what stops the HUD's own `interp.render`, or a tool's
/// work, from being added to the app's when both ran on one thread in one
/// frame.
///
/// The name is looked up once, not once per sample: a scope that never ran
/// has no samples to add.
#[must_use]
pub fn scope_total(block: &SampleBlock, scope: &str) -> u64 {
    let Some(id) = find_scope(scope) else {
        return 0;
    };
    block
        .samples
        .iter()
        .filter(|s| s.depth() == 0 && s.owner() == Owner::App && s.scope == id)
        .map(Sample::duration_ns)
        .sum()
}

/// The time both threads spent waiting for the display ([`IDLE_SCOPE`]).
#[must_use]
pub fn idle_ns(logic: &SampleBlock, render: &SampleBlock) -> u64 {
    scope_total(logic, IDLE_SCOPE) + scope_total(render, IDLE_SCOPE)
}

/// The work half of a frame: the **longer** of the two threads' app-owned
/// totals, not their sum.
///
/// The logic and render threads run at once, so adding their totals would
/// report more work than the frame held; and the frame is late when either
/// thread overruns, so the critical path is the honest single figure. The
/// render thread's wait for the display is not work.
#[must_use]
pub fn work_ns(logic: &SampleBlock, render: &SampleBlock, idle_ns: u64) -> u64 {
    let app = |b: &SampleBlock| b.owner_total_ns(Owner::App);
    app(logic).max(app(render).saturating_sub(idle_ns))
}

/// Nanoseconds as milliseconds with one decimal, right-aligned in five
/// columns: `"  3.4"`. The HUD's format, so that its text keeps its width as
/// the number changes; a tool that shows the same figures trims it.
#[must_use]
pub fn fixed_ms(ns: u64) -> String {
    #[allow(clippy::cast_precision_loss, reason = "a frame time")]
    let ms = ns as f64 / 1_000_000.0;
    format!("{ms:>5.1}")
}

/// What `owner` cost on both threads.
#[must_use]
pub fn owner_cost_ns(logic: &SampleBlock, render: &SampleBlock, owner: Owner) -> u64 {
    logic.owner_total_ns(owner) + render.owner_total_ns(owner)
}

/// How long the frame's longer thread worked: [`DevTelemetry::work_ns`] on its
/// own, for what looks at every frame and shows the rest now and then.
#[must_use]
pub(crate) fn work(logic: &SampleBlock, render: &SampleBlock) -> u64 {
    work_ns(logic, render, idle_ns(logic, render))
}

/// The per-scope figures of one frame, the part of a [`DevTelemetry`] that is
/// read straight from the two threads' samples.
///
/// Every surface fills its record from this, so the HUD and a tool show the
/// same numbers for the same frame.
#[must_use]
pub fn scopes(logic: &SampleBlock, render: &SampleBlock) -> DevTelemetry {
    let idle = idle_ns(logic, render);
    DevTelemetry {
        work_ns: work_ns(logic, render, idle),
        interp_ns: scope_total(logic, "interp.render"),
        layout_ns: scope_total(logic, "layout.taffy"),
        encode_ns: scope_total(render, "encode.frame"),
        gpu_ns: render.sum_by_kind(ScopeKind::Gpu),
        hud_cost_ns: owner_cost_ns(logic, render, Owner::DevTools),
        inspect_cost_ns: owner_cost_ns(logic, render, Owner::Inspect),
        ..DevTelemetry::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::{Sample, scope_id, scope_id_tagged};

    fn block(samples: Vec<Sample>) -> SampleBlock {
        SampleBlock {
            samples,
            ..SampleBlock::default()
        }
    }

    #[test]
    fn each_figure_is_the_apps_alone() {
        let interp = scope_id_tagged("interp.render", ScopeKind::Interpreter);
        let layout = scope_id("layout.taffy");
        let encode = scope_id("encode.frame");
        let logic = block(vec![
            Sample::owned(interp, Owner::App, 0, 0, 4_000),
            Sample::owned(layout, Owner::App, 0, 4_000, 5_000),
            Sample::owned(interp, Owner::DevTools, 0, 5_000, 7_000),
            Sample::owned(interp, Owner::Inspect, 0, 7_000, 7_500),
        ]);
        let render = block(vec![
            Sample::owned(encode, Owner::App, 0, 0, 3_000),
            Sample::owned(encode, Owner::Inspect, 0, 3_000, 3_200),
        ]);
        let t = scopes(&logic, &render);
        assert_eq!(t.interp_ns, 4_000);
        assert_eq!(t.layout_ns, 1_000);
        assert_eq!(t.encode_ns, 3_000);
        assert_eq!(t.work_ns, 5_000, "the longer thread, app-owned");
        assert_eq!(t.hud_cost_ns, 2_000);
        assert_eq!(t.inspect_cost_ns, 700);
    }

    #[test]
    fn the_wait_for_the_display_is_not_work() {
        let wait = scope_id(IDLE_SCOPE);
        let encode = scope_id("encode.frame");
        let render = block(vec![
            Sample::owned(wait, Owner::App, 0, 0, 10_000),
            Sample::owned(encode, Owner::App, 0, 10_000, 12_000),
        ]);
        let logic = block(Vec::new());
        assert_eq!(idle_ns(&logic, &render), 10_000);
        assert_eq!(scopes(&logic, &render).work_ns, 2_000);
    }

    #[test]
    fn gpu_time_is_the_gpu_scopes() {
        let pass = scope_id_tagged("dev.test.gpu.pass", ScopeKind::Gpu);
        let render = block(vec![Sample::gpu_duration(pass, 900)]);
        assert_eq!(scopes(&block(Vec::new()), &render).gpu_ns, 900);
    }
}
