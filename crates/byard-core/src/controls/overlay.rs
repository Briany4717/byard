//! A layer over the window, which an `Overlay` is (RFC-0017): where what is in it
//! goes, and what dims the page under one that has to be answered.

use crate::atlas::layout::{Align, ContainerStyle, FlexDir, Justify};

/// How opaque the `scrim` colour of a theme is over the page.
pub const SCRIM_ALPHA: f32 = 0.32;

/// The side of the window, or the middle of it, something in a layer is put at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    /// In the middle.
    Center,
    /// In the middle of the top.
    Top,
    /// In the middle of the bottom.
    Bottom,
    /// Halfway down, where a line begins.
    Start,
    /// Halfway down, where a line ends.
    End,
}

impl Anchor {
    /// The one an `anchor:` names.
    #[must_use]
    pub fn from_token(word: &str) -> Option<Self> {
        Some(match word {
            "center" => Self::Center,
            "top" => Self::Top,
            "bottom" => Self::Bottom,
            "start" => Self::Start,
            "end" => Self::End,
            _ => return None,
        })
    }
}

/// The container, as big as the window, that puts what is in it at `anchor`.
/// Without one it is laid out as in a column, so what grows fills the window.
#[must_use]
pub fn around(anchor: Option<Anchor>) -> ContainerStyle {
    let style = ContainerStyle::default()
        .with_absolute(true)
        .with_direction(FlexDir::Column);
    let (justify, align) = match anchor {
        Some(Anchor::Center) => (Justify::Center, Align::Center),
        Some(Anchor::Top) => (Justify::Start, Align::Center),
        Some(Anchor::Bottom) => (Justify::End, Align::Center),
        Some(Anchor::Start) => (Justify::Center, Align::Start),
        Some(Anchor::End) => (Justify::Center, Align::End),
        None => return style,
    };
    style.with_justify(justify).with_align(align)
}

/// The same for what is put in its place once its own size is known.
#[must_use]
pub fn loose() -> ContainerStyle {
    around(None)
        .with_justify(Justify::Start)
        .with_align(Align::Start)
}

/// Whether something of this size covers a window of that one: a scrim that is
/// drawn by hand, and no content.
#[must_use]
pub fn covers(size: [f32; 2], window: [f32; 2]) -> bool {
    size[0] >= window[0] - 0.5 && size[1] >= window[1] - 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_is_a_side_and_no_other_is() {
        for (word, justify, align) in [
            ("center", Justify::Center, Align::Center),
            ("top", Justify::Start, Align::Center),
            ("bottom", Justify::End, Align::Center),
            ("start", Justify::Center, Align::Start),
            ("end", Justify::Center, Align::End),
        ] {
            let style = around(Anchor::from_token(word));
            assert_eq!((style.justify, style.align), (justify, align), "{word}");
            assert!(style.absolute, "{word}");
        }
        assert_eq!(Anchor::from_token("middle"), None);
    }

    #[test]
    fn what_is_as_big_as_the_window_covers_it() {
        assert!(covers([400.0, 299.6], [400.0, 300.0]));
        assert!(!covers([400.0, 280.0], [400.0, 300.0]));
    }
}
