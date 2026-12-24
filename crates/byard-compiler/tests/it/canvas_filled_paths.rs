//! RFC-0037 Tier-2: filled paths, their gradients, and the cache that makes a
//! live chart affordable.
//!
//! The interesting claims here are not "a triangle appeared". They are that an
//! unchanged path does not tessellate twice, that the flattening tolerance
//! follows the shape's on-screen size, and that a path gradient is the box
//! gradient, not a second one that agrees today.

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_core::frame::RenderFrame;

/// Lowers and renders one view, returning the interpreter and its frame.
fn run(source: &str) -> (Interpreter, Vec<RenderNode>, RenderFrame) {
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let tree = interp.lower_view(&parsed.views[0], &known);
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 800.0, 600.0);
    (interp, tree, frame)
}

/// A canvas holding one filled path, with whatever paint arguments are given.
fn area(paint: &str) -> String {
    format!(
        "View Main() {{ Canvas #[width: 200, height: 100] {{ \
            path({paint}) {{ \
                move(0, 100) \
                line(0, 40) \
                cubic(60, 0, 140, 80, 200, 20) \
                line(200, 100) \
                close() \
            }} \
        }} }}"
    )
}

#[test]
fn a_closed_path_fills_its_interior() {
    let (interp, _, frame) = run(&area("fill: 0xFF5B8DEF"));
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());

    let fills = frame.fills();
    assert_eq!(fills.len(), 1, "one path, one fill");
    let mesh = &fills[0].mesh;
    assert!(
        mesh.indices.len() >= 3 && mesh.indices.len() % 3 == 0,
        "a filled area is whole triangles: {} indices",
        mesh.indices.len()
    );
    assert!(
        mesh.vertices.len() >= 4,
        "a curve flattens to more than its control points"
    );
    // The mesh lives in the canvas' own space, and its bounds are what a
    // gradient is measured against.
    assert!(
        mesh.bounds[2] > 100.0 && mesh.bounds[3] > 50.0,
        "{:?}",
        mesh.bounds
    );
    assert_eq!(interp.tessellations(), 1);
}

#[test]
fn an_unchanged_path_reuses_its_mesh_instead_of_tessellating_again() {
    // The claim the whole cache exists for, and the one that keeps a chart in
    // budget (an incremental path needs an assertion that fails when
    // production stops taking it).
    let (mut interp, tree, _) = run(&area("fill: 0xFF5B8DEF"));
    assert_eq!(interp.tessellations(), 1);

    for _ in 0..10 {
        let mut frame = RenderFrame::new();
        interp.tick();
        interp.render(&tree, &mut frame, 800.0, 600.0);
        assert_eq!(frame.fills().len(), 1, "it still draws every frame");
    }
    assert_eq!(
        interp.tessellations(),
        1,
        "ten frames of an unchanged chart must tessellate nothing"
    );
}

/// A path is measured from its canvas' corner: one that moves, as in a list that
/// scrolls, is not tessellated again, and what is drawn many times is in memory once.
#[test]
fn canvases_that_draw_the_same_share_one_mesh_wherever_they_are() {
    let (interp, _, frame) = run("View Main() { Column #[gap: 7, p: 5] { for i in 0..12 { \
            Box #[rotate: 30deg] { Canvas #[width: 20, height: 20] { path(fill: 0xFF5B8DEF) { \
                move(0, 0) line(20, 0) cubic(20, 12, 12, 20, 0, 20) close() \
            } } } \
        } } }");
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    assert_eq!((frame.fills().len(), interp.tessellations()), (12, 1));
    for (i, fill) in frame.fills().iter().enumerate() {
        // Turned about its own middle, each a row under the one before.
        #[allow(clippy::cast_precision_loss)]
        let middle = [15.0, 15.0 + 27.0 * i as f32];
        let found = fill.transform.apply_point([10.0, 10.0]);
        assert!(
            (found[0] - middle[0]).abs() < 0.01 && (found[1] - middle[1]).abs() < 0.01,
            "row {i} is at {found:?}, not {middle:?}"
        );
    }
}

