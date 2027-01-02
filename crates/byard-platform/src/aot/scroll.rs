//! What goes past the edge of an element and is scrolled to: by a wheel, by a
//! drag, and by what brings an element into view.

use byard_core::access::AccessId;
use byard_core::controls::TAP_SLOP;
use byard_core::controls::scroll::{
    OFFSET_SLACK, WHEEL_LINE_PX, can_scroll, into_view, offset_limit, scrolled,
};
use byard_core::frame::{DecoratedBox, Motion, MotionCurve, Rect, RenderFrame, Transform};
use byard_core::{BoxInstance, EventKind, InputEvent, InputPayload, PointerId};
use rustc_hash::{FxHashMap, FxHashSet};

use super::area::{Event, Target};
use super::touch::{Item, Use};
use super::{Details, Input, Runtime, View};

/// Where an element is along one axis, and what moves it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Along {
    /// It is where it starts, and nothing moves it.
    #[default]
    Still,
    /// The host keeps where the person left it.
    Own,
    /// The view says where it is, and nothing else moves it.
    At(f32),
    /// The view keeps where it is, in this control.
    Kept(f32, usize),
}

/// Where a scroll settles once it stops.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Snap {
    /// Free scrolling: never snaps.
    #[default]
    None,
    /// Settle to the nearest viewport-sized page.
    Page,
    /// Settle to the nearest child boundary.
    Item,
}

/// Where a snapped item aligns within the viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SnapAlign {
    /// Item's leading edge at the viewport's leading edge (default).
    #[default]
    Start,
    /// Item centred in the viewport.
    Center,
    /// Item's trailing edge at the viewport's trailing edge.
    End,
}

/// How an element scrolls what is in it, given right before it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scroll {
    /// The element, from one visit to the next.
    pub id: usize,
    /// Sideways, and down.
    pub along: [Along; 2],
    /// Where it settles once scrolling stops.
    pub snap: Snap,
    /// Where a snapped item aligns within the viewport.
    pub snap_align: SnapAlign,
    /// Custom spring curve driving the snap glide, if any.
    pub snap_spring: Option<MotionCurve>,
    /// Reflected page index, and the control that writes it back.
    pub page: Option<(i64, usize)>,
    /// Declared page count, if any.
    pub page_count: Option<i64>,
    /// Fraction of scrollable extent at which `end_reached` fires, if handled.
    pub end_threshold: Option<f32>,
    /// Action index fired when scrolling crosses `end_threshold`.
    pub end_reached: Option<usize>,
    /// Whether downward over-drag at the top drives pull-to-refresh.
    pub pull_refresh: bool,
    /// Action index fired when a pull-to-refresh drag releases past the threshold.
    pub refresh: Option<usize>,
    /// Whether the first child is a collapsing header pinned to the viewport top.
    pub collapse_header: bool,
    /// Minimum collapsed height of the header in logical pixels (default 56).
    pub collapse_min: Option<f32>,
}

/// Default minimum collapsed header height in logical pixels.
pub(super) const DEFAULT_COLLAPSE_MIN: f32 = 56.0;
/// Tolerance for treating a recomputed `scroll_fraction` as unchanged.
const COLLAPSE_FRAC_EPS: f32 = 1e-4;

/// An element that scrolls, once it has a place.
#[derive(Clone, Copy, Default)]
pub(super) struct Placed {
    pub scroll: Scroll,
    /// Where it is on each axis.
    pub at: [f32; 2],
    /// How wide and how tall what is in it is.
    pub content: [f32; 2],
}

impl Placed {
    /// Clamp the drawn offset once layout has measured the content. Empty
    /// views may still be waiting for their data, and a literal offset is
    /// controlled by the program alone.
    pub(super) fn fit(&mut self, room: [f32; 2], offsets: &mut Offsets) {
        for (i, size) in room.into_iter().enumerate() {
            let along = self.scroll.along[i];
            let end = offset_limit(self.content[i], size);
            match along {
                Along::Own if self.at[i] > end => {
                    if self.at[i] > end + OFFSET_SLACK {
                        offsets.pending.push((self.scroll.id, i, end));
                    }
                    self.at[i] = end;
                }
                Along::Kept(at, control) => {
                    self.at[i] = at.min(end);
                    // A header and its body may share the same variable.
                    let (_, far) = offsets.ends.entry(control).or_insert((at, end));
                    *far = far.max(end);
                }
                _ => {}
            }
        }
    }
}

/// Where the elements that have no `offset` are, by their number, and the visit
/// that last had each.
#[derive(Default)]
pub(super) struct Offsets {
    visit: u64,
    pending: Vec<(usize, usize, f32)>,
    control_adjust: Vec<(usize, f32)>,
    ends: FxHashMap<usize, (f32, f32)>,
    kept: FxHashMap<usize, ([f32; 2], u64)>,
    fractions: FxHashMap<usize, (f32, u64)>,
    pub fraction_changed: bool,
}

impl Offsets {
    pub fn begin(&mut self) {
        self.visit += 1;
        self.ends.clear();
        self.pending.clear();
        self.control_adjust.clear();
        self.fraction_changed = false;
    }

    pub const fn visit(&self) -> u64 {
        self.visit
    }

    pub fn push_adjust(&mut self, id: usize, axis: usize, value: f32) {
        self.pending.push((id, axis, value));
    }

    pub fn push_control_adjust(&mut self, control: usize, value: f32) {
        self.control_adjust.push((control, value));
    }

    #[cfg(test)]
    pub fn pending_for(&self, id: usize, axis: usize) -> Option<f32> {
        self.pending
            .iter()
            .rev()
            .find(|&&(p_id, p_axis, _)| p_id == id && p_axis == axis)
            .map(|&(_, _, val)| val)
    }

