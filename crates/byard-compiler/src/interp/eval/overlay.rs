//! Overlays and anchored placement (RFC-0017, RFC-0036).
//!
//! An `Overlay` leaves its parent's layout and is built, laid out and emitted
//! after the main tree, above it, in declaration order. This is that second
//! pass: finding the mounted overlays, giving each its own layout, placing an
//! anchored one against the element it names (and flipping it to the other
//! side when it would leave the viewport), sizing it to its anchor, and
//! registering the scrim tap and `Escape` that dismiss it. The `anchor_to:`
//! names are checked here too, when the view is lowered.

use super::layout::Pools;
use super::{Interpreter, RenderNode, access};
use crate::diagnostics::{CompileError, Span};
use crate::interp::intrinsics::color_rgba_auto;
use crate::parser::ast::{Attr, AttrKind, ElementNode, Expr, Member, ViewDecl};

/// How opaque the theme's `scrim` colour is drawn over the page (the Material 3
/// scrim opacity).
const SCRIM_ALPHA: f32 = 0.32;

impl Interpreter {
    /// The colour a modal overlay dims the page with when it names none: the
    /// active scheme's `scrim` role at [`SCRIM_ALPHA`], linear RGBA. A theme
    /// without the role (it cannot be: `byard-base` has it) dims with black.
    fn theme_scrim(&self) -> [f32; 4] {
        let hex = self.theme.color("scrim", self.theme_is_dark()).unwrap_or(0);
        let [r, g, b, _] = color_rgba_auto(hex);
        [r, g, b, SCRIM_ALPHA]
    }
}

/// What an `anchor_to:` points at (RFC-0066 §5).
pub(super) enum AnchorTarget {
    /// An element, by the identity its `as` name has in the view the overlay
    /// child was written in.
    Element(u32),
    /// A text, looked up among every `as` name in the window.
    Name(String),
}

/// Whether the overlay names its own `scrim:` colour.
fn has_scrim_prop(attrs: &[Attr]) -> bool {
    attrs.iter().any(|a| a.name.as_str() == "scrim")
}

/// One `Overlay`'s built layout (RFC-0017): its absolute wrapper node plus a
/// per-child emission slot. Holds borrows into the frozen render tree, so its
/// lifetime is scoped to a single [`Interpreter::render`] call.
pub(super) struct OverlayLayout<'a> {
    /// The `RenderNode::Overlay` this describes (source of `attrs`/`children`).
    node: &'a RenderNode,
    /// The animation slot it was expanded under: the leaving group, when it
    /// is on its way out (RFC-0066 §3).
    pub(super) anim: super::animation::AnimSlot,
    /// The absolute wrapper container in the atlas; its node index doubles as
    /// the modal scrim's element id.
    pub(super) wrapper_id: byard_core::atlas::layout::AtlasNodeId,
    /// One slot per built child, in declaration order.
    children: Vec<OverlayChildSlot<'a>>,
}

/// A single overlay child ready to emit (RFC-0017): the child render node, its
/// atlas id, and the flat-id list its render walk consumes.
struct OverlayChildSlot<'a> {
    node: &'a RenderNode,
    id: byard_core::atlas::layout::AtlasNodeId,
    flat_ids: Vec<byard_core::atlas::layout::AtlasNodeId>,
    /// The `for` row and view instance the child belongs to, for the emission
    /// pass, which runs away from where the child was written and starts from
    /// none.
    anim: super::animation::AnimSlot,
}

/// The absolute, inset-0 anchor wrapper style for an overlay child (RFC-0017
/// §Positioning). Direction is `Column`, so `justify` drives the vertical edge
/// and `align` the horizontal one. An unanchored child keeps the default
/// (`Start`/`Stretch`), so a `grow` scrim fills the viewport; an anchored child
/// is pinned to the requested edge/centre.
/// Where an anchored overlay's box goes, given its anchor's rect (RFC-0036).
///
/// Pure, and separated from the render walk on purpose: placement is the part
/// with the arithmetic and the flip rule, and it is the part worth testing
/// without a GPU, a frame, or a layout tree.
///
/// `edge` picks the side of `anchor` to sit on, `align` lines the overlay up
/// along the other axis, and `gap` is the space between the two boxes.
#[must_use]
fn anchor_placement(
    anchor: crate::interp::intrinsics::Rect,
    size: (f32, f32),
    edge: &str,
    align: &str,
    gap: f32,
) -> (f32, f32) {
    let (w, h) = size;
    // Along the anchor's cross axis: `start` lines the near edges up, `end`
    // the far ones, `center` the midpoints.
    let across = |anchor_start: f32, anchor_len: f32, own_len: f32| match align {
        "end" => anchor_start + anchor_len - own_len,
        "center" => anchor_start + (anchor_len - own_len) / 2.0,
        _ => anchor_start,
    };
    match edge {
        "above" => (across(anchor.x, anchor.w, w), anchor.y - gap - h),
        "before" => (anchor.x - gap - w, across(anchor.y, anchor.h, h)),
        "after" => (anchor.x + anchor.w + gap, across(anchor.y, anchor.h, h)),
        // `below` is the default, and the one an autocomplete wants.
        _ => (across(anchor.x, anchor.w, w), anchor.y + anchor.h + gap),
    }
}

/// The opposite side, for the flip (RFC-0036 §"Flip logic").
#[must_use]
fn flipped_edge(edge: &str) -> &'static str {
    match edge {
        "above" => "below",
        "before" => "after",
        "after" => "before",
        _ => "above",
    }
}