#[test]
fn a_small_corner_is_as_round_in_a_wide_canvas_as_in_a_small_one() {
    let corner = |width: u32| {
        let source = format!(
            "View Main() {{ Canvas #[width: {width}, height: 40] {{ \
                path(fill: 0xFF5B8DEF) {{ \
                    move(0, 24) cubic(0, 11, 11, 0, 24, 0) line(24, 24) close() \
                }} \
            }} }}"
        );
        let (_, _, frame) = run(&source);
        frame.fills()[0].mesh.vertices.len()
    };
    assert_eq!(corner(40), corner(700));
}

#[test]
fn a_path_whose_numbers_changed_is_tessellated_again() {
    // The other half of the same claim: a cache that never misses is a cache
    // that is showing stale geometry.
    let source = "View Main() { var top = 40.0 \
        Canvas #[width: 200, height: 100] { \
            path(fill: 0xFF5B8DEF) { move(0, 100) line(0, top) line(200, 100) close() } \
        } \
        Button(\"raise\") => top = 10.0 }";
    let (mut interp, tree, _) = run(source);
    assert_eq!(interp.tessellations(), 1);

    // Re-render unchanged: still one.
    let mut frame = RenderFrame::new();
    interp.tick();
    interp.render(&tree, &mut frame, 800.0, 600.0);
    assert_eq!(interp.tessellations(), 1);

    // Now move a coordinate, and the mesh is rebuilt.
    interp.dispatch_events(&[byard_core::InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind: byard_core::platform::EventKind::Tap,
        pos: (30.0, 130.0),
        delta: (0.0, 0.0),
        payload: None,
        time_ms: 1,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    }]);
    interp.tick();
    let mut frame = RenderFrame::new();
    interp.render(&tree, &mut frame, 800.0, 600.0);
    assert_eq!(
        interp.tessellations(),
        2,
        "a path whose data moved has to be re-tessellated"
    );
}

#[test]
fn flattening_follows_the_shape_on_screen_size() {
    // A sparkline in a small card and the same curve across a large one are
    // the same commands and want very different triangle counts (RFC-0037).
    let curve = |w: u32, h: u32| {
        format!(
            "View Main() {{ Canvas #[width: {w}, height: {h}] {{ \
                path(fill: 0xFF5B8DEF) {{ \
                    move(0, {h}) \
                    cubic({}, 0, {}, {h}, {w}, 0) \
                    close() \
                }} \
            }} }}",
            w / 3,
            2 * w / 3
        )
    };
    let (_, _, small) = run(&curve(40, 24));
    let (_, _, large) = run(&curve(1200, 700));
    let small_tris = small.fills()[0].mesh.indices.len();
    let large_tris = large.fills()[0].mesh.indices.len();
    assert!(
        large_tris > small_tris,
        "a big curve flattens finer than a small one: {small_tris} vs {large_tris}"
    );
}

#[test]
fn an_unclosed_fill_closes_itself_rather_than_drawing_nothing() {
    // The RFC's resolved question: an open filled path is almost always an
    // oversight, and the obviously-intended shape is the one that closes.
    let (interp, _, frame) = run("View Main() { Canvas #[width: 100, height: 100] { \
            path(fill: 0xFF5B8DEF) { move(10, 90) line(50, 10) line(90, 90) } \
        } }");
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    assert!(
        !frame.fills()[0].mesh.indices.is_empty(),
        "the triangle closed itself and filled"
    );
}

#[test]
fn winding_decides_what_a_self_intersecting_path_encloses() {
    // A square with a square hole traced the same direction: `nonzero` fills
    // the lot, `even_odd` leaves the hole.
    let shape = |winding: &str| {
        format!(
            "View Main() {{ Canvas #[width: 100, height: 100] {{ \
                path(fill: 0xFF5B8DEF, winding: {winding}) {{ \
                    move(0, 0) line(100, 0) line(100, 100) line(0, 100) close() \
                    move(25, 25) line(75, 25) line(75, 75) line(25, 75) close() \
                }} \
            }} }}"
        )
    };
    let (_, _, nonzero) = run(&shape("nonzero"));
    let (_, _, even_odd) = run(&shape("even_odd"));
    let area_of = |frame: &RenderFrame| {
        let mesh = &frame.fills()[0].mesh;
        mesh.indices
            .chunks_exact(3)
            .map(|t| {
                let p = |i: u32| mesh.vertices[i as usize].pos;
                let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
                ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() * 0.5
            })
            .sum::<f32>()
    };
    let solid = area_of(&nonzero);
    let holed = area_of(&even_odd);
    assert!(
        solid > holed + 1000.0,
        "even_odd must leave the inner square out: {solid} vs {holed}"
    );
}

