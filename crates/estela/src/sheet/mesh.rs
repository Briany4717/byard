//! The triangles of what is drawn, kept for as long as it is the same drawing.
//!
//! A node that did not change gives the same `Arc` ([`estela_core::eval`]), so its
//! triangles are found by it. They are made for twice the zoom there is, and going
//! closer or further only makes them again when they would be too rough or far too
//! fine.

use std::collections::HashMap;
use std::sync::Arc;

use byard_core::frame::{self, CanvasFill, FillMesh, GradientKind, RenderFrame, Stops, Transform};
use estela_core::eval::{Piece, Ribbon, goes_along, ribbons, ring_count, rings};
use estela_core::geom::{Cap, Join, Region, Winding};
use estela_core::paint::{Gradient, Ink, Paint, Rgba, Side, Stroke, Sweep};
use kurbo::{Affine, BezPath, PathEl, Rect};
use lyon_tessellation::math::point;
use lyon_tessellation::path::Path;
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillRule, FillTessellator, FillVertex, LineCap, LineJoin,
    StrokeOptions, StrokeTessellator, StrokeVertex, VertexBuffers,
};

/// Triangles with the paint they get.
struct Part {
    mesh: Arc<FillMesh>,
    paint: Coat,
    /// How much of it is seen.
    much: f32,
}

/// What a part is painted with, before the scheme is known.
enum Coat {
    Flat(Ink),
    Glow(Arc<Ink>),
    Ramp(Box<Gradient>),
    /// Where on a ramp along a line a part is.
    Along(Arc<Gradient>, f64),
}

/// What a piece is painted as, one part over the other.
struct Whole {
    parts: Vec<Part>,
    /// How much of all of them is seen.
    opacity: f32,
    /// Whether what one covers of another has to stay covered when they are seen
    /// through, which takes a picture of their own.
    apart: bool,
}

/// The triangles of the pieces of a node.
struct Kept {
    pieces: Arc<Vec<Piece>>,
    wholes: Vec<Whole>,
    /// The zoom they are right for.
    zoom: f64,
    seen: u64,
}

/// The triangles of all that was drawn lately.
#[derive(Default)]
pub struct Meshes {
    known: HashMap<usize, Kept>,
    turn: u64,
    /// How many pictures of their own this frame may still have.
    room: u32,
}

/// The most pictures of their own a frame has: each is one more pass of the card.
const PASSES: u32 = 24;

/// How many colours a ramp along a line is drawn with.
const PARTS: u32 = 96;

#[allow(clippy::cast_possible_truncation, reason = "places on a screen")]
const fn f(v: f64) -> f32 {
    v as f32
}

/// `c` as the engine takes a colour: linear, not multiplied by its alpha.
#[must_use]
pub fn linear(c: Rgba) -> [f32; 4] {
    let of = |v: u8| f(estela_core::paint::to_linear(f64::from(v) / 255.0));
    [of(c.r), of(c.g), of(c.b), f32::from(c.a) / 255.0]
}

/// `path` as the tessellator reads one.
fn lyon(path: &BezPath) -> Path {
    let at = |p: kurbo::Point| point(f(p.x), f(p.y));
    let mut out = Path::builder();
    let mut open = false;
    for el in path.elements() {
        match *el {
            PathEl::MoveTo(p) => {
                if open {
                    out.end(false);
                }
                out.begin(at(p));
                open = true;
            }
            PathEl::LineTo(p) if open => {
                out.line_to(at(p));
            }
            PathEl::QuadTo(c, p) if open => {
                out.quadratic_bezier_to(at(c), at(p));
            }
            PathEl::CurveTo(a, b, p) if open => {
                out.cubic_bezier_to(at(a), at(b), at(p));
            }
            PathEl::ClosePath if open => {
                out.end(true);
                open = false;
            }
            _ => {}
        }
    }
    if open {
        out.end(false);
    }
    out.build()
}

