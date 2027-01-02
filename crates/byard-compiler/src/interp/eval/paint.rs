//! The paint walk (RFC-0005, RFC-0011).
//!
//! After layout, each concrete node is walked once with its resolved rect, the
//! transform and opacity it inherits, and its scroll shift: it emits its
//! boxes, text, images, vectors, canvases, native views, navigation screens
//! and the rest to the frame, culls what a `ScrollView` has scrolled out of
//! view, and registers the hit regions and handlers on the router under its
//! ancestors' transform. The glass backdrop, the ripples and the decorated
//! box with its layered shadows are emitted from here too.

use super::canvas::{ShapeGroupSink, attr_span, transformed_rrect_outline};
use super::fusion::FusionMember;
use super::layout::{Concrete, Pools};
use super::navigation::NavKind;
use super::scroll::{
    HitArea, PULL_THRESHOLD, ScrollAxis, ScrollTarget, SnapAlign, SnapMode, WheelTurns, WindowSpec,
    scrolled_hit_rect, shifted_rect,
};
use super::states::{resolve_state_attrs, viewport_holds};
use super::wiring::NativeTarget;
use super::{Interpreter, RenderNode, access};
use crate::interp::env::{Captured, Value};
use crate::parser::ast::{Attr, AttrKind, Expr, StyleStateKind};
use crate::symbol::Symbol;
use byard_core::access::AccessRole;

/// One live ripple ink reveal (RFC-0023): spawned on a press gesture over an
/// element whose resolved `ripple_active` is true, expanded and faded over
/// `duration_ms`, and retired once fully faded. The snapshot model mirrors the
/// RFC's `RippleInstance` reference: colour/duration/radius are resolved once
/// at the spawn (the ink is a launched entity, a later style change doesn't
/// recolour ink already in flight), while the element rect and clip radii are
/// re-read at emission each frame so the ink tracks a moving/resizing element.
#[derive(Clone, Copy)]
pub(super) struct ActiveRipple {
    /// The stable element index this ripple belongs to (the router's key).
    /// The press identity that spawned it is not kept here, the rising-edge
    /// latch ([`Interpreter::ripple_spawned`]) is the only reader of gesture
    /// identity, and a launched ripple's lifecycle is purely time-based.
    elem: u32,
    pub(super) ink: byard_core::frame::RippleMotion,
}

impl ActiveRipple {
    pub(super) const fn elem(&self) -> u32 {
        self.elem
    }

    pub(super) const fn set_elem(&mut self, elem: u32) {
        self.elem = elem;
    }
}

/// Default ripple fade-out duration in ms (RFC-0023 §"Ripple properties").
const RIPPLE_DEFAULT_DURATION_MS: f32 = 300.0;

/// Default `blur_saturation` boost (RFC-0023 §"Blur properties"): the iOS
/// vibrancy look.
const BLUR_DEFAULT_SATURATION: f32 = 1.8;

pub(super) fn dim_alpha(mut color: [f32; 4], opacity: f32) -> [f32; 4] {
    color[3] *= opacity;
    color
}

pub(super) use byard_core::controls::push_fill;

impl Interpreter {
    /// Renders one node, with its hit regions registered under its
    /// ancestors' paint transform (RFC-0011 hierarchical transforms).
    ///
    /// A wrapper rather than a line at the top of the body because the body has
    /// a dozen return paths, and a hit frame that leaked from one node into its
    /// next sibling would be the kind of bug that only shows under a rotated
    /// parent. Set on the way in and restored on the way out, unconditionally.
    ///
    /// The frame is the inherited transform **minus the scroll displacement**:
    /// scrolling already reaches every hit rect through `scroll_shift`, and
    /// applying it a second time through the transform would put a scrolled
    /// button's target one scroll offset away from the button.
    #[allow(clippy::too_many_arguments, clippy::similar_names)]
    pub(super) fn render_node_with_atlas(
        &mut self,
        node: &RenderNode,
        atlas_node: byard_core::atlas::layout::AtlasNodeId,
        frame: &mut byard_core::frame::RenderFrame,
        flat_ids: &[super::layout::FlatNode],
        flat_idx: &mut usize,
        parent_rect: crate::interp::intrinsics::Rect,
        inherited_opacity: f32,
        inherited_transform: byard_core::frame::Transform,
        cull_clip: Option<byard_core::frame::Rect>,
        scroll_shift: (f32, f32),
        window: Option<WindowSpec>,
        pools: Pools<'_>,
    ) {
        // RFC-0071 §3: a menu the host draws (and a drawn menu's model) is not
        // painted. Layout gave it one 0x0 leaf and nothing for its subtree, so
        // step past that one id and the nodes after it keep their own rects.
        if matches!(node, RenderNode::Box { name, .. } if self.host_draws_menu(name.as_str())) {
            debug_assert_eq!(flat_ids.get(*flat_idx).map(|n| n.id), Some(atlas_node));
            *flat_idx += 1;
            return;
        }
        let mut hit = inherited_transform;
        hit.translate[0] -= scroll_shift.0;
        hit.translate[1] -= scroll_shift.1;
        // Opacity decides nothing about where a press lands.
        hit.opacity = 1.0;
        let previous = self.router.set_hit_frame(hit);
        // RFC-0066 §3: a leaving node is drawn and nothing else. It takes no
        // input, is out of the Tab order and out of the accessibility tree.
        let leaving = self.anim_slot.leave != 0;
        let was_inert = leaving.then(|| self.router.set_inert(true));
        // The frame after the last of its motion is the one it is gone from.
        self.any_active |= leaving;
        if leaving && self.access.on {
            self.access.hide();
        }
        // What a scroll view could bring into view: where it was drawn.
        if let (Some(view), Some(elem), Ok(Some(r))) = (
            self.scroll_parent,
            self.atlas.node_index(atlas_node),
            self.atlas.resolved_rect(atlas_node),
        ) {
            let r = crate::interp::intrinsics::Rect::new(r.x, r.y, r.width, r.height);
            self.placed.push(super::reach::Placed {
                elem,
                rect: scrolled_hit_rect(r, scroll_shift, None),
                view,
            });
        }
        // RFC-0077 §2: the element joins the frame's record where it is drawn.
        let recorded = if self.inspect.recording {
            let rect = self
                .atlas
                .resolved_rect(atlas_node)
                .ok()
                .flatten()
                .map(|r| [r.x, r.y, r.width, r.height]);
            self.inspect_enter(node, atlas_node, rect, &inherited_transform)
        } else {
            None
        };
        let around = self.scroll_parent;
        let piece_of = self.piece_of;
        if piece_of.is_some()
            && !matches!(
                node,
                RenderNode::Box { .. } | RenderNode::Spacer { .. } | RenderNode::Overlay { .. }
            )
            && let Ok(Some(rect)) = self.atlas.resolved_rect(atlas_node)
        {
            self.note_piece(rect, &inherited_transform, cull_clip);
        }
        // RFC-0084 §5: a fusing container fuses its own children only, and the
        // walk's depth is how a child knows it is one.
        self.paint_level = self.paint_level.saturating_add(1);
        self.render_node_with_atlas_inner(
            node,
            atlas_node,
            frame,
            flat_ids,
            flat_idx,
            parent_rect,
            inherited_opacity,
            inherited_transform,
            cull_clip,
            scroll_shift,
            window,
            pools,
        );
        self.paint_level = self.paint_level.saturating_sub(1);
        self.scroll_parent = around;
        self.piece_of = piece_of;
        if let Some(saved) = recorded {
            self.inspect_leave(saved);
        }
        if let Some(was) = was_inert {
            self.router.set_inert(was);
            if self.access.on {
                self.access.unhide();
            }
        }
        self.router.restore_hit_frame(previous);
    }

    /// Makes the hit regions this element registers follow its own `translate`,
    /// so a press lands where the element is drawn: a box moved 100 to the right
    /// is pressed 100 to the right, as one inside a translated card already was.
    /// `inherited` is the transform its ancestors compose.
    ///
    /// Only the translation. An element's own `scale` and `rotate` still leave
    /// its own target alone (RFC-0011): a hover scale that grew the target would
    /// push a pointer at the edge in and out of hover as it animated, and a
    /// handler's `e.dx` and `e.x` stay in the element's laid-out units while it
    /// is scaled (`on dragging { scale: 1.5 }`). An element that does not
    /// translate keeps the frame it inherited, and costs nothing. The scroll
    /// displacement is in the transform for paint but reaches the hit rects
    /// another way, so it is taken out.
    #[allow(clippy::float_cmp)]
    fn hit_where_drawn(
        &mut self,
        own: &byard_core::frame::Transform,
        inherited: &byard_core::frame::Transform,
        scroll_shift: (f32, f32),
    ) {
        if own.translate == [0.0, 0.0] {
            return;
        }
        let moved = byard_core::frame::Transform {
            translate: own.translate,
            ..byard_core::frame::Transform::IDENTITY
        };
        let mut hit = inherited.compose(&moved);
        hit.translate[0] -= scroll_shift.0;
        hit.translate[1] -= scroll_shift.1;
        hit.opacity = 1.0;
        // The wrapper around the node puts back the frame it replaced.
        let _ = self.router.set_hit_frame(hit);
    }

    /// What a container of screens is painted with under them: all that a box
    /// is, as it takes the same attributes.
    fn emit_nav_surface(
        &mut self,
        attrs: &[Attr],
        uid: u32,
        elem: Option<u32>,
        (rect, transform, opacity): (
            crate::interp::intrinsics::Rect,
            byard_core::frame::Transform,
            f32,
        ),
        scroll_shift: (f32, f32),
        frame: &mut byard_core::frame::RenderFrame,
    ) {
        let bg = self.eval_color_prop(attrs, "bg");
        let color = bg.map_or([0.0; 4], super::intrinsics::color_rgba_auto);
        let gradient = self.resolve_gradient(attrs);
        let border = self.eval_color_prop(attrs, "border");
        let radii = self.resolve_radii(attrs, "radius");
        let smooth = self.resolve_smooth(attrs);
        if bg.is_some() || gradient.is_some() || border.is_some() {
            let shadows = self.resolve_shadows(attrs);
            let border_width = match border {
                #[allow(clippy::cast_possible_truncation)]
                Some(_) => self
                    .eval_float_prop(attrs, "border_width")
                    .map_or(2.0, |v| v as f32),
                None => 0.0,
            };
            let border_gap = match border {
                Some(_) => self.resolve_border_gap(attrs),
                None => [0.0; 2],
            };
            Surface {
                base: byard_core::BoxInstance {
                    rect: [rect.x, rect.y, rect.w, rect.h],
                    color,
                    radii,
                    transform,
                    smooth,
                },
                filled: bg.is_some(),
                translucent: (opacity - 1.0).abs() > f32::EPSILON
                    || (bg.is_some() && color[3] < 1.0),
                gradient,
                shadows: &shadows,
                border: border.map(super::intrinsics::color_rgba_auto),
                border_width,
                border_gap,
                opacity,
            }
            .push(frame);
        }
        self.emit_backdrop(attrs, rect, radii, smooth, transform, opacity, frame);
        self.emit_overlay_and_outline(attrs, rect, radii, smooth, transform, opacity, frame);
        let piece = super::light::Piece {
            rect,
            radii,
            smooth,
            transform,
            opacity,
        };
        self.emit_light(attrs, uid, elem, piece, frame);
        self.emit_ripples(
            attrs,
            elem,
            rect,
            radii,
            smooth,
            transform,
            opacity,
            scroll_shift,
            frame,
        );
    }

