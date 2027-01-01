//! What a person wants of each screen, as they wrote it in `BYARD_SCREENS`:
//! `"DP-1 3440x1440@165 x1.25 vrr, HDMI-A-1 off"`.

/// What is wanted of one screen. What is not said is chosen.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Wish {
    pub(super) name: String,
    pub(super) off: bool,
    /// It waits for what is drawn, where it can, in place of keeping its rhythm.
    pub(super) vrr: bool,
    /// Its width and height in pixels.
    pub(super) size: Option<(u16, u16)>,
    /// How many times it is drawn in a second.
    pub(super) rate: Option<u32>,
    pub(super) scale: Option<f64>,
}

/// Reads all that was written, in its order, which is the one the screens have from
/// the left to the right. What is not understood is said and left out.
pub(super) fn read(text: &str) -> Vec<Wish> {
    text.split(',')
        .map(str::trim)
        .filter(|one| !one.is_empty())
        .map(|one| {
            let mut words = one.split_whitespace();
            let mut wish = Wish {
                name: words.next().unwrap_or_default().to_string(),
                ..Wish::default()
            };
            for word in words {
                if !wish.take(word) {
                    eprintln!("byard: `{word}` says nothing of the screen {}", wish.name);
                }
            }
            wish
        })
        .collect()
}

impl Wish {
    fn take(&mut self, word: &str) -> bool {
        match word {
            "off" => self.off = true,
            "vrr" => self.vrr = true,
            _ => return self.measure(word),
        }
        true
    }

    fn measure(&mut self, word: &str) -> bool {
        if let Some(scale) = word.strip_prefix('x') {
            self.scale = scale
                .parse()
                .ok()
                .filter(|scale| (0.5..=4.0).contains(scale));
            return self.scale.is_some();
        }
        let (size, rate) = word.split_once('@').unwrap_or((word, ""));
        if !rate.is_empty() {
            self.rate = rate.parse().ok();
            if self.rate.is_none() {
                return false;
            }
        }
        let Some((w, h)) = size.split_once('x') else {
            return false;
        };
        self.size = w.parse().ok().zip(h.parse().ok());
        self.size.is_some()
    }
}

/// The scale a screen is easy to read at, from its pixels and its millimetres: twice
/// for one that is very fine, and once for the others.
pub(super) fn easy_scale(pixels: (u16, u16), millimetres: (u32, u32)) -> f64 {
    let inches = f64::from(millimetres.0) / 25.4;
    // Some say their shape and not their size, and a projector says nothing.
    if inches < 5.0 {
        return 1.0;
    }
    match f64::from(pixels.0) / inches {
        dots if dots > 185.0 => 2.0,
        dots if dots > 140.0 => 1.5,
        _ => 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::{Wish, easy_scale, read};

    #[test]
    fn what_is_written_of_the_screens_is_read() {
        let wishes = read("DP-1 3440x1440@165 x1.25 vrr, HDMI-A-1 off,, eDP-1 tall");
        assert_eq!(
            wishes,
            [
                Wish {
                    name: "DP-1".to_string(),
                    size: Some((3440, 1440)),
                    rate: Some(165),
                    scale: Some(1.25),
                    off: false,
                    vrr: true,
                },
                Wish {
                    name: "HDMI-A-1".to_string(),
                    off: true,
                    ..Wish::default()
                },
                Wish {
                    name: "eDP-1".to_string(),
                    ..Wish::default()
                },
            ]
        );
        assert_eq!(read("DP-1 x9")[0].scale, None, "nobody reads that");
        assert_eq!(read(""), []);
    }

    #[test]
    fn a_fine_screen_is_drawn_larger() {
        // An ultrawide of 34 inches, a laptop of 14 and one of 4K, and a projector.
        assert!((easy_scale((3440, 1440), (797, 334)) - 1.0).abs() < f64::EPSILON);
        assert!((easy_scale((2560, 1600), (302, 189)) - 2.0).abs() < f64::EPSILON);
        assert!((easy_scale((3840, 2160), (597, 336)) - 1.5).abs() < f64::EPSILON);
        assert!((easy_scale((1920, 1080), (0, 0)) - 1.0).abs() < f64::EPSILON);
    }
}
