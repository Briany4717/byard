//! The light of an element: what `light` holds at rest, how `hand_light`
//! answers the pointer, the keyboard's focus and a press, and the `aurora`,
//! the light of the whole element while something works.
//!
//! What is here reads what the element writes. How it goes over time is the
//! engine's ([`Glows`](byard_core::light::Glows)).
//!
//! Emitted right after the element's background, so it is over it and under the
//! element's children. An element that writes none of them costs one scan of
//! its attribute names, and one that writes `hand_light` alone paints nothing
//! until a hand is near.

use byard_core::frame::{RenderFrame, Transform};
use byard_core::light::{Glow, Hand, Scheme, Shine};

use super::Interpreter;
use crate::interp::events::StyleState;
use crate::interp::intrinsics::{Rect, color_rgba_auto};
use crate::parser::ast::Attr;

/// The shape a light sits on: the element's own.
#[derive(Clone, Copy)]
pub(super) struct Piece {
    pub(super) rect: Rect,
    pub(super) radii: [f32; 4],
    pub(super) smooth: f32,
    pub(super) transform: Transform,
    pub(super) opacity: f32,
}

impl Interpreter {
    /// Paints the light of one element, if it writes any.
    pub(super) fn emit_light(
        &mut self,
        attrs: &[Attr],
        uid: u32,
        elem: Option<u32>,
        piece: Piece,
        frame: &mut RenderFrame,
    ) {
        if !attrs
            .iter()
            .any(|a| matches!(a.name.as_str(), "light" | "hand_light" | "aurora"))
        {
            return;
        }
        let Rect { x, y, w, h } = piece.rect;
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let glow = self.read_glow(attrs, uid);
        let state = elem.map_or_else(StyleState::empty, |e| self.router.style_state(e));
        let hand = Hand {
            pointer: self
                .router
                .hand_position()
                .filter(|_| !state.contains(StyleState::DISABLED)),
            held: state.contains(StyleState::PRESSED),
            from: elem
                .and_then(|e| self.router.press_gesture(e))
                .map(|(pos, _)| pos),
            focus: state.contains(StyleState::FOCUS_VISIBLE),
        };
        let dark = self.theme_is_dark();
        let shape = byard_core::BoxInstance {
            rect: [x, y, w, h],
            color: [0.0; 4],
            radii: piece.radii,
            transform: piece.transform,
            smooth: piece.smooth,
        };
        let theme = &self.theme;
        let colors = |shine: Shine| {
            let (tokens, own) = (shine.tokens(), shine.colors(dark));
            std::array::from_fn(|i| color_rgba_auto(theme.color(tokens[i], dark).unwrap_or(own[i])))
        };
        let scheme = Scheme { dark, colors };
        self.glows
            .paint(&glow, shape, piece.opacity, &hand, &scheme, frame);
        if self.glows.is_endless() {
            self.endless_seq = self.frame_seq;
        }
        self.any_active |= self.glows.travels();
    }

    /// What the element writes of its light. Every property is read whether or
    /// not the light shows, so a `with` on one keeps its place while the colour
    /// fades in.
    #[allow(clippy::cast_possible_truncation)]
    fn read_glow(&mut self, attrs: &[Attr], uid: u32) -> Glow {
        let writes = |name: &str| attrs.iter().any(|a| a.name.as_str() == name);
        let id = uid as usize;
        let mut glow = Glow::DEFAULT;
        if writes("aurora") {
            glow.aurora = Some((id, self.eval_bool_prop(attrs, "aurora") == Some(true)));
            glow.first = self.eval_int_prop(attrs, "aurora_light").unwrap_or(1);
        }
        if writes("light") {
            glow.color = self.eval_color_prop(attrs, "light").map(color_rgba_auto);
            let halo = self.eval_color_prop(attrs, "light_halo");
            glow.halo = halo.map(color_rgba_auto);
            let rest = self.eval_float_prop(attrs, "light_rest");
            glow.rest = rest.map_or(0.0, |v| v as f32);
            if writes("light_at") {
                let at = self.resolve_axis_pair(attrs, "light_at", (0.5, 0.5));
                let reach = self.resolve_axis_pair(attrs, "light_reach", (90.0, 60.0));
                glow.at = Some(at.into());
                glow.reach = reach.into();
            } else {
                glow.clear = Self::enum_prop(attrs, "light_look") == Some("clear");
            }
        }
        if writes("hand_light") {
            glow.hand = Some((id, self.eval_bool_prop(attrs, "hand_light") == Some(true)));
        }
        glow
    }
}
