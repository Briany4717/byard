//! Scrolling: `ScrollView` offsets, snapping, paging and pull-to-refresh
//! (RFC-0005, RFC-0021).
//!
//! A scroll position is a `var` the app owns or an offset the interpreter
//! keeps for it. This is reading and writing that offset, the visible window
//! of a windowed list and the culling of rows outside it, the drag and wheel
//! bookkeeping, the snap points a release settles to (and the spring that
//! carries it there), paging, the end-of-list event, and the elastic
//! pull-to-refresh indicator.

use super::animation::pack_curve;
use super::{Interpreter, RenderNode};
use crate::Symbol;
use crate::diagnostics::Span;
use crate::interp::env::{Captured, Scope, SignalId, Value};
use crate::interp::reactive::ScopeId;
use crate::parser::ast::{Attr, AttrKind, Expr, Member};
use byard_core::controls::scroll::{
    DEFAULT_ROW_HEIGHT, OFFSET_SLACK, RowMetrics, can_scroll, offset_limit, scrolled,
};

/// RFC-0021 pull-to-refresh geometry, in logical px. The pull region resists with
/// a diminishing-returns curve that asymptotes to [`PULL_MAX`]; releasing past
/// [`PULL_THRESHOLD`] triggers a refresh and rests the indicator at [`PULL_REST`].
const PULL_MAX: f32 = 120.0;

pub(super) const PULL_THRESHOLD: f32 = 56.0;

const PULL_REST: f32 = 44.0;

/// One scrollable axis of a [`ScrollTarget`]: the `var` behind `offset.x` or
/// `offset.y` and how far it may travel (content extent − viewport, ≥ 0).
#[derive(Clone, Copy)]
pub(super) struct ScrollAxis {
    /// The signal backing this axis's offset component; the wheel/drag writes it.
    pub(super) sig: SignalId,
    /// Maximum scroll distance on this axis (content − viewport), clamped ≥ 0.
    pub(super) max: f32,
}

/// RFC-0021 `snap` mode: where a scroll settles after a fling/scroll goes quiet.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SnapMode {
    /// Free scrolling (`snap: none`, the default), never snaps.
    None,
    /// `snap: page`, settle to the nearest viewport-sized page.
    Page,
    /// `snap: item`, settle to the nearest direct-child boundary (the child
    /// offsets are precomputed into [`Interpreter::scroll_item_bounds`]).
    Item,
}

/// RFC-0021 `snap_align`: where the snapped item aligns within the viewport.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SnapAlign {
    /// Item's leading edge at the viewport's leading edge (default).
    Start,
    /// Item centred in the viewport.
    Center,
    /// Item's trailing edge at the viewport's trailing edge.
    End,
}

/// A wheel/drag-scrollable region recorded during render (RFC-0005
/// `ScrollView`). `dispatch_events` turns a wheel or a drag over `rect` into a
/// clamped write to whichever of `offset.x`/`offset.y` is a writable `var`.
#[derive(Clone, Copy)]
pub(super) struct ScrollTarget {
    /// Viewport rect in logical screen px (the wheel/drag hit region), as far
    /// as the views around it show it.
    pub(super) rect: crate::interp::intrinsics::Rect,
    /// Whether it takes the pointer only where something it holds is (`input:
    /// content`), which [`Interpreter::scroll_pieces`] says.
    pub(super) content_only: bool,
    /// The whole viewport, wherever the views around it have put it.
    pub(super) view: crate::interp::intrinsics::Rect,
    /// What moves it on its way to the window, if anything does: a drag is
    /// measured before that.
    pub(super) frame: Option<byard_core::frame::Transform>,
    /// The offsets the content was drawn at.
    pub(super) drawn_at: (f32, f32),
    /// The target of the scroll view around this one.
    pub(super) parent: Option<usize>,
    /// Horizontal axis, present when `offset.x` is a writable `var`.
    pub(super) x: Option<ScrollAxis>,
    /// Vertical axis, present when `offset.y` is a writable `var`.
    pub(super) y: Option<ScrollAxis>,
    /// The `ScrollView` element index, for firing engine scroll events
    /// (`end_reached`/`page_change`/`scroll_end`), RFC-0021.
    pub(super) elem: Option<u32>,
    /// RFC-0021 `snap` mode (`none`/`page`/`item`). For `item`, the
    /// `snap_align`-adjusted child boundaries live in
    /// [`Interpreter::scroll_item_bounds`], keyed by [`elem`](Self::elem).
    pub(super) snap: SnapMode,
    /// RFC-0021 `snap_spring` override, the packed curve driving the snap glide,
    /// or `None` for the engine default spring.
    pub(super) snap_spring: Option<byard_core::frame::MotionCurve>,
    /// RFC-0021 reflected `page:` var, written the current page index on a
    /// page-snap settle; a `page_change` fires when it changes.
    pub(super) page_sig: Option<SignalId>,
    /// RFC-0021 `end_threshold` (0..1): the fraction of the scrollable extent at
    /// which `end_reached` fires. `None` when no `end_reached` handler exists.
    pub(super) end_threshold: Option<f32>,
    /// RFC-0021 `pull_refresh`: overscrolling past the top drags an elastic pull
    /// region (see [`Interpreter::pull_distance`]); releasing past the threshold
    /// fires `refresh`. A pull view needs no `offset` var, the pull region is
    /// engine state, not the scroll offset.
    pub(super) pull_refresh: bool,
    /// RFC-0021 reflected `refreshing:` var, set `true` by the engine when a pull
    /// triggers a refresh; the app sets it back to `false` when its load finishes,
    /// which springs the indicator away.
    pub(super) refreshing_sig: Option<SignalId>,
}

/// Something a wheel may turn, where it was drawn. What is drawn over the rest
/// comes after it, so the last one under the pointer is the one it is on.
pub(super) struct WheelStop {
    area: HitArea,
    pub(super) turns: WheelTurns,
    /// The scroll view it is, or the one around it, by its place in
    /// [`Interpreter::scroll_targets`].
    pub(super) view: Option<usize>,
}

/// What a wheel turns in a [`WheelStop`].
pub(super) enum WheelTurns {
    /// The scroll view it is.
    View,
    /// A multiline field's text, while it can still move that way (RFC-0064).
    Field(Box<super::editing::FieldHandle>),
    /// A code editor's, likewise (RFC-0079).
    #[cfg_attr(not(feature = "code-editor"), allow(dead_code))]
    Code(super::WheelHandler),
    /// Nothing, nor anything under it: a modal overlay covers the window.
    Nothing,
}

/// Where something takes the pointer: a rect in the space it is laid out in,
/// what moves that on its way to the window, and the viewports that cut it.
#[derive(Clone, Copy)]
pub(super) struct HitArea {
    pub(super) rect: crate::interp::intrinsics::Rect,
    pub(super) frame: Option<byard_core::frame::Transform>,
    pub(super) clip: Option<u32>,
}

/// The last of `stops` under `pos`, which is the one drawn over the others.
fn topmost<'a>(
    interp: &Interpreter,
    stops: &'a [WheelStop],
    pos: (f32, f32),
) -> Option<&'a WheelStop> {
    stops.iter().rev().find(|stop| {
        let HitArea { rect, frame, clip } = stop.area;
        interp.router.hits_in_frame(rect, frame, clip, pos)
            && !stop.view.is_some_and(|index| {
                matches!(stop.turns, WheelTurns::View)
                    && interp
                        .scroll_targets
                        .get(index)
                        .is_some_and(|t| t.content_only)
                    && !interp.target_holds(index, pos)
            })
    })
}

/// An in-flight smooth snap (RFC-0021 §2): a spring driving one `ScrollView`
/// axis's offset signal to an exact page boundary. Seeded when scrolling settles
/// (drag release or scroll-quiet), advanced each `render` from the shared engine
/// clock, and dropped once [`Motion::is_settled_with_eps`] reports it has
/// arrived, at which point the offset is pinned to `target` and `scroll_end`
/// fires. Cancelled outright by any fresh scroll/drag on the same elem.
#[derive(Clone, Copy)]
pub(super) struct SnapAnim {
    /// The offset-axis signal the spring writes each frame.
    sig: SignalId,
    /// The spring itself (`from` = offset at settle, `to` = `target`).
    motion: byard_core::frame::Motion,
    /// The exact page boundary to pin the offset to on settle.
    target: f32,
}

/// The visible slice of a windowed `ScrollView` list (RFC-0005 windowed layout):
/// only rows `start..end` of a uniform-height list are built, laid out, and
/// emitted, with a leading/trailing [`Spacer`] standing in for the elided rows so
/// the content extent (and thus the scroll clamp) and every visible row's
/// position stay exact. Computed identically in the build and render passes from
/// the same offset, so the parallel flat-id cursor stays aligned.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct WindowSpec {
    /// The mounted rows already start at `start`, rather than at zero.
    recycled: bool,
    /// Index of the first materialised row.
    pub(super) start: usize,
    /// One past the last materialised row (`start..end` is the live slice).
    pub(super) end: usize,
    /// Estimated per-row extent in logical px.
    pub(super) row_height: f32,
    /// Leading spacer height covering rows `0..start`.
    pub(super) top_spacer: f32,
    /// Trailing spacer height covering rows `end..n`.
    pub(super) bottom_spacer: f32,
    /// Total row count.
    pub(super) n: usize,
    /// Owning `ScrollView` element uid for row metric lookup.
    pub(super) scroll_uid: u32,
    /// Vertical scroll offset used to compute this window.
    pub(super) offset_y: f32,
    /// Signal backing vertical scroll offset, when writable.
    pub(super) offset_y_sig: Option<SignalId>,
}

