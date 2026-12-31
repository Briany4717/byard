use super::*;

/// A two-leaf column, built in a fixed order so a retained rebuild can be
/// asked to reproduce it exactly.
fn build(atlas: &mut LayoutAtlas, first: LeafSize, second: LeafSize) {
    let a = atlas.add_leaf(first).unwrap();
    let b = atlas.add_leaf(second).unwrap();
    let root = atlas
        .add_container(ContainerStyle::new(Some(200.0), Some(200.0)), &[a, b])
        .unwrap();
    atlas.set_root(root).unwrap();
}

fn fresh(first: LeafSize, second: LeafSize) -> LayoutAtlas {
    let mut atlas = LayoutAtlas::new();
    build(&mut atlas, first, second);
    atlas.compute(Viewport::new(200.0, 200.0)).unwrap();
    atlas
}

#[test]
fn an_identical_retained_build_marks_nothing_dirty() {
    let mut atlas = fresh(LeafSize::new(40.0, 20.0), LeafSize::new(40.0, 20.0));
    let generation = atlas.current_generation();

    atlas.begin_retained_build();
    build(
        &mut atlas,
        LeafSize::new(40.0, 20.0),
        LeafSize::new(40.0, 20.0),
    );
    assert!(atlas.end_retained_build(), "the build must be reusable");

    assert!(
        atlas.layout_dirty_targets().is_empty(),
        "nothing changed, so nothing may be marked"
    );
    assert_eq!(
        atlas.current_generation(),
        generation,
        "the retained path must not bump the view generation, that is what \
             invalidates every outstanding TargetId and is why the dirty \
             channel was unusable while every frame cleared"
    );
}

#[test]
fn a_changed_leaf_size_marks_exactly_that_slot() {
    let mut atlas = fresh(LeafSize::new(40.0, 20.0), LeafSize::new(40.0, 20.0));

    atlas.begin_retained_build();
    build(
        &mut atlas,
        LeafSize::new(40.0, 20.0),
        LeafSize::new(40.0, 99.0),
    );
    assert!(atlas.end_retained_build());

    let marked: Vec<u32> = atlas
        .layout_dirty_targets()
        .iter()
        .map(|t| t.index())
        .collect();
    assert_eq!(marked, vec![1], "only the second leaf's inputs moved");
}

#[test]
fn ids_are_reused_rather_than_reassigned() {
    // `next_target_index()` is `nodes_by_index.len()`, so a retained build
    // that created nodes instead of reusing them would silently hand every
    // element a different id, and every outstanding `TargetId`, hit-test
    // index and router key would point at the wrong element.
    let mut atlas = fresh(LeafSize::new(40.0, 20.0), LeafSize::new(40.0, 20.0));
    let before: Vec<AtlasNodeId> = atlas.nodes_by_index.clone();

    atlas.begin_retained_build();
    build(
        &mut atlas,
        LeafSize::new(40.0, 20.0),
        LeafSize::new(60.0, 20.0),
    );
    assert!(atlas.end_retained_build());

    assert_eq!(before, atlas.nodes_by_index);
    assert_eq!(atlas.node_count(), 3, "no node was added");
}

#[test]
fn a_kind_mismatch_aborts_the_retained_build() {
    // Default-deny (RFC-0032 §R4): a slot that does not hold what the walk
    // expects fails the whole pass rather than restyling a leaf as if it
    // were a container.
    let mut atlas = fresh(LeafSize::new(40.0, 20.0), LeafSize::new(40.0, 20.0));

    atlas.begin_retained_build();
    // A *text* leaf where an ordinary leaf lives.
    let err = atlas.add_text_leaf(TextLeaf {
        content: "x".to_string(),
        font_size: 12.0,
        weight: 400,
        spacing: crate::text::TypeSpacing::default(),
        axes: None,
        family: None,
        width: None,
        fallback: (10.0, 12.0),
        max_lines: None,
    });
    assert!(matches!(
        err,
        Err(AtlasError::RetainedSlotMismatch { index: 0 })
    ));
    assert!(
        !atlas.end_retained_build(),
        "the verdict must be `rebuild`, not `usable`"
    );
}

