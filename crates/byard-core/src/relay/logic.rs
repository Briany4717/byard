//! One turn of the logic loop, apart from what turns it (RFC-0082 §1).
//!
//! On native targets a thread of its own calls [`LogicLoop::step`] and parks
//! for as long as the [`Pace`] says
//! ([`Relay::spawn_logic_from_view`](super::Relay::spawn_logic_from_view)). A
//! page has one thread and may not block it, so there the host calls `step`
//! from an animation frame and, when the pace says so, stops asking for more.
//! What a tick does, and in which order, is the same code in both.

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use super::Relay;
use crate::LogicRuntime;

/// When the next [`step`](LogicLoop::step) is worth taking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    /// Input, an async result or a wake was just applied: more of the same
    /// burst may be waiting, so at once.
    Now,
    /// Only something that moves by itself asked for this frame, an
    /// animation or a measure to settle: once it has been drawn.
    Frame,
    /// Nothing happened in this one, and nothing will in the next until
    /// something is queued.
    Rest,
}

/// A program and what its loop remembers from one tick to the next.
///
/// `R` is the program: `dyn LogicRuntime` on the logic thread, which is handed
/// a box, and the host's own type where there is no thread to cross.
pub struct LogicLoop<R: LogicRuntime + ?Sized> {
    // First, so it is dropped before the relay its handles lead to.
    runtime: Box<R>,
    relay: Arc<Relay>,
    /// The hash of the accessibility tree last published, if any.
    last_tree: Option<u64>,
    /// Decided once: whether the program has windows of its own.
    multi: bool,
    /// Whether the single surface of a single-surface program is currently
    /// hidden (RFC-0072 §3).
    hidden: bool,
    /// Whether the last tick asked for another frame. Seeded `true`: before
    /// the first tick, a host draws as if it did.
    moving: bool,
    /// Reused across ticks: the textures the render thread evicted.
    texture_lost: Vec<crate::render::TextureLost>,
}

impl<R: LogicRuntime + ?Sized> LogicLoop<R> {
    /// The loop of `runtime`, reading its input from `relay` and publishing
    /// its frames there. Nothing runs until the first [`step`](Self::step).
    #[must_use]
    pub fn new(relay: Arc<Relay>, runtime: Box<R>) -> Self {
        Self {
            multi: runtime.multi_surface(),
            runtime,
            relay,
            last_tree: None,
            hidden: false,
            moving: true,
            texture_lost: Vec::new(),
        }
    }

    /// The program.
    #[must_use]
    pub fn runtime(&self) -> &R {
        &self.runtime
    }

    /// The program, for a host that turns its loop: what it changes shows with
    /// the next [`step`](Self::step).
    #[must_use]
    pub fn runtime_mut(&mut self) -> &mut R {
        &mut self.runtime
    }

    /// Whether another step now would give the frame already published:
    /// nothing is queued and the program is [at rest](LogicRuntime::at_rest).
    /// If so, how long it may sleep before it looks at what does not signal.
    #[must_use]
    pub fn at_rest(&self) -> Option<Duration> {
        if self.relay.has_queued_work() {
            return None;
        }
        self.runtime.at_rest()
    }

