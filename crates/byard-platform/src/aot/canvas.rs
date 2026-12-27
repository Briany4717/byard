//! Native path drawing. Each live path retains its last outline and fill.
use byard_core::canvas::{self, PathCommand};
use byard_core::controls::Spot;
use byard_core::frame::{
    CANVAS_SHAPE_RECT, CanvasFill, CanvasShape, ClipMask, FillMesh, GROUP_FUSE, MAX_GROUP_MEMBERS,
    Rect, RenderFrame, ShapeRecord, TextAlign, TextLine, Transform,
};
use byard_core::text::{Axes, TextFace, TextMeasurer, TypeSpacing};
use std::sync::Arc;

use super::scene::CanvasItem;

/// Text drawn inside a canvas relative to its top-left corner.
#[derive(Clone, Copy, Debug)]
pub struct CanvasText {
    /// Horizontal anchor position in logical pixels.
    pub x: f32,
    /// Vertical center position in logical pixels.
    pub y: f32,
    /// Horizontal alignment: 0 = start, 1 = center, 2 = end.
    pub align: u8,
    /// Font size in logical pixels.
    pub size: f32,
    /// Font weight axis value (100..=900).
    pub weight: u16,
    /// Index into the view's font table, if a named family is used.
    pub family: Option<usize>,
    /// Letter tracking in logical pixels.
    pub tracking: f32,
    /// Linear RGBA color.
    pub color: [f32; 4],
    /// Alpha multiplier.
    pub opacity: f32,
}

impl CanvasText {
    /// Draws `text` on the canvas at `spot`, its middle at the height given.
    pub(super) fn draw(
        &self,
        text: &str,
        family: Option<&Arc<str>>,
        measurer: &mut TextMeasurer,
        spot: &Spot,
        frame: &mut RenderFrame,
    ) {
        if text.is_empty() || self.size <= 0.0 {
            return;
        }
        // One line, placed by its middle: only its letters are spaced.
        let spacing = TypeSpacing {
            tracking: self.tracking,
            ..TypeSpacing::default()
        };
        let face = TextFace {
            weight: self.weight,
            spacing,
            axes: Axes::default(),
        };
        let family_name = family.map(AsRef::as_ref);
        let (wide, tall) = measurer.measure(text, self.size, face, family_name);
        let before = match self.align {
            1 => wide / 2.0,
            2 => wide,
            _ => 0.0,
        };
        let [left, top, ..] = spot.rect;
        let [x, y] = spot
            .transform
            .apply_point([left + self.x - before, top + self.y - self.size * 0.6]);
        let scale = spot.transform.uniform_scale();
        let mut color = self.color;
        color[3] *= self.opacity.clamp(0.0, 1.0);
        let text = frame.copy_text(text);
        frame.push_text(TextLine {
            align: TextAlign::Start,
            max_lines: 0,
            ellipsis: false,
            x,
            y,
            text,
            font_size: self.size * scale,
            weight: self.weight,
            family: family.map(Arc::clone),
            variations: None,
            spacing,
            color: spot.color(color),
            dirty: true,
        });
        frame.size_last_text(wide * scale, tall * scale);
    }
}

/// Paint of a canvas path. Transparent colors omit that pass.
#[derive(Clone, Copy, Debug)]
pub struct CanvasPaint {
    /// A built-in shape, or none for a body path.
    pub primitive: Option<canvas::Primitive>,
    /// Length of the dash and the gap.
    pub dash: [f32; 2],
    /// Starting distance along the dash pattern.
    pub dash_offset: f32,
    /// Glow radius.
    pub halo: f32,
    /// Fill gradient, when specified.
    pub gradient: Option<byard_core::frame::Gradient>,
    /// Outline gradient, when specified.
    pub outline: Option<byard_core::frame::Gradient>,
    /// Linear fill color.
    pub fill: [f32; 4],
    /// Linear outline color.
    pub stroke: [f32; 4],
    /// Line width in logical pixels.
    pub width: f32,
    /// Butt, round or square.
    pub cap: u8,
    /// Miter, round or bevel.
    pub join: u8,
    /// Use even-odd winding instead of nonzero.
    pub even_odd: bool,
    /// Alpha multiplier for both passes.
    pub opacity: f32,
}

