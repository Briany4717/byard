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
use byard_core::bridge::HostValue;
use byard_core::relay::{InputSender, PlatformChangeSender, WakeSlot};
use byard_core::render::{
    Placement, PlatformClip, PlatformEmitter, PlatformViewChange, PlatformViewId,
};
#[cfg(feature = "platform-textures")]
use byard_core::render::{PlatformPresentation, PresenterConditions, choose_presenter};

#[cfg(feature = "platform-textures")]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent visibility and compositing constraints"
)]
pub(super) struct PendingTextureView {
    pub(super) slot: usize,
    pub(super) view_id: PlatformViewId,
    pub(super) name: String,
    pub(super) anchor: Option<Symbol>,
    pub(super) placeholder_lines: Vec<String>,
    pub(super) drawn: byard_core::frame::Rect,
    pub(super) visible_rect: byard_core::frame::Rect,
    pub(super) clip: Option<PlatformClip>,
    pub(super) active_clip_shape: Option<byard_core::render::ClipShape>,
    pub(super) opacity: f32,
    pub(super) shown: bool,
    pub(super) headless: bool,
    pub(super) has_transform: bool,
    pub(super) has_shaped_clip: bool,
    pub(super) start_mark: byard_core::frame::LayerMark,
    pub(super) place: byard_core::frame::ReservedTexture,
    pub(super) texture: byard_core::render::PlatformTexture,
}