    /// Forgets the ones this visit did not have: one that comes back starts
    /// again.
    pub fn end(&mut self) {
        let visit = self.visit;
        self.kept.retain(|_, (_, seen)| *seen == visit);
        self.fractions.retain(|_, (_, seen)| *seen == visit);
    }

    /// Current collapse fraction for `id`, or `0.0` before layout computes it.
    pub fn fraction(&mut self, id: usize) -> f32 {
        let entry = self.fractions.entry(id).or_insert((0.0, self.visit));
        entry.1 = self.visit;
        entry.0
    }

    /// Records the collapse fraction computed from layout for `id`, marking
    /// `fraction_changed` when it differs past tolerance.
    pub fn record_fraction(&mut self, id: usize, frac: f32) {
        let entry = self.fractions.entry(id).or_insert((0.0, self.visit));
        entry.1 = self.visit;
        if (entry.0 - frac).abs() >= COLLAPSE_FRAC_EPS {
            entry.0 = frac;
            self.fraction_changed = true;
        }
    }

    /// Where `scroll` is on each axis.
    pub fn place(&mut self, scroll: &Scroll) -> [f32; 2] {
        let mut own = [0.0; 2];
        if scroll.along.contains(&Along::Own) {
            let kept = self.kept.entry(scroll.id).or_default();
            kept.1 = self.visit;
            own = kept.0;
        }
        std::array::from_fn(|i| match scroll.along[i] {
            Along::Still => 0.0,
            Along::Own => own[i],
            Along::At(at) | Along::Kept(at, _) => at,
        })
    }
}

/// An axis something can move.
#[derive(Clone, Copy)]
pub(super) struct Axis {
    pub at: f32,
    /// How far it goes.
    pub most: f32,
    /// The control that keeps it, or none for the host.
    pub control: Option<usize>,
}

/// An element of the last frame that a person can scroll.
pub(super) struct Scroller {
    id: usize,
    pub axes: [Option<Axis>; 2],
    pub snap: Snap,
    pub snap_spring: Option<MotionCurve>,
    pub page: Option<(i64, usize)>,
    pub page_count: Option<i64>,
    pub end_threshold: Option<f32>,
    pub end_reached: Option<usize>,
    pub pull_refresh: bool,
    pub refresh: Option<usize>,
    /// Sorted, clamped child start offsets per axis for [`Snap::Item`].
    item_bounds: [Vec<f32>; 2],
    /// Its box in the window, and what of it the ones around it show.
    pub view: Rect,
    pub seen: Rect,
    /// The one around it.
    pub parent: Option<usize>,
}

/// Sub-pixel tolerance for "already on a snap boundary".
const SNAP_EPS: f32 = 0.5;
/// Position settle gate (px) for an in-flight snap spring.
const SNAP_EPS_POS: f32 = 0.5;
/// Velocity settle gate (px/s) for an in-flight snap spring.
const SNAP_EPS_VEL: f32 = 2.0;
/// Renders of quiet (no wheel/trackpad input) before a snapped view settles.
const SETTLE_FRAMES: u64 = 4;
/// Fling velocity (px/s) above which release projects one boundary ahead.
const FLING_VELOCITY: f32 = 150.0;
/// Default snap spring (`210 / 20`, zero initial velocity), matching the interpreter.
const DEFAULT_SNAP_SPRING: MotionCurve = MotionCurve {
    kind: MotionCurve::SPRING,
    params: [210.0, 20.0, 0.0],
};
/// Elastic pull-to-refresh asymptote (logical px), matching the interpreter.
const PULL_MAX: f32 = 120.0;
/// Pull-to-refresh release trigger threshold (logical px), matching the interpreter.
pub(super) const PULL_THRESHOLD: f32 = 56.0;
/// Position settle gate (px) for an in-flight pull spring.
const PULL_EPS_POS: f32 = 0.5;
/// Velocity settle gate (px/s) for an in-flight pull spring.
const PULL_EPS_VEL: f32 = 2.0;

/// An in-flight pull-region spring retracting or resting a `pull_refresh` view.
#[derive(Clone, Copy)]
struct PullAnim {
    motion: Motion,
}

/// Elastic pull height for a raw downward over-drag in logical px.
fn pull_elastic(raw: f32) -> f32 {
    if raw <= 0.0 {
        0.0
    } else {
        PULL_MAX * raw / (raw + PULL_MAX)
    }
}

/// Draws the default pull-to-refresh ring centered in the revealed gap.
pub(super) fn push_pull_indicator(
    frame: &mut RenderFrame,
    clip: Rect,
    gap_px: f32,
    progress: f32,
    active: bool,
) {
    let r = (gap_px * 0.28).clamp(3.0, 11.0);
    let cx = clip.x + clip.width / 2.0;
    let cy = clip.y + gap_px / 2.0;
    let opacity = if active { 1.0 } else { progress };
    frame.push_decorated(DecoratedBox {
        base: BoxInstance {
            rect: [cx - r, cy - r, 2.0 * r, 2.0 * r],
            color: [0.0; 4],
            radii: [r; 4],
            transform: Transform::IDENTITY,
            smooth: 0.0,
        },
        border_width: 2.0,
        border_color: [0.85, 0.84, 0.88, 1.0],
        opacity,
        dirty: true,
        ..Default::default()
    });
}

/// An in-flight spring snap glide for one `ScrollView`.
#[derive(Clone, Copy)]
struct SnapAnim {
    axis: usize,
    control: Option<usize>,
    motion: Motion,
    target: f32,
}