#[test]
fn nothing_is_compared_once_a_slot_was_refused() {
    // Three leaves in a column, walked as a leaf in a column of its own first:
    // what follows would fit its slot, and nothing it says can be used.
    let leaf = LeafSize::new(40.0, 20.0);
    let mut atlas = LayoutAtlas::new();
    let a = atlas.add_leaf(leaf).unwrap();
    let b = atlas.add_leaf(leaf).unwrap();
    let c = atlas.add_leaf(leaf).unwrap();
    let two = atlas
        .add_container(ContainerStyle::default(), &[a, b, c])
        .unwrap();
    atlas.set_root(two).unwrap();
    atlas.compute(Viewport::new(200.0, 200.0)).unwrap();

    atlas.begin_retained_build();
    let a = atlas.add_leaf(leaf).unwrap();
    assert!(
        atlas
            .add_container(ContainerStyle::default(), &[a])
            .is_err()
    );
    for _ in 0..2 {
        assert!(matches!(
            atlas.add_leaf(leaf),
            Err(AtlasError::RetainedSlotMismatch { .. })
        ));
    }
    assert!(!atlas.end_retained_build());
}

#[test]
fn a_short_walk_aborts_the_retained_build() {
    // The other direction: the walk produced fewer nodes than the retained
    // tree holds, so some slot is stale. Nothing about that is repairable
    // in place.
    let mut atlas = fresh(LeafSize::new(40.0, 20.0), LeafSize::new(40.0, 20.0));

    atlas.begin_retained_build();
    let _ = atlas.add_leaf(LeafSize::new(40.0, 20.0)).unwrap();
    assert!(!atlas.end_retained_build());
}

// ── Fingerprint arithmetic (RFC-0032 §R2) ─────────────────────────────

#[test]
fn negative_zero_is_not_the_same_fingerprint_as_zero() {
    // The dangerous one. Hashing the `f32` directly would make `-0.0` and
    // `0.0` compare equal, so a leaf that moved between them would be
    // reported permanently *clean*, silently, and with no way to see it.
    let mut a = LayoutFingerprint::new(NodeKind::Leaf);
    a.f32(0.0);
    let mut b = LayoutFingerprint::new(NodeKind::Leaf);
    b.f32(-0.0);
    assert_ne!(a.finish(), b.finish());
}

#[test]
fn nan_hashes_to_itself() {
    // The visible one. Hashing the `f32` directly would make `NaN != NaN`,
    // so a leaf holding one would be permanently dirty and would recompute
    // forever. Wasteful rather than wrong, but it would silently undo the
    // entire point of the retained path on any tree containing one.
    let mut a = LayoutFingerprint::new(NodeKind::Leaf);
    a.f32(f32::NAN);
    let mut b = LayoutFingerprint::new(NodeKind::Leaf);
    b.f32(f32::NAN);
    assert_eq!(a.finish(), b.finish());
}

#[test]
fn the_node_kind_is_part_of_the_fingerprint() {
    let mut a = LayoutFingerprint::new(NodeKind::Leaf);
    a.f32(1.0);
    let mut b = LayoutFingerprint::new(NodeKind::Container);
    b.f32(1.0);
    assert_ne!(
        a.finish(),
        b.finish(),
        "two different kinds carrying the same numbers must not collide \
             into `unchanged`"
    );
}

#[test]
fn text_content_is_part_of_the_layout_fingerprint() {
    // The row the whole RFC turns on: text content is layout-class, which
    // is what lets a clean text leaf skip glyph shaping and what makes a
    // missed classification produce un-wrapped text.
    let spec = |content: &str| TextLeaf {
        content: content.to_string(),
        font_size: 14.0,
        weight: 400,
        spacing: crate::text::TypeSpacing::default(),
        axes: None,
        family: None,
        width: None,
        fallback: (10.0, 14.0),
        max_lines: None,
    };
    let mut atlas = LayoutAtlas::new();
    let t = atlas.add_text_leaf(spec("hello")).unwrap();
    atlas.set_root(t).unwrap();
    atlas.compute(Viewport::new(200.0, 200.0)).unwrap();

    atlas.begin_retained_build();
    let t2 = atlas
        .add_text_leaf(spec("hello world, rather longer"))
        .unwrap();
    atlas.set_root(t2).unwrap();
    assert!(atlas.end_retained_build());

    assert_eq!(
        atlas.layout_dirty_targets().len(),
        1,
        "an edited string must mark its leaf for re-measurement"
    );
}

