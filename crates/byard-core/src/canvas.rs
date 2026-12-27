//! Geometry shared by interpreted and native Canvas paths.
/// One evaluated path command, in absolute logical pixels (RFC-0037).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathCommand {
    /// Start a new subpath at this point.
    Move([f32; 2]),
    /// A straight segment to this point.
    Line([f32; 2]),
    /// A quadratic Bézier: control point, end point.
    Quad([f32; 2], [f32; 2]),
    /// A cubic Bézier: two control points, end point.
    Cubic([f32; 2], [f32; 2], [f32; 2]),
    /// Close the current subpath back to its start.
    Close,
}

impl PathCommand {
    /// The command as it is written in byld.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Move(_) => "move",
            Self::Line(_) => "line",
            Self::Quad(..) => "quad",
            Self::Cubic(..) => "cubic",
            Self::Close => "close",
        }
    }
}
/// How far the straight pieces of a curve may stray from it, in the path's own
/// units, when it is drawn at `scale`.
///
/// A twentieth of a pixel on screen, whatever the path's size: a small corner of a
/// wide panel is looked at as closely as one of an icon. The scale counts in powers
/// of two, so a path that grows under an animation is cut again when it has doubled
/// and not in every frame.
#[must_use]
pub fn flatness(scale: f32) -> f32 {
    const SEEN: f32 = 0.05;
    SEEN / scale.clamp(1.0 / 16.0, 64.0).log2().ceil().exp2()
}

impl PathCommand {
    /// The command with each of its points taken `to` another place.
    #[must_use]
    pub fn map(self, to: impl Fn([f32; 2]) -> [f32; 2]) -> Self {
        match self {
            Self::Move(at) => Self::Move(to(at)),
            Self::Line(at) => Self::Line(to(at)),
            Self::Quad(control, at) => Self::Quad(to(control), to(at)),
            Self::Cubic(first, second, at) => Self::Cubic(to(first), to(second), to(at)),
            Self::Close => Self::Close,
        }
    }
}

/// Geometry key for a mesh, independent of paint and position.
#[must_use]
pub fn path_fingerprint(commands: &[PathCommand], tolerance: f32, even_odd: bool) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    tolerance.to_bits().hash(&mut hasher);
    even_odd.hash(&mut hasher);
    for command in commands {
        match command {
            PathCommand::Move(p) => (0u8, p[0].to_bits(), p[1].to_bits()).hash(&mut hasher),
            PathCommand::Line(p) => (1u8, p[0].to_bits(), p[1].to_bits()).hash(&mut hasher),
            PathCommand::Quad(c, p) => {
                (
                    2u8,
                    c[0].to_bits(),
                    c[1].to_bits(),
                    p[0].to_bits(),
                    p[1].to_bits(),
                )
                    .hash(&mut hasher);
            }
            PathCommand::Cubic(a, b, p) => {
                (
                    3u8,
                    a[0].to_bits(),
                    a[1].to_bits(),
                    b[0].to_bits(),
                    b[1].to_bits(),
                    p[0].to_bits(),
                    p[1].to_bits(),
                )
                    .hash(&mut hasher);
            }
            PathCommand::Close => 4u8.hash(&mut hasher),
        }
    }
    hasher.finish()
}

/// The path `commands` write, for a tessellator. A subpath that is left open is ended
/// open, or closed back to its start with `close`.
fn lyon_path(commands: &[PathCommand], close: bool) -> lyon_tessellation::path::Path {
    use lyon_tessellation::geom::point;

    let mut builder = lyon_tessellation::path::Path::builder();
    let mut open = false;
    for command in commands {
        match command {
            PathCommand::Move(p) => {
                if open {
                    builder.end(close);
                }
                builder.begin(point(p[0], p[1]));
                open = true;
            }
            PathCommand::Line(p) if open => {
                builder.line_to(point(p[0], p[1]));
            }
            PathCommand::Quad(c, p) if open => {
                builder.quadratic_bezier_to(point(c[0], c[1]), point(p[0], p[1]));
            }
            PathCommand::Cubic(a, b, p) if open => {
                builder.cubic_bezier_to(point(a[0], a[1]), point(b[0], b[1]), point(p[0], p[1]));
            }
            PathCommand::Close if open => {
                builder.end(true);
                open = false;
            }
            // A segment before any `move` is refused at check time
            // (`PathMustStartWithMove`); reaching here means the body was
            // built some other way, and dropping the segment is the only
            // answer that cannot invent geometry.
            _ => {}
        }
    }
    if open {
        builder.end(close);
    }
    builder.build()
}

