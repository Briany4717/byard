//! The interpreter's answers to an inspect server (RFC-0077 §3, §4): a
//! watched element's layout and resolved style, picking in the window, and
//! the outline drawn over what a tool points at.
//!
//! The server's requests arrive on the [`InspectChannel`] and are taken at
//! the start of the next frame, after one relaxed load says some wait. What
//! they ask for is done in the frame's own walk: a watched element's style is
//! read where the walk reaches it, its layout once the walk is done, and the
//! outline is drawn as the frame's last layer. With no request, none of this
//! runs.
//!
//! [`InspectChannel`]: byard_core::inspect::InspectChannel

use std::borrow::Cow;
use std::fmt::Write as _;

use byard_core::atlas::layout::AtlasNodeId;
use byard_core::frame::{BoxInstance, DecoratedBox, RenderFrame, TextLine};
use byard_core::inspect::{Answer, ElementDetail, FileSpan, Highlight, Request, StyleEntry, Tier};
use byard_core::platform::{EventKind, InputEvent, InputPayload};
use rustc_hash::FxHashMap;

use super::{Interpreter, RenderNode};
use crate::interp::env::Value;
use crate::parser::ast::{Attr, AttrKind, Expr, StateBlock};
use crate::symbol::Symbol;

/// The outline's colour while no theme accent can be read: Byard's blue.
const OUTLINE: [f32; 4] = [0.30, 0.45, 0.78, 1.0];
/// How opaque the outline's fill is (RFC-0077 §4: 12 %).
const FILL: f32 = 0.12;
/// The tint of a padding, and of a gap between children.
const PADDING: [f32; 4] = [0.45, 0.75, 0.40, 0.35];
const GAP: [f32; 4] = [0.85, 0.45, 0.75, 0.30];
/// The label's size and its colours.
const LABEL_SIZE: f32 = 11.0;
const LABEL_TEXT: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

/// What the server asked for, and what this frame gathered for it.
#[derive(Default)]
pub(super) struct Service {
    /// Requests taken this frame, kept for the buffer.
    requests: Vec<Request>,
    /// The elements whose layout and style are watched, by `uid`.
    pub(super) watched: Vec<u32>,
    /// What was last sent for each watched element, to send only a change.
    sent: FxHashMap<u32, ElementDetail>,
    /// The details the walk gathered this frame, with the layout node each
    /// was drawn from.
    gathered: Vec<(ElementDetail, AtlasNodeId)>,
    /// Whether pointer input goes to picking rather than to the app.
    pub(super) picking: bool,
    /// What is outlined.
    highlight: Highlight,
    /// A request changed what the window shows: one more frame is drawn.
    pub(super) repaint: bool,
}

/// The value an attribute is written with, for showing: the target of an
/// animated one (driving its animation again here would step it twice).
fn shown_expr(expr: &Expr) -> Option<&Expr> {
    match expr {
        Expr::Animated { value, .. } => Some(value),
        Expr::ControllerCall { .. } => None,
        other if crate::interp::anim::is_keyframes_call(other) => None,
        other => Some(other),
    }
}

/// A value as the inspector shows it: a colour as `#RRGGBB` (or
/// `#AARRGGBB`), anything else as it would print.
fn show_value(value: &Value, colour: bool) -> String {
    match value {
        Value::Int(n) if colour => {
            if crate::interp::intrinsics::color_has_alpha(*n) {
                format!("#{:08X}", n & 0xFFFF_FFFF)
            } else {
                format!("#{:06X}", n & 0x00FF_FFFF)
            }
        }
        Value::Unit => "none".to_owned(),
        Value::Tuple(items) => {
            // As written: `(horizontal: 12)`, `(4, 8)`.
            let mut out = String::from("(");
            for (n, (name, item)) in items.iter().enumerate() {
                if n > 0 {
                    out.push_str(", ");
                }
                if let Some(name) = name {
                    out.push_str(name.as_str());
                    out.push_str(": ");
                }
                out.push_str(&show_value(item, colour));
            }
            out.push(')');
            out
        }
        other => other.shown(),
    }
}