impl Scroller {
    pub fn new(
        placed: &Placed,
        most: [f32; 2],
        [view, seen]: [Rect; 2],
        parent: Option<usize>,
        item_bounds: [Vec<f32>; 2],
    ) -> Option<Self> {
        let movable = |i: usize| {
            let control = match placed.scroll.along[i] {
                Along::Still | Along::At(_) => return None,
                Along::Own => None,
                Along::Kept(_, control) => Some(control),
            };
            Some(Axis {
                at: placed.at[i],
                most: most[i],
                control,
            })
        };
        let axes = [movable(0), movable(1)];
        (axes.iter().any(Option::is_some) || placed.scroll.pull_refresh).then_some(Self {
            id: placed.scroll.id,
            axes,
            snap: placed.scroll.snap,
            snap_spring: placed.scroll.snap_spring,
            page: placed.scroll.page,
            page_count: placed.scroll.page_count,
            end_threshold: placed.scroll.end_threshold,
            end_reached: placed.scroll.end_reached,
            pull_refresh: placed.scroll.pull_refresh,
            refresh: placed.scroll.refresh,
            item_bounds,
            view,
            seen,
            parent,
        })
    }

    fn can_go(&self, by: [f32; 2]) -> bool {
        let moves = |(axis, by): (&Option<Axis>, f32)| {
            axis.is_some_and(|axis| can_scroll(axis.at, by, axis.most))
        };
        self.axes.iter().zip(by).any(moves)
    }

    /// The scrollable axis with travel (`most > 0`), vertical preferred.
    fn scrollable_axis(&self) -> Option<(usize, Axis, f32)> {
        let vp = [self.view.width, self.view.height];
        [1, 0].into_iter().find_map(|i| {
            let axis = self.axes[i].filter(|a| a.most > 0.0)?;
            Some((i, axis, vp[i]))
        })
    }

    /// Page index corresponding to `offset` within viewport extent `vp`.
    fn page_for_offset(&self, offset: f32, vp: f32) -> i64 {
        #[allow(clippy::cast_possible_truncation)]
        let raw = (offset / vp).round() as i64;
        match self.page_count {
            Some(count) if count > 0 => raw.clamp(0, count - 1),
            _ => raw.max(0),
        }
    }

    /// Nearest rest offset on axis `i` without fling projection.
    fn snap_target(&self, i: usize, cur: f32, most: f32, vp: f32) -> Option<f32> {
        match self.snap {
            Snap::None => None,
            Snap::Page => {
                if vp <= 0.0 {
                    return None;
                }
                #[allow(clippy::cast_precision_loss)]
                let page = self.page_for_offset(cur, vp) as f32;
                Some((page * vp).clamp(0.0, most))
            }
            Snap::Item => self.item_bounds[i]
                .iter()
                .copied()
                .min_by(|a, b| (a - cur).abs().total_cmp(&(b - cur).abs()))
                .map(|v| v.clamp(0.0, most)),
        }
    }

    /// Target offset on release, projecting one boundary in the fling direction
    /// when `|vel|` exceeds [`FLING_VELOCITY`].
    fn snap_settle_target(&self, i: usize, cur: f32, most: f32, vp: f32, vel: f32) -> Option<f32> {
        // A fling can advance at most one boundary from the nearest one.
        // Include both neighbors of the two pages bracketing the offset.
        let pages;
        let bounds: &[f32] = match self.snap {
            Snap::None => return None,
            Snap::Item => &self.item_bounds[i],
            Snap::Page => {
                if vp <= 0.0 {
                    return None;
                }
                #[allow(clippy::cast_precision_loss)]
                let last = self
                    .page_count
                    .filter(|&count| count > 0)
                    .map_or(most, |count| most.min((count - 1) as f32 * vp));
                let start = ((cur.clamp(0.0, last) / vp).floor() - 1.0).max(0.0);
                pages = [0.0, 1.0, 2.0, 3.0].map(|delta| ((start + delta) * vp).min(last));
                &pages
            }
        };
        if bounds.is_empty() {
            return None;
        }
        let nearest = bounds
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| (**a - cur).abs().total_cmp(&(**b - cur).abs()))
            .map(|(idx, _)| idx)?;
        let target = if vel > FLING_VELOCITY {
            bounds
                .iter()
                .position(|&b| b > cur + SNAP_EPS)
                .unwrap_or(nearest)
        } else if vel < -FLING_VELOCITY {
            bounds
                .iter()
                .rposition(|&b| b < cur - SNAP_EPS)
                .unwrap_or(nearest)
        } else {
            nearest
        };
        let target = target.clamp(nearest.saturating_sub(1), nearest + 1);
        Some(bounds[target].clamp(0.0, most))
    }
}

/// Something in an element that scrolls, by what a reader knows it by, for that
/// one to bring it into view.
pub(super) struct Reachable {
    pub id: AccessId,
    /// Its box in the window.
    pub rect: Rect,
    pub view: usize,
}

/// A press that scrolls as it moves.
#[derive(Clone, Copy)]
pub(super) struct Drag {
    pointer: PointerId,
    from: (f32, f32),
    pub id: usize,
    axes: [Option<Axis>; 2],
    /// Latest offset computed during this drag, for release snapping even
    /// before the next frame repaints.
    last_at: [f32; 2],
    /// Whether it is still a press on something that taps.
    pub waits: bool,
    pull_refresh: bool,
    refresh: Option<usize>,
}