/// A family change moves the leaf's fingerprint; an unchanged one does not.
///
/// The negative half is the one that carries weight. A fingerprint that
/// invalidates on everything is trivially correct and useless: it would make
/// every text leaf re-measure on every frame, which is the cost the retained
/// path exists to remove. So this asserts both directions on the same leaf,
/// and the "nothing marked" half is the assertion that fails if production
/// stops taking the incremental path at all.
#[test]
fn a_family_change_marks_the_leaf_and_an_unchanged_one_does_not() {
    let spec = |family: Option<&str>| TextLeaf {
        content: "Handgloves".to_string(),
        font_size: 14.0,
        weight: 400,
        spacing: crate::text::TypeSpacing::default(),
        axes: None,
        family: family.map(std::sync::Arc::from),
        width: None,
        fallback: (10.0, 14.0),
        max_lines: None,
    };
    let mut atlas = LayoutAtlas::new();
    let t = atlas.add_text_leaf(spec(Some("Space Grotesk"))).unwrap();
    atlas.set_root(t).unwrap();
    atlas.compute(Viewport::new(200.0, 200.0)).unwrap();

    // Same family, byte for byte: nothing to re-measure.
    atlas.begin_retained_build();
    let same = atlas.add_text_leaf(spec(Some("Space Grotesk"))).unwrap();
    atlas.set_root(same).unwrap();
    assert!(atlas.end_retained_build());
    assert_eq!(
        atlas.layout_dirty_targets().len(),
        0,
        "an unchanged family must not mark the leaf: the retained path is \
         what keeps a steady scene from re-shaping every frame"
    );

    // A different family sets the same string to a different width, so the
    // leaf has to be measured again.
    atlas.begin_retained_build();
    let moved = atlas.add_text_leaf(spec(Some("Manrope"))).unwrap();
    atlas.set_root(moved).unwrap();
    assert!(atlas.end_retained_build());
    assert_eq!(
        atlas.layout_dirty_targets().len(),
        1,
        "a changed family must mark its leaf for re-measurement"
    );

    // And dropping the family entirely is a change too, not a return to a
    // neutral value that happens to hash the same as one of them.
    atlas.begin_retained_build();
    let dropped = atlas.add_text_leaf(spec(None)).unwrap();
    atlas.set_root(dropped).unwrap();
    assert!(atlas.end_retained_build());
    assert_eq!(atlas.layout_dirty_targets().len(), 1, "family → none");
}

/// The family reaches the sizer, rather than being carried on the leaf and
/// dropped on the way to the measurement.
///
/// The exact shape of defect this project keeps paying for: everything is
/// plumbed, every bookkeeping assertion passes, and the value never arrives
/// where it does the work.
#[test]
fn the_family_on_a_leaf_reaches_the_sizer() {
    #[derive(Default)]
    struct Recording(Vec<Option<String>>);
    impl crate::text::TextSizer for Recording {
        fn measure(
            &mut self,
            _content: &str,
            _font_size: f32,
            _wrap: Option<f32>,
            _face: crate::text::TextFace,
            family: Option<&str>,
        ) -> (f32, f32) {
            self.0.push(family.map(str::to_string));
            (40.0, 14.0)
        }
    }

    let mut atlas = LayoutAtlas::new();
    let t = atlas
        .add_text_leaf(TextLeaf {
            content: "Handgloves".to_string(),
            font_size: 14.0,
            weight: 400,
            spacing: crate::text::TypeSpacing::default(),
            axes: None,
            family: Some(std::sync::Arc::from("Space Grotesk")),
            width: None,
            fallback: (10.0, 14.0),
            max_lines: None,
        })
        .unwrap();
    atlas.set_root(t).unwrap();
    let mut sizer = Recording::default();
    atlas
        .compute_with_text(Viewport::new(200.0, 200.0), &mut sizer)
        .unwrap();
    assert!(
        sizer
            .0
            .iter()
            .any(|f| f.as_deref() == Some("Space Grotesk")),
        "the sizer was asked to measure without the leaf's family: {:?}",
        sizer.0
    );
}

#[test]
fn recompute_dirty_with_text_reaches_the_sizer() {
    // RFC-0032 §R5: the sizer-less `recompute_dirty` would size this leaf
    // at its fallback. The whole reason `recompute_dirty_with_text` exists
    // is that the fallback is a *single line*.
    struct FixedSizer;
    impl crate::text::TextSizer for FixedSizer {
        fn measure(
            &mut self,
            _content: &str,
            _font_size: f32,
            _wrap: Option<f32>,
            _face: crate::text::TextFace,
            _family: Option<&str>,
        ) -> (f32, f32) {
            (77.0, 88.0)
        }
    }

    let mut atlas = LayoutAtlas::new();
    let t = atlas
        .add_text_leaf(TextLeaf {
            content: "hello".to_string(),
            font_size: 14.0,
            weight: 400,
            spacing: crate::text::TypeSpacing::default(),
            axes: None,
            family: None,
            width: None,
            fallback: (10.0, 14.0),
            max_lines: None,
        })
        .unwrap();
    let root = atlas
        .add_container(
            // `Start`, not the default `Stretch`: a stretched child is
            // sized by its parent and would report 200 whatever the sizer
            // said, which would make this test pass for the wrong reason.
            ContainerStyle::new(Some(200.0), Some(200.0)).with_align(Align::Start),
            &[t],
        )
        .unwrap();
    atlas.set_root(root).unwrap();
    atlas
        .compute_with_text(Viewport::new(200.0, 200.0), &mut FixedSizer)
        .unwrap();

    atlas.mark_dirty_all(&[TargetId::new(
        0,
        atlas.current_generation(),
        TargetKind::AtlasNode as u16,
    )]);
    atlas
        .recompute_dirty_with_text(Viewport::new(200.0, 200.0), &mut FixedSizer)
        .unwrap();

    let rect = atlas.resolved_rect(t).unwrap().unwrap();
    assert!(
        (rect.height - 88.0).abs() < 1.5,
        "the retained path resolved height {}, it fell back to the \
             single-line size instead of asking the sizer",
        rect.height
    );
}