impl Interpreter {
    /// Takes the server's requests, if any wait, and does what they ask, then
    /// sends the state clients watch. Called at the start of a frame; costs
    /// one relaxed load and a length check when nothing waits.
    pub(super) fn inspect_serve(&mut self) {
        self.inspect.service.repaint = false;
        self.inspect_take_requests();
        self.inspect_send_state();
    }

    fn inspect_take_requests(&mut self) {
        let Some(channel) = self.inspect.channel.as_ref() else {
            return;
        };
        if !channel.has_requests() {
            return;
        }
        let _owned = super::inspect_events::tool_scope();
        let mut requests = std::mem::take(&mut self.inspect.service.requests);
        channel.take_requests(&mut requests);
        for request in requests.drain(..) {
            // A call log times each call on the pool too (RFC-0077 §5).
            if let (Request::Calls(on), Some(dispatcher)) =
                (&request, self.bridge.dispatcher.as_mut())
            {
                dispatcher.time_calls(*on);
            }
            let Some(request) = self.inspect.state.take(request) else {
                self.inspect.service.repaint = true;
                continue;
            };
            let service = &mut self.inspect.service;
            match request {
                Request::Watch(uids) => {
                    service.sent.retain(|uid, _| uids.contains(uid));
                    service.watched = uids;
                }
                Request::Highlight(highlight) => service.highlight = highlight,
                Request::Pick(on) => service.picking = on,
                // Taken by the state service above.
                Request::State(_) | Request::Write(_) | Request::More(_) | Request::Calls(_) => {}
            }
            service.repaint = true;
        }
        self.inspect.service.requests = requests;
    }

