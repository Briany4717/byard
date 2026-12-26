//! The program: the interpreter behind the logic loop's interface, as the
//! `byard` crate has it on the desktop.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::interp::views::SharedViews;
use byard_compiler::parser::ast::root_view;
use byard_core::bridge::Dispatcher;
use byard_core::frame::{RenderFrame, TargetId};
use byard_core::relay::IoResult;
use byard_core::render::TextureLost;
use byard_core::time::Instant;
use byard_core::{Clipboard, EventKind, InputEvent, InputPayload, LogicRuntime};

use crate::bundle::{Bundle, Sources};

/// The canvas's size in logical pixels, set by the page and read by the
/// program when it lays itself out.
pub(crate) type Size = Rc<Cell<(f32, f32)>>;

/// A running program.
pub(crate) struct Program {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    start: Instant,
    size: Size,
    /// The size the last frame was laid out at.
    laid_out: (f32, f32),
    sources: Sources,
    /// The views that run, to tell what changed in the next.
    #[cfg(feature = "playground")]
    views: SharedViews,
    /// Whether they are new and were not drawn yet.
    #[cfg(feature = "playground")]
    replaced: bool,
    /// How many of the interpreter's errors have been told.
    told: usize,
}

impl Program {
    /// Lowers the bundle's views, ready for the first tick.
    pub(crate) fn new(
        bundle: Bundle,
        dispatcher: Dispatcher,
        drawn_fields: crossbeam_channel::Receiver<u64>,
        assets: &str,
        size: Size,
        clipboard: impl Clipboard + 'static,
    ) -> Self {
        let mut interp = Interpreter::new();
        interp.set_clipboard(Box::new(clipboard));
        interp.set_dispatcher(dispatcher);
        interp.set_asset_root(assets);
        interp.set_vector_ack_receiver(drawn_fields);
        for (path, field) in bundle.icons {
            interp.provide_vector(path, field);
        }
        // Before lowering: `inject Theme` is resolved then.
        interp.set_theme(bundle.theme);
        let views = SharedViews::from(bundle.views.0);
        interp.load_views(&views);
        let known: Vec<&str> = views.iter().map(|v| v.name.as_str()).collect();
        let tree = root_view(&views)
            .map(|root| interp.lower_view(root, &known))
            .unwrap_or_default();
        interp.tick();
        let mut program = Self {
            interp,
            tree,
            start: Instant::now(),
            laid_out: (0.0, 0.0),
            size,
            sources: bundle.sources,
            #[cfg(feature = "playground")]
            views,
            #[cfg(feature = "playground")]
            replaced: false,
            told: 0,
        };
        program.tell_news();
        program
    }

    /// Goes on with the views of `bundle` in place of these.
    #[cfg(feature = "playground")]
    pub(crate) fn replace(&mut self, bundle: Bundle) {
        self.set_clock();
        self.sources = bundle.sources;
        let views = SharedViews::from(bundle.views.0);
        if let Some(tree) =
            byard_compiler::interp::reload::apply_program(&mut self.interp, &self.views, &views)
        {
            self.tree = tree;
        }
        self.views = views;
        self.replaced = true;
        self.told = self.told.min(self.interp.errors().len());
    }

    /// Whether the last key pressed was of use to the program.
    pub(crate) fn took_key(&self) -> bool {
        self.interp.took_key()
    }

    /// Whether Tab, or Shift+Tab when `reverse`, goes past the program.
    pub(crate) fn leaves_by_tab(&self, reverse: bool) -> bool {
        self.interp.tab_leaves(reverse)
    }

    /// Whether anything in the program has the focus.
    pub(crate) fn has_focus(&self) -> bool {
        self.interp.has_focus()
    }

    /// Takes the focus from what has it in the program.
    pub(crate) fn release_focus(&mut self) {
        self.interp.release_focus();
    }

    /// Whether a wheel or a pinch would do anything.
    pub(crate) fn takes(&self, event: &InputEvent) -> bool {
        match &event.payload {
            Some(InputPayload::Wheel { precise, .. }) => {
                self.interp.takes_wheel(event.pos, event.delta, *precise)
            }
            _ => event.kind == EventKind::Pinch && self.interp.takes_pinch(event.pos),
        }
    }

    /// Brings the interpreter's clock to now. Before anything that may start
    /// a motion or a press: after a rest it is behind by as long as the rest.
    fn set_clock(&mut self) {
        let elapsed = u32::try_from(self.start.elapsed().as_millis()).unwrap_or(u32::MAX);
        self.interp.set_now_ms(elapsed);
    }

    /// Says in the browser's console what the program reported since the last
    /// frame, with the file and line it is about.
    fn tell_news(&mut self) {
        let faults = self.interp.take_faults();
        let errors = self.interp.errors();
        for error in errors.iter().skip(self.told).chain(&faults) {
            match self.sources.place(error.span()) {
                Some(place) => byard_core::tell!("{place}: {}", error.headline()),
                None => byard_core::tell!("{}", error.headline()),
            }
        }
        self.told = errors.len();
    }
}

impl LogicRuntime for Program {
    fn evaluate_tick(&mut self, frame: &mut RenderFrame, inputs: &[InputEvent], _: &[TargetId]) {
        self.set_clock();
        self.interp.dispatch_events(inputs);
        self.interp.tick();
        #[cfg(feature = "playground")]
        {
            self.replaced = false;
        }
        self.laid_out = self.size.get();
        let (width, height) = self.laid_out;
        self.interp.render(&self.tree, frame, width, height);
        self.tell_news();
    }

    fn apply_io_results(&mut self, results: Vec<IoResult>) -> bool {
        self.set_clock();
        self.interp.apply_io_results(results)
    }

    fn on_texture_lost(&mut self, lost: &[TextureLost]) {
        self.interp.on_texture_lost(lost);
    }

    fn wants_another_frame(&self) -> bool {
        self.interp.needs_another_frame()
    }

    fn at_rest(&self) -> Option<Duration> {
        #[allow(clippy::float_cmp, reason = "the same number, not a close one")]
        let news = self.size.get() != self.laid_out;
        #[cfg(feature = "playground")]
        let news = news || self.replaced;
        // Whatever changes the program asks for a step by itself, so there is
        // nothing to look at in between.
        (!news && self.interp.is_at_rest()).then_some(Duration::MAX)
    }

    fn is_surface_hidden(&self) -> bool {
        self.interp.is_main_hidden()
    }

    fn handles_wake(&self) -> bool {
        true
    }

    fn on_wake(&mut self, frame: bool, view: bool) {
        self.interp.on_wake(frame, view);
    }

    fn was_woken(&self) -> bool {
        self.interp.was_woken()
    }
}