/// A container with one fixed child, built with the given style, then rebuilt
/// retained with another: the second layout must be the one the style says.
fn restyled_container_width(first: ContainerStyle, second: ContainerStyle) -> f32 {
    let build = |atlas: &mut LayoutAtlas, style: ContainerStyle| {
        let leaf = atlas.add_leaf(LeafSize::new(10.0, 10.0)).unwrap();
        let c = atlas.add_container(style, &[leaf]).unwrap();
        let root = atlas
            .add_container(
                ContainerStyle::new(Some(300.0), Some(300.0))
                    .with_direction(FlexDir::Row)
                    .with_align(Align::Start),
                &[c],
            )
            .unwrap();
        atlas.set_root(root).unwrap();
        c
    };
    let mut atlas = LayoutAtlas::new();
    build(&mut atlas, first);
    atlas.compute(Viewport::new(300.0, 300.0)).unwrap();
    atlas.begin_retained_build();
    let c = build(&mut atlas, second);
    assert!(atlas.end_retained_build());
    atlas.recompute_dirty(Viewport::new(300.0, 300.0)).unwrap();
    atlas.resolved_rect(c).unwrap().unwrap().width
}

#[test]
fn a_changed_min_width_relayouts_on_the_retained_path() {
    let plain = ContainerStyle::default();
    let floored = ContainerStyle::default().with_min_size(Some(120.0), None);
    let w = restyled_container_width(plain, floored);
    assert!((w - 120.0).abs() < 0.5, "min_width must apply, got {w}");
}

#[test]
fn a_changed_min_height_relayouts_on_the_retained_path() {
    // Same shape on the other axis, read through the child's column.
    let tall = ContainerStyle::default().with_min_size(None, Some(150.0));
    let build = |atlas: &mut LayoutAtlas, style: ContainerStyle| {
        let leaf = atlas.add_leaf(LeafSize::new(10.0, 10.0)).unwrap();
        let c = atlas.add_container(style, &[leaf]).unwrap();
        let root = atlas
            .add_container(
                ContainerStyle::new(Some(300.0), Some(300.0)).with_align(Align::Start),
                &[c],
            )
            .unwrap();
        atlas.set_root(root).unwrap();
        c
    };
    let mut atlas = LayoutAtlas::new();
    build(&mut atlas, ContainerStyle::default());
    atlas.compute(Viewport::new(300.0, 300.0)).unwrap();
    atlas.begin_retained_build();
    let c = build(&mut atlas, tall);
    assert!(atlas.end_retained_build());
    atlas.recompute_dirty(Viewport::new(300.0, 300.0)).unwrap();
    let h = atlas.resolved_rect(c).unwrap().unwrap().height;
    assert!((h - 150.0).abs() < 0.5, "min_height must apply, got {h}");
}

/// A 100 wide row of two 80 wide leaves, the first optionally `shrink: 0`,
/// built in a fixed order for a retained rebuild.
fn build_row(atlas: &mut LayoutAtlas, first: FlexItem) {
    let a = atlas.add_leaf(LeafSize::new(80.0, 20.0)).unwrap();
    atlas.set_flex_item(a, first).unwrap();
    let b = atlas.add_leaf(LeafSize::new(80.0, 20.0)).unwrap();
    let root = atlas
        .add_container(ContainerStyle::new(Some(100.0), Some(40.0)), &[a, b])
        .unwrap();
    atlas.set_root(root).unwrap();
}

fn first_width(atlas: &LayoutAtlas) -> f32 {
    atlas
        .resolved_rect(atlas.nodes_by_index[0])
        .unwrap()
        .unwrap()
        .width
}