    /// One tick: wakes, lost textures, async results, input, then evaluate and
    /// publish. Never blocks.
    pub fn step(&mut self) -> Pace {
        let Self {
            relay,
            runtime,
            texture_lost,
            ..
        } = self;
        let (frame_woken, view_woken) = relay.take_wakes();
        if frame_woken || view_woken {
            runtime.on_wake(frame_woken, view_woken);
        }
        // Persistent textures evicted since the last tick (RFC-0069 §10a),
        // handed to the views that owned them before this tick draws again.
        texture_lost.clear();
        relay.drain_texture_lost(texture_lost);
        if !texture_lost.is_empty() {
            runtime.on_texture_lost(texture_lost);
        }
        // Tick step 0 (RFC-0028 §6): apply everything the async pool completed
        // *before* input is processed and before the pull, so a reply and a
        // same-tick input mark together and the frame reflects both
        // coherently. A result that lands mid-frame simply waits for the next
        // tick; it never arrives mid-pull, which is what makes the tick the
        // consistency boundary D1 promises.
        let mut results = Vec::new();
        while let Some(result) = relay.try_recv_io_result() {
            results.push(result);
        }
        let applied = (!results.is_empty() && runtime.apply_io_results(results))
            || runtime.advance_timers(crate::time::Instant::now());
        let mut inputs = Vec::new();
        while let Ok(ev) = relay.input_rx.try_recv() {
            inputs.push(ev);
        }
        let had_input = !inputs.is_empty();
        let (tree_changed, painted) = self.paint(&inputs, applied);

        let Self { relay, runtime, .. } = self;
        let more = runtime.wants_another_frame();
        let wake = runtime.next_wake();
        *relay
            .next_wake
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = wake;
        if let Some(req) = runtime.take_drag_out() {
            relay.push_drag_out(req);
        }
        let woken = if runtime.handles_wake() {
            runtime.was_woken()
        } else {
            frame_woken || view_woken
        };

        // Idle throttle: a UI with no pending input re-publishes an identical
        // frame every iteration, so a tight `yield_now` spin would peg a core
        // at 100% (heat → thermal throttling → sluggish input). When input
        // *is* waiting we loop at full speed so bursts drain immediately; only
        // an idle tick parks briefly, capping idle CPU while keeping
        // first-input latency under one short park. (RFC-0001 leaves pacing to
        // the caller.)
        // The frame in which motion stops (the first frame too: a host keeps
        // drawing until it hears otherwise) is published after the host saw
        // its last "keep going", so nothing would ask for it to be drawn. A
        // compositor that sends no event of its own, Wayland before the window
        // first maps, would then never show it.
        let settled = self.moving && !more;
        self.moving = more;
        if tree_changed || settled {
            relay.wake_renderer();
        }
        let news = had_input || applied || woken;
        if !((painted && news) || more) {
            return Pace::Rest;
        }
        // The frame just published reflects this input, an async result, or an
        // explicit `Wake` from another thread. Either way, wake an
        // event-driven (`Wait`-mode) render thread so it presents the update
        // now rather than showing the stale frame until the next unrelated OS
        // event.
        //
        // The `applied` half is RFC-0029 §2: without it a network reply or a
        // timer tick would update state and then sit unseen, which reads as
        // "the app ignored the response" and is indistinguishable from a bug
        // in the request.
        //
        // `more` is the same promise for a change with no event behind it at
        // all: an animation in flight, or an `on measure` whose write only the
        // next tick shows.
        relay.wake_renderer();
        if news { Pace::Now } else { Pace::Frame }
    }