/// Places an anchored overlay, flipping to the opposite edge when the first
/// choice would leave the viewport (RFC-0036).
///
/// Default-on, because an autocomplete that renders off the bottom of the
/// window is a bug in almost every case; `anchor_flip: false` opts out.
///
/// A flip happens at most once. If both sides overflow (a viewport too small
/// to hold the overlay either way), the side with more room wins and the box is
/// clamped into view rather than rendered where nobody can reach it.
#[must_use]
fn anchor_placement_flipped(
    anchor: crate::interp::intrinsics::Rect,
    size: (f32, f32),
    edge: &str,
    align: &str,
    gap: f32,
    flip: bool,
    viewport: (f32, f32),
) -> (f32, f32) {
    let (w, h) = size;
    let (vw, vh) = viewport;
    let fits = |(x, y): (f32, f32)| x >= 0.0 && y >= 0.0 && x + w <= vw && y + h <= vh;

    let first = anchor_placement(anchor, size, edge, align, gap);
    if !flip || fits(first) {
        return clamp_into(first, size, viewport);
    }
    let other = anchor_placement(anchor, size, flipped_edge(edge), align, gap);
    if fits(other) {
        return other;
    }
    // Neither fits. Keep whichever leaves more of the overlay on screen, then
    // clamp; a half-visible dropdown over its own field is the documented
    // last resort and beats one that is entirely off-screen.
    let visible = |(x, y): (f32, f32)| {
        let vx = (x + w).min(vw) - x.max(0.0);
        let vy = (y + h).min(vh) - y.max(0.0);
        vx.max(0.0) * vy.max(0.0)
    };
    let best = if visible(other) > visible(first) {
        other
    } else {
        first
    };
    clamp_into(best, size, viewport)
}

/// Slides a box back inside the viewport without resizing it.
#[must_use]
fn clamp_into(pos: (f32, f32), size: (f32, f32), viewport: (f32, f32)) -> (f32, f32) {
    let (w, h) = size;
    let (vw, vh) = viewport;
    // `max(0.0)` last, so a box larger than the viewport pins to the top-left
    // rather than to a negative coordinate.
    (pos.0.min(vw - w).max(0.0), pos.1.min(vh - h).max(0.0))
}

/// The nearest declared anchor name to `name`, for the diagnostic's hint.
fn closest_anchor(name: &str, declared: &[String]) -> Option<String> {
    declared
        .iter()
        .filter(|d| {
            // Cheap and good enough for a hint: same first letter and a
            // similar length is what a typo usually looks like.
            d.chars().next() == name.chars().next() && d.len().abs_diff(name.len()) <= 2
        })
        .min_by_key(|d| d.len().abs_diff(name.len()))
        .cloned()
}

fn anchor_wrapper_style(anchor: Option<&str>) -> byard_core::atlas::layout::ContainerStyle {
    use byard_core::atlas::layout::{Align, ContainerStyle, FlexDir, Justify};
    let mut style = ContainerStyle::default()
        .with_absolute(true)
        .with_direction(FlexDir::Column);
    let (justify, align) = match anchor {
        Some("center") => (Some(Justify::Center), Some(Align::Center)),
        Some("top") => (Some(Justify::Start), Some(Align::Center)),
        Some("bottom") => (Some(Justify::End), Some(Align::Center)),
        Some("start") => (Some(Justify::Center), Some(Align::Start)),
        // RFC-0036: an element-anchored child sizes to its content and is
        // moved into place afterwards, so it pins to the origin and stretches
        // on neither axis.
        Some("__anchored") => (Some(Justify::Start), Some(Align::Start)),
        Some("end") => (Some(Justify::Center), Some(Align::End)),
        // No anchor (a scrim): keep flow defaults so `grow` fills the viewport.
        _ => (None, None),
    };
    if let Some(j) = justify {
        style = style.with_justify(j);
    }
    if let Some(a) = align {
        style = style.with_align(a);
    }
    style
}

impl Interpreter {
    /// Collects every mounted `Overlay` in `nodes` in pre-order (RFC-0017 mount =
    /// declaration order), expanding reactive `when`/`for` (RFC-0018) so an
    /// overlay inside a live branch/body is found. Recurses through `Box` and an
    /// overlay's own children, so a nested overlay is collected as its own later
    ///, hence higher, stack entry.
    pub(super) fn collect_overlays<'a>(
        &mut self,
        nodes: &'a [RenderNode],
        pools: Pools<'a>,
        out: &mut Vec<(&'a RenderNode, super::animation::AnimSlot)>,
    ) -> usize {
        self.collect_overlays_in(nodes, pools, self.anim_slot, out, None)
    }