/// What scrolls in the last frame, and what scrolls it.
#[derive(Default)]
pub(super) struct Scrolling {
    pub corrected: bool,
    /// Whether a snapped view is waiting for quiet renders to settle.
    pub pending_snap: bool,
    /// In-flight spring snap animations keyed by scroller id.
    snap_anims: FxHashMap<usize, SnapAnim>,
    /// Scroller ids currently past their `end_threshold` and already fired.
    end_reached_fired: FxHashSet<usize>,
    /// Current elastic pull-region height (logical px) keyed by scroller id.
    pub(super) pull_distance: FxHashMap<usize, f32>,
    /// In-flight pull-region retract springs keyed by scroller id.
    pull_anims: FxHashMap<usize, PullAnim>,
    /// Last synced or reflected `page` value keyed by scroller id.
    page_last: FxHashMap<usize, i64>,
    frame_seq: u64,
    quiet: FxHashMap<usize, u64>,
    vel: FxHashMap<usize, f32>,
    vel_last: FxHashMap<usize, (f32, u64)>,
    /// What a person can scroll, each before what is in it.
    pub scrollers: Vec<Scroller>,
    /// What a reader can bring into view.
    pub reachable: Vec<Reachable>,
    /// Whether a reader goes through the frames. What is out of sight is in
    /// them then, as it goes through what there is and not through what shows.
    pub read: bool,
    /// The press that scrolls, or may.
    pub drag: Option<Drag>,
}

impl Scrolling {
    /// Whether a snapped or pull-refresh view is waiting to settle or animating.
    pub(super) fn is_settling(&self) -> bool {
        self.pending_snap || !self.snap_anims.is_empty() || !self.pull_anims.is_empty()
    }
}

/// Where axis `i` of the element `id` goes.
type Move = (usize, usize, Axis, f32);

/// The two sides of a box along each axis.
fn sides(r: Rect) -> [[f32; 2]; 2] {
    [[r.x, r.x + r.width], [r.y, r.y + r.height]]
}

impl<V: View> Runtime<V> {
    /// Bring bound offsets back into range after painting, leaving half a
    /// pixel for integer bindings that round to the nearest pixel.
    pub(super) fn settle_offsets(&mut self) {
        let offsets = &mut self.scene.offsets;
        let mut changed = false;
        while let Some((id, axis, end)) = offsets.pending.pop() {
            changed |= offsets.set(id, axis, end);
        }
        while let Some((control, value)) = offsets.control_adjust.pop() {
            Self::report_overflow(self.view.input(Input::Slide {
                control,
                value: f64::from(value),
            }));
            changed = true;
        }
        for (&control, &(at, end)) in &offsets.ends {
            if at > end + OFFSET_SLACK {
                Self::report_overflow(self.view.input(Input::Slide {
                    control,
                    value: f64::from(end),
                }));
                changed = true;
            }
        }
        changed |= offsets.fraction_changed;
        changed |= self.scene.row_metrics_changed;
        // Keep this frame's layout until the next visit. The offset is
        // current, but labels and other readers still show the drawn value.
        self.dirty |= changed;
        self.scrolling.corrected = changed;
    }

    fn write_axis(&mut self, id: usize, axis: usize, control: Option<usize>, value: f32) {
        match control {
            Some(control) => self.send_input(Input::Slide {
                control,
                value: f64::from(value),
            }),
            None => {
                if self.scene.offsets.set(id, axis, value) {
                    self.dirty = true;
                    self.refresh_rows();
                }
            }
        }
    }

    /// Reflects `page` for `id` from `offset` and records it in `page_last`
    /// so `sync_page_offsets` does not fight scrolling.
    fn reflect_page(
        &mut self,
        id: usize,
        page_binding: Option<(i64, usize)>,
        page_count: Option<i64>,
        offset: f32,
        vp: f32,
    ) {
        let Some((current, control)) = page_binding else {
            return;
        };
        if vp <= 0.0 {
            return;
        }
        #[allow(clippy::cast_possible_truncation)]
        let raw = (offset / vp).round() as i64;
        let page = match page_count {
            Some(count) if count > 0 => raw.clamp(0, count - 1),
            _ => raw.max(0),
        };
        if page != current {
            #[allow(clippy::cast_precision_loss)]
            self.send_input(Input::Slide {
                control,
                value: page as f64,
            });
        }
        self.scrolling.page_last.insert(id, page);
    }

    /// Edge-triggered reverse sync for `page`: when the view updates `page`,
    /// jump the scroll offset to that page and cancel any running snap glide.
    pub(super) fn sync_page_offsets(&mut self) {
        let mut updates: Vec<(usize, usize, Option<usize>, f32, i64)> = Vec::new();
        for s in &self.scrolling.scrollers {
            let Some((page, _)) = s.page else {
                continue;
            };
            if self.scrolling.page_last.get(&s.id) == Some(&page) {
                continue;
            }
            if let Some((i, axis, vp)) = s.scrollable_axis()
                && vp > 0.0
            {
                let clamped = match s.page_count {
                    Some(count) if count > 0 => page.clamp(0, count - 1),
                    _ => page.max(0),
                };
                #[allow(clippy::cast_precision_loss)]
                let target = (clamped as f32 * vp).clamp(0.0, axis.most);
                updates.push((s.id, i, axis.control, target, page));
            } else {
                self.scrolling.page_last.insert(s.id, page);
            }
        }
        for (id, i, control, target, page) in updates {
            self.scrolling.snap_anims.remove(&id);
            self.scrolling.quiet.remove(&id);
            self.scrolling.page_last.insert(id, page);
            if let Some(axis) = self
                .scrolling
                .scrollers
                .iter_mut()
                .find(|s| s.id == id)
                .and_then(|s| s.axes[i].as_mut())
            {
                axis.at = target;
            }
            self.write_axis(id, i, control, target);
        }
    }