    /// Evaluates the program over `inputs` and publishes what it draws.
    /// Returns whether an accessibility tree changed and whether anything was
    /// published.
    fn paint(&mut self, inputs: &[crate::InputEvent], applied: bool) -> (bool, bool) {
        let Self { relay, runtime, .. } = self;
        if self.multi {
            // RFC-0068 §5: each surface that has something new is painted into
            // a frame of its own and published to its slot by the runtime; a
            // surface with nothing new costs nothing and wakes nothing.
            let tick = runtime.evaluate_surfaces(relay, inputs);
            for change in runtime.take_menu_changes() {
                relay.push_menu_change(change);
            }
            return (tick.access_changed, tick.painted > 0);
        }
        if self.hidden && inputs.is_empty() && !applied {
            return (false, false);
        }
        let mut frame = relay.acquire_recycled();
        // The reactive interpreter computes its own dirty set; the
        // engine-level dirty-target plumbing is wired in a later phase, so
        // pass an empty slice for now.
        runtime.evaluate_tick(&mut frame, inputs, &[]);
        for change in runtime.take_menu_changes() {
            relay.push_menu_change(change);
        }
        self.hidden = runtime.is_surface_hidden();
        if self.hidden {
            return (false, false);
        }
        // RFC-0042: a tree that differs from the last one sent is news the
        // render thread must hear, even on an idle tick with no input, or the
        // platform would learn of it only at the next redraw for some other
        // reason. `None` (the common case) costs nothing.
        let tree_hash = frame.access().map(crate::access::AccessTree::content_hash);
        let tree_changed = tree_hash.is_some() && tree_hash != self.last_tree;
        self.last_tree = tree_hash;
        relay.publish(frame);
        (tree_changed, true)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::frame::{RenderFrame, TargetId};
    use crate::relay::IoResult;
    use crate::{InputEvent, LogicRuntime};

    /// Moves for `moving` ticks after each input, and counts its ticks.
    #[derive(Default)]
    struct Program {
        ticks: usize,
        moving: usize,
        results: usize,
    }

    impl LogicRuntime for Program {
        fn evaluate_tick(&mut self, _: &mut RenderFrame, inputs: &[InputEvent], _: &[TargetId]) {
            self.ticks += 1;
            self.moving = self.moving.saturating_sub(1);
            if !inputs.is_empty() {
                self.moving = 2;
            }
        }

        fn apply_io_results(&mut self, results: Vec<IoResult>) -> bool {
            self.results += results.len();
            true
        }

        fn wants_another_frame(&self) -> bool {
            self.moving > 0
        }

        fn at_rest(&self) -> Option<Duration> {
            (self.moving == 0).then_some(Duration::MAX)
        }
    }

    /// A loop with nobody's thread behind it, and how often it asked for a
    /// step and for a drawing.
    fn looped() -> (
        Arc<Relay>,
        LogicLoop<Program>,
        Arc<AtomicUsize>,
        Arc<AtomicUsize>,
    ) {
        let relay = Arc::new(Relay::new().unwrap());
        let count = |set: &dyn Fn(crate::relay::FrameWaker)| {
            let calls = Arc::new(AtomicUsize::new(0));
            let counted = Arc::clone(&calls);
            set(Arc::new(move || {
                counted.fetch_add(1, Ordering::Relaxed);
            }));
            calls
        };
        let steps = count(&|waker| relay.set_logic_waker(waker));
        let draws = count(&|waker| relay.set_frame_waker(waker));
        let logic = LogicLoop::new(Arc::clone(&relay), Box::new(Program::default()));
        (relay, logic, steps, draws)
    }

    fn taken(count: &AtomicUsize) -> usize {
        count.swap(0, Ordering::Relaxed)
    }

    /// The first frame is drawn, and then a program in which nothing happens
    /// asks its host for nothing.
    #[test]
    fn a_program_comes_to_rest_after_its_first_frame() {
        let (relay, mut logic, steps, draws) = looped();
        assert_eq!(logic.step(), Pace::Rest);
        assert!(relay.current().is_some(), "a frame was published");
        assert_eq!(taken(&draws), 1);
        assert!(logic.at_rest().is_some());
        assert_eq!(taken(&steps), 0);
    }

    /// Input asks for a step, the step says at which pace to go on, and the
    /// frame in which the motion ends is drawn like the ones before it.
    #[test]
    fn input_wakes_a_loop_at_rest_until_what_it_started_ends() {
        let (relay, mut logic, steps, draws) = looped();
        logic.step();
        taken(&draws);

        relay.push_input(InputEvent::default());
        assert_eq!(taken(&steps), 1);
        assert!(logic.at_rest().is_none(), "the input is waiting");

        assert_eq!(logic.step(), Pace::Now, "more of the same may follow");
        assert!(logic.at_rest().is_none(), "it moves");
        assert_eq!(logic.step(), Pace::Frame);
        assert_eq!(taken(&draws), 2);
        assert_eq!(logic.step(), Pace::Rest);
        assert_eq!(taken(&draws), 1, "the frame it stopped in");
        assert!(logic.at_rest().is_some());
        assert_eq!(taken(&steps), 0);
    }

    /// A host that turns the loop draws what it published, and that is no
    /// news: a step for each frame drawn would be a second one laid out for
    /// every change, that shows nothing.
    #[test]
    fn drawing_a_frame_asks_for_no_step() {
        let (relay, mut logic, steps, _) = looped();
        logic.step();
        taken(&steps);
        let version = relay.current().unwrap().version();
        relay.mark_rendered(version);
        assert_eq!(taken(&steps), 0);
        assert!(logic.at_rest().is_some());
    }

    /// A reply from the pool wakes the loop as input does, and is applied in
    /// the step it asked for.
    #[test]
    fn a_result_wakes_a_loop_at_rest() {
        let (relay, mut logic, steps, draws) = looped();
        logic.step();
        taken(&draws);

        relay.io_result_sender().send(Box::new(7_u32)).unwrap();
        assert_eq!(taken(&steps), 1);
        assert_eq!(logic.step(), Pace::Now);
        assert_eq!(logic.runtime().results, 1);
        assert_eq!(taken(&draws), 1);
        assert!(logic.at_rest().is_some());
        assert_eq!(logic.runtime().ticks, 2);
    }
}
