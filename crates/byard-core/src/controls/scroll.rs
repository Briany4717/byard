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

/// Default estimated row height in logical pixels when `windowed: true` omits
/// an explicit `row_height`.
pub const DEFAULT_ROW_HEIGHT: f32 = 44.0;

/// Difference below which a measured row height is treated as unchanged.
const HEIGHT_EPS: f32 = 0.5;

/// Visible row range and exact leading/trailing spacer heights in logical px.
#[derive(Clone, Debug, PartialEq)]
pub struct RowWindow {
    /// Half-open index range of rows to mount and lay out.
    pub range: Range<usize>,
    /// Leading spacer height covering rows `0..range.start`.
    pub top_spacer: f32,
    /// Trailing spacer height covering rows `range.end..count`.
    pub bottom_spacer: f32,
}

#[derive(Clone, Debug)]
struct VariableHeights {
    deltas: Vec<f32>,
    /// 1-indexed Fenwick tree storing prefix sums of `deltas` in `f64`.
    bit: Vec<f64>,
    total_delta: f64,
}

impl VariableHeights {
    fn new(count: usize) -> Self {
        Self {
            deltas: vec![0.0; count],
            bit: vec![0.0; count + 1],
            total_delta: 0.0,
        }
    }

    /// Resizes the tracked delta array while preserving previously measured
    /// heights for rows `0..min(old, new)` and rebuilding the Fenwick tree in
    /// linear time.
    fn resize(&mut self, new_count: usize) {
        let old_len = self.deltas.len();
        if old_len == new_count {
            return;
        }
        self.deltas.resize(new_count, 0.0);
        if new_count < old_len {
            self.total_delta = self.deltas.iter().map(|&d| f64::from(d)).sum();
        }
        self.bit.clear();
        self.bit.resize(new_count + 1, 0.0);
        for i in 1..=new_count {
            self.bit[i] += f64::from(self.deltas[i - 1]);
            let p = i + (i & i.wrapping_neg());
            if p <= new_count {
                self.bit[p] += self.bit[i];
            }
        }
    }

    fn add(&mut self, index: usize, diff: f64) {
        let mut i = index + 1;
        while i < self.bit.len() {
            self.bit[i] += diff;
            i += i & i.wrapping_neg();
        }
    }

    fn prefix_sum(&self, count: usize) -> f64 {
        let mut sum = 0.0_f64;
        let mut i = count.min(self.deltas.len());
        while i > 0 {
            sum += self.bit[i];
            i -= i & i.wrapping_neg();
        }
        sum
    }

    /// Finds `(row_index, exact_offset)` for `target` in `O(log N)` using
    /// Fenwick binary lifting. Valid because every stored row height is
    /// strictly positive (`>= 1.0`).
    #[allow(clippy::cast_precision_loss)]
    fn find_row(&self, estimate: f64, target: f64) -> (usize, f64) {
        let n = self.deltas.len();
        if n == 0 || target <= 0.0 {
            return (0, 0.0);
        }
        let mut step = 1_usize << (usize::BITS - 1 - n.leading_zeros());
        let mut idx = 0_usize;
        let mut acc = 0.0_f64;
        while step > 0 {
            let next = idx + step;
            if next <= n {
                let next_acc = acc + (step as f64) * estimate + self.bit[next];
                if next_acc <= target {
                    idx = next;
                    acc = next_acc;
                }
            }
            step >>= 1;
        }
        (idx, acc)
    }
}

/// Row height tracker for windowed vertical lists.
///
/// Uniform lists stay on an allocation-free `O(1)` path. As soon as any
/// measured row differs from `estimate` past `HEIGHT_EPS` (`0.5` px), a lazy Fenwick
/// tree tracks exact per-row deltas in `O(log N)` per lookup and update.
#[derive(Clone, Debug)]
pub struct RowMetrics {
    estimate: f32,
    count: usize,
    variable: Option<VariableHeights>,
}

impl RowMetrics {
    /// Creates metrics for `count` rows initially estimated at `estimate` px.
    #[must_use]
    pub fn new(estimate: f32, count: usize) -> Self {
        Self {
            estimate,
            count,
            variable: None,
        }
    }

    /// Whether any row has been measured away from the uniform estimate.
    #[must_use]
    pub const fn is_variable(&self) -> bool {
        self.variable.is_some()
    }

