//! What an edge that holds light is made of.
//!
//! A light is painted by an entry of the decorated pool that names it
//! ([`DecoratedBox::light`](crate::frame::DecoratedBox::light)), so it takes
//! the paint order, the clip, the opacity group and the dirty bit of that
//! entry, and a box with no light pays for none of it. The encoder draws those
//! entries with a pipeline of their own (`encoder/light.rs`).

mod glow;

pub use glow::{Colors, Glow, Glows, Hand, Scheme, Shine};

/// Which way a [`Light`] sits on its piece.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum LightLook {
    /// The whole edge is lit, hottest at the two corners that face the light
    /// (top left and bottom right), with light inwards and a halo outside.
    #[default]
    Lit = 0,
    /// Clear glass: only the two corners that face the light split it.
    Clear = 1,
    /// The light gathers at one place of the edge and fades away from it.
    Gathered = 2,
    /// Not the edge but the whole piece: a field of light that falls from the
    /// top, drifts and goes through the five colours. Made by
    /// [`Light::aurora`].
    Aurora = 3,
}

/// The light of one piece: what it holds at rest, and how it answers a hand.
///
/// Every position is in logical pixels from the piece's centre, and every
/// colour is `[r, g, b, a]`, straight alpha.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Light {
    /// Which way the light sits.
    pub look: LightLook,
    /// The light at rest. An alpha of `0` holds none, and the colour is then
    /// only what a press lets in.
    pub color: [f32; 4],
    /// The wide halo's colour, usually a more saturated tone of `color`.
    pub halo: [f32; 4],
    /// The colour of the edge where it is hottest.
    pub hot: [f32; 4],
    /// Width of the lit edge.
    pub edge: f32,
    /// How much of a [`LightLook::Clear`] edge shines away from its corners.
    pub rest: f32,
    /// Where a [`LightLook::Gathered`] light is. For a [`LightLook::Aurora`],
    /// the colour it is at and its seconds.
    pub at: [f32; 2],
    /// How far it reaches from there, on each axis.
    pub reach: [f32; 2],
    /// The colours a hand brings, in the order they run round the edge.
    pub hand_colors: [[f32; 4]; 5],
    /// Whether the piece is on a dark scheme, which decides how white glass gets
    /// at its edge.
    pub dark: bool,
    /// Where the pointer is.
    pub hand: [f32; 2],
    /// How much the edge answers it, `0..=1`.
    pub heat: f32,
    /// How much the whole edge shows the hand's colours: keyboard focus.
    pub ring: f32,
    /// Where the piece was pressed.
    pub press: [f32; 2],
    /// How far the press has run, `0..=1`.
    pub run: f32,
    /// How much of the press is left, `0..=1`.
    pub press_alpha: f32,
}

impl Default for Light {
    fn default() -> Self {
        Self {
            look: LightLook::Lit,
            color: [0.0; 4],
            halo: [0.0; 4],
            hot: [1.0; 4],
            edge: 1.5,
            rest: 0.0,
            at: [0.0; 2],
            reach: [0.0; 2],
            hand_colors: [[0.0; 4]; 5],
            dark: false,
            hand: [0.0; 2],
            heat: 0.0,
            ring: 0.0,
            press: [0.0; 2],
            run: 0.0,
            press_alpha: 0.0,
        }
    }
}

/// How far past its piece a halo can be seen: three deviations of the widest.
const HALO_REACH: f32 = 39.0;

impl Light {
    /// The aurora: something works on the whole piece. `power`, `0..=1`, is how
    /// much of it is up, `hue` how many colours it has gone through since the
    /// first of `colors`, and `seconds` moves its lower edge.
    #[must_use]
    pub fn aurora(colors: [[f32; 4]; 5], dark: bool, power: f32, hue: f32, seconds: f32) -> Self {
        let [r, g, b, _] = colors[0];
        Self {
            look: LightLook::Aurora,
            color: [r, g, b, power.clamp(0.0, 1.0)],
            at: [hue, seconds],
            hand_colors: colors,
            dark,
            ..Self::default()
        }
    }

    /// Whether it changes any pixel.
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.color[3] > 0.0 || self.heat > 0.0 || self.ring > 0.0 || self.press_alpha > 0.0
    }

    /// How far outside the piece it paints.
    #[must_use]
    pub fn spill(&self) -> f32 {
        let halo = match self.look {
            LightLook::Lit => self.color[3] > 0.0,
            LightLook::Clear => self.color[3] > 0.0 || self.heat > 0.0,
            LightLook::Gathered | LightLook::Aurora => false,
        };
        if halo { HALO_REACH } else { 0.0 }
    }
}

/// The light an entry of the decorated pool paints.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct LightRef {
    /// Its place in [`RenderFrame::lights`](crate::frame::RenderFrame::lights).
    pub index: u32,
    /// How far outside the entry's rect it paints ([`Light::spill`]).
    pub spill: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_light_paints_outside_its_piece_only_when_it_has_a_halo() {
        let lit = Light {
            color: [0.2, 0.6, 1.0, 1.0],
            ..Light::default()
        };
        assert!(lit.is_visible());
        assert!(lit.spill() > 0.0);
        let gathered = Light {
            look: LightLook::Gathered,
            ..lit
        };
        assert!(gathered.is_visible());
        assert!(gathered.spill().abs() < f32::EPSILON);
    }

    #[test]
    fn an_aurora_stays_inside_its_piece_and_is_out_at_no_power() {
        let sky = |power| Light::aurora([[0.2, 0.4, 1.0, 1.0]; 5], true, power, 0.0, 3.0);
        assert!(sky(1.0).is_visible());
        assert!(sky(1.0).spill().abs() < f32::EPSILON);
        assert!(!sky(0.0).is_visible());
    }

    #[test]
    fn a_piece_at_rest_with_no_light_paints_nothing() {
        assert!(!Light::default().is_visible());
        let pressed = Light {
            press_alpha: 0.5,
            ..Light::default()
        };
        assert!(pressed.is_visible());
        assert!(pressed.spill().abs() < f32::EPSILON);
    }
}