/// `r` as its corner and its size.
#[must_use]
pub fn area(r: Rect) -> [f32; 4] {
    [f(r.x0), f(r.y0), f(r.width()), f(r.height())]
}

/// The triangles inside of `path`, with a ramp over `ramp`.
#[must_use]
pub fn fill(path: &BezPath, winding: Winding, tolerance: f64, ramp: Rect) -> Arc<FillMesh> {
    let options = FillOptions::tolerance(f(tolerance)).with_fill_rule(match winding {
        Winding::EvenOdd => FillRule::EvenOdd,
        Winding::NonZero => FillRule::NonZero,
    });
    let mut out: VertexBuffers<[f32; 2], u32> = VertexBuffers::new();
    let done = FillTessellator::new().tessellate_path(
        &lyon(path),
        &options,
        &mut BuffersBuilder::new(&mut out, |v: FillVertex<'_>| v.position().to_array()),
    );
    if done.is_err() {
        return Arc::default();
    }
    Arc::new(FillMesh::new(&out.vertices, &out.indices, area(ramp)))
}

/// `stroke` as the tessellator takes a pen.
fn pen(stroke: &Stroke, tolerance: f64) -> StrokeOptions {
    let cap = match stroke.cap {
        Cap::Round => LineCap::Round,
        Cap::Butt => LineCap::Butt,
        Cap::Square => LineCap::Square,
    };
    StrokeOptions::tolerance(f(tolerance))
        .with_line_width(f(stroke.width))
        .with_line_cap(cap)
        .with_line_join(match stroke.join {
            Join::Round => LineJoin::Round,
            Join::Miter => LineJoin::Miter,
            Join::Bevel => LineJoin::Bevel,
        })
}

/// The triangles of a line along `path`.
#[must_use]
pub fn line(path: &BezPath, stroke: &Stroke, tolerance: f64, ramp: Rect) -> Arc<FillMesh> {
    let mut out: VertexBuffers<[f32; 2], u32> = VertexBuffers::new();
    let done = StrokeTessellator::new().tessellate_path(
        &lyon(path),
        &pen(stroke, tolerance),
        &mut BuffersBuilder::new(&mut out, |v: StrokeVertex<'_, '_>| v.position().to_array()),
    );
    if done.is_err() {
        return Arc::default();
    }
    Arc::new(FillMesh {
        line: f(stroke.width),
        ..FillMesh::new(&out.vertices, &out.indices, area(ramp))
    })
}

/// The triangles of `ribbon` as a pen of `stroke` draws it, apart by where along the
/// line they are. They are cut from one mesh, so where one part ends and the next
/// begins there is no edge to see.
fn band(ribbon: &Ribbon, stroke: &Stroke, tolerance: f64) -> Vec<(Arc<FillMesh>, f64)> {
    let mut points = ribbon.points.as_slice();
    if ribbon.closed {
        points = points.split_last().map_or(points, |(_, rest)| rest);
    }
    let Some((&(first, start), rest)) = points.split_first() else {
        return Vec::new();
    };
    let at = |p: kurbo::Point| point(f(p.x), f(p.y));
    let mut path = Path::builder_with_attributes(1);
    path.begin(at(first), &[f(start)]);
    for &(p, t) in rest {
        path.line_to(at(p), &[f(t)]);
    }
    path.end(ribbon.closed);
    let mut out: VertexBuffers<([f32; 2], f32), u32> = VertexBuffers::new();
    let done = StrokeTessellator::new().tessellate_path(
        &path.build(),
        &pen(stroke, tolerance),
        &mut BuffersBuilder::new(&mut out, |mut v: StrokeVertex<'_, '_>| {
            let place = v.position().to_array();
            (place, v.interpolated_attributes()[0])
        }),
    );
    if done.is_err() {
        return Vec::new();
    }
    let bits = |p: [f32; 2]| p.map(|v| (v + 0.0).to_bits());
    let far: HashMap<[u32; 2], f32> = out.vertices.iter().map(|(p, t)| (bits(*p), *t)).collect();
    let places: Vec<[f32; 2]> = out.vertices.iter().map(|(p, _)| *p).collect();
    let whole = FillMesh::new(&places, &out.indices, [0.0, 0.0, 1.0, 1.0]);
    let share = |i: u32| {
        let vertex = whole.vertices.get(i as usize)?;
        far.get(&bits(vertex.pos)).copied()
    };
    let parts = f(f64::from(PARTS));
    let mut sorted: Vec<Vec<u32>> = vec![Vec::new(); PARTS as usize];
    for corners in whole.indices.as_chunks::<3>().0 {
        let mut t = [0.0; 3];
        for (t, i) in t.iter_mut().zip(corners) {
            *t = share(*i).unwrap_or(0.0);
        }
        // Where a closed line meets itself its end is its start.
        let most = t[0].max(t[1]).max(t[2]);
        let mean = t
            .iter()
            .map(|t| if most - t > 0.5 { t + 1.0 } else { *t })
            .sum::<f32>()
            / 3.0;
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "one of the parts"
        )]
        let part = (mean.fract() * parts) as usize;
        if let Some(of) = sorted.get_mut(part) {
            of.extend_from_slice(corners);
        }
    }
    let width = f(stroke.width);
    let mut place = vec![u32::MAX; whole.vertices.len()];
    let each = sorted.into_iter().zip(0_u32..);
    each.filter(|(indices, _)| !indices.is_empty())
        .map(|(mut indices, part)| {
            let mut vertices = Vec::with_capacity(indices.len());
            let mut used = Vec::with_capacity(indices.len());
            for i in &mut indices {
                let to = &mut place[*i as usize];
                if *to == u32::MAX {
                    *to = u32::try_from(vertices.len()).unwrap_or(0);
                    vertices.push(whole.vertices[*i as usize]);
                    used.push(*i);
                }
                *i = *to;
            }
            for i in used {
                place[i as usize] = u32::MAX;
            }
            let points: Vec<[f32; 2]> = vertices.iter().map(|v| v.pos).collect();
            let mesh = FillMesh {
                bounds: frame::box_of(&points),
                vertices,
                indices,
                ramp: [0.0, 0.0, 1.0, 1.0],
                line: width,
            };
            (Arc::new(mesh), (f64::from(part) + 0.5) / f64::from(PARTS))
        })
        .collect()
}