    /// While picking, the pointer and `Escape` go to the inspect server
    /// instead of the app: a move or a press over the main window is sent as
    /// where it is, and `Escape` ends picking. Everything else goes on to the
    /// app. Borrows `events` unchanged when not picking.
    pub(super) fn inspect_filter_input<'e>(
        &mut self,
        events: &'e [InputEvent],
    ) -> Cow<'e, [InputEvent]> {
        if !self.inspect.service.picking {
            return Cow::Borrowed(events);
        }
        let Some(channel) = self.inspect.channel.as_ref() else {
            return Cow::Borrowed(events);
        };
        let mut kept = Vec::with_capacity(events.len());
        for event in events {
            if event.surface != byard_core::SurfaceId::MAIN {
                kept.push(event.clone());
                continue;
            }
            match event.kind {
                EventKind::PointerMove | EventKind::PointerDown => {
                    channel.answer(Answer::Pointer {
                        x: event.pos.0,
                        y: event.pos.1,
                        press: event.kind == EventKind::PointerDown,
                    });
                }
                // The rest of a press that picked is not the app's either.
                EventKind::PointerUp => {}
                EventKind::KeyDown if matches!(&event.payload, Some(InputPayload::Key(k)) if k == "Escape") =>
                {
                    self.inspect.service.picking = false;
                    channel.answer(Answer::PickEnded);
                }
                _ => kept.push(event.clone()),
            }
        }
        Cow::Owned(kept)
    }

    /// Notes the style of `node`, drawn from `atlas_node`, if it is watched:
    /// each property that applies, with the tier that set it (RFC-0016). The
    /// walk calls this as it reaches each recorded element; its layout is
    /// added once the walk is done.
    pub(super) fn inspect_gather(
        &mut self,
        node: &RenderNode,
        uid: u32,
        span: FileSpan,
        atlas_node: AtlasNodeId,
    ) {
        if !self.inspect.service.watched.contains(&uid) {
            return;
        }
        let Some((attrs, blocks, env)) = node.inspect_attrs() else {
            self.inspect.service.gathered.push((
                ElementDetail {
                    uid,
                    ..ElementDetail::default()
                },
                atlas_node,
            ));
            return;
        };
        let env_base = self.env.len();
        for (k, v) in env {
            self.env.push(k.clone(), v.clone());
        }
        let index = self.atlas.node_index(atlas_node);
        let active = index
            .map_or(crate::interp::events::StyleState::empty(), |i| {
                self.element_style_state(i)
            })
            .union(self.prop_style_state(attrs, None, ""));
        let viewport = self.viewport;
        let matching = {
            let theme = &self.theme;
            super::states::matching_blocks(blocks, active, &self.elem_states, &|c| {
                super::states::viewport_holds(c, viewport, theme)
            })
        };
        let name = node.inspect_name();
        let mut style = Vec::new();
        for attr in attrs {
            let tier = if attr.span.start >= span.start && attr.span.end <= span.end {
                Tier::Inline
            } else {
                Tier::Style
            };
            self.note_attr(&mut style, attr, tier, None, name.as_ref());
        }
        for (_, at) in &matching {
            let Some(block) = blocks.get(*at) else {
                continue;
            };
            let states = block_name(block);
            for attr in &block.attrs {
                self.note_attr(
                    &mut style,
                    attr,
                    Tier::State,
                    Some(states.clone()),
                    name.as_ref(),
                );
            }
        }
        self.note_theme_defaults(&mut style, node);
        self.env.truncate(env_base);
        let states = active_names(active);
        self.inspect.service.gathered.push((
            ElementDetail {
                uid,
                style,
                states,
                ..ElementDetail::default()
            },
            atlas_node,
        ));
    }

    /// Adds `attr` to `style`, replacing what an earlier tier set for the
    /// same property, as the resolve does.
    fn note_attr(
        &mut self,
        style: &mut Vec<StyleEntry>,
        attr: &Attr,
        tier: Tier,
        state: Option<String>,
        element: Option<&Symbol>,
    ) {
        let AttrKind::Prop { value } = &attr.kind else {
            return;
        };
        let name = match &attr.axis {
            Some(axis) => format!("{}.{}", attr.name.as_str(), axis.as_str()),
            None => attr.name.as_str().to_owned(),
        };
        let colour = element
            .and_then(|e| crate::interp::intrinsics::lookup(e.as_str()))
            .and_then(|i| i.property_type(attr.name.as_str()))
            .is_some_and(|t| matches!(t, crate::interp::intrinsics::PropType::Color));
        let shown = shown_expr(value).map_or_else(
            || "animated".to_owned(),
            |expr| {
                let value = self.eval_pure(expr);
                show_value(&value, colour)
            },
        );
        let entry = StyleEntry {
            name,
            value: shown,
            tier,
            state,
            span: Some(self.inspect.locate(attr.span)),
        };
        match style.iter_mut().find(|e| e.name == entry.name) {
            Some(existing) => *existing = entry,
            None => style.push(entry),
        }
    }

    /// The theme's defaults a `Text` draws with when nothing above sets them.
    fn note_theme_defaults(&self, style: &mut Vec<StyleEntry>, node: &RenderNode) {
        if !matches!(node, RenderNode::Text { .. }) {
            return;
        }
        let mut default = |name: &str, value: String| {
            if !style.iter().any(|e| e.name == name) {
                style.insert(
                    0,
                    StyleEntry {
                        name: name.to_owned(),
                        value,
                        tier: Tier::Theme,
                        state: None,
                        span: None,
                    },
                );
            }
        };
        default(
            "color",
            show_value(&Value::Int(self.theme.on_surface()), true),
        );
    }

    /// Finishes this frame's details with their layout, sends what changed,
    /// and draws the outline over `frame`. Called at the end of a recorded
    /// frame, before the record is handed over.
    pub(super) fn inspect_finish(&mut self, frame: &mut RenderFrame) {
        if !self.inspect.service.gathered.is_empty() {
            let gathered = std::mem::take(&mut self.inspect.service.gathered);
            let mut gathered = gathered;
            for (mut detail, node) in gathered.drain(..) {
                if let Some(layout) = self.atlas.describe(node) {
                    detail.layout = layout;
                }
                let service = &mut self.inspect.service;
                if service.sent.get(&detail.uid) == Some(&detail) {
                    continue;
                }
                if let Some(channel) = self.inspect.channel.as_ref() {
                    channel.answer(Answer::Element(Box::new(detail.clone())));
                }
                service.sent.insert(detail.uid, detail);
            }
            self.inspect.service.gathered = gathered;
        }
        if !self.inspect.service.highlight.is_empty() {
            self.inspect_paint_highlight(frame);
        }
    }

    /// Draws the outline of every highlighted element as a layer above
    /// everything the app drew (RFC-0077 §4): a 2 px border in the accent and
    /// a 12 % fill, with a label naming the element and its size, and the
    /// first element's padding and gaps tinted when asked. Over a platform
    /// view, the layer is promoted to a child surface above it, as RFC-0069
    /// §6 promotes an overlay, so a web view never hides it.
    fn inspect_paint_highlight(&mut self, frame: &mut RenderFrame) {
        let promote = frame.has_placements();
        let mut own = promote.then(RenderFrame::new);
        let target = own.as_mut().unwrap_or(frame);
        target.begin_layer();
        let accent = super::intrinsics::color_rgba_auto(self.theme.primary());
        let outline = if accent[3] > 0.0 { accent } else { OUTLINE };
        let highlight = std::mem::take(&mut self.inspect.service.highlight);
        for (n, uid) in highlight.uids.iter().enumerate() {
            let Some(element) = self.inspect.record.elements.iter().find(|e| e.uid == *uid) else {
                continue;
            };
            let [x, y, w, h] = element.rect;
            if highlight.layout && n == 0 {
                self.paint_layout_tints(target, *uid, element.rect);
            }
            target.push_decorated(DecoratedBox {
                base: BoxInstance {
                    rect: [x, y, w, h],
                    color: [outline[0], outline[1], outline[2], FILL],
                    ..BoxInstance::default()
                },
                border_width: 2.0,
                border_color: outline,
                opacity: 1.0,
                ..DecoratedBox::default()
            });
            let kind = self
                .inspect
                .names
                .get(usize::from(element.kind))
                .map_or("?", String::as_str);
            let mut text = target.text_buffer();
            // Writing to a `String` cannot fail.
            let _ = write!(text, "{kind}  {} × {}", w.round(), h.round());
            #[allow(clippy::cast_precision_loss)]
            let label_w = text.chars().count() as f32 * LABEL_SIZE * 0.6 + 10.0;
            let label_h = LABEL_SIZE + 8.0;
            let label_y = if y >= label_h { y - label_h } else { y + h };
            target.push_instance(BoxInstance {
                rect: [x, label_y, label_w, label_h],
                color: outline,
                radii: [3.0; 4],
                ..BoxInstance::default()
            });
            target.push_text(TextLine {
                x: x + 5.0,
                y: label_y + 4.0,
                text,
                font_size: LABEL_SIZE,
                weight: 500,
                family: None,
                variations: None,
                spacing: byard_core::text::TypeSpacing::default(),
                color: LABEL_TEXT,
                align: byard_core::frame::TextAlign::Start,
                max_lines: 1,
                ellipsis: false,
                dirty: true,
            });
        }
        self.inspect.service.highlight = highlight;
        if let Some(mut own) = own {
            let rect = byard_core::frame::Rect {
                x: 0.0,
                y: 0.0,
                width: self.viewport.0,
                height: self.viewport.1,
            };
            frame.absorb_control(&mut own);
            frame.push_promoted(byard_core::render::PromotedOverlay {
                id: byard_core::render::OverlayId::new(u32::MAX),
                rect,
                modal: false,
                frame: Box::new(own),
            });
        }
    }

    /// Tints the padding of the element `uid`, drawn at `rect`, and the gaps
    /// between its children, from the layout it was given this frame.
    fn paint_layout_tints(&self, target: &mut RenderFrame, uid: u32, rect: [f32; 4]) {
        let Some(node) = self
            .elem_uids
            .iter()
            .find(|(_, u)| *u == uid)
            .and_then(|(index, _)| self.atlas.node_at(*index))
        else {
            return;
        };
        let Some(layout) = self.atlas.describe(node) else {
            return;
        };
        let [x, y, w, h] = rect;
        let [top, right, bottom, left] = layout.padding;
        let mut tint = |r: [f32; 4], color: [f32; 4]| {
            if r[2] > 0.0 && r[3] > 0.0 {
                target.push_instance(BoxInstance {
                    rect: r,
                    color,
                    ..BoxInstance::default()
                });
            }
        };
        tint([x, y, w, top], PADDING);
        tint([x, y + h - bottom, w, bottom], PADDING);
        tint([x, y + top, left, h - top - bottom], PADDING);
        tint([x + w - right, y + top, right, h - top - bottom], PADDING);
        // The gaps: what lies between one child's rect and the next one's.
        let mut children = self
            .inspect
            .record
            .elements
            .iter()
            .filter(|e| e.parent == uid)
            .map(|e| e.rect);
        let Some(mut first) = children.next() else {
            return;
        };
        for next in children {
            let (first_right, first_bottom) = (first[0] + first[2], first[1] + first[3]);
            if next[0] >= first_right {
                tint(
                    [
                        first_right,
                        y + top,
                        next[0] - first_right,
                        h - top - bottom,
                    ],
                    GAP,
                );
            } else if next[1] >= first_bottom {
                tint(
                    [
                        x + left,
                        first_bottom,
                        w - left - right,
                        next[1] - first_bottom,
                    ],
                    GAP,
                );
            }
            first = next;
        }
    }
}