impl WindowSpec {
    pub(super) fn visible(self, len: usize) -> std::ops::Range<usize> {
        if self.recycled {
            0..len
        } else {
            self.start..self.end
        }
    }
}

/// The pool stores local slots. Spacers and an explicit loop index still
/// refer to positions in the full collection.
#[derive(Default)]
pub(super) struct RecycledRows {
    pub(super) window: Option<WindowSpec>,
    pub(super) indices: Vec<SignalId>,
    /// Last `Scope::changed` sequence for which a stateless keyed list was
    /// checked for duplicate keys. `None` while unchecked or unkeyed.
    pub(super) keyed_seq: Option<u64>,
    /// Deduplicated source indices when a stateless keyed `for` contains
    /// duplicate keys; `None` when every key is unique (`O(visible)` fast path).
    pub(super) unique_rows: Option<Vec<usize>>,
}

/// Shifts a hit rect by the accumulated scroll displacement and clips it to
/// the enclosing scroll viewport (RFC-0005): interaction follows the content
/// to its *on-screen* position, and content scrolled out of the viewport
/// stops being hittable, it is not visible, so it must not be tappable.
/// `r` moved by the scroll shift, not clipped or inflated: where the element
/// itself is drawn, which a pointer handler's `e.x` is relative to.
pub(super) fn shifted_rect(
    r: crate::interp::intrinsics::Rect,
    shift: (f32, f32),
) -> crate::interp::intrinsics::Rect {
    crate::interp::intrinsics::Rect::new(r.x + shift.0, r.y + shift.1, r.w, r.h)
}

impl Interpreter {
    /// Viewport clip to pass to [`scrolled_hit_rect`] for a hit region in the
    /// current router frame. When the region carries a non-identity transform
    /// frame, the router's `HitClip` stack clips the pointer in the clip's own
    /// frame instead of intersecting local coordinates with a window-space rect.
    pub(super) fn hit_clip_rect(
        &self,
        cull_clip: Option<byard_core::frame::Rect>,
    ) -> Option<byard_core::frame::Rect> {
        if self.router.current_frame().is_some() {
            None
        } else {
            cull_clip
        }
    }

    /// Tells the router where element `elem` is drawn when its hit area was
    /// grown past it (RFC-0003 E8), moved and clipped as its hit area is, so
    /// that a neighbour's grown area does not take a press on it. An element
    /// at least 44 by 44 has nothing to note.
    pub(super) fn note_hit_bounds(
        &mut self,
        elem: Option<u32>,
        rect: crate::interp::intrinsics::Rect,
        shift: (f32, f32),
        viewport: Option<byard_core::frame::Rect>,
    ) {
        use crate::interp::intrinsics::HIT_MIN;
        if let Some(elem) = elem
            && (rect.w < HIT_MIN || rect.h < HIT_MIN)
        {
            let clip = self.hit_clip_rect(viewport);
            self.router
                .note_bounds(elem, scrolled_hit_rect(rect, shift, clip));
        }
    }
}