impl Coat {
    fn of(paint: Paint, turned: f64) -> Option<Self> {
        match paint {
            Paint::None => None,
            Paint::Flat(ink) => Some(Self::Flat(ink)),
            Paint::Gradient(mut g) => {
                g.angle += turned;
                Some(Self::Ramp(Box::new(g)))
            }
        }
    }
}

fn whole_of(piece: Piece, tolerance: f64) -> Whole {
    let opacity = piece.opacity;
    let mut parts = Vec::new();
    let goes = paint_in(piece, tolerance, &mut parts);
    Whole {
        parts,
        opacity: f(opacity),
        apart: goes > 1 && opacity < 0.999,
    }
}

/// Puts what `piece` is painted as in `out`, and says in how many goes it is.
fn paint_in(piece: Piece, tolerance: f64, out: &mut Vec<Part>) -> u32 {
    let mut goes = 0;
    // The finest a region is cut, which is on whole numbers of its own.
    let fine = tolerance.max(1e-4);
    let clip = piece
        .clip
        .as_ref()
        .map(|c| Region::of(c, Winding::NonZero, fine));
    let seen = |region: Region| match &clip {
        Some(clip) => region.within(clip),
        None => region,
    };
    let whole = piece.bounds().unwrap_or(Rect::ZERO);
    let mut put = |mesh: Arc<FillMesh>, paint: Coat, much: f32| {
        if !mesh.indices.is_empty() {
            out.push(Part { mesh, paint, much });
        }
    };
    if piece.glow > 0.0 {
        let paint = if piece.fill.is_some() {
            Some(&piece.fill)
        } else {
            piece.stroke.as_ref().map(|s| &s.paint)
        };
        if let Some(ink) = paint.and_then(Paint::first) {
            let ink = Arc::new(ink.at_alpha(ink.alpha()));
            goes += 1;
            for (wide, share) in rings(piece.glow, ring_count(piece.glow)) {
                let ring = seen(piece.region(fine).grown(wide / 2.0)).polygons();
                let mesh = fill(&ring, Winding::NonZero, tolerance, whole);
                put(mesh, Coat::Glow(Arc::clone(&ink)), f(share));
            }
        }
    }
    let fill_mesh = piece.fill.is_some().then(|| {
        if clip.is_some() {
            let cut = seen(Region::of(&piece.path, piece.winding, fine)).polygons();
            fill(&cut, Winding::NonZero, tolerance, whole)
        } else {
            fill(&piece.path, piece.winding, tolerance, whole)
        }
    });
    let has_stroke = piece
        .stroke
        .as_ref()
        .is_some_and(|s| s.width > 0.0 && s.paint.is_some());
    let reach = if has_stroke {
        piece.reach().unwrap_or(whole)
    } else {
        whole
    };
    let stroke_mesh = if has_stroke && !piece.stroke.as_ref().is_some_and(|s| goes_along(&s.paint))
    {
        piece.stroke.as_ref().map(|stroke| {
            // The triangles of a line lie over each other at its corners, which shows when
            // light comes through them. Its outline has none.
            let sheer = piece.opacity < 0.999
                || match &stroke.paint {
                    Paint::Flat(ink) => ink.alpha() < 0.999,
                    Paint::Gradient(g) => g.stops.iter().any(|s| s.ink.alpha() < 0.999),
                    Paint::None => false,
                };
            if stroke.side != Side::Center || clip.is_some() || sheer {
                let outline = seen(piece.line_region(stroke, fine)).polygons();
                fill(&outline, Winding::NonZero, tolerance, reach)
            } else if let Some(dash) = stroke.dash {
                let dashed = estela_core::eval::dashes(&piece.path, dash, stroke.offset);
                line(&dashed, stroke, tolerance, reach)
            } else {
                line(&piece.path, stroke, tolerance, reach)
            }
        })
    } else {
        None
    };
    if let (Some(mesh), Some(coat)) = (fill_mesh, Coat::of(piece.fill, piece.turned)) {
        goes += 1;
        put(mesh, coat, 1.0);
    }
    if !has_stroke {
        return goes;
    }
    let Some(stroke) = piece.stroke else {
        return goes;
    };
    if goes_along(&stroke.paint) {
        return goes + paint_along(&piece.path, stroke, clip.as_ref(), reach, tolerance, out);
    }
    if let (Some(mesh), Some(coat)) = (stroke_mesh, Coat::of(stroke.paint, piece.turned)) {
        put(mesh, coat, 1.0);
        goes += 1;
    }
    goes
}