#[test]
fn a_flex_item_survives_an_identical_retained_build_without_dirtying_it() {
    let keep = FlexItem {
        shrink: Some(0.0),
        ..FlexItem::default()
    };
    let mut atlas = LayoutAtlas::new();
    build_row(&mut atlas, keep);
    atlas.compute(Viewport::new(200.0, 200.0)).unwrap();
    assert!((first_width(&atlas) - 80.0).abs() < 0.01, "shrink: 0 held");

    atlas.begin_retained_build();
    build_row(&mut atlas, keep);
    assert!(atlas.end_retained_build());
    assert!(
        atlas.layout_dirty_targets().is_empty(),
        "an unchanged item marks nothing"
    );
}

#[test]
fn a_flex_item_changed_or_dropped_between_retained_builds_is_followed() {
    let keep = FlexItem {
        shrink: Some(0.0),
        ..FlexItem::default()
    };
    let mut atlas = LayoutAtlas::new();
    build_row(&mut atlas, keep);
    atlas.compute(Viewport::new(200.0, 200.0)).unwrap();

    // Dropped: the leaf is back to the shrink it was built with.
    atlas.begin_retained_build();
    build_row(&mut atlas, FlexItem::default());
    assert!(atlas.end_retained_build());
    atlas.recompute_dirty(Viewport::new(200.0, 200.0)).unwrap();
    assert!(
        (first_width(&atlas) - 50.0).abs() < 0.01,
        "{}",
        first_width(&atlas)
    );

    // Written again.
    atlas.begin_retained_build();
    build_row(&mut atlas, keep);
    assert!(atlas.end_retained_build());
    atlas.recompute_dirty(Viewport::new(200.0, 200.0)).unwrap();
    assert!(
        (first_width(&atlas) - 80.0).abs() < 0.01,
        "{}",
        first_width(&atlas)
    );
}

#[test]
fn borrowed_text_survives_its_source_and_tracks_retained_edits() {
    let mut atlas = LayoutAtlas::new();
    for (i, label) in ["before", "before", "after"].iter().enumerate() {
        if i != 0 {
            atlas.begin_retained_build();
        }
        let id = {
            let source = String::from(*label);
            atlas
                .add_text_leaf_cow(
                    TextLeaf {
                        content: std::borrow::Cow::Borrowed(&source),
                        font_size: 14.0,
                        weight: 400,
                        spacing: crate::text::TypeSpacing::default(),
                        axes: None,
                        family: None,
                        width: None,
                        fallback: (10.0, 14.0),
                        max_lines: None,
                    },
                    super::TextBox::default(),
                )
                .unwrap()
        };
        atlas.set_root(id).unwrap();
        if i == 0 {
            atlas.compute(Viewport::new(200.0, 200.0)).unwrap();
        } else {
            assert!(atlas.end_retained_build());
            assert_eq!(atlas.layout_dirty_targets().len(), usize::from(i == 2));
        }
        assert_eq!(atlas.text_specs[&id.node_id].content, *label);
    }
}

#[test]
fn flipping_layout_direction_marks_retained_container_dirty_and_reflows() {
    use crate::i18n::LayoutDirection;

    let mut atlas = LayoutAtlas::new();
    let build = |atlas: &mut LayoutAtlas, dir: LayoutDirection| {
        let first = atlas.add_leaf(LeafSize::new(30.0, 20.0)).unwrap();
        let second = atlas.add_leaf(LeafSize::new(50.0, 20.0)).unwrap();
        let row = atlas
            .add_container(
                ContainerStyle::new(Some(200.0), Some(40.0))
                    .with_direction(FlexDir::Row)
                    .with_layout_direction(dir),
                &[first, second],
            )
            .unwrap();
        atlas.set_root(row).unwrap();
        (first, second, row)
    };

    let (first, second, _) = build(&mut atlas, LayoutDirection::Ltr);
    atlas.compute(Viewport::new(200.0, 40.0)).unwrap();
    let first_ltr = atlas.resolved_rect(first).unwrap().unwrap().x;
    let second_ltr = atlas.resolved_rect(second).unwrap().unwrap().x;
    assert!(first_ltr < second_ltr);

    atlas.begin_retained_build();
    let (first, second, _) = build(&mut atlas, LayoutDirection::Rtl);
    assert!(atlas.end_retained_build());
    assert_eq!(atlas.layout_dirty_targets().len(), 1);
    atlas.recompute_dirty(Viewport::new(200.0, 40.0)).unwrap();
    let first_rtl = atlas.resolved_rect(first).unwrap().unwrap().x;
    let second_rtl = atlas.resolved_rect(second).unwrap().unwrap().x;
    assert!(first_rtl > second_rtl);
}