pub(super) fn scrolled_hit_rect(
    r: crate::interp::intrinsics::Rect,
    shift: (f32, f32),
    viewport: Option<byard_core::frame::Rect>,
) -> crate::interp::intrinsics::Rect {
    let shifted = crate::interp::intrinsics::Rect::new(r.x + shift.0, r.y + shift.1, r.w, r.h);
    let Some(v) = viewport else {
        return shifted;
    };
    let x0 = shifted.x.max(v.x);
    let y0 = shifted.y.max(v.y);
    let x1 = (shifted.x + shifted.w).min(v.x + v.width);
    let y1 = (shifted.y + shifted.h).min(v.y + v.height);
    crate::interp::intrinsics::Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

/// One axis of a live [`ScrollDrag`]: the signal to write and its value at the
/// press, so the live offset is a pure function of the pointer travel.
#[derive(Clone, Copy)]
pub(super) struct ScrollDragAxis {
    /// The signal backing this axis's offset component, written as it moves.
    pub(super) sig: SignalId,
    /// The offset at the press; the live offset is this minus the pointer travel.
    start_offset: f32,
    /// Maximum scroll distance on this axis (content − viewport), clamped ≥ 0.
    pub(super) max: f32,
    /// Whether `sig` holds an `Int` (write back rounded) or a `Float`.
    is_int: bool,
}

/// A live drag-to-scroll gesture (RFC-0005 `ScrollView`): the content follows
/// the pointer between press and release. Captured at press so the offset is a
/// pure function of the pointer travel, no accumulated drift.
#[derive(Clone, Copy)]
pub(super) struct ScrollDrag {
    /// Pointer position at the press, in logical screen px.
    pub(super) start_pos: (f32, f32),
    /// The ancestor transform of the dragged `ScrollView`, if any.
    pub(super) frame: Option<byard_core::frame::Transform>,
    /// Horizontal axis, present when `offset.x` is a writable `var`.
    pub(super) x: Option<ScrollDragAxis>,
    /// Vertical axis, present when `offset.y` is a writable `var`.
    pub(super) y: Option<ScrollDragAxis>,
    /// The dragged `ScrollView` element (for RFC-0021 snap-settle activity).
    pub(super) elem: Option<u32>,
    /// RFC-0021 `pull_refresh`: whether the dragged view enables pull-to-refresh,
    /// so a downward over-drag at the top grows the pull region.
    pub(super) pull_refresh: bool,
    /// RFC-0021 reflected `refreshing:` var of the dragged view, set `true` when a
    /// release past the threshold triggers a refresh.
    pub(super) refreshing_sig: Option<SignalId>,
}

/// An in-flight pull-region spring (RFC-0021 pull-to-refresh): drives a
/// `ScrollView`'s [`pull_distance`](Interpreter::pull_distance) to `target`,
/// the indicator's rest height while refreshing, or `0` to retract it, advanced
/// each `render` from the engine clock like a [`SnapAnim`].
#[derive(Clone, Copy)]
pub(super) struct PullAnim {
    /// The spring (`from` = pull at release, `to` = `target`).
    motion: byard_core::frame::Motion,
    /// The exact pull distance to pin on settle (`0` retracts the indicator).
    target: f32,
}

/// The names a `ScrollView` reads a position of its own by, one for each axis.
/// No program can write them.
const OWN_OFFSET: [(&str, &str); 2] = [("x", "scroll x"), ("y", "scroll y")];

/// Which axes a `ScrollView` scrolls along, `(x, y)`: what its `axis` says, up
/// and down when it says nothing, and either when it depends on a value.
pub(super) fn scroll_axes(attrs: &[Attr]) -> (bool, bool) {
    let written = attrs.iter().any(|a| a.name.as_str() == "axis");
    match Interpreter::enum_prop(attrs, "axis") {
        Some("horizontal") => (true, false),
        Some("vertical") => (false, true),
        _ => (written, true),
    }
}

/// Whether an `offset` says where the axis is: in the pair, which gives both
/// unless it names them, or on its own (`offset.y: y`).
fn offset_written(attrs: &[Attr], axis: &str) -> bool {
    attrs
        .iter()
        .filter(|a| a.name.as_str() == "offset")
        .any(|a| match (&a.axis, &a.kind) {
            (Some(of), _) => of.as_str() == axis,
            (
                None,
                AttrKind::Prop {
                    value: Expr::Tuple(args, _),
                },
            ) if args.iter().any(|arg| arg.name.is_some()) => args
                .iter()
                .any(|arg| arg.name.as_ref().is_some_and(|n| n.as_str() == axis)),
            _ => true,
        })
}

impl Interpreter {
    /// Gives a `ScrollView` a position of its own on each axis it scrolls along
    /// and its `offset` leaves out, as if a `var` had been written there.
    /// `scope` is the names the element's attributes are read with.
    pub(super) fn own_offset(
        &mut self,
        attrs: &mut Vec<Attr>,
        scope: &mut Option<Captured>,
        span: Span,
    ) {
        let (x, y) = scroll_axes(attrs);
        for ((axis, name), along) in OWN_OFFSET.into_iter().zip([x, y]) {
            if !along || offset_written(attrs, axis) {
                continue;
            }
            let name = Symbol::intern(name);
            let outer = self.kept_open(&name);
            let sig = self
                .kept_take(&name)
                .unwrap_or_else(|| self.ctx.create_signal(Value::Float(0.0)));
            self.kept_note(&name, sig);
            self.kept_close(outer);
            if let Some(owning) = &mut self.owning {
                owning.vars.push(sig);
            }
            attrs.push(Attr {
                name: Symbol::intern("offset"),
                axis: Some(Symbol::intern(axis)),
                kind: AttrKind::Prop {
                    value: Expr::Ident(Symbol::intern(name.as_str()), span),
                },
                span,
            });
            let under = scope.take().unwrap_or_else(|| self.env.snapshot());
            let own = Box::new([(name, Value::Signal(sig))]);
            *scope = Some(Captured::new(Scope::over(under, own)));
        }
    }

    /// Report the offset actually drawn, even before the bound variable
    /// catches up with a shorter list at the end of this frame.
    pub(super) fn scroll_access(
        &self,
        attrs: &[Attr],
        at: (f32, f32),
        content: (f32, f32),
        room: (f32, f32),
    ) -> byard_core::access::AccessValue {
        let (sig_x, sig_y) = self.resolve_offset_sigs(attrs);
        let (horizontal, vertical) = scroll_axes(attrs);
        let axis = |at: f32, content: f32, room: f32, enabled: bool, bound: bool| {
            let max = if enabled || bound {
                (content - room).max(0.0)
            } else {
                0.0
            };
            (
                if bound && content > 0.0 {
                    at.min(max)
                } else {
                    at
                },
                max,
            )
        };
        let (x, max_x) = axis(at.0, content.0, room.0, horizontal, sig_x.is_some());
        let (y, max_y) = axis(at.1, content.1, room.1, vertical, sig_y.is_some());
        byard_core::access::AccessValue::Scroll { x, y, max_x, max_y }
    }

    /// The signals backing a `ScrollView`'s `offset.x` and `offset.y` (RFC-0005),
    /// each present when what that axis is written as is a `var`: a component
    /// of `offset: (panX, scrollY)`, of `offset: (y: scrollY)`, or an
    /// `offset.y: scrollY` of its own, which says it over the others, as it
    /// does for the value read ([`resolve_axis_pair`](Self::resolve_axis_pair)).
    /// An axis that is a literal or computed value yields `None` (it is inert
    /// to wheel/drag; the app drives it). Returned as `(x, y)`.
    pub(super) fn resolve_offset_sigs(
        &self,
        attrs: &[Attr],
    ) -> (Option<super::env::SignalId>, Option<super::env::SignalId>) {
        use crate::parser::ast::Expr;
        let var = |value: &Expr| -> Option<super::env::SignalId> {
            let Expr::Ident(name, _) = value else {
                return None;
            };
            match self.env.lookup(name) {
                Some(super::env::Value::Signal(sig)) => Some(*sig),
                _ => None,
            }
        };
        let written = |axis: Option<&str>| {
            attrs.iter().find_map(|a| match &a.kind {
                AttrKind::Prop { value }
                    if a.name.as_str() == "offset"
                        && a.axis.as_ref().map(Symbol::as_str) == axis =>
                {
                    Some(value)
                }
                _ => None,
            })
        };
        let pair = |index: usize, axis: &str| {
            let Some(Expr::Tuple(args, _)) = written(None) else {
                return None;
            };
            let arg = if args.iter().any(|a| a.name.is_some()) {
                args.iter()
                    .find(|a| a.name.as_ref().is_some_and(|n| n.as_str() == axis))
            } else {
                args.get(index)
            };
            arg.and_then(|a| var(&a.value))
        };
        let of = |index: usize, axis: &str| match written(Some(axis)) {
            Some(value) => var(value),
            None => pair(index, axis),
        };
        (of(0, "x"), of(1, "y"))
    }

    /// The visible row window of a windowed `ScrollView` (RFC-0005), or `None`
    /// when it is not `windowed`, its `row_height` is unset/≤ 0, or it has no
    /// uniform list child. The window brackets the viewport with a couple of
    /// overscan rows so a partially-scrolled row is always materialised. Computed
    /// from the *current* `offset.y`, and, because both passes read the same
    /// offset within one render, identically in build and render.
    pub(super) fn scroll_window(
        &mut self,
        sv_uid: u32,
        sv_attrs: &[Attr],
        child_count: usize,
    ) -> Option<WindowSpec> {
        if self.eval_bool_prop(sv_attrs, "windowed") != Some(true) {
            return None;
        }
        // Windowing stacks the elided rows as spacers above and below, so it is
        // a vertical list's. A view that scrolls sideways is laid out whole,
        // correctly, rather than windowed along the wrong axis.
        if matches!(
            Self::enum_prop(sv_attrs, "axis"),
            Some("horizontal" | "both")
        ) {
            return None;
        }
        let row_height = if sv_attrs.iter().any(|a| a.name.as_str() == "row_height") {
            self.eval_px_prop(sv_attrs, "row_height").unwrap_or(0.0)
        } else {
            DEFAULT_ROW_HEIGHT
        };
        // The rows to build are chosen before layout has run, so the viewport's
        // own height is not known yet. An explicit `height` is exact. Without
        // one the view's size comes from `grow`, its parent, or min/max, none
        // of which exist until the tree is laid out, so the bound is the window
        // itself: a viewport cannot show more rows than the window has room
        // for. That costs a few rows more than the view needs on a short list
        // area, and it can never leave the view blank.
        let viewport_h = self
            .eval_px_prop(sv_attrs, "height")
            .unwrap_or(self.viewport.1);
        let (_, offset_y) = self.resolve_axis_pair(sv_attrs, "offset", (0.0, 0.0));
        let (_, offset_y_sig) = self.resolve_offset_sigs(sv_attrs);
        let seq = self.frame_seq;
        let entry = self
            .row_metrics
            .entry(sv_uid)
            .or_insert_with(|| (RowMetrics::new(row_height, child_count), seq));
        entry.1 = seq;
        entry.0.sync(row_height, child_count);
        let win = entry.0.window(offset_y, viewport_h)?;
        Some(WindowSpec {
            recycled: false,
            start: win.range.start,
            end: win.range.end,
            row_height,
            top_spacer: win.top_spacer,
            bottom_spacer: win.bottom_spacer,
            n: child_count,
            scroll_uid: sv_uid,
            offset_y,
            offset_y_sig,
        })
    }

    /// Feeds laid-out heights of the visible slice back into `RowMetrics` and
    /// preserves the scroll anchor when rows strictly above the viewport change
    /// height.
    pub(super) fn record_measured_rows(&mut self, win: WindowSpec, heights: &[f32]) {
        let Some((metrics, seen)) = self.row_metrics.get_mut(&win.scroll_uid) else {
            return;
        };
        *seen = self.frame_seq;
        let (changed, anchor_shift) = metrics.record_batch(win.start, win.offset_y, heights);
        if !changed {
            return;
        }
        self.retained.invalidated = true;
        self.any_active = true;
        if anchor_shift.abs() > 0.5
            && let Some(sig) = win.offset_y_sig
        {
            let next = (self.peek_scroll(sig) + anchor_shift).max(0.0);
            self.write_scroll(sig, next);
        }
    }

    /// The transform a `ScrollView` child is drawn under: the one it inherits
    /// with its own `translate`, `scale` and `rotate` composed in, so culling
    /// looks at where it is drawn.
    pub(super) fn child_drawn_transform(
        &mut self,
        child: &RenderNode,
        child_id: byard_core::atlas::layout::AtlasNodeId,
        inherited: byard_core::frame::Transform,
    ) -> byard_core::frame::Transform {
        let RenderNode::Box {
            attrs,
            env_snapshot,
            ..
        } = child
        else {
            return inherited;
        };
        let moves = attrs.iter().any(|a| {
            matches!(a.name.as_str(), "translate" | "scale" | "rotate")
                && matches!(a.kind, AttrKind::Prop { .. })
        });
        let Ok(Some(r)) = self.atlas.resolved_rect(child_id) else {
            return inherited;
        };
        if !moves {
            return inherited;
        }
        let env_base = self.env.len();
        self.env.restore(env_snapshot.as_ref());
        let own = self.resolve_transform(
            attrs,
            crate::interp::intrinsics::Rect::new(r.x, r.y, r.width, r.height),
        );
        self.env.truncate(env_base);
        inherited.compose(&own)
    }

    /// Whether a `ScrollView` child's laid-out rectangle, mapped through the
    /// scroll-shifted `transform`, falls entirely outside `clip`, the emission-
    /// culling test (RFC-0005 §3.3). All four corners are transformed so a scaled
    /// ancestor is handled; an unknown rect is conservatively kept (never culled).
    /// `transform` is the one the child is drawn under, its own included
    /// ([`child_drawn_transform`](Self::child_drawn_transform)).
    pub(super) fn child_fully_clipped(
        &self,
        child_id: byard_core::atlas::layout::AtlasNodeId,
        transform: byard_core::frame::Transform,
        clip: byard_core::frame::Rect,
    ) -> bool {
        let Ok(Some(r)) = self.atlas.resolved_rect(child_id) else {
            return false;
        };
        let corners = [
            transform.apply_point([r.x, r.y]),
            transform.apply_point([r.x + r.width, r.y]),
            transform.apply_point([r.x, r.y + r.height]),
            transform.apply_point([r.x + r.width, r.y + r.height]),
        ];
        let min_x = corners.iter().map(|c| c[0]).fold(f32::INFINITY, f32::min);
        let max_x = corners
            .iter()
            .map(|c| c[0])
            .fold(f32::NEG_INFINITY, f32::max);
        let min_y = corners.iter().map(|c| c[1]).fold(f32::INFINITY, f32::min);
        let max_y = corners
            .iter()
            .map(|c| c[1])
            .fold(f32::NEG_INFINITY, f32::max);
        max_x <= clip.x
            || min_x >= clip.x + clip.width
            || max_y <= clip.y
            || min_y >= clip.y + clip.height
    }

    /// Resolves the RFC-0021 `snap_spring` prop into a packed spring curve, or
    /// `None` for the engine default. Reuses the `with`-animation curve grammar
    /// (`anim.spring(stiffness: …, damping: …)`); a malformed curve is reported
    /// and falls back to the default.
    pub(super) fn resolve_snap_spring(
        &mut self,
        attrs: &[Attr],
    ) -> Option<byard_core::frame::MotionCurve> {
        let value = attrs.iter().find_map(|a| match &a.kind {
            AttrKind::Prop { value } if a.name.as_str() == "snap_spring" => Some(value),
            _ => None,
        })?;
        match self.motion_spec(value) {
            Ok(spec) => Some(pack_curve(spec.curve)),
            Err(e) => {
                self.errors.push(e);
                None
            }
        }
    }

    /// Reads a scroll offset signal as an `f32` (an `Int` or `Float` `var`);
    /// anything else reads as the origin.
    pub(super) fn peek_scroll(&self, sig: SignalId) -> f32 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        match self.ctx.peek_signal_ref(sig) {
            Value::Int(n) => *n as f32,
            Value::Float(f) => *f as f32,
            _ => 0.0,
        }
    }

    /// Writes `value` back to a scroll offset signal, preserving its `Int`/`Float`
    /// kind so a whole-pixel `var off: Int` never becomes a `Float` mid-scroll.
    fn write_scroll(&mut self, sig: SignalId, value: f32) {
        #[allow(clippy::cast_possible_truncation)]
        let v = match self.ctx.peek_signal_ref(sig) {
            Value::Int(_) => Value::Int(value.round() as i64),
            _ => Value::Float(f64::from(value)),
        };
        self.set_scroll_offset(sig, v);
    }

    // Clamping and integer rounding can turn real input into a no-op.
    fn set_scroll_offset(&mut self, sig: SignalId, value: Value) {
        if self.ctx.peek_signal_ref(sig) != &value {
            self.write_var(sig, value);
        }
    }

    /// Whether the `index`th scroll view takes the pointer at `at`: inside its
    /// rectangle and, with `input: content`, on something it holds.
    pub(super) fn target_holds(&self, index: usize, at: (f32, f32)) -> bool {
        let holds = |r: &crate::interp::intrinsics::Rect| {
            at.0 >= r.x && at.0 < r.x + r.w && at.1 >= r.y && at.1 < r.y + r.h
        };
        self.scroll_targets
            .get(index)
            .is_some_and(|t| holds(&t.rect) && !t.content_only)
            || self
                .scroll_pieces
                .iter()
                .any(|(of, r)| *of == index && holds(r))
    }

    /// Where the scroll views of the surface take the pointer.
    pub(super) fn scrolling_rects(
        &self,
    ) -> impl Iterator<Item = crate::interp::intrinsics::Rect> + '_ {
        let whole = self.scroll_targets.iter().filter(|t| !t.content_only);
        whole
            .map(|t| t.rect)
            .chain(self.scroll_pieces.iter().map(|(_, r)| *r))
    }

    /// Notes that what is at `rect` of the layout is a piece of the `input:
    /// content` view around it, and that what is inside it is that piece.
    pub(super) fn note_piece(
        &mut self,
        rect: byard_core::frame::Rect,
        transform: &byard_core::frame::Transform,
        cull_clip: Option<byard_core::frame::Rect>,
    ) {
        let Some(target) = self.piece_of.take() else {
            return;
        };
        let drawn = transform.bounds_of(rect);
        let drawn =
            crate::interp::intrinsics::Rect::new(drawn.x, drawn.y, drawn.width, drawn.height);
        let shown = scrolled_hit_rect(drawn, (0.0, 0.0), cull_clip);
        if shown.w > 0.0 && shown.h > 0.0 {
            self.scroll_pieces.push((target, shown));
        }
    }

    /// Whether a wheel of `(dx, dy)` pixels would move `t` on one of its
    /// axes: not already at that end of its travel.
    pub(super) fn can_nudge(&self, t: &ScrollTarget, dx: f32, dy: f32) -> bool {
        let moves = |axis: Option<ScrollAxis>, delta: f32| {
            axis.is_some_and(|a| can_scroll(self.scrolled(a), delta, a.max))
        };
        moves(t.x, dx) || moves(t.y, dy)
    }

    /// Where `rect` takes the pointer, being what is registered right now.
    pub(super) fn hit_area(&self, rect: crate::interp::intrinsics::Rect) -> HitArea {
        HitArea {
            rect,
            frame: self.router.current_frame(),
            clip: self.router.current_clip(),
        }
    }

    /// Notes that a wheel over `area` turns `turns`, over all that was noted
    /// before it. A scroll view is noted just before its target is.
    pub(super) fn note_wheel(&mut self, area: HitArea, turns: WheelTurns) {
        if !self.router.accepts_wheel() {
            return;
        }
        let view = match turns {
            WheelTurns::View => Some(self.scroll_targets.len()),
            WheelTurns::Field(_) | WheelTurns::Code(_) => self.scroll_parent,
            WheelTurns::Nothing => None,
        };
        self.wheel_stops.push(WheelStop { area, turns, view });
    }

    /// What a wheel at `pos` is on.
    pub(super) fn wheel_stop_at(&self, pos: (f32, f32)) -> Option<&WheelStop> {
        topmost(self, &self.wheel_stops, pos)
    }

    /// The scroll view a press at `pos` is in.
    pub(super) fn scroll_view_at(&self, pos: (f32, f32)) -> Option<ScrollTarget> {
        let view = self.wheel_stop_at(pos)?.view?;
        self.scroll_targets.get(view).copied()
    }

    /// The first of scroll view `view` and those around it that a wheel of
    /// `(dx, dy)` pixels would move.
    pub(super) fn turnable(&self, view: Option<usize>, dx: f32, dy: f32) -> Option<ScrollTarget> {
        let at = |view: Option<usize>| view.and_then(|i| self.scroll_targets.get(i));
        std::iter::successors(at(view), |t| at(t.parent))
            .find(|t| self.can_nudge(t, dx, dy))
            .copied()
    }

    /// Gives a wheel of `(dx, dy)` pixels at `pos` to the text it is on, if
    /// that can still move that way. Otherwise returns the scroll view that
    /// moves: the innermost that can, or the innermost there is, which has
    /// nothing to do but is the one the wheel is for.
    pub(super) fn turn_wheel(
        &mut self,
        pos: (f32, f32),
        (dx, dy): (f32, f32),
        mods: byard_core::KeyModifiers,
    ) -> Option<ScrollTarget> {
        // The text is written through the context, so the stop is not looked
        // at inside of `self` meanwhile.
        let stops = std::mem::take(&mut self.wheel_stops);
        let stop = topmost(self, &stops, pos);
        let turned = match stop.map(|stop| &stop.turns) {
            // Sideways with Shift held.
            Some(WheelTurns::Code(turn)) if mods.shift && dx == 0.0 => {
                turn(&mut self.ctx, (dy, 0.0), mods)
            }
            Some(WheelTurns::Code(turn)) => turn(&mut self.ctx, (dx, dy), mods),
            Some(WheelTurns::Field(field)) => field.scroll_text(&mut self.ctx, dy),
            Some(WheelTurns::View | WheelTurns::Nothing) | None => false,
        };
        let view = stop.and_then(|stop| stop.view).filter(|_| !turned);
        self.wheel_stops = stops;
        self.turnable(view, dx, dy)
            .or_else(|| view.and_then(|i| self.scroll_targets.get(i)).copied())
    }

    /// How far along `axis` its view is: what the `var` says, or the end of
    /// what the view holds when that is nearer.
    pub(super) fn scrolled(&self, axis: ScrollAxis) -> f32 {
        self.peek_scroll(axis.sig).min(axis.max)
    }

    /// Where a view of `content` in `room` is drawn when its offset is
    /// `at`: there, but never past the end of what it holds.
    pub(super) fn drawn_offset(&mut self, sig: SignalId, at: f32, content: f32, room: f32) -> f32 {
        let end = offset_limit(content, room);
        self.scroll_ends.push((sig, end));
        if self.peek_scroll(sig) > end {
            at.min(end)
        } else {
            at
        }
    }

    /// Brings each offset's `var` back to the end, once a frame is drawn, when
    /// what the views hold got shorter than that. Two views may share one, as
    /// a table's head and its body do, and then it is the end of the longer.
    pub(super) fn hold_offsets_to_the_end(&mut self) {
        for index in 0..self.scroll_ends.len() {
            let (sig, limit) = self.scroll_ends[index];
            let at = self.peek_scroll(sig);
            // Only look for a longer sibling when this viewport would clamp.
            if at <= limit + OFFSET_SLACK {
                continue;
            }
            let ends = self.scroll_ends.iter().filter(|(other, _)| *other == sig);
            let end = ends.fold(0.0, |far: f32, (_, end)| far.max(*end));
            if at > end + OFFSET_SLACK {
                self.write_scroll(sig, end);
                // Whoever reads it is drawn again.
                self.any_active = true;
            }
        }
    }

    /// Nudges one scroll axis by `delta` logical px (wheel/trackpad), clamped to
    /// `[0, max]`. A forward delta reveals earlier content, so the offset shrinks.
    pub(super) fn nudge_scroll(&mut self, axis: ScrollAxis, delta: f32) {
        let next = scrolled(self.scrolled(axis), delta, axis.max);
        self.write_scroll(axis.sig, next);
    }

    /// Estimates and records the signed scroll velocity for `elem` (RFC-0021 fling
    /// projection): the offset change since the last input over its `time_ms`
    /// (px/s, positive = offset increasing). Skipped when the clock does not
    /// advance (`dt == 0`, e.g. unit tests) so velocity stays 0 and a settle snaps
    /// to the nearest boundary.
    pub(super) fn record_scroll_velocity(&mut self, elem: u32, offset: f32, time_ms: u64) {
        if let Some((prev_off, prev_t)) = self.scroll_vel_last.get(&elem).copied() {
            let dt = time_ms.saturating_sub(prev_t);
            if dt > 0 {
                self.scroll_vel
                    .insert(elem, (offset - prev_off) / (dt as f32 / 1000.0));
            }
        }
        self.scroll_vel_last.insert(elem, (offset, time_ms));
    }

    /// The scrollable axis of a target and its viewport extent (the one with
    /// travel, `max > 0`), vertical preferred. RFC-0021 snap/pagination helper.
    pub(super) fn scrollable_axis(t: &ScrollTarget) -> Option<(ScrollAxis, f32)> {
        t.y.filter(|a| a.max > 0.0)
            .map(|a| (a, t.rect.h))
            .or_else(|| t.x.filter(|a| a.max > 0.0).map(|a| (a, t.rect.w)))
    }

    /// Reflects the current page for `t` from its offset (`round(offset /
    /// viewport)`), writing the `page:` var and firing `page_change` on a change.
    /// Runs continuously (every scroll) so pagination tracks wheel/trackpad
    /// scrolling, not just snap settles (RFC-0021).
    fn reflect_page(&mut self, t: &ScrollTarget) {
        let (Some(psig), Some(elem)) = (t.page_sig, t.elem) else {
            return;
        };
        let Some((axis, vp)) = Self::scrollable_axis(t) else {
            return;
        };
        if vp <= 0.0 {
            return;
        }
        #[allow(clippy::cast_possible_truncation)]
        let page = (self.peek_scroll(axis.sig) / vp).round() as i64;
        if self.ctx.peek_signal(psig).as_int() != Some(page) {
            self.ctx.write_signal(psig, Value::Int(page));
            self.router.fire_event(
                &mut self.ctx,
                elem,
                super::events::EventKind::PageChange,
                Some(&Value::Int(page)),
            );
        }
        // Treat our reflection as the synced value so `page`→offset never fights.
        self.scroll_page_last.insert(elem, page);
    }

    /// The offset `t`'s scrollable `axis` should rest at, snapping the current
    /// offset to the mode's nearest boundary (RFC-0021): a viewport multiple for
    /// [`SnapMode::Page`], or the nearest precomputed direct-child boundary for
    /// [`SnapMode::Item`] (already `snap_align`-adjusted in
    /// [`scroll_item_bounds`](Self::scroll_item_bounds)). `None` for `snap: none`
    /// or when an item view has no measured children yet.
    fn snap_target_offset(&self, t: &ScrollTarget, axis: ScrollAxis, vp: f32) -> Option<f32> {
        let cur = self.peek_scroll(axis.sig);
        match t.snap {
            SnapMode::None => None,
            SnapMode::Page => Some(((cur / vp).round() * vp).clamp(0.0, axis.max)),
            SnapMode::Item => {
                let bounds = self.scroll_item_bounds.get(&t.elem?)?;
                bounds
                    .iter()
                    .copied()
                    .min_by(|a, b| (a - cur).abs().total_cmp(&(b - cur).abs()))
                    .map(|v| v.clamp(0.0, axis.max))
            }
        }
    }

    /// RFC-0021 `snap: item`: the rest offset for each direct child of the
    /// `ScrollView` atlas node, on the scrolling axis, aligned per `snap_align`
    /// and clamped to `[0, axis_max]`. Read once per render from the laid-out
    /// child rects (offset is a paint-time translate, so layout positions are the
    /// natural, offset-free content coordinates). A child whose start is `s` and
    /// extent `w` rests at `s` (start), `s − (vp − w)/2` (centre), or `s − (vp − w)`
    /// (end).
    pub(super) fn item_snap_offsets(
        &self,
        sv_node: byard_core::atlas::layout::AtlasNodeId,
        horizontal: bool,
        vp: f32,
        axis_max: f32,
        align: SnapAlign,
    ) -> Vec<f32> {
        let Ok(Some(sv)) = self.atlas.resolved_rect(sv_node) else {
            return Vec::new();
        };
        // The items are the flex children that lay out along the scroll axis. A
        // scrolling `ScrollView` almost always wraps them in one `Row`/`Column`
        // (needed to flow on the scroll axis), so when there is a single content
        // child, descend into it and snap to *its* children; otherwise the direct
        // children are the items.
        let direct = self.atlas.children(sv_node);
        let items = match direct.as_slice() {
            [only] => {
                let inner = self.atlas.children(*only);
                if inner.is_empty() { direct } else { inner }
            }
            _ => direct,
        };
        let mut offsets: Vec<f32> = items
            .into_iter()
            .filter_map(|child| self.atlas.resolved_rect(child).ok().flatten())
            .map(|r| {
                let (start, extent) = if horizontal {
                    (r.x - sv.x, r.width)
                } else {
                    (r.y - sv.y, r.height)
                };
                let aligned = match align {
                    SnapAlign::Start => start,
                    SnapAlign::Center => start - (vp - extent) / 2.0,
                    SnapAlign::End => start - (vp - extent),
                };
                aligned.clamp(0.0, axis_max)
            })
            .collect();
        // Ascending, so the fling-projection ±1 clamp indexes adjacent items.
        offsets.sort_by(f32::total_cmp);
        offsets
    }

    /// The offset a settle should target, applying RFC-0021 fling projection: above
    /// the fling velocity threshold it advances one boundary in the fling direction
    /// (clamped ±1 of the nearest, no multi-item skip); otherwise the nearest.
    /// Shares boundary geometry with [`snap_target_offset`](Self::snap_target_offset).
    fn snap_settle_target(&self, t: &ScrollTarget, axis: ScrollAxis, vp: f32) -> Option<f32> {
        /// Fling velocity (px/s) above which the settle projects rather than snaps
        /// to nearest (RFC-0021 resolved question: 150 dp/s).
        const FLING: f32 = 150.0;
        let cur = self.peek_scroll(axis.sig);
        let vel = t
            .elem
            .and_then(|e| self.scroll_vel.get(&e).copied())
            .unwrap_or(0.0);
        // The ordered boundary offsets on this axis.
        let bounds: std::borrow::Cow<'_, [f32]> = match t.snap {
            SnapMode::None => return None,
            SnapMode::Page => {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let last = (axis.max / vp).ceil().max(0.0) as usize;
                #[allow(clippy::cast_precision_loss)]
                let pages = (0..=last)
                    .map(|i| ((i as f32) * vp).min(axis.max))
                    .collect();
                std::borrow::Cow::Owned(pages)
            }
            SnapMode::Item => std::borrow::Cow::Borrowed(self.scroll_item_bounds.get(&t.elem?)?),
        };
        if bounds.is_empty() {
            return None;
        }
        let nearest = bounds
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| (**a - cur).abs().total_cmp(&(**b - cur).abs()))
            .map(|(i, _)| i)?;
        let target = if vel > FLING {
            // first boundary strictly ahead of the current offset
            bounds
                .iter()
                .position(|&b| b > cur + 0.5)
                .unwrap_or(nearest)
        } else if vel < -FLING {
            // last boundary strictly behind
            bounds
                .iter()
                .rposition(|&b| b < cur - 0.5)
                .unwrap_or(nearest)
        } else {
            nearest
        };
        // Clamp to ±1 of the nearest so a fling never skips more than one boundary.
        let target = target.clamp(nearest.saturating_sub(1), nearest + 1);
        Some(bounds[target].clamp(0.0, axis.max))
    }

    /// Begins a smooth snap of `t`'s scrollable axis to its nearest boundary: reflects
    /// `page` right away (the indicator jumps to the destination as the glide
    /// starts) and seeds a spring from the current offset to the page boundary
    /// (RFC-0021 §2, RFC-0010 spring). [`advance_snap_anims`](Self::advance_snap_anims)
    /// drives it to rest and fires `scroll_end`. When no clock is advancing (a
    /// non-animating host or a test), it resolves to the boundary instantly so the
    /// behaviour is identical minus the animation. Shared by drag-release and the
    /// scroll-quiet settle; a no-op if already resting on a page.
    fn begin_snap(&mut self, t: &ScrollTarget) {
        /// Sub-pixel tolerance for "already on a boundary".
        const EPS: f32 = 0.5;
        if t.snap == SnapMode::None {
            return;
        }
        let (Some((axis, vp)), Some(elem)) = (Self::scrollable_axis(t), t.elem) else {
            return;
        };
        if vp <= 0.0 {
            return;
        }
        let cur = self.peek_scroll(axis.sig);
        // A fling above the velocity threshold projects one boundary ahead; a slow
        // settle snaps to the nearest. Consume the velocity so the next gesture
        // starts fresh.
        let Some(target) = self.snap_settle_target(t, axis, vp) else {
            return;
        };
        self.scroll_vel.remove(&elem);
        self.scroll_vel_last.remove(&elem);
        if (cur - target).abs() < EPS {
            self.snap_anims.remove(&elem);
            return; // already on a boundary, nothing to glide
        }
        // Destination page is known now, reflect it immediately (fires
        // `page_change`) so pagination leads the glide, and settle it exactly once
        // the spring (or the instant fallback) arrives.
        self.reflect_page(t);
        if self.moves() {
            let curve = t
                .snap_spring
                .unwrap_or_else(|| pack_curve(crate::interp::anim::Curve::DEFAULT_SPRING));
            self.snap_anims.insert(
                elem,
                SnapAnim {
                    sig: axis.sig,
                    motion: byard_core::frame::Motion {
                        from: cur,
                        to: target,
                        start_ms: self.now_ms,
                        curve,
                    },
                    target,
                },
            );
            self.any_active = true;
        } else {
            self.finish_snap(elem, axis.sig, target);
        }
    }

    /// Pins `sig` to the exact page `target`, clears any pending glide, and fires
    /// `scroll_end` for `elem` (RFC-0021 snap completion).
    fn finish_snap(&mut self, elem: u32, sig: SignalId, target: f32) {
        self.snap_anims.remove(&elem);
        self.write_scroll(sig, target);
        self.router.fire_event(
            &mut self.ctx,
            elem,
            super::events::EventKind::ScrollEnd,
            None,
        );
    }

    /// Advances every in-flight snap spring one `render` (RFC-0021 smooth snap):
    /// samples each [`SnapAnim`](SnapAnim) at the engine clock, writes the offset,
    /// and, once the spring settles, pins the offset exactly on the page and
    /// fires `scroll_end`. A live drag on an elem cancels its glide (the finger
    /// takes over). Keeps `any_active` set while any spring is still moving so the
    /// host keeps presenting frames until it rests.
    pub(super) fn advance_snap_anims(&mut self) {
        /// Pixel/velocity settle gates for a scroll offset (sub-pixel is
        /// imperceptible; the exact target is pinned on settle regardless).
        const EPS_POS: f32 = 0.5;
        const EPS_VEL: f32 = 2.0;
        if self.snap_anims.is_empty() {
            return;
        }
        let drag_elem = self.scroll_drag.and_then(|d| d.elem);
        let now = self.now_ms;
        for (elem, anim) in self
            .snap_anims
            .iter()
            .map(|(e, a)| (*e, *a))
            .collect::<Vec<_>>()
        {
            if drag_elem == Some(elem) {
                self.snap_anims.remove(&elem); // the finger reclaimed this view
                continue;
            }
            if anim.motion.is_settled_with_eps(now, EPS_POS, EPS_VEL) {
                self.finish_snap(elem, anim.sig, anim.target);
            } else {
                self.write_scroll(anim.sig, anim.motion.sample(now));
                self.any_active = true;
            }
        }
    }

    /// On drag release, snap the `ScrollView` under the press point (RFC-0021).
    pub(super) fn snap_scroll_on_release(&mut self, start_pos: (f32, f32)) {
        if let Some(t) = self.scroll_view_at(start_pos) {
            self.begin_snap(&t);
        }
    }

    /// Reflects `page` for every scroll target after this tick's scroll writes
    /// (RFC-0021 continuous pagination).
    pub(super) fn reflect_pages(&mut self) {
        for index in 0..self.scroll_targets.len() {
            let t = self.scroll_targets[index];
            self.reflect_page(&t);
        }
    }

    /// RFC-0021 snap settle: once a `snap`-enabled `ScrollView` has gone quiet,
    /// no wheel/trackpad scroll input for [`SETTLE_FRAMES`] renders (so trackpad
    /// momentum, a stream of shrinking deltas, cannot trigger a snap mid-fling
    /// that fights the next event), glide its offset to the nearest page via
    /// [`begin_snap`](Self::begin_snap). Frame-counted, not clock-based, so it
    /// settles identically whether or not the host advances `now_ms`. A live drag
    /// never settles on stillness (it snaps on release). Runs each `render`, over
    /// the previous frame's targets.
    pub(super) fn settle_snaps(&mut self) {
        /// Renders of quiet (no scroll input) before a `snap: page` view settles.
        const SETTLE_FRAMES: u64 = 4;
        /// Sub-pixel tolerance for "already on a page".
        const EPS: f32 = 0.5;
        let drag_elem = self.scroll_drag.and_then(|d| d.elem);
        for index in 0..self.scroll_targets.len() {
            let t = self.scroll_targets[index];
            let Some(elem) = t.elem else { continue };
            // A drag in progress, or a glide already running, owns the offset.
            if t.snap == SnapMode::None
                || drag_elem == Some(elem)
                || self.snap_anims.contains_key(&elem)
            {
                continue;
            }
            let Some((axis, vp)) = Self::scrollable_axis(&t) else {
                continue;
            };
            if vp <= 0.0 {
                continue;
            }
            let cur = self.peek_scroll(axis.sig);
            let Some(boundary) = self.snap_target_offset(&t, axis, vp) else {
                continue;
            };
            if (cur - boundary).abs() < EPS {
                continue; // already resting on a boundary
            }
            // Off a boundary: wait for the scroll to go quiet, then glide. `quiet`
            // is how many renders since the last scroll input touched this elem;
            // momentum keeps resetting it, so we only snap once the fling ends.
            let quiet = self
                .scroll_quiet
                .get(&elem)
                .map_or(SETTLE_FRAMES, |last| self.frame_seq.saturating_sub(*last));
            if quiet >= SETTLE_FRAMES {
                self.begin_snap(&t);
            } else {
                self.any_active = true; // keep frames coming until it goes quiet
            }
        }
    }

    /// RFC-0021 reflected `page:` (the reverse direction): when the app sets the
    /// `page` var, scroll the `ScrollView`'s offset to that page. Edge-triggered
    /// against [`scroll_page_last`](Self::scroll_page_last) so it fires only on an
    /// external change (a drag never writes `page` mid-gesture, and our own snap
    /// updates the tracker), never level-triggered against the live offset, so it
    /// can't fight scrolling. Runs at the top of `render` over the previous
    /// frame's targets.
    pub(super) fn sync_page_offsets(&mut self) {
        for index in 0..self.scroll_targets.len() {
            let t = self.scroll_targets[index];
            let (Some(psig), Some(elem)) = (t.page_sig, t.elem) else {
                continue;
            };
            let Some(page) = self.ctx.peek_signal(psig).as_int() else {
                continue;
            };
            if self.scroll_page_last.get(&elem) == Some(&page) {
                continue; // no external change since we last synced
            }
            let axis_vp =
                t.y.filter(|a| a.max > 0.0)
                    .map(|a| (a, t.rect.h))
                    .or_else(|| t.x.filter(|a| a.max > 0.0).map(|a| (a, t.rect.w)));
            if let Some((axis, vp)) = axis_vp {
                #[allow(clippy::cast_precision_loss)]
                let target = (page.max(0) as f32 * vp).clamp(0.0, axis.max);
                self.write_scroll(axis.sig, target);
            }
            self.scroll_page_last.insert(elem, page);
        }
    }

    /// RFC-0021 `on_end_reached`: fires `end_reached` once for any `ScrollView`
    /// whose visible bottom has crossed `end_threshold` of its content, debounced
    /// via [`end_reached_fired`](Self::end_reached_fired) until the offset falls
    /// back below the threshold (so appending items re-arms it).
    pub(super) fn fire_end_reached(&mut self) {
        for index in 0..self.scroll_targets.len() {
            let t = self.scroll_targets[index];
            let (Some(threshold), Some(elem)) = (t.end_threshold, t.elem) else {
                continue;
            };
            let axis_vp =
                t.y.filter(|a| a.max > 0.0)
                    .map(|a| (a, t.rect.h))
                    .or_else(|| t.x.filter(|a| a.max > 0.0).map(|a| (a, t.rect.w)));
            let Some((axis, vp)) = axis_vp else { continue };
            if axis.max <= 0.0 {
                continue;
            }
            let frac = (self.peek_scroll(axis.sig) + vp) / (axis.max + vp);
            if frac >= threshold {
                if self.end_reached_fired.insert(elem) {
                    self.router.fire_event(
                        &mut self.ctx,
                        elem,
                        super::events::EventKind::EndReached,
                        None,
                    );
                }
            } else {
                self.end_reached_fired.remove(&elem);
            }
        }
    }

    /// Snapshots one axis of a drag at the press: its live offset becomes the
    /// baseline the pointer travel is subtracted from (RFC-0005).
    pub(super) fn capture_drag_axis(&self, axis: ScrollAxis) -> ScrollDragAxis {
        let is_int = matches!(self.peek(axis.sig), Value::Int(_));
        ScrollDragAxis {
            sig: axis.sig,
            start_offset: self.scrolled(axis),
            max: axis.max,
            is_int,
        }
    }

    /// Applies a drag's pointer `travel` (current − press) to one axis: the
    /// content follows the pointer, so the offset is the press offset minus the
    /// travel, clamped to `[0, max]` (RFC-0005 drag-to-scroll).
    pub(super) fn write_drag_axis(&mut self, axis: ScrollDragAxis, travel: f32) {
        let next = scrolled(axis.start_offset, travel, axis.max);
        let value = if axis.is_int {
            #[allow(clippy::cast_possible_truncation)]
            Value::Int(next.round() as i64)
        } else {
            Value::Float(f64::from(next))
        };
        self.set_scroll_offset(axis.sig, value);
    }

    /// Draws the default pull-to-refresh indicator (RFC-0021): a light ring
    /// centred in the revealed gap that grows and fades in with `progress`
    /// (0 → threshold) and holds solid while a refresh is `active`. `gap_px` is the
    /// pull region's on-screen height; `clip` the viewport rect. Drawn as a
    /// border-only [`DecoratedBox`] (transparent fill + full radii = a ring).
    pub(super) fn push_pull_indicator(
        frame: &mut byard_core::frame::RenderFrame,
        clip: byard_core::frame::Rect,
        gap_px: f32,
        progress: f32,
        active: bool,
    ) {
        let r = (gap_px * 0.28).clamp(3.0, 11.0);
        let cx = clip.x + clip.width / 2.0;
        let cy = clip.y + gap_px / 2.0;
        let opacity = if active { 1.0 } else { progress };
        frame.push_decorated(byard_core::frame::DecoratedBox {
            base: byard_core::BoxInstance {
                rect: [cx - r, cy - r, 2.0 * r, 2.0 * r],
                color: [0.0; 4],
                radii: [r; 4],
                transform: byard_core::frame::Transform::IDENTITY,
                smooth: 0.0,
            },
            border_width: 2.0,
            border_color: [0.85, 0.84, 0.88, 1.0],
            opacity,
            dirty: true,
            ..Default::default()
        });
    }

    /// The elastic pull height for a raw over-drag, in logical px (RFC-0021
    /// pull-to-refresh): a diminishing-returns curve that asymptotes to
    /// [`PULL_MAX`], so the region resists ever harder the further it is pulled.
    fn pull_elastic(raw: f32) -> f32 {
        if raw <= 0.0 {
            0.0
        } else {
            PULL_MAX * raw / (raw + PULL_MAX)
        }
    }

    /// RFC-0021 pull-to-refresh: a downward over-drag past the top grows the pull
    /// region for `d`'s elem. `pointer_y` is the live pointer; the over-drag is the
    /// travel beyond whatever upward scroll the press had available (`0` for a
    /// non-scrolling pull view). A live drag cancels any retract spring.
    pub(super) fn drive_pull_drag(&mut self, d: ScrollDrag, pointer_y: f32) {
        let Some(elem) = d.elem else { return };
        let start_y = d.y.map_or(0.0, |a| a.start_offset);
        let over = (pointer_y - d.start_pos.1 - start_y).max(0.0);
        if over > 0.0 {
            self.pull_anims.remove(&elem);
            self.pull_distance.insert(elem, Self::pull_elastic(over));
            self.any_active = true;
        } else {
            self.pull_distance.remove(&elem);
        }
    }

    /// RFC-0021 pull-to-refresh release: past [`PULL_THRESHOLD`] fire `refresh`,
    /// set `refreshing = true`, and rest the indicator at [`PULL_REST`]; otherwise
    /// retract the pull region to `0`.
    pub(super) fn release_pull(&mut self, d: ScrollDrag) {
        let Some(elem) = d.elem else { return };
        let pull = self.pull_distance.get(&elem).copied().unwrap_or(0.0);
        if pull >= PULL_THRESHOLD {
            self.router
                .fire_event(&mut self.ctx, elem, super::events::EventKind::Refresh, None);
            if let Some(sig) = d.refreshing_sig {
                // The app owns the `refreshing` lifecycle: hold the indicator at
                // rest until it clears the flag (retracts via `sync_refreshing`).
                self.ctx.write_signal(sig, Value::Bool(true));
                self.refreshing_seen.insert(elem, true);
                self.begin_pull_settle(elem, PULL_REST);
            } else {
                // No `refreshing` binding, a momentary trigger; retract now.
                self.begin_pull_settle(elem, 0.0);
            }
        } else {
            self.begin_pull_settle(elem, 0.0);
        }
    }

    /// Springs `elem`'s pull region toward `target` (RFC-0021): the indicator rest
    /// height while refreshing, or `0` to retract it. Resolves instantly with no
    /// advancing clock (tests / non-animating hosts), mirroring `begin_snap`.
    fn begin_pull_settle(&mut self, elem: u32, target: f32) {
        if !self.moves() {
            self.pull_anims.remove(&elem);
            if target <= 0.0 {
                self.pull_distance.remove(&elem);
            } else {
                self.pull_distance.insert(elem, target);
            }
            return;
        }
        let from = self.pull_distance.get(&elem).copied().unwrap_or(0.0);
        let curve = pack_curve(crate::interp::anim::Curve::DEFAULT_SPRING);
        self.pull_anims.insert(
            elem,
            PullAnim {
                motion: byard_core::frame::Motion {
                    from,
                    to: target,
                    start_ms: self.now_ms,
                    curve,
                },
                target,
            },
        );
        self.any_active = true;
    }

    /// Advances every in-flight pull-region spring one `render` (RFC-0021): writes
    /// the sampled height into [`pull_distance`](Self::pull_distance) and, on
    /// settle, pins the exact target (`0` retracts the indicator entirely).
    pub(super) fn advance_pull_anims(&mut self) {
        const EPS_POS: f32 = 0.5;
        const EPS_VEL: f32 = 2.0;
        if self.pull_anims.is_empty() {
            return;
        }
        let now = self.now_ms;
        for (elem, anim) in self
            .pull_anims
            .iter()
            .map(|(e, a)| (*e, *a))
            .collect::<Vec<_>>()
        {
            if anim.motion.is_settled_with_eps(now, EPS_POS, EPS_VEL) {
                self.pull_anims.remove(&elem);
                if anim.target <= 0.0 {
                    self.pull_distance.remove(&elem);
                } else {
                    self.pull_distance.insert(elem, anim.target);
                }
            } else {
                self.pull_distance.insert(elem, anim.motion.sample(now));
                self.any_active = true;
            }
        }
    }

    /// RFC-0021 reflected `refreshing:`: honour an app-driven change (edge-triggered
    /// against [`refreshing_seen`](Self::refreshing_seen), never fighting the
    /// engine's own set on trigger). Clearing it (`true → false`) retracts the
    /// indicator; setting it programmatically (`false → true`) shows it at rest.
    /// Runs at the top of `render` over the previous frame's targets.
    pub(super) fn sync_refreshing(&mut self) {
        for index in 0..self.scroll_targets.len() {
            let t = self.scroll_targets[index];
            let (Some(sig), Some(elem)) = (t.refreshing_sig, t.elem) else {
                continue;
            };
            let r = matches!(self.ctx.peek_signal(sig), Value::Bool(true));
            if self.refreshing_seen.get(&elem) == Some(&r) {
                continue;
            }
            self.begin_pull_settle(elem, if r { PULL_REST } else { 0.0 });
            self.refreshing_seen.insert(elem, r);
        }
    }
}