#[derive(Default)]
struct Slot {
    key: Option<(u64, u32, u8, u8)>,
    mesh: Arc<FillMesh>,
}

impl CanvasPaint {
    /// Whether anything of it shows.
    fn shows(&self) -> bool {
        self.fill[3] > 0.0
            || self.stroke[3] > 0.0
            || self.gradient.is_some()
            || self.outline.is_some()
    }

    /// A shape of this paint, whose geometry is yet to be said.
    fn shape(&self, transform: Transform, opacity: f32) -> CanvasShape {
        CanvasShape {
            stroke_color: self.stroke,
            fill_color: self.fill,
            stroke_width: self.width,
            cap: u32::from(self.cap),
            dash: self.dash,
            dash_offset: self.dash_offset,
            opacity: opacity * self.opacity.clamp(0.0, 1.0),
            transform,
            stroke_gradient: self.outline,
            fill_gradient: self.gradient,
            halo: self.halo.max(0.0),
            dirty: true,
            ..CanvasShape::default()
        }
    }
}

/// Draws the shapes among `items` as one, which runs them together or turns one
/// into the next by `mode` and `param` (RFC-0031). It has one outline: the first
/// shape's.
pub(super) fn draw_group(
    items: &[CanvasItem],
    (transform, corner): (Transform, [f32; 2]),
    (mode, param): (u32, f32),
    opacity: f32,
    frame: &mut RenderFrame,
) {
    let mut members = Vec::new();
    let mut bounds: Option<Rect> = None;
    let mut first = None;
    for item in items {
        let CanvasItem::Path(_, paint) = item else {
            continue;
        };
        let Some(geometry) = paint.primitive.filter(|_| paint.shows()) else {
            continue;
        };
        geometry.emit(corner, paint.shape(transform, opacity), |shape| {
            let own = shape.outline_bounds();
            bounds = Some(bounds.map_or(own, |all| all.union(&own)));
            if members.len() < MAX_GROUP_MEMBERS {
                members.push(ShapeRecord::from_shape(&shape));
            }
            first.get_or_insert(shape);
        });
    }
    let (Some(bounds), Some(first)) = (bounds, first) else {
        return;
    };
    // What runs together bulges out by up to the distance it does so over.
    let out = if mode == GROUP_FUSE {
        param.max(0.0)
    } else {
        0.0
    };
    let rect = [
        bounds.x - out,
        bounds.y - out,
        bounds.width + out * 2.0,
        bounds.height + out * 2.0,
    ];
    let mut params = [0.0; 8];
    params[..4].copy_from_slice(&rect);
    let head = CanvasShape {
        kind: CANVAS_SHAPE_RECT,
        params,
        group_mode: mode,
        group_param: param,
        ..first
    };
    frame.push_shape_group(head, &members);
}

/// The meshes of the paths on screen, kept from one frame to the next.
#[derive(Default)]
pub(super) struct Meshes {
    /// The outline and the body of each path.
    paths: Vec<[Slot; 2]>,
    /// The masks of the clips, in the order they are drawn, and how many there
    /// have been in this frame.
    masks: Vec<Slot>,
    used: usize,
    /// The commands of a mask where it is drawn, to work with.
    placed: Vec<PathCommand>,
}

impl Meshes {
    /// Begins a frame with `count` paths.
    pub fn trim(&mut self, count: usize) {
        self.paths.truncate(count);
        self.masks.truncate(self.used);
        self.used = 0;
    }

    /// The shape a clip whose corner is at `corner` cuts what it holds to, moved,
    /// scaled and turned by `transform` as that is. None when it has no inside.
    pub fn mask(
        &mut self,
        commands: &[PathCommand],
        corner: [f32; 2],
        transform: &Transform,
        even_odd: bool,
    ) -> Option<ClipMask> {
        if commands.len() < 2 {
            return None;
        }
        let place = |[x, y]: [f32; 2]| transform.apply_point([corner[0] + x, corner[1] + y]);
        self.placed.clear();
        self.placed
            .extend(commands.iter().map(|command| command.map(place)));
        let tolerance = canvas::flatness(1.0);
        let key = canvas::path_fingerprint(&self.placed, tolerance, even_odd);
        if self.masks.len() <= self.used {
            self.masks.push(Slot::default());
        }
        let slot = &mut self.masks[self.used];
        self.used += 1;
        let key = Some((key, 0, 0, 0));
        if slot.key != key {
            slot.mesh = Arc::new(canvas::tessellate_path(&self.placed, tolerance, even_odd));
            slot.key = key;
        }
        let [x, y, width, height] = slot.mesh.bounds;
        (!slot.mesh.indices.is_empty()).then(|| ClipMask {
            mesh: Arc::clone(&slot.mesh),
            bounds: Rect::new(x, y, width, height),
        })
    }

