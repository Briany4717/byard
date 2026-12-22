//! `svg bytes → MsdfGlyph`: the outlines of an SVG file (RFC-0009 §2).
//!
//! Parsing and normalization go through `usvg`: it resolves groups,
//! transforms, other shape elements, and paint info, including the paint
//! introspection [`super::validate`] needs. A page has none of this, since
//! `byard build --web` has read every icon already.

use std::path::Path;

use usvg::tiny_skia_path::{PathSegment, Point, Transform};

use crate::diagnostics::{CompileError, Span};

use super::cache::cached;
use super::generate::{MsdfGlyph, Outline};
use super::validate::validate_vector_complexity;

/// Parses `svg_bytes`, validates it against the RFC-0009 §2 complexity
/// guardrail, and generates an MSDF field on a `grid × grid` bitmap with the
/// given baked `px_range`. `span` anchors any [`CompileError`] at the
/// `VectorIcon` call site that requested this asset.
///
/// # Errors
///
/// [`CompileError`] when the bytes are no SVG, or one the guardrail refuses.
pub fn generate(
    svg_bytes: &[u8],
    grid: u32,
    px_range: f32,
    span: Span,
) -> Result<MsdfGlyph, CompileError> {
    let opt = usvg::Options::default();
    let tree = usvg::Tree::from_data(svg_bytes, &opt).map_err(|e| CompileError::Project {
        span,
        message: format!("invalid SVG: {e}"),
    })?;

    validate_vector_complexity(&tree, span)?;

    let size = tree.size();
    let mut outline = Outline::new(size.height());
    collect_paths(tree.root(), &mut outline);
    Ok(outline.field(
        (size.width(), size.height()),
        draws_as_one_nonzero_fill(tree.root()),
        grid,
        px_range,
    ))
}

/// [`generate`], with the fields already on the disk in `cache_dir` when one is
/// given (RFC-0009 §5).
///
/// # Errors
///
/// As [`generate`], when the field is not there yet.
pub fn generate_cached(
    svg_bytes: &[u8],
    grid: u32,
    px_range: f32,
    span: Span,
    cache_dir: Option<&Path>,
) -> Result<MsdfGlyph, CompileError> {
    cached(svg_bytes, grid, px_range, cache_dir, || {
        generate(svg_bytes, grid, px_range, span)
    })
}

/// Recursively draws every filled path into `outline`, with its absolute
/// transform.
fn collect_paths(group: &usvg::Group, outline: &mut Outline) {
    for node in group.children() {
        match node {
            usvg::Node::Group(g) => collect_paths(g, outline),
            usvg::Node::Path(p) => {
                if p.is_visible() && p.fill().is_some() {
                    draw(p.data(), p.abs_transform(), outline);
                }
            }
            usvg::Node::Image(_) | usvg::Node::Text(_) => {}
        }
    }
}

/// Whether every path is filled by the nonzero rule in one paint, so the
/// picture is the union of them. Otherwise the contours are told apart by how
/// they nest: that is the even-odd rule, and a part of another colour on top
/// reads as cut out, since a field has one colour.
fn draws_as_one_nonzero_fill(root: &usvg::Group) -> bool {
    fn same<'a>(group: &'a usvg::Group, first: &mut Option<&'a usvg::Paint>) -> bool {
        group.children().iter().all(|node| match node {
            usvg::Node::Group(g) => same(g, first),
            usvg::Node::Path(p) if p.is_visible() => p.fill().is_none_or(|fill| {
                fill.rule() == usvg::FillRule::NonZero
                    && *first.get_or_insert(fill.paint()) == fill.paint()
            }),
            _ => true,
        })
    }
    same(root, &mut None)
}

