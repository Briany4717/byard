//! Wiring elements to the outside: input events and native views
//! (RFC-0012, RFC-0039).
//!
//! At paint, an element's `tap`, `pointer_*`, `key_*`, `focus` and the other
//! event attributes are lowered to actions and registered on the router
//! against the element's rect, together with the focus sugar that rides a
//! `focused:` signal. `dispatch_events` is the other direction: it takes the
//! platform's input events, lets the IME and the native views see them first,
//! and routes the rest.
//!
//! A package element is drawn by a native view the host provides. The
//! interpreter owns the instance for as long as the lowered node lives
//! (mounting it at lower time, so a re-lower is its unmount), hands it the
//! props the element wrote, offers it the pointer events that land on it, and
//! places the controller requests it issued through the same queue and
//! dispatcher an action's call uses.

use super::scroll::ScrollDrag;
use super::{Interpreter, NativeEntry, PerfWarning};
use crate::diagnostics::CompileError;
use crate::interp::bridge::host_to_value;
use crate::interp::env::Value;
use crate::parser::ast::{Attr, AttrKind, Expr, StrPart};
use byard_core::access::AccessRole;

/// Stands in for a view whose registration went missing between checking and
/// lowering (RFC-0039).
///
/// It draws nothing, and it exists so the slot table stays index-aligned with
/// the lowered tree: the diagnostic beside it is what tells the author, and a
/// missing entry here would silently shift every later view's slot onto the
/// wrong instance.
struct MissingNativeView;

impl byard_core::render::NativeProps for MissingNativeView {}

impl byard_core::render::NativeView for MissingNativeView {
    fn render(
        &mut self,
        _layout: byard_core::render::Layout,
        _cx: &mut byard_core::render::RenderCtx<'_>,
    ) {
    }
}

/// A gesture event's record, from its field names and values (RFC-0073 §3):
/// the same shape as any other byld record, so `e.phase` is an ordinary field.
fn gesture_record(fields: &[(&str, Value)]) -> Value {
    Value::Record(
        fields
            .iter()
            .map(|(name, value)| (crate::symbol::Symbol::intern(name), value.clone()))
            .collect(),
    )
}

/// A gesture phase as the text a handler compares with `.began` and the rest.
fn phase_name(phase: byard_core::GesturePhase) -> Value {
    Value::Str(phase.as_str().to_string())
}

/// One outstanding controller request a native view issued (RFC-0039).
#[derive(Clone, Copy)]
pub(super) struct NativeRequest {
    /// Which view asked.
    pub(super) slot: usize,
    /// The view table's generation when it asked.
    pub(super) generation: u64,
    /// The key the view chose, handed back with the answer.
    pub(super) key: byard_core::render::RequestKey,
}

/// A native view laid out in the last render (RFC-0039), and where.
///
/// The event half of the ABI: an input event is offered to the views under the
/// pointer, innermost first, and a view that says [`Handled::Yes`] stops it, so
/// a package widget takes part in routing under the rules an intrinsic follows
/// rather than beside them.
///
/// [`Handled::Yes`]: byard_core::render::Handled::Yes
#[derive(Clone, Copy)]
pub(super) struct NativeTarget {
    /// Which live view, by slot.
    pub(super) slot: usize,
    /// The element index the view was lowered as, when it has one, so a
    /// keyboard event addressed to focus can find it (RFC-0069 §10c).
    pub(super) elem: Option<u32>,
    /// Where a pointer is on it, in logical pixels: grown when it is small
    /// (RFC-0003 E8) and cut where it is scrolled out of sight.
    pub(super) rect: crate::interp::intrinsics::Rect,
    /// Where it is itself, which is what it is told places from.
    pub(super) own: crate::interp::intrinsics::Rect,
    /// What moved both of them on the way to the window, but for scrolling
    /// (RFC-0011).
    pub(super) frame: Option<byard_core::frame::Transform>,
    /// How many event handlers had been registered when the view was drawn.
    /// Handlers are registered in paint order, so any registered after this
    /// point belong to elements drawn over the view.
    pub(super) drawn_at: usize,
}

impl Interpreter {
    fn route_keys(&mut self, comp_events: Vec<super::events::InputEvent>) {
        // Whatever no focused element claimed goes on to the program-wide
        // shortcut table (RFC-0071 §2): one hash lookup, wherever focus is.
        let unhandled = self
            .router
            .dispatch_tick(&mut self.ctx, Some(&self.atlas), comp_events);
        for ev in unhandled {
            if let Some(Value::Str(key)) = &ev.value {
                self.shortcut_ran |= self.fire_shortcut(ev.mods, key);
            }
        }
    }

    /// Registers handlers for all event-kind attrs (`#[tap => …]`, etc.).
    /// Places this frame's native-view controller requests (RFC-0039).
    ///
    /// A view named a controller and a method; from here the request is
    /// indistinguishable from one an action raised, because it *is* one: the
    /// same queue, the same dispatcher, the same reply channel. What is extra
    /// is the note of who to hand the answer to, which is the whole of the
    /// "async across the boundary" surface.
    pub(super) fn dispatch_native_calls(&mut self, frame: &mut byard_core::frame::RenderFrame) {
        let owners = std::mem::take(&mut self.native_call_owners);
        if owners.is_empty() {
            // Nothing asked for anything, which is the steady state of every
            // widget that is not fetching something.
            frame.take_native_calls();
            return;
        }
        let calls = frame.take_native_calls();
        for (slot, range) in owners {
            for call in calls.get(range).into_iter().flatten() {
                let Some(controller) = self.controller_id_by_name(&call.controller) else {
                    // A view asking for a controller the app never provided is
                    // an assembly mistake, and a silent no-answer is the worst
                    // possible way to learn about it.
                    self.perf_warnings.push(PerfWarning::UnprovidedNativeCall {
                        controller: call.controller.clone(),
                        method: call.method.clone(),
                    });
                    continue;
                };
                let continuation = self.open_native_continuation(slot, call.key);
                self.queue_native_call(controller, &call.method, call.args.clone(), continuation);
            }
        }
        self.drain_calls();
    }

    /// Queues the handlers of `attrs` for what the element's view raised, with
    /// the scope the element was written in back in place.
    #[inline(never)]
    pub(super) fn queue_raised(&mut self, attrs: &[Attr], raised: Vec<byard_core::render::Raised>) {
        for byard_core::render::Raised { event, value } in raised {
            let handler = attrs.iter().find_map(|attr| match &attr.kind {
                AttrKind::Event { payload, action } if attr.name.as_str() == event => {
                    Some((action, payload.clone()))
                }
                _ => None,
            });
            if let Some((action, payload)) = handler
                && let Ok(action) = self.lower_action(action, payload)
            {
                self.native_raised.push((action, host_to_value(&value)));
            }
        }
    }

    /// Runs the handlers of what this frame's native views raised: after the
    /// walk, which reads the state they write, so the next frame shows it.
    pub(super) fn run_raised(&mut self) {
        self.measure_fired |= !self.native_raised.is_empty();
        for (mut action, value) in std::mem::take(&mut self.native_raised) {
            action(&mut self.ctx, Some(&value));
        }
    }

