//! Platform views in the interpreter (RFC-0069 §2 to §4).
//!
//! The element is an ordinary lowered leaf; what is different is where its
//! instance lives. The OS view is made on the main thread, so this side keeps
//! only an id, the wake slot behind its [`Wake`](byard_core::Wake), the props
//! it has already sent and the event handlers it lowered this frame. Changes
//! go out on the relay's ordered queue, placement goes into the frame, and an
//! event comes back as an [`InputEvent`](byard_core::InputEvent) of kind
//! [`PlatformEvent`](byard_core::EventKind::PlatformEvent).

use byard_core::access::{AccessAction, AccessForeign};
use byard_core::relay::{InputSender, PlatformChangeSender, WakeSlot};
use byard_core::render::{
    Placement, PlatformClip, PlatformEmitter, PlatformViewChange, PlatformViewId,
};

use super::{Interpreter, PlatformEntry, PlatformState};
use crate::interp::bridge::host_to_value;
use crate::parser::ast::{Attr, AttrKind};
use crate::symbol::Symbol;

impl Interpreter {
    fn platform_mut(&mut self) -> &mut PlatformState {
        self.platform.get_or_insert_with(Default::default)
    }

    pub(super) fn clear_rendered_platform_slots(&mut self) {
        if let Some(p) = &mut self.platform {
            p.rendered_slots.clear();
        }
    }

    /// Gives the interpreter the relay's change queue and input handle, so a
    /// mounted platform view can ask the main thread for an OS view and raise
    /// its events (RFC-0069 §2). A tool that runs no window leaves both unset
    /// and platform views make nothing.
    #[inline(never)]
    pub fn set_platform_channels(&mut self, changes: PlatformChangeSender, input: InputSender) {
        let p = self.platform_mut();
        p.tx = Some(changes);
        p.input = Some(input);
    }

    /// Queues one change for the main thread, if this run has one.
    fn send_platform_change(&self, change: PlatformViewChange) {
        if let Some(tx) = self.platform.as_ref().and_then(|p| p.tx.as_ref()) {
            tx.send(change);
        }
    }

    /// Makes the entry for a platform view element. The OS view itself is asked
    /// for on the first frame the element is drawn, in
    /// [`create_platform_view`](Self::create_platform_view), because only there
    /// is the surface it belongs to known.
    #[inline(never)]
    pub(super) fn mount_platform_view(
        &mut self,
        name: &str,
        span: crate::diagnostics::Span,
    ) -> usize {
        if byard_core::render::platform::info(name).is_none() {
            self.errors
                .push(crate::diagnostics::CompileError::UnknownView {
                    span,
                    name: name.to_string(),
                    hint: None,
                });
        }
        let p = self.platform_mut();
        let slot = p.views.len();
        let id = PlatformViewId::new(p.next_id);
        p.next_id = p.next_id.wrapping_add(1);
        p.views.push(Some(PlatformEntry {
            id,
            // Replaced by the surface the element is first drawn in. Lowering
            // happens before any window has been reached, so no surface id here
            // would be the right one.
            surface: byard_core::SurfaceId::MAIN,
            created: false,
            wake_slot: std::sync::Arc::new(WakeSlot::new()),
            sent: Vec::new(),
            handlers: Vec::new(),
            shown: None,
            rect: None,
            warned: std::collections::HashSet::new(),
            elem: None,
            focused: false,
        }));
        slot
    }

    /// Asks the main thread for this element's OS view, the first time the
    /// element is drawn (RFC-0069 §2), on the surface it is actually drawn in.
    ///
    /// A view in a hidden `when` branch, or on a panel the compositor has not
    /// configured yet, has no OS view until it is first drawn, which is also
    /// the first moment `Create` can name the right surface.
    fn create_platform_view(&mut self, name: &str, slot: usize) {
        if byard_core::render::platform::info(name).is_none() {
            return;
        }
        let surface = self.current_surface;
        let wake_hub = std::sync::Arc::clone(&self.wake_hub);
        let Some(p) = self.platform.as_mut() else {
            return;
        };
        let Some(entry) = p.views.get_mut(slot).and_then(Option::as_mut) else {
            return;
        };
        // Every frame, not only the first: the placement and the hide that
        // follows it must name the surface the element is drawn in now.
        entry.surface = surface;
        if entry.created {
            return;
        }
        let Some(input) = p.input.clone() else {
            return;
        };
        let view = entry.id;
        let wake = wake_hub.wake_for(&entry.wake_slot);
        entry.created = true;
        let change = PlatformViewChange::Create {
            view,
            name: name.to_string(),
            surface,
            wake,
            emitter: PlatformEmitter::new(view, surface, input),
        };
        if let Some(tx) = p.tx.as_ref() {
            tx.send(change);
        }
    }