    /// Starts a spring glide from `cur` to `target`, or pins immediately under
    /// reduced motion. Reflects `page` immediately so pagination leads the glide.
    #[allow(clippy::too_many_arguments)]
    fn begin_snap(
        &mut self,
        id: usize,
        i: usize,
        axis: Axis,
        vp: f32,
        cur: f32,
        target: f32,
        curve: MotionCurve,
        page_binding: Option<(i64, usize)>,
        page_count: Option<i64>,
    ) {
        self.scrolling.vel.remove(&id);
        self.scrolling.vel_last.remove(&id);
        if (cur - target).abs() < SNAP_EPS {
            self.scrolling.snap_anims.remove(&id);
            return;
        }
        self.reflect_page(id, page_binding, page_count, cur, vp);
        if self.window.reduced_motion {
            self.finish_snap(id, i, axis.control, target, vp, page_binding, page_count);
        } else {
            let now_ms = u32::try_from(self.now_ms).unwrap_or(u32::MAX);
            self.scrolling.snap_anims.insert(
                id,
                SnapAnim {
                    axis: i,
                    control: axis.control,
                    motion: Motion {
                        from: cur,
                        to: target,
                        start_ms: now_ms,
                        curve,
                    },
                    target,
                },
            );
        }
    }

    /// Pins `id` to the exact snap target and removes its active spring.
    #[allow(clippy::too_many_arguments)]
    fn finish_snap(
        &mut self,
        id: usize,
        i: usize,
        control: Option<usize>,
        target: f32,
        vp: f32,
        page_binding: Option<(i64, usize)>,
        page_count: Option<i64>,
    ) {
        self.scrolling.snap_anims.remove(&id);
        self.write_axis(id, i, control, target);
        self.reflect_page(id, page_binding, page_count, target, vp);
    }

    /// Advances every in-flight snap spring by one frame using `self.now_ms`.
    pub(super) fn advance_snap_anims(&mut self) {
        if self.scrolling.snap_anims.is_empty() {
            return;
        }
        let drag_id = self.scrolling.drag.filter(|d| !d.waits).map(|d| d.id);
        let now = u32::try_from(self.now_ms).unwrap_or(u32::MAX);
        let active: Vec<(usize, SnapAnim)> = self
            .scrolling
            .snap_anims
            .iter()
            .map(|(&id, &anim)| (id, anim))
            .collect();
        for (id, anim) in active {
            if drag_id == Some(id) {
                self.scrolling.snap_anims.remove(&id);
                continue;
            }
            let Some((vp, page_binding, page_count)) = self
                .scrolling
                .scrollers
                .iter()
                .find(|s| s.id == id)
                .map(|s| {
                    (
                        [s.view.width, s.view.height][anim.axis],
                        s.page,
                        s.page_count,
                    )
                })
            else {
                self.scrolling.snap_anims.remove(&id);
                continue;
            };
            if anim
                .motion
                .is_settled_with_eps(now, SNAP_EPS_POS, SNAP_EPS_VEL)
            {
                self.finish_snap(
                    id,
                    anim.axis,
                    anim.control,
                    anim.target,
                    vp,
                    page_binding,
                    page_count,
                );
            } else {
                let sample = anim.motion.sample(now);
                self.write_axis(id, anim.axis, anim.control, sample);
                self.reflect_page(id, page_binding, page_count, sample, vp);
            }
        }
    }

    /// Moves each of these axes, if it is not there already.
    fn scroll_all(&mut self, moves: impl IntoIterator<Item = Move>) {
        let mut own = false;
        for (id, i, axis, to) in moves {
            if to.to_bits() == axis.at.to_bits() {
                continue;
            }
            match axis.control {
                Some(control) => self.send_input(Input::Slide {
                    control,
                    value: f64::from(to),
                }),
                None => own |= self.scene.offsets.set(id, i, to),
            }
        }
        if own {
            self.dirty = true;
            self.refresh_rows();
        }
    }

    /// Turns a wheel, or moves two fingers, over what scrolls: the innermost
    /// that can go that way, or else the innermost, which stays where it is.
    pub(super) fn wheel(&mut self, event: &InputEvent) {
        let line = match (event.kind, &event.payload) {
            (EventKind::Wheel, Some(InputPayload::Wheel { precise: true, .. }))
            | (EventKind::Scroll, _) => 1.0,
            _ => WHEEL_LINE_PX,
        };
        let by = [event.delta.0 * line, event.delta.1 * line];
        // A field with more lines than it shows is inside whatever scrolls it.
        if self.wheel_field(event.pos, by[1]) {
            return;
        }
        let over = self
            .scrolling
            .scrollers
            .iter()
            .skip(self.layers.scrollers)
            .rev()
            .find(|s| s.seen.contains(event.pos.0, event.pos.1) && s.can_go(by));
        let Some(over) = over else {
            return;
        };
        let id = over.id;
        let snapped = over.snap != Snap::None;
        let page_info = over
            .scrollable_axis()
            .map(|(i, _, vp)| (i, vp, over.page, over.page_count));
        let moves = over.axes.into_iter().zip(by).enumerate();
        let computed: Vec<Move> = moves
            .filter_map(|(i, (axis, by))| {
                let axis = axis?;
                Some((id, i, axis, scrolled(axis.at, by, axis.most)))
            })
            .collect();
        let page_offset = page_info.and_then(|(i, vp, binding, count)| {
            computed
                .iter()
                .find(|&&(_, ax, _, _)| ax == i)
                .map(|&(_, _, _, to)| (to, vp, binding, count))
        });
        if snapped {
            self.scrolling.snap_anims.remove(&id);
        }
        self.scroll_all(computed);
        if let Some((offset, vp, binding, count)) = page_offset {
            self.reflect_page(id, binding, count, offset, vp);
        }
        if snapped {
            self.scrolling.quiet.insert(id, self.scrolling.frame_seq);
            self.scrolling.pending_snap = true;
        }
    }

