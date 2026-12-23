//! Fused elements (RFC-0084).
//!
//! A container written with `fuse: <px>` draws the plain backgrounds of its
//! own children as one group: children of the same colour join where they come
//! within `fuse` of each other, with a fillet of that radius, and children of
//! different colours stay apart. Everything else a child draws (its text, its
//! own children, its ripple) is drawn as before, over the group.
//!
//! The group is reserved in the frame before the children are walked, so it
//! sits where their backgrounds would have been, and filled after, once the
//! walk has said which children had a background to give it. Routing this at
//! the place a background is pushed, rather than by looking ahead at the
//! children, is what makes a `for`, a `when`, a user view and a state block
//! work inside a fusing container with nothing of their own: a member is
//! whatever the child would have drawn, as it would have drawn it.

use super::{Interpreter, PerfWarning};
use byard_core::frame::{FusionSlot, MAX_FUSED_ELEMENTS, RenderFrame, ShapeRecord, Transform};

/// A fusing container being walked (RFC-0084 §5).
#[derive(Debug, Clone, Copy)]
pub(super) struct OpenFusion {
    /// Where its group was reserved in the frame.
    slot: FusionSlot,
    /// The fillet radius.
    k: f32,
    /// The paint level of its children: only an element drawn at this level
    /// is one of them.
    level: u32,
    /// Where its members start in [`Interpreter::fusion_members`].
    start: usize,
    /// How many children had a fusable background, the ones past
    /// [`MAX_FUSED_ELEMENTS`] included.
    offered: usize,
}

/// What a child would have drawn as its background, in its own coordinates.
#[derive(Debug, Clone, Copy)]
pub(super) struct FusionMember {
    /// `[x, y, w, h]`, laid out.
    pub(super) rect: [f32; 4],
    /// Corner radii `[top_left, top_right, bottom_right, bottom_left]`.
    pub(super) radii: [f32; 4],
    /// Corner smoothing (RFC-0031 §S1).
    pub(super) smooth: f32,
    /// The child's composed paint transform. Never a rotation: a rotated
    /// child is drawn unfused.
    pub(super) transform: Transform,
    /// The fill, opaque.
    pub(super) fill: [f32; 4],
    /// The border colour, transparent when there is none.
    pub(super) border: [f32; 4],
    /// The border width.
    pub(super) border_width: f32,
}

impl FusionMember {
    /// The member's record: its rect and corners carried through its
    /// transform onto the screen, where the group's field is evaluated.
    ///
    /// A transform here is a translation and a scale about a pivot, so the
    /// box stays a box; its corners scale by the smaller axis, which keeps a
    /// round corner round under a non-uniform scale.
    fn record(&self) -> ShapeRecord {
        let [left, top, width, height] = self.rect;
        let start = self.transform.apply_point([left, top]);
        let end = self.transform.apply_point([left + width, top + height]);
        let (x0, x1) = (start[0].min(end[0]), start[0].max(end[0]));
        let (y0, y1) = (start[1].min(end[1]), start[1].max(end[1]));
        let scale = self.transform.scale[0]
            .abs()
            .min(self.transform.scale[1].abs());
        ShapeRecord::fused_box(
            [x0, y0, x1 - x0, y1 - y0],
            self.radii.map(|r| r * scale),
            self.smooth,
            self.fill,
            self.border,
            self.border_width * scale,
        )
    }
}

impl Interpreter {
    /// Opens a fusing container's group, just before its children are walked.
    pub(super) fn open_fusion(&mut self, k: f32, frame: &mut RenderFrame) -> OpenFusion {
        let open = OpenFusion {
            slot: frame.reserve_fusion(),
            k,
            level: self.paint_level.saturating_add(1),
            start: self.fusion_members.len(),
            offered: 0,
        };
        self.fusions.push(open);
        open
    }

    /// Takes `member` into the innermost open group when the element drawing
    /// it is one of that group's children, and says whether it did.
    ///
    /// A group that already holds [`MAX_FUSED_ELEMENTS`] members does not take
    /// it: the element draws its background as it would unfused, and the group
    /// counts it so the frame can say why it stands apart.
    pub(super) fn take_fusion_member(&mut self, member: FusionMember) -> bool {
        let level = self.paint_level;
        let Some(open) = self.fusions.last_mut().filter(|o| o.level == level) else {
            return false;
        };
        open.offered += 1;
        if self.fusion_members.len() - open.start >= MAX_FUSED_ELEMENTS {
            return false;
        }
        self.fusion_members.push(member.record());
        true
    }

    /// Closes a fusing container's group once its children have been walked:
    /// gives the reserved slot its members and reports the ones it could not
    /// take.
    pub(super) fn close_fusion(&mut self, open: OpenFusion, frame: &mut RenderFrame) {
        let closed = self.fusions.pop();
        debug_assert!(
            closed.is_some_and(|c| c.slot == open.slot),
            "fusing containers close in the order they open"
        );
        let offered = closed.map_or(open.offered, |c| c.offered);
        let start = open.start.min(self.fusion_members.len());
        frame.fill_fusion(open.slot, open.k, &self.fusion_members[start..]);
        self.fusion_members.truncate(start);
        if offered > MAX_FUSED_ELEMENTS {
            self.perf_warnings.push(PerfWarning::TooManyFusedElements {
                found: offered,
                max: MAX_FUSED_ELEMENTS,
            });
        }
    }
}