    /// Updates the row estimate and count. Measured deltas are preserved across
    /// count changes (resized in place) and cleared only when the estimate
    /// changes past `HEIGHT_EPS` or the list becomes empty.
    pub fn sync(&mut self, estimate: f32, count: usize) {
        if (self.estimate - estimate).abs() > HEIGHT_EPS || count == 0 {
            self.estimate = estimate;
            self.count = count;
            self.variable = None;
        } else if self.count != count {
            self.count = count;
            if let Some(var) = &mut self.variable {
                var.resize(count);
            }
        }
    }

    #[allow(clippy::cast_precision_loss)]
    fn offset_of_f64(&self, index: usize) -> f64 {
        let i = index.min(self.count);
        let base = i as f64 * f64::from(self.estimate);
        match &self.variable {
            Some(v) => base + v.prefix_sum(i),
            None => base,
        }
    }

    /// Exact start offset in logical pixels of row `index`.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub fn offset_of(&self, index: usize) -> f32 {
        self.offset_of_f64(index) as f32
    }

    /// Total content height in logical pixels across all rows.
    #[must_use]
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    pub fn total_height(&self) -> f32 {
        let base = self.count as f64 * f64::from(self.estimate);
        (base + self.variable.as_ref().map_or(0.0, |v| v.total_delta)) as f32
    }

    /// Index of the row containing `offset` together with its exact start
    /// offset in `f64`, computed in `O(1)` when uniform and `O(log N)` when
    /// variable.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    fn row_at_with_offset(&self, offset: f32) -> (usize, f64) {
        if self.count == 0 || !self.estimate.is_finite() || self.estimate <= 0.0 || offset <= 0.0 {
            return (0, 0.0);
        }
        let est = f64::from(self.estimate);
        let Some(v) = &self.variable else {
            let idx = ((offset / self.estimate).floor().max(0.0) as usize).min(self.count);
            return (idx, idx as f64 * est);
        };
        v.find_row(est, f64::from(offset.max(0.0)))
    }

    /// Index of the row containing `offset`, or `count` past the end.
    #[must_use]
    pub fn row_at(&self, offset: f32) -> usize {
        self.row_at_with_offset(offset).0
    }

    /// Computes the visible row range and exact spacer heights for a viewport
    /// `room` px tall scrolled to `offset`.
    #[must_use]
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    pub fn window(&self, offset: f32, room: f32) -> Option<RowWindow> {
        if !self.estimate.is_finite() || self.estimate <= 0.0 {
            return None;
        }
        if self.count == 0 {
            return Some(RowWindow {
                range: 0..0,
                top_spacer: 0.0,
                bottom_spacer: 0.0,
            });
        }
        let (eff_offset, eff_room) = if offset < 0.0 {
            let remaining = room + offset;
            if remaining <= 0.0 {
                return Some(RowWindow {
                    range: 0..0,
                    top_spacer: 0.0,
                    bottom_spacer: self.total_height(),
                });
            }
            (0.0, remaining)
        } else {
            (offset, room)
        };
        if self.variable.is_none() {
            let range = rows_in_view(eff_offset, eff_room, self.estimate, self.count)?;
            let top_spacer = range.start as f32 * self.estimate;
            let bottom_spacer = (self.count - range.end) as f32 * self.estimate;
            return Some(RowWindow {
                range,
                top_spacer,
                bottom_spacer,
            });
        }
        let total = self.total_height();
        let view = eff_room.max(0.0);
        let off = eff_offset.clamp(0.0, (total - view).max(0.0));
        let first_vis = self.row_at(off).min(self.count.saturating_sub(1));
        let end_edge = off + view;
        let (last_idx, last_offset) = self.row_at_with_offset(end_edge);
        let last_excl = if last_idx < self.count && (last_offset as f32) < end_edge {
            last_idx + 1
        } else {
            last_idx.max(first_vis + 1)
        }
        .min(self.count);
        let start = first_vis.saturating_sub(OVERSCAN);
        let end = last_excl.saturating_add(OVERSCAN).min(self.count);
        let top_spacer = if start == 0 {
            0.0
        } else {
            self.offset_of(start)
        };
        let bottom_spacer = if end >= self.count {
            0.0
        } else {
            (total - self.offset_of(end)).max(0.0)
        };
        Some(RowWindow {
            range: start..end,
            top_spacer,
            bottom_spacer,
        })
    }

    /// Records the measured height of row `index`, returning the signed delta
    /// applied to its stored height (`0.0` if within `0.5` px).
    #[allow(clippy::cast_possible_truncation)]
    pub fn record(&mut self, index: usize, height: f32) -> f32 {
        if index >= self.count
            || !height.is_finite()
            || !self.estimate.is_finite()
            || self.estimate <= 0.0
        {
            return 0.0;
        }
        let h = height.max(1.0);
        if self.variable.is_none() {
            if (h - self.estimate).abs() <= HEIGHT_EPS {
                return 0.0;
            }
            self.variable = Some(VariableHeights::new(self.count));
        }
        let Some(v) = self.variable.as_mut() else {
            return 0.0;
        };
        let target_delta = h - self.estimate;
        let old_delta = v.deltas[index];
        if (target_delta - old_delta).abs() <= HEIGHT_EPS {
            return 0.0;
        }
        let diff = f64::from(target_delta) - f64::from(old_delta);
        v.deltas[index] = target_delta;
        v.add(index, diff);
        v.total_delta += diff;
        diff as f32
    }

    /// Records a contiguous slice of measured row heights starting at `start`,
    /// returning `(changed, anchor_shift)`. `anchor_shift` is the net height
    /// delta of rows strictly above the row anchored at `scroll_offset`.
    pub fn record_batch(
        &mut self,
        start: usize,
        scroll_offset: f32,
        heights: &[f32],
    ) -> (bool, f32) {
        self.record_iter(start, scroll_offset, heights.iter().copied())
    }

    /// Allocation-free counterpart to [`Self::record_batch`] accepting any
    /// iterator of contiguous measured row heights starting at `start`.
    pub fn record_iter(
        &mut self,
        start: usize,
        scroll_offset: f32,
        heights: impl IntoIterator<Item = f32>,
    ) -> (bool, f32) {
        let anchor_row = if scroll_offset > 0.0 {
            self.row_at(scroll_offset)
        } else {
            0
        };
        let mut changed = false;
        let mut anchor_shift = 0.0_f32;
        for (i, h) in heights.into_iter().enumerate() {
            let row_idx = start + i;
            let diff = self.record(row_idx, h);
            if diff != 0.0 {
                changed = true;
                if row_idx < anchor_row {
                    anchor_shift += diff;
                }
            }
        }
        (changed, anchor_shift)
    }
}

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

    #[test]
    fn uniform_row_metrics_stay_allocation_free_and_match_rows_in_view() {
        let mut metrics = RowMetrics::new(20.0, 1000);
        assert!(!metrics.is_variable());
        let (changed, shift) = metrics.record_batch(0, 0.0, &[20.0, 20.2, 19.7]);
        assert!(!changed);
        assert!((shift).abs() < f32::EPSILON);
        assert!(!metrics.is_variable());
        let win = metrics
            .window(205.0, 100.0)
            .unwrap_or_else(|| panic!("window"));
        assert_eq!(
            win.range,
            rows_in_view(205.0, 100.0, 20.0, 1000).unwrap_or(0..0)
        );
        assert!((win.top_spacer - 160.0).abs() < f32::EPSILON);
        assert!((win.bottom_spacer - 982.0 * 20.0).abs() < f32::EPSILON);
    }

    #[test]
    fn variable_row_metrics_scale_to_100k_with_exact_offsets_and_anchor_shift() {
        let count = 100_000_usize;
        let mut metrics = RowMetrics::new(30.0, count);
        let mut heights = Vec::with_capacity(20);
        let mut expected_prefix = 0.0_f32;
        for i in 0..20 {
            let h = if i % 3 == 0 { 60.0 } else { 24.0 };
            heights.push(h);
            expected_prefix += h;
        }
        // Scroll at 300px -> anchor_row is 10 before mutation.
        let (changed, shift) = metrics.record_batch(0, 300.0, &heights);
        assert!(changed);
        assert!(metrics.is_variable());
        // Rows 0..10: 4 rows of 60 (+30 each = +120) and 6 rows of 24 (-6 each = -36) -> +84.
        assert!((shift - 84.0).abs() < 1e-3, "shift={shift}");
        assert!((metrics.offset_of(20) - expected_prefix).abs() < 1e-3);
        let expected_total = expected_prefix + 99_980.0 * 30.0;
        assert!((metrics.total_height() - expected_total).abs() < 0.5);
        assert_eq!(metrics.row_at(0.0), 0);
        assert_eq!(metrics.row_at(59.9), 0);
        assert_eq!(metrics.row_at(60.0), 1);
        assert_eq!(metrics.row_at(84.0), 2);
        let win = metrics
            .window(0.0, 100.0)
            .unwrap_or_else(|| panic!("window"));
        let mut vis_sum = 0.0_f32;
        for i in win.range.start..win.range.end {
            vis_sum += metrics.offset_of(i + 1) - metrics.offset_of(i);
        }
        assert!(
            ((win.top_spacer + vis_sum + win.bottom_spacer) - metrics.total_height()).abs() < 0.5
        );

        // At scroll_offset == 0.0 anchor_shift stays 0.0.
        let (changed2, shift2) = metrics.record_batch(0, 0.0, &[80.0]);
        assert!(changed2);
        assert!((shift2).abs() < f32::EPSILON);
        // Row 0 changed from 60.0 to 80.0 (+20.0).
        let updated_prefix = expected_prefix + 20.0;

        // Changing count preserves measured deltas and recomputes totals.
        metrics.sync(30.0, 50);
        assert!(metrics.is_variable());
        assert!((metrics.offset_of(20) - updated_prefix).abs() < 1e-3);
        let shrunk_total = updated_prefix + 30.0 * 30.0;
        assert!((metrics.total_height() - shrunk_total).abs() < 0.5);

        // Appending rows preserves measured deltas for existing rows.
        metrics.sync(30.0, 200);
        assert!(metrics.is_variable());
        assert!((metrics.offset_of(20) - updated_prefix).abs() < 1e-3);
        let grown_total = updated_prefix + 180.0 * 30.0;
        assert!((metrics.total_height() - grown_total).abs() < 0.5);

        // Changing estimate or emptying the list resets back to uniform mode.
        metrics.sync(40.0, 200);
        assert!(!metrics.is_variable());
        assert!((metrics.total_height() - 8000.0).abs() < f32::EPSILON);

        let _ = metrics.record(0, 90.0);
        assert!(metrics.is_variable());
        metrics.sync(40.0, 0);
        assert!(!metrics.is_variable());
        assert!((metrics.total_height()).abs() < f32::EPSILON);
    }

    #[test]
    fn negative_offset_windows_only_visible_head_of_group() {
        let metrics = RowMetrics::new(30.0, 100);
        // Header is 400 px tall, scrolled to 300 px, viewport is 200 px:
        // group starts at y=100, so 100 px of the group are visible.
        let win = metrics
            .window(-100.0, 200.0)
            .unwrap_or_else(|| panic!("win"));
        assert_eq!(win.range.start, 0);
        assert!(win.range.contains(&0));
        assert!(win.range.end <= 10);
        assert!((win.top_spacer).abs() < f32::EPSILON);
        // Group completely below viewport.
        let below = metrics
            .window(-300.0, 200.0)
            .unwrap_or_else(|| panic!("below"));
        assert_eq!(below.range, 0..0);
        assert!((below.top_spacer).abs() < f32::EPSILON);
        assert!((below.bottom_spacer - 3000.0).abs() < f32::EPSILON);
    }

    #[test]
    fn fenwick_lifting_matches_linear_prefix_scan_at_every_boundary() {
        let heights: [f32; 17] = [
            18.0, 44.0, 12.0, 95.0, 30.0, 30.0, 61.0, 15.0, 82.0, 27.0, 44.0, 100.0, 19.0, 33.0,
            51.0, 22.0, 70.0,
        ];
        let mut metrics = RowMetrics::new(30.0, heights.len());
        let (changed, _) = metrics.record_iter(0, 0.0, heights);
        assert!(changed);

        let mut prefix = [0.0_f32; 18];
        for (i, &h) in heights.iter().enumerate() {
            prefix[i + 1] = prefix[i] + h;
        }
        for (i, &expected) in prefix.iter().enumerate() {
            assert!((metrics.offset_of(i) - expected).abs() < 1e-3);
        }
        for i in 0..heights.len() {
            let start = prefix[i];
            let mid = start + heights[i] * 0.5;
            let before_end = prefix[i + 1] - 0.01;
            assert_eq!(metrics.row_at(start), i, "exact start of row {i}");
            assert_eq!(metrics.row_at(mid), i, "midpoint of row {i}");
            assert_eq!(metrics.row_at(before_end), i, "end-eps of row {i}");
        }
        assert_eq!(metrics.row_at(prefix[heights.len()]), heights.len());
        assert_eq!(metrics.row_at(prefix[heights.len()] + 500.0), heights.len());
    }
}