    /// Begins to scroll what is under a press, unless what it is on takes it. On
    /// something that only taps it waits for the press to go far enough to be no
    /// tap.
    pub(super) fn grab(&mut self, event: &InputEvent) {
        let handlers = &self.scene.tree.handlers;
        let answers = |item: &Item, to: &[Event]| {
            let on = handlers.get(item.on.start..item.on.end);
            on.is_some_and(|on| on.iter().any(|(event, _)| to.contains(event)))
        };
        let (mut claimed, mut waits) = (false, true);
        let over = self.items.iter().skip(self.layers.floor);
        for item in over.filter(|item| item.takes(event.pos)) {
            let (taps, drags) = match item.kind {
                Use::Actions => (
                    answers(item, &[Event::Tap, Event::Down]),
                    answers(item, &[Event::DragStart, Event::Drag, Event::DragOut]),
                ),
                _ => (true, true),
            };
            claimed |= !item.through && (taps || drags);
            waits &= !drags;
        }
        // One that holds the thing that taps, as a list that takes the arrow
        // keys does, does not keep the press from scrolling what is in it.
        if let Some(focused) = self.focusable_at(event.pos) {
            waits &= !answers(&self.items[focused], &[Event::Tap, Event::Down]);
        }
        self.scrolling.drag = None;
        if claimed && !waits {
            return;
        }
        let under = |s: &&Scroller| s.seen.contains(event.pos.0, event.pos.1);
        let drag = self
            .scrolling
            .scrollers
            .iter()
            .skip(self.layers.scrollers)
            .rev()
            .find(under)
            .map(|s| Drag {
                pointer: event.pointer,
                from: event.pos,
                id: s.id,
                axes: s.axes,
                last_at: std::array::from_fn(|i| s.axes[i].map_or(0.0, |a| a.at)),
                waits: claimed,
                pull_refresh: s.pull_refresh,
                refresh: s.refresh,
            });
        if let Some(d) = drag {
            self.scrolling.pull_anims.remove(&d.id);
        }
        self.scrolling.drag = drag;
    }

    /// Moves what a press took hold of along with it.
    pub(super) fn pull(&mut self, event: &InputEvent) {
        let Some(mut drag) = self
            .scrolling
            .drag
            .filter(|drag| drag.pointer == event.pointer)
        else {
            return;
        };
        let by = [event.pos.0 - drag.from.0, event.pos.1 - drag.from.1];
        if drag.waits {
            if by[0].hypot(by[1]) <= TAP_SLOP {
                return;
            }
            // It is no tap any more.
            drag.waits = false;
            self.scrolling.drag = Some(drag);
            self.press = None;
            self.touched();
        }
        let now = |id: usize, i: usize| {
            let scroller = self.scrolling.scrollers.iter().find(|s| s.id == id)?;
            scroller.axes[i].map(|axis| axis.at)
        };
        let mut last_at = drag.last_at;
        let mut moves: Vec<Move> = Vec::new();
        for (i, (axis, by)) in drag.axes.into_iter().zip(by).enumerate() {
            let Some(from) = axis else { continue };
            let Some(cur) = now(drag.id, i) else { continue };
            let to = scrolled(from.at, by, from.most);
            last_at[i] = to;
            moves.push((drag.id, i, Axis { at: cur, ..from }, to));
        }
        drag.last_at = last_at;
        self.scrolling.drag = Some(drag);
        self.scrolling.snap_anims.remove(&drag.id);
        let page_info = self
            .scrolling
            .scrollers
            .iter()
            .find(|s| s.id == drag.id)
            .and_then(|s| {
                s.scrollable_axis()
                    .map(|(i, _, vp)| (i, vp, s.page, s.page_count))
            });
        if let Some((axis_idx, _, _, _)) = page_info {
            let offset = last_at[axis_idx];
            if let Some((prev_off, prev_t)) = self.scrolling.vel_last.get(&drag.id).copied() {
                let dt = event.time_ms.saturating_sub(prev_t);
                if dt > 0 {
                    #[allow(clippy::cast_precision_loss)]
                    let vel = (offset - prev_off) / (dt as f32 / 1000.0);
                    self.scrolling.vel.insert(drag.id, vel);
                }
            }
            self.scrolling
                .vel_last
                .insert(drag.id, (offset, event.time_ms));
        }
        self.scroll_all(moves);
        if drag.pull_refresh {
            let start_y = drag.axes[1].map_or(0.0, |a| a.at);
            let over = (by[1] - start_y).max(0.0);
            if over > 0.0 {
                self.scrolling.pull_anims.remove(&drag.id);
                self.scrolling
                    .pull_distance
                    .insert(drag.id, pull_elastic(over));
                self.dirty = true;
            } else if self.scrolling.pull_distance.remove(&drag.id).is_some() {
                self.dirty = true;
            }
        }
        if let Some((axis_idx, vp, binding, count)) = page_info {
            self.reflect_page(drag.id, binding, count, last_at[axis_idx], vp);
        }
    }

    /// Releases a pull-to-refresh drag: past [`PULL_THRESHOLD`] fire `refresh`,
    /// then retract the pull region to `0`.
    pub(super) fn pull_release(&mut self, drag: Drag) {
        if !drag.pull_refresh {
            return;
        }
        let pull = self
            .scrolling
            .pull_distance
            .get(&drag.id)
            .copied()
            .unwrap_or(0.0);
        if pull >= PULL_THRESHOLD
            && let Some(action) = drag.refresh
        {
            self.run(action, &Details::default());
        }
        self.begin_pull_settle(drag.id);
    }

