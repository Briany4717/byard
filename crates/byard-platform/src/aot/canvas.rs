//! Native path drawing. Each live path retains its last outline and fill.
use byard_core::canvas::{self, PathCommand};
use byard_core::frame::{CanvasFill, FillMesh, RenderFrame, Transform};
use std::sync::Arc;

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

#[derive(Default)]
pub(super) struct Meshes(Vec<[Slot; 2]>);

impl Meshes {
    pub fn trim(&mut self, count: usize) {
        self.0.truncate(count);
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
            if paint.fill[3] > 0.0
                || paint.stroke[3] > 0.0
                || paint.gradient.is_some()
                || paint.outline.is_some()
            {
                geometry.emit(
                    corner,
                    byard_core::frame::CanvasShape {
                        stroke_color: paint.stroke,
                        fill_color: paint.fill,
                        stroke_width: paint.width,
                        cap: u32::from(paint.cap),
                        dash: paint.dash,
                        dash_offset: paint.dash_offset,
                        opacity: opacity * paint.opacity.clamp(0.0, 1.0),
                        transform,
                        stroke_gradient: paint.outline,
                        fill_gradient: paint.gradient,
                        halo: paint.halo.max(0.0),
                        dirty: true,
                        ..Default::default()
                    },
                    |shape| frame.push_canvas_shape(shape),
                );
            }
            return;
        }
        let transform = transform.from_corner(corner[0], corner[1]);
        if commands.len() < 2 {
            return;
        }
        if self.0.len() <= i {
            self.0.resize_with(i + 1, Default::default);
        }
        let tolerance = canvas::flatness(transform.scale[0].abs().max(transform.scale[1].abs()));
        let [outline, body] = &mut self.0[i];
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
        assert!(meshes.0.is_empty());
    }
}
