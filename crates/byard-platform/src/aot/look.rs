//! The colours of what a program gives no colour.

use byard_core::light::Colors;

/// What the view's theme names, in linear RGBA.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// Behind all the view draws.
    pub ground: [f32; 4],
    /// Text.
    pub ink: [f32; 4],
    /// What is on, held or chosen.
    pub accent: [f32; 4],
    /// What is drawn on the accent, when the theme says so.
    pub on_accent: Option<[f32; 4]>,
    /// Over the page, under a layer that has to be answered.
    pub scrim: [f32; 4],
    /// Whether they are on a dark ground.
    pub dark: bool,
    /// What the light of a hand is made of.
    pub light: Colors,
    /// What an aurora is made of.
    pub aurora: Colors,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            ground: [0.95, 0.96, 0.99, 1.0],
            ink: [0.015, 0.023, 0.05, 1.0],
            accent: [0.03, 0.12, 0.46, 1.0],
            on_accent: None,
            scrim: [0.0, 0.0, 0.0, byard_core::controls::overlay::SCRIM_ALPHA],
            dark: false,
            light: [[0.0; 4]; 5],
            aurora: [[0.0; 4]; 5],
        }
    }
}