    /// Offers each event to the native views under the pointer, innermost
    /// first, and reports which events a view took (RFC-0039 × RFC-0003).
    ///
    /// An element drawn over a view that takes presses where the pointer is
    /// (a button over a map) gets the event instead: the view is not offered
    /// it at all, as an intrinsic underneath would not be.
    ///
    /// Innermost first is "last recorded first": the render walk is
    /// depth-first, so a view nested inside another was pushed after it, and
    /// walking the targets in reverse is the same front-to-back order the
    /// router's own hit testing uses.
    ///
    /// A keyboard, text or change event has no position (hosts send it at the
    /// origin), so it is offered to no view here; a view that wants keys gets
    /// them the way an intrinsic does, through the focus path, and inventing a
    /// second rule for package elements is exactly the divergence this ABI
    /// exists to avoid.
    fn dispatch_to_native_views(&mut self, events: &[byard_core::InputEvent]) -> Vec<bool> {
        use byard_core::render::{Event as ViewEvent, Handled, Layout};

        let mut consumed = vec![false; events.len()];
        if self.native_targets.is_empty() {
            return consumed;
        }
        let targets = self.native_targets.clone();
        // RFC-0069 §10c: the event a native view sees carries what the engine
        // knows about the gesture, not just where it was. All of it is `Copy`,
        // so adding it allocates nothing per event.
        let view_event = |ev: &byard_core::InputEvent, local: (f32, f32)| {
            let (phase, precise) = ev.gesture();
            ViewEvent {
                kind: ev.kind,
                local,
                delta: ev.delta,
                payload: ev.payload.clone(),
                modifiers: ev.mods,
                button: ev.button,
                pointer: ev.pointer,
                clicks: ev.clicks,
                phase,
                precise,
                physical: ev.physical,
                repeat: ev.repeat,
            }
        };
        for (i, ev) in events.iter().enumerate() {
            if !ev.kind.is_positional() {
                // Keys, text and composition have no position: they go to the
                // focused element, and to a native view only when that element
                // is the view (RFC-0069 §10c). With nothing focused they go to
                // the view that asked for what nobody has.
                // The window losing the keyboard goes the same way, so a view
                // can let go of the keys it was told are down.
                if !matches!(
                    ev.kind,
                    byard_core::EventKind::KeyDown
                        | byard_core::EventKind::KeyUp
                        | byard_core::EventKind::TextInput
                        | byard_core::EventKind::Composition
                        | byard_core::EventKind::CompositionCommit
                        | byard_core::EventKind::CompositionEnd
                        | byard_core::EventKind::WindowFocus
                ) {
                    continue;
                }
                let target = match self.router.focused() {
                    Some(focused) => targets.iter().find(|t| t.elem == Some(focused)),
                    None => targets.iter().rev().find(|t| {
                        self.native_views
                            .get(t.slot)
                            .and_then(Option::as_ref)
                            .is_some_and(|entry| entry.view.takes_loose_keys())
                    }),
                };
                let Some(target) = target else {
                    continue;
                };
                let r = target.own;
                let Some(entry) = self
                    .native_views
                    .get_mut(target.slot)
                    .and_then(Option::as_mut)
                else {
                    continue;
                };
                let mut cx = byard_core::render::EventCtx::new();
                let handled = entry.view.on_event(
                    &view_event(ev, (0.0, 0.0)),
                    Layout::new([r.x, r.y, r.w, r.h]),
                    &mut cx,
                );
                entry.raised.extend(cx.take_raised());
                if handled == Handled::Yes && ev.kind != byard_core::EventKind::WindowFocus {
                    consumed[i] = true;
                }
                continue;
            }
            let moves = matches!(
                ev.kind,
                byard_core::EventKind::PointerMove | byard_core::EventKind::Hover
            );
            // A press no view took is of what is there until it ends: a window that
            // is dragged by its bar, with the pointer ahead of it.
            if self.held_elsewhere(ev) {
                continue;
            }
            let mut offered = Vec::new();
            let held = self.capturing_view(ev);
            for target in targets.iter().rev() {
                let r = target.rect;
                let (px, py) = crate::interp::events::local_point(target.frame, ev.pos);
                let captured = held == Some(target.slot);
                if held.is_some() && !captured {
                    continue;
                }
                let outside = px < r.x || px >= r.x + r.w || py < r.y || py >= r.y + r.h;
                if outside && !captured {
                    continue;
                }
                // Something drawn over the view that takes presses here gets
                // this one: what is on top is what the pointer is on.
                if !captured && self.router.claims_pointer_from(ev.pos, target.drawn_at) {
                    break;
                }
                let Some(entry) = self
                    .native_views
                    .get_mut(target.slot)
                    .and_then(Option::as_mut)
                else {
                    continue;
                };
                if moves {
                    offered.push(target.slot);
                }
                let own = target.own;
                let layout = Layout::new([own.x, own.y, own.w, own.h]);
                let mut cx = byard_core::render::EventCtx::new();
                let handled =
                    entry
                        .view
                        .on_event(&view_event(ev, layout.local((px, py))), layout, &mut cx);
                entry.raised.extend(cx.take_raised());
                if let Some(icon) = cx.cursor()
                    && let Some(slot_cursor) = self.native_cursors.get_mut(target.slot)
                {
                    *slot_cursor = Some(icon);
                }
                if cx.is_pointer_captured() && ev.kind == byard_core::EventKind::PointerDown {
                    self.native_captures.push((ev.pointer, target.slot));
                }
                // A pointer that is held is nobody else's, taken or not.
                if handled == Handled::Yes || captured {
                    consumed[i] = true;
                    break;
                }
            }
            if moves {
                self.leave_native_views(&targets, ev, offered, &view_event);
            }
            if !consumed[i] && ev.kind == byard_core::EventKind::PointerDown {
                self.native_strangers.push(ev.pointer);
            }
        }
        consumed
    }

    /// Tells the views that had the pointer of `ev` and were not `offered` it
    /// that it left them, and remembers who has it now.
    fn leave_native_views(
        &mut self,
        targets: &[NativeTarget],
        ev: &byard_core::InputEvent,
        offered: Vec<usize>,
        view_event: &impl Fn(&byard_core::InputEvent, (f32, f32)) -> byard_core::render::Event,
    ) {
        use byard_core::render::{EventCtx, Layout};

        let had = self
            .native_hovers
            .iter()
            .position(|(pointer, _)| *pointer == ev.pointer)
            .map(|at| self.native_hovers.swap_remove(at).1)
            .unwrap_or_default();
        for slot in had.iter().filter(|slot| !offered.contains(slot)) {
            // One that is no longer drawn has nowhere to be left from.
            let Some(target) = targets.iter().find(|t| t.slot == *slot) else {
                continue;
            };
            let Some(entry) = self.native_views.get_mut(*slot).and_then(Option::as_mut) else {
                continue;
            };
            let own = target.own;
            let layout = Layout::new([own.x, own.y, own.w, own.h]);
            let local = layout.local(crate::interp::events::local_point(target.frame, ev.pos));
            let mut event = view_event(ev, local);
            event.kind = byard_core::EventKind::PointerExit;
            entry.view.on_event(&event, layout, &mut EventCtx::new());
        }
        if !offered.is_empty() {
            self.native_hovers.push((ev.pointer, offered));
        }
    }

    /// Whether the pointer of `ev` was pressed where no view took it, and `ev` is a
    /// move or the release that ends it. A press ends whatever a release that
    /// never came left behind.
    fn held_elsewhere(&mut self, ev: &byard_core::InputEvent) -> bool {
        use byard_core::EventKind::{Hover, PointerDown, PointerMove, PointerUp};

        let Some(at) = self
            .native_strangers
            .iter()
            .position(|pointer| *pointer == ev.pointer)
        else {
            return false;
        };
        if matches!(ev.kind, PointerDown | PointerUp) {
            self.native_strangers.swap_remove(at);
        }
        matches!(ev.kind, PointerMove | Hover | PointerUp)
    }

    /// The slot of the view that keeps the pointer of `ev`, when one does and
    /// `ev` is a move or the release that ends it. A press ends whatever a
    /// release that never came left behind, and so does the view's end.
    fn capturing_view(&mut self, ev: &byard_core::InputEvent) -> Option<usize> {
        use byard_core::EventKind::{Hover, PointerDown, PointerMove, PointerUp};

        if !matches!(ev.kind, PointerDown | PointerUp | PointerMove | Hover) {
            return None;
        }
        let at = self
            .native_captures
            .iter()
            .position(|(pointer, _)| *pointer == ev.pointer)?;
        let (_, slot) = self.native_captures[at];
        let shown = self.native_targets.iter().any(|t| t.slot == slot);
        if !shown || matches!(ev.kind, PointerDown | PointerUp) {
            self.native_captures.swap_remove(at);
        }
        (shown && ev.kind != PointerDown).then_some(slot)
    }

    /// Makes this element's native-view instance and returns its slot
    /// (RFC-0039).
    ///
    /// Called at lower time, which is the element's birth: the view exists for
    /// as long as this lowered node does, and a re-lower (a hot reload, a
    /// structural change) drops it, which is its unmount. There is no separate
    /// bookkeeping to keep in step, and therefore nothing to get out of step
    /// (an extension never keeps a resource alive past its owning scope).
    pub(super) fn mount_native_view(
        &mut self,
        name: &str,
        span: crate::diagnostics::Span,
        contract: std::rc::Rc<super::intrinsics::Contract>,
    ) -> usize {
        let slot = self.native_views.len();
        let id = byard_core::render::NativeViewId::new(self.next_native_view_id);
        self.next_native_view_id = self.next_native_view_id.wrapping_add(1);
        let instance = match contract.as_ref() {
            super::intrinsics::Contract::Declared(_) => {
                Some(Box::new(byard_core::render::registry::StandIn)
                    as Box<dyn byard_core::render::NativeView>)
            }
            super::intrinsics::Contract::Linked { .. } => {
                byard_core::render::registry::create(name)
            }
        };
        if let Some(mut view) = instance {
            let wake_slot = std::sync::Arc::new(byard_core::relay::WakeSlot::new());
            let wake = self.wake_hub.wake_for(&wake_slot);
            let pool = self
                .bridge
                .dispatcher
                .as_ref()
                .map(byard_core::bridge::Dispatcher::pool);
            let cx = byard_core::render::AttachCtx::with_shared(&wake, &self.native_shared)
                .on(&self.clipboard, pool);
            view.attach(&cx);
            self.native_views.push(Some(NativeEntry {
                contract,
                view,
                id,
                wake_slot,
                raised: Vec::new(),
            }));
        } else {
            // The catalog answered for this name a moment ago, so failing here
            // means the registry changed underneath the lowering, which is not
            // something an app can do by accident. Said with a span rather
            // than papered over with a blank element (no silent failures).
            self.errors.push(CompileError::UnknownView {
                span,
                name: name.to_string(),
                hint: None,
            });
            let wake_slot = std::sync::Arc::new(byard_core::relay::WakeSlot::new());
            self.native_views.push(Some(NativeEntry {
                contract,
                view: Box::new(MissingNativeView),
                id,
                wake_slot,
                raised: Vec::new(),
            }));
        }
        self.native_cursors.push(None);
        slot
    }