fn paint_along(
    path: &BezPath,
    mut stroke: Stroke,
    clip: Option<&Region>,
    reach: Rect,
    tolerance: f64,
    out: &mut Vec<Part>,
) -> u32 {
    let fine = tolerance.max(1e-4);
    let mut put = |mesh: Arc<FillMesh>, paint: Coat| {
        if !mesh.indices.is_empty() {
            out.push(Part {
                mesh,
                paint,
                much: 1.0,
            });
        }
    };
    if let Paint::Gradient(g) = std::mem::replace(&mut stroke.paint, Paint::None) {
        let g = Arc::new(g);
        let dash = stroke.dash.map(|d| (d, stroke.offset));
        if clip.is_some() || stroke.side != Side::Center {
            let parts = estela_core::eval::along(path, dash, PARTS, tolerance);
            for (path, t) in parts {
                let line = Region::stroked(&path, stroke.width, stroke.cap, stroke.join, fine);
                let seen = match clip {
                    Some(clip) => line.within(clip),
                    None => line,
                };
                let mesh = fill(&seen.polygons(), Winding::NonZero, tolerance, reach);
                put(mesh, Coat::Along(Arc::clone(&g), t));
            }
            return 2;
        }
        for ribbon in ribbons(path, dash, PARTS, tolerance) {
            for (mesh, t) in band(&ribbon, &stroke, tolerance) {
                put(mesh, Coat::Along(Arc::clone(&g), t));
            }
        }
    }
    1
}