use super::{Interpreter, Lowered, PlatformEntry, PlatformState, Value};
use crate::diagnostics::CompileError;
use crate::interp::bridge::{host_to_value, value_to_host};
use crate::parser::ast::{Arg, Attr, AttrKind};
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
        anchor: Option<&Symbol>,
        contract: std::rc::Rc<super::intrinsics::Contract>,
    ) -> usize {
        let p = self.platform_mut();
        let slot = p.views.len();
        let id = PlatformViewId::new(p.next_id);
        p.next_id = p.next_id.wrapping_add(1);
        p.views.push(Some(PlatformEntry {
            contract,
            id,
            type_name: name.to_string(),
            anchor: anchor.cloned(),
            // Replaced by the surface the element is first drawn in. Lowering
            // happens before any window has been reached, so no surface id here
            // would be the right one.
            surface: byard_core::SurfaceId::MAIN,
            created: false,
            wake_slot: std::sync::Arc::new(WakeSlot::new()),
            #[cfg(feature = "platform-textures")]
            texture: byard_core::render::platform::uses_external_texture(name)
                .then(byard_core::render::PlatformTexture::default),
            #[cfg(feature = "platform-textures")]
            presentation: if byard_core::render::platform::uses_external_texture(name) {
                PlatformPresentation::ExternalTexture
            } else {
                PlatformPresentation::Subsurface
            },
            sent: Vec::new(),
            handlers: Vec::new(),
            shown: None,
            rect: None,
            warned: std::collections::HashSet::new(),
            elem: None,
            focused: false,
            commands: Vec::new(),
            hit: None,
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
        if entry.created
            || matches!(
                entry.contract.as_ref(),
                super::intrinsics::Contract::Declared(_)
            )
        {
            return;
        }
        let Some(input) = p.input.clone() else {
            return;
        };
        let view = entry.id;
        let wake = wake_hub.wake_for(&entry.wake_slot);
        entry.created = true;
        let emitter = PlatformEmitter::new(view, surface, input);
        #[cfg(feature = "platform-textures")]
        let emitter = emitter.with_texture(entry.texture.clone());
        let change = PlatformViewChange::Create {
            view,
            name: name.to_string(),
            surface,
            wake,
            emitter,
        };
        if let Some(tx) = p.tx.as_ref() {
            tx.send(change);
        }
    }

    /// Evaluates this element's declared props and sends the ones that changed
    /// to the main thread (RFC-0069 §2).
    pub(super) fn apply_platform_props(&mut self, name: &str, slot: usize, attrs: &[Attr]) {
        self.create_platform_view(name, slot);
        let Some(entry) = self
            .platform
            .as_ref()
            .and_then(|p| p.views.get(slot))
            .and_then(Option::as_ref)
        else {
            return;
        };
        let info = std::rc::Rc::clone(&entry.contract);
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

    /// Lowers `anchor.method(args)` when `anchor` names a platform view
    /// (RFC-0070 §4), after [`lower_command_call`](Self::lower_command_call)
    /// has validated the command against the view's catalog.
    ///
    /// The command is queued, not sent: an action cannot borrow the
    /// interpreter, so it raises a [`PendingPlatformCommand`] on a shared
    /// queue that [`drain_platform_commands`](Self::drain_platform_commands)
    /// places at the next `&mut self` point, as a controller call does.
    pub(super) fn lower_platform_command(
        &mut self,
        receiver: &Symbol,
        method: String,
        args: &[Arg],
        payload_name: Option<&Symbol>,
        span: crate::diagnostics::Span,
    ) -> Lowered {
        let mut arg_computes: Vec<Lowered> = args
            .iter()
            .map(|a| self.lower_expr(&a.value, payload_name))
            .collect();
        let queue = std::rc::Rc::clone(&self.pending_platform_commands);
        let diagnostics = std::rc::Rc::clone(&self.bridge.diagnostics);
        let receiver = receiver.clone();
        Box::new(move |ctx| {
            let mut host_args = Vec::with_capacity(arg_computes.len());
            for compute in &mut arg_computes {
                let value = compute(ctx);
                let Some(host) = value_to_host(&value) else {
                    diagnostics
                        .borrow_mut()
                        .push(CompileError::NonDataCommandArg {
                            span,
                            command: method.clone(),
                        });
                    return Value::Unit;
                };
                host_args.push(host);
            }
            queue.borrow_mut().push(PendingPlatformCommand {
                anchor: receiver.clone(),
                method: method.clone(),
                args: host_args,
            });
            Value::Unit
        })
    }

    /// Places every platform command raised since the last drain: records it
    /// on the view (for `byard test`) and queues it for the main thread.
    pub(super) fn drain_platform_commands(&mut self) {
        let pending: Vec<PendingPlatformCommand> =
            std::mem::take(&mut *self.pending_platform_commands.borrow_mut());
        for command in pending {
            let Some(slot) = self.platform_slot_named(command.anchor.as_str()) else {
                // The element unmounted between the action and the drain: a
                // command to a gone view has nowhere to land.
                continue;
            };
            let text = call_text(&command.method, &command.args);
            let change = {
                let Some(entry) = self
                    .platform
                    .as_mut()
                    .and_then(|p| p.views.get_mut(slot))
                    .and_then(Option::as_mut)
                else {
                    continue;
                };
                entry.commands.push(text);
                PlatformViewChange::Command {
                    view: entry.id,
                    name: command.method,
                    args: HostValue::List(command.args),
                }
            };
            self.send_platform_change(change);
        }
    }

    /// Raises a platform view's event, as its OS half would (RFC-0069 §2),
    /// for a test script: the handler in `byld` runs in this tick's order.
    ///
    /// # Errors
    ///
    /// When no mounted platform view has the `as` name (or type name) `view`.
    pub fn emit_platform_event(
        &mut self,
        view: &str,
        event: &str,
        value: HostValue,
    ) -> Result<(), String> {
        let entry = self.platform_entry_named(view)?;
        let id = entry.id;
        let type_name = &entry.type_name;
        let info = &entry.contract;
        if !info.events().any(|e| e == event) {
            let known = if info.events().next().is_none() {
                "it raises none".to_string()
            } else {
                format!(
                    "it raises {}",
                    info.events()
                        .map(|e| format!("`{e}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            return Err(format!("`{type_name}` raises no event `{event}`: {known}"));
        }
        self.dispatch_events(&[byard_core::InputEvent {
            kind: byard_core::EventKind::PlatformEvent,
            payload: Some(byard_core::InputPayload::Platform {
                view: id,
                event: event.to_string(),
                value,
            }),
            ..byard_core::InputEvent::default()
        }]);
        Ok(())
    }

    /// The commands `view` has been sent, in order, formatted `name(args)`:
    /// what a `byard test` step asserts.
    ///
    /// # Errors
    ///
    /// When no mounted platform view has the `as` name (or type name) `view`.
    pub fn platform_commands(&self, view: &str) -> Result<Vec<String>, String> {
        let entry = self.platform_entry_named(view)?;
        Ok(entry.commands.clone())
    }

    /// The `as` name (or type name) of every mounted platform view, for an
    /// error that says what could be named.
    #[must_use]
    pub fn platform_view_names(&self) -> Vec<String> {
        self.platform
            .as_ref()
            .into_iter()
            .flat_map(|p| p.views.iter().flatten())
            .map(|e| {
                e.anchor
                    .as_ref()
                    .map_or_else(|| e.type_name.clone(), |a| a.as_str().to_string())
            })
            .collect()
    }

    fn platform_slot_named(&self, view: &str) -> Option<usize> {
        let views = &self.platform.as_ref()?.views;
        let matches = |e: &PlatformEntry| {
            e.anchor.as_ref().is_some_and(|a| a.as_str() == view) || e.type_name == view
        };
        views
            .iter()
            .position(|e| {
                e.as_ref()
                    .filter(|entry| matches(entry))
                    .is_some_and(|entry| entry.shown.as_ref().is_some_and(|p| p.visible))
            })
            .or_else(|| views.iter().position(|e| e.as_ref().is_some_and(matches)))
    }

    fn platform_entry_named(&self, view: &str) -> Result<&PlatformEntry, String> {
        self.platform_slot_named(view)
            .and_then(|slot| self.platform.as_ref()?.views.get(slot)?.as_ref())
            .ok_or_else(|| {
                let names = self.platform_view_names();
                if names.is_empty() {
                    format!("no platform view is mounted; `{view}` names nothing")
                } else {
                    format!(
                        "no platform view named `{view}`; the mounted ones are {}",
                        names
                            .iter()
                            .map(|n| format!("`{n}`"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            })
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
        let drawn_at = self.router.handler_count();
        let Some(p) = &mut self.platform else {
            return;
        };
        p.rendered_slots.push(slot);
        if let Some(entry) = p.views.get_mut(slot).and_then(Option::as_mut) {
            entry.hit = Some((hit_rect, drawn_at));
        }

        let Some(entry) = p.views.get(slot).and_then(Option::as_ref) else {
            return;
        };
        let info = std::rc::Rc::clone(&entry.contract);
        let view_id = entry.id;
        #[cfg(feature = "platform-textures")]
        let texture = entry.texture.clone();
        #[cfg(feature = "platform-textures")]
        let texture_backed = texture.is_some();
        #[cfg(not(feature = "platform-textures"))]
        let texture_backed = false;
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
            radii: c.corner_radii(),
        });
        let exact_extras = cfg!(any(target_os = "macos", target_os = "windows"));
        let has_transform = transform.rotate != 0.0
            || (transform.scale[0] - 1.0).abs() > f32::EPSILON
            || (transform.scale[1] - 1.0).abs() > f32::EPSILON;
        let has_shaped_clip =
            active.is_some_and(|c| c.mask.is_some() || c.radii.iter().any(|&r| r > 0.0));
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
        if !texture_backed && let Some(attribute) = approximated {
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

        let placement_rect = byard_core::frame::Rect::new(drawn.x, drawn.y, drawn.w, drawn.h);
        let anchor = self
            .platform
            .as_ref()
            .and_then(|p| p.views.get(slot))
            .and_then(Option::as_ref)
            .and_then(|e| e.anchor.clone());
        if self.access.on {
            self.access_platform(
                frame,
                name,
                attrs,
                anchor.clone(),
                elem,
                rect,
                &transform,
                view_id,
            );
        }
        let headless = matches!(info.as_ref(), super::intrinsics::Contract::Declared(_))
            || self
                .platform
                .as_ref()
                .and_then(|p| p.input.as_ref())
                .is_none();

        #[cfg(feature = "platform-textures")]
        if self.overlay_paint_depth == 0
            && let Some(texture) = texture
        {
            let probe = Placement {
                view: view_id,
                rect: placement_rect,
                clip,
                opacity,
                visible: drawn.w > 0.0 && drawn.h > 0.0,
                presentation: PlatformPresentation::Subsurface,
            };
            let shown = probe.is_shown();
            if shown {
                self.publish_platform_text_input(frame, elem, &texture, drawn);
            }
            let visible_rect = probe.visible_rect();
            let placeholder_lines = if shown && (headless || !texture.has_subsurface_frame()) {
                self.collect_placeholder_lines(&info, name, attrs, anchor.as_ref())
            } else {
                Vec::new()
            };
            let place = frame.reserve_platform_texture();
            let start_mark = frame.current_layer_mark();
            let active_clip_shape = frame.current_clip_shape();
            self.platform_mut()
                .pending_texture_views
                .push(PendingTextureView {
                    slot,
                    view_id,
                    name: name.to_string(),
                    anchor,
                    placeholder_lines,
                    drawn: placement_rect,
                    visible_rect,
                    clip,
                    active_clip_shape,
                    opacity,
                    shown,
                    headless,
                    has_transform,
                    has_shaped_clip,
                    start_mark,
                    place,
                    texture,
                });
        } else {
            self.paint_non_deferred_platform_view(
                &info,
                frame,
                slot,
                view_id,
                elem,
                name,
                attrs,
                anchor.as_ref(),
                drawn,
                placement_rect,
                clip,
                opacity,
                headless,
                texture,
            );
        }
        #[cfg(not(feature = "platform-textures"))]
        {
            let _ = (elem, has_transform, has_shaped_clip);
            self.paint_non_deferred_platform_view(
                &info,
                frame,
                slot,
                view_id,
                name,
                attrs,
                anchor.as_ref(),
                drawn,
                placement_rect,
                clip,
                opacity,
                headless,
            );
        }

        // The handlers of the events the view declared, lowered against this
        // element's scope. Rebuilt every frame, as a native view's are.
        let mut handlers = Vec::new();
        for attr in attrs {
            if !info.events().any(|e| e == attr.name.as_str()) {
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
    }

    #[cfg(feature = "platform-textures")]
    fn publish_platform_text_input(
        &self,
        frame: &mut byard_core::frame::RenderFrame,
        elem: Option<u32>,
        texture: &byard_core::render::PlatformTexture,
        drawn: crate::interp::intrinsics::Rect,
    ) {
        if elem.is_some()
            && elem == self.router.focused()
            && let Some((mut caret, context)) = texture.text_input()
        {
            caret.x += drawn.x;
            caret.y += drawn.y;
            frame.set_text_input(byard_core::frame::TextInputState {
                caret,
                secret: false,
            });
            frame.set_surrounding(context);
        }
    }

    /// Draws what stands in for an OS view in a run with no window (RFC-0069
    /// §11): the view's [`snapshot`](byard_core::render::PlatformView::snapshot)
    /// when it returns one, else a faint panel with the element's name and its
    /// `str` props, at the element's rect.
    #[allow(clippy::too_many_arguments)]
    fn paint_non_deferred_platform_view(
        &mut self,
        info: &super::intrinsics::Contract,
        frame: &mut byard_core::frame::RenderFrame,
        slot: usize,
        view_id: PlatformViewId,
        #[cfg(feature = "platform-textures")] elem: Option<u32>,
        name: &str,
        attrs: &[Attr],
        anchor: Option<&Symbol>,
        drawn: crate::interp::intrinsics::Rect,
        placement_rect: byard_core::frame::Rect,
        clip: Option<PlatformClip>,
        opacity: f32,
        headless: bool,
        #[cfg(feature = "platform-textures")] texture: Option<byard_core::render::PlatformTexture>,
    ) {
        #[cfg(feature = "platform-textures")]
        let texture_backed = texture.is_some();
        #[cfg(not(feature = "platform-textures"))]
        let texture_backed = false;
        let placement = Placement {
            clip,
            opacity,
            visible: drawn.w > 0.0 && drawn.h > 0.0,
            #[cfg(feature = "platform-textures")]
            presentation: if texture_backed {
                PlatformPresentation::ExternalTexture
            } else {
                PlatformPresentation::Subsurface
            },
            ..Placement::new(view_id, placement_rect)
        };
        let shown = placement.is_shown();
        let visible_rect = placement.visible_rect();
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
        if visible && !texture_backed {
            // What is drawn after this and overlaps it is under it (RFC-0069
            // §6).
            self.platform_mut().painted.push((name.to_string(), drawn));
        }

        #[cfg(feature = "platform-textures")]
        let placeholder = if shown && let Some(texture) = texture {
            self.publish_platform_text_input(frame, elem, &texture, drawn);
            let layout = byard_core::render::Layout::new([drawn.x, drawn.y, drawn.w, drawn.h]);
            !frame.render_platform_texture(view_id, &texture, layout)
        } else {
            headless
        };
        #[cfg(not(feature = "platform-textures"))]
        let placeholder = headless;
        if shown && placeholder {
            let lines = self.collect_placeholder_lines(info, name, attrs, anchor);
            self.paint_platform_placeholder_lines(
                frame,
                matches!(info, super::intrinsics::Contract::Linked { .. }).then_some(view_id),
                name,
                lines,
                crate::interp::intrinsics::Rect::new(
                    visible_rect.x,
                    visible_rect.y,
                    visible_rect.width,
                    visible_rect.height,
                ),
                opacity,
            );
        }
    }

    #[cfg(feature = "platform-textures")]
    pub(super) fn resolve_platform_presenters(
        &mut self,
        frame: &mut byard_core::frame::RenderFrame,
    ) {
        let Some(p) = &mut self.platform else {
            return;
        };
        if p.pending_texture_views.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut p.pending_texture_views);
        for ptv in pending {
            frame.sync_platform_texture_support(&ptv.texture);
            let covered_by_content =
                ptv.shown && frame.has_content_over(ptv.start_mark, ptv.visible_rect);
            let mode = choose_presenter(PresenterConditions {
                host_supports_subsurface: ptv.texture.subsurface_capable(),
                covered_by_content,
                has_transform: ptv.has_transform,
                has_shaped_clip: ptv.has_shaped_clip,
                needs_alpha_compositing: ptv.opacity < 1.0 - f32::EPSILON
                    && !ptv.texture.subsurface_supports_alpha(),
            });
            let placement = Placement {
                view: ptv.view_id,
                rect: ptv.drawn,
                clip: ptv.clip,
                opacity: ptv.opacity,
                visible: ptv.drawn.width > 0.0 && ptv.drawn.height > 0.0,
                presentation: mode,
            };
            let changed = self
                .platform
                .as_ref()
                .and_then(|p| p.views.get(ptv.slot))
                .and_then(Option::as_ref)
                .is_none_or(|e| e.shown != Some(placement.clone()));
            if let Some(entry) = self
                .platform
                .as_mut()
                .and_then(|p| p.views.get_mut(ptv.slot))
                .and_then(Option::as_mut)
            {
                entry.presentation = mode;
                if changed {
                    entry.shown = Some(placement.clone());
                    entry.rect = Some(placement.rect);
                }
            }
            if changed {
                frame.push_placement(placement);
            }
            let prev_mode = ptv.texture.presentation();
            ptv.texture.set_presentation(mode);
            match mode {
                PlatformPresentation::ExternalTexture => {
                    let layout = byard_core::render::Layout::new([
                        ptv.drawn.x,
                        ptv.drawn.y,
                        ptv.drawn.width,
                        ptv.drawn.height,
                    ]);
                    let drew = ptv.shown
                        && frame.fill_platform_texture(
                            ptv.place,
                            ptv.active_clip_shape,
                            ptv.view_id,
                            &ptv.texture,
                            layout,
                        );
                    if ptv.shown && !drew {
                        let lines = if ptv.placeholder_lines.is_empty() {
                            default_placeholder_lines(&ptv.name, ptv.anchor.as_ref())
                        } else {
                            ptv.placeholder_lines
                        };
                        self.paint_platform_placeholder_lines(
                            frame,
                            Some(ptv.view_id),
                            &ptv.name,
                            lines,
                            crate::interp::intrinsics::Rect::new(
                                ptv.visible_rect.x,
                                ptv.visible_rect.y,
                                ptv.visible_rect.width,
                                ptv.visible_rect.height,
                            ),
                            ptv.opacity,
                        );
                    }
                }
                PlatformPresentation::Subsurface => {
                    if prev_mode == PlatformPresentation::ExternalTexture {
                        frame.retire_platform_texture(ptv.view_id, &ptv.texture);
                    }
                    if ptv.shown
                        && (ptv.headless
                            || (!ptv.texture.has_subsurface_frame()
                                && !ptv.texture.has_pending_handoff()))
                    {
                        let lines = if ptv.placeholder_lines.is_empty() {
                            default_placeholder_lines(&ptv.name, ptv.anchor.as_ref())
                        } else {
                            ptv.placeholder_lines
                        };
                        self.paint_platform_placeholder_lines(
                            frame,
                            Some(ptv.view_id),
                            &ptv.name,
                            lines,
                            crate::interp::intrinsics::Rect::new(
                                ptv.visible_rect.x,
                                ptv.visible_rect.y,
                                ptv.visible_rect.width,
                                ptv.visible_rect.height,
                            ),
                            ptv.opacity,
                        );
                    }
                }
            }
        }
    }

    fn collect_placeholder_lines(
        &mut self,
        info: &super::intrinsics::Contract,
        name: &str,
        attrs: &[Attr],
        anchor: Option<&Symbol>,
    ) -> Vec<String> {
        let mut lines = default_placeholder_lines(name, anchor);
        for prop in info.props() {
            if prop.ty == byard_core::render::NativePropType::Str
                && let Some(value) = self.eval_str_prop(attrs, prop.name)
            {
                lines.push(format!("{}: {value}", prop.name));
            }
        }
        lines
    }

    fn paint_platform_placeholder_lines(
        &mut self,
        frame: &mut byard_core::frame::RenderFrame,
        id: Option<PlatformViewId>,
        name: &str,
        lines: Vec<String>,
        rect: crate::interp::intrinsics::Rect,
        opacity: f32,
    ) {
        // A linked Rust view may know how to draw itself; a stand-in never
        // does. Asking costs one registry lookup per headless frame.
        if let Some(id) = id
            && let Some(view) = byard_core::render::platform::create(name)
            && let Some(image) = view.snapshot()
        {
            let src = format!("platform-snapshot:{}", id.index());
            frame.push_texture(byard_core::frame::TextureSampler {
                rect: [rect.x, rect.y, rect.w, rect.h],
                src: src.clone(),
                fit: byard_core::frame::ImageFit::Fill,
                radii: [0.0; 4],
                smooth: 0.0,
                opacity,
                dirty: true,
            });
            self.pending_snapshots.insert(src, image);
            return;
        }
        // Both in the theme's ink, so they show on a light window and a dark one.
        let ink = super::intrinsics::color_rgba_auto(self.theme.on_surface());
        let panel = [ink[0], ink[1], ink[2], ink[3] * 0.06 * opacity];
        frame.push_instance(byard_core::frame::BoxInstance {
            rect: [rect.x, rect.y, rect.w, rect.h],
            color: panel,
            radii: [8.0; 4],
            transform: byard_core::frame::Transform::IDENTITY,
            smooth: 0.0,
        });
        let color = [ink[0], ink[1], ink[2], ink[3] * 0.6 * opacity];
        let family = self.resolve_family(&[]);
        frame.begin_clip(byard_core::frame::Rect::new(rect.x, rect.y, rect.w, rect.h));
        let mut y = rect.y + 6.0;
        for line in lines {
            frame.push_text(byard_core::TextLine {
                align: byard_core::frame::TextAlign::Start,
                max_lines: 1,
                ellipsis: true,
                weight: 400,
                family: family.clone(),
                variations: None,
                spacing: byard_core::text::TypeSpacing::default(),
                x: rect.x + 8.0,
                y,
                text: line,
                font_size: 12.0,
                color,
                dirty: true,
            });
            y += 16.0;
        }
        frame.end_clip();
    }

    /// The snapshots the headless draw collected, keyed by the texture source
    /// their frame names them with, drained so `App::shot` uploads each once.
    pub fn take_snapshots(&mut self) -> Vec<(String, byard_core::render::Image)> {
        std::mem::take(&mut self.pending_snapshots)
            .into_iter()
            .collect()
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
            // Not in the tree this frame, so neither focus nor the pointer
            // reaches it.
            p.captured.retain(|_, target| *target != slot);
            entry.elem = None;
            entry.hit = None;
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
        if let Some(byard_core::InputPayload::PlatformDestroyed { view }) = &event.payload {
            if let Some(p) = &mut self.platform {
                p.retired_handlers.retain(|(id, _)| id != view);
            }
            return;
        }
        let Some(byard_core::InputPayload::Platform {
            view,
            event: name,
            value,
        }) = event.payload.as_ref()
        else {
            return;
        };
        let value = host_to_value(value);
        let Self { platform, ctx, .. } = self;
        let Some(p) = platform.as_mut() else {
            return;
        };
        if let Some(entry) = p.views.iter_mut().flatten().find(|e| e.id == *view) {
            if let Some((_, action)) = entry.handlers.iter_mut().find(|(n, _)| n == name) {
                action(ctx, Some(&value));
            }
        } else if let Some((_, handlers)) = p.retired_handlers.iter_mut().find(|(id, _)| id == view)
        {
            if let Some((_, action)) = handlers.iter_mut().find(|(n, _)| n == name) {
                action(ctx, Some(&value));
            }
        }
    }

    /// Gives each platform view the events that are its own (RFC-0069 §5,
    /// RFC-0075 §4), and marks them in `consumed` so nothing behind it gets
    /// them too.
    ///
    /// A press over a view, unless something drawn over it takes presses
    /// there, goes to the view in its own coordinates, and so do the moves
    /// and the release that follow it, wherever the pointer goes. A move or a
    /// scroll over a view, with no press held elsewhere, is the view's as
    /// well. While the view's element has focus, its keys but Tab go to it
    /// too, but a
    /// chord with Ctrl, Alt or Meta, or a function key, is offered to the
    /// program's shortcuts first: the app's own commands, such as a new tab,
    /// come before the page's.
    #[inline(never)]
    pub(super) fn dispatch_to_platform_views(
        &mut self,
        events: &[byard_core::InputEvent],
        consumed: &mut [bool],
    ) {
        use byard_core::EventKind as Kind;
        use byard_core::platform::InputPayload;

        let Some(p) = &self.platform else {
            return;
        };
        if !p
            .views
            .iter()
            .flatten()
            .any(|e| e.hit.is_some() && routed(e))
        {
            return;
        }
        let surface = self.current_surface;
        for (i, ev) in events.iter().enumerate() {
            if consumed[i] {
                continue;
            }
            let pointer = (surface, ev.pointer);
            let captured = self
                .platform
                .as_ref()
                .and_then(|p| p.captured.get(&pointer).copied());
            let target = match ev.kind {
                Kind::PointerDown
                | Kind::PointerUp
                | Kind::PointerMove
                | Kind::Wheel
                | Kind::Scroll => {
                    if let Some(slot) = captured {
                        Some(slot)
                    } else if ev.kind == Kind::PointerUp {
                        None
                    } else {
                        self.platform_view_at(ev.pos, surface)
                    }
                }
                Kind::KeyDown
                | Kind::KeyUp
                | Kind::TextInput
                | Kind::Composition
                | Kind::CompositionCommit
                | Kind::CompositionEnd => {
                    let focused = self.router.focused();
                    let slot = self.platform.as_ref().and_then(|p| {
                        p.views.iter().position(|e| {
                            e.as_ref().is_some_and(|e| {
                                e.surface == surface
                                    && e.hit.is_some()
                                    && routed(e)
                                    && e.elem.is_some()
                                    && e.elem == focused
                            })
                        })
                    });
                    match (slot, ev.kind, ev.payload.as_ref()) {
                        (Some(_), Kind::KeyDown, Some(InputPayload::Key(key)))
                            if (ev.mods.ctrl
                                || ev.mods.alt
                                || ev.mods.meta
                                || is_function_key(key))
                                && self.fire_shortcut(ev.mods, key) =>
                        {
                            consumed[i] = true;
                            None
                        }
                        // Tab moves Byard's focus, in and out of the view
                        // (RFC-0069 §7): a view that draws into Byard cannot
                        // say when Tab leaves its last control.
                        (Some(_), Kind::KeyDown | Kind::KeyUp, Some(InputPayload::Key(key)))
                            if key == "Tab" =>
                        {
                            None
                        }
                        (Some(_), Kind::KeyUp, Some(InputPayload::Key(key))) => {
                            // The router never sees this release, so the
                            // chord is made fresh here.
                            self.shortcut_key_up(key);
                            slot
                        }
                        // The page makes its own text from the keys it gets.
                        (Some(_), Kind::TextInput, _) => {
                            consumed[i] = true;
                            None
                        }
                        _ => slot,
                    }
                }
                _ => None,
            };
            let Some(slot) = target else {
                continue;
            };
            let Some(entry) = self
                .platform
                .as_mut()
                .and_then(|p| p.views.get_mut(slot))
                .and_then(Option::as_mut)
            else {
                continue;
            };
            let Some((rect, _)) = entry.hit else {
                continue;
            };
            let view = entry.id;
            let mut event = ev.clone();
            if ev.kind.is_positional() {
                event.pos = (ev.pos.0 - rect.x, ev.pos.1 - rect.y);
            }
            consumed[i] = true;
            if let Some(p) = self.platform.as_mut() {
                match ev.kind {
                    Kind::PointerDown => {
                        p.captured.insert(pointer, slot);
                    }
                    Kind::PointerUp => {
                        p.captured.remove(&pointer);
                    }
                    _ => {}
                }
            }
            self.send_platform_change(PlatformViewChange::Input {
                view,
                event: Box::new(event),
            });
        }
    }

    /// The platform view drawn at `pos` on `surface`, by slot, unless an
    /// element drawn over it takes presses there.
    fn platform_view_at(&self, pos: (f32, f32), surface: byard_core::SurfaceId) -> Option<usize> {
        let platform = self.platform.as_ref()?;
        let (px, py) = pos;
        platform
            .views
            .iter()
            .enumerate()
            .filter_map(|(slot, e)| {
                let e = e.as_ref()?;
                let (r, drawn_at) = e.hit?;
                let inside = px >= r.x && px < r.x + r.w && py >= r.y && py < r.y + r.h;
                (e.surface == surface && inside && routed(e)).then_some((slot, drawn_at))
            })
            // The one drawn last is on top.
            .max_by_key(|&(_, drawn_at)| drawn_at)
            .filter(|&(_, drawn_at)| !self.router.claims_pointer_from(pos, drawn_at))
            .map(|(slot, _)| slot)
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
        let retired = self
            .platform
            .as_mut()
            .and_then(|p| p.views.get_mut(slot))
            .and_then(Option::take)
            .map(|entry| {
                #[cfg(feature = "platform-textures")]
                if entry.texture.is_some() {
                    self.pending_texture_releases
                        .push(entry.id.texture_view_id());
                }
                (entry.id, entry.created, entry.handlers)
            });
        if let Some((view, created, handlers)) = retired {
            if let Some(p) = self.platform.as_mut() {
                p.captured.retain(|_, target| *target != slot);
                if created && !handlers.is_empty() {
                    if p.retired_handlers.len() >= 32 {
                        p.retired_handlers.pop_front();
                    }
                    p.retired_handlers.push_back((view, handlers));
                }
            }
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
        p.retired_handlers.clear();
        p.captured.clear();
        #[cfg(feature = "platform-textures")]
        p.pending_texture_views.clear();
        let gone: Vec<PlatformEntry> = p.views.drain(..).flatten().collect();
        for entry in gone {
            #[cfg(feature = "platform-textures")]
            if entry.texture.is_some() {
                self.pending_texture_releases
                    .push(entry.id.texture_view_id());
            }
            self.send_platform_change(PlatformViewChange::Destroy { view: entry.id });
        }
    }

    /// Whether `rect` overlaps a visible platform view of the surface being
    /// drawn (RFC-0069 §6), which is what promotes an `Overlay` into its own
    /// child surface.
    ///
    /// A placement in this frame wins over what was last shown: a view that
    /// just moved or hid is judged where it is now, not where it was. A view
    /// drawn as its placeholder is part of the window's own surface, so an
    /// overlay above it stays there too: with no host, a child surface would
    /// be drawn nowhere.
    pub(super) fn overlaps_platform_view(
        &self,
        frame: &byard_core::frame::RenderFrame,
        rect: byard_core::frame::Rect,
    ) -> bool {
        let Some(p) = &self.platform else {
            return false;
        };
        if p.input.is_none() {
            return false;
        }
        for entry in p.views.iter().flatten() {
            if entry.surface != self.current_surface
                || matches!(
                    entry.contract.as_ref(),
                    super::intrinsics::Contract::Declared(_)
                )
            {
                continue;
            }
            #[cfg(feature = "platform-textures")]
            if entry.texture.is_some()
                && entry.presentation == PlatformPresentation::ExternalTexture
            {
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

/// A platform-view command raised by a running action and not yet placed.
pub(super) struct PendingPlatformCommand {
    /// The element `as` name (or type name) the call was written on.
    pub(super) anchor: Symbol,
    /// The method name, as byld writes it.
    pub(super) method: String,
    /// Arguments, converted to the boundary value.
    pub(super) args: Vec<HostValue>,
}

/// Formats one command as a test writes it: `goBack()`, `find("docs")`.
fn call_text(method: &str, args: &[HostValue]) -> String {
    let args: Vec<String> = args.iter().map(host_text).collect();
    format!("{method}({})", args.join(", "))
}

/// One boundary value as byld would write it, for a command assertion.
fn host_text(value: &HostValue) -> String {
    match value {
        HostValue::Unit => "()".to_string(),
        HostValue::Bool(b) => b.to_string(),
        HostValue::Int(n) => n.to_string(),
        HostValue::Float(f) => f.to_string(),
        HostValue::Str(s) => format!("{s:?}"),
        HostValue::List(items) => {
            let items: Vec<String> = items.iter().map(host_text).collect();
            format!("[{}]", items.join(", "))
        }
        HostValue::Record(fields) => {
            let fields: Vec<String> = fields
                .iter()
                .map(|(k, v)| format!("{k}: {}", host_text(v)))
                .collect();
            format!("{{{}}}", fields.join(", "))
        }
        HostValue::Bytes(bytes) => format!("bytes({})", bytes.len()),
    }
}

/// Whether `key` names a function key, `F1` to `F24`, which a page does not
/// get before the program's shortcuts.
fn is_function_key(key: &str) -> bool {
    key.strip_prefix('F')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n))
}

/// Whether Byard routes input to this view (RFC-0075 §4): one that draws into
/// Byard's surfaces. An OS view gets its input from the OS, and offers back
/// the keys it does not take (RFC-0069 §10c), so routing those to it again
/// would loop.
fn routed(entry: &PlatformEntry) -> bool {
    #[cfg(feature = "platform-textures")]
    {
        entry.texture.is_some()
    }
    #[cfg(not(feature = "platform-textures"))]
    {
        let _ = entry;
        false
    }
}

fn default_placeholder_lines(name: &str, anchor: Option<&Symbol>) -> Vec<String> {
    let mut title = name.to_string();
    if let Some(anchor) = anchor {
        title.push_str(" \"");
        title.push_str(anchor.as_str());
        title.push('"');
    }
    vec![title]
}