    /// Evaluates this element's declared props and hands them to its view
    /// (RFC-0039).
    ///
    /// Only the props the view declared, and only the ones the element wrote:
    /// an unwritten prop is the view's own initial value, not a `None` it has
    /// to interpret, and an unknown one was already a compile error with a
    /// span before lowering ever reached here.
    pub(super) fn apply_native_props(&mut self, name: &str, slot: usize, attrs: &[Attr]) {
        let Some(info) = self
            .native_views
            .get(slot)
            .and_then(Option::as_ref)
            .map(|v| std::rc::Rc::clone(&v.contract))
        else {
            return;
        };
        for prop in info.props() {
            let Some(attr) = attrs
                .iter()
                .find(|a| a.name.as_str() == prop.name && matches!(a.kind, AttrKind::Prop { .. }))
            else {
                continue;
            };
            let AttrKind::Prop { value } = &attr.kind else {
                continue;
            };
            let evaluated = self.eval_pure(value);
            // A signal, a memo or a callback has no data form, and a view is
            // data-only by construction (only `Send` data crosses the boundary,
            // never a signal, callback or view handle): the same rule the controller
            // boundary follows, for the same reason.
            let Some(host) = super::bridge::value_to_host(&evaluated) else {
                self.errors.push(CompileError::NonDataViewProp {
                    span: attr.span,
                    prop: prop.name.to_string(),
                    view: name.to_string(),
                });
                continue;
            };
            if let Some(entry) = self.native_views.get_mut(slot).and_then(Option::as_mut) {
                entry.view.set_prop(prop.name, &host);
            }
        }
    }

    /// The actions written on a field for the events in `names`, lowered.
    /// The handler's own payload name (`input(text) => …`) is honoured.
    pub(super) fn field_actions(
        &mut self,
        attrs: &[Attr],
        bounds: crate::interp::intrinsics::Rect,
        names: &[&str],
    ) -> Vec<super::events::Action> {
        let mut out = Vec::new();
        for attr in attrs {
            if let AttrKind::Event { payload, action } = &attr.kind {
                if names.contains(&attr.name.as_str()) {
                    if let Ok(lowered) = self.lower_action(action, payload.clone()) {
                        let kind = match attr.name.as_str() {
                            "pointer_down" => Some(super::events::EventKind::PointerDown),
                            "pointer_up" => Some(super::events::EventKind::PointerUp),
                            _ => None,
                        };
                        out.push(match kind {
                            Some(kind) if payload.is_some() => {
                                self.with_pointer_value(lowered, kind, bounds)
                            }
                            _ => lowered,
                        });
                    }
                }
            }
        }
        out
    }

    /// `builtin` preceded by the actions the element wrote for the event
    /// `name`, which run first, from the one handler the router fires per
    /// kind (RFC-0063 §3): how a built-in control keeps what is written on
    /// it. Each is given the pointer value when it names one.
    pub(super) fn composed(
        &mut self,
        attrs: &[Attr],
        name: &str,
        kind: super::events::EventKind,
        bounds: crate::interp::intrinsics::Rect,
        mut builtin: super::events::Action,
    ) -> super::events::Action {
        let mut user: Vec<super::events::Action> = Vec::new();
        for attr in attrs {
            if let AttrKind::Event { payload, action } = &attr.kind {
                if attr.name.as_str() == name {
                    if let Ok(lowered) = self.lower_action(action, payload.clone()) {
                        user.push(if payload.is_some() {
                            self.with_pointer_value(lowered, kind, bounds)
                        } else {
                            lowered
                        });
                    }
                }
            }
        }
        if user.is_empty() {
            return builtin;
        }
        Box::new(move |ctx, p| {
            for a in &mut user {
                a(ctx, p);
            }
            builtin(ctx, p);
        })
    }

    pub(super) fn register_event_attrs(
        &mut self,
        attrs: &[Attr],
        hit_rect: crate::interp::intrinsics::Rect,
        bounds: crate::interp::intrinsics::Rect,
        elem_idx: Option<u32>,
    ) {
        self.register_event_attrs_except(attrs, hit_rect, bounds, elem_idx, &[]);
    }

    /// [`register_event_attrs`](Self::register_event_attrs) leaving out the
    /// events in `skip`, for a widget that composes those with its own.
    ///
    /// `bounds` is the element's own rectangle where it is drawn, which is
    /// what a pointer handler's `e.x` is relative to (RFC-0063 §2).
    pub(super) fn register_event_attrs_except(
        &mut self,
        attrs: &[Attr],
        hit_rect: crate::interp::intrinsics::Rect,
        bounds: crate::interp::intrinsics::Rect,
        elem_idx: Option<u32>,
        skip: &[&str],
    ) {
        for attr in attrs {
            if let AttrKind::Event { payload, action } = &attr.kind {
                if skip.contains(&attr.name.as_str()) {
                    continue;
                }
                let event_kind = match attr.name.as_str() {
                    "tap" | "click" => super::events::EventKind::Tap, // "click" is an alias (RFC-0012 §A)
                    "pointer_down" => super::events::EventKind::PointerDown,
                    "pointer_up" => super::events::EventKind::PointerUp,
                    "pointer_move" => super::events::EventKind::PointerMove,
                    "scroll" => super::events::EventKind::Scroll,
                    "wheel" => super::events::EventKind::Wheel,
                    // RFC-0073 §3: the trackpad gestures.
                    "pinch" => super::events::EventKind::Pinch,
                    "rotate" => super::events::EventKind::Rotate,
                    "swipe" => super::events::EventKind::Swipe,
                    "smart_zoom" => super::events::EventKind::SmartZoom,
                    // RFC-0021 advanced scroll behaviours (engine-fired).
                    "end_reached" => super::events::EventKind::EndReached,
                    "page_change" => super::events::EventKind::PageChange,
                    "scroll_end" => super::events::EventKind::ScrollEnd,
                    "refresh" => super::events::EventKind::Refresh,
                    // RFC-0026: fired when a navigation settles.
                    "route_change" => super::events::EventKind::RouteChange,
                    "change" => super::events::EventKind::Change,
                    "key_down" | "chord" => super::events::EventKind::KeyDown,
                    "key_up" => super::events::EventKind::KeyUp,
                    "text_input" => super::events::EventKind::TextInput,
                    // RFC-0012 §A: the six modeled-but-previously-unexposed events.
                    "hover" => super::events::EventKind::Hover,
                    "pointer_enter" => super::events::EventKind::PointerEnter,
                    // RFC-0066 §5: `pointer_leave` is the name that pairs with
                    // `pointer_enter`; both are about the element and what is
                    // inside it.
                    "pointer_exit" | "pointer_leave" => super::events::EventKind::PointerExit,
                    "focus_in" => super::events::EventKind::FocusIn,
                    "focus_out" => super::events::EventKind::FocusOut,
                    "long_press" => super::events::EventKind::LongPress,
                    "double_tap" => super::events::EventKind::DoubleTap,
                    "secondary" => super::events::EventKind::Secondary,
                    // RFC-0063: a press that moved past the tap slop.
                    "drag_start" => super::events::EventKind::DragStart,
                    "drag" => super::events::EventKind::Drag,
                    "drag_end" => super::events::EventKind::DragEnd,
                    // RFC-0073 §2: dropping onto an element.
                    "drag_over" => super::events::EventKind::DragOver,
                    "drag_leave" => super::events::EventKind::DragLeave,
                    "drop" => super::events::EventKind::Drop,
                    // RFC-0012 S2: `focus =>`/`blur =>` sugar over `focused_sig`'s
                    // edges, registered as ordinary handlers here; `steal_focus`
                    // fires them directly (see `interp::events::EventKind::Focus`).
                    "focus" => super::events::EventKind::Focus,
                    "blur" => super::events::EventKind::Blur,
                    _ => continue,
                };
                if let Ok(closure) = self.lower_action(action, payload.clone()) {
                    // RFC-0063: a handler that names the value is given the
                    // pointer; one that does not is registered as it is.
                    let closure = if payload.is_some() {
                        self.with_pointer_value(closure, event_kind, bounds)
                    } else {
                        closure
                    };
                    match elem_idx {
                        Some(idx) if attr.name.as_str() == "chord" => {
                            self.router.on_chord(idx, hit_rect, closure);
                        }
                        Some(idx) => self.router.on(idx, hit_rect, event_kind, closure),
                        None => {}
                    }
                }
            }
        }
    }