#[test]
#[allow(
    clippy::float_cmp,
    reason = "the point is that the two are bit-identical: an approximate match would pass while they drifted"
)]
fn a_path_gradient_is_the_box_gradient() {
    // RFC-0037 shares RFC-0035's descriptor rather than forking it, so the
    // *same* words produce the same value on a path as on a box. Read both
    // out of one frame and compare them field by field.
    let (interp, _, frame) = run("View Main() { \
            Box #[width: 200, height: 100, bg: 0xFF101010, \
                  gradient: (kind: linear, angle: 90deg, from: 0xFFF9A8A8, to: 0x00000000)] {} \
            Canvas #[width: 200, height: 100] { \
                path(fill: 0xFF000000, \
                     gradient: (kind: linear, angle: 90deg, from: 0xFFF9A8A8, to: 0x00000000)) { \
                    move(0, 100) line(0, 0) line(200, 0) line(200, 100) close() \
                } \
            } \
        }");
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    let box_gradient = frame.decorated()[0].gradient.expect("the box has one");
    let path_gradient = frame.fills()[0].gradient.expect("the path has one");
    assert_eq!(
        box_gradient, path_gradient,
        "one descriptor, one parser: a path gradient cannot mean something else"
    );
    assert_eq!(box_gradient.axis(), path_gradient.axis());
}

#[test]
fn a_path_body_starts_with_a_move() {
    let (interp, _, _) = run("View Main() { Canvas #[width: 100, height: 100] { \
            path(fill: 0xFF5B8DEF) { line(50, 50) close() } \
        } }");
    assert!(
        interp
            .errors()
            .iter()
            .any(|e| e.kind() == "PathMustStartWithMove"),
        "a path with no start point must be refused: {:?}",
        interp.errors()
    );
}

#[test]
fn an_unknown_path_command_is_named_with_a_hint() {
    let (interp, _, _) = run("View Main() { Canvas #[width: 100, height: 100] { \
            path(fill: 0xFF5B8DEF) { move(0, 0) lien(50, 50) close() } \
        } }");
    assert!(
        interp
            .errors()
            .iter()
            .any(|e| e.kind() == "UnknownShapeCommand"),
        "{:?}",
        interp.errors()
    );
}

#[test]
fn a_command_missing_a_coordinate_is_a_compile_error() {
    let (interp, _, _) = run("View Main() { Canvas #[width: 100, height: 100] { \
            path(fill: 0xFF5B8DEF) { move(0) line(50, 50) close() } \
        } }");
    assert!(
        !interp.errors().is_empty(),
        "a `move` with one number is not a point"
    );
}

#[test]
fn a_static_path_still_takes_the_atlas_path() {
    // The dividing line the RFC documents: `d:` art is baked and reused,
    // a command body is tessellated. Both remain `path`, and the one with no
    // body must not have started producing meshes.
    let (interp, _, frame) = run("View Main() { Canvas #[width: 100, height: 100] { \
            path(d: \"M10 10 L90 10 L50 90 Z\", fill: 0xFF5B8DEF) \
        } }");
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    assert!(
        frame.fills().is_empty(),
        "a `d:` path is Tier-1 and does not tessellate"
    );
}

