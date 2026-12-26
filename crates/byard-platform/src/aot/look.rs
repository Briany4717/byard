//! The colours of what a program gives no colour.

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
}

impl Default for Look {
    fn default() -> Self {
        Self {
            ground: [0.95, 0.96, 0.99, 1.0],
            ink: [0.015, 0.023, 0.05, 1.0],
            accent: [0.03, 0.12, 0.46, 1.0],
            on_accent: None,
        }
    }
}