    /// Registers what an element takes from drops and offers to drag out
    /// (RFC-0073 §2): `drop_accept` makes it a target, `drag_out` says what a
    /// drag that leaves the window carries.
    pub(super) fn register_drag_extras(
        &mut self,
        attrs: &[Attr],
        elem: u32,
        rect: crate::interp::intrinsics::Rect,
    ) {
        use super::events::{DragOut, DragOutKind, DropAccept};
        for attr in attrs {
            let AttrKind::Prop { value } = &attr.kind else {
                continue;
            };
            match attr.name.as_str() {
                "drop_accept" => {
                    let mut kinds = DropAccept::default();
                    // `[.files, .urls]`: each item is the keyword of a kind,
                    // written with its dot, bare, or as text.
                    if let Expr::Array(items, _) = value {
                        for item in items {
                            if let Some(word) = Self::keyword_token(item) {
                                if let Some(kind) = byard_core::DropKind::from_keyword(word) {
                                    kinds.insert(kind);
                                }
                            }
                        }
                    }
                    self.router.drop_target(elem, rect, kinds);
                }
                "drag_out" => {
                    // `{ kind: .file, value: path }`: the kind is a keyword,
                    // the value an expression, so a tab's path follows state.
                    let Expr::Record { fields, .. } = value else {
                        continue;
                    };
                    let kind = fields
                        .iter()
                        .find(|(name, _)| name.as_str() == "kind")
                        .and_then(|(_, value)| Self::keyword_token(value))
                        .and_then(DragOutKind::from_keyword)
                        .unwrap_or(DragOutKind::File);
                    let value = fields
                        .iter()
                        .find(|(name, _)| name.as_str() == "value")
                        .map(|(_, value)| self.eval_pure(value));
                    if let Some(Value::Str(value)) = value {
                        if !value.is_empty() {
                            self.router.set_drag_out(elem, DragOut { kind, value });
                            self.router.track_region(elem, rect);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Wraps `inner` so that it is called with a `PointerEvent` (or, for a
    /// drag event, a `DragEvent`) record (RFC-0063 §2): the pointer relative
    /// to `bounds`, the ancestors' transform undone. Other kinds are returned
    /// as they came.
    pub(super) fn with_pointer_value(
        &self,
        mut inner: super::events::Action,
        kind: super::events::EventKind,
        bounds: crate::interp::intrinsics::Rect,
    ) -> super::events::Action {
        use super::events::EventKind as K;
        let frame = self.router.current_frame();
        // RFC-0073 §2: a drop handler is given what was dropped, with `at`
        // relative to the element like a pointer event's `x`/`y`.
        if matches!(kind, K::DragOver | K::Drop) {
            let names = ["x", "y"].map(crate::symbol::Symbol::intern);
            return Box::new(move |ctx, payload| {
                let record = match payload {
                    Some(Value::Record(fields)) => {
                        let mut fields = fields.clone();
                        if let Some(slot) = fields.iter_mut().find(|(n, _)| n.as_str() == "at") {
                            if let Value::Record(at) = &mut slot.1 {
                                let x = at
                                    .iter()
                                    .find(|(n, _)| n.as_str() == "x")
                                    .and_then(|(_, v)| match v {
                                        Value::Float(f) => Some(*f),
                                        _ => None,
                                    })
                                    .unwrap_or(0.0);
                                let y = at
                                    .iter()
                                    .find(|(n, _)| n.as_str() == "y")
                                    .and_then(|(_, v)| match v {
                                        Value::Float(f) => Some(*f),
                                        _ => None,
                                    })
                                    .unwrap_or(0.0);
                                let (px, py) =
                                    super::events::local_point(frame, (x as f32, y as f32));
                                at.clear();
                                at.push((names[0].clone(), Value::Float(f64::from(px - bounds.x))));
                                at.push((names[1].clone(), Value::Float(f64::from(py - bounds.y))));
                            }
                        }
                        Value::Record(fields)
                    }
                    Some(other) => other.clone(),
                    None => Value::Unit,
                };
                inner(ctx, Some(&record));
            });
        }
        let drag = match kind {
            K::DragStart | K::Drag | K::DragEnd => true,
            K::PointerDown
            | K::PointerUp
            | K::PointerMove
            | K::PointerEnter
            | K::PointerExit
            | K::Hover => false,
            _ => return inner,
        };
        let names = ["x", "y", "width", "height", "dx", "dy"].map(crate::symbol::Symbol::intern);
        Box::new(move |ctx, _| {
            let pos = super::events::CURRENT_EVENT_POS.with(std::cell::Cell::get);
            let (px, py) = super::events::local_point(frame, pos);
            let mut fields = vec![
                (names[0].clone(), Value::Float(f64::from(px - bounds.x))),
                (names[1].clone(), Value::Float(f64::from(py - bounds.y))),
                (names[2].clone(), Value::Float(f64::from(bounds.w))),
                (names[3].clone(), Value::Float(f64::from(bounds.h))),
            ];
            if drag {
                let start = super::events::CURRENT_PRESS_POS.with(std::cell::Cell::get);
                let (sx, sy) = super::events::local_point(frame, start);
                fields.push((names[4].clone(), Value::Float(f64::from(px - sx))));
                fields.push((names[5].clone(), Value::Float(f64::from(py - sy))));
                // RFC-0073 §2: whether the drag ended outside the window, and
                // where that is on the screen.
                if kind == K::DragEnd {
                    let outside = super::events::CURRENT_DRAG_OUTSIDE.with(std::cell::Cell::get);
                    let (sx, sy) = super::events::CURRENT_SCREEN_POS.with(std::cell::Cell::get);
                    fields.push((
                        crate::symbol::Symbol::intern("outside"),
                        Value::Bool(outside),
                    ));
                    fields.push((
                        crate::symbol::Symbol::intern("screen"),
                        Value::Record(vec![
                            (
                                crate::symbol::Symbol::intern("x"),
                                Value::Float(f64::from(sx)),
                            ),
                            (
                                crate::symbol::Symbol::intern("y"),
                                Value::Float(f64::from(sy)),
                            ),
                        ]),
                    ));
                }
            }
            inner(ctx, Some(&Value::Record(fields)));
        })
    }

    /// Registers an element as focusable if it has a `focused:` prop attr,
    /// a `focus =>`/`blur =>` handler (RFC-0012 S2) **or** a role that implies
    /// focus and a `tap` to press (RFC-0052 §2). The sugar rides
    /// `focused_sig`'s edges, so an element that only wants the one-shot event
    /// (no bound `var`) still needs a signal for `steal_focus` to flip. That
    /// signal is the shared sink when `focused:` wasn't given (see
    /// `focus_sink`).
    pub(super) fn register_focusable(
        &mut self,
        attrs: &[Attr],
        hit_rect: crate::interp::intrinsics::Rect,
        elem_idx: Option<u32>,
    ) {
        let role = self.declared_role(attrs);
        self.register_focusable_as(attrs, hit_rect, elem_idx, role);
    }

    /// What RFC-0066 adds to an element's focus, each read only when the element
    /// writes it: `autofocus`, the crossings `pointer_enter`, `pointer_leave`,
    /// `focus_in` and `focus_out` (they need the elements inside it), a write
    /// to a bound `focused:` that moves focus, and a menu item that opens a
    /// submenu.
    pub(super) fn register_focus_extras(
        &mut self,
        attrs: &[Attr],
        paint_attrs: &[Attr],
        idx: u32,
        atlas_node: byard_core::atlas::layout::AtlasNodeId,
        role: Option<AccessRole>,
    ) {
        let mut crossing = false;
        for attr in attrs {
            match (attr.name.as_str(), &attr.kind) {
                ("autofocus", AttrKind::Prop { .. }) => {
                    if self.eval_bool_prop(paint_attrs, "autofocus") == Some(true) {
                        self.router.mark_autofocus(idx);
                    }
                }
                (
                    "pointer_enter" | "pointer_exit" | "pointer_leave" | "focus_in" | "focus_out",
                    AttrKind::Event { .. },
                ) => crossing = true,
                ("focused", AttrKind::Prop { .. }) => {
                    // A write of `true` to the bound `var` moves focus here,
                    // and of `false` takes it away. Where they agree with the
                    // router, which writes the `var` itself, nothing is asked.
                    if let Some(sig) = self.resolve_focused_sig(attrs) {
                        let focused = self.router.is_focused(idx);
                        match self.ctx.peek_signal(sig).as_bool() {
                            Some(true) if !focused => self.focus_requests.push((idx, true)),
                            Some(false) if focused => self.focus_requests.push((idx, false)),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if crossing {
            let mut inside = Vec::new();
            self.collect_subtree(atlas_node, &mut inside);
            self.router.listen_subtree(idx, inside);
        }
        if role == Some(AccessRole::MenuItem) {
            if let Some(expanded) = self.eval_bool_prop(paint_attrs, "a11y_expanded") {
                self.router.submenu_opener(idx, !expanded);
            }
        }
    }

    /// How many columns a grid's cells run in when its rows are not written as
    /// `row` elements (RFC-0067): the tracks of a layout `Grid`'s `columns:`
    /// template, `0` for anything else (the `row` elements are the rows, and a
    /// grid with neither is one row).
    pub(super) fn grid_columns(&mut self, element_name: &str, attrs: &[Attr]) -> u16 {
        if element_name != "Grid" {
            return 0;
        }
        self.eval_str_prop(attrs, "columns")
            .and_then(|template| crate::interp::intrinsics::parse_grid_template(&template))
            .map_or(0, |tracks| u16::try_from(tracks.len()).unwrap_or(u16::MAX))
    }

    /// The element indices of everything laid out inside `node`.
    fn collect_subtree(&self, node: byard_core::atlas::layout::AtlasNodeId, out: &mut Vec<u32>) {
        for child in self.atlas.children(node) {
            out.extend(self.atlas.node_index(child));
            self.collect_subtree(child, out);
        }
    }

    /// The cursor icon an element's `cursor:` names, if it has one (RFC-0073 §4).
    ///
    /// A keyword, bare or quoted, is read from the syntax and evaluates nothing.
    /// A `?:` evaluates its condition and reads the chosen branch; any other
    /// expression is evaluated to text and parsed as a cursor keyword.
    pub(super) fn declared_cursor(&mut self, attrs: &[Attr]) -> Option<byard_core::CursorIcon> {
        let value = attrs.iter().find_map(|a| match &a.kind {
            AttrKind::Prop { value } if a.name.as_str() == "cursor" => Some(value),
            _ => None,
        })?;
        self.cursor_of(value)
    }

    fn cursor_of(&mut self, value: &Expr) -> Option<byard_core::CursorIcon> {
        if let Some(word) = Self::enum_token(value)
            && let Some(icon) = byard_core::CursorIcon::from_keyword(word)
        {
            return Some(icon);
        }
        match value {
            Expr::Ternary {
                cond, then, els, ..
            } => {
                let chosen = if self.eval_pure(cond).as_bool() == Some(true) {
                    then
                } else {
                    els
                };
                self.cursor_of(chosen)
            }
            Expr::Ident(sym, _) if self.env.lookup(sym).is_none() => None,
            Expr::StrLit(parts, _) if matches!(parts.as_slice(), [StrPart::Text(_)]) => None,
            other => {
                let Value::Str(text) = self.eval_pure(other) else {
                    return None;
                };
                let icon = byard_core::CursorIcon::from_keyword(&text);
                if icon.is_none() {
                    self.report_not_in_enum(other.span(), &text, &byard_core::CursorIcon::KEYWORDS);
                }
                icon
            }
        }
    }

    /// Registers an element's cursor hit region if it sets `cursor:`, is a
    /// `TextField`, is `disabled`, or has a native view cursor override
    /// (RFC-0073 §4). Elements that do none of these pay nothing.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn register_element_cursor(
        &mut self,
        element_name: &str,
        attrs: &[Attr],
        elem_idx: Option<u32>,
        rect: crate::interp::intrinsics::Rect,
        scroll_shift: (f32, f32),
        cull_clip: Option<byard_core::frame::Rect>,
        native_override: Option<byard_core::CursorIcon>,
    ) {
        if self.router.passes_pointer() {
            return;
        }
        let icon = if let Some(icon) = native_override {
            Some(icon)
        } else if attrs.iter().any(|a| a.name.as_str() == "cursor") {
            self.declared_cursor(attrs)
        } else if attrs.iter().any(|a| a.name.as_str() == "disabled")
            && self.eval_bool_prop(attrs, "disabled") == Some(true)
        {
            Some(byard_core::CursorIcon::Default)
        } else if matches!(element_name, "TextField" | "CodeEditor")
            || (element_name == "Text" && self.is_selectable(attrs))
        {
            Some(byard_core::CursorIcon::Text)
        } else {
            None
        };
        let Some(icon) = icon else {
            return;
        };
        let clipped =
            super::scroll::scrolled_hit_rect(rect, scroll_shift, self.hit_viewport(cull_clip));
        self.router.register_cursor(elem_idx, clipped, icon);
    }

    /// The role an element's `a11y_role:` names, if it has one.
    ///
    /// A keyword, bare or quoted, is read from the syntax and evaluates nothing,
    /// which is what every element that writes one pays. Anything else is a
    /// value (RFC-0059): a `?:` has its condition evaluated and its chosen
    /// branch read by these same rules, and a name or expression must come to
    /// text that is a keyword.
    pub(super) fn declared_role(&mut self, attrs: &[Attr]) -> Option<AccessRole> {
        let value = attrs.iter().find_map(|a| match &a.kind {
            AttrKind::Prop { value } if a.name.as_str() == "a11y_role" => Some(value),
            _ => None,
        })?;
        self.role_of(value)
    }

    fn role_of(&mut self, value: &Expr) -> Option<AccessRole> {
        if let Some(word) = Self::enum_token(value) {
            if let Some(role) = AccessRole::from_keyword(word) {
                return Some(role);
            }
        }
        match value {
            Expr::Ternary {
                cond, then, els, ..
            } => {
                let chosen = if self.eval_pure(cond).as_bool() == Some(true) {
                    then
                } else {
                    els
                };
                self.role_of(chosen)
            }
            // A bare word nothing binds, or a string literal outside the set,
            // was reported when the view was lowered.
            Expr::Ident(sym, _) if self.env.lookup(sym).is_none() => None,
            Expr::StrLit(parts, _) if matches!(parts.as_slice(), [StrPart::Text(_)]) => None,
            other => {
                let Value::Str(text) = self.eval_pure(other) else {
                    return None;
                };
                let role = AccessRole::from_keyword(&text);
                if role.is_none() {
                    self.report_not_in_enum(other.span(), &text, &AccessRole::KEYWORDS);
                }
                role
            }
        }
    }

    /// An enum attribute that came to text outside its keyword set: reported
    /// once per place, as the checker reports a literal keyword, with the
    /// closest word.
    fn report_not_in_enum(&mut self, span: crate::diagnostics::Span, text: &str, known: &[&str]) {
        let hint = crate::util::closest_match(text, known.iter().copied())
            .map(|h| format!(" (did you mean `{h}`?)"))
            .unwrap_or_default();
        let already = self.errors.iter().any(
            |e| matches!(e, CompileError::AttributeTypeMismatch { span: s, .. } if *s == span),
        );
        if !already {
            self.errors.push(CompileError::AttributeTypeMismatch {
                span,
                expected: format!("one of {known:?}{hint}, but the value is `{text}`"),
            });
        }
    }

    /// [`register_focusable`](Self::register_focusable) for a caller that has
    /// already read the element's role.
    pub(super) fn register_focusable_as(
        &mut self,
        attrs: &[Attr],
        hit_rect: crate::interp::intrinsics::Rect,
        elem_idx: Option<u32>,
        role: Option<AccessRole>,
    ) {
        // Without an index there is nowhere to register the focusable.
        let Some(idx) = elem_idx else {
            return;
        };
        let has_focus_sugar = attrs.iter().any(|a| {
            matches!(a.kind, AttrKind::Event { .. }) && matches!(a.name.as_str(), "focus" | "blur")
        });
        let asked = has_focus_sugar || self.resolve_focused_sig(attrs).is_some();
        // A role that implies focus is a stop only when there is something to
        // press, as for a `Button`.
        let pressable = role.is_some_and(Self::role_takes_focus)
            && self
                .router
                .has_handler(idx, crate::interp::events::EventKind::Tap);
        if !(asked || pressable) {
            return;
        }
        let sig = self.focus_signal(attrs);
        self.router.focusable(idx, hit_rect, sig);
        if matches!(
            role,
            Some(
                AccessRole::Tab
                    | AccessRole::RadioButton
                    | AccessRole::MenuItem
                    | AccessRole::GridCell
            )
        ) {
            // RFC-0063 §4: where Tab enters the group. Read only for a member
            // of a group.
            let selected = self.router.in_group()
                && ["a11y_selected", "a11y_checked", "selected"]
                    .iter()
                    .any(|p| self.eval_bool_prop(attrs, p) == Some(true));
            self.router.group_member(idx, selected);
        }
        if pressable
            || self
                .router
                .has_handler(idx, crate::interp::events::EventKind::Tap)
        {
            self.router.activate_on_key(idx, Self::keys_of(role));
        }
    }

    /// Whether a role puts an element with a `tap` into the Tab order
    /// (RFC-0052 §2).
    fn role_takes_focus(role: AccessRole) -> bool {
        crate::interp::intrinsics::role_implies_focus(role)
    }

    /// Which of Space and Enter press an element with this role (RFC-0052 §3).
    fn keys_of(role: Option<AccessRole>) -> crate::interp::events::ActivationKeys {
        use crate::interp::events::ActivationKeys;
        match role {
            Some(AccessRole::Link) => ActivationKeys::Enter,
            Some(AccessRole::CheckBox | AccessRole::RadioButton) => ActivationKeys::Space,
            _ => ActivationKeys::Both,
        }
    }

    /// Converts winit-sourced input events to interpreter event payloads and dispatches them to the `EventRouter`.
    ///
    /// In a program with windows each event goes to the surface it names, with
    /// that surface's hit test, hover and pointer capture (RFC-0068 §6).
    pub fn dispatch_events(&mut self, events: &[byard_core::InputEvent]) {
        // RFC-0077 §5: a tool's writes land before this tick's input.
        self.inspect_apply_writes();
        // RFC-0077 §4: while a tool picks, the pointer is the tool's.
        let filtered = self.inspect_filter_input(events);
        let events: &[byard_core::InputEvent] = &filtered;
        self.follow_window_focus(events);
        if self.surfaces.is_some() {
            self.dispatch_to_surfaces(events);
            return;
        }
        self.dispatch_events_bound(events);
        if let Some((kind, value)) = self.router.take_pending_drag_out() {
            self.pending_drag_out = Some(byard_core::DragOutRequest {
                surface: byard_core::SurfaceId::MAIN,
                kind,
                value,
            });
        }
    }

    /// Takes a pending OS drag-out request produced when a drag on a `drag_out`
    /// element left its window (RFC-0073 §2).
    pub fn take_drag_out(&mut self) -> Option<byard_core::DragOutRequest> {
        self.pending_drag_out.take()
    }

    /// [`dispatch_events`](Self::dispatch_events) for the surface that is
    /// bound, or for the one window of a single-surface program.
    pub(super) fn dispatch_events_bound(&mut self, events: &[byard_core::InputEvent]) {
        use crate::interp::events::{EventKind as CompKind, InputEvent as CompEvent};
        use byard_core::platform::{EventKind as CoreKind, InputPayload};

        // RFC-0030 §I1: hit-testing, gesture recognition and handler
        // invocation, all interpreter work, all gone in an AOT build.
        byard_core::profile_scope!(
            "interp.dispatch_events",
            byard_core::telemetry::ScopeKind::Interpreter
        );

        // RFC-0073 §2: whether a drag ends outside the window is measured
        // against what is drawn this frame.
        self.router.set_surface_size(self.viewport);

        // RFC-0039: offer each event to the native views under the pointer,
        // innermost first, before anything else looks at it. A view that
        // handles one stops it there, which is the rule an intrinsic's handler
        // follows; a view that declines is invisible to the rest of routing,
        // which is the rule an element with no listener follows (RFC-0003).
        // RFC-0073 §4: track the pointer position even when a native view
        // consumes the event, so cursor hit-testing always knows where the
        // pointer is.
        for ev in events {
            if ev.kind.is_positional() {
                self.router.set_pointer_pos(ev.pos);
            }
        }
        let mut consumed = self.dispatch_to_native_views(events);
        // A key with no name is a view's that shows another program. Nothing
        // written in byld has a word for it.
        for (i, ev) in events.iter().enumerate() {
            consumed[i] |=
                matches!(ev.kind, CoreKind::KeyDown | CoreKind::KeyUp) && ev.payload.is_none();
        }
        // RFC-0075 §4: what lands on a platform view whose pixels are on
        // Byard's surfaces, and the keys it has while focused, are its own.
        self.dispatch_to_platform_views(events, &mut consumed);
        // RFC-0069 §10c: a press a native view took is still a click on an
        // element in the Tab order, so it focuses the view under it. The view
        // handled the press itself; this only moves focus.
        for (i, ev) in events.iter().enumerate() {
            if consumed[i] && ev.kind == CoreKind::PointerDown {
                self.router
                    .focus_at(&mut self.ctx, Some(&self.atlas), ev.pos);
            }
        }
        // RFC-0040: composition is engine state, applied here rather than
        // routed to an app handler, and never offered to anything else.
        self.apply_composition(events, &mut consumed);
        // The system's appearance is the theme's to follow, when it was told
        // to (`scheme = "system"`), and nothing for any element to route.
        // An assistive technology's requests to move focus or to scroll
        // (RFC-0042 §5) are engine state in the same way: applied here,
        // never offered to a handler.
        for (i, ev) in events.iter().enumerate() {
            match ev.kind {
                CoreKind::WindowFocus => {
                    consumed[i] = true;
                    if let Some(InputPayload::Bool(focused)) = ev.payload.as_ref() {
                        self.caret.window_blurred = !*focused;
                        if !*focused {
                            // No key up comes for a key held when the window
                            // lost the keyboard.
                            self.clear_shortcut_held();
                        }
                    }
                }
                CoreKind::SystemScheme => {
                    consumed[i] = true;
                    if let Some(InputPayload::Bool(dark)) = ev.payload {
                        self.set_system_dark(dark);
                    }
                }
                // The same list a program of panels is told, for one window.
                CoreKind::Screens => {
                    consumed[i] = true;
                    if let Some(InputPayload::Screens(list)) = &ev.payload {
                        self.set_screens(list.clone());
                    }
                }
                CoreKind::ReducedMotion => {
                    consumed[i] = true;
                    if let Some(InputPayload::Bool(reduced)) = ev.payload {
                        self.set_reduced_motion(reduced);
                    }
                }
                CoreKind::Open => {
                    consumed[i] = true;
                    if let Some(InputPayload::Open(item)) = ev.payload.as_ref() {
                        self.apply_open(item.url.as_deref(), item.path.as_deref());
                    }
                }
                CoreKind::NotificationClick => {
                    consumed[i] = true;
                    if let Some(InputPayload::NotificationClick(id)) = ev.payload.as_ref() {
                        self.apply_notification_click(id);
                    }
                }
                CoreKind::AccessFocus => {
                    consumed[i] = true;
                    if let Some(InputPayload::Element(elem)) = ev.payload {
                        if self.router.focus_element(&mut self.ctx, elem) {
                            self.reveal(elem);
                        }
                    }
                }
                CoreKind::AccessSelect => {
                    consumed[i] = true;
                    if let Some(InputPayload::Selection {
                        element,
                        anchor,
                        focus,
                    }) = ev.payload
                    {
                        // Only the field focus has just moved to.
                        if self.router.focused() == Some(element) {
                            let mut store = self.edit.borrow_mut();
                            store.state(element).requested = Some((anchor, focus));
                            store.blink_reset = true;
                        }
                    }
                }
                CoreKind::AccessScrollIntoView => {
                    consumed[i] = true;
                    if let Some(InputPayload::Element(elem)) = ev.payload {
                        if self.reveal(elem) {
                            // What follows was aimed at where it was, out of
                            // sight, where no press finds anything.
                            let (x, y) = ev.pos;
                            let centre = (x + ev.delta.0 / 2.0, y + ev.delta.1 / 2.0);
                            self.router.address(elem, centre, ev.time_ms);
                        }
                    }
                }
                // The platform's menu chose something (RFC-0071 §3): the
                // item's action, or an Edit command for the focused field.
                CoreKind::MenuCommand => {
                    consumed[i] = true;
                    if let Some(InputPayload::Menu(command)) = ev.payload.as_ref() {
                        self.apply_menu_command(command);
                    }
                }
                // RFC-0069 §8: an action on a node a view described goes to
                // the view, whole, rather than becoming the tap it resembles.
                CoreKind::AccessAction => {
                    consumed[i] = true;
                    if let Some(InputPayload::Access { element, action }) = ev.payload.clone() {
                        self.run_access_action(element, action);
                    }
                }
                CoreKind::SurfaceVisibility => {
                    consumed[i] = true;
                    if let Some(InputPayload::Bool(visible)) = ev.payload.as_ref() {
                        let hidden = !*visible;
                        if self.main_hidden != hidden {
                            self.main_hidden = hidden;
                            if hidden {
                                self.stop_blink();
                            } else {
                                self.retained.invalidated = true;
                                self.paint.reset();
                                self.surface_revealing = true;
                            }
                            for entry in self.native_views.iter_mut().flatten() {
                                entry.view.on_visibility(*visible);
                            }
                        }
                    }
                }
                // Where the platform's window buttons are (RFC-0073 §1): the
                // signals behind `window.safe_insets`, nothing to route.
                CoreKind::SafeInsets => {
                    consumed[i] = true;
                    if let Some(InputPayload::Insets(insets)) = ev.payload {
                        self.set_safe_insets(ev.surface, insets);
                    }
                }
                // A surface's close request is the program's, not an
                // element's (RFC-0068 §2).
                CoreKind::CloseRequest | CoreKind::SurfaceResized | CoreKind::PopupDone => {
                    consumed[i] = true;
                }
                // A platform view's event belongs to the element that owns
                // the view, not to the pointer router (RFC-0069 §2).
                CoreKind::PlatformEvent => {
                    consumed[i] = true;
                    self.dispatch_platform_event(ev);
                }
                // The OS view's focus (a click on it or away from it) or a
                // Tab it let go is Byard's focus to follow (RFC-0069 §7).
                CoreKind::PlatformFocus => {
                    consumed[i] = true;
                    if let Some(InputPayload::PlatformFocus { view, change }) = ev.payload.as_ref()
                    {
                        self.apply_platform_focus(*view, *change);
                    }
                }
                // RFC-0073 §2: where the window is, for a drag that ends
                // outside and reports a screen point.
                CoreKind::WindowPosition => {
                    consumed[i] = true;
                    self.router.set_window_origin(ev.pos);
                }
                CoreKind::MemoryPressure => {
                    consumed[i] = true;
                    if let Some(InputPayload::MemoryPressure(level)) = ev.payload.as_ref() {
                        self.handle_memory_pressure(*level);
                    }
                }
                _ => {}
            }
        }

        let comp_events: Vec<CompEvent> = events
            .iter()
            .enumerate()
            .filter(|(i, _)| !consumed[*i])
            .map(|(_, ev)| {
                let kind = match ev.kind {
                    CoreKind::PointerDown => CompKind::PointerDown,
                    CoreKind::PointerUp => CompKind::PointerUp,
                    CoreKind::Tap => CompKind::Tap,
                    CoreKind::PointerMove => CompKind::PointerMove,
                    CoreKind::Scroll => CompKind::Scroll,
                    CoreKind::Wheel => CompKind::Wheel,
                    CoreKind::Change => CompKind::Change,
                    CoreKind::KeyDown => CompKind::KeyDown,
                    CoreKind::KeyUp => CompKind::KeyUp,
                    CoreKind::TextInput => CompKind::TextInput,
                    CoreKind::PointerEnter => CompKind::PointerEnter,
                    CoreKind::PointerExit => CompKind::PointerExit,
                    CoreKind::Hover => CompKind::Hover,
                    CoreKind::LongPress => CompKind::LongPress,
                    CoreKind::DoubleTap => CompKind::DoubleTap,
                    CoreKind::Secondary => CompKind::Secondary,
                    CoreKind::Pinch => CompKind::Pinch,
                    CoreKind::Rotate => CompKind::Rotate,
                    CoreKind::Swipe => CompKind::Swipe,
                    CoreKind::SmartZoom => CompKind::SmartZoom,
                    // RFC-0073 §2: dropping onto an element.
                    CoreKind::DragOver => CompKind::DragOver,
                    CoreKind::DragLeave => CompKind::DragLeave,
                    CoreKind::Drop => CompKind::Drop,
                    // Consumed by `apply_composition` above, never routed.
                    CoreKind::Composition
                    | CoreKind::CompositionCommit
                    | CoreKind::CompositionEnd
                    | CoreKind::SystemScheme
                    | CoreKind::ReducedMotion
                    | CoreKind::WindowFocus
                    | CoreKind::AccessFocus
                    | CoreKind::AccessScrollIntoView
                    | CoreKind::AccessSelect
                    | CoreKind::CloseRequest
                    | CoreKind::SurfaceResized
                    | CoreKind::SafeInsets
                    | CoreKind::Screens
                    | CoreKind::PopupDone
                    | CoreKind::MenuCommand
                    | CoreKind::Open
                    | CoreKind::NotificationClick
                    | CoreKind::PlatformFocus
                    | CoreKind::PlatformEvent
                    | CoreKind::AccessAction
                    | CoreKind::SurfaceVisibility
                    | CoreKind::WindowPosition
                    | CoreKind::MemoryPressure => {
                        unreachable!(
                            "composition, window focus, scheme, accessibility, popup and menu events are consumed before routing"
                        )
                    }
                };
                let value = ev.payload.as_ref().map(|p| match p {
                    InputPayload::Str(s) => Value::Str(s.clone()),
                    InputPayload::Bool(b) => Value::Bool(*b),
                    InputPayload::Float(f) => Value::Float(f64::from(*f)),
                    InputPayload::Number(n) => Value::Float(*n),
                    InputPayload::Element(e) => Value::Int(i64::from(*e)),
                    // Only an `AccessSelect` carries one, and it is consumed.
                    InputPayload::Selection { element, .. } => Value::Int(i64::from(*element)),
                    InputPayload::Key(k) => Value::Str(k.clone()),
                    // Only a `Composition` carries one, and those are consumed.
                    InputPayload::Preedit { text, .. } => Value::Str(text.clone()),
                    // Only `Screens`, `Open`, `MenuCommand`, `SafeInsets`, a
                    // notification click, `PlatformEvent`, `PlatformFocus` and
                    // `Access` carry one, and each is consumed before routing.
                    InputPayload::Screens(_)
                    | InputPayload::Open(_)
                    | InputPayload::Menu(_)
                    | InputPayload::Insets(_)
                    | InputPayload::NotificationClick(_)
                    | InputPayload::Platform { .. }
                    | InputPayload::PlatformDestroyed { .. }
                    | InputPayload::PlatformFocus { .. }
                    | InputPayload::Access { .. } => {
                        Value::Str(String::new())
                    }
                    // RFC-0073 §3: the gesture records a handler reads as
                    // `e.phase`, `e.scale`, `e.direction`, ...
                    InputPayload::Wheel { phase, precise } => gesture_record(&[
                        ("dx", Value::Float(f64::from(ev.delta.0))),
                        ("dy", Value::Float(f64::from(ev.delta.1))),
                        ("phase", phase_name(*phase)),
                        ("precise", Value::Bool(*precise)),
                    ]),
                    InputPayload::Pinch { scale, phase } => gesture_record(&[
                        ("scale", Value::Float(*scale)),
                        ("phase", phase_name(*phase)),
                    ]),
                    InputPayload::Rotate { angle, phase } => gesture_record(&[
                        ("angle", Value::Float(*angle)),
                        ("phase", phase_name(*phase)),
                    ]),
                    InputPayload::Swipe {
                        direction,
                        phase,
                        progress,
                    } => gesture_record(&[
                        ("direction", Value::Str(direction.as_str().to_string())),
                        ("phase", phase_name(*phase)),
                        ("progress", Value::Float(*progress)),
                    ]),
                    InputPayload::SmartZoom { at } => gesture_record(&[(
                        "at",
                        gesture_record(&[
                            ("x", Value::Float(f64::from(at.0))),
                            ("y", Value::Float(f64::from(at.1))),
                        ]),
                    )]),
                    // RFC-0073 §2: what a drop delivered, as the record a
                    // `drop`/`drag_over` handler reads.
                    InputPayload::Drop(data) => drop_record(data),
                    InputPayload::MemoryPressure(level) => Value::Str(level.as_str().to_string()),
                });
                CompEvent {
                    kind,
                    pos: ev.pos,
                    delta: ev.delta,
                    value,
                    time_ms: ev.time_ms,
                    mods: ev.mods,
                }
            })
            .collect();

        // RFC-0005 `ScrollView` wheel: a wheel/scroll over a recorded scroll
        // target nudges whichever of `offset.x`/`offset.y` is writable, each
        // clamped to `[0, content − viewport]`. Wheel deltas are line-based (× a
        // per-line step); trackpad `Scroll` deltas are already pixels. Done here,
        // before the render, so the same tick paints the new offset (paint-time
        // translate, no relayout).
        // A precise wheel arrives as a `wheel` and, for the apps that still
        // listen to the older event, as a `scroll` too (RFC-0012 §A). The view
        // must move once, so the `scroll` copies are skipped when the wheel
        // that stands for them is in the same batch (RFC-0073 §3).
        let precise_wheel = events.iter().any(|e| {
            e.kind == CoreKind::Wheel
                && matches!(e.payload, Some(InputPayload::Wheel { precise: true, .. }))
        });
        for (i, ev) in events.iter().enumerate() {
            if consumed[i] {
                // A native view took this wheel event (a chart panning its own
                // axis, say), so the ScrollView underneath must not also
                // scroll on it.
                continue;
            }
            if ev.kind == CoreKind::Scroll && precise_wheel {
                continue;
            }
            // A precise wheel is already in pixels; a line wheel is not.
            let (phase, precise) = match ev.payload {
                Some(InputPayload::Wheel { phase, precise }) => (Some(phase), precise),
                _ => (None, false),
            };
            let step = match ev.kind {
                CoreKind::Wheel if precise => 1.0,
                CoreKind::Wheel => super::claims::WHEEL_LINE_PX,
                CoreKind::Scroll => 1.0,
                _ => continue,
            };
            let (px, py) = ev.pos;
            // RFC-0079: a code editor under the pointer scrolls its text,
            // sideways with Shift held, while it can still move that way.
            let code = self
                .wheel_code
                .iter()
                .rev()
                .find(|(r, _)| px >= r.x && px < r.x + r.w && py >= r.y && py < r.y + r.h)
                .map(|(_, h)| std::rc::Rc::clone(h));
            if let Some(code) = code {
                let (mut dx, mut dy) = (ev.delta.0 * step, ev.delta.1 * step);
                if ev.mods.shift && dx == 0.0 {
                    (dx, dy) = (dy, 0.0);
                }
                if code(&mut self.ctx, (dx, dy), ev.mods) {
                    continue;
                }
            }
            // RFC-0064: a multiline field under the pointer is the innermost
            // thing there is, and takes the wheel while its text can still
            // move that way. At either end it does not, and the event goes on
            // to the scroll view around it.
            let field = self
                .wheel_fields
                .iter()
                .rev()
                .find(|(r, _)| px >= r.x && px < r.x + r.w && py >= r.y && py < r.y + r.h)
                .map(|(_, h)| h.clone());
            if let Some(field) = field {
                if field.scroll_text(&mut self.ctx, ev.delta.1 * step) {
                    continue;
                }
            }
            // The innermost scroll view under the pointer that can still move
            // the way the wheel asks; when none can, the innermost, which has
            // nothing to do but is the one the event is for.
            let (dx, dy) = (ev.delta.0 * step, ev.delta.1 * step);
            let Some(t) = self
                .targets_at((px, py))
                .find(|t| self.can_nudge(t, dx, dy))
                .or_else(|| self.targets_at((px, py)).next())
                .copied()
            else {
                continue;
            };
            // Wheel forward (delta > 0) reveals earlier content → offset shrinks.
            if let Some(axis) = t.x {
                self.nudge_scroll(axis, ev.delta.0 * step);
            }
            if let Some(axis) = t.y {
                self.nudge_scroll(axis, ev.delta.1 * step);
            }
            // RFC-0021: mark this elem freshly scrolled and cancel any in-flight
            // snap glide, the user is driving again, so `settle_snaps` restarts
            // its quiet countdown and only snaps once the fling truly ends.
            if let Some(elem) = t.elem {
                self.scroll_quiet.insert(elem, self.frame_seq);
                self.snap_anims.remove(&elem);
                if phase == Some(byard_core::GesturePhase::Momentum) {
                    // The platform's inertia is the deltas themselves
                    // (RFC-0073 §3): measuring them as velocity would fling
                    // the view a second time when the settle runs.
                    self.scroll_vel.remove(&elem);
                    self.scroll_vel_last.remove(&elem);
                } else if let Some((axis, _)) = Self::scrollable_axis(&t) {
                    let off = self.peek_scroll(axis.sig);
                    self.record_scroll_velocity(elem, off, ev.time_ms);
                }
                // A precise scroll that ended where the view cannot move any
                // further has nowhere to glide: stop now, not after the
                // settle's quiet frames.
                if phase == Some(byard_core::GesturePhase::Ended)
                    && precise
                    && !self.can_nudge(&t, dx, dy)
                {
                    self.snap_anims.remove(&elem);
                    self.scroll_vel.remove(&elem);
                    self.scroll_vel_last.remove(&elem);
                }
            }
        }

        // RFC-0073 §3: a two-finger swipe on a `NavStack` with `gestures: true`
        // drives the same interactive pop the edge swipe does, the transition
        // following the gesture's progress and cancelling under halfway when
        // it is released.
        for (i, ev) in events.iter().enumerate() {
            if consumed[i] || ev.kind != CoreKind::Swipe {
                continue;
            }
            let Some(InputPayload::Swipe {
                direction,
                phase,
                progress,
            }) = ev.payload
            else {
                continue;
            };
            match phase {
                byard_core::GesturePhase::Began => {
                    if direction == byard_core::SwipeDirection::Right {
                        self.begin_nav_gesture(ev.pos);
                    }
                }
                byard_core::GesturePhase::Changed => self.drive_nav_gesture(progress),
                byard_core::GesturePhase::Ended => {
                    if self.nav_swipe.is_some() {
                        self.drive_nav_gesture(progress);
                        self.release_nav_swipe();
                    }
                }
                byard_core::GesturePhase::Cancelled => {
                    if self.nav_swipe.is_some() {
                        self.drive_nav_gesture(0.0);
                        self.release_nav_swipe();
                    }
                }
                byard_core::GesturePhase::Momentum => {}
            }
        }

        // RFC-0005 `ScrollView` drag-to-scroll: a pointer press on inert scroll
        // content starts a drag; each move slides the offset (on every writable
        // axis) so the content tracks the pointer, a pure function of the
        // press-relative travel, no accumulated drift; release ends it.
        // The press defers to interactive children via `claims_pointer`, so a
        // button or slider inside the list still wins its own gesture.
        for ev in events {
            match ev.kind {
                CoreKind::PointerDown => {
                    let (px, py) = ev.pos;
                    // RFC-0026: an edge swipe outranks everything under it,
                    // that narrow strip is the platform's back gesture, and a
                    // scrollable or tappable child there must not steal it.
                    if self.begin_nav_swipe(ev.pos) {
                        continue;
                    }
                    let claimed = self.router.claims_pointer(ev.pos);
                    // A press on something that only taps still scrolls the
                    // view around it, once the pointer has travelled.
                    let pending = claimed && self.router.press_only_taps(ev.pos);
                    let target = if claimed && !pending {
                        None
                    } else {
                        self.targets_at((px, py)).next().copied()
                    };
                    // A press reclaims the view, cancel any in-flight snap glide
                    // so the finger, not the spring, owns the offset (RFC-0021).
                    if let Some(elem) = target.and_then(|t| t.elem) {
                        self.snap_anims.remove(&elem);
                    }
                    let drag = target.map(|t| ScrollDrag {
                        start_pos: (px, py),
                        x: t.x.map(|a| self.capture_drag_axis(a)),
                        y: t.y.map(|a| self.capture_drag_axis(a)),
                        elem: t.elem,
                        pull_refresh: t.pull_refresh,
                        refreshing_sig: t.refreshing_sig,
                    });
                    if pending {
                        self.scroll_drag = None;
                        self.pending_scroll = drag;
                    } else {
                        self.pending_scroll = None;
                        self.scroll_drag = drag;
                    }
                    // A fresh press cancels a pull view's retract spring and resets
                    // fling-velocity tracking so this gesture starts clean (RFC-0021).
                    if let Some(elem) = target.and_then(|t| t.elem) {
                        self.pull_anims.remove(&elem);
                        self.scroll_vel.remove(&elem);
                        self.scroll_vel_last.remove(&elem);
                    }
                }
                CoreKind::PointerMove => {
                    if self.nav_swipe.is_some() {
                        self.drive_nav_swipe(ev.pos);
                        continue;
                    }
                    if let Some(p) = self.pending_scroll {
                        let (dx, dy) = (ev.pos.0 - p.start_pos.0, ev.pos.1 - p.start_pos.1);
                        if (dx * dx + dy * dy).sqrt() > crate::interp::events::TAP_SLOP {
                            self.pending_scroll = None;
                            self.scroll_drag = Some(p);
                            self.router.cancel_press();
                        }
                    }
                    if let Some(d) = self.scroll_drag {
                        if let Some(a) = d.x {
                            let travel = ev.pos.0 - d.start_pos.0;
                            self.write_drag_axis(a, travel);
                        }
                        if let Some(a) = d.y {
                            let travel = ev.pos.1 - d.start_pos.1;
                            self.write_drag_axis(a, travel);
                        }
                        if d.pull_refresh {
                            self.drive_pull_drag(d, ev.pos.1);
                        }
                        // RFC-0021 fling projection: track the drag's velocity on
                        // its scrollable axis (vertical preferred) for the release.
                        if let Some(elem) = d.elem {
                            let axis = d.y.filter(|a| a.max > 0.0).or(d.x);
                            if let Some(a) = axis {
                                let off = self.peek_scroll(a.sig);
                                self.record_scroll_velocity(elem, off, ev.time_ms);
                            }
                        }
                    }
                }
                CoreKind::PointerUp | CoreKind::Tap => {
                    // RFC-0026: a released edge swipe either completes its pop
                    // or springs back, the finger's progress hands straight
                    // over to the spring.
                    self.release_nav_swipe();
                    self.pending_scroll = None;
                    // RFC-0021 snap: on release, settle the offset to the nearest
                    // page for a `snap: page` ScrollView (before clearing the drag).
                    if let Some(d) = self.scroll_drag {
                        self.snap_scroll_on_release(d.start_pos);
                        if d.pull_refresh {
                            self.release_pull(d);
                        }
                    }
                    self.scroll_drag = None;
                }
                _ => {}
            }
        }

        // RFC-0021: after this tick's scroll writes, reflect `page` continuously
        // (so pagination tracks wheel/trackpad scrolling, not just snap settles)
        // and fire `on_end_reached` for anything past its `end_threshold`.
        self.reflect_pages();
        self.fire_end_reached();
        // RFC-0026: a navigation that settled during this frame's render.
        self.fire_route_changes();

        let focused = self.router.focused();
        self.shortcut_ran = false;
        // A preceding click or Tab can change the owner of an arrow.
        // Dispatch that input before asking the enabled shortcut, and
        // release held chords in order even if key up is in the same tick.
        let boundary = |ev: &CompEvent| {
            ev.kind == CompKind::KeyUp
                || (ev.kind == CompKind::KeyDown
                    && ev.mods == byard_core::KeyModifiers::default()
                    && matches!(&ev.value, Some(Value::Str(key)) if matches!(key.as_str(), "ArrowUp" | "ArrowDown")))
        };
        if self.shortcuts.is_some() && comp_events.iter().any(boundary) {
            let mut batch = Vec::new();
            for ev in comp_events {
                if boundary(&ev)
                    && let Some(Value::Str(key)) = &ev.value
                {
                    if !batch.is_empty() {
                        self.route_keys(std::mem::take(&mut batch));
                    }
                    if ev.kind == CompKind::KeyUp {
                        self.shortcut_key_up(key);
                    } else if self.router.single_line_focused() && self.fire_shortcut(ev.mods, key)
                    {
                        self.shortcut_ran = true;
                        continue;
                    }
                }
                batch.push(ev);
            }
            self.route_keys(batch);
        } else {
            self.route_keys(comp_events);
        }
        // RFC-0069 §7: a press on unfocusable Byard content still takes focus
        // back from an OS view.
        if events.iter().enumerate().any(|(i, ev)| {
            !consumed[i]
                && ev.kind == CoreKind::PointerDown
                && self
                    .router
                    .focusable_at(Some(&self.atlas), ev.pos)
                    .is_none()
        }) && self.router.focused().is_some_and(|f| {
            self.platform
                .as_ref()
                .is_some_and(|p| p.views.iter().flatten().any(|e| e.elem == Some(f)))
        }) {
            self.router.move_focus(&mut self.ctx, None, false);
        }
        // A secondary press on an element with a `ContextMenu` recorded where
        // it happened; the menu is built now that the tree is settled.
        self.take_pending_context_menu();
        self.take_pending_menu_activation();
        self.router.forget_address();
        self.reveal_focus(focused);
        // RFC-0040 §6: routing may have moved focus away from a composition.
        self.drop_unfocused_preedit();
        // RFC-0041 §6: and from the field whose caret was blinking, or an edit
        // may have started the blink over.
        self.settle_blink();
    }
}

/// A platform drop as the record a `drop`/`drag_over` handler reads
/// (RFC-0073 §2): `{ files, urls, text, image, at }`, with a missing text or
/// image as nothing and each file or URL a `Str`.
fn drop_record(data: &byard_core::DropData) -> Value {
    use crate::symbol::Symbol;
    let list = |items: &[String]| Value::List(items.iter().cloned().map(Value::Str).collect());
    let text = data.text.clone().map_or(Value::Unit, Value::Str);
    let image = data.image.as_ref().map_or(Value::Unit, |bytes| {
        Value::List(bytes.iter().map(|b| Value::Int(i64::from(*b))).collect())
    });
    Value::Record(vec![
        (Symbol::intern("files"), list(&data.files)),
        (Symbol::intern("urls"), list(&data.urls)),
        (Symbol::intern("text"), text),
        (Symbol::intern("image"), image),
        (
            Symbol::intern("at"),
            Value::Record(vec![
                (Symbol::intern("x"), Value::Float(f64::from(data.at.0))),
                (Symbol::intern("y"), Value::Float(f64::from(data.at.1))),
            ]),
        ),
    ])
}
