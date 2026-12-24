//! One preview in one variant, running: its interpreter, its tree and the
//! frame it last drew (RFC-0077 §7, "Drawing").
//!
//! A cell lives on the preview thread. It is made with a fresh interpreter
//! set up as `byard shot --preview` sets one up, records every frame it
//! draws (the canvas selects through the record), and is reloaded in place
//! when the program changes, keeping its `var`s across a change that does
//! not change the shape of what it draws. A panic in it is caught by the
//! thread: the cell is then stopped, and its interpreter dropped, never
//! reused.

use std::sync::Arc;

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::interp::reload::{
    ReloadKind, ViewReload, affected_views, diff_program, diff_view,
};
use byard_compiler::parser::ast::ViewDecl;
use byard_compiler::preview::Preview;
use byard_core::frame::RenderFrame;
use byard_core::inspect::{FrameRecord, InspectChannel};
use byard_core::platform::InputEvent;

use super::flow::Forced;
use super::project::Resolved;
use super::variants::Variant;

/// How far a cell's clock moves in one step at most, in ms: a thread that
/// was busy elsewhere for a second does not fast-forward an animation.
const MAX_STEP_MS: u32 = 100;

/// A preview running in one variant.
pub struct Cell {
    interp: Interpreter,
    /// What the interpreter lowers: the preview's call.
    tree: Vec<RenderNode>,
    /// The program as the cell last lowered it: its views, for the next
    /// diff, and its sources, which the spans of the cell's record are in.
    /// Shared with every cell of the same program.
    program: Arc<Resolved>,
    /// The preview as the cell last ran it.
    preview: Preview,
    variant: Variant,
    channel: Arc<InspectChannel>,
    /// The cell's clock, in ms since it started: the app clock its answers
    /// and timers run on.
    now_ms: u32,
    /// The `when`s it draws with a branch the canvas forces, by their span
    /// in the program the interpreter lowered.
    forced: Vec<byard_compiler::diagnostics::Span>,
}

/// What one step of a cell drew.
pub struct Step {
    /// Whether another frame could draw something this one did not.
    pub busy: bool,
    /// The faults the step raised, as `byard check` words them.
    pub faults: Vec<byard_compiler::CompileError>,
    /// What the frame does not fit.
    pub overflows: Vec<super::overflow::Overflow>,
}

impl Cell {
    /// Starts `preview` in `variant`, on the program `resolved`.
    ///
    /// # Errors
    ///
    /// The errors lowering the preview raised, as `byard check` would give
    /// them: the preview is then not drawn.
    pub fn start(
        resolved: &Arc<Resolved>,
        preview: &Preview,
        variant: Variant,
    ) -> Result<Self, Vec<byard_compiler::CompileError>> {
        let channel = Arc::new(InspectChannel::detached());
        channel.set_active(true);
        let mut interp = Interpreter::new();
        interp.set_asset_root(&resolved.assets);
        // The theme is the interpreter's own: each cell runs its program as
        // an app of its own would.
        interp.set_theme(resolved.theme.clone());
        interp.set_theme_dark(variant.dark);
        interp.set_caret_blink(false);
        // A preview's state is in the views its call reaches: a save keeps it.
        interp.keep_instance_state(true);
        interp.enable_inspect(Arc::clone(&channel));
        interp.set_inspect_sources(&resolved.program.source_map, &resolved.source_dir);
        interp.load_views(&resolved.views);
        interp.use_preview(preview);
        let known: Vec<&str> = resolved.views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(&preview.root, &known);
        stops(interp.errors())?;
        Ok(Self {
            interp,
            tree,
            program: Arc::clone(resolved),
            preview: preview.clone(),
            variant,
            channel,
            now_ms: 0,
            forced: Vec::new(),
        })
    }

    /// The views this cell last loaded, which a [`ProgramChange`] is
    /// worked out from.
    #[must_use]
    pub fn views(&self) -> &Arc<Vec<ViewDecl>> {
        &self.program.views
    }

    /// The program the cell last lowered, whose sources its record's spans
    /// are in.
    #[must_use]
    pub fn program(&self) -> &Arc<Resolved> {
        &self.program
    }

    /// Whether `preview`, after `change`, can be reloaded into this cell
    /// keeping its state: its answers are the same, the program injects the
    /// same controllers and no view changed shape. A change of the answers starts it again, since the calls they
    /// answer were made by the old run.
    #[must_use]
    pub fn keeps_state_across(&self, change: &ProgramChange, preview: &Preview) -> bool {
        change.compatible
            && answers_match(&self.preview, preview)
            && self.preview.controllers == preview.controllers
            && diff_view(&self.preview.root, &preview.root) == ReloadKind::ReactiveCompatible
    }

