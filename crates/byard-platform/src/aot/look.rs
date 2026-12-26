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
}

impl Default for Look {
    fn default() -> Self {
        Self {
            ground: [0.95, 0.96, 0.99, 1.0],
            ink: [0.015, 0.023, 0.05, 1.0],
            accent: [0.03, 0.12, 0.46, 1.0],
        }
    }
}

/// Every colour the painter uses by itself, all of them between those of a
/// [`Look`], so a dark theme has dark controls.
#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub look: Look,
    /// On the accent.
    pub mark: [f32; 4],
    /// The accent of what has the keyboard.
    pub focus: [f32; 4],
    /// The accent under a finger.
    pub pressed: [f32; 4],
    /// What is off.
    pub muted: [f32; 4],
    /// Inside a field, and inside one that takes no input.
    pub field: [f32; 4],
    pub field_off: [f32; 4],
    pub selection: [f32; 4],
}

impl From<Look> for Palette {
    fn from(look: Look) -> Self {
        let Look {
            ground,
            ink,
            accent,
        } = look;
        let light = |[r, g, b, _]: [f32; 4]| 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let [r, g, b, _] = accent;
        Self {
            look,
            // White reads on it up to about this much light, and black after.
            mark: if light(accent) < 0.18 {
                [1.0; 4]
            } else {
                [0.0, 0.0, 0.0, 1.0]
            },
            focus: blend(accent, ink, 0.3),
            pressed: blend(accent, ink, 0.55),
            muted: blend(ground, ink, 0.55),
            field: if light(ground) > light(ink) {
                blend(ground, [1.0; 4], 0.8)
            } else {
                blend(ground, ink, 0.03)
            },
            field_off: blend(ground, ink, 0.05),
            selection: [r, g, b, 0.3],
        }
    }
}

fn blend(from: [f32; 4], to: [f32; 4], t: f32) -> [f32; 4] {
    std::array::from_fn(|i| from[i] + (to[i] - from[i]) * t)
}

#[cfg(test)]
mod tests {
    use super::{Look, Palette};

    #[test]
    fn a_dark_theme_has_dark_fields_and_a_mark_that_reads_on_its_accent() {
        let bright = Palette::from(Look::default());
        assert!(bright.field[0] > 0.9 && bright.mark[0] > 0.9);
        let dark = Palette::from(Look {
            ground: [0.004, 0.005, 0.008, 1.0],
            ink: [0.85, 0.87, 0.9, 1.0],
            accent: [0.3, 0.55, 1.0, 1.0],
        });
        assert!(dark.field[0] < 0.05 && dark.field_off[0] < 0.08);
        assert!(dark.mark[0] < 0.1);
    }
}
