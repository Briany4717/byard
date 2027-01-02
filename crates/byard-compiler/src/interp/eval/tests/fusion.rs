//! Fused elements (RFC-0084): a `fuse` container draws its children's plain
//! backgrounds as one group, and everything else as before.

use super::*;
use byard_core::frame::{GROUP_FUSE_ALIKE, MAX_FUSED_ELEMENTS, RenderFrame, ShapeRecord};

/// Lowers `src`'s `App`, ticks once and renders a 400×300 frame.
fn frame_of(src: &str) -> (Interpreter, RenderFrame) {
    let (mut interp, tree) = lower_named(src, "App");
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 400.0, 300.0);
    (interp, frame)
}

/// The fused-element group heads in `frame`.
fn fusions(frame: &RenderFrame) -> Vec<&byard_core::frame::CanvasShape> {
    frame
        .canvas_shapes()
        .iter()
        .filter(|s| s.group_mode == GROUP_FUSE_ALIKE)
        .collect()
}

#[test]
fn a_fuse_container_draws_its_childrens_backgrounds_as_one_group() {
    let (_, frame) = frame_of(
        "View App() { Row #[fuse: 12, gap: 8] { \
             Box #[bg: 0xF3F1EC, width: 60, height: 40] {} \
             Box #[bg: 0xF3F1EC, width: 60, height: 40] {} \
         } }",
    );
    let heads = fusions(&frame);
    assert_eq!(heads.len(), 1, "one group for the row");
    let head = heads[0];
    assert_eq!(head.group_count, 2);
    assert!((head.group_param - 12.0).abs() < f32::EPSILON);
    let records = &frame.shape_records()[head.group_first as usize..][..2];
    let box_kind = ShapeRecord::fused_box([0.0; 4], [0.0; 4], 0.0, [0.0; 4], [0.0; 4], 0.0).misc[0];
    assert!(
        records
            .iter()
            .all(|r| (r.misc[0] - box_kind).abs() < f32::EPSILON),
        "every member is a box"
    );
    assert!(
        (records[1].params0[0] - 68.0).abs() < 0.5,
        "the second box after the gap"
    );
    assert!(
        frame.instances().is_empty(),
        "a fused background is not also drawn on its own: {:?}",
        frame.instances()
    );
    // The quad reaches the fillet: the members' union grown by `k`.
    assert!(head.params[0] <= -11.9 && head.params[2] >= 128.0 + 23.9);
}

#[test]
fn a_stack_fuses_the_children_that_share_its_place() {
    let (_, frame) = frame_of(
        "View App() { ZStack #[fuse: 12, width: 200, height: 100, alignment: top_start] { \
             Box #[bg: 0xF3F1EC, width: 40, height: 100] {} \
             Box #[bg: 0xF3F1EC, width: 90, height: 60, translate.x: 40] {} \
         } }",
    );
    let heads = fusions(&frame);
    assert_eq!(heads.len(), 1);
    let records = &frame.shape_records()[heads[0].group_first as usize..];
    assert_eq!(heads[0].group_count, 2);
    assert!(
        (records[1].params0[0] - 40.0).abs() < 0.5,
        "a member is where its `translate` puts it: {:?}",
        records[1].params0
    );
}

#[test]
fn a_box_without_fuse_draws_its_childrens_backgrounds_as_before() {
    let (_, frame) = frame_of(
        "View App() { Row #[gap: 8] { \
             Box #[bg: 0xF3F1EC, width: 60, height: 40] {} \
             Box #[bg: 0xF3F1EC, width: 60, height: 40] {} \
         } }",
    );
    assert_eq!(fusions(&frame).len(), 0);
    assert_eq!(frame.instances().len(), 2);
}

#[test]
fn only_the_containers_own_children_are_fused() {
    let (_, frame) = frame_of(
        "View App() { Column #[fuse: 10] { \
             Box #[bg: 0xF3F1EC, width: 80, height: 40] { \
                 Box #[bg: 0x101114, width: 20, height: 20] {} \
             } \
         } }",
    );
    let heads = fusions(&frame);
    assert_eq!(
        heads[0].group_count, 1,
        "the child is fused, its child is not"
    );
    assert_eq!(frame.instances().len(), 1, "the grandchild draws itself");
}

#[test]
fn a_child_the_group_cannot_draw_keeps_its_own_background() {
    // A translucent fill, a gradient and a shadow each need the box
    // pipeline, so those children stand apart rather than draw wrongly.
    let (_, frame) = frame_of(
        "View App() { Row #[fuse: 10] { \
             Box #[bg: 0xF3F1EC, width: 40, height: 40] {} \
             Box #[bg: 0x80F3F1EC, width: 40, height: 40] {} \
             Box #[bg: 0xF3F1EC, shadow: md, width: 40, height: 40] {} \
         } }",
    );
    assert_eq!(fusions(&frame)[0].group_count, 1);
    assert!(
        frame.decorated().len() >= 2,
        "the other two draw on their own"
    );
}

#[test]
fn a_border_goes_with_the_background_into_the_group() {
    let (_, frame) = frame_of(
        "View App() { Row #[fuse: 10] { \
             Box #[bg: 0xF3F1EC, border: 0xCFCABD, border_width: 1, width: 40, height: 40] {} \
         } }",
    );
    let head = fusions(&frame)[0];
    let rec = frame.shape_records()[head.group_first as usize];
    assert!((rec.misc[2] - 1.0).abs() < f32::EPSILON, "the border width");
    assert!(rec.stroke_color[3] > 0.99, "the border colour");
    assert!(
        frame.decorated().is_empty(),
        "no ring drawn on its own as well"
    );
}

#[test]
fn a_translated_child_is_fused_where_it_is_drawn() {
    let (_, frame) = frame_of(
        "View App() { Box #[fuse: 10] { \
             Box #[bg: 0xF3F1EC, width: 40, height: 40, translate: (30, 5)] {} \
         } }",
    );
    let head = fusions(&frame)[0];
    let rec = frame.shape_records()[head.group_first as usize];
    assert!((rec.params0[0] - 30.0).abs() < 0.5 && (rec.params0[1] - 5.0).abs() < 0.5);
}

#[test]
fn children_past_the_cap_are_drawn_apart_and_reported() {
    let n = MAX_FUSED_ELEMENTS + 2;
    let items = (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(", ");
    let src = format!(
        "View App() {{ let xs = [{items}] Row #[fuse: 4] {{ for x in xs {{ \
             Box #[bg: 0xF3F1EC, width: 10, height: 10] {{}} \
         }} }} }}"
    );
    let (interp, frame) = frame_of(&src);
    assert_eq!(fusions(&frame)[0].group_count as usize, MAX_FUSED_ELEMENTS);
    assert_eq!(
        frame.instances().len(),
        2,
        "the two past the cap draw themselves"
    );
    assert!(interp.perf_warnings().iter().any(|w| matches!(
        w,
        PerfWarning::TooManyFusedElements { found, max }
            if *found == n && *max == MAX_FUSED_ELEMENTS
    )));
}

#[test]
fn the_group_sits_behind_what_the_children_draw() {
    let (_, frame) = frame_of(
        "View App() { Row #[fuse: 10] { \
             Box #[bg: 0xF3F1EC, width: 80, height: 40] { Text(\"Hola\") } \
         } }",
    );
    let head_depth = frame.canvas_depths()[0];
    let text_depth = frame.text_depths()[0];
    assert!(
        text_depth < head_depth,
        "later is nearer: the label ({text_depth}) is drawn over the group ({head_depth})"
    );
}
