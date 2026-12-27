//! How a view scrolls what is in it, for whoever has laid one out.

use std::ops::Range;

/// Logical pixels a view goes for each line a wheel turns (RFC-0005).
pub const WHEEL_LINE_PX: f32 = 40.0;

/// How many rows past each edge of a windowed list are there too. One that is
/// partly in view is then whole, and so is what comes into view before the next
/// frame.
const OVERSCAN: usize = 2;

/// Half a pixel accommodates whole-pixel bindings rounded after layout.
pub const OFFSET_SLACK: f32 = 0.5;

/// An empty view may still be waiting for its data. Keep the requested offset
/// until there is content to measure.
#[must_use]
pub fn offset_limit(content: f32, room: f32) -> f32 {
    if content > 0.0 {
        (content - room).max(0.0)
    } else {
        f32::INFINITY
    }
}

/// Where an axis at `at` is once what is in it has moved by `by`, which shows
/// what is before it when it is positive. It goes no further than `most`.
#[must_use]
pub fn scrolled(at: f32, by: f32, most: f32) -> f32 {
    (at - by).clamp(0.0, most.max(0.0))
}

/// Whether [`scrolled`] would be anywhere else.
#[must_use]
pub fn can_scroll(at: f32, by: f32, most: f32) -> bool {
    (scrolled(at, by, most) - at).abs() > 0.01
}

/// How far what goes from `lo` to `hi` has to move to show in a view that goes
/// from `from` to `to`. What is longer than the view shows from its start.
#[must_use]
pub fn into_view([lo, hi]: [f32; 2], [from, to]: [f32; 2]) -> f32 {
    if lo < from || hi - lo > to - from {
        from - lo
    } else if hi > to {
        to - hi
    } else {
        0.0
    }
}

/// Which of `count` rows, each `row` tall, are drawn in a view `room` tall that
/// has gone down by `offset`. None of them has a place when `row` is no height.
#[must_use]
pub fn rows_in_view(offset: f32, room: f32, row: f32, count: usize) -> Option<Range<usize>> {
    if !row.is_finite() || row <= 0.0 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (first, shown) = (
        (offset / row).floor().max(0.0) as usize,
        (room / row).ceil().max(0.0) as usize,
    );
    let span = shown.saturating_add(2 * OVERSCAN + 1);
    // If the list shrinks below its old offset, draw the last window.
    let start = first
        .saturating_sub(OVERSCAN)
        .min(count.saturating_sub(span));
    Some(start..start.saturating_add(span).min(count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_stops_at_both_ends() {
        assert!((scrolled(10.0, 40.0, 100.0)).abs() < f32::EPSILON);
        assert!((scrolled(90.0, -40.0, 100.0) - 100.0).abs() < f32::EPSILON);
        assert!((scrolled(0.0, -40.0, -5.0)).abs() < f32::EPSILON);
        assert!(can_scroll(0.0, -1.0, 100.0));
        assert!(!can_scroll(100.0, -1.0, 100.0));
    }

    #[test]
    fn what_is_out_of_view_moves_to_its_nearest_edge() {
        let view = [100.0, 200.0];
        assert!((into_view([120.0, 160.0], view)).abs() < f32::EPSILON);
        assert!((into_view([60.0, 90.0], view) - 40.0).abs() < f32::EPSILON);
        assert!((into_view([190.0, 230.0], view) + 30.0).abs() < f32::EPSILON);
        assert!((into_view([150.0, 400.0], view) + 50.0).abs() < f32::EPSILON);
    }

    #[test]
    fn the_rows_in_view_have_company_at_both_edges() {
        assert_eq!(rows_in_view(0.0, 100.0, 20.0, 1000), Some(0..10));
        assert_eq!(rows_in_view(205.0, 100.0, 20.0, 1000), Some(8..18));
        assert_eq!(rows_in_view(1e9, 100.0, 20.0, 1000), Some(990..1000));
        assert_eq!(rows_in_view(205.0, 100.0, 20.0, 3), Some(0..3));
        assert_eq!(rows_in_view(0.0, 100.0, 0.0, 1000), None);
        assert_eq!(rows_in_view(0.0, 100.0, f32::NAN, 1000), None);
    }
}