    pub fn draw(
        &mut self,
        i: usize,
        commands: &[PathCommand],
        paint: CanvasPaint,
        placement: (Transform, [f32; 2]),
        opacity: f32,
        frame: &mut RenderFrame,
    ) {
        let (transform, corner) = placement;
        if let Some(geometry) = paint.primitive {
            if paint.shows() {
                geometry.emit(corner, paint.shape(transform, opacity), |shape| {
                    frame.push_canvas_shape(shape);
                });
            }
            return;
        }
        let transform = transform.from_corner(corner[0], corner[1]);
        if commands.len() < 2 {
            return;
        }
        if self.paths.len() <= i {
            self.paths.resize_with(i + 1, Default::default);
        }
        let tolerance = canvas::flatness(transform.scale[0].abs().max(transform.scale[1].abs()));
        let [outline, body] = &mut self.paths[i];
        let mut emit = |slot: &mut Slot, color: [f32; 4], stroke: bool| {
            let gradient = if stroke {
                paint.outline
            } else {
                paint.gradient
            };
            if gradient.is_none() && color[3] <= 0.0 {
                return;
            }
            let even_odd = !stroke && paint.even_odd;
            let fingerprint = canvas::path_fingerprint(commands, tolerance, even_odd);
            let key = if stroke {
                (fingerprint, paint.width.to_bits(), paint.cap, paint.join)
            } else {
                (fingerprint, 0, 0, 0)
            };
            if slot.key != Some(key) {
                slot.mesh = Arc::new(if stroke {
                    canvas::tessellate_stroke(
                        commands,
                        tolerance,
                        paint.width,
                        paint.cap,
                        paint.join,
                    )
                } else {
                    canvas::tessellate_path(commands, tolerance, even_odd)
                });
                slot.key = Some(key);
            }
            if !slot.mesh.indices.is_empty() {
                frame.push_fill(CanvasFill {
                    mesh: Arc::clone(&slot.mesh),
                    color,
                    gradient,
                    transform,
                    opacity: opacity * paint.opacity.clamp(0.0, 1.0),
                    dirty: true,
                });
            }
        };
        if paint.width > 0.0 {
            emit(outline, paint.stroke, true);
        }
        emit(body, paint.fill, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_or_recoloring_reuses_the_mesh_but_changing_the_line_does_not() {
        let mut meshes = Meshes::default();
        let mut frame = RenderFrame::new();
        let mut paint = CanvasPaint {
            primitive: None,
            dash: [0.0; 2],
            dash_offset: 0.0,
            halo: 0.0,
            gradient: None,
            outline: None,
            fill: [0.0; 4],
            stroke: [1.0; 4],
            width: 1.6,
            cap: 1,
            join: 1,
            even_odd: false,
            opacity: 1.0,
        };
        let commands = [
            PathCommand::Move([1.5, 3.5]),
            PathCommand::Line([5.0, 7.0]),
            PathCommand::Line([8.5, 3.5]),
        ];
        let origin = Transform::IDENTITY;
        meshes.draw(0, &commands, paint, (origin, [0.0; 2]), 1.0, &mut frame);
        paint.stroke[0] = 0.0;
        meshes.draw(0, &commands, paint, (origin, [4.0, 3.0]), 0.5, &mut frame);
        paint.width = 3.0;
        meshes.draw(0, &commands, paint, (origin, [0.0; 2]), 1.0, &mut frame);
        let fills = frame.fills();
        assert_eq!(fills.len(), 3);
        assert!(Arc::ptr_eq(&fills[0].mesh, &fills[1].mesh));
        assert!(!Arc::ptr_eq(&fills[1].mesh, &fills[2].mesh));
        assert_ne!(fills[0].color, fills[1].color);
        meshes.trim(0);
        assert!(meshes.paths.is_empty());
    }
}