impl Meshes {
    /// Starts a picture: what the last ones did not draw is forgotten.
    pub fn begin(&mut self) {
        self.turn += 1;
        self.room = PASSES;
        let turn = self.turn;
        self.known.retain(|_, k| k.seen + 2 > turn);
    }

    /// Puts `pieces` on `frame`, moved `by`, which only moves and grows. `color` says
    /// what each ink is.
    pub fn draw(
        &mut self,
        frame: &mut RenderFrame,
        pieces: &Arc<Vec<Piece>>,
        by: Affine,
        color: &impl Fn(&Ink) -> Rgba,
    ) {
        let [zoom, _, _, _, x, y] = by.as_coeffs();
        let key = Arc::as_ptr(pieces) as usize;
        let turn = self.turn;
        let good = |k: &Kept| {
            Arc::ptr_eq(&k.pieces, pieces) && zoom <= k.zoom * 1.01 && zoom > k.zoom / 6.0
        };
        if !self.known.get(&key).is_some_and(good) {
            // Fine enough for twice as near, so a zoom is not new triangles at each
            // step of it.
            let right = zoom * 2.0;
            // In pixels at that zoom, which is what the engine's soft edge and its thin
            // lines are measured in.
            let large = |piece: &Piece| piece.copied(Affine::scale(right), 1.0);
            let wholes = pieces.iter().map(|p| whole_of(large(p), 0.15)).collect();
            self.known.insert(
                key,
                Kept {
                    pieces: Arc::clone(pieces),
                    wholes,
                    zoom: right,
                    seen: turn,
                },
            );
        }
        let Some(kept) = self.known.get_mut(&key) else {
            return;
        };
        kept.seen = turn;
        let transform = Transform {
            translate: [f(x), f(y)],
            scale: [f(zoom / kept.zoom); 2],
            ..Transform::IDENTITY
        };
        for whole in &kept.wholes {
            let apart = whole.apart && self.room > 0 && frame.begin_group(whole.opacity);
            let much = if apart { 1.0 } else { whole.opacity };
            for part in &whole.parts {
                let (flat, gradient) = match &part.paint {
                    Coat::Flat(ink) => (color(ink), None),
                    Coat::Glow(ink) => (color(ink), None),
                    Coat::Ramp(g) => (Rgba::BLACK, Some(ramp(g, color))),
                    Coat::Along(g, t) => {
                        let ramp = estela_core::paint::Ramp::new(g, Rect::ZERO, 0.0, color);
                        (ramp.at(*t), None)
                    }
                };
                frame.push_fill(CanvasFill {
                    mesh: Arc::clone(&part.mesh),
                    color: linear(flat),
                    gradient,
                    transform,
                    opacity: part.much * much,
                    dirty: true,
                });
            }
            if apart {
                frame.end_group();
                self.room -= 1;
            }
        }
    }
}

/// A gradient as the engine has it.
pub(super) fn ramp(g: &Gradient, color: &impl Fn(&Ink) -> Rgba) -> frame::Gradient {
    let stops: Vec<([f32; 4], f32)> = g
        .stops
        .iter()
        .map(|s| (linear(color(&s.ink)), f(s.at)))
        .collect();
    frame::Gradient {
        kind: match g.sweep {
            Sweep::Radial => GradientKind::Radial,
            Sweep::Conic => GradientKind::Conic,
            Sweep::Linear | Sweep::Along => GradientKind::Linear,
        },
        angle: f(g.angle.to_radians()),
        center: [f(g.center.0), f(g.center.1)],
        radius: f(g.radius),
        stops: Stops::new(&stops),
        offset: 0.0,
    }
}