/// A state block's states, as written: `hover`, `focused+hover`, or the
/// width it holds at.
fn block_name(block: &StateBlock) -> String {
    let mut names: Vec<&str> = block.states.iter().map(|k| k.as_str()).collect();
    if block.viewport.is_some() {
        names.push("width");
    }
    names.join("+")
}

/// The names of the interaction states in `active`.
fn active_names(active: crate::interp::events::StyleState) -> Vec<String> {
    use crate::interp::events::StyleState;
    [
        (StyleState::HOVER, "hover"),
        (StyleState::PRESSED, "pressed"),
        (StyleState::FOCUSED, "focused"),
        (StyleState::DISABLED, "disabled"),
        (StyleState::CHECKED, "checked"),
        (StyleState::SELECTED, "selected"),
        (StyleState::INVALID, "invalid"),
        (StyleState::INDETERMINATE, "indeterminate"),
        (StyleState::DRAGGING, "dragging"),
        (StyleState::FOCUS_VISIBLE, "focus_visible"),
        (StyleState::FOCUS_WITHIN, "focus_within"),
        (StyleState::DROP_TARGET, "drop_target"),
    ]
    .into_iter()
    .filter(|(bit, _)| active.contains(*bit))
    .map(|(_, name)| name.to_owned())
    .collect()
}

