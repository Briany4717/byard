//! The soft edge of a path's mesh (RFC-0037).
//!
//! A triangle covers a pixel or it does not, so a mesh alone ends in steps. Each
//! side of its outline gets a strip of two triangles more, as wide as one pixel and
//! half of it on each side, that goes from covered to not covered.
//!
//! The strip's vertices are *on* the outline and say which way out is; the vertex
//! shader is what moves them, by half a pixel of the screen. So the strip is as wide
//! at any scale, and a path that moves, turns or grows is not tessellated again for
//! it. Whoever reads only the positions, as a clip mask does, sees a strip with no
//! area and the very same mesh.

use super::canvas_fill::FillVertex;

/// How far out a corner's vertex goes at most, in widths of the strip's half. A corner
/// that needs more, one sharper than 29 degrees, is cut there.
pub const EDGE_LIMIT: f32 = 4.0;

/// One side of a triangle: the ends it goes between, lower first, and whether the
/// triangle goes from the lower to the higher.
type Side = ([u32; 2], bool);

/// The mesh of `triangles` over `points` with the strip round its outline.
///
/// The outline is every side that belongs to one triangle only, so points at one place
/// have to be one vertex, and are made so. `triangles` all turn the same way, which is
/// how a tessellator leaves them.
pub fn smoothed(points: &[[f32; 2]], triangles: &[u32]) -> (Vec<FillVertex>, Vec<u32>) {
    let (place, mut vertices) = welded(points);
    let mut indices = Vec::with_capacity(triangles.len() * 2);
    let mut sides: Vec<Side> = Vec::with_capacity(triangles.len());
    let mut area = 0.0;
    for triangle in triangles.chunks_exact(3) {
        let corner = |i: usize| place.get(triangle[i] as usize).copied();
        let (Some(a), Some(b), Some(c)) = (corner(0), corner(1), corner(2)) else {
            continue;
        };
        if a == b || b == c || c == a {
            continue;
        }
        indices.extend([a, b, c]);
        sides.extend([(a, b), (b, c), (c, a)].map(|(from, to)| {
            if from < to {
                ([from, to], true)
            } else {
                ([to, from], false)
            }
        }));
        let at = |i: u32| vertices[i as usize].pos;
        area += cross(between(at(a), at(b)), between(at(a), at(c)));
    }
    sides.sort_unstable();
    let outline = lone(&sides);

    // Which way out is from every vertex: the sum of what its sides say, and how many
    // they are.
    let mut out = vec![([0.0_f32; 2], 0_u32); vertices.len()];
    let normal = |vertices: &[FillVertex], &(ends, forward): &Side| {
        let [from, to] = ends.map(|end| vertices[end as usize].pos);
        let [x, y] = between(from, to);
        let long = x.hypot(y).max(f32::MIN_POSITIVE);
        let sign = if forward == (area > 0.0) { 1.0 } else { -1.0 };
        [y / long * sign, -x / long * sign]
    };
    for side in &outline {
        let [x, y] = normal(&vertices, side);
        for end in side.0 {
            let (sum, sides) = &mut out[end as usize];
            sum[0] += x;
            sum[1] += y;
            *sides += 1;
        }
    }

    vertices.reserve(outline.len());
    indices.reserve(outline.len() * 6);
    // The vertex outside of each one on the outline, once it is made.
    let mut outside = vec![None; vertices.len()];
    for side in &outline {
        let flat = normal(&vertices, side);
        let [a, b] = side.0;
        let [far_a, far_b] = side.0.map(|end| {
            let i = end as usize;
            // Two sides meet in a corner. Where more do, the outline touches itself,
            // and there is no one way out: each side has its own and none moves in.
            let corner = (out[i].1 == 2).then(|| corner(out[i].0)).flatten();
            if let Some(known) = outside[i].filter(|_| corner.is_some()) {
                return known;
            }
            let far = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
            let pos = vertices[i].pos;
            if let Some([x, y]) = corner {
                vertices[i] = FillVertex::new(pos, [-x, -y], true);
                outside[i] = Some(far);
            }
            vertices.push(FillVertex::new(pos, corner.unwrap_or(flat), false));
            far
        });
        indices.extend([a, b, far_b, a, far_b, far_a]);
    }
    (vertices, indices)
}

/// The vertex each point is, and the vertices: one for each place there is a point at.
fn welded(points: &[[f32; 2]]) -> (Vec<u32>, Vec<FillVertex>) {
    let count = u32::try_from(points.len()).unwrap_or(u32::MAX);
    // Added to zero, a negative one is the other.
    let at = |i: u32| points[i as usize].map(|v| (v + 0.0).to_bits());
    let mut order: Vec<u32> = (0..count).collect();
    order.sort_unstable_by_key(|&i| at(i));

    let mut place = vec![0; points.len()];
    let mut vertices: Vec<FillVertex> = Vec::with_capacity(points.len());
    let mut last = None;
    for i in order {
        if last != Some(at(i)) {
            last = Some(at(i));
            vertices.push(FillVertex::new(points[i as usize], [0.0; 2], true));
        }
        place[i as usize] = u32::try_from(vertices.len() - 1).unwrap_or(u32::MAX);
    }
    (place, vertices)
}