    /// The body of [`render_node_with_atlas`](Self::render_node_with_atlas),
    /// which owns the hit-frame bookkeeping around it.
    #[allow(clippy::similar_names)]
    #[allow(clippy::too_many_arguments)]
    fn render_node_with_atlas_inner(
        &mut self,
        node: &RenderNode,
        atlas_node: byard_core::atlas::layout::AtlasNodeId,
        frame: &mut byard_core::frame::RenderFrame,
        flat_ids: &[super::layout::FlatNode],
        flat_idx: &mut usize,
        parent_rect: crate::interp::intrinsics::Rect,
        // Opacity inherited from ancestors (RFC-0011 T4 approximation): folded
        // into this element's own `opacity` and multiplied into the alpha of
        // every primitive it emits, so a translucent parent dims its text and
        // widgets too, not only its own background.
        inherited_opacity: f32,
        // Paint-time transform inherited from ancestors (RFC-0011 group
        // transforms): composed with this element's own transform so a scaled or
        // translated container carries its children, text, and widgets with it,
        // not only its own background box. `IDENTITY` at the root.
        inherited_transform: byard_core::frame::Transform,
        // The nearest enclosing `ScrollView` viewport, in screen space (RFC-0005
        // emission culling). A node whose scroll-shifted rect falls entirely
        // outside it is skipped, the scissor already hides such fragments, so
        // this only spares the CPU the emission. `None` outside any scroll
        // container (the whole viewport is live).
        cull_clip: Option<byard_core::frame::Rect>,
        // Accumulated scroll displacement from every enclosing `ScrollView`
        // (RFC-0005), in screen px. Paint applies it through the inherited
        // transform; **hit-testing** cannot ride that path, RFC-0011
        // deliberately keeps paint transforms out of hit rects (a hover-scale
        // must not move its own hit target), so the scroll displacement
        // travels separately and shifts every hit rect registered inside the
        // scrolled subtree. This is what keeps a scrolled button interactive
        // at its *on-screen* position, not its laid-out one.
        scroll_shift: (f32, f32),
        // Set only on a windowed `ScrollView`'s list child (RFC-0005 windowed
        // layout): this node renders just rows `start..end`, bracketed by the two
        // spacer leaves the build pass emitted, so the flat-id cursor stays
        // aligned. `None` everywhere else, the ordinary full child walk.
        window: Option<WindowSpec>,
        // RFC-0018: the reactive `for` pools, for expanding `when`/`for` children.
        pools: Pools<'_>,
    ) {
        debug_assert_eq!(flat_ids[*flat_idx].id, atlas_node);
        *flat_idx += 1;

        // RFC-0069 §6: anything that is not an `Overlay` and is drawn where a
        // platform view already is ends up under the OS view. Only an overlay
        // is promoted above it, so this is the one case that is a mistake
        // rather than the design. Warned once per element.
        if self.overlay_paint_depth == 0
            && let Some(p) = &mut self.platform
            && !p.painted.is_empty()
        {
            if let (Some(name), Ok(Some(rect))) =
                (painted_name(node), self.atlas.resolved_rect(atlas_node))
            {
                let rect =
                    crate::interp::intrinsics::Rect::new(rect.x, rect.y, rect.width, rect.height);
                let over = p
                    .painted
                    .iter()
                    .find(|(_, r)| rects_overlap(*r, rect))
                    .map(|(view, _)| view.clone());
                if let Some(view) = over {
                    let index = self.atlas.node_index(atlas_node).unwrap_or(u32::MAX);
                    if p.drawn_under_warned.insert((name.to_string(), index)) {
                        self.perf_warnings
                            .push(super::PerfWarning::DrawnUnderPlatformView {
                                element: name.to_string(),
                                view,
                            });
                    }
                }
            }
        }

        match node {
            // Reactive `when`/`for` are expanded to concrete children before the
            // walk reaches them (RFC-0018), so they never arrive as a paint node.
            RenderNode::When { .. } | RenderNode::For { .. } => {
                unreachable!("when/for are expanded before render_node_with_atlas")
            }
            RenderNode::Effect { .. } | RenderNode::Owned(_) => {
                unreachable!("effects are dropped by expand_concrete before the paint walk")
            }
            // A `Spacer` is layout-only. An `Overlay` renders nothing in the main
            // flow, its 0×0 leaf holds a slot in the flat-id cursor (already
            // advanced above) while its children are emitted separately in the
            // deferred overlay phase (RFC-0017).
            RenderNode::Spacer { .. } | RenderNode::Overlay { .. } => {}
            RenderNode::Text {
                attrs,
                state_blocks,
                content,
                env_snapshot,
                ..
            } => {
                // The scope the run was written in: a `size:` or `color:` that
                // reads a view parameter resolves against it (empty: no-op).
                let env_base = self.env.len();
                self.env.restore(env_snapshot.as_ref());
                if let Ok(Some(rect)) = self.atlas.resolved_rect(atlas_node) {
                    // RFC-0016: overlay any active `on <state>` block against the
                    // live engine mask before reading paint properties. RFC-0024:
                    // fold in the universal `selected:`/`invalid:` states.
                    let elem_idx = self.atlas.node_index(atlas_node);
                    let state = elem_idx
                        .map_or_else(crate::interp::events::StyleState::empty, |i| {
                            self.element_style_state(i)
                        })
                        .union(self.prop_style_state(attrs, None, ""))
                        .union(self.motion_state(Some(content.key()), state_blocks));
                    let attrs =
                        resolve_state_attrs(attrs, state_blocks, state, &self.elem_states, &|c| {
                            viewport_holds(c, self.viewport, &self.theme)
                        });
                    let attrs = self.pick_keywords(attrs);
                    let attrs = attrs.as_ref();
                    let text = match self.ctx.binding_ref(*content) {
                        Some(Value::Str(s)) => frame.copy_text(s),
                        other => other.map_or_else(String::new, Value::to_text),
                    };
                    // Fall back to theme on-surface color when unset.
                    let color = self
                        .eval_color_prop(attrs, "color")
                        .unwrap_or(self.theme.on_surface());
                    // Resolve `typo:` token to font size; inline `size:` overrides
                    // (RFC-0005 `Typo`, completed by RFC-0022).
                    let typo_size = self.eval_typo_size(attrs);
                    let size = self.text_font_size(attrs, typo_size);
                    // The run's own `opacity`, folded with what it inherited.
                    #[allow(clippy::cast_possible_truncation)]
                    let text_opacity = inherited_opacity * self.eval_opacity(attrs);
                    let mut rgba = super::intrinsics::color_rgba_auto(color);
                    rgba[3] *= text_opacity;
                    // RFC-0011: the run's own transform, composed with its
                    // ancestors'. Scale and translate are baked into the baseline
                    // anchor and the font size (glyph extents scale from the
                    // anchor, so this scales the run about the pivot), which
                    // keeps it shaped at its drawn size and sharp. Rotation is
                    // not something glyphon can draw, so a rotated run of its
                    // own opens a rotated group: the frame stores the run
                    // upright and the composite turns it. Inside a rotated
                    // ancestor, that ancestor's group already turns it.
                    let own = self.resolve_transform(
                        attrs,
                        crate::interp::intrinsics::Rect::new(
                            rect.x,
                            rect.y,
                            rect.width,
                            rect.height,
                        ),
                    );
                    let transform = inherited_transform.compose(&own);
                    self.hit_where_drawn(&own, &inherited_transform, scroll_shift);
                    if self.inspect.recording {
                        let r = [rect.x, rect.y, rect.width, rect.height];
                        self.inspect_transform(&transform, r);
                        self.inspect_text(&text);
                    }
                    let own_group = own.rotate.abs() > f32::EPSILON
                        && frame.begin_group_rotated(
                            1.0,
                            transform.rotate,
                            [
                                transform.origin[0] + transform.translate[0],
                                transform.origin[1] + transform.translate[1],
                            ],
                        );
                    if self.access.on {
                        self.access_text(
                            frame,
                            attrs,
                            elem_idx,
                            &text,
                            crate::interp::intrinsics::Rect::new(
                                rect.x,
                                rect.y,
                                rect.width,
                                rect.height,
                            ),
                            &transform,
                        );
                    }
                    // A `Text` with `p` draws its glyphs inside the padding. The
                    // atlas reports none for the common padding-less one.
                    let pad = self.atlas.padding_of(atlas_node);
                    let anchor = transform.apply_point([rect.x + pad.left, rect.y + pad.top]);
                    let scaled_size = size * transform.uniform_scale();
                    // RFC-0005 default text wrap: shape the run to the width layout
                    // resolved for this leaf (its parent-offered width), scaled by
                    // any ancestor scale (the run's glyphs scale about the pivot).
                    // `wrap: false` opts out to a single-line run. This mirrors the
                    // atlas's measure pass, so the rendered line breaks match the
                    // laid-out height.
                    let face = self.resolve_face(attrs);
                    let family = self.resolve_family(attrs);
                    let variations = self.resolve_variations(attrs);
                    // RFC-0059: `align` sits the run's lines inside its wrap width.
                    // Read only when written; a run that does not write it is
                    // shaped as it always was.
                    let align = match Self::enum_prop(attrs, "align") {
                        Some("center") => byard_core::frame::TextAlign::Center,
                        Some("end") => byard_core::frame::TextAlign::End,
                        Some("justify") => byard_core::frame::TextAlign::Justify,
                        _ => byard_core::frame::TextAlign::Start,
                    };
                    // RFC-0064: the cap and what a cut looks like. Read only
                    // when written; a run without `max_lines` is shaped as it
                    // always was.
                    let max_lines = self
                        .text_max_lines(attrs)
                        .map_or(0, |n| u16::try_from(n).unwrap_or(u16::MAX));
                    let ellipsis =
                        max_lines > 0 && Self::enum_prop(attrs, "overflow") != Some("clip");
                    let single_line = self.eval_bool_prop(attrs, "wrap") == Some(false);
                    // A single line given a `width` is a fixed-width cell: what
                    // does not fit is clipped at the cell's edge, not drawn over
                    // its neighbour. Without a `width` the line is as wide as
                    // its text and overflows its parent, as it always did.
                    let clipped = single_line && self.eval_px_prop(attrs, "width").is_some();
                    // One that is not at the start of its cell is shaped to the
                    // cell's width, as its first and only line. So is one whose
                    // parent gave it more room than its words take, by `grow` or a
                    // stretch.
                    let room = (rect.width - pad.left - pad.right).max(0.0);
                    let placed = single_line
                        && align != byard_core::frame::TextAlign::Start
                        && (clipped
                            || self
                                .measure_text_wrapped(&text, size, None, face, family.as_deref())
                                .0
                                + 0.5
                                < room);
                    let max_lines = if placed { 1 } else { max_lines };
                    let wrap_w = if single_line && !placed {
                        None
                    } else {
                        Some(room * transform.uniform_scale())
                    };
                    if clipped {
                        let cell =
                            byard_core::frame::Rect::new(rect.x, rect.y, rect.width, rect.height);
                        let cut = frame.upright(transform).bounds_of(cell);
                        frame.begin_clip(cut);
                    }
                    // `bg` and `radius`: a fill behind the glyphs, over the
                    // whole box including its `p`. Looked at only when written.
                    if attrs
                        .iter()
                        .any(|a| matches!(a.name.as_str(), "bg" | "radius"))
                    {
                        if let Some(bg) = self.eval_color_prop(attrs, "bg") {
                            let mut fill = super::intrinsics::color_rgba_auto(bg);
                            fill[3] *= text_opacity;
                            let base = byard_core::BoxInstance {
                                rect: [rect.x, rect.y, rect.width, rect.height],
                                color: fill,
                                radii: self.resolve_radii(attrs, "radius"),
                                transform,
                                smooth: 0.0,
                            };
                            if fill[3] < 1.0 {
                                frame.push_decorated(byard_core::frame::DecoratedBox {
                                    base,
                                    opacity: 1.0,
                                    dirty: true,
                                    ..Default::default()
                                });
                            } else {
                                frame.push_instance(base);
                            }
                        }
                    }
                    let line = byard_core::TextLine {
                        align,
                        max_lines,
                        ellipsis,
                        x: anchor[0],
                        y: anchor[1],
                        text,
                        font_size: scaled_size,
                        weight: face.weight,
                        spacing: face.spacing,
                        family,
                        variations,
                        color: rgba,
                        dirty: true,
                    };
                    let selects = elem_idx.filter(|_| self.is_selectable(attrs)).map(|elem| {
                        super::reading::Drawn {
                            elem,
                            at: [rect.x + pad.left, rect.y + pad.top],
                            transform,
                            wrap: wrap_w,
                        }
                    });
                    let look = selects.map(|drawn| {
                        self.paint_picked(attrs, &line, drawn, text_opacity, frame);
                        (drawn, super::reading::look_of(&line))
                    });
                    frame.push_text_wrapped(line, wrap_w);
                    let scale = transform.uniform_scale();
                    let tall = (rect.height - pad.top - pad.bottom).max(0.0);
                    frame.size_last_text(room * scale, tall * scale);
                    if clipped {
                        frame.end_clip();
                    }
                    if own_group {
                        frame.end_group();
                    }

                    let self_rect = crate::interp::intrinsics::Rect::new(
                        rect.x,
                        rect.y,
                        rect.width,
                        rect.height,
                    );
                    let through = attrs.iter().any(|a| a.name.as_str() == "interactive")
                        && self.eval_bool_prop(attrs, "interactive") == Some(false);
                    if through {
                        self.router.enter_pass_through();
                    }
                    self.register_element_cursor(
                        "Text",
                        attrs,
                        elem_idx,
                        self_rect,
                        scroll_shift,
                        cull_clip,
                        None,
                    );
                    if let Some((drawn, look)) = look {
                        let hit_rect = scrolled_hit_rect(self_rect, scroll_shift, cull_clip);
                        self.register_reading(*content, look, drawn, hit_rect);
                    }
                    let has_events = attrs
                        .iter()
                        .any(|a| matches!(a.kind, AttrKind::Event { .. }));
                    if has_events {
                        let hit_rect = scrolled_hit_rect(
                            crate::interp::intrinsics::inflate_hit_rect(self_rect, parent_rect),
                            scroll_shift,
                            self.hit_clip_rect(cull_clip),
                        );
                        self.note_hit_bounds(elem_idx, self_rect, scroll_shift, cull_clip);
                        self.register_event_attrs(
                            attrs,
                            hit_rect,
                            shifted_rect(self_rect, scroll_shift),
                            elem_idx,
                        );
                    }
                    if through {
                        self.router.leave_pass_through();
                    }
                }
                self.env.truncate(env_base);
            }
            RenderNode::Box {
                name,
                attrs,
                state_blocks,
                children,
                action,
                bound_sig,
                env_snapshot,
                anchor_name,
                measure: _,
                clip_path,
                uid,
                inst,
            } => {
                let view = self.instances.view(*inst);
                let prev_inst = std::mem::replace(&mut self.cur_inst, view);
                let before = frame.cursor();
                // RFC-0019 §2: restore the instance environment captured at lower
                // time so event actions re-lowered below (a forwarded callback,
                // or any param reference in `attrs`) resolve against the scope
                // this box was instantiated in. Empty at the top level (no-op).
                let env_base = self.env.len();
                self.env.restore(env_snapshot.as_ref());
                // A `?:` between keywords is read now that the scope is back.
                let attrs = self.pick_keywords(std::borrow::Cow::Borrowed(attrs.as_slice()));
                let attrs: &[Attr] = &attrs;
                let mut current_rect = parent_rect;
                // Opacity children inherit from this box: its effective opacity
                // when it has a resolved rect (set below), else whatever it
                // inherited unchanged.
                let mut child_opacity = inherited_opacity;
                // Whether this box opened an opacity group (RFC-0011 T4), so the
                // group is closed on the way out of exactly the box that opened it.
                let mut grouped = false;
                // The accessibility scope this box opened (RFC-0042), closed on
                // the way out with the node it described.
                let mut access_scope = access::Scope::default();
                // Whether this box opened a tab list or radio group (RFC-0052).
                let mut group_open = false;
                // Whether this box is `interactive: false` (RFC-0066 §5), so the
                // pointer goes through what it registers, to the way out.
                let mut through_open = false;
                // RFC-0084: the fillet radius this box fuses its children's
                // backgrounds with, read with its other paint properties and
                // acted on just before its children are walked.
                let mut fuse_k: Option<f32> = None;
                // Likewise the composed paint transform children inherit (RFC-0011
                // group transforms): this box's own transform ∘ its ancestors',
                // set once the rect is known, else passed through unchanged.
                let mut child_transform = inherited_transform;
                // And the accumulated scroll displacement (RFC-0005): grown by
                // this box when it is a `ScrollView`, passed through otherwise.
                let mut child_scroll_shift = scroll_shift;
                if let Ok(Some(rect)) = self.atlas.resolved_rect(atlas_node) {
                    current_rect = crate::interp::intrinsics::Rect::new(
                        rect.x,
                        rect.y,
                        rect.width,
                        rect.height,
                    );
                    // RFC-0036: this element is an anchor, so record where it
                    // landed. Recorded from the *painted* rect, transform and
                    // scroll shift included, because an overlay has to point at
                    // where the user sees the element, not where it would have
                    // been without them.
                    if let Some(name) = anchor_name {
                        let tl = inherited_transform.apply_point([rect.x, rect.y]);
                        let landed = crate::interp::intrinsics::Rect::new(
                            // The transform already carries the scroll and the
                            // overlay's shift; adding `scroll_shift` as well,
                            // which rides the same two, counted them twice.
                            tl[0],
                            tl[1],
                            rect.width * inherited_transform.scale[0],
                            rect.height * inherited_transform.scale[1],
                        );
                        self.anchor_rects.insert(name.clone(), landed);
                        self.anchor_uid_rects.insert(*uid, landed);
                    }
                    let elem_idx = self.atlas.node_index(atlas_node);
                    // RFC-0012 S5: a `disabled:` element still lays out and paints,
                    // but the router gates every handler it registers below and
                    // reports the `DISABLED` interaction state. Marked here, before
                    // resolving state styles, so an `on disabled { … }` block takes
                    // effect on the very frame the element becomes disabled.
                    if self.eval_bool_prop(attrs, "disabled") == Some(true)
                        || (name.as_str() == "MenuItem"
                            && self.eval_bool_prop(attrs, "enabled") == Some(false))
                    {
                        if let Some(idx) = elem_idx {
                            self.router.set_disabled(idx);
                        }
                    }
                    // RFC-0016: overlay any active `on <state>` block over the
                    // base attributes against the live engine `StyleState` mask
                    // *before* reading paint properties. Stateless boxes borrow
                    // `attrs` unchanged (no clone). The base `attrs` still drive
                    // event/handler registration below so hit targets are stable.
                    // RFC-0024: fold the prop/value-driven states (checked,
                    // selected, invalid, indeterminate) into the router's
                    // pointer/focus/drag mask so `on checked { … }` etc. resolve.
                    let paint_state = elem_idx
                        .map_or_else(crate::interp::events::StyleState::empty, |i| {
                            self.element_style_state(i)
                        })
                        .union(self.prop_style_state(attrs, *bound_sig, name.as_str()))
                        .union(self.motion_state(Some(u64::from(*uid)), state_blocks));
                    // RFC-0062: an element tagged `as name` publishes the states it
                    // resolved, for the elements after it that name them. Before
                    // its children paint, so a descendant sees this frame's.
                    if self.remote_targets.contains(uid) {
                        self.elem_states.insert(*uid, paint_state);
                    }
                    let paint_attrs = resolve_state_attrs(
                        attrs,
                        state_blocks,
                        paint_state,
                        &self.elem_states,
                        &|c| viewport_holds(c, self.viewport, &self.theme),
                    );
                    let paint_attrs = paint_attrs.as_ref();
                    // Resolve the paint-time transform once, up front, so it can
                    // be applied both to a plain container's `bg` fill *and* to
                    // the self-owned visuals of `Toggle`/`Slider`/`TextField`
                    // (their track/fill/thumb/underline/caret are the element's
                    // own quads, so RFC-0011's element-local transform applies to
                    // them exactly as it does to a `Box` fill).
                    // The element's own transform, then composed with the one
                    // inherited from its ancestors (RFC-0011 group transforms) so
                    // this box's fill, its widget visuals, its children, and its
                    // text all move/scale as a group. Passed on to children below.
                    let own_transform = self.resolve_transform(paint_attrs, current_rect);
                    let transform = inherited_transform.compose(&own_transform);
                    child_transform = transform;
                    self.hit_where_drawn(&own_transform, &inherited_transform, scroll_shift);
                    if self.inspect.recording {
                        let r = current_rect;
                        self.inspect_transform(&transform, [r.x, r.y, r.w, r.h]);
                    }
                    if self.piece_of.is_some() && is_a_piece(name.as_str(), paint_attrs) {
                        self.note_piece(rect, &transform, cull_clip);
                    }
                    let bg = self.eval_color_prop(paint_attrs, "bg");
                    let radii = self.resolve_radii(paint_attrs, "radius");
                    // RFC-0031 §S1: the corner profile `radii` are measured
                    // with. Paint-class, so it never touches layout, and it
                    // reaches the fill, the border, every shadow, the backdrop
                    // pane and the ripple clip from this one read, §Q2's
                    // "a shadow with a different corner profile than its caster
                    // reads as a rendering bug", applied to the whole element.
                    let smooth = self.resolve_smooth(paint_attrs);
                    // `border` is a Color (catalog DECORATION); a present border
                    // draws a 2px ring of that colour.
                    let border_color = self.eval_color_prop(paint_attrs, "border");
                    // `border_width` is an animatable paint prop (RFC-0010): it
                    // resolves through `eval_pure`, so `border_width: n with
                    // anim.*` interpolates like any other scalar. Defaults to 2px
                    // when a border colour is present, 0 when there is no border.
                    let border_width = if border_color.is_some() {
                        self.eval_float_prop(paint_attrs, "border_width")
                            .map_or(2.0, |v| v as f32)
                    } else {
                        0.0
                    };
                    // RFC-0064: a gap in the top edge of that border.
                    let border_gap = if border_color.is_some() {
                        self.resolve_border_gap(paint_attrs)
                    } else {
                        [0.0; 2]
                    };
                    // `shadow` is a token (`sm`/`md`/`lg`) → an offset+blur drop
                    // shadow; any other non-empty value falls back to `md`.
                    // `shadow` (RFC-0011 custom shadows): a preset token, a
                    // single (named/positional) tuple, or an array of tuples for
                    // CSS-style layered shadows. Each becomes its own shadow-only
                    // decorated box beneath the surface.
                    let shadows = self.resolve_shadows(paint_attrs);
                    // The element's *effective* opacity: its own `opacity` prop
                    // folded with whatever it inherited (RFC-0011 T4). Used for
                    // this box's own fill and passed down so children (a Button's
                    // label, a widget's visuals) dim with it.
                    let opacity = inherited_opacity * self.eval_opacity(paint_attrs);
                    if let Some(probe) = self.root_opacity.as_mut().filter(|p| p.is_nan()) {
                        *probe = opacity;
                    }
                    // RFC-0011 T4: a translucent box with children is faded as
                    // one picture rather than by multiplying its alpha into
                    // every primitive it contains. The difference is overlap:
                    // its text over its own background, two children crossing,
                    // each darkening the other where they meet. Inside the
                    // group everything draws opaque and the composite applies
                    // the alpha once. A leaf has nothing to overlap, and a box
                    // inside an open group falls back to per-instance, so both
                    // keep the path they always had.
                    //
                    // RFC-0011 text transforms: a rotated box with children is
                    // grouped too. Its subtree is stored upright and the
                    // composite turns the picture about the transform's pivot,
                    // which is how its text, which glyphon cannot rotate, turns
                    // with it. Scale and translate stay per primitive, where
                    // text is already shaped at its scaled size, so a rotated
                    // label is as sharp as an upright one of the same size.
                    //
                    // A box that draws nothing of its own round one element has
                    // nothing to overlap either: the opacity goes down to that
                    // element, which decides for itself.
                    let rotated = transform.rotate.abs() > f32::EPSILON;
                    let only_carries = draws_one_element(name.as_str(), paint_attrs, children);
                    let pivot = [
                        transform.origin[0] + transform.translate[0],
                        transform.origin[1] + transform.translate[1],
                    ];
                    grouped = ((opacity - 1.0).abs() > f32::EPSILON && !only_carries || rotated)
                        && !children.is_empty()
                        && frame.begin_group_rotated(
                            opacity,
                            if rotated { transform.rotate } else { 0.0 },
                            pivot,
                        );
                    let opacity = if grouped { 1.0 } else { opacity };
                    child_opacity = opacity;
                    // An 8-digit `bg` carries its own alpha byte (RFC-0005 §1).
                    let bg_rgba = bg.map_or([0.0; 4], super::intrinsics::color_rgba_auto);
                    // A background below full alpha is as translucent as a
                    // faded box: on the depth-writing SolidBox pass it would
                    // cull whatever later passes draw beneath it.
                    let translucent =
                        (opacity - 1.0).abs() > f32::EPSILON || (bg.is_some() && bg_rgba[3] < 1.0);
                    // RFC-0001 §3.1: a gradient is a `DecoratedBox` feature, so
                    // its presence promotes the box off the flat SolidBox path
                    // exactly as a border/shadow/opacity does.
                    let gradient = self.resolve_gradient(paint_attrs);
                    // `Toggle`/`Slider` own their visuals (track/fill/thumb) and
                    // treat `bg` as the *accent* colour, not a full-rect fill,
                    // painting the rect here would draw a slab behind the control.
                    let owns_visuals = matches!(
                        name.as_str(),
                        "Toggle" | "Slider" | "Checkbox" | "RadioButton"
                    );
                    // A gradient is a fill in its own right, so a box with a ramp
                    // and no `bg` still has a surface to paint (the ramp over a
                    // transparent base).
                    // A `border` is a surface too: a box with a border and no fill
                    // strokes it over a transparent interior.
                    // RFC-0084 §2: a plain opaque background of a fusing
                    // container's child is not drawn here but becomes a member
                    // of the container's group, which draws it joined to its
                    // siblings of the same colour.
                    let fused = !owns_visuals
                        && bg.is_some()
                        && !translucent
                        && !grouped
                        && gradient.is_none()
                        && shadows.is_empty()
                        && transform.rotate.abs() <= f32::EPSILON
                        && !paint_attrs.iter().any(|a| a.name.as_str() == "blur")
                        && self.take_fusion_member(FusionMember {
                            rect: [rect.x, rect.y, rect.width, rect.height],
                            radii,
                            smooth,
                            transform,
                            fill: bg_rgba,
                            border: border_color
                                .map_or([0.0; 4], super::intrinsics::color_rgba_auto),
                            border_width,
                        });
                    if !fused
                        && !owns_visuals
                        && (bg.is_some() || gradient.is_some() || border_color.is_some())
                    {
                        let base = byard_core::BoxInstance {
                            rect: [rect.x, rect.y, rect.width, rect.height],
                            color: bg_rgba,
                            radii,
                            transform,
                            smooth,
                        };
                        Surface {
                            base,
                            filled: bg.is_some(),
                            translucent,
                            gradient,
                            shadows: &shadows,
                            border: border_color.map(super::intrinsics::color_rgba_auto),
                            border_width,
                            border_gap,
                            opacity,
                        }
                        .push(frame);
                    }

                    // RFC-0023 §2: backdrop blur, emitted right after this
                    // element's background (the §4 compositing slot), so the
                    // pane samples everything painted behind it, its own
                    // background included, and its children render on top.
                    self.emit_backdrop(
                        paint_attrs,
                        current_rect,
                        radii,
                        smooth,
                        transform,
                        opacity,
                        frame,
                    );

                    // RFC-0059: the overlay (a state layer) over the fill and the
                    // pane, and the outline ring outside the shape. Both are read
                    // only when the element writes them.
                    self.emit_overlay_and_outline(
                        paint_attrs,
                        current_rect,
                        radii,
                        smooth,
                        transform,
                        opacity,
                        frame,
                    );

                    self.emit_light(
                        paint_attrs,
                        *uid,
                        elem_idx,
                        super::light::Piece {
                            rect: current_rect,
                            radii,
                            smooth,
                            transform,
                            opacity,
                        },
                        frame,
                    );

                    // RFC-0023: ripple ink, emitted after this element's
                    // background and before its children, which stamps its
                    // draw-order depth into exactly the RFC's compositing slot
                    // (background → ripple → children).
                    self.emit_ripples(
                        paint_attrs,
                        elem_idx,
                        current_rect,
                        radii,
                        smooth,
                        transform,
                        opacity,
                        scroll_shift,
                        frame,
                    );

                    // RFC-0084: read only when written, so a box that fuses
                    // nothing pays one scan of its attribute names.
                    if !children.is_empty() && attrs.iter().any(|a| a.name.as_str() == "fuse") {
                        fuse_k = self
                            .eval_float_prop(paint_attrs, "fuse")
                            .map(|v| v as f32)
                            .filter(|k| k.is_finite() && *k >= 0.0);
                    }

                    let element_name = name.as_str();
                    // Inflate to the 44×44 slop, then move the target to where
                    // the content actually is on screen (RFC-0005 scroll shift)
                    // and clip it to the scroll viewport.
                    let hit_rect = scrolled_hit_rect(
                        crate::interp::intrinsics::inflate_hit_rect(current_rect, parent_rect),
                        scroll_shift,
                        self.hit_clip_rect(cull_clip),
                    );
                    self.note_hit_bounds(elem_idx, current_rect, scroll_shift, cull_clip);

                    // RFC-0066 §5: `interactive: false` takes the element and
                    // everything in it out of hit-testing, so presses, hover and
                    // the wheel go to what is under it. Read only when written.
                    if attrs.iter().any(|a| a.name.as_str() == "interactive")
                        && self.eval_bool_prop(paint_attrs, "interactive") == Some(false)
                    {
                        self.router.enter_pass_through();
                        through_open = true;
                    }
                    self.register_element_cursor(
                        element_name,
                        paint_attrs,
                        elem_idx,
                        current_rect,
                        scroll_shift,
                        cull_clip,
                        None,
                    );
                    // RFC-0016: an element that styles `on hover`/`on pressed` but
                    // registers no handler still needs the engine to track the
                    // pointer over it, so register a bare hover/press hit region.
                    // RFC-0023: same for a `ripple:` element, the press gesture
                    // must resolve to this element for the ink to spawn, even
                    // when it registers no handler of its own.
                    if let Some(idx) = elem_idx {
                        let tracks_pointer_states = state_blocks.iter().any(|sb| {
                            sb.states.iter().any(|s| {
                                matches!(s, StyleStateKind::Hover | StyleStateKind::Pressed)
                            })
                        });
                        let has_ripple = paint_attrs.iter().any(|a| a.name.as_str() == "ripple");
                        if tracks_pointer_states || has_ripple {
                            self.router.track_region(idx, hit_rect);
                        }
                        // RFC-0073 §2: what the element takes from a drop,
                        // and what it offers to drag out.
                        self.register_drag_extras(attrs, idx, hit_rect);
                    }
                    // RFC-0073 §1: a press on a `drag_region` element that no
                    // element inside takes moves the window. The element's
                    // own rect, not the 44 px touch slop around it.
                    if attrs.iter().any(|a| a.name.as_str() == "drag_region")
                        && self.eval_bool_prop(paint_attrs, "drag_region") == Some(true)
                    {
                        self.router.drag_region(scrolled_hit_rect(
                            current_rect,
                            scroll_shift,
                            self.hit_clip_rect(cull_clip),
                        ));
                    }

                    // ── Widget-specific visual lowering & handler registration ──
                    match element_name {
                        "Toggle" => {
                            self.render_toggle(
                                *bound_sig,
                                paint_attrs,
                                current_rect,
                                hit_rect,
                                elem_idx,
                                transform,
                                opacity,
                                frame,
                            );
                        }
                        "Slider" => {
                            self.render_slider(
                                *bound_sig,
                                paint_attrs,
                                current_rect,
                                hit_rect,
                                shifted_rect(current_rect, scroll_shift),
                                elem_idx,
                                transform,
                                opacity,
                                frame,
                            );
                        }
                        "Checkbox" => {
                            self.render_checkbox(
                                *bound_sig,
                                paint_attrs,
                                current_rect,
                                hit_rect,
                                elem_idx,
                                transform,
                                opacity,
                                frame,
                            );
                        }
                        "RadioButton" => {
                            self.render_radio(
                                *bound_sig,
                                paint_attrs,
                                current_rect,
                                hit_rect,
                                elem_idx,
                                transform,
                                opacity,
                                frame,
                            );
                        }
                        "CodeEditor" => {
                            self.render_code_editor(
                                paint_attrs,
                                current_rect,
                                hit_rect,
                                shifted_rect(current_rect, scroll_shift),
                                elem_idx,
                                transform,
                                opacity,
                                frame,
                            );
                        }
                        "TextField" => {
                            self.render_text_field(
                                *bound_sig,
                                paint_attrs,
                                current_rect,
                                hit_rect,
                                shifted_rect(current_rect, scroll_shift),
                                elem_idx,
                                transform,
                                opacity,
                                frame,
                            );
                        }
                        _ => {
                            // General interactive elements: register event-attr handlers.
                            let has_event_attrs = attrs
                                .iter()
                                .any(|a| matches!(a.kind, AttrKind::Event { .. }));
                            // RFC-0071 §3: a `ContextMenu` child makes its
                            // parent answer a secondary press by opening it at
                            // the pointer.
                            let context_uid = self.menus.as_ref().and_then(|m| {
                                m.context_parents
                                    .get(&(self.current_surface, *uid))
                                    .copied()
                            });
                            let is_interactive = matches!(element_name, "Button")
                                || has_event_attrs
                                || action.is_some()
                                || context_uid.is_some();

                            if is_interactive {
                                if context_uid.is_some() {
                                    let user = attrs
                                        .iter()
                                        .find(|a| a.name.as_str() == "secondary")
                                        .and_then(|attr| match &attr.kind {
                                            AttrKind::Event { payload, action } => {
                                                self.lower_action(action, payload.clone()).ok()
                                            }
                                            AttrKind::Prop { .. } | AttrKind::Spread { .. } => None,
                                        });
                                    if let Some(idx) = elem_idx {
                                        let mut user = user;
                                        let owner = *uid;
                                        self.router.on(
                                            idx,
                                            hit_rect,
                                            crate::interp::events::EventKind::Secondary,
                                            Box::new(move |ctx, payload| {
                                                super::menus::set_pending_context(
                                                    owner,
                                                    crate::interp::events::CURRENT_EVENT_POS
                                                        .with(std::cell::Cell::get),
                                                );
                                                if let Some(action) = user.as_mut() {
                                                    action(ctx, payload);
                                                }
                                            }),
                                        );
                                    }
                                    self.register_event_attrs_except(
                                        attrs,
                                        hit_rect,
                                        shifted_rect(current_rect, scroll_shift),
                                        elem_idx,
                                        &["secondary"],
                                    );
                                } else {
                                    self.register_event_attrs(
                                        attrs,
                                        hit_rect,
                                        shifted_rect(current_rect, scroll_shift),
                                        elem_idx,
                                    );
                                }

                                if let Some(action_expr) = action {
                                    if let Ok(action_closure) = self.lower_action(action_expr, None)
                                    {
                                        if let Some(idx) = elem_idx {
                                            self.router.on(
                                                idx,
                                                hit_rect,
                                                crate::interp::events::EventKind::Tap,
                                                action_closure,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // RFC-0071 §3: the drawn menu's own presses. A title
                    // toggles its dropdown, an item asks for its effect to run
                    // after the event (so `enabled:` is checked in one place).
                    if !self.native_menus {
                        if element_name == "Menu" {
                            let toggle =
                                self.menus.as_ref().and_then(|m| m.titles.get(uid).cloned());
                            if let (Some(title), Some(idx)) = (toggle, elem_idx) {
                                self.router.on(
                                    idx,
                                    hit_rect,
                                    crate::interp::events::EventKind::Tap,
                                    Box::new(move |ctx, _| {
                                        let sig = title.open;
                                        if let Some(other) = title
                                            .selected
                                            .replace(Some(sig))
                                            .filter(|id| *id != sig)
                                        {
                                            ctx.write_signal(
                                                other,
                                                crate::interp::env::Value::Bool(false),
                                            );
                                        }
                                        let on = matches!(
                                            ctx.peek_signal(sig),
                                            crate::interp::env::Value::Bool(true)
                                        );
                                        ctx.write_signal(sig, crate::interp::env::Value::Bool(!on));
                                    }),
                                );
                            }
                        } else if element_name == "MenuItem" {
                            if let Some(idx) = elem_idx {
                                let uid = *uid;
                                self.router.on(
                                    idx,
                                    hit_rect,
                                    crate::interp::events::EventKind::Tap,
                                    Box::new(move |_, _| {
                                        super::menus::set_pending_activation(uid);
                                    }),
                                );
                            }
                        }
                    }

                    // ── `focused:` reflected prop → register as focusable ──
                    // TextField, Checkbox, RadioButton, Toggle and Slider register
                    // their own focusable inside their render fns (they are
                    // focusable *by default*, RFC-0018), so exclude them here to
                    // avoid double-registration.
                    //
                    // A `Button` that does something is focusable by default too,
                    // and Space or Enter presses it; one with nothing to press is
                    // not, there is nothing for focus to do there. `Toggle` and
                    // `Slider` register their own, as the rest do.
                    //
                    // RFC-0052: its `a11y_role:` is read once, for the focus
                    // rule and for a tab list or radio group to open.
                    let declared = self.declared_role(attrs);
                    if element_name == "Button" && declared != Some(AccessRole::MenuItem) {
                        if let Some(idx) = elem_idx.filter(|&i| {
                            self.router
                                .has_handler(i, crate::interp::events::EventKind::Tap)
                        }) {
                            let fsig = self.focus_signal(attrs);
                            self.router.focusable(idx, hit_rect, fsig);
                            self.router
                                .activate_on_key(idx, crate::interp::events::ActivationKeys::Both);
                        } else {
                            self.register_focusable_as(attrs, hit_rect, elem_idx, declared);
                        }
                    } else if !matches!(
                        element_name,
                        "TextField"
                            | "Checkbox"
                            | "RadioButton"
                            | "Toggle"
                            | "Slider"
                            | "CodeEditor"
                    ) {
                        self.register_focusable_as(attrs, hit_rect, elem_idx, declared);
                    }
                    if let Some(idx) = elem_idx {
                        self.register_focus_extras(attrs, paint_attrs, idx, atlas_node, declared);
                    }
                    if let Some(kind) = match declared {
                        Some(AccessRole::TabList) => Some(crate::interp::events::GroupKind::Tabs),
                        Some(AccessRole::RadioGroup) => {
                            Some(crate::interp::events::GroupKind::Radios)
                        }
                        // RFC-0066 §2: a menu is an arrow group, down a column
                        // and along a row for a menu bar.
                        Some(AccessRole::Menu) => Some(crate::interp::events::GroupKind::Menu {
                            horizontal: name.as_str() == "Row"
                                || Self::enum_prop(attrs, "direction") == Some("row"),
                        }),
                        // RFC-0067: a grid is an arrow group of its cells, in
                        // rows of its `row` elements, or of the tracks of a
                        // layout `Grid` that has none.
                        Some(AccessRole::Grid) => Some(crate::interp::events::GroupKind::Grid {
                            columns: self.grid_columns(element_name, attrs),
                        }),
                        _ => None,
                    } {
                        self.router.open_group(kind);
                        group_open = true;
                    } else if declared == Some(AccessRole::Row) {
                        self.router.next_row();
                    }

                    // RFC-0042: describe the box now that its handlers and
                    // focus target are registered, which is what its actions
                    // and state are read from.
                    if self.access.on {
                        let tapped = elem_idx.is_some_and(|i| {
                            self.router
                                .has_handler(i, crate::interp::events::EventKind::Tap)
                        });
                        access_scope = self.access_enter_box(
                            frame,
                            &access::BoxFacts {
                                name: element_name,
                                attrs,
                                paint_attrs,
                                bound_sig: *bound_sig,
                                tapped,
                                elem: elem_idx,
                                rect: current_rect,
                                atlas_node,
                                transform,
                            },
                        );
                    }
                }
                // RFC-0021 collapsing header: when set, the first child is pinned
                // to the viewport top by this many screen px (undoing the scroll
                // translate), so it stays put while the content scrolls under it.
                let mut header_pin: Option<f32> = None;
                // RFC-0005 `ScrollView`: clip children to this viewport and
                // translate the content by `−offset`. The overflow is scissored
                // by the encoder (an off-viewport child costs no fragments), and
                // the content was measured unbounded (layout `scroll`). `offset`
                // is a two-way `Vec2` the app can read or drive on either axis;
                // wheel and drag write it below. Rotation of a scroll viewport is
                // out of scope (the clip is an axis-aligned screen rect).
                // RFC-0037 clip masks: `Clip #[rrect: r]` clips its subtree
                // to its own laid-out box. A zero (or absent) radius is a
                // plain rectangular clip, which costs exactly what a
                // `ScrollView`'s does, a scissor, so wrapping content in a
                // square `Clip` is not a new expense.
                // Clips are cut where their content is stored: inside a rotated
                // group that is upright, and the composite turns clip and content
                // together (RFC-0011 text transforms).
                // The transform is the element's own over its ancestors': a clip that
                // is itself turned or scaled goes with what it holds.
                let clip_transform = frame.upright(child_transform);
                let own_scale = child_transform.scale;
                let mask_clip = if name.as_str() == "Clip" && clip_transform.rotate != 0.0 {
                    // RFC-0011: under a rotated ancestor the clip's outline is
                    // a rotated rectangle, which neither the scissor nor an
                    // axis-aligned clip entry can express. It becomes a path
                    // mask instead, so the content is cut along the edges it
                    // is drawn with. Its own `path` child, if it has one, nests
                    // inside that as it would anywhere else.
                    let mut radii = self.resolve_radii(attrs, "rrect");
                    for r in &mut radii {
                        *r *= clip_transform.scale[0];
                    }
                    let outline = transformed_rrect_outline(current_rect, radii, &clip_transform);
                    let opened = self.begin_clip_commands(&outline, frame);
                    let pathed = clip_path.as_ref().is_some_and(|p| {
                        let corner = [current_rect.x, current_rect.y];
                        self.begin_clip_path_mask(p, corner, &clip_transform, frame)
                    });
                    match (opened, pathed) {
                        (true, pathed) => Some(pathed),
                        (false, true) => Some(false),
                        (false, false) => None,
                    }
                } else if name.as_str() == "Clip" {
                    let tl = clip_transform.apply_point([current_rect.x, current_rect.y]);
                    let rect = byard_core::frame::Rect::new(
                        tl[0],
                        tl[1],
                        current_rect.w * clip_transform.scale[0],
                        current_rect.h * clip_transform.scale[1],
                    );
                    // Read the same way a box's `radius` is, so `rrect: 16`
                    // and `rrect: (16, 0, 0, 16)` both mean here what they
                    // already mean there. The radius scales with the subtree,
                    // as a decorated box's corners do: a scaled card's clip
                    // has to keep matching the card.
                    let mut radii = self.resolve_radii(attrs, "rrect");
                    for r in &mut radii {
                        *r *= clip_transform.scale[0];
                    }
                    frame.begin_clip_rounded(rect, radii);
                    // RFC-0037 `clip(path)`: the mask opens *inside* the
                    // rounded clip rather than replacing it, so the two
                    // coverages multiply and `rrect` still means what it says
                    // on a clip that also has a path. Two entries, closed in
                    // reverse below.
                    let corner = [current_rect.x, current_rect.y];
                    let pathed = clip_path.as_ref().is_some_and(|p| {
                        self.begin_clip_path_mask(p, corner, &clip_transform, frame)
                    });
                    Some(pathed)
                } else {
                    None
                };
                let mut prev_hit_clip: Option<Option<u32>> = None;
                let mut scroll_untransformed = false;
                let scroll_clip = if name.as_str() == "ScrollView" {
                    let (mut ox, mut oy) = self.resolve_axis_pair(attrs, "offset", (0.0, 0.0));
                    let (sig_x, sig_y) = self.resolve_offset_sigs(attrs);
                    let (content_w, content_h) = self
                        .atlas
                        .content_size(atlas_node)
                        .ok()
                        .flatten()
                        .unwrap_or((current_rect.w, current_rect.h));
                    let x_max = (content_w - current_rect.w).max(0.0);
                    let y_max = (content_h - current_rect.h).max(0.0);
                    if let Some(sig) = sig_x {
                        ox = self.drawn_offset(sig, ox, content_w, current_rect.w);
                    }
                    if let Some(sig) = sig_y {
                        oy = self.drawn_offset(sig, oy, content_h, current_rect.h);
                    }
                    let tl = clip_transform.apply_point([current_rect.x, current_rect.y]);
                    let clip = byard_core::frame::Rect::new(
                        tl[0],
                        tl[1],
                        current_rect.w * clip_transform.scale[0],
                        current_rect.h * clip_transform.scale[1],
                    );
                    // Its corners cut what it holds, as they do its `bg`.
                    let mut radii = self.resolve_radii(attrs, "radius");
                    for r in &mut radii {
                        *r *= clip_transform.scale[0];
                    }
                    frame.begin_clip_rounded(clip, radii);
                    // RFC-0021 pull-to-refresh: shift the content down by the pull
                    // region and draw the default indicator in the revealed gap.
                    let pull_elem = self.atlas.node_index(atlas_node);
                    let pull = pull_elem
                        .and_then(|e| self.pull_distance.get(&e).copied())
                        .unwrap_or(0.0);
                    // Compose scroll offset in the ScrollView's local frame so
                    // paint and hit-testing match under translate, scale, and rotate.
                    let scroll_tf = byard_core::frame::Transform {
                        translate: [-ox, -oy + pull],
                        ..byard_core::frame::Transform::IDENTITY
                    };
                    child_transform = child_transform.compose(&scroll_tf);
                    // Keep the untransformed fast path (no framed regions) when
                    // nothing above or on the ScrollView scales, rotates, or shifts.
                    #[allow(clippy::float_cmp)]
                    let untransformed = child_transform.scale == [1.0, 1.0]
                        && child_transform.rotate == 0.0
                        && child_transform.translate[0] == scroll_shift.0 - ox
                        && child_transform.translate[1] == scroll_shift.1 - oy + pull;
                    scroll_untransformed = untransformed;
                    if untransformed {
                        child_scroll_shift.0 -= ox;
                        child_scroll_shift.1 += -oy + pull;
                    } else {
                        child_scroll_shift = (0.0, 0.0);
                    }
                    // Hit-test clip uses `inherited_transform` (not `clip_transform`,
                    // which strips ancestor rotation inside rotated groups).
                    let outer_hit_clip =
                        self.router.push_hit_clip(current_rect, inherited_transform);
                    prev_hit_clip = Some(outer_hit_clip);
                    if pull > 0.0 {
                        let gap_px = pull * own_scale[1];
                        let progress = (pull / PULL_THRESHOLD).clamp(0.0, 1.0);
                        let active = pull_elem
                            .and_then(|e| self.refreshing_seen.get(&e).copied())
                            .unwrap_or(false);
                        Self::push_pull_indicator(frame, clip, gap_px, progress, active);
                    }
                    // RFC-0021 collapsing header: drive `scroll_fraction` (0 →
                    // expanded, 1 → collapsed) from the vertical scroll over the
                    // header's collapsible range (its natural height minus
                    // `collapse_min`), and pin the header to the viewport top so it
                    // stays while the content scrolls under it. The header keeps its
                    // laid-out height; its descendants read `scroll_fraction` to
                    // interpolate their own size/opacity (RFC-0021 §4 mechanism).
                    if let Some(frac_sig) = (*bound_sig).filter(|_| self.collapse_header_on(attrs))
                    {
                        let h_max = self
                            .atlas
                            .children(atlas_node)
                            .first()
                            .and_then(|h| self.atlas.resolved_rect(*h).ok().flatten())
                            .map_or(0.0, |r| r.height);
                        #[allow(clippy::cast_possible_truncation)]
                        let c_min = self
                            .eval_float_prop(attrs, "collapse_min")
                            .map_or(56.0, |v| v as f32);
                        let dist = (h_max - c_min).max(1.0);
                        let frac = (oy / dist).clamp(0.0, 1.0);
                        if !matches!(
                            self.ctx.peek_signal(frac_sig),
                            Value::Float(f) if (f - f64::from(frac)).abs() < 1e-4
                        ) {
                            self.ctx
                                .write_signal(frac_sig, Value::Float(f64::from(frac)));
                        }
                        header_pin = Some(oy);
                    }
                    // Record a wheel/drag scroll target for whichever of
                    // `offset.x`/`offset.y` is a writable signal (e.g.
                    // `offset: (panX, scrollY)`): the input scrolls by writing it,
                    // clamped to the content extent. `dispatch_events` consumes
                    // these next tick (render-then-dispatch handshake).
                    //
                    // A `pull_refresh` view needs a target even with no `offset`
                    // var, its pull region is engine state, driven by the drag.
                    let pull_refresh = self.eval_bool_prop(attrs, "pull_refresh").unwrap_or(false);
                    if sig_x.is_some() || sig_y.is_some() || pull_refresh {
                        let refreshing_sig = self.resolve_named_var_sig(attrs, "refreshing");
                        // RFC-0021 behaviours resolved from props.
                        let snap = match Self::enum_prop(attrs, "snap") {
                            Some("page") => SnapMode::Page,
                            Some("item") => SnapMode::Item,
                            _ => SnapMode::None,
                        };
                        let snap_align = match Self::enum_prop(attrs, "snap_align") {
                            Some("center") => SnapAlign::Center,
                            Some("end") => SnapAlign::End,
                            _ => SnapAlign::Start,
                        };
                        let snap_spring = self.resolve_snap_spring(attrs);
                        let page_sig = self.resolve_named_var_sig(attrs, "page");
                        let has_end = attrs.iter().any(|a| {
                            a.name.as_str() == "end_reached"
                                && matches!(a.kind, AttrKind::Event { .. })
                        });
                        #[allow(clippy::cast_possible_truncation)]
                        let end_threshold = has_end.then(|| {
                            self.eval_float_prop(attrs, "end_threshold")
                                .map_or(0.8, |v| v as f32)
                        });
                        let sv_elem = self.atlas.node_index(atlas_node);
                        // RFC-0021 `snap: item`: precompute the rest offset for each
                        // direct child on the scrolling axis (vertical preferred,
                        // matching `scrollable_axis`), aligned per `snap_align`.
                        if let (Some(elem), SnapMode::Item) = (sv_elem, snap) {
                            let horizontal = y_max <= 0.0 && x_max > 0.0;
                            let (vp, axis_max) = if horizontal {
                                (current_rect.w, x_max)
                            } else {
                                (current_rect.h, y_max)
                            };
                            let bounds = self.item_snap_offsets(
                                atlas_node, horizontal, vp, axis_max, snap_align,
                            );
                            self.scroll_item_bounds.insert(elem, bounds);
                        }
                        let view = crate::interp::intrinsics::Rect::new(
                            clip.x,
                            clip.y,
                            clip.width,
                            clip.height,
                        );
                        let axis = |sig: Option<_>, max| sig.map(|sig| ScrollAxis { sig, max });
                        let (x, y) = (axis(sig_x, x_max), axis(sig_y, y_max));
                        let drawn_at = (
                            x.map_or(0.0, |x| self.scrolled(x)),
                            y.map_or(0.0, |y| self.scrolled(y)),
                        );
                        let parent = self.scroll_parent;
                        self.scroll_parent = Some(self.scroll_targets.len());
                        let content_only = Self::enum_prop(attrs, "input") == Some("content");
                        if content_only {
                            self.piece_of = Some(self.scroll_targets.len());
                        }
                        // A view that is itself scrolled away takes no pointer
                        // where it is not shown, and one on its way out none.
                        let mut rect = scrolled_hit_rect(view, (0.0, 0.0), cull_clip);
                        if self.anim_slot.leave != 0 {
                            (rect.w, rect.h) = (0.0, 0.0);
                        }
                        let moved = crate::interp::events::normalize_frame(inherited_transform);
                        let area = HitArea {
                            rect: current_rect,
                            frame: moved,
                            clip: outer_hit_clip,
                        };
                        self.note_wheel(area, WheelTurns::View);
                        self.scroll_targets.push(ScrollTarget {
                            rect,
                            content_only,
                            view,
                            frame: moved,
                            drawn_at,
                            parent,
                            x,
                            y,
                            elem: sv_elem,
                            snap,
                            snap_spring,
                            page_sig,
                            end_threshold,
                            pull_refresh,
                            refreshing_sig,
                        });
                    }
                    Some(clip)
                } else {
                    None
                };
                // Children cull against this box's own scroll viewport when it is
                // a `ScrollView`, otherwise against whatever viewport an ancestor
                // `ScrollView` established, so rows nested under an inner `Column`
                // are culled too, not just the `ScrollView`'s direct child.
                // One inside another shows, and takes a press, only where both
                // do.
                let child_clip = match (scroll_clip, cull_clip) {
                    (Some(own), Some(around)) => Some(own.intersect(around)),
                    (own, around) => own.or(around),
                };
                // A windowed `ScrollView` hands its computed row window to its
                // single list child (mirrors the build pass); nothing else
                // propagates one.
                let child_window = if name.as_str() == "ScrollView" {
                    match children.as_slice() {
                        [RenderNode::Box { children: rows, .. }] => {
                            // RFC-0018: count the expanded rows (a reactive `for`
                            // is one node that expands to N), mirroring the build.
                            let n = self.expand_concrete(rows, pools).len();
                            self.list_window(*uid, attrs, rows, pools, n)
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                // RFC-0084 §5: the group takes its place in the frame now, after
                // this box's own background and clips and before anything its
                // children draw, and is given its members once they have been.
                let fusion = fuse_k.map(|k| self.open_fusion(k, frame));
                let render_child = |this: &mut Self,
                                    child: Concrete<'_>,
                                    left_out: bool,
                                    frame: &mut byard_core::frame::RenderFrame,
                                    flat_idx: &mut usize| {
                    // The instance this child belongs to, so every `with`
                    // it evaluates keys to its own row rather than to the
                    // written span shared by all of them.
                    this.anim_slot = child.slot;
                    let child = child.node;
                    let child_id = flat_ids[*flat_idx].id;
                    // RFC-0005 emission culling (north star): a child the
                    // scroll has pushed entirely out of the viewport is never
                    // pushed to the frame, a long list costs only its visible
                    // slice, and the few clipped rows that have to stay
                    // reachable. Advance the cursor past the skipped subtree so
                    // the remaining children stay aligned.
                    if left_out {
                        *flat_idx = flat_ids[*flat_idx].after(*flat_idx);
                        return;
                    }
                    this.render_node_with_atlas(
                        child,
                        child_id,
                        frame,
                        flat_ids,
                        flat_idx,
                        current_rect,
                        child_opacity,
                        child_transform,
                        child_clip,
                        child_scroll_shift,
                        child_window,
                        pools,
                    );
                };
                if let Some(win) = window {
                    // This box is a windowed list child (RFC-0005): the build pass
                    // wrapped its rows in a leading + trailing spacer leaf. Consume
                    // the leading spacer, render only rows `start..end`, then the
                    // trailing spacer, keeping the flat-id cursor in lockstep.
                    *flat_idx += 1;
                    // RFC-0018: expand a reactive `for` (or literal rows) and
                    // paint only the windowed slice, mirroring the build pass.
                    let rows = self.expand_concrete(children, pools);
                    let left_out = self.left_out(
                        rows.visible(win),
                        *flat_idx,
                        flat_ids,
                        child_transform,
                        child_clip,
                        pools,
                    );
                    let mut measured: smallvec::SmallVec<[f32; 64]> = smallvec::SmallVec::new();
                    for (i, row) in rows.visible(win).enumerate() {
                        let child_id = flat_ids[*flat_idx].id;
                        let h = self
                            .atlas
                            .unrounded_outer_height(child_id)
                            .unwrap_or(win.row_height);
                        measured.push(h);
                        let out = left_out.get(i) == Some(&true);
                        render_child(self, row, out, frame, flat_idx);
                    }
                    *flat_idx += 1;
                    self.record_measured_rows(win, &measured);
                } else if let Some(pin) = header_pin {
                    // RFC-0021 collapsing header: the first child (the header) is
                    // pinned to the viewport top (its scroll translate undone on Y)
                    // *and* drawn last so it paints on top of the content that
                    // scrolls up under it, draw-order depth is emission order, so a
                    // header emitted first would sit behind the content. Skip the
                    // header's flat ids, paint the rest, then rewind and paint the
                    // header over them.
                    let concrete = self.expand_concrete_in(children, pools, self.anim_slot);
                    if let Some((&header, rest)) = concrete.split_first() {
                        let header_start = *flat_idx;
                        *flat_idx = flat_ids[*flat_idx].after(*flat_idx);
                        let left_out = self.left_out(
                            rest.iter().copied(),
                            *flat_idx,
                            flat_ids,
                            child_transform,
                            child_clip,
                            pools,
                        );
                        let content = frame.cursor();
                        for (i, &child) in rest.iter().enumerate() {
                            let out = left_out.get(i) == Some(&true);
                            render_child(self, child, out, frame, flat_idx);
                        }
                        let over = frame.cursor();
                        let after = *flat_idx;
                        *flat_idx = header_start;
                        let pin_tf = child_transform.compose(&byard_core::frame::Transform {
                            translate: [0.0, pin],
                            ..byard_core::frame::Transform::IDENTITY
                        });
                        let pin_shift = if scroll_untransformed {
                            (child_scroll_shift.0, child_scroll_shift.1 + pin)
                        } else {
                            (0.0, 0.0)
                        };
                        let child_id = flat_ids[*flat_idx].id;
                        // Bind `scroll_fraction` in the *render* env so the header's
                        // prop expressions (`opacity: 1.0 - scroll_fraction`, …)
                        // resolve it to the live signal, `eval_pure` re-lowers
                        // against the current env each frame, so the lower-time scope
                        // alone isn't enough. Truncated right after (header-only).
                        let fenv = self.env.len();
                        if let Some(fs) = *bound_sig {
                            self.env
                                .push(Symbol::intern("scroll_fraction"), Value::Signal(fs));
                        }
                        self.anim_slot = header.slot;
                        self.render_node_with_atlas(
                            header.node,
                            child_id,
                            frame,
                            flat_ids,
                            flat_idx,
                            current_rect,
                            child_opacity,
                            pin_tf,
                            child_clip,
                            // The pin undoes the vertical scroll translate, so
                            // the header's hit rects stay at the viewport top
                            // exactly like its pixels do.
                            pin_shift,
                            child_window,
                            pools,
                        );
                        self.env.truncate(fenv);
                        frame.layer_if_over(content, over);
                        *flat_idx = after;
                    }
                } else {
                    // RFC-0018: expand reactive `when`/`for` into concrete children
                    // in the same order the layout pass did.
                    let concrete = self.expand_concrete(children, pools);
                    let left_out = self.left_out(
                        concrete.iter(),
                        *flat_idx,
                        flat_ids,
                        child_transform,
                        child_clip,
                        pools,
                    );
                    // Children of a `ZStack` are over one another, and so are two
                    // whose rectangles meet, by a negative margin.
                    let stacked = name.as_str() == "ZStack";
                    let start = frame.cursor();
                    let mut previous = None;
                    for (i, child) in concrete.iter().enumerate() {
                        let out = left_out.get(i) == Some(&true);
                        let at = frame.cursor();
                        let place = self
                            .atlas
                            .resolved_rect(flat_ids[*flat_idx].id)
                            .ok()
                            .flatten();
                        render_child(self, child, out, frame, flat_idx);
                        if at != start && (stacked || laid_over(previous, place)) {
                            frame.layer_if_over(start, at);
                        }
                        previous = place;
                    }
                }
                if let Some(prev) = prev_hit_clip {
                    self.router.pop_hit_clip(prev);
                }
                if scroll_clip.is_some() {
                    frame.end_clip();
                }
                if let Some(pathed) = mask_clip {
                    if pathed {
                        frame.end_clip();
                    }
                    frame.end_clip();
                }
                if let Some(open) = fusion {
                    self.close_fusion(open, frame);
                }
                // After the clips it contains, so the group's picture includes
                // everything its box drew, clipped the way it was drawn.
                if grouped {
                    frame.end_group();
                }
                // One out of its place may be over anything drawn before it.
                if child_transform != inherited_transform {
                    frame.layer_if_over(byard_core::frame::LayerMark::default(), before);
                }
                self.access_leave(frame, access_scope);
                if group_open {
                    self.router.close_group();
                }
                if through_open {
                    self.router.leave_pass_through();
                }
                // Close the RFC-0019 instance-env scope opened at the top of this
                // arm (balanced with `env_base`), restoring the caller's env for
                // the remaining siblings.
                self.env.truncate(env_base);
                self.cur_inst = prev_inst;
            }
            // RFC-0026: a navigation container. Its own surface is an ordinary
            // background fill; the interesting part is the per-screen transform
            //, the transition's whole cost is two `f32` offsets and an alpha,
            // composed into the transform every subtree already inherits, so a
            // screen sliding in costs no relayout and no extra pass (a
            // paint-class change never relayouts).
            RenderNode::Nav { pool, .. } => {
                let Ok(Some(rect)) = self.atlas.resolved_rect(atlas_node) else {
                    return;
                };
                let Some(p) = pools.navs.get(*pool) else {
                    return;
                };
                p.surface.set(self.current_surface);
                let nav_rect =
                    crate::interp::intrinsics::Rect::new(rect.x, rect.y, rect.width, rect.height);
                let elem_idx = self.atlas.node_index(atlas_node);
                let state = elem_idx
                    .map_or_else(crate::interp::events::StyleState::empty, |i| {
                        self.element_style_state(i)
                    })
                    .union(self.prop_style_state(&p.attrs, None, ""));
                let paint_attrs = resolve_state_attrs(
                    &p.attrs,
                    &p.state_blocks,
                    state,
                    &self.elem_states,
                    &|c| viewport_holds(c, self.viewport, &self.theme),
                );
                let paint_attrs = self.pick_keywords(paint_attrs);
                let paint_attrs = paint_attrs.as_ref();
                let own_transform = self.resolve_transform(paint_attrs, nav_rect);
                let transform = inherited_transform.compose(&own_transform);
                self.hit_where_drawn(&own_transform, &inherited_transform, scroll_shift);
                let opacity = inherited_opacity * self.eval_opacity(paint_attrs);
                // Its screens fade and turn with it as one picture, as what is
                // in a box does.
                let rotated = transform.rotate.abs() > f32::EPSILON;
                let grouped = ((opacity - 1.0).abs() > f32::EPSILON || rotated)
                    && frame.begin_group_rotated(
                        opacity,
                        if rotated { transform.rotate } else { 0.0 },
                        [
                            transform.origin[0] + transform.translate[0],
                            transform.origin[1] + transform.translate[1],
                        ],
                    );
                let opacity = if grouped { 1.0 } else { opacity };
                self.emit_nav_surface(
                    paint_attrs,
                    p.uid,
                    elem_idx,
                    (nav_rect, transform, opacity),
                    scroll_shift,
                    frame,
                );
                // `route_change` and any pointer handlers on the container.
                let hit_rect =
                    scrolled_hit_rect(nav_rect, scroll_shift, self.hit_clip_rect(cull_clip));
                self.register_event_attrs(
                    &p.attrs,
                    hit_rect,
                    shifted_rect(nav_rect, scroll_shift),
                    elem_idx,
                );
                // RFC-0042: tabs are a tab list; a stack's screens have no
                // role of their own and their content is simply the tree's.
                let host = p.kind == NavKind::Host;
                let nav_scope = if self.access.on {
                    self.access_enter_nav(frame, host, &p.attrs, elem_idx, nav_rect, &transform)
                } else {
                    access::Scope::default()
                };

                // A screen mid-transition is partly outside the container, so
                // everything it paints is clipped to the container's bounds,
                // otherwise a sliding screen would smear across its siblings.
                // Inside a rotated group that is upright, as its content is.
                let clip = frame
                    .upright(transform)
                    .bounds_of(byard_core::frame::Rect::new(
                        nav_rect.x, nav_rect.y, nav_rect.w, nav_rect.h,
                    ));
                frame.begin_clip(clip);
                // A sliding screen cannot take input beyond the same viewport
                // that clips its drawing.
                let previous_clip = self.router.push_hit_clip(nav_rect, transform);
                for screen in &p.live {
                    let motion = p.transition.screen_motion(
                        p.progress,
                        p.popping,
                        screen.incoming,
                        nav_rect.w,
                        nav_rect.h,
                    );
                    let mut screen_transform = transform;
                    screen_transform.translate[0] += motion.dx * transform.scale[0];
                    screen_transform.translate[1] += motion.dy * transform.scale[1];
                    // Hit rects ride their own channel (RFC-0011 keeps
                    // paint transforms out of hit-testing), so the same offset
                    // travels separately, a half-slid screen is tappable
                    // exactly where it is drawn.
                    let screen_shift = (
                        scroll_shift.0 + motion.dx * transform.scale[0],
                        scroll_shift.1 + motion.dy * transform.scale[1],
                    );
                    let screen_id = flat_ids[*flat_idx].id;
                    *flat_idx += 1;
                    let screen_rect = self
                        .atlas
                        .resolved_rect(screen_id)
                        .ok()
                        .flatten()
                        .map_or(nav_rect, |r| {
                            crate::interp::intrinsics::Rect::new(r.x, r.y, r.width, r.height)
                        });
                    let tab_scope = if host && self.access.on {
                        self.access_enter_tab(
                            frame,
                            &p.entries[screen.entry].path,
                            screen.entry == p.current,
                            self.atlas.node_index(screen_id),
                            screen_rect,
                            &screen_transform,
                        )
                    } else {
                        access::Scope::default()
                    };
                    for child in self
                        .expand_concrete(&p.entries[screen.entry].nodes, pools)
                        .iter()
                    {
                        let child_id = flat_ids[*flat_idx].id;
                        self.anim_slot = child.slot;
                        self.render_node_with_atlas(
                            child.node,
                            child_id,
                            frame,
                            flat_ids,
                            flat_idx,
                            screen_rect,
                            opacity * motion.opacity,
                            screen_transform,
                            Some(clip),
                            screen_shift,
                            None,
                            pools,
                        );
                    }
                    self.access_leave(frame, tab_scope);
                }
                self.router.pop_hit_clip(previous_clip);
                frame.end_clip();
                if grouped {
                    frame.end_group();
                }
                self.access_leave(frame, nav_scope);
                // The element index a settled `route_change` fires against.
                if let Some(nav) = self.nav_elems.get_mut(*pool) {
                    *nav = elem_idx;
                }
                // Every container is a target; each gesture checks its own
                // switch (`swipe_back`, `gestures`) when it begins.
                if self.anim_slot.leave == 0 {
                    self.nav_targets.push((hit_rect, *pool));
                }
            }
            RenderNode::Image {
                attrs,
                state_blocks,
                src,
                env_snapshot,
                ..
            } => {
                let env_base = self.env.len();
                self.env.restore(env_snapshot.as_ref());
                if let Ok(Some(rect)) = self.atlas.resolved_rect(atlas_node) {
                    // RFC-0016: overlay active `on <state>` blocks before reading
                    // paint properties (fit/radius/opacity). RFC-0024: fold in the
                    // universal `selected:`/`invalid:` states.
                    let state = self
                        .atlas
                        .node_index(atlas_node)
                        .map_or_else(crate::interp::events::StyleState::empty, |i| {
                            self.element_style_state(i)
                        })
                        .union(self.prop_style_state(attrs, None, ""))
                        .union(self.motion_state(Some(src.key()), state_blocks));
                    let attrs =
                        resolve_state_attrs(attrs, state_blocks, state, &self.elem_states, &|c| {
                            viewport_holds(c, self.viewport, &self.theme)
                        });
                    let attrs = self.pick_keywords(attrs);
                    let attrs = attrs.as_ref();
                    let src_val = self
                        .binding_value(*src)
                        .and_then(|v| if let Value::Str(s) = v { Some(s) } else { None })
                        .unwrap_or_default();
                    let fit = self.eval_fit_prop(attrs);
                    let radii = self.resolve_radii(attrs, "radius");
                    let smooth = self.resolve_smooth(attrs);
                    let opacity = inherited_opacity * self.eval_opacity(attrs);
                    // RFC-0011 group transforms: an `Image` carries no transform
                    // field, so an ancestor's scale/translate is baked into its
                    // rect (top-left through the transform, extents scaled per
                    // axis). Rotation isn't representable here and is left to box
                    // primitives, same limitation as `Text`.
                    let tl = inherited_transform.apply_point([rect.x, rect.y]);
                    let tw = rect.width * inherited_transform.scale[0];
                    let th = rect.height * inherited_transform.scale[1];
                    if self.access.on {
                        let elem = self.atlas.node_index(atlas_node);
                        self.access_image(
                            frame,
                            attrs,
                            elem,
                            crate::interp::intrinsics::Rect::new(
                                rect.x,
                                rect.y,
                                rect.width,
                                rect.height,
                            ),
                            &inherited_transform,
                            false,
                        );
                    }
                    frame.push_texture(byard_core::frame::TextureSampler {
                        rect: [tl[0], tl[1], tw, th],
                        src: if byard_core::imaging::source::handles(&src_val) {
                            if src_val.starts_with("icon:")
                                && src_val.ends_with("-symbolic")
                                && let Some(rgb) = self.eval_color_prop(attrs, "color")
                            {
                                format!("{src_val}#{:06x}", rgb & 0x00ff_ffff)
                            } else {
                                src_val
                            }
                        } else {
                            self.asset_path(src_val)
                        },
                        fit,
                        radii,
                        // RFC-0031 §S3: an image's rounded clip follows the same
                        // corner profile as the boxes around it.
                        smooth,
                        opacity,
                        // Re-emitted every tick; mirror Text's
                        // always-dirty lowering.
                        dirty: true,
                    });
                    let img_rect = crate::interp::intrinsics::Rect::new(
                        rect.x,
                        rect.y,
                        rect.width,
                        rect.height,
                    );
                    let through = attrs.iter().any(|a| a.name.as_str() == "interactive")
                        && self.eval_bool_prop(attrs, "interactive") == Some(false);
                    if through {
                        self.router.enter_pass_through();
                    }
                    self.register_element_cursor(
                        "Image",
                        attrs,
                        self.atlas.node_index(atlas_node),
                        img_rect,
                        scroll_shift,
                        cull_clip,
                        None,
                    );
                    if through {
                        self.router.leave_pass_through();
                    }
                }
                self.env.truncate(env_base);
            }
            // RFC-0069 §3: the OS view follows this element's box. Props are
            // re-evaluated every tick like a native view's, the placement is
            // written into the frame, and the event handlers the view declared
            // are lowered against this element's scope.
            RenderNode::Platform {
                name,
                attrs,
                state_blocks,
                env_snapshot,
                slot,
                ..
            } => {
                self.paint_platform_node(
                    frame,
                    atlas_node,
                    name,
                    attrs,
                    state_blocks,
                    env_snapshot.as_ref(),
                    *slot,
                    parent_rect,
                    scroll_shift,
                    cull_clip,
                    inherited_opacity,
                    inherited_transform,
                );
            }
            // RFC-0039: hand the view its rect and let it draw. Props are
            // re-evaluated every tick through the same `eval_*` chokepoints an
            // intrinsic's are, so a native view animates and reacts for free
            // (RFC-0010), and the view itself never learns that a value came
            // from a signal.
            RenderNode::Native {
                name,
                attrs,
                state_blocks,
                action,
                env_snapshot,
                slot,
                ..
            } => {
                if let Ok(Some(rect)) = self.atlas.resolved_rect(atlas_node) {
                    let elem_idx = self.atlas.node_index(atlas_node);
                    let state = elem_idx
                        .map_or_else(crate::interp::events::StyleState::empty, |i| {
                            self.element_style_state(i)
                        })
                        .union(self.prop_style_state(attrs, None, ""))
                        .union(self.motion_state(None, state_blocks));
                    let paint_attrs =
                        resolve_state_attrs(attrs, state_blocks, state, &self.elem_states, &|c| {
                            viewport_holds(c, self.viewport, &self.theme)
                        });
                    let paint_attrs = paint_attrs.as_ref();

                    // RFC-0019 §2: prop expressions resolve against the scope
                    // the element was written in.
                    let env_base = self.env.len();
                    self.env.restore(env_snapshot.as_ref());
                    self.apply_native_props(name.as_str(), *slot, paint_attrs);
                    let view_rect = crate::interp::intrinsics::Rect::new(
                        rect.x,
                        rect.y,
                        rect.width,
                        rect.height,
                    );
                    let mut raised = Vec::new();
                    if let Some(entry) = self.native_views.get_mut(*slot).and_then(Option::as_mut) {
                        if entry.wake_slot.take_dirty() {
                            self.wake_state.last_tick_woken = true;
                        }
                        if self.surfaces.is_some() {
                            self.rendered_native_slots.push(*slot);
                        }
                        // What is scrolled, moved or scaled round a view takes
                        // it along, as it does an `Image`. What it draws can't
                        // be turned.
                        let drawn_at = inherited_transform.apply_point([rect.x, rect.y]);
                        let outcome = frame.render_native_in(
                            entry.id,
                            entry.view.as_mut(),
                            byard_core::render::Layout::new([
                                drawn_at[0],
                                drawn_at[1],
                                rect.width * inherited_transform.scale[0],
                                rect.height * inherited_transform.scale[1],
                            ]),
                            byard_core::render::NativeHost {
                                measurer: Some(&*self.text_measurer),
                                focused: elem_idx.is_some_and(|idx| self.router.is_focused(idx)),
                                scale: super::surfaces::sharpest(&self.screens),
                                dark: self.theme.active_dark,
                                reduced_motion: self.reduced_motion,
                            },
                        );
                        raised = std::mem::take(&mut entry.raised);
                        raised.extend(outcome.raised);
                        if outcome.repaint {
                            self.any_active = true;
                            // The view is animating from state the engine
                            // cannot see, so it says so once per frame rather
                            // than holding a subscription open (RFC-0032).
                            frame.request_full_redraw();
                        }
                        // RFC-0069 §10c: the view's caret, in its own pixels,
                        // becomes the IME's place for this frame. The last
                        // view to ask wins, as the last text field's caret
                        // does, and there is one focus: a view that is not
                        // focused does not move the IME of the one that is.
                        if let Some(area) = outcome.ime_area {
                            if elem_idx.is_some_and(|idx| self.router.is_focused(idx)) {
                                frame.set_text_input(byard_core::frame::TextInputState {
                                    caret: byard_core::frame::Rect::new(
                                        drawn_at[0] + area[0],
                                        drawn_at[1] + area[1],
                                        area[2],
                                        area[3],
                                    ),
                                    secret: false,
                                });
                            }
                        }
                        // Whose calls these are is known here and nowhere
                        // else: a view is handed a context, never an identity
                        // (RFC-0039).
                        if !outcome.calls.is_empty() {
                            self.native_call_owners.push((*slot, outcome.calls));
                        }
                        if let Some(icon) = outcome.cursor
                            && let Some(kept) = self.native_cursors.get_mut(*slot)
                        {
                            *kept = Some(icon);
                        }
                    }

                    // After it drew, which may have said another cursor.
                    let native_cursor = self.native_cursors.get(*slot).copied().flatten();
                    let through = paint_attrs.iter().any(|a| a.name.as_str() == "interactive")
                        && self.eval_bool_prop(paint_attrs, "interactive") == Some(false);
                    if through {
                        self.router.enter_pass_through();
                    }
                    self.register_element_cursor(
                        name.as_str(),
                        paint_attrs,
                        elem_idx,
                        view_rect,
                        scroll_shift,
                        cull_clip,
                        native_cursor,
                    );
                    if through {
                        self.router.leave_pass_through();
                    }
                    self.env.truncate(env_base);
                    if !raised.is_empty() {
                        self.env.restore(env_snapshot.as_ref());
                        self.queue_raised(attrs, raised);
                        self.env.truncate(env_base);
                    }

                    // Events: the view's rect, under the same hit-rect rules an
                    // intrinsic follows (RFC-0003 E8 inflation included), and
                    // recorded so `dispatch_events` can offer it the raw event
                    // its `on_event` expects.
                    let hit_rect = scrolled_hit_rect(
                        crate::interp::intrinsics::inflate_hit_rect(view_rect, parent_rect),
                        scroll_shift,
                        self.hit_clip_rect(cull_clip),
                    );
                    self.note_hit_bounds(elem_idx, view_rect, scroll_shift, cull_clip);
                    self.native_targets.push(NativeTarget {
                        slot: *slot,
                        elem: elem_idx,
                        rect: hit_rect,
                        own: shifted_rect(view_rect, scroll_shift),
                        frame: self.router.current_frame(),
                        clip: self.router.current_clip(),
                        drawn_at: self.router.handler_count(),
                    });
                    if self.access.on {
                        self.access_native(
                            frame,
                            name.as_str(),
                            attrs,
                            elem_idx,
                            view_rect,
                            &inherited_transform,
                            *slot,
                        );
                    }
                    if let Some(idx) = elem_idx {
                        if state_blocks.iter().any(|sb| {
                            sb.states.iter().any(|st| {
                                matches!(st, StyleStateKind::Hover | StyleStateKind::Pressed)
                            })
                        }) {
                            self.router.track_region(idx, hit_rect);
                        }
                    }
                    // RFC-0069 §10c: a focusable native view joins the Tab
                    // order and a click's focus target exactly as a built-in
                    // control does, so `focus_within` on its ancestors follows
                    // from the one router state. A view that is not focusable
                    // can still ask for focus sugar through its attributes.
                    if let Some(idx) = elem_idx {
                        let declared = self.declared_role(attrs);
                        if self
                            .native_views
                            .get(*slot)
                            .and_then(Option::as_ref)
                            .is_some_and(|entry| entry.view.focusable())
                        {
                            let sig = self.focus_signal(attrs);
                            self.router.focusable(idx, hit_rect, sig);
                        } else {
                            self.register_focusable_as(attrs, hit_rect, Some(idx), declared);
                        }
                        self.register_focus_extras(attrs, paint_attrs, idx, atlas_node, declared);
                    }
                    let has_events = attrs
                        .iter()
                        .any(|a| matches!(a.kind, AttrKind::Event { .. }))
                        || action.is_some();
                    if has_events {
                        let env_base = self.env.len();
                        self.env.restore(env_snapshot.as_ref());
                        self.register_event_attrs(
                            attrs,
                            hit_rect,
                            shifted_rect(view_rect, scroll_shift),
                            elem_idx,
                        );
                        if let Some(action_expr) = action {
                            if let (Ok(closure), Some(idx)) =
                                (self.lower_action(action_expr, None), elem_idx)
                            {
                                self.router.on(
                                    idx,
                                    hit_rect,
                                    crate::interp::events::EventKind::Tap,
                                    closure,
                                );
                            }
                        }
                        self.env.truncate(env_base);
                    }
                }
            }
            RenderNode::Vector {
                attrs,
                src,
                env_snapshot,
                ..
            } => {
                let env_base = self.env.len();
                self.env.restore(env_snapshot.as_ref());
                if let Ok(Some(rect)) = self.atlas.resolved_rect(atlas_node) {
                    if self.access.on {
                        let elem = self.atlas.node_index(atlas_node);
                        self.access_image(
                            frame,
                            attrs,
                            elem,
                            crate::interp::intrinsics::Rect::new(
                                rect.x,
                                rect.y,
                                rect.width,
                                rect.height,
                            ),
                            &inherited_transform,
                            false,
                        );
                    }
                    let handle = self
                        .binding_value(*src)
                        .and_then(|v| if let Value::Str(s) = v { Some(s) } else { None })
                        .unwrap_or_default();
                    let base_rgb = super::intrinsics::color_rgba_auto(
                        self.eval_color_prop(attrs, "color")
                            .unwrap_or(self.theme.on_surface()),
                    );
                    let opacity = inherited_opacity * self.eval_opacity(attrs);

                    // Cache hit: a resident glyph, tinted and opacity-applied.
                    // Cache miss: a zero-opacity placeholder so the frame ships
                    // without stalling (the render thread never blocks on
                    // generation); the dispatch itself happened
                    // inside `lookup_or_dispatch`.
                    let (uv_rect, layer, px_range, alpha) =
                        match self.vector_jit.lookup_or_dispatch(&handle) {
                            Some(glyph) => (
                                glyph.uv_rect,
                                glyph.layer,
                                glyph.px_range,
                                base_rgb[3] * opacity,
                            ),
                            None => (
                                byard_core::frame::Rect::new(0.0, 0.0, 0.0, 0.0),
                                0,
                                super::intrinsics::VECTOR_DEFAULT_PX_RANGE,
                                0.0,
                            ),
                        };
                    let rgb = [base_rgb[0], base_rgb[1], base_rgb[2], alpha];

                    // It goes where its ancestors' transform puts it, as a
                    // picture does: a menu is moved to its anchor, and a card
                    // that slides takes its icons along. A rotation is its
                    // group's, which turns the whole picture.
                    let at = inherited_transform.apply_point([rect.x, rect.y]);
                    frame.push_vector(byard_core::frame::VectorInstance::new(
                        byard_core::frame::Rect::new(
                            at[0],
                            at[1],
                            rect.width * inherited_transform.scale[0],
                            rect.height * inherited_transform.scale[1],
                        ),
                        uv_rect,
                        rgb,
                        px_range,
                        layer,
                    ));
                    let vec_rect = crate::interp::intrinsics::Rect::new(
                        rect.x,
                        rect.y,
                        rect.width,
                        rect.height,
                    );
                    let through = attrs.iter().any(|a| a.name.as_str() == "interactive")
                        && self.eval_bool_prop(attrs, "interactive") == Some(false);
                    if through {
                        self.router.enter_pass_through();
                    }
                    self.register_element_cursor(
                        "VectorIcon",
                        attrs,
                        self.atlas.node_index(atlas_node),
                        vec_rect,
                        scroll_shift,
                        cull_clip,
                        None,
                    );
                    if through {
                        self.router.leave_pass_through();
                    }
                }
                self.env.truncate(env_base);
            }
            // RFC-0020: the `Canvas` drawing surface. Shape parameters are
            // re-evaluated every tick through `eval_pure`, so a reactive or
            // `with`-animated `sweep`/`dash_offset`/color animates with zero
            // extra plumbing (RFC-0010's single evaluation chokepoint).
            RenderNode::Canvas {
                attrs,
                state_blocks,
                shapes,
                action,
                env_snapshot,
                ..
            } => {
                if let Ok(Some(rect)) = self.atlas.resolved_rect(atlas_node) {
                    let elem_idx = self.atlas.node_index(atlas_node);
                    // RFC-0016: overlay active `on <state>` blocks before
                    // reading paint properties. RFC-0024: fold in universal states.
                    let state = elem_idx
                        .map_or_else(crate::interp::events::StyleState::empty, |i| {
                            self.element_style_state(i)
                        })
                        .union(self.prop_style_state(attrs, None, ""))
                        .union(self.motion_state(None, state_blocks));
                    let paint_attrs =
                        resolve_state_attrs(attrs, state_blocks, state, &self.elem_states, &|c| {
                            viewport_holds(c, self.viewport, &self.theme)
                        });
                    let paint_attrs = paint_attrs.as_ref();

                    // RFC-0019 §2: restore the instance environment so shape
                    // parameter expressions and event actions resolve against
                    // the scope the canvas was instantiated in.
                    let env_base = self.env.len();
                    self.env.restore(env_snapshot.as_ref());

                    let opacity = inherited_opacity * self.eval_opacity(paint_attrs);
                    let canvas_rect = crate::interp::intrinsics::Rect::new(
                        rect.x,
                        rect.y,
                        rect.width,
                        rect.height,
                    );
                    let through = paint_attrs.iter().any(|a| a.name.as_str() == "interactive")
                        && self.eval_bool_prop(paint_attrs, "interactive") == Some(false);
                    if through {
                        self.router.enter_pass_through();
                    }
                    self.register_element_cursor(
                        "Canvas",
                        paint_attrs,
                        elem_idx,
                        canvas_rect,
                        scroll_shift,
                        cull_clip,
                        None,
                    );
                    if through {
                        self.router.leave_pass_through();
                    }

                    if self.access.on {
                        self.access_image(
                            frame,
                            attrs,
                            elem_idx,
                            canvas_rect,
                            &inherited_transform,
                            true,
                        );
                    }

                    // Background fill: a plain solid behind every shape.
                    if let Some(bg) = self.eval_color_prop(paint_attrs, "bg") {
                        push_fill(
                            frame,
                            byard_core::BoxInstance {
                                rect: [rect.x, rect.y, rect.width, rect.height],
                                color: dim_alpha(super::intrinsics::color_rgba_auto(bg), opacity),
                                radii: [0.0; 4],
                                transform: inherited_transform,
                                smooth: 0.0,
                            },
                        );
                    }

                    // Shape commands, in declaration order (painter's order,
                    // each `push_canvas_shape` advances the global emission
                    // depth, RFC-0011). A `Canvas` that declares a combine mode
                    // (RFC-0031 §S4) collects them into one group instead, and
                    // pushes its head once at the end.
                    let combine = self.resolve_group_mode(paint_attrs);
                    let mut sink = combine.map(|(mode, _)| ShapeGroupSink {
                        morph_paths: (mode == byard_core::frame::GROUP_MORPH).then(Vec::new),
                        ..ShapeGroupSink::default()
                    });
                    self.emit_canvas_items(
                        shapes,
                        canvas_rect,
                        opacity,
                        inherited_transform,
                        frame.cursor(),
                        sink.as_mut(),
                        frame,
                    );
                    if let (Some((mode, param)), Some(mut sink)) = (combine, sink) {
                        if let Some(paths) = sink.morph_paths.take() {
                            let resample = paint_attrs
                                .iter()
                                .find(|a| a.name.as_str() == "morph_mode")
                                .and_then(|a| match &a.kind {
                                    AttrKind::Prop { value } => Self::enum_token(value),
                                    _ => None,
                                })
                                == Some("resample");
                            self.push_morph_paths(
                                &paths,
                                param,
                                resample,
                                opacity,
                                super::canvas::from_corner(inherited_transform, canvas_rect),
                                frame,
                            );
                        }
                        self.push_shape_group(
                            mode,
                            param,
                            sink,
                            opacity,
                            inherited_transform,
                            attr_span(attrs),
                            frame,
                        );
                    }

                    // Events: the canvas rect only, individual shapes are not
                    // hit-testable (RFC-0020 resolved question). Shifted to
                    // the on-screen position like every hit rect (RFC-0005).
                    let hit_rect = scrolled_hit_rect(
                        crate::interp::intrinsics::inflate_hit_rect(canvas_rect, parent_rect),
                        scroll_shift,
                        self.hit_clip_rect(cull_clip),
                    );
                    self.note_hit_bounds(elem_idx, canvas_rect, scroll_shift, cull_clip);
                    // RFC-0016: an `on hover`/`on pressed` block with no handler
                    // still needs pointer tracking, mirroring the Box path.
                    if let Some(idx) = elem_idx {
                        if state_blocks.iter().any(|sb| {
                            sb.states.iter().any(|s| {
                                matches!(s, StyleStateKind::Hover | StyleStateKind::Pressed)
                            })
                        }) {
                            self.router.track_region(idx, hit_rect);
                        }
                    }
                    let has_events = attrs
                        .iter()
                        .any(|a| matches!(a.kind, AttrKind::Event { .. }))
                        || action.is_some();
                    if has_events {
                        self.register_event_attrs(
                            attrs,
                            hit_rect,
                            shifted_rect(canvas_rect, scroll_shift),
                            elem_idx,
                        );
                        if let Some(action_expr) = action {
                            if let Ok(closure) = self.lower_action(action_expr, None) {
                                if let Some(idx) = elem_idx {
                                    self.router.on(
                                        idx,
                                        hit_rect,
                                        crate::interp::events::EventKind::Tap,
                                        closure,
                                    );
                                }
                            }
                        }
                    }
                    self.env.truncate(env_base);
                }
            }
        }
    }

    /// RFC-0059: draws an element's `overlay` and its `outline`, in that order,
    /// after its fill and backdrop pane and before its ripple and children.
    ///
    /// The overlay is a decorated quad over the element's own shape (rect, radii,
    /// corner profile, transform and opacity), so it rounds with `radius` and
    /// moves with the element; a colour with no alpha, and a ramp whose stops
    /// have none, draw nothing. The outline is a ring stroked on the inside edge
    /// of the rect grown by `offset + width`, with every round corner grown by
    /// the same amount, so it sits outside the shape, follows `radius` as it
    /// animates, and is not part of layout. An element that writes neither costs
    /// two attribute scans.
    #[allow(clippy::too_many_arguments)]
    fn emit_overlay_and_outline(
        &mut self,
        attrs: &[Attr],
        rect: crate::interp::intrinsics::Rect,
        radii: [f32; 4],
        smooth: f32,
        transform: byard_core::frame::Transform,
        opacity: f32,
        frame: &mut byard_core::frame::RenderFrame,
    ) {
        let writes = |name: &str| attrs.iter().any(|a| a.name.as_str() == name);
        if writes("overlay") {
            if let Some((tint, ramp)) = self.resolve_overlay(attrs) {
                frame.push_decorated(byard_core::frame::DecoratedBox {
                    base: byard_core::BoxInstance {
                        rect: [rect.x, rect.y, rect.w, rect.h],
                        color: tint,
                        radii,
                        transform,
                        smooth,
                    },
                    opacity,
                    gradient: ramp,
                    dirty: true,
                    ..Default::default()
                });
            }
        }
        if writes("outline") {
            let Some(color) = self.eval_color_prop(attrs, "outline") else {
                return;
            };
            // The width and the offset are read whether or not the ring is
            // visible, so a `with` on them keeps its place while the colour
            // fades in.
            #[allow(clippy::cast_possible_truncation)]
            let (width, offset) = (
                self.eval_float_prop(attrs, "outline_width")
                    .map_or(2.0, |v| v as f32),
                self.eval_float_prop(attrs, "outline_offset")
                    .map_or(0.0, |v| v as f32),
            );
            let rgba = super::intrinsics::color_rgba_auto(color);
            let grow = offset + width;
            let (w, h) = (rect.w + 2.0 * grow, rect.h + 2.0 * grow);
            if rgba[3] <= 0.0 || width <= 0.0 || w <= 0.0 || h <= 0.0 {
                return;
            }
            frame.push_decorated(byard_core::frame::DecoratedBox {
                base: byard_core::BoxInstance {
                    rect: [rect.x - grow, rect.y - grow, w, h],
                    color: [0.0; 4],
                    radii: radii.map(|r| if r > 0.0 { (r + grow).max(0.0) } else { 0.0 }),
                    transform,
                    smooth,
                },
                border_width: width,
                border_color: rgba,
                opacity,
                dirty: true,
                ..Default::default()
            });
        }
    }

    /// The `overlay` an element writes: the tint it paints, or the ramp it paints
    /// in its place. `None` when it paints nothing (no alpha anywhere).
    ///
    /// A tuple is a gradient and is read by the one parser `gradient:` uses,
    /// through a `?:` and a `with` on the whole ramp; anything else is a colour,
    /// read where every colour is, so `with`, keyframes and `.alpha(x with …)`
    /// work on it.
    fn resolve_overlay(
        &mut self,
        attrs: &[Attr],
    ) -> Option<([f32; 4], Option<byard_core::frame::Gradient>)> {
        let value = attrs.iter().find_map(|a| match (&a.name, &a.kind) {
            (n, AttrKind::Prop { value }) if n.as_str() == "overlay" => Some(value),
            _ => None,
        })?;
        let mut leaf = value;
        while let Expr::Animated { value: inner, .. } = leaf {
            leaf = inner;
        }
        let leaf = self.pick_gradient_leaf(leaf);
        if matches!(leaf, Expr::Tuple(..)) {
            let ramp = self.resolve_gradient_expr(value, 0.0)?;
            let visible = ramp.stops.is_visible();
            return visible.then_some(([0.0; 4], Some(ramp)));
        }
        let packed = self.eval_color_expr(value)?;
        let rgba = super::intrinsics::color_rgba_auto(packed);
        (rgba[3] > 0.0).then_some((rgba, None))
    }

    /// Emits the RFC-0023 §2 backdrop-blur pane for one element, called from
    /// the `Box` paint arm right after the background push, the RFC-0023 §4
    /// compositing slot (background → blur → tint → ripple → children): the
    /// pane samples everything already emitted, its own background included.
    ///
    /// `blur` (clamped to [`byard_core::frame::BLUR_MAX_RADIUS`]) enables the
    /// pane; both it and `backdrop_tint` resolve through the RFC-0010
    /// animation chokepoints, so `blur: 0 with anim.spring()` +
    /// `on hover { blur: 16 }` animates the glass for free. A tint *without*
    /// blur needs no barrier or off-screen work at all, it lowers to a plain
    /// translucent fill over the content behind, which is the identical
    /// composite at zero cost.
    #[allow(clippy::too_many_arguments)]
    fn emit_backdrop(
        &mut self,
        attrs: &[Attr],
        rect: crate::interp::intrinsics::Rect,
        radii: [f32; 4],
        smooth: f32,
        transform: byard_core::frame::Transform,
        opacity: f32,
        frame: &mut byard_core::frame::RenderFrame,
    ) {
        use byard_core::frame::{
            BLUR_MAX_RADIUS, BLUR_QUALITY_AUTO, BLUR_QUALITY_HIGH, BLUR_QUALITY_LOW,
            BackdropInstance,
        };

        let blur = self
            .eval_float_prop(attrs, "blur")
            .map_or(0.0, |v| (v as f32).clamp(0.0, BLUR_MAX_RADIUS));
        let refract = self
            .eval_float_prop(attrs, "refract")
            .map_or(0.0, |v| (v as f32).max(0.0));
        let tint = self.eval_color_prop(attrs, "backdrop_tint");
        // Alpha auto-detect (lexer tag or magnitude, RFC-0011): a tint is
        // translucent by nature, `0x00FFFFFF` included.
        let tint_rgba = tint.map_or([0.0; 4], super::intrinsics::color_rgba_auto);

        if blur <= 0.0 && refract <= 0.0 {
            // Tint-only: a translucent wash over the (unblurred) content
            // behind, a plain alpha-blended fill composites identically.
            if tint_rgba[3] > 0.0 {
                frame.push_decorated(byard_core::frame::DecoratedBox {
                    base: byard_core::BoxInstance {
                        rect: [rect.x, rect.y, rect.w, rect.h],
                        color: tint_rgba,
                        radii,
                        transform,
                        smooth,
                    },
                    opacity,
                    dirty: true,
                    ..Default::default()
                });
            }
            return;
        }

        // The boost makes up for what a blur washes out, and clear glass washes
        // nothing out.
        let usual = if blur > 0.0 {
            BLUR_DEFAULT_SATURATION
        } else {
            1.0
        };
        let saturation = self
            .eval_float_prop(attrs, "blur_saturation")
            .map_or(usual, |v| (v as f32).max(0.0));
        let quality = attrs
            .iter()
            .find(|a| a.name.as_str() == "blur_quality")
            .and_then(|a| match &a.kind {
                AttrKind::Prop { value } => Self::enum_token(value),
                _ => None,
            })
            .map_or(BLUR_QUALITY_AUTO, |token| match token {
                "high" => BLUR_QUALITY_HIGH,
                "low" => BLUR_QUALITY_LOW,
                _ => BLUR_QUALITY_AUTO,
            });

        frame.push_backdrop(BackdropInstance {
            rect: [rect.x, rect.y, rect.w, rect.h],
            radii,
            smooth,
            blur,
            refract,
            tint: tint_rgba,
            saturation,
            quality,
            opacity,
            transform,
            depth: 0.0, // stamped by `push_backdrop`
        });
    }

    /// Spawns and emits the RFC-0023 ripple ink for one element, called from
    /// the `Box` paint arm between the background push and the child walk,
    /// which is exactly the RFC's compositing slot (background → ripple →
    /// children), resolved by the emission-order draw depth.
    ///
    /// Enabled by a `ripple:` colour on the element. A ripple *spawns* on the
    /// rising edge of a press gesture while the resolved `ripple_active` is
    /// true (typically flipped by `on pressed { ripple_active: true }`), at the
    /// pointer-down point; the gesture's press timestamp is the spawn latch, so
    /// a hold spawns once while each rapid tap spawns its own (their ink
    /// pools in the pipeline where the circles overlap).
    /// Colour/duration/radius snapshot at spawn;
    /// the element rect, clip radii, transform, and opacity are re-read each
    /// frame so ink tracks a moving element. Expansion is an ease-out ramp and
    /// fade a linear one, both sampled through the shared [`Motion`] closed
    /// forms (RFC-0010 as landed).
    ///
    /// [`Motion`]: byard_core::frame::Motion
    #[allow(clippy::too_many_arguments)]
    fn emit_ripples(
        &mut self,
        attrs: &[Attr],
        elem_idx: Option<u32>,
        rect: crate::interp::intrinsics::Rect,
        radii: [f32; 4],
        smooth: f32,
        transform: byard_core::frame::Transform,
        opacity: f32,
        // Accumulated scroll displacement (RFC-0005): the press position is
        // in screen space while `rect` is layout space, so the tap point maps
        // back through the shift.
        scroll_shift: (f32, f32),
        frame: &mut byard_core::frame::RenderFrame,
    ) {
        use byard_core::frame::{BoxInstance, RippleMotion};

        let Some(color) = self.eval_color_prop(attrs, "ripple") else {
            return;
        };
        let Some(elem) = elem_idx else {
            return;
        };

        // Spawn on a fresh press gesture. Gated on an advancing clock, without
        // one a ripple could never expand, fade, or retire (mirrors
        // `eval_animated`'s inert-host rule).
        if self.moves() && self.eval_bool_prop(attrs, "ripple_active") == Some(true) {
            if let Some((pos, press_ms)) = self.router.press_gesture(elem) {
                if self.ripple_spawned != Some((elem, press_ms)) {
                    self.ripple_spawned = Some((elem, press_ms));
                    let duration_ms = self
                        .eval_float_prop(attrs, "ripple_duration")
                        .map_or(RIPPLE_DEFAULT_DURATION_MS, |v| v as f32)
                        .max(1.0);
                    let max_radius = self
                        .eval_float_prop(attrs, "ripple_radius")
                        .map(|v| v as f32);
                    self.ripples.push(ActiveRipple {
                        elem,
                        ink: RippleMotion {
                            center_rel: [
                                (pos.0 - scroll_shift.0 - rect.x).clamp(0.0, rect.w),
                                (pos.1 - scroll_shift.1 - rect.y).clamp(0.0, rect.h),
                            ],
                            // Alpha auto-detect (lexer tag or magnitude), ripple
                            // ink is typically translucent.
                            color: super::intrinsics::color_rgba_auto(color),
                            start_ms: self.now_ms,
                            duration_ms,
                            max_radius,
                        },
                    });
                }
            }
        }

        // Emit every live ripple owned by this element; `any_active` is set
        // after the loop so the iteration's borrow of `self.ripples` never
        // overlaps the mutation.
        let now = self.now_ms;
        let mut emitted_any = false;
        for r in &self.ripples {
            if r.elem != elem {
                continue;
            }
            let base = BoxInstance {
                rect: [rect.x, rect.y, rect.w, rect.h],
                color: [0.0; 4],
                radii,
                smooth,
                transform,
            };
            frame.push_ripple(r.ink.sample(now, base, opacity));
            emitted_any = true;
        }
        if emitted_any {
            self.any_active = true;
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn paint_platform_node(
        &mut self,
        frame: &mut byard_core::frame::RenderFrame,
        atlas_node: byard_core::atlas::layout::AtlasNodeId,
        name: &Symbol,
        attrs: &[Attr],
        state_blocks: &[crate::parser::ast::StateBlock],
        env_snapshot: Option<&Captured>,
        slot: usize,
        parent_rect: crate::interp::intrinsics::Rect,
        scroll_shift: (f32, f32),
        cull_clip: Option<byard_core::frame::Rect>,
        inherited_opacity: f32,
        inherited_transform: byard_core::frame::Transform,
    ) {
        let Ok(Some(rect)) = self.atlas.resolved_rect(atlas_node) else {
            return;
        };
        let elem_idx = self.atlas.node_index(atlas_node);
        let state = elem_idx
            .map_or_else(crate::interp::events::StyleState::empty, |i| {
                self.element_style_state(i)
            })
            .union(self.prop_style_state(attrs, None, ""))
            .union(self.motion_state(None, state_blocks));
        let paint_attrs =
            resolve_state_attrs(attrs, state_blocks, state, &self.elem_states, &|c| {
                viewport_holds(c, self.viewport, &self.theme)
            });
        let paint_attrs = paint_attrs.as_ref();
        let env_base = self.env.len();
        self.env.restore(env_snapshot);
        self.apply_platform_props(name.as_str(), slot, paint_attrs);
        let view_rect =
            crate::interp::intrinsics::Rect::new(rect.x, rect.y, rect.width, rect.height);
        let opacity = inherited_opacity * self.eval_opacity(paint_attrs);
        let own = self.resolve_transform(paint_attrs, view_rect);
        let transform = inherited_transform.compose(&own);
        // Events: the same hit-rect rules an intrinsic follows, so a standard
        // pointer handler on a platform view works as it does on any element
        // (RFC-0003 E8 inflation included).
        let hit_rect = scrolled_hit_rect(
            crate::interp::intrinsics::inflate_hit_rect(view_rect, parent_rect),
            scroll_shift,
            self.hit_clip_rect(cull_clip),
        );
        self.paint_platform_view(
            frame,
            slot,
            name.as_str(),
            paint_attrs,
            view_rect,
            hit_rect,
            elem_idx,
            opacity,
            transform,
        );
        let hit_rect = scrolled_hit_rect(
            crate::interp::intrinsics::inflate_hit_rect(view_rect, parent_rect),
            scroll_shift,
            self.hit_clip_rect(cull_clip),
        );
        self.note_hit_bounds(elem_idx, view_rect, scroll_shift, cull_clip);
        // RFC-0069 §7: a platform view is one stop in the Tab order, at its
        // place in the tree, and a press on it focuses it like a press on a
        // button. Its element index is kept so the OS focus it reports can be
        // matched back.
        if let Some(idx) = elem_idx {
            if let Some(entry) = self
                .platform
                .as_mut()
                .and_then(|p| p.views.get_mut(slot))
                .and_then(Option::as_mut)
            {
                entry.elem = Some(idx);
            }
            let sig = self.focus_signal(paint_attrs);
            self.router.focusable(idx, hit_rect, sig);
            self.register_focus_extras(attrs, paint_attrs, idx, atlas_node, None);
        }
        let has_events = attrs
            .iter()
            .any(|a| matches!(a.kind, AttrKind::Event { .. }));
        if has_events {
            self.register_event_attrs(
                attrs,
                hit_rect,
                shifted_rect(view_rect, scroll_shift),
                elem_idx,
            );
        }
        if let Some(idx) = elem_idx
            && state_blocks.iter().any(|sb| {
                sb.states
                    .iter()
                    .any(|st| matches!(st, StyleStateKind::Hover | StyleStateKind::Pressed))
            })
        {
            self.router.track_region(idx, hit_rect);
        }
        self.env.truncate(env_base);
    }
}

/// What is painted of an element itself, before what is in it: its shadows, its
/// fill and its border.
struct Surface<'a> {
    /// The box, in the colour of its fill.
    base: byard_core::BoxInstance,
    /// Whether it has a colour, and not only a border or a gradient.
    filled: bool,
    /// Whether what is behind it shows through.
    translucent: bool,
    gradient: Option<byard_core::frame::Gradient>,
    shadows: &'a [byard_core::frame::Shadow],
    border: Option<[f32; 4]>,
    border_width: f32,
    border_gap: [f32; 2],
    opacity: f32,
}

impl Surface<'_> {
    fn push(self, frame: &mut byard_core::frame::RenderFrame) {
        let Self {
            base,
            filled,
            translucent,
            gradient,
            shadows,
            border,
            border_width,
            border_gap,
            opacity,
        } = self;
        // Cast the shadows first so they sit *beneath* the fill. Reversed:
        // first-listed is pushed last → nearest z → on top of later shadows
        // (CSS box-shadow order), all still behind the surface pushed after
        // them.
        for shadow in shadows.iter().rev() {
            frame.push_decorated(shadow.cast(base, opacity));
        }
        let edge = byard_core::frame::DecoratedBox {
            base,
            border_width,
            border_color: border.unwrap_or_default(),
            border_gap,
            opacity,
            gradient,
            // Re-walked and re-emitted every tick; mirror Text's always-dirty
            // lowering.
            dirty: true,
            ..Default::default()
        };
        if translucent || gradient.is_some() || !filled {
            // A translucent or gradient-filled box blends its fill as one unit
            // on the decorated pipeline; keep it whole.
            frame.push_decorated(edge);
            return;
        }
        // An opaque fill goes on the SolidBox pass so it stays *behind* this
        // container's children: they also paint as solids, pushed after it, and
        // the decorated pass runs after every solid.
        frame.push_instance(base);
        if border.is_some() {
            // The border is a decorated overlay whose interior is transparent:
            // it only strokes the edge, so it never hides the children drawn
            // beneath it.
            frame.push_decorated(byard_core::frame::DecoratedBox {
                base: byard_core::BoxInstance {
                    color: [0.0; 4],
                    ..base
                },
                opacity: 1.0,
                ..edge
            });
        }
    }
}

/// Whether an element in an `input: content` view is one of the things the view
/// holds, and not only how they are laid out: it draws something of its own,
/// listens to something, or is more than a container.
fn is_a_piece(name: &str, attrs: &[Attr]) -> bool {
    match name {
        "Box" | "Column" | "Row" | "Grid" | "Stack" | "ZStack" | "Clip" => attrs.iter().any(|a| {
            matches!(a.kind, AttrKind::Event { .. })
                || crate::interp::intrinsics::draws_itself(a.name.as_str())
        }),
        // One that takes the pointer where its own pieces are is none.
        "ScrollView" => Interpreter::enum_prop(attrs, "input") != Some("content"),
        _ => true,
    }
}

/// Whether a box named `name` draws nothing but the one element inside it.
fn draws_one_element(name: &str, attrs: &[Attr], children: &[RenderNode]) -> bool {
    matches!(name, "Box" | "Row" | "Column" | "Stack" | "ZStack")
        && matches!(
            children,
            [RenderNode::Box { .. }
                | RenderNode::Text { .. }
                | RenderNode::Image { .. }
                | RenderNode::Vector { .. }
                | RenderNode::Canvas { .. }]
        )
        && !attrs
            .iter()
            .any(|a| crate::interp::intrinsics::draws_itself(a.name.as_str()))
}

/// The name a painted node is warned about under (RFC-0069 §6), or `None` for
/// the nodes that draw nothing or are the platform view itself.
/// Whether an element is laid out over the one before it, by more than rounding.
fn laid_over(
    previous: Option<byard_core::frame::Rect>,
    place: Option<byard_core::frame::Rect>,
) -> bool {
    let (Some(a), Some(b)) = (previous, place) else {
        return false;
    };
    let meet = |a: f32, a_len: f32, b: f32, b_len: f32| (a + a_len).min(b + b_len) - a.max(b) > 0.5;
    meet(a.x, a.width, b.x, b.width) && meet(a.y, a.height, b.y, b.height)
}

fn painted_name(node: &RenderNode) -> Option<&str> {
    match node {
        RenderNode::Box { name, .. } | RenderNode::Native { name, .. } => Some(name.as_str()),
        RenderNode::Text { .. } => Some("Text"),
        RenderNode::Image { .. } => Some("Image"),
        // A platform view is what the others are warned about being under, an
        // overlay is the one element allowed above it, and the rest draw
        // nothing of their own.
        _ => None,
    }
}

/// Whether two logical rects share any area.
fn rects_overlap(a: crate::interp::intrinsics::Rect, b: crate::interp::intrinsics::Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}