    /// Retract the gap immediately when motion is reduced.
    fn begin_pull_settle(&mut self, id: usize) {
        let from = self
            .scrolling
            .pull_distance
            .get(&id)
            .copied()
            .unwrap_or(0.0);
        if from <= 0.0 || self.window.reduced_motion {
            self.dirty |= from > 0.0;
            self.scrolling.pull_anims.remove(&id);
            self.scrolling.pull_distance.remove(&id);
            return;
        }
        let now_ms = u32::try_from(self.now_ms).unwrap_or(u32::MAX);
        self.scrolling.pull_anims.insert(
            id,
            PullAnim {
                motion: Motion {
                    from,
                    to: 0.0,
                    start_ms: now_ms,
                    curve: DEFAULT_SNAP_SPRING,
                },
            },
        );
        self.dirty = true;
    }

    /// Advances every in-flight pull-region spring by one frame using `self.now_ms`.
    pub(super) fn advance_pull_anims(&mut self) {
        if self.scrolling.pull_anims.is_empty() {
            return;
        }
        let now = u32::try_from(self.now_ms).unwrap_or(u32::MAX);
        let distance = &mut self.scrolling.pull_distance;
        self.scrolling.pull_anims.retain(|&id, anim| {
            if anim
                .motion
                .is_settled_with_eps(now, PULL_EPS_POS, PULL_EPS_VEL)
            {
                distance.remove(&id);
                false
            } else {
                distance.insert(id, anim.motion.sample(now).max(0.0));
                true
            }
        });
        self.dirty = true;
    }

    /// Fires `end_reached` once for any `ScrollView` whose visible bottom has
    /// crossed `end_threshold` of its content, debounced until the fraction
    /// falls back below the threshold (so appending items re-arms it).
    pub(super) fn fire_end_reached(&mut self) {
        let mut fired = Vec::new();
        for s in &self.scrolling.scrollers {
            let (Some(threshold), Some(action)) = (s.end_threshold, s.end_reached) else {
                continue;
            };
            let Some((_, axis, vp)) = s.scrollable_axis() else {
                continue;
            };
            if axis.most <= 0.0 {
                continue;
            }
            let frac = (axis.at + vp) / (axis.most + vp);
            if frac >= threshold {
                if self.scrolling.end_reached_fired.insert(s.id) {
                    fired.push(action);
                }
            } else {
                self.scrolling.end_reached_fired.remove(&s.id);
            }
        }
        for action in fired {
            self.run(action, &Details::default());
        }
    }

    /// Begins a spring snap on `id` toward its target boundary when a drag finishes.
    pub(super) fn snap_release(&mut self, drag: Drag) {
        let id = drag.id;
        let vel = self.scrolling.vel.remove(&id).unwrap_or(0.0);
        self.scrolling.vel_last.remove(&id);
        let Some((i, axis, vp, target, curve, page_binding, page_count)) = self
            .scrolling
            .scrollers
            .iter()
            .find(|s| s.id == id)
            .and_then(|s| {
                if s.snap == Snap::None {
                    return None;
                }
                let (i, axis, vp) = s.scrollable_axis()?;
                let cur = drag.last_at[i];
                let target = s.snap_settle_target(i, cur, axis.most, vp, vel)?;
                Some((
                    i,
                    axis,
                    vp,
                    target,
                    s.snap_spring.unwrap_or(DEFAULT_SNAP_SPRING),
                    s.page,
                    s.page_count,
                ))
            })
        else {
            return;
        };
        let cur = drag.last_at[i];
        self.scrolling.quiet.remove(&id);
        self.begin_snap(
            id,
            i,
            axis,
            vp,
            cur,
            target,
            curve,
            page_binding,
            page_count,
        );
    }

    /// Once a snapped view has gone quiet for [`SETTLE_FRAMES`] renders without
    /// scroll input, start a spring glide to its nearest boundary.
    pub(super) fn settle_snaps(&mut self) {
        self.scrolling.frame_seq = self.scrolling.frame_seq.wrapping_add(1);
        self.scrolling.pending_snap = false;
        let drag_id = self.scrolling.drag.filter(|d| !d.waits).map(|d| d.id);
        let mut starts = Vec::new();
        let mut waiting = false;
        for s in &self.scrolling.scrollers {
            if s.snap == Snap::None
                || drag_id == Some(s.id)
                || self.scrolling.snap_anims.contains_key(&s.id)
            {
                continue;
            }
            let Some((i, axis, vp)) = s.scrollable_axis() else {
                continue;
            };
            if vp <= 0.0 {
                continue;
            }
            let Some(boundary) = s.snap_target(i, axis.at, axis.most, vp) else {
                continue;
            };
            if (axis.at - boundary).abs() < SNAP_EPS {
                continue;
            }
            let quiet = self
                .scrolling
                .quiet
                .get(&s.id)
                .map_or(SETTLE_FRAMES, |last| {
                    self.scrolling.frame_seq.saturating_sub(*last)
                });
            if quiet >= SETTLE_FRAMES {
                starts.push((
                    s.id,
                    i,
                    axis,
                    vp,
                    axis.at,
                    boundary,
                    s.snap_spring.unwrap_or(DEFAULT_SNAP_SPRING),
                    s.page,
                    s.page_count,
                ));
            } else {
                waiting = true;
            }
        }
        self.scrolling.pending_snap = waiting;
        for (id, i, axis, vp, cur, target, curve, page_binding, page_count) in starts {
            self.begin_snap(
                id,
                i,
                axis,
                vp,
                cur,
                target,
                curve,
                page_binding,
                page_count,
            );
        }
    }

    /// Scrolls what is around something until it shows, as far as that goes.
    fn show(&mut self, mut rect: Rect, view: usize) {
        let mut moves: Vec<Move> = Vec::new();
        let mut next = Some(view);
        while let Some(scroller) = next.and_then(|i| self.scrolling.scrollers.get(i)) {
            let view = sides(scroller.view);
            for (i, axis) in scroller.axes.into_iter().enumerate() {
                let Some(axis) = axis else { continue };
                let by = into_view(sides(rect)[i], view[i]);
                let to = scrolled(axis.at, by, axis.most);
                let went = axis.at - to;
                if i == 0 {
                    rect.x += went;
                } else {
                    rect.y += went;
                }
                moves.push((scroller.id, i, axis, to));
            }
            // What the ones around it have to show is what this one does.
            rect = rect.intersect(scroller.view);
            next = scroller.parent;
        }
        self.scroll_all(moves);
    }