    /// Evaluates this element's declared props and sends the ones that changed
    /// to the main thread (RFC-0069 §2).
    pub(super) fn apply_platform_props(&mut self, name: &str, slot: usize, attrs: &[Attr]) {
        self.create_platform_view(name, slot);
        let Some(info) = byard_core::render::platform::info(name) else {
            return;
        };
        for prop in info.props {
            let Some(attr) = attrs.iter().find(|a| a.name.as_str() == prop.name) else {
                continue;
            };
            let AttrKind::Prop { value } = &attr.kind else {
                continue;
            };
            let evaluated = self.eval_pure(value);
            let Some(host) = super::bridge::value_to_host(&evaluated) else {
                self.errors
                    .push(crate::diagnostics::CompileError::NonDataViewProp {
                        span: attr.span,
                        prop: prop.name.to_string(),
                        view: name.to_string(),
                    });
                continue;
            };
            let change = {
                let Some(entry) = self
                    .platform
                    .as_mut()
                    .and_then(|p| p.views.get_mut(slot))
                    .and_then(Option::as_mut)
                else {
                    continue;
                };
                let changed = entry
                    .sent
                    .iter()
                    .find(|(n, _)| n.as_str() == prop.name)
                    .is_none_or(|(_, old)| old != &host);
                if !changed {
                    continue;
                }
                entry.sent.retain(|(n, _)| n.as_str() != prop.name);
                entry.sent.push((Symbol::intern(prop.name), host.clone()));
                PlatformViewChange::Props {
                    view: entry.id,
                    name: prop.name.to_string(),
                    value: host,
                }
            };
            self.send_platform_change(change);
        }
    }