impl RenderNode {
    /// The attributes, state blocks and captured environment of a drawn node
    /// that has them.
    #[allow(clippy::type_complexity)]
    pub(super) fn inspect_attrs(&self) -> Option<(&[Attr], &[StateBlock], &[(Symbol, Value)])> {
        match self {
            Self::Box {
                attrs,
                state_blocks,
                env_snapshot,
                ..
            }
            | Self::Text {
                attrs,
                state_blocks,
                env_snapshot,
                ..
            }
            | Self::Image {
                attrs,
                state_blocks,
                env_snapshot,
                ..
            }
            | Self::Native {
                attrs,
                state_blocks,
                env_snapshot,
                ..
            }
            | Self::Platform {
                attrs,
                state_blocks,
                env_snapshot,
                ..
            }
            | Self::Canvas {
                attrs,
                state_blocks,
                env_snapshot,
                ..
            } => Some((attrs, state_blocks, env_snapshot)),
            Self::Vector {
                attrs,
                env_snapshot,
                ..
            }
            | Self::Overlay {
                attrs,
                env_snapshot,
                ..
            } => Some((attrs, &[], env_snapshot)),
            Self::Spacer { attrs, .. } => Some((attrs, &[], &[])),
            _ => None,
        }
    }

    /// The intrinsic a drawn node is, for its properties' types.
    fn inspect_name(&self) -> Option<Symbol> {
        match self {
            Self::Box { name, .. } => Some(name.clone()),
            Self::Text { .. } => Some(Symbol::intern("Text")),
            Self::Image { .. } => Some(Symbol::intern("Image")),
            Self::Canvas { .. } => Some(Symbol::intern("Canvas")),
            _ => None,
        }
    }
}