    /// [`collect_overlays`](Self::collect_overlays) from an explicit slot. In a
    /// surface that hosts popups (RFC-0068 §7) an anchored overlay is not one of
    /// the surface's overlays, nor is anything inside it: it goes to `popups`
    /// when the caller wants them, and is dropped otherwise.
    pub(super) fn collect_overlays_in<'a>(
        &mut self,
        nodes: &'a [RenderNode],
        pools: Pools<'a>,
        slot: super::animation::AnimSlot,
        out: &mut Vec<(&'a RenderNode, super::animation::AnimSlot)>,
        mut popups: Option<&mut Vec<(&'a RenderNode, super::animation::AnimSlot)>>,
    ) -> usize {
        // The layout pass visits these same mounted nodes. Count them here
        // to size the first build without a separate walk. Synthesized
        // wrappers and host menus make this a hint, never an identity check.
        let concrete_nodes = self.child_walk(nodes, pools, slot);
        let mut count = concrete_nodes.len();
        for concrete in concrete_nodes.iter() {
            match concrete.node {
                RenderNode::Overlay {
                    attrs, children, ..
                } => {
                    if self.is_popup_overlay(attrs, children, pools, concrete.slot) {
                        if let Some(popups) = popups.as_deref_mut() {
                            popups.push((concrete.node, concrete.slot));
                        } else if !self.popup.host {
                            // A window's own overlay that opted in: the popup
                            // pass has something to find this draw.
                            self.popup.opt_in_seen = true;
                        }
                        continue;
                    }
                    out.push((concrete.node, concrete.slot));
                    count += self.collect_overlays_in(
                        children,
                        pools,
                        concrete.slot,
                        out,
                        popups.as_deref_mut(),
                    );
                }
                RenderNode::Box { children, .. } => {
                    count += self.collect_overlays_in(
                        children,
                        pools,
                        concrete.slot,
                        out,
                        popups.as_deref_mut(),
                    );
                }
                // RFC-0026 × RFC-0017: a modal opened by a live screen floats
                // over the whole app, exactly as one opened anywhere else.
                RenderNode::Nav { pool, .. } => {
                    if let Some(p) = pools.navs.get(*pool) {
                        for screen in &p.live {
                            count += self.collect_overlays_in(
                                &p.entries[screen.entry].nodes,
                                pools,
                                concrete.slot,
                                out,
                                popups.as_deref_mut(),
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        count
    }

    /// Builds one `Overlay`'s layout into the atlas (RFC-0017): each child is
    /// laid out at its natural size, then wrapped in an absolute, inset-0
    /// container whose `justify`/`align` realise the child's `anchor` within the
    /// viewport. All the anchor wrappers hang off one absolute overlay wrapper.
    /// Returns the wrapper id and per-child emission slots. `None` if `ov` is not
    /// an `Overlay` or the atlas rejects the nodes.
    pub(super) fn build_overlay_layout<'a>(
        &mut self,
        ov: &'a RenderNode,
        ov_slot: super::animation::AnimSlot,
        pools: Pools<'a>,
    ) -> Option<OverlayLayout<'a>> {
        let RenderNode::Overlay { children, .. } = ov else {
            return None;
        };
        // RFC-0018: an overlay's direct children may be reactive `when`/`for`;
        // expand them to concrete anchor targets before laying each out. Under
        // the slot the overlay itself was expanded with, so that what is inside
        // one that is leaving is leaving too (RFC-0066 §3).
        let concrete = self.expand_concrete_in(children, pools, ov_slot);
        let mut anchor_ids = Vec::with_capacity(concrete.len());
        let mut slots = Vec::with_capacity(concrete.len());
        // An overlay is emitted away from where it was written, and the render
        // pass resets the slot to 0 for that reason; its *own* rows still have
        // one, so lay each out as itself.
        let enclosing = self.anim_slot;
        for c in concrete {
            self.anim_slot = c.slot;
            let child = c.node;
            let mut cflat = Vec::new();
            let Ok(cid) = self.build_layout_tree(child, pools, &mut cflat) else {
                continue;
            };
            // RFC-0036: an anchored child is positioned by the overlay pass,
            // so its wrapper must not stretch it. It has to arrive at its own
            // content size, because that size is exactly what the placement
            // measures against: a panel stretched to the viewport would be
            // "placed" correctly and still cover the screen.
            let style = if self.is_pass_placed(child) {
                anchor_wrapper_style(Some("__anchored"))
            } else {
                anchor_wrapper_style(self.anchor_token(child).as_deref())
            };
            let Ok(anchor_id) = self.atlas.add_container(style, &[cid]) else {
                continue;
            };
            anchor_ids.push(anchor_id);
            slots.push(OverlayChildSlot {
                node: child,
                id: cid,
                flat_ids: cflat,
                anim: c.slot,
            });
        }
        self.anim_slot = enclosing;
        let wrapper_style =
            byard_core::atlas::layout::ContainerStyle::default().with_absolute(true);
        let wrapper_id = self.atlas.add_container(wrapper_style, &anchor_ids).ok()?;
        Some(OverlayLayout {
            node: ov,
            anim: ov_slot,
            wrapper_id,
            children: slots,
        })
    }

    /// What an overlay child's `anchor_to:` points at (RFC-0036, RFC-0066 §5),
    /// if it anchors to an element rather than to the viewport: the element an
    /// `as` name tags in the view the child was written in, or a text, looked up
    /// in the whole window.
    pub(super) fn anchor_target(&mut self, child: &RenderNode) -> Option<AnchorTarget> {
        let RenderNode::Box {
            attrs,
            env_snapshot,
            ..
        } = child
        else {
            return None;
        };
        if !attrs.iter().any(|a| a.name.as_str() == "anchor_to") {
            return None;
        }
        // The names the child was written among are looked up where it was
        // written, so two instances of a view each reach their own element.
        let base = self.env.len();
        self.env.restore(env_snapshot.as_ref());
        let target = match self.element_ref(attrs, "anchor_to") {
            Some(uid) => Some(AnchorTarget::Element(uid)),
            None => self
                .eval_str_prop(attrs, "anchor_to")
                .map(AnchorTarget::Name),
        };
        self.env.truncate(base);
        target
    }

    /// Where `target` landed this frame, if it was drawn.
    fn anchor_rect(&self, target: &AnchorTarget) -> Option<crate::interp::intrinsics::Rect> {
        match target {
            AnchorTarget::Element(uid) => self.anchor_uid_rects.get(uid).copied(),
            // Compared by text rather than interned. `anchor_to` may be
            // computed, and the interner is process-global and append-only
            // for the life of the process, so interning a per-frame string
            // would grow memory without bound and take the write lock on the
            // logic thread every time a new one appeared. The table holds a
            // handful of entries, one per `as` tag in the view, so the scan is
            // cheaper than the hash would be.
            AnchorTarget::Name(name) => self
                .anchor_rects
                .iter()
                .find(|(k, _)| k.as_str() == name)
                .map(|(_, r)| *r),
        }
    }

    /// Whether the overlay pass, rather than the viewport wrapper, decides
    /// where this child goes.
    ///
    /// True for an element-relative anchor (RFC-0036) and for an absolute
    /// `at:` (RFC-0017 §Positioning). Both are placed from a resolved rect, so
    /// both need the child to arrive at its own content size: a stretched
    /// panel would be "placed" correctly and still cover the screen.
    fn is_pass_placed(&mut self, child: &RenderNode) -> bool {
        if self.anchor_target(child).is_some() {
            return true;
        }
        match child {
            RenderNode::Box { attrs, .. } => {
                let attrs = attrs.clone();
                attrs.iter().any(|a| a.name.as_str() == "at")
            }
            _ => false,
        }
    }

    /// The `anchor:` token of an overlay child (RFC-0017), or `None` for an
    /// unanchored child (a scrim, which fills the viewport via `grow`).
    fn anchor_token(&mut self, child: &RenderNode) -> Option<String> {
        match child {
            RenderNode::Box { attrs, .. } => Self::enum_prop(attrs, "anchor").map(str::to_string),
            _ => None,
        }
    }

    /// Emits one overlay's children on top of the main scene (RFC-0017 overlay
    /// phase). Clips them to the viewport, installs a modal scrim first when
    /// `modal` (the input barrier + `dismiss` target), then walks each child
    /// through the ordinary render path so it uses every existing pipeline.
    pub(super) fn emit_overlay(
        &mut self,
        ol: &OverlayLayout<'_>,
        frame: &mut byard_core::frame::RenderFrame,
        width: f32,
        height: f32,
        pools: Pools<'_>,
    ) {
        let RenderNode::Overlay {
            attrs,
            env_snapshot,
            children,
            uid,
            ..
        } = ol.node
        else {
            return;
        };
        // RFC-0077 §2: what the overlay holds is recorded inside it, though it
        // is drawn after the page it was written in.
        let recorded = self.inspect_reparent(*uid);
        // RFC-0066 §3: an overlay that is leaving is drawn and nothing else.
        let leaving = ol.anim.leave != 0;
        let was_inert = leaving.then(|| self.router.set_inert(true));
        let unseen = self.access.on && (leaving || self.access.hides_overlay(ol.node, ol.anim));
        if unseen {
            self.access.hide();
        }
        let viewport = crate::interp::intrinsics::Rect::new(0.0, 0.0, width, height);
        // `modal` defaults true (RFC-0017 §Modality); `dismiss_on_outside`
        // defaults to whatever `modal` is.
        let modal = self.eval_bool_prop(attrs, "modal").unwrap_or(true);
        let dismiss_on_outside = self
            .eval_bool_prop(attrs, "dismiss_on_outside")
            .unwrap_or(modal);
        // RFC-0066 §1: a modal overlay, or one holding a dialog or a menu, is a
        // focus scope: Tab cycles inside it, and focus goes in and comes back.
        // Opened before the scrim, whose handler is the first thing in it.
        let scope = if leaving {
            None
        } else {
            self.overlay_scope(modal, children, pools)
        };
        if let Some(menu) = scope {
            self.router.begin_scope(*uid, menu);
        }

        // RFC-0042: a modal overlay is a dialog, and whatever it holds is
        // inside it in the tree.
        let dialog = if self.access.on {
            let elem = self.atlas.node_index(ol.wrapper_id);
            let inner = self.first_role(children, pools);
            // The label is an expression of the view the overlay was written
            // in, so it is read in that view's environment.
            let env_base = self.env.len();
            self.env.restore(env_snapshot.as_ref());
            let scope = self.access_enter_overlay(frame, attrs, modal, inner, elem, viewport);
            self.env.truncate(env_base);
            scope
        } else {
            access::Scope::default()
        };

        // The scrim: the page under a dialog is dimmed. `scrim: <colour>`
        // replaces the default (the theme's `scrim` at 32%, RFC-0053), and a
        // fully transparent colour turns it off.
        //
        // A child that fills the viewport is the overlay's own scrim (the
        // RFC-0017 way of writing one: a first child `Box #[grow: 1]`), so
        // the default is not drawn over it, and a press on it is a press
        // on the scrim.
        let own_scrim = ol
            .children
            .iter()
            .any(|slot| self.fills(slot, width, height));
        let colour = self
            .eval_color_prop(attrs, "scrim")
            .map_or_else(|| self.theme_scrim(), color_rgba_auto);
        let scrim_drawn = modal && colour[3] > 0.0 && (!own_scrim || has_scrim_prop(attrs));

        // RFC-0069 §6: an `Overlay` that intersects a platform view is drawn a
        // second time into a child surface above it. The surface covers what
        // the overlay draws (for a modal one its scrim, which is the whole
        // viewport), clamped to the window.
        let promoted_rect = self
            .overlay_surface_rect(ol, width, height, modal, scrim_drawn)
            .filter(|rect| self.overlaps_platform_view(frame, *rect));
        let mut sub = promoted_rect.map(|_| byard_core::frame::RenderFrame::new());
        self.overlay_paint_depth += 1;
        // The child surface's copy lends the window's accessibility tree for
        // the walk: its nodes belong to the window's tree, and the copy's is
        // never read (RFC-0069 §6).
        if let Some(sub) = sub.as_mut() {
            if let Some(tree) = frame.take_access() {
                sub.put_access(tree);
            }
        }
        let paint: &mut byard_core::frame::RenderFrame = match sub.as_mut() {
            Some(sub) => sub,
            None => frame,
        };

        // Clamp everything the overlay paints to the viewport (RFC-0017
        // resolved-question: scissor interaction).
        paint.begin_clip(byard_core::frame::Rect::new(0.0, 0.0, width, height));

        let mut scrim_at = None;
        // A modal overlay installs its scrim *before* its content so the content
        // wins hit-testing where it overlaps, while the scrim blocks (and
        // optionally dismisses) everything beneath the overlay.
        let overlay_cursor = {
            let env_base = self.env.len();
            self.env.restore(env_snapshot.as_ref());
            let cur = if attrs.iter().any(|a| a.name.as_str() == "cursor") {
                self.declared_cursor(attrs)
            } else {
                None
            };
            self.env.truncate(env_base);
            cur
        };
        let overlay_through = attrs.iter().any(|a| a.name.as_str() == "interactive")
            && self.eval_bool_prop(attrs, "interactive") == Some(false);
        if modal {
            // Restore the overlay's instance environment so a `dismiss` action
            // referencing an instance `var`/param resolves correctly (RFC-0019).
            let env_base = self.env.len();
            self.env.restore(env_snapshot.as_ref());
            let dismiss = if dismiss_on_outside {
                self.lower_overlay_dismiss(attrs)
            } else {
                None
            };
            self.env.truncate(env_base);
            let elem = self.atlas.node_index(ol.wrapper_id).unwrap_or(u32::MAX);
            self.router.push_modal_scrim(elem, viewport, dismiss);
            // It covers the window, whatever it was opened from.
            let whole = super::scroll::HitArea {
                rect: viewport,
                frame: None,
                clip: None,
            };
            self.note_wheel(whole, super::scroll::WheelTurns::Nothing);
            if !overlay_through && let Some(icon) = overlay_cursor {
                self.router.register_cursor(Some(elem), viewport, icon);
            }

            if scrim_drawn {
                scrim_at = Some(paint.instances().len());
                paint.push_instance(byard_core::BoxInstance {
                    rect: [0.0, 0.0, width, height],
                    color: colour,
                    ..Default::default()
                });
            }
        }

        for slot in &ol.children {
            // RFC-0036: an overlay child naming an anchor is moved from where
            // the viewport wrapper put it onto the anchor's rect. The shift
            // rides both channels, the paint transform and the hit-rect shift,
            // because a dropdown you can see but not click is not placed.
            let shift = self.anchor_shift(slot, width, height);
            let mut transform = byard_core::frame::Transform::IDENTITY;
            transform.translate[0] += shift.0;
            transform.translate[1] += shift.1;

            let mut flat_idx = 0;
            self.anim_slot = slot.anim;
            if !modal
                && !overlay_through
                && let Ok(Some(own)) = self.atlas.resolved_rect(slot.id)
            {
                let floor = crate::interp::intrinsics::Rect::new(
                    own.x + shift.0,
                    own.y + shift.1,
                    own.width,
                    own.height,
                );
                self.router.register_cursor(
                    self.atlas.node_index(slot.id),
                    floor,
                    overlay_cursor.unwrap_or(byard_core::CursorIcon::Default),
                );
            }
            let probe = scrim_at.is_some() && self.root_opacity.is_none();
            if probe {
                self.root_opacity = Some(f32::NAN);
            }
            self.render_node_with_atlas(
                slot.node,
                slot.id,
                paint,
                &slot.flat_ids,
                &mut flat_idx,
                viewport,
                1.0,
                transform,
                None,
                shift,
                None,
                pools,
            );

            // The scrim fades with the content it is under (`on enter`,
            // `on leave`, or any `opacity` it animates).
            if probe {
                if let (Some(opacity), Some(at)) = (self.root_opacity.take(), scrim_at.take()) {
                    if opacity < 1.0 {
                        paint.scale_instance_alpha(at, opacity.max(0.0));
                    }
                }
            }
            // A press on the content is the content's, not the scrim's.
            if modal && !self.fills(slot, width, height) {
                if let Ok(Some(own)) = self.atlas.resolved_rect(slot.id) {
                    self.router
                        .keep_scrim_open_over(crate::interp::intrinsics::Rect::new(
                            own.x + shift.0,
                            own.y + shift.1,
                            own.width,
                            own.height,
                        ));
                }
            }

            // RFC-0036 `on dismiss`: registered after the child has painted,
            // because the rects it keeps are the ones the child just landed
            // on.
            //
            // Lowered in the scope the overlay was written in, so an action
            // that writes a `var` or a binding of its view reaches it.
            let env_base = self.env.len();
            self.env.restore(env_snapshot.as_ref());
            self.register_light_dismiss(slot, shift);
            self.env.truncate(env_base);
        }

        // The last use of the paint frame: after this the window's frame (and
        // the child's own) can be borrowed again.
        paint.end_clip();
        if let Some(sub) = sub.as_mut() {
            if let Some(tree) = sub.take_access() {
                frame.put_access(tree);
            }
        }
        self.overlay_paint_depth -= 1;

        self.access_leave(frame, dialog);
        self.access.modal_pending = false;
        if let (Some(rect), Some(mut sub)) = (promoted_rect, sub) {
            frame.absorb_control(&mut sub);
            sub.translate(-rect.x, -rect.y);
            frame.push_promoted(byard_core::render::PromotedOverlay {
                id: byard_core::render::OverlayId::new(*uid),
                rect,
                modal,
                frame: Box::new(sub),
            });
        }
        if scope.is_some() {
            self.router.end_scope();
        }
        if let Some(was) = was_inert {
            self.router.set_inert(was);
        }
        if unseen {
            self.access.unhide();
        }
        if let Some(saved) = recorded {
            self.inspect_leave(saved);
        }
    }

    /// The rect a promoted overlay's child surface covers (RFC-0069 §6):
    /// every child's placed rect, with room for a shadow outside it, or the
    /// viewport as well when a modal overlay's scrim is drawn (it dims what is
    /// under it), clamped to the window.
    ///
    /// `None` when the overlay draws nothing, which is an overlay whose child
    /// surface would be empty.
    fn overlay_surface_rect(
        &mut self,
        ol: &OverlayLayout<'_>,
        width: f32,
        height: f32,
        modal: bool,
        scrim_drawn: bool,
    ) -> Option<byard_core::frame::Rect> {
        let mut bounds: Option<byard_core::frame::Rect> = None;
        for slot in &ol.children {
            let shift = self.anchor_shift(slot, width, height);
            let Ok(Some(own)) = self.atlas.resolved_rect(slot.id) else {
                continue;
            };
            let r = byard_core::frame::Rect::new(
                own.x + shift.0,
                own.y + shift.1,
                own.width,
                own.height,
            );
            bounds = Some(match bounds {
                Some(b) => b.union(&r),
                None => r,
            });
        }
        let bounds = bounds?;
        // A shadow or glow reaches outside the content box; keep it whole.
        let bounds = byard_core::frame::Rect::new(
            bounds.x - 32.0,
            bounds.y - 32.0,
            bounds.width + 64.0,
            bounds.height + 64.0,
        );
        let bounds = if modal && scrim_drawn {
            bounds.union(&byard_core::frame::Rect::new(0.0, 0.0, width, height))
        } else {
            bounds
        };
        let x0 = bounds.x.max(0.0);
        let y0 = bounds.y.max(0.0);
        let x1 = (bounds.x + bounds.width).min(width);
        let y1 = (bounds.y + bounds.height).min(height);
        let clipped = byard_core::frame::Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0));
        (clipped.width > 0.0 && clipped.height > 0.0).then_some(clipped)
    }

    /// Whether an overlay child covers the whole viewport: a scrim written by
    /// hand, not content.
    fn fills(&self, slot: &OverlayChildSlot<'_>, width: f32, height: f32) -> bool {
        matches!(
            self.atlas.resolved_rect(slot.id),
            Ok(Some(r)) if r.width >= width - 0.5 && r.height >= height - 0.5
        )
    }

    /// Registers an anchored overlay child's `on dismiss` with the router
    /// (RFC-0036).
    ///
    /// **Not** the RFC-0017 scrim, which is a different feature that happens
    /// to share a word. A modal's scrim covers the viewport and swallows every
    /// event beneath it, which is right for a dialog and wrong for a dropdown:
    /// an autocomplete must not stop the page under it from scrolling. This
    /// registers an observer that blocks nothing.
    ///
    /// The anchor's own rect is kept alongside the panel's, and that is the
    /// half worth stating: without it, pressing the field that opened the
    /// panel dismisses it and the same press reopens it, which reads as a
    /// flicker with no cause.
    fn register_light_dismiss(&mut self, slot: &OverlayChildSlot<'_>, shift: (f32, f32)) {
        let RenderNode::Box { attrs, .. } = slot.node else {
            return;
        };
        // `on dismiss` is spelled as an ordinary event, so it arrives as one.
        let has_dismiss = attrs
            .iter()
            .any(|a| a.name.as_str() == "dismiss" && matches!(a.kind, AttrKind::Event { .. }));
        if !has_dismiss {
            return;
        }
        let target = self.anchor_target(slot.node);
        let has_at = attrs.iter().any(|a| a.name.as_str() == "at");
        if target.is_none() && !has_at {
            return;
        }
        let Ok(Some(own)) = self.atlas.resolved_rect(slot.id) else {
            return;
        };
        let mut keep = vec![crate::interp::intrinsics::Rect::new(
            own.x + shift.0,
            own.y + shift.1,
            own.width,
            own.height,
        )];
        if let Some(anchor) = target.and_then(|t| self.anchor_rect(&t)) {
            keep.push(anchor);
        }
        if let Some(action) = self.lower_overlay_dismiss(attrs) {
            self.router.push_light_dismiss(keep, action);
        }
    }

    /// Gives every overlay child that asked to `match` an anchor's width that
    /// width, and re-runs layout once if any of them changed (RFC-0036).
    ///
    /// Runs after the main tree has painted, which is when `anchor_rects`
    /// holds where each `as`-tagged element actually landed. The width cannot
    /// be a layout *input* on the first pass, because on that pass the anchor
    /// has no rect; and it cannot be applied by widening the finished rect
    /// either, because the panel's own children were laid out against the
    /// width it had, so its rows would sit in a box they no longer fill.
    ///
    /// Whether the second pass runs at all is decided by the widths, not by
    /// the presence of the property: on a steady frame every width is already
    /// what it should be and nothing is recomputed. That is what keeps a
    /// screen with a dropdown open from paying a full layout every frame.
    pub(super) fn apply_match_widths(
        &mut self,
        layouts: &[OverlayLayout<'_>],
        width: f32,
        height: f32,
    ) {
        let mut changed = false;
        for layout in layouts {
            for slot in &layout.children {
                let RenderNode::Box { attrs, .. } = slot.node else {
                    continue;
                };
                let Some((name, _)) = Self::match_width_ref(attrs) else {
                    continue;
                };
                // Unknown at render time is silence, exactly as a missing
                // anchor is: the compile check is what reports a misspelt
                // name, and a frame is the wrong place to raise it again.
                let Some(anchor) = self
                    .anchor_rects
                    .iter()
                    .find(|(k, _)| k.as_str() == name)
                    .map(|(_, r)| *r)
                else {
                    continue;
                };
                if self
                    .atlas
                    .set_fixed_width(slot.id, anchor.w)
                    .unwrap_or(false)
                {
                    changed = true;
                }
            }
        }
        if !changed {
            return;
        }
        let viewport = byard_core::frame::Viewport::new(width, height);
        let mut measurer = self.text_measurer.borrow_mut();
        let measurer = measurer.get_or_insert_with(byard_core::text::TextMeasurer::new);
        let _ = self.atlas.recompute_dirty_with_text(viewport, measurer);
    }

    /// The anchor name in `width: match(<name>)`, if the attributes carry one
    /// (RFC-0036).
    ///
    /// Recognised structurally rather than evaluated. `match(field)` parses as
    /// an ordinary call, and evaluating it would either invent a number or
    /// report an unknown function; neither is what the author asked for. It is
    /// a *layout relationship*, and the only place that can be resolved is
    /// after the anchor's rect is a fact.
    pub(super) fn match_width_ref(attrs: &[Attr]) -> Option<(String, Span)> {
        attrs.iter().find_map(|a| {
            if a.name.as_str() != "width" {
                return None;
            }
            let AttrKind::Prop { value } = &a.kind else {
                return None;
            };
            let Expr::Call { callee, args, span } = value else {
                return None;
            };
            let Expr::Ident(name, _) = callee.as_ref() else {
                return None;
            };
            if name.as_str() != "match" {
                return None;
            }
            match args.as_slice() {
                [arg] => match &arg.value {
                    Expr::Ident(target, _) => Some((target.as_str().to_string(), *span)),
                    Expr::StrLit(parts, _) => match parts.as_slice() {
                        [crate::parser::ast::StrPart::Text(t)] => Some((t.clone(), *span)),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            }
        })
    }

    /// How far to move an overlay child so it sits against its anchor
    /// (RFC-0036), or `(0, 0)` for a child that names none.
    ///
    /// Returns zero rather than an error when the name is unknown at render
    /// time: the *compile* check is what reports a misspelt or forward
    /// reference, and a frame is the wrong place to raise it again.
    fn anchor_shift(&mut self, slot: &OverlayChildSlot<'_>, width: f32, height: f32) -> (f32, f32) {
        let RenderNode::Box { attrs, .. } = slot.node else {
            return (0.0, 0.0);
        };
        // RFC-0017 §Positioning: an absolute offset from the viewport's
        // top-left, unconditionally. It does not flip and it does not clamp: a
        // panel placed off-screen stays off-screen, because silently pulling
        // it back would make a wrong coordinate look like a layout decision.
        if attrs.iter().any(|a| a.name.as_str() == "at") {
            let (ax, ay) = self.resolve_axis_pair(attrs, "at", (0.0, 0.0));
            let Ok(Some(own)) = self.atlas.resolved_rect(slot.id) else {
                return (0.0, 0.0);
            };
            return (ax - own.x, ay - own.y);
        }
        let Some(target) = self.anchor_target(slot.node) else {
            return (0.0, 0.0);
        };
        let Some(anchor) = self.anchor_rect(&target) else {
            return (0.0, 0.0);
        };
        let Ok(Some(own)) = self.atlas.resolved_rect(slot.id) else {
            return (0.0, 0.0);
        };
        let edge = Self::enum_prop(attrs, "anchor_edge")
            .unwrap_or("below")
            .to_string();
        let align = Self::enum_prop(attrs, "anchor_align")
            .unwrap_or("start")
            .to_string();
        let gap = self.eval_px_prop(attrs, "anchor_gap").unwrap_or(0.0);
        let flip = self.eval_bool_prop(attrs, "anchor_flip") != Some(false);

        let (tx, ty) = anchor_placement_flipped(
            anchor,
            (own.width, own.height),
            &edge,
            &align,
            gap,
            flip,
            (width, height),
        );
        (tx - own.x, ty - own.y)
    }

    /// Lowers an `Overlay`'s `dismiss =>` action to a router [`Action`], if
    /// present (RFC-0017 §Dismissal). The action runs on scrim tap and on
    /// `Escape`.
    ///
    /// [`Action`]: super::events::Action
    fn lower_overlay_dismiss(&mut self, attrs: &[Attr]) -> Option<super::events::Action> {
        for attr in attrs {
            if attr.name.as_str() == "dismiss" {
                if let AttrKind::Event { payload, action } = &attr.kind {
                    return self.lower_action(action, payload.clone()).ok();
                }
            }
        }
        None
    }

    /// Checks every `anchor_to:` against the `as <name>` tags declared before
    /// it, in lexical order (RFC-0036).
    ///
    /// Lexical order is the whole guarantee: an overlay may only anchor to a
    /// name that appears earlier in the same view, which makes an anchor cycle
    /// impossible to write rather than something to detect at runtime, and
    /// means the anchor's rect is already a fact by the time the overlay pass
    /// places against it.
    pub(super) fn check_anchor_refs(&mut self, view: &ViewDecl) {
        let mut declared: Vec<String> = Vec::new();
        Self::walk_anchor_members(&view.body, &mut declared, &mut self.errors);
    }

    /// Walks members in written order, collecting `as` tags and checking
    /// `anchor_to:` against what has been collected so far.
    fn walk_anchor_members(
        members: &[Member],
        declared: &mut Vec<String>,
        errors: &mut Vec<CompileError>,
    ) {
        for member in members {
            match member {
                Member::Element(el) => Self::walk_anchor_element(el, declared, errors),
                Member::For { body, .. } | Member::Route { body, .. } => {
                    Self::walk_anchor_members(body, declared, errors);
                }
                Member::When { then, els, .. } => {
                    Self::walk_anchor_members(then, declared, errors);
                    if let Some(e) = els {
                        Self::walk_anchor_members(e, declared, errors);
                    }
                }
                _ => {}
            }
        }
    }

    fn walk_anchor_element(
        el: &ElementNode,
        declared: &mut Vec<String>,
        errors: &mut Vec<CompileError>,
    ) {
        // RFC-0036 `width: match(ref)`: checked here rather than in its own
        // walk, because it asks the same two questions `anchor_to` does and
        // wants the same answers. A width matched against a name nobody
        // declared, or written on an element that anchors to nothing, is a
        // `width:` that quietly does nothing.
        // RFC-0017 §Positioning: `at:` is viewport-space and unconditional;
        // `anchor_to:` is element-relative and flips. Writing both is not a
        // precedence question to settle in the docs, it is two answers to one
        // question, so it is refused.
        if let Some(at) = el.attrs.iter().find(|a| a.name.as_str() == "at") {
            if el.attrs.iter().any(|a| a.name.as_str() == "anchor_to") {
                errors.push(CompileError::MisplacedAnchorTail {
                    span: at.span,
                    prop: "at:".to_string(),
                    reason: "cannot be combined with `anchor_to:`: one places the \
                             overlay in the viewport and the other against an \
                             element, and there is no sensible order for both"
                        .to_string(),
                    hint: None,
                });
            }
        }
        // RFC-0036: `dismiss =>` on a container is the light-dismiss of an
        // anchored overlay, so it needs an anchor for the same reason a
        // matched width does: the press it ignores is the one on the anchor,
        // and without one the panel would close the moment the user pressed
        // the thing that opened it.
        if el.name.as_str() != "Overlay" {
            let dismiss = el
                .attrs
                .iter()
                .find(|a| a.name.as_str() == "dismiss" && matches!(a.kind, AttrKind::Event { .. }));
            if let Some(attr) = dismiss {
                if !el.attrs.iter().any(|a| a.name.as_str() == "anchor_to") {
                    errors.push(CompileError::MisplacedAnchorTail {
                        span: attr.span,
                        prop: "dismiss =>".to_string(),
                        reason: "needs an `anchor_to:` on the same element: a light \
                                 dismiss ignores presses on the anchor, and an element \
                                 that anchors to nothing has none to ignore"
                            .to_string(),
                        hint: None,
                    });
                }
            }
        }
        if let Some((name, span)) = Self::match_width_ref(&el.attrs) {
            let anchors = el.attrs.iter().any(|a| a.name.as_str() == "anchor_to");
            if !anchors {
                errors.push(CompileError::MisplacedAnchorTail {
                    span,
                    prop: format!("width: match({name})"),
                    reason: "needs an `anchor_to:` on the same element: the width \
                             comes from the anchor's resolved rect, and an element \
                             that anchors to nothing has no rect to read"
                        .to_string(),
                    hint: None,
                });
            } else if !declared.contains(&name) {
                errors.push(CompileError::MisplacedAnchorTail {
                    span,
                    prop: format!("width: match({name})"),
                    reason: "names no element tagged `as` before this overlay".to_string(),
                    hint: closest_anchor(&name, declared),
                });
            }
        }
        for attr in &el.attrs {
            if attr.name.as_str() != "anchor_to" {
                continue;
            }
            let AttrKind::Prop { value } = &attr.kind else {
                continue;
            };
            // Only a literal name can be checked. A computed one is allowed
            // through rather than rejected: the check exists to catch typos,
            // not to forbid the (rare, deliberate) dynamic case.
            let Expr::StrLit(parts, span) = value else {
                continue;
            };
            let [crate::parser::ast::StrPart::Text(name)] = parts.as_slice() else {
                continue;
            };
            if declared.iter().any(|d| d == name) {
                errors.push(CompileError::AnchorToText {
                    span: *span,
                    name: name.clone(),
                });
            } else {
                errors.push(CompileError::UnknownAnchor {
                    span: *span,
                    name: name.clone(),
                    hint: closest_anchor(name, declared),
                });
            }
        }
        // Recorded *after* its own attrs are checked, so an element cannot
        // anchor to itself.
        if let Some(name) = &el.anchor_name {
            declared.push(name.as_str().to_string());
        }
        Self::walk_anchor_members(&el.children, declared, errors);
        for slot in el.slot_members() {
            Self::walk_anchor_members(slot, declared, errors);
        }
    }
}