    /// Reloads the cell with the program `resolved` and its `preview`, after
    /// `change` (worked out from this cell's views), keeping every `var`
    /// (call [`keeps_state_across`](Self::keeps_state_across) first, and
    /// start a new cell when it says no). A cell the change does not reach
    /// is left as it is: its views, and their spans, are the same. Says
    /// whether it lowered again.
    ///
    /// # Errors
    ///
    /// The errors lowering raised.
    pub fn reload(
        &mut self,
        resolved: &Arc<Resolved>,
        preview: &Preview,
        change: &ProgramChange,
    ) -> Result<bool, Vec<byard_compiler::CompileError>> {
        let relower = self.preview.root != preview.root || change.affected.contains(&preview.view);
        if !relower {
            return Ok(false);
        }
        let new_views = &resolved.views;
        self.interp
            .set_inspect_sources(&resolved.program.source_map, &resolved.source_dir);
        self.interp
            .reload(&preview.root, ReloadKind::ReactiveCompatible);
        self.interp.load_views(new_views);
        let known: Vec<&str> = new_views.iter().map(|v| v.name.as_str()).collect();
        self.tree = self.interp.lower_view(&preview.root, &known);
        stops(self.interp.errors())?;
        self.program = Arc::clone(resolved);
        self.preview.clone_from(preview);
        Ok(true)
    }

    /// Draws the `when`s `forced` names with their branches, and every other
    /// with what its condition reads. Says whether that changes what the
    /// cell forces, so it draws again.
    pub fn set_forced(&mut self, forced: &[Forced]) -> bool {
        // By the program the interpreter lowered, whose spans it knows the
        // `when`s by.
        let wanted: Vec<(byard_compiler::diagnostics::Span, bool)> = forced
            .iter()
            .filter_map(|f| {
                let at = self.program.base_of(&f.file)?.checked_add(f.at)?;
                Some((byard_compiler::diagnostics::Span::new(at, at), f.take))
            })
            .collect();
        let same = wanted.len() == self.forced.len()
            && wanted
                .iter()
                .all(|(span, take)| self.interp.forced_when(*span) == Some(*take));
        if same {
            return false;
        }
        for span in self.forced.drain(..) {
            self.interp.force_when(span, None);
        }
        for (span, take) in wanted {
            self.interp.force_when(span, Some(take));
            self.forced.push(span);
        }
        true
    }

    /// The variant the cell draws in.
    #[must_use]
    pub const fn variant(&self) -> Variant {
        self.variant
    }

    /// The calls the preview made that nothing answered.
    #[must_use]
    pub fn not_run(&self) -> &[byard_compiler::preview::NotRun] {
        self.interp.not_run_in_preview()
    }

    /// Draws one frame into `frame`, after `elapsed_ms` of the cell's clock
    /// and `events`, and puts what it recorded in `record`.
    pub fn step(
        &mut self,
        frame: &mut RenderFrame,
        record: &mut FrameRecord,
        events: &[InputEvent],
        elapsed_ms: u32,
    ) -> Step {
        self.now_ms = self.now_ms.saturating_add(elapsed_ms.min(MAX_STEP_MS));
        self.interp.set_now_ms(self.now_ms);
        if !events.is_empty() {
            self.interp.dispatch_events(events);
        }
        self.interp.tick();
        frame.clear();
        frame.request_full_redraw();
        frame.set_inspect_wanted(true);
        #[allow(clippy::cast_precision_loss)]
        let (w, h) = (self.variant.size.0 as f32, self.variant.size.1 as f32);
        self.interp.render(&self.tree, frame, w, h);
        if let Some(mut taken) = self.channel.take() {
            std::mem::swap(record, &mut taken);
            self.channel.give_back(taken);
        }
        let faults = self.interp.take_faults();
        let busy = self.interp.needs_another_frame()
            || self.interp.has_background_work()
            || self.interp.outstanding_native_requests() > 0
            || self.interp.has_pending_virtual_timers();
        let interp = &self.interp;
        let overflows = super::overflow::find(record, frame, (w, h), |line, width| {
            interp.measure_line(line, width)
        });
        Step {
            busy,
            faults,
            overflows,
        }
    }
}

/// How a program changed, worked out once for every cell that ran the old
/// one.
#[derive(Debug)]
pub struct ProgramChange {
    /// No view changed shape (a `var` added, removed or retyped, a
    /// parameter or an `inject` changed), and none was removed.
    pub compatible: bool,
    /// The views that changed, spans included, and every view that calls
    /// one.
    pub affected: std::collections::HashSet<byard_compiler::symbol::Symbol>,
}

impl ProgramChange {
    /// The change from `old` to `new`.
    #[must_use]
    pub fn between(old: &[ViewDecl], new: &[ViewDecl]) -> Self {
        let compatible = diff_program(old, new).iter().all(|(_, r)| {
            matches!(
                r,
                ViewReload::Patch(ReloadKind::ReactiveCompatible) | ViewReload::Added
            )
        });
        Self {
            compatible,
            affected: affected_views(old, new),
        }
    }
}

/// The errors among `found` that keep a preview from being drawn, with the
/// warnings told beside them; a program with only warnings runs.
fn stops(found: &[byard_compiler::CompileError]) -> Result<(), Vec<byard_compiler::CompileError>> {
    if found.iter().all(byard_compiler::CompileError::is_warning) {
        return Ok(());
    }
    let mut found = found.to_vec();
    found.sort_by_key(byard_compiler::CompileError::is_warning);
    Err(found)
}

/// Whether two previews give the same answers: spans move with every edit
/// above them, and what is answered is the rest.
fn answers_match(a: &Preview, b: &Preview) -> bool {
    use byard_compiler::parser::span_eq::SpanEq;
    a.answers.span_eq(&b.answers)
}