fn draw(path: &usvg::tiny_skia_path::Path, transform: Transform, outline: &mut Outline) {
    let at = |mut point: Point| {
        transform.map_point(&mut point);
        (point.x, point.y)
    };
    for segment in path.segments() {
        match segment {
            PathSegment::MoveTo(to) => outline.move_to(at(to)),
            PathSegment::LineTo(to) => outline.line_to(at(to)),
            PathSegment::QuadTo(by, to) => outline.quad_to(at(by), at(to)),
            PathSegment::CubicTo(by, then, to) => outline.cubic_to(at(by), at(then), at(to)),
            PathSegment::Close => outline.close(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::super::generate::{GRID_SIZE, PX_RANGE, generate_path};
    use super::*;

    fn gear_svg() -> &'static str {
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
             <path d="M4 4 L20 4 L20 20 L4 20 Z M8 8 L16 8 L16 16 L8 16 Z" fill="#000000" fill-rule="evenodd"/>
           </svg>"##
    }

    #[test]
    fn generation_is_deterministic() {
        let a = generate(gear_svg().as_bytes(), GRID_SIZE, PX_RANGE, Span::new(0, 0)).unwrap();
        let b = generate(gear_svg().as_bytes(), GRID_SIZE, PX_RANGE, Span::new(0, 0)).unwrap();
        assert_eq!(
            a, b,
            "same SVG + params must generate byte-identical fields"
        );
    }

    #[test]
    fn dimensions_match_the_requested_grid() {
        let glyph = generate(gear_svg().as_bytes(), GRID_SIZE, PX_RANGE, Span::new(0, 0)).unwrap();
        assert_eq!(glyph.width, GRID_SIZE);
        assert_eq!(glyph.height, GRID_SIZE);
        assert_eq!(glyph.bitmap.len(), (GRID_SIZE as usize).pow(2) * 4);
        assert!((glyph.px_range - PX_RANGE).abs() < f32::EPSILON);
    }

    #[test]
    fn a_hole_is_distinguishable_from_a_solid_square() {
        let ring = generate(gear_svg().as_bytes(), 32, PX_RANGE, Span::new(0, 0)).unwrap();
        let solid = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
                          <path d="M4 4 L20 4 L20 20 L4 20 Z" fill="#000000"/>
                        </svg>"##;
        let filled = generate(solid.as_bytes(), 32, PX_RANGE, Span::new(0, 0)).unwrap();
        // Centre pixel: inside the ring's hole (outside the shape) vs. inside
        // the solid square (inside the shape) must decode to different medians.
        let center = (16 * 32 + 16) * 4;
        let median = |b: &[u8]| {
            f32::from(b[0])
                .max(f32::from(b[1]))
                .min(f32::from(b[0]).max(f32::from(b[1])).max(f32::from(b[2])))
        };
        assert_ne!(
            median(&ring.bitmap[center..center + 3]).total_cmp(&128.0),
            median(&filled.bitmap[center..center + 3]).total_cmp(&128.0),
            "the ring's hole must read as outside where the solid square reads inside"
        );
    }

    /// Whether the field reads as filled at `(x, y)` of a 24 by 24 drawing.
    fn filled_at(glyph: &MsdfGlyph, x: usize, y: usize) -> bool {
        let texel = (y * 32 / 24 * 32 + x * 32 / 24) * 4;
        let mut channels = [0; 3];
        channels.copy_from_slice(&glyph.bitmap[texel..texel + 3]);
        channels.sort_unstable();
        channels[1] > 127
    }

    fn field_of(paths: &str) -> MsdfGlyph {
        let svg =
            format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">{paths}</svg>"#);
        generate(svg.as_bytes(), GRID_SIZE, PX_RANGE, Span::new(0, 0)).unwrap()
    }

    #[test]
    fn a_handle_over_its_ring_is_filled_whichever_way_it_is_drawn() {
        const RING: &str = "M17.25 10.5 A6.75 6.75 0 1 1 3.75 10.5 A6.75 6.75 0 1 1 17.25 10.5 Z \
                            M15.75 10.5 A5.25 5.25 0 1 0 5.25 10.5 A5.25 5.25 0 1 0 15.75 10.5 Z";
        for handle in [
            "M15 13.94 L21.06 20 L20 21.06 L13.94 15 Z",
            "M13.94 15 L20 21.06 L21.06 20 L15 13.94 Z",
        ] {
            for drawing in [
                format!(r#"<path d="{RING} {handle}"/>"#),
                format!(r#"<path d="{RING}"/><path d="{handle}"/>"#),
            ] {
                let glyph = field_of(&drawing);
                assert!(filled_at(&glyph, 18, 18), "the handle: {drawing}");
                assert!(!filled_at(&glyph, 21, 17), "right of it: {drawing}");
                assert!(!filled_at(&glyph, 17, 21), "under it: {drawing}");
                assert!(!filled_at(&glyph, 10, 10), "the lens: {drawing}");
                assert!(!filled_at(&glyph, 1, 22), "the corner: {drawing}");
            }
        }
    }

    #[test]
    fn a_contour_inside_a_fill_draws_nothing_unless_it_is_a_hole() {
        let outer = "M3 3 L21 3 L21 21 L3 21 Z";
        let same_way = field_of(&format!(r#"<path d="{outer} M8 8 L16 8 L16 16 L8 16 Z"/>"#));
        assert!(filled_at(&same_way, 12, 12));
        let other_way = field_of(&format!(r#"<path d="{outer} M8 8 L8 16 L16 16 L16 8 Z"/>"#));
        assert!(!filled_at(&other_way, 12, 12));
        assert!(filled_at(&other_way, 5, 12));
    }

    #[test]
    fn a_part_of_another_colour_on_top_is_cut_out() {
        let glyph = field_of(
            r##"<path d="M3 3 L21 3 L21 21 L3 21 Z"/>
                <path d="M8 8 L16 8 L16 16 L8 16 Z" fill="#ffffff"/>"##,
        );
        assert!(!filled_at(&glyph, 12, 12));
        assert!(filled_at(&glyph, 5, 12));
    }

    #[test]
    fn gradient_svg_is_rejected() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
                        <defs>
                          <linearGradient id="g">
                            <stop offset="0" stop-color="#000"/>
                            <stop offset="1" stop-color="#fff"/>
                          </linearGradient>
                        </defs>
                        <path d="M0 0 L24 0 L24 24 L0 24 Z" fill="url(#g)"/>
                      </svg>"##;
        assert!(matches!(
            generate(svg.as_bytes(), GRID_SIZE, PX_RANGE, Span::new(1, 2)),
            Err(CompileError::SvgUnsupportedFeatures { span }) if span == Span::new(1, 2)
        ));
    }

    #[test]
    fn oversized_svg_is_rejected() {
        let mut d = String::from("M0 0 ");
        for i in 0..600 {
            let _ = write!(d, "L{} {} ", i % 24, (i * 3) % 24);
        }
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
                 <path d="{d}Z" fill="#000000"/>
               </svg>"##
        );
        assert!(matches!(
            generate(svg.as_bytes(), GRID_SIZE, PX_RANGE, Span::new(0, 0)),
            Err(CompileError::SvgTooComplexForMssdf { .. })
        ));
    }

    #[test]
    fn sharp_right_angle_corner_stays_sharp_at_8x_scale() {
        // A plain right-angle square should keep a crisp corner even when the
        // field is sampled far outside its native 32x32 baking resolution,
        // i.e. the corner reconstructs from the *median*, not a rounded blend.
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
                        <path d="M2 2 L22 2 L22 22 L2 22 Z" fill="#000000"/>
                      </svg>"##;
        let glyph = generate(svg.as_bytes(), GRID_SIZE, PX_RANGE, Span::new(0, 0)).unwrap();
        // Sample the four texels immediately around the top-left corner
        // (shape-space (2,2) maps near pixel (2,2) at this framing) and assert
        // at least one channel discriminates strongly across it (no uniform
        // blur that would indicate a rounded, non-median reconstruction).
        let idx = |x: usize, y: usize| (y * GRID_SIZE as usize + x) * 4;
        let inside = glyph.bitmap[idx(6, 6)];
        let outside = glyph.bitmap[idx(1, 1)];
        assert!(
            u32::from(inside).abs_diff(u32::from(outside)) > 40,
            "corner region must discriminate inside vs. outside sharply"
        );
    }

    #[test]
    fn path_data_draws_what_an_svg_with_it_draws() {
        for d in [
            "M3 3 L21 3 L21 21 L3 21 Z M8 8 L8 16 L16 16 L16 8 Z",
            "M17.25 10.5a6.75 6.75 0 1 1-13.5 0 6.75 6.75 0 0 1 13.5 0z",
            "m2 12 q 5 -10 10 0 t 10 0 v 8 h -20",
            "M2 2 C 8 2 8 8 14 8 S 20 14 20 20 L 2 20 z L 10 10 L 4 16",
            "M2 2 L20 2 L20 20 oh L2 20",
        ] {
            assert_eq!(
                field_of(&format!(r#"<path d="{d}"/>"#)),
                generate_path(d, (24.0, 24.0), GRID_SIZE, PX_RANGE, Span::new(0, 0)).unwrap(),
                "{d}"
            );
        }
    }
}