    /// Lowers the handlers of a platform view's declared events, records
    /// where the view was drawn, and puts it in the focus order and the
    /// accessibility tree (RFC-0069 §2, §3, §7, §8).
    ///
    /// `rect` is the element's laid-out box in the surface's logical space,
    /// `hit_rect` where the pointer reaches it, `transform` the inherited paint
    /// transform (scroll and layout motion included) and `opacity` the
    /// inherited opacity.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_platform_view(
        &mut self,
        frame: &mut byard_core::frame::RenderFrame,
        slot: usize,
        name: &str,
        attrs: &[Attr],
        rect: crate::interp::intrinsics::Rect,
        hit_rect: crate::interp::intrinsics::Rect,
        elem: Option<u32>,
        opacity: f32,
        transform: byard_core::frame::Transform,
    ) {
        let Some(p) = &mut self.platform else {
            return;
        };
        p.rendered_slots.push(slot);
        let Some(info) = byard_core::render::platform::info(name) else {
            return;
        };
        let Some(entry) = p.views.get(slot).and_then(Option::as_ref) else {
            return;
        };
        let view_id = entry.id;
        if entry.wake_slot.take_dirty() {
            self.wake_state.last_tick_woken = true;
        }
        // RFC-0069 §7: a platform view is one stop in the surface's focus
        // order, at its place in the tree. Registered before the tree is
        // built, so its node says it can be focused.
        if let Some(elem) = elem {
            let sig = self.focus_signal(attrs);
            self.router.focusable(elem, hit_rect, sig);
            if let Some(p) = &mut self.platform
                && let Some(entry) = p.views.get_mut(slot).and_then(Option::as_mut)
            {
                entry.elem = Some(elem);
            }
        }
        // The rectangle the OS view follows: the element's box through the
        // ancestors' transform, its corners mapped and bounded, so a rotation
        // or a scale is the transformed bounds (RFC-0069 §4: approximated, and
        // said so below).
        let corners = [
            [rect.x, rect.y],
            [rect.x + rect.w, rect.y],
            [rect.x, rect.y + rect.h],
            [rect.x + rect.w, rect.y + rect.h],
        ]
        .map(|p| transform.apply_point(p));
        let (mut x0, mut y0) = (f32::MAX, f32::MAX);
        let (mut x1, mut y1) = (f32::MIN, f32::MIN);
        for [x, y] in corners {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        let drawn = crate::interp::intrinsics::Rect::new(x0, y0, x1 - x0, y1 - y0);

        // A clip Byard can hand the OS view exactly: its rectangle (already the
        // ancestors' intersection) and its corner radii. A path mask is not a
        // rounded rectangle, so that one is approximated by its bounds.
        let active = frame.current_clip();
        let clip = active.map(|c| PlatformClip {
            rect: c.rect,
            radii: c.radii,
        });
        let exact_extras = cfg!(any(target_os = "macos", target_os = "windows"));
        let approximated = if active.is_some_and(|c| c.mask.is_some()) {
            Some("clip(path)")
        } else if transform.rotate != 0.0 {
            Some("rotate")
        } else if (transform.scale[0] - 1.0).abs() > f32::EPSILON
            || (transform.scale[1] - 1.0).abs() > f32::EPSILON
        {
            Some("scale")
        } else if !exact_extras && active.is_some_and(|c| c.radii.iter().any(|&r| r > 0.0)) {
            Some("rounded clip")
        } else if !exact_extras && opacity < 1.0 - f32::EPSILON {
            Some("opacity")
        } else {
            None
        };
        if let Some(attribute) = approximated {
            let already = self
                .platform
                .as_ref()
                .and_then(|p| p.views.get(slot))
                .and_then(Option::as_ref)
                .is_some_and(|e| e.warned.contains(attribute));
            if !already {
                if let Some(entry) = self
                    .platform
                    .as_mut()
                    .and_then(|p| p.views.get_mut(slot))
                    .and_then(Option::as_mut)
                {
                    entry.warned.insert(attribute.to_string());
                }
                self.perf_warnings
                    .push(super::PerfWarning::PlatformViewApproximated {
                        view: name.to_string(),
                        attribute: attribute.to_string(),
                        platform: std::env::consts::OS.to_string(),
                    });
            }
        }

        let placement = Placement {
            view: view_id,
            rect: byard_core::frame::Rect::new(drawn.x, drawn.y, drawn.w, drawn.h),
            clip,
            opacity,
            visible: drawn.w > 0.0 && drawn.h > 0.0,
        };
        let changed = self
            .platform
            .as_ref()
            .and_then(|p| p.views.get(slot))
            .and_then(Option::as_ref)
            .is_none_or(|e| e.shown != Some(placement.clone()));
        let visible = drawn.w > 0.0 && drawn.h > 0.0;
        if changed {
            if let Some(entry) = self
                .platform
                .as_mut()
                .and_then(|p| p.views.get_mut(slot))
                .and_then(Option::as_mut)
            {
                entry.shown = Some(placement.clone());
                entry.rect = Some(placement.rect);
            }
            frame.push_placement(placement);
        }
        if visible {
            // What is drawn after this and overlaps it is under it (RFC-0069
            // §6).
            self.platform_mut().painted.push((name.to_string(), drawn));
        }

        // The handlers of the events the view declared, lowered against this
        // element's scope. Rebuilt every frame, as a native view's are.
        let mut handlers = Vec::new();
        for attr in attrs {
            if !info.events.contains(&attr.name.as_str()) {
                continue;
            }
            let AttrKind::Event { payload, action } = &attr.kind else {
                continue;
            };
            if let Ok(lowered) = self.lower_action(action, payload.clone()) {
                handlers.push((attr.name.to_string(), lowered));
            }
        }
        if let Some(entry) = self
            .platform
            .as_mut()
            .and_then(|p| p.views.get_mut(slot))
            .and_then(Option::as_mut)
        {
            entry.handlers = handlers;
        }
        if self.access.on {
            self.access_platform(frame, name, attrs, elem, rect, &transform, view_id);
        }
    }

    /// Tells the OS views of this surface that were not drawn this frame to
    /// hide, keeping their state (RFC-0069 §4, §Q6): a `NavStack` screen
    /// underneath, a branch a `when` stopped taking, a view scrolled away.
    #[inline(never)]
    pub(super) fn finish_platform_frame(&mut self, frame: &mut byard_core::frame::RenderFrame) {
        let Some(p) = &mut self.platform else {
            return;
        };
        for (slot, entry) in p.views.iter_mut().enumerate() {
            let Some(entry) = entry else {
                continue;
            };
            let drawn = p.rendered_slots.contains(&slot);
            if entry.surface != self.current_surface || drawn {
                continue;
            }
            // Not in the tree this frame, so focus does not reach it.
            entry.elem = None;
            let Some(shown) = entry.shown.clone() else {
                continue;
            };
            if !shown.visible {
                continue;
            }
            let Some(rect) = entry.rect else {
                continue;
            };
            let hidden = Placement {
                rect,
                visible: false,
                opacity: 0.0,
                ..shown
            };
            entry.shown = Some(hidden.clone());
            frame.push_placement(hidden);
        }
        p.rendered_slots.clear();
    }

    /// Runs the handler for an event a platform view raised (RFC-0069 §2).
    ///
    /// The event enters through the input queue, in the same tick order as a
    /// tap, and reaches the element that owns the view by the view's id.
    #[inline(never)]
    pub(super) fn dispatch_platform_event(&mut self, event: &byard_core::InputEvent) {
        let Some(p) = &self.platform else {
            return;
        };
        let Some(byard_core::InputPayload::Platform {
            view,
            event: name,
            value,
        }) = event.payload.as_ref()
        else {
            return;
        };
        let Some(slot) = p
            .views
            .iter()
            .position(|e| e.as_ref().is_some_and(|e| e.id == *view))
        else {
            return;
        };
        let value = host_to_value(value);
        let Self { platform, ctx, .. } = self;
        let Some(entry) = platform
            .as_mut()
            .and_then(|p| p.views.get_mut(slot))
            .and_then(Option::as_mut)
        else {
            return;
        };
        if let Some((_, action)) = entry.handlers.iter_mut().find(|(n, _)| n == name) {
            action(ctx, Some(&value));
        }
    }

    /// Follows focus into and out of platform views (RFC-0069 §7): the OS
    /// view is told to take focus when Byard's focus owner becomes it, and to
    /// give it back when focus moves elsewhere. Only a change is sent, and
    /// only for views of the surface being drawn.
    pub(super) fn sync_platform_focus(&mut self) {
        let Some(platform) = self.platform.as_mut() else {
            return;
        };
        let focused = self.router.focused();
        let from = self.router.focus_from();
        let surface = self.current_surface;
        let mut changes = Vec::new();
        for entry in platform.views.iter_mut().flatten() {
            if entry.surface != surface {
                continue;
            }
            let shown = entry.shown.as_ref().is_some_and(Placement::is_shown);
            let want = shown && entry.elem.is_some() && entry.elem == focused;
            if want == entry.focused {
                continue;
            }
            entry.focused = want;
            changes.push(if want {
                PlatformViewChange::Focus {
                    view: entry.id,
                    from,
                }
            } else {
                PlatformViewChange::Blur { view: entry.id }
            });
        }
        for change in changes {
            self.send_platform_change(change);
        }
    }

    /// Follows what the OS view says about its focus (RFC-0069 §7): a click on
    /// it focuses its element, a click away clears it, and a Tab it let go
    /// moves to the next or previous stop.
    pub(super) fn apply_platform_focus(
        &mut self,
        view: PlatformViewId,
        change: byard_core::platform::PlatformFocusChange,
    ) {
        use byard_core::platform::PlatformFocusChange;

        let Some(slot) = self.platform.as_ref().and_then(|p| {
            p.views
                .iter()
                .position(|e| e.as_ref().is_some_and(|e| e.id == view))
        }) else {
            return;
        };
        let Some(elem) = self
            .platform
            .as_ref()
            .and_then(|p| p.views[slot].as_ref())
            .and_then(|e| e.elem)
        else {
            return;
        };
        match change {
            PlatformFocusChange::Gained => {
                if let Some(entry) = self.platform.as_mut().and_then(|p| p.views[slot].as_mut()) {
                    entry.focused = true;
                }
                self.router.move_focus(&mut self.ctx, Some(elem), false);
            }
            PlatformFocusChange::Lost => {
                if let Some(entry) = self.platform.as_mut().and_then(|p| p.views[slot].as_mut()) {
                    entry.focused = false;
                }
                if self.router.focused() == Some(elem) {
                    self.router.move_focus(&mut self.ctx, None, false);
                }
            }
            PlatformFocusChange::LeftForward | PlatformFocusChange::LeftBackward => {
                if self.router.focused() == Some(elem) {
                    self.router
                        .tab_from(&mut self.ctx, change == PlatformFocusChange::LeftBackward);
                }
            }
        }
    }

    /// Retires one platform view: the main thread is told to destroy its OS
    /// view, and the slot is left empty so later slots keep their indices.
    #[inline(never)]
    pub(super) fn retire_platform_view(&mut self, slot: usize) {
        let id = self
            .platform
            .as_mut()
            .and_then(|p| p.views.get_mut(slot))
            .and_then(Option::take)
            .map(|e| e.id);
        if let Some(view) = id {
            self.send_platform_change(PlatformViewChange::Destroy { view });
        }
    }

    /// Retires every platform view, in mount order: a re-lower is their
    /// unmount (RFC-0069 §2).
    #[inline(never)]
    pub(super) fn retire_platform_views(&mut self) {
        let Some(p) = &mut self.platform else {
            return;
        };
        let gone: Vec<PlatformEntry> = p.views.drain(..).flatten().collect();
        for entry in gone {
            self.send_platform_change(PlatformViewChange::Destroy { view: entry.id });
        }
    }

    /// Whether `rect` overlaps a visible platform view of the surface being
    /// drawn (RFC-0069 §6), which is what promotes an `Overlay` into its own
    /// child surface.
    ///
    /// A placement in this frame wins over what was last shown: a view that
    /// just moved or hid is judged where it is now, not where it was.
    pub(super) fn overlaps_platform_view(
        &self,
        frame: &byard_core::frame::RenderFrame,
        rect: byard_core::frame::Rect,
    ) -> bool {
        let Some(p) = &self.platform else {
            return false;
        };
        for entry in p.views.iter().flatten() {
            if entry.surface != self.current_surface {
                continue;
            }
            let live = frame.placements().iter().rev().find(|p| p.view == entry.id);
            let Some(shown) = live.or(entry.shown.as_ref()) else {
                continue;
            };
            if !shown.is_shown() {
                continue;
            }
            let r = shown.visible_rect();
            if rect.x < r.x + r.width
                && r.x < rect.x + rect.width
                && rect.y < r.y + r.height
                && r.y < rect.y + rect.height
            {
                return true;
            }
        }
        false
    }

    /// Whether any platform view of `surface` asked to be drawn again through
    /// its [`Wake`](byard_core::Wake) (RFC-0070 §3).
    pub(super) fn platform_wants_drawing(&self, surface: byard_core::SurfaceId) -> bool {
        self.platform.as_ref().is_some_and(|p| {
            p.views
                .iter()
                .flatten()
                .any(|e| e.surface == surface && e.wake_slot.is_dirty())
        })
    }

    /// Runs an accessibility action aimed at a node a view described
    /// (RFC-0069 §8): a focus also moves Byard's keyboard focus there, and a
    /// native view hears the action whole.
    pub(super) fn run_access_action(&mut self, element: u32, action: AccessAction) {
        let owner = self
            .access
            .foreign
            .iter()
            .find(|(id, _)| id.0 == element)
            .map(|(_, owner)| *owner);
        match owner {
            Some(AccessForeign::Native(slot)) => {
                if action == AccessAction::Focus {
                    // A child of the view focuses the element the view is in:
                    // the router knows elements, not the view's own nodes.
                    let root = self
                        .access
                        .foreign
                        .iter()
                        .find(|(id, owner)| {
                            *owner == AccessForeign::Native(slot)
                                && id.0 & super::access::FOREIGN_NODE == 0
                        })
                        .map(|(id, _)| id.0);
                    if let Some(root) = root {
                        self.router.focus_element(&mut self.ctx, root);
                    }
                }
                let slot = usize::try_from(slot).unwrap_or(usize::MAX);
                if let Some(entry) = self.native_views.get_mut(slot).and_then(Option::as_mut) {
                    entry.view.on_access_action(action);
                }
            }
            Some(AccessForeign::Platform(_)) | None => {
                if action == AccessAction::Focus {
                    self.router.focus_element(&mut self.ctx, element);
                }
            }
        }
    }
}
