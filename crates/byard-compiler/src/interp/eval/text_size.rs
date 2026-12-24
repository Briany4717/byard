//! The size a line of a drawn frame takes, measured as layout measured it,
//! for a tool that checks whether it fits its box (RFC-0078's overflow
//! marks).

use byard_core::frame::TextLine;

use super::Interpreter;

impl Interpreter {
    /// The `(width, height)` `line` takes, in logical pixels, laid out
    /// within `max_width` (wrapping), or on one line for `None`: the same
    /// measurement, from the same fonts and cache, that layout gave its
    /// `Text`. A frame that measured it already answers from the cache.
    #[must_use]
    pub fn measure_line(&self, line: &TextLine, max_width: Option<f32>) -> (f32, f32) {
        let mut measurer = self.text_measurer.borrow_mut();
        let measurer = measurer.get_or_insert_with(byard_core::text::TextMeasurer::new);
        measurer.measure_wrapped(
            &line.text,
            line.font_size,
            max_width,
            byard_core::text::TextFace {
                weight: line.weight,
                spacing: line.spacing,
                axes: byard_core::text::Axes::of(line.variations.as_deref()),
            },
            line.family.as_deref(),
        )
    }
}