/// How long the strip of a mesh's soft edge is, all of its sides together. A side is
/// two triangles with no area, both as long as it, before the screen gives them width.
fn soft_edge(source: &str) -> f32 {
    let (interp, _, frame) = run(source);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    let mesh = &frame.fills()[0].mesh;
    let at = |i: usize| mesh.vertices[mesh.indices[i] as usize].pos;
    let is_strip = |i: &usize| {
        let same =
            |a: usize, b: usize| at(*i + a).map(f32::to_bits) == at(*i + b).map(f32::to_bits);
        same(0, 1) || same(1, 2) || same(0, 2)
    };
    (0..mesh.indices.len())
        .step_by(3)
        .filter(is_strip)
        .map(|i| {
            let long = |a: usize, b: usize| {
                let ([x0, y0], [x1, y1]) = (at(i + a), at(i + b));
                (x1 - x0).hypot(y1 - y0)
            };
            long(0, 1).max(long(1, 2)) / 2.0
        })
        .sum()
}

/// The soft edge goes round what is painted, once, and nowhere inside it: a seam between
/// two of the mesh's triangles, or a line's two ends that meet, would show as a hairline.
#[test]
fn a_path_has_a_soft_edge_round_it_and_none_inside() {
    use std::f32::consts::PI;
    const CIRCLE: &str = "move(80, 50) cubic(80, 66.569, 66.569, 80, 50, 80) \
        cubic(33.431, 80, 20, 66.569, 20, 50) cubic(20, 33.431, 33.431, 20, 50, 20) \
        cubic(66.569, 20, 80, 33.431, 80, 50) close()";
    const SQUARE: &str = "move(20, 20) line(80, 20) line(80, 80) line(20, 80) close()";
    // One with points in the middle of its sides, where a triangle of no area may go.
    const DOTTED: &str = "move(20, 20) line(40, 20) line(60, 20) line(80, 20) line(80, 50) \
        line(80, 80) line(50, 80) line(20, 80) line(20, 60) close()";
    const BARS: &str = "move(10, 10) line(90, 10) line(90, 30) line(10, 30) close() \
        move(40, 5) line(60, 5) line(60, 95) line(40, 95) close()";
    const STAR: &str = "move(50, 10) line(73.51, 82.36) line(11.96, 37.64) \
        line(88.04, 37.64) line(26.49, 82.36) close()";
    const FAR: &str =
        "move(1003.1, 507.7) cubic(1040.3, 480.9, 1080.7, 590.1, 1003.1, 577.7) close()";
    let fill = "fill: 0xFFFFFFFF";
    let line = "stroke: 0xFFFFFFFF, stroke_width: 6";
    // A star's outline is ten of the pieces its lines cut each other in.
    let piece = 76.084 * 0.381_966;
    for (what, paint, body, expected) in [
        ("a square", fill, SQUARE, 240.0),
        ("a square with points on its sides", fill, DOTTED, 240.0),
        ("a circle", fill, CIRCLE, 60.0 * PI),
        ("two bars that cross", fill, BARS, 2.0 * (80.0 + 90.0)),
        ("a star", fill, STAR, 10.0 * piece),
        ("a square's line", line, SQUARE, 4.0 * (66.0 + 54.0)),
        ("a circle's line", line, CIRCLE, 2.0 * PI * (33.0 + 27.0)),
        ("a dotted square's line", line, DOTTED, 4.0 * (66.0 + 54.0)),
        (
            "an open line",
            line,
            "move(10, 10) line(90, 10)",
            2.0 * (80.0 + 6.0),
        ),
    ] {
        let source = format!(
            "View Main() {{ Canvas #[width: 100, height: 100] {{ path({paint}) {{ {body} }} }} }}"
        );
        let found = soft_edge(&source);
        assert!(
            (found - expected).abs() < expected * 0.004,
            "{what} has {found} of soft edge, and {expected} of outline"
        );
    }
    // Where rounding is coarser: twice the length of the curve, near enough.
    let closed = soft_edge(&format!(
        "View Main() {{ Canvas #[width: 100, height: 100] {{ path({line}) {{ {FAR} }} }} }}"
    ));
    let filled = soft_edge(&format!(
        "View Main() {{ Canvas #[width: 100, height: 100] {{ path({fill}) {{ {FAR} }} }} }}"
    ));
    assert!(
        (closed - filled * 2.0).abs() < 2.0,
        "the line has {closed} of soft edge, and the shape {filled}"
    );
}