/// A recycled slot must never give one item another item's state. Accept
/// simple presentation trees, including stateless user views, and leave
/// everything else on the ordinary positional or keyed mount path.
fn reusable_attrs(attrs: &[Attr]) -> bool {
    attrs.iter().all(|attr| match &attr.kind {
        AttrKind::Event { .. } => attr.name.as_str() == "tap",
        AttrKind::Prop { value } => {
            !matches!(value, Expr::Animated { .. })
                && !matches!(
                    attr.name.as_str(),
                    "focused" | "autofocus" | "layout_motion"
                )
        }
        AttrKind::Spread {
            value: Expr::StyleValue { attrs, states, .. },
        } => {
            reusable_attrs(attrs)
                && states.iter().all(|s| {
                    s.states == [crate::parser::ast::StyleStateKind::Hover]
                        && s.remote.is_empty()
                        && reusable_attrs(&s.attrs)
                })
        }
        AttrKind::Spread { .. } => false,
    })
}

impl Interpreter {
    /// Require one concrete root per item. A bounded walk also rejects
    /// recursive views without expanding an arbitrarily large call graph.
    fn reusable_body(&self, body: &[Member], root: bool, budget: &mut usize) -> bool {
        let mut roots = 0;
        for member in body {
            let Some(left) = budget.checked_sub(1) else {
                return false;
            };
            *budget = left;
            match member {
                Member::Inject { .. } | Member::Let { .. } => {}
                Member::When { then, els, .. } if !root => {
                    if !self.reusable_body(then, false, budget)
                        || !self.reusable_body(els.as_deref().unwrap_or_default(), false, budget)
                    {
                        return false;
                    }
                }
                Member::Element(el) if el.anchor_name.is_none() && reusable_attrs(&el.attrs) => {
                    roots += 1;
                    if self.is_user_view_call(el) {
                        let Some(view) = self.view_table.get(&el.name) else {
                            return false;
                        };
                        if !el.children.is_empty()
                            || view.params.iter().any(super::instance::is_slot_param)
                            || !self.reusable_body(&view.body, root, budget)
                        {
                            return false;
                        }
                    } else if !matches!(
                        el.name.as_str(),
                        "Box" | "Column" | "Row" | "Text" | "Spacer"
                    ) || !self.reusable_body(&el.children, false, budget)
                    {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        !root || roots == 1
    }

    pub(super) fn enable_row_recycling(&mut self, attrs: &[Attr], children: &[RenderNode]) {
        let [
            RenderNode::Box {
                children: rows,
                name,
                ..
            },
        ] = children
        else {
            return;
        };
        let [RenderNode::For { pool, .. }] = rows.as_slice() else {
            return;
        };
        if name.as_str() == "Column"
            && attrs.iter().any(|a| a.name.as_str() == "windowed")
            && self.reusable_body(&self.for_pools[*pool].body, true, &mut 128)
        {
            self.for_pools[*pool].recycling = Some(Box::default());
        }
    }

    /// Scans a stateless keyed list once per list mutation so duplicate keys
    /// are reported and skipped while scrolling stays `O(visible)`.
    fn check_stateless_keys(&mut self, pool: usize, list: ScopeId, seq: u64, len: usize) -> bool {
        use super::layout::{KeyRepr, key_text};
        use crate::diagnostics::CompileError;
        use rustc_hash::{FxBuildHasher, FxHashSet};

        let Some(mut keyed) = self.for_pools[pool].keyed.take() else {
            return false;
        };
        let Some(mut key_fn) = keyed.key_fn.take() else {
            self.for_pools[pool].keyed = Some(keyed);
            return false;
        };
        let key_item = keyed.key_item;
        let key_span = keyed.key_span;
        let mut seen: FxHashSet<KeyRepr> = FxHashSet::with_capacity_and_hasher(len, FxBuildHasher);
        let mut live: Vec<usize> = Vec::new();
        let mut has_dups = false;
        for i in 0..len {
            let Some(mut snap) = self.ctx.list_row_snapshot(list, i) else {
                continue;
            };
            self.ctx.swap_row(key_item, &mut snap);
            let repr = KeyRepr::of(&key_fn(&mut self.ctx));
            self.ctx.swap_row(key_item, &mut snap);
            if let Some(dup) = seen.replace(repr) {
                let key = key_text(&dup);
                let already = self.errors.iter().any(|e| {
                    matches!(e, CompileError::DuplicateForKey { span, key: k }
                        if *span == key_span && *k == key)
                });
                if !already {
                    self.errors.push(CompileError::DuplicateForKey {
                        span: key_span,
                        key,
                    });
                }
                if !has_dups {
                    has_dups = true;
                    live.extend(0..i);
                }
            } else if has_dups {
                live.push(i);
            }
        }
        keyed.key_fn = Some(key_fn);
        self.for_pools[pool].keyed = Some(keyed);
        let next = has_dups.then_some(live);
        let Some(rows) = &mut self.for_pools[pool].recycling else {
            return false;
        };
        let changed = rows.unique_rows != next;
        rows.unique_rows = next;
        rows.keyed_seq = Some(seq);
        changed
    }

    /// Choose the slice before lowering rows. Layout and paint must use
    /// this exact window, even when adjacent items have equal values.
    pub(super) fn prepare_row_window(
        &mut self,
        sv_uid: u32,
        attrs: &[Attr],
        children: &[RenderNode],
        env: Option<&Captured>,
    ) -> bool {
        let [RenderNode::Box { children: rows, .. }] = children else {
            return false;
        };
        let [RenderNode::For { pool, list }] = rows.as_slice() else {
            return false;
        };
        if self.for_pools[*pool].recycling.is_none() {
            return false;
        }
        // A screen lowered in the middle of a frame has its rows made in it. How
        // many there are has to be known here, or every one of them is made.
        self.ctx.compute_first(*list);
        let base = self.env.len();
        self.env.restore(env);
        let active = !self.has_surfaces()
            && self.eval_bool_prop(attrs, "windowed") == Some(true)
            && !matches!(Self::enum_prop(attrs, "axis"), Some("horizontal" | "both"));
        self.env.truncate(base);
        let raw_len = if active {
            match self.ctx.binding_ref(*list) {
                Some(Value::List(items)) => Some(items.len()),
                _ => None,
            }
        } else {
            None
        };
        let mut keys_changed = false;
        let window = if let Some(raw_len) = raw_len {
            let count = if self.for_pools[*pool].keyed.is_some() {
                let seq = self.ctx.scope_changed(*list);
                let needs_check = self.for_pools[*pool]
                    .recycling
                    .as_ref()
                    .is_some_and(|r| r.keyed_seq != Some(seq));
                if needs_check {
                    keys_changed = self.check_stateless_keys(*pool, *list, seq, raw_len);
                }
                self.for_pools[*pool]
                    .recycling
                    .as_ref()
                    .and_then(|r| r.unique_rows.as_ref())
                    .map_or(raw_len, Vec::len)
            } else {
                raw_len
            };
            let base = self.env.len();
            self.env.restore(env);
            let window = self
                .scroll_window(sv_uid, attrs, count)
                .map(|w| WindowSpec {
                    recycled: true,
                    ..w
                });
            self.env.truncate(base);
            window
        } else {
            None
        };
        let was_windowed = self.for_pools[*pool]
            .recycling
            .as_ref()
            .is_some_and(|r| r.window.is_some());
        let now_windowed = window.is_some();
        self.reset_keyed_transition(*pool, was_windowed, now_windowed);
        let Some(rows) = &mut self.for_pools[*pool].recycling else {
            return false;
        };
        if rows.window == window {
            return keys_changed;
        }
        rows.window = window;
        let start = window.map_or(0, |w| w.start);
        for (local, &signal) in rows.indices.iter().enumerate() {
            let position = Value::Int(i64::try_from(start + local).unwrap_or(i64::MAX));
            if self.ctx.peek_signal_ref(signal) != &position {
                self.ctx.write_signal(signal, position);
            }
        }
        true
    }

    pub(super) fn recycled_index(&mut self, pool: usize) -> Option<SignalId> {
        let f = &mut self.for_pools[pool];
        f.index_var.as_ref()?;
        let recycled = f.recycling.as_mut()?;
        let local = f.bodies.len();
        if let Some(&index) = recycled.indices.get(local) {
            return Some(index);
        }
        let absolute = recycled.window.map_or(0, |w| w.start) + local;
        let index = self
            .ctx
            .create_signal(Value::Int(i64::try_from(absolute).unwrap_or(i64::MAX)));
        recycled.indices.push(index);
        Some(index)
    }

    pub(super) fn list_window(
        &mut self,
        sv_uid: u32,
        attrs: &[Attr],
        rows: &[RenderNode],
        pools: super::layout::Pools<'_>,
        count: usize,
    ) -> Option<WindowSpec> {
        if let [RenderNode::For { pool, .. }] = rows
            && let Some(window) = pools.fors[*pool].recycling.as_ref().and_then(|r| r.window)
        {
            return Some(window);
        }
        self.scroll_window(sv_uid, attrs, count)
    }
}

#[cfg(test)]
mod offset_tests {
    use super::{Interpreter, ScrollAxis, Value};

    #[test]
    fn clamped_and_rounded_input_does_not_invalidate_a_scroll_binding() {
        let mut interp = Interpreter::new();
        let sig = interp.ctx.create_signal(Value::Int(0));
        let axis = ScrollAxis { sig, max: 100.0 };
        let drag = interp.capture_drag_axis(axis);
        let before = interp.ctx.edits();
        interp.nudge_scroll(axis, 10.0);
        interp.write_drag_axis(drag, -0.25);
        assert_eq!(interp.ctx.edits(), before);
        interp.write_drag_axis(drag, -0.75);
        assert_eq!(interp.ctx.edits(), before + 1);
        assert_eq!(interp.peek(sig), Value::Int(1));
    }
}