/// The sides that are there once, of `sides` in order.
fn lone(sides: &[Side]) -> Vec<Side> {
    sides
        .chunk_by(|a, b| a.0 == b.0)
        .filter_map(|same| match same {
            [side] => Some(*side),
            _ => None,
        })
        .collect()
}

/// Where the outside of a corner is, from the sum of its two sides' ways out: as far as
/// keeps both sides of the strip parallel to the path. `None` where the outline turns
/// back on itself.
fn corner([x, y]: [f32; 2]) -> Option<[f32; 2]> {
    let long = x.hypot(y);
    (long > 1e-3).then(|| {
        let far = (2.0 / long).min(EDGE_LIMIT) / long;
        [x * far, y * far]
    })
}

fn between(from: [f32; 2], to: [f32; 2]) -> [f32; 2] {
    [to[0] - from[0], to[1] - from[1]]
}

fn cross(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0].mul_add(b[1], -(a[1] * b[0]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where a vertex is once the strip is `half` wide on each side.
    fn moved(vertex: &FillVertex, half: f32) -> [f32; 2] {
        let [x, y] = vertex.outward();
        [vertex.pos[0] + x * half, vertex.pos[1] + y * half]
    }

    fn close(a: [f32; 2], b: [f32; 2]) -> bool {
        (a[0] - b[0]).abs() < 0.05 && (a[1] - b[1]).abs() < 0.05
    }

    #[test]
    fn a_square_gets_a_strip_that_is_half_in_and_half_out() {
        let square = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        for triangles in [[0, 1, 2, 0, 2, 3], [2, 1, 0, 3, 2, 0]] {
            let (vertices, indices) = smoothed(&square, &triangles);
            assert_eq!(vertices.len(), 8);
            assert_eq!(indices.len(), 6 + 4 * 6);
            for vertex in &vertices {
                // Out of the square for what is not covered, and into it for what is.
                let by = if vertex.covered() { -1.0 } else { 1.0 };
                let expected = vertex.pos.map(|v| if v > 5.0 { v + by } else { v - by });
                let found = moved(vertex, 1.0);
                assert!(close(found, expected), "{vertex:?} goes to {found:?}");
            }
        }
    }

    #[test]
    fn points_at_one_place_are_one_vertex_and_leave_no_seam() {
        // The two halves of a square, each with its own corners.
        let points = [
            [0.0, 0.0],
            [10.0, 0.0],
            [10.0, 10.0],
            [-0.0, 0.0],
            [10.0, 10.0],
            [0.0, 10.0],
        ];
        let (vertices, indices) = smoothed(&points, &[0, 1, 2, 3, 4, 5]);
        assert_eq!((vertices.len(), indices.len()), (8, 6 + 4 * 6));
    }

    #[test]
    fn where_an_outline_touches_itself_its_vertex_stays() {
        // Two triangles that meet at a point.
        let points = [
            [0.0, 0.0],
            [10.0, 10.0],
            [0.0, 20.0],
            [20.0, 20.0],
            [20.0, 0.0],
        ];
        let (vertices, _) = smoothed(&points, &[0, 1, 2, 3, 1, 4]);
        let middle = |v: &&FillVertex| close(v.pos, [10.0, 10.0]);
        let (inside, outside): (Vec<_>, Vec<_>) =
            vertices.iter().filter(middle).partition(|v| v.covered());
        assert_eq!((inside.len(), outside.len()), (1, 4));
        assert!(close(moved(inside[0], 1.0), [10.0, 10.0]));
    }

    #[test]
    fn a_sharp_corner_is_cut_and_not_drawn_far_away() {
        let (vertices, _) = smoothed(&[[0.0, 0.0], [100.0, 0.5], [0.0, 1.0]], &[0, 1, 2]);
        for vertex in &vertices {
            let [x, y] = vertex.outward();
            assert!(x.hypot(y) < EDGE_LIMIT + 0.05, "{vertex:?}");
        }
    }

    #[test]
    fn what_is_not_a_triangle_is_left_out() {
        let points = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]];
        let (vertices, indices) = smoothed(&points, &[0, 1, 1, 0, 1, 9, 0]);
        assert_eq!((vertices.len(), indices.len()), (3, 0));
        assert_eq!(smoothed(&[], &[]), (Vec::new(), Vec::new()));
    }
}