/// The box a gradient along the path is measured across: the path's own, so it runs
/// from its top to its bottom rather than from the canvas' (RFC-0035).
fn ramp_box(commands: &[PathCommand]) -> [f32; 4] {
    let points: Vec<[f32; 2]> = commands
        .iter()
        .flat_map(|command| match *command {
            PathCommand::Move(p) | PathCommand::Line(p) => [Some(p), None, None],
            PathCommand::Quad(c, p) => [Some(c), Some(p), None],
            PathCommand::Cubic(a, b, p) => [Some(a), Some(b), Some(p)],
            PathCommand::Close => [None; 3],
        })
        .flatten()
        .collect();
    crate::frame::box_of(&points)
}

/// Tessellates a path into the triangles the `CanvasFill` pipeline draws
/// (RFC-0037).
///
/// An unclosed fill is closed back to its subpath's start rather than
/// refused: an open filled path is almost always an oversight, and closing it
/// produces the obviously-intended shape (the RFC's resolved question).
///
/// A path the tessellator could not make sense of gives an empty mesh, which draws
/// nothing; the alternative is garbage triangles.
#[must_use]
pub fn tessellate_path(
    commands: &[PathCommand],
    tolerance: f32,
    even_odd: bool,
) -> crate::frame::FillMesh {
    use lyon_tessellation::{
        BuffersBuilder, FillOptions, FillRule, FillTessellator, FillVertex, VertexBuffers,
    };

    let options = FillOptions::tolerance(tolerance).with_fill_rule(if even_odd {
        FillRule::EvenOdd
    } else {
        FillRule::NonZero
    });
    let mut buffers: VertexBuffers<[f32; 2], u32> = VertexBuffers::new();
    let done = FillTessellator::new().tessellate_path(
        &lyon_path(commands, true),
        &options,
        &mut BuffersBuilder::new(&mut buffers, |v: FillVertex<'_>| v.position().to_array()),
    );
    if done.is_err() {
        return crate::frame::FillMesh::default();
    }
    crate::frame::FillMesh::new(&buffers.vertices, &buffers.indices, ramp_box(commands))
}

/// Tessellates a path's outline, `width` thick, into the same triangles a fill
/// is drawn with (`CanvasFill`), so a stroked path costs one more mesh and no
/// new pipeline.
#[must_use]
pub fn tessellate_stroke(
    commands: &[PathCommand],
    tolerance: f32,
    width: f32,
    cap: u8,
    join: u8,
) -> crate::frame::FillMesh {
    use lyon_tessellation::{
        BuffersBuilder, LineCap, LineJoin, StrokeOptions, StrokeTessellator, StrokeVertex,
        VertexBuffers,
    };

    let cap = match cap {
        1 => LineCap::Round,
        2 => LineCap::Square,
        _ => LineCap::Butt,
    };
    let join = match join {
        1 => LineJoin::Round,
        2 => LineJoin::Bevel,
        _ => LineJoin::Miter,
    };
    let width = width.max(0.0);
    let options = StrokeOptions::tolerance(tolerance)
        .with_line_width(width)
        .with_line_cap(cap)
        .with_line_join(join);
    let mut buffers: VertexBuffers<[f32; 2], u32> = VertexBuffers::new();
    let done = StrokeTessellator::new().tessellate_path(
        &lyon_path(commands, false),
        &options,
        &mut BuffersBuilder::new(&mut buffers, |v: StrokeVertex<'_, '_>| {
            v.position().to_array()
        }),
    );
    if done.is_err() {
        return crate::frame::FillMesh::default();
    }
    let mesh = crate::frame::FillMesh::new(&buffers.vertices, &buffers.indices, ramp_box(commands));
    crate::frame::FillMesh {
        line: width,
        ..mesh
    }
}

impl crate::frame::Transform {
    /// Express local drawing coordinates relative to a canvas corner.
    #[must_use]
    pub fn from_corner(self, x: f32, y: f32) -> Self {
        Self {
            translate: [self.translate[0] + x, self.translate[1] + y],
            origin: [self.origin[0] - x, self.origin[1] - y],
            ..self
        }
    }
}

/// A canvas primitive in local logical coordinates.
#[derive(Clone, Copy, Debug)]
pub enum Primitive {
    /// Center, radius, start and sweep in degrees.
    Arc([f32; 5]),
    /// Two endpoints.
    Line([f32; 4]),
    /// Top left, size, radius and smoothness.
    Rect([f32; 6]),
    /// Center, radius, corner, inner fraction, rotation, sides and notch.
    Ngon([f32; 8]),
    /// Start, two controls and end.
    Bezier([f32; 8]),
}

impl Primitive {
    /// Place and normalize the shape once for both Byld runtimes.
    pub fn emit(
        self,
        [ox, oy]: [f32; 2],
        mut base: crate::frame::CanvasShape,
        mut emit: impl FnMut(crate::frame::CanvasShape),
    ) {
        use crate::frame::{
            CANVAS_CAP_ROUND, CANVAS_SHAPE_ARC, CANVAS_SHAPE_CIRCLE, CANVAS_SHAPE_LINE,
            CANVAS_SHAPE_NGON, CANVAS_SHAPE_RECT, CanvasShape,
        };
        let (kind, params) = match self {
            Self::Arc([x, y, r, start, sweep]) => (
                if sweep.abs() >= 360.0 {
                    CANVAS_SHAPE_CIRCLE
                } else {
                    CANVAS_SHAPE_ARC
                },
                [
                    ox + x,
                    oy + y,
                    r,
                    start.to_radians(),
                    sweep.to_radians(),
                    0.0,
                    0.0,
                    0.0,
                ],
            ),
            Self::Line([x, y, u, v]) => (
                CANVAS_SHAPE_LINE,
                [ox + x, oy + y, ox + u, oy + v, 0.0, 0.0, 0.0, 0.0],
            ),
            Self::Rect([x, y, width, height, radius, smooth]) => (
                CANVAS_SHAPE_RECT,
                [
                    ox + x,
                    oy + y,
                    width,
                    height,
                    radius,
                    smooth.clamp(0.0, 1.0),
                    0.0,
                    0.0,
                ],
            ),
            Self::Ngon([x, y, r, corner, inner, rotation, n, notch]) => {
                let r = r.max(0.0);
                (
                    CANVAS_SHAPE_NGON,
                    [
                        ox + x,
                        oy + y,
                        r,
                        corner.clamp(0.0, r),
                        inner.clamp(0.0, 1.0),
                        rotation,
                        n.round().max(3.0),
                        notch.max(0.0),
                    ],
                )
            }
            Self::Bezier(c) => {
                let p = |t: f32| -> [f32; 2] {
                    let u = 1.0 - t;
                    let b0 = u * u * u;
                    let b1 = 3.0 * u * u * t;
                    let b2 = 3.0 * u * t * t;
                    let b3 = t * t * t;
                    [
                        ox + b0 * c[0] + b1 * c[2] + b2 * c[4] + b3 * c[6],
                        oy + b0 * c[1] + b1 * c[3] + b2 * c[5] + b3 * c[7],
                    ]
                };
                // Segment count scales with the control polygon's length:
                // ~one segment per 6 logical px, clamped to [8, 48].
                let poly_len = ((c[2] - c[0]).hypot(c[3] - c[1])
                    + (c[4] - c[2]).hypot(c[5] - c[3])
                    + (c[6] - c[4]).hypot(c[7] - c[5]))
                .max(1.0);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let segments = ((poly_len / 6.0) as usize).clamp(8, 48);
                let mut prev = p(0.0);
                #[allow(clippy::cast_precision_loss)]
                for i in 1..=segments {
                    let next = p(i as f32 / segments as f32);
                    emit(CanvasShape {
                        kind: CANVAS_SHAPE_LINE,
                        params: [prev[0], prev[1], next[0], next[1], 0.0, 0.0, 0.0, 0.0],
                        cap: CANVAS_CAP_ROUND,
                        fill_color: [0.0; 4],
                        ..base.clone()
                    });
                    prev = next;
                }

                return;
            }
        };
        base.kind = kind;
        base.params = params;
        emit(base);
    }
}