    /// [`show`](Self::show)s the element a reader calls `id`.
    pub(super) fn show_told(&mut self, id: AccessId) {
        let found = self.scrolling.reachable.iter().rev().find(|r| r.id == id);
        if let Some((rect, view)) = found.map(|r| (r.rect, r.view)) {
            self.show(rect, view);
        }
    }

    /// [`show`](Self::show)s what has the keyboard, when it got it in a way that
    /// shows it.
    pub(super) fn show_focus(&mut self, target: Target) {
        let Some(item) = self.find(target).map(|at| &self.items[at]) else {
            return;
        };
        let [x, y, w, h] = item.rect;
        if let Some(view) = item.scroller {
            self.show(item.drawn.bounds_of(Rect::new(x, y, w, h)), view);
        }
    }
}

impl Offsets {
    /// Puts axis `i` of `id` at `to`, and says whether there is such a one.
    pub(super) fn set(&mut self, id: usize, i: usize, to: f32) -> bool {
        let kept = self.kept.get_mut(&id);
        kept.map(|(at, _)| at[i] = to).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scroller(
        snap: Snap,
        most: [f32; 2],
        view: Rect,
        item_bounds: [Vec<f32>; 2],
        page_count: Option<i64>,
    ) -> Scroller {
        let placed = Placed {
            scroll: Scroll {
                id: 1,
                along: [Along::Own, Along::Own],
                snap,
                snap_align: SnapAlign::Start,
                snap_spring: None,
                page: None,
                page_count,
                end_threshold: None,
                end_reached: None,
                pull_refresh: false,
                refresh: None,
                collapse_header: false,
                collapse_min: None,
            },
            at: [0.0, 0.0],
            content: [view.width + most[0], view.height + most[1]],
        };
        Scroller::new(&placed, most, [view, view], None, item_bounds).unwrap()
    }

    #[test]
    fn snap_none_never_returns_a_target() {
        let s = scroller(
            Snap::None,
            [600.0, 0.0],
            Rect::new(0.0, 0.0, 300.0, 200.0),
            [Vec::new(), Vec::new()],
            None,
        );
        assert_eq!(s.snap_target(0, 120.0, 600.0, 300.0), None);
        assert_eq!(s.snap_settle_target(0, 120.0, 600.0, 300.0, 500.0), None);
    }

    #[test]
    fn snap_page_settles_to_nearest_and_projects_fling() {
        let s = scroller(
            Snap::Page,
            [900.0, 0.0],
            Rect::new(0.0, 0.0, 300.0, 200.0),
            [Vec::new(), Vec::new()],
            None,
        );
        assert_eq!(s.snap_target(0, 120.0, 900.0, 300.0), Some(0.0));
        assert_eq!(s.snap_target(0, 180.0, 900.0, 300.0), Some(300.0));
        // Slow release stays on nearest.
        assert_eq!(
            s.snap_settle_target(0, 120.0, 900.0, 300.0, 50.0),
            Some(0.0)
        );
        // Forward fling advances one page past current offset.
        assert_eq!(
            s.snap_settle_target(0, 120.0, 900.0, 300.0, FLING_VELOCITY + 10.0),
            Some(300.0)
        );
        // Backward fling goes back one page.
        assert_eq!(
            s.snap_settle_target(0, 480.0, 900.0, 300.0, -(FLING_VELOCITY + 10.0)),
            Some(300.0)
        );
        // Clamped at the end.
        assert_eq!(
            s.snap_settle_target(0, 880.0, 900.0, 300.0, FLING_VELOCITY + 10.0),
            Some(900.0)
        );
    }

    #[test]
    fn snap_page_respects_page_count() {
        let s = scroller(
            Snap::Page,
            [1200.0, 0.0],
            Rect::new(0.0, 0.0, 300.0, 200.0),
            [Vec::new(), Vec::new()],
            Some(3),
        );
        assert_eq!(s.snap_target(0, 1000.0, 1200.0, 300.0), Some(600.0));
        assert_eq!(
            s.snap_settle_target(0, 1000.0, 1200.0, 300.0, FLING_VELOCITY + 1.0),
            Some(600.0)
        );
        let mut s = s;
        s.page_count = Some(i64::MAX);
        assert_eq!(
            s.snap_settle_target(0, 610.0, 750.0, 300.0, FLING_VELOCITY + 1.0),
            Some(750.0)
        );
        s.page_count = Some(3);
        assert_eq!(s.page_for_offset(1000.0, 300.0), 2);
        assert_eq!(s.page_for_offset(-50.0, 300.0), 0);
    }

    #[test]
    fn snap_item_settles_to_child_boundaries_and_respects_fling() {
        let s = scroller(
            Snap::Item,
            [500.0, 0.0],
            Rect::new(0.0, 0.0, 300.0, 100.0),
            [vec![0.0, 140.0, 320.0, 500.0], Vec::new()],
            None,
        );
        assert_eq!(s.snap_target(0, 100.0, 500.0, 300.0), Some(140.0));
        assert_eq!(
            s.snap_settle_target(0, 100.0, 500.0, 300.0, -(FLING_VELOCITY + 1.0)),
            Some(0.0)
        );
        assert_eq!(
            s.snap_settle_target(0, 150.0, 500.0, 300.0, FLING_VELOCITY + 1.0),
            Some(320.0)
        );
    }
}
