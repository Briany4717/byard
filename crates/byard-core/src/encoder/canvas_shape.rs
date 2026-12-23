//! `CanvasShape` render pipeline (RFC-0020 §2, Tier 1), the sixth pipeline.
//!
//! Draws programmatic 2-D shapes, arcs, circles, lines, and (rounded)
//! rectangles, by evaluating each shape's closed-form signed-distance
//! function analytically in the fragment shader (`canvas_shape.wgsl`).
//! Resolution-independent, atlas-free, and animation-friendly: a reactive
//! `sweep`/`dash_offset` change is just fresh instance data, never a
//! re-tessellation or a re-rasterization.
//!
//! Like `DecoratedBox`, everything this pipeline draws is **transparent
//! geometry** (anti-aliased strokes and fills with fractional-coverage
//! edges), so its pipeline *tests* the shared draw-order depth buffer but
//! never writes it, the RFC-0017 opaque/transparent split. Complex
//! `path(d: …)` commands never reach this pipeline; they rasterize through
//! `VectorMSDF` (RFC-0020 §2, Tier 2).

use crate::ByardError;
use crate::frame::CanvasShape;

/// GPU-side per-instance data for the `CanvasShape` pipeline. The field
/// layout must match `canvas_shape.wgsl`'s `InstanceInput` exactly.
#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct CanvasShapeInstance {
    /// Quad bounds `[x, y, w, h]` in logical px ([`CanvasShape::bounds`],
    /// already inflated to cover the stroke and the AA fringe).
    pub rect: [f32; 4],
    /// Shape params, first half (layout per kind, `frame::CANVAS_SHAPE_*`).
    pub params0: [f32; 4],
    /// Shape params, second half.
    pub params1: [f32; 4],
    /// Stroke colour `[r, g, b, a]`.
    pub stroke_color: [f32; 4],
    /// Fill colour `[r, g, b, a]`.
    pub fill_color: [f32; 4],
    /// `[stroke_width, dash_len, dash_gap, dash_offset]`.
    pub stroke_dash: [f32; 4],
    /// `[opacity, draw-order depth, kind, cap]`, kind/cap are small integers
    /// carried exactly in `f32`.
    pub misc: [f32; 4],
    /// Paint-time transform translate (RFC-0011).
    pub t_translate: [f32; 2],
    /// Paint-time transform per-axis scale (RFC-0011).
    pub t_scale: [f32; 2],
    /// Paint-time transform rotation in radians (RFC-0011).
    pub t_rotate: f32,
    /// Paint-time transform pivot (RFC-0011).
    pub t_origin: [f32; 2],
    /// Shape group (RFC-0031 §S4): `[mode, param, first_member, member_count]`.
    /// Mode/first/count are small integers carried exactly in `f32`, like
    /// `misc`'s kind and cap. `[0, 0, 0, 0]` is a shape that heads no group,
    /// which is every shape the pipeline drew before RFC-0031.
    pub group: [f32; 4],
    /// Stroke-gradient start colour (RFC-0035), all-zero without one.
    pub grad_from: [f32; 4],
    /// Stroke-gradient mid colour.
    pub grad_mid: [f32; 4],
    /// Stroke-gradient end colour.
    pub grad_to: [f32; 4],
    /// The four gradient control floats, meaning per kind
    /// ([`Gradient::axis`](crate::frame::Gradient::axis)).
    pub grad_axis: [f32; 4],
    /// Which shape the stroke gradient paints, or
    /// [`GRADIENT_NONE`](crate::frame::GRADIENT_NONE) for a flat stroke.
    pub grad_kind: u32,
}

impl CanvasShapeInstance {
    /// Builds the GPU instance for one [`CanvasShape`] at draw-order depth
    /// `depth`.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn new(s: &CanvasShape, depth: f32) -> Self {
        let b = s.bounds();
        Self {
            rect: [b.x, b.y, b.width, b.height],
            params0: [s.params[0], s.params[1], s.params[2], s.params[3]],
            params1: [s.params[4], s.params[5], s.params[6], s.params[7]],
            stroke_color: s.stroke_color,
            fill_color: s.fill_color,
            stroke_dash: [s.stroke_width, s.dash[0], s.dash[1], s.dash_offset],
            misc: [s.opacity, depth, s.kind as f32, s.cap as f32],
            t_translate: s.transform.translate,
            t_scale: s.transform.scale,
            t_rotate: s.transform.rotate,
            t_origin: s.transform.origin,
            group: [
                s.group_mode as f32,
                s.group_param,
                s.group_first as f32,
                s.group_count as f32,
            ],
            grad_from: s.stroke_gradient.map_or([0.0; 4], |g| g.from),
            grad_mid: s.stroke_gradient.map_or([0.0; 4], |g| g.mid),
            grad_to: s.stroke_gradient.map_or([0.0; 4], |g| g.to),
            grad_axis: s.stroke_gradient.map_or([0.0; 4], |g| g.axis()),
            grad_kind: s
                .stroke_gradient
                .map_or(crate::frame::GRADIENT_NONE, |g| g.kind as u32),
        }
    }

    /// Vertex buffer layout for the per-instance step (locations 1..=13; the
    /// static quad occupies location 0).
    ///
    /// **Sixteen attributes with the quad's, which is exactly the number
    /// every adapter guarantees and no more.** The transform was packed into
    /// two of them rather than four, the way `canvas_fill` already packs the
    /// identical seven floats, and those two reclaimed slots are what the
    /// stroke gradient is spending. There is nothing left: the next thing
    /// added to this pipeline moves to the record pool, and finding that out
    /// from a validation error on somebody else's adapter is the outcome this
    /// note exists to prevent.
    #[must_use]
    pub fn layout() -> wgpu::VertexBufferLayout<'static> {
        const ATTRS: &[wgpu::VertexAttribute] = &wgpu::vertex_attr_array![
            1 => Float32x4, // rect
            2 => Float32x4, // params0
            3 => Float32x4, // params1
            4 => Float32x4, // stroke_color
            5 => Float32x4, // fill_color
            6 => Float32x4, // stroke_dash
            7 => Float32x4, // misc
            8 => Float32x4, // transform.translate ++ transform.scale
            9 => Float32x3, // transform.rotate ++ transform.origin
            10 => Float32x4, // shape group (RFC-0031 §S4)
            11 => Float32x4, // stroke gradient from
            12 => Float32x4, // stroke gradient mid
            13 => Float32x4, // stroke gradient to
            14 => Float32x4, // stroke gradient axis
            15 => Uint32,   // stroke gradient kind
        ];
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<CanvasShapeInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: ATTRS,
        }
    }
}

/// Bind-group layout for the per-frame shape-record pool (RFC-0031 §S4): one
/// read-only storage buffer at `@group(1) @binding(0)`.
///
/// Bound whole, at offset zero, with no dynamic offset, a group's
/// `first_member` is an element index into the entire buffer
/// ([`InstanceArena::push_storage`](super::instance_arena::InstanceArena::push_storage)
/// aligns each region to the record stride so that index is exact). The bind
/// group therefore only has to be rebuilt when the arena replaces its buffer,
/// which RFC-0033 already bounds to a handful of times per session.
#[must_use]
pub fn records_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ByardCore - CanvasShape Records Layout"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    })
}

/// Binds `buffer` whole as the shape-record pool.
#[must_use]
pub fn records_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    buffer: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ByardCore - CanvasShape Records"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }],
    })
}

/// Compiles the WGSL shader and assembles the `CanvasShape` pipeline, wrapping
/// the whole create sequence in a single validation error scope (RFC-0001 §8).
///
/// # Errors
///
/// [`ByardError::PipelineCompilation`] if the shader or pipeline fails
/// GPU-side validation, never a panic, never a software fallback.
pub async fn build_pipeline(
    device: &wgpu::Device,
    bind_group_layout: &wgpu::BindGroupLayout,
    records_layout: &wgpu::BindGroupLayout,
    quad_layout: wgpu::VertexBufferLayout<'static>,
    surface_format: wgpu::TextureFormat,
    depth_stencil: wgpu::DepthStencilState,
) -> Result<wgpu::RenderPipeline, ByardError> {
    build_pipeline_with_cache(
        device,
        bind_group_layout,
        records_layout,
        quad_layout,
        surface_format,
        depth_stencil,
        None,
    )
    .await
}

pub(crate) async fn build_pipeline_with_cache(
    device: &wgpu::Device,
    bind_group_layout: &wgpu::BindGroupLayout,
    records_layout: &wgpu::BindGroupLayout,
    quad_layout: wgpu::VertexBufferLayout<'static>,
    surface_format: wgpu::TextureFormat,
    depth_stencil: wgpu::DepthStencilState,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> Result<wgpu::RenderPipeline, ByardError> {
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("ByardCore - CanvasShape Pipeline Layout"),
        bind_group_layouts: &[Some(bind_group_layout), Some(records_layout)],
        immediate_size: 0,
    });

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("ByardCore - CanvasShape WGSL Shader"),
        source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Owned(format!(
            "{}
{}
{}",
            super::clip_block(),
            include_str!("gradient.wgsl"),
            include_str!("canvas_shape.wgsl")
        ))),
    });

    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("ByardCore - CanvasShape Render Pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[quad_layout, CanvasShapeInstance::layout()],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: surface_format,
                blend: Some(super::STRAIGHT_ALPHA_OVER),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: Some(depth_stencil),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: pipeline_cache,
    });

    if let Some(error) = scope.pop().await {
        return Err(ByardError::PipelineCompilation {
            pipeline: "CanvasShape".to_string(),
            reason: error.to_string(),
        });
    }

    Ok(pipeline)
}

/// Stages this batch's instances into the frame's arena (RFC-0033 §G1).
///
/// `depths` is parallel to `shapes`; a short/empty slice falls back to the far
/// plane so a missing depth can't push a shape in front of others.
///
/// `record_base` is where the frame's shape-record pool landed in the arena, as
/// an element index (RFC-0031 §S4). A group head stores its member offset
/// relative to that pool; adding the base here, once, on the CPU, at the one
/// place the arena's layout is known, is what lets the shader index the whole
/// buffer with no dynamic offset and no per-frame bind group.
#[allow(clippy::cast_precision_loss)]
pub fn stage(
    arena: &mut super::instance_arena::InstanceArena,
    scratch: &mut Vec<CanvasShapeInstance>,
    shapes: &[CanvasShape],
    depths: &[f32],
    record_base: u32,
) -> super::instance_arena::Region {
    if shapes.is_empty() {
        return super::instance_arena::Region::default();
    }
    scratch.clear();
    scratch.extend(shapes.iter().enumerate().map(|(i, s)| {
        let depth = depths
            .get(i)
            .copied()
            .unwrap_or(crate::frame::DRAW_DEPTH_CLEAR);
        let mut inst = CanvasShapeInstance::new(s, depth);
        if s.group_mode != crate::frame::GROUP_NONE {
            inst.group[2] = (record_base + s.group_first) as f32;
        }
        inst
    }));
    arena.push_vertex(scratch)
}

/// Draws every [`CanvasShape`], scissored to its content clip (RFC-0005).
/// Everything here is transparent geometry, the pipeline tests the shared
/// draw-order depth buffer but never writes it (see the module docs).
#[allow(clippy::too_many_arguments)]
pub fn draw(
    render_pass: &mut wgpu::RenderPass<'_>,
    arena: &super::instance_arena::InstanceArena,
    region: super::instance_arena::Region,
    pipeline: &wgpu::RenderPipeline,
    bind_group: &wgpu::BindGroup,
    records_bind_group: &wgpu::BindGroup,
    quad_buffer: &wgpu::Buffer,
    count: usize,
    clip_slice: &[Option<u16>],
    ctx: super::ClipCtx<'_>,
) {
    if region.is_empty() {
        return;
    }
    render_pass.set_pipeline(pipeline);
    render_pass.set_bind_group(0, bind_group, &[super::clip_offset(None)]);
    // RFC-0031 §S4: the shape-record pool. Bound for every canvas batch, group
    // or not, a pipeline layout is not conditional, and an instance that heads
    // no group never reads it.
    render_pass.set_bind_group(1, records_bind_group, &[]);
    render_pass.set_vertex_buffer(0, quad_buffer.slice(..));
    render_pass.set_vertex_buffer(1, arena.slice(region));
    // Content-clip runs (RFC-0005): scissor each run to its ScrollView viewport.
    super::for_each_clip_run(render_pass, count, clip_slice, ctx, |p, s, e| {
        p.draw(0..4, s..e);
    });
}

// ── Tests ─────────────────────────────────────────────────────────────────────
//
// CPU mirrors of the WGSL distance functions, following the project's
// established pattern (`encoder::mod`'s `cpu_sd_rounded_box`): the decision
// geometry is pinned down deterministically here, without a GPU; the
// GPU-readback test in `byard-platform` proves the wired-up pipeline paints.
/// The registered `CanvasShape` pipeline (RFC-0039).
///
/// The one core pipeline that binds something of its own beyond the shared
/// viewport group: the frame's shape-record storage buffer (RFC-0031 §S4). It
/// reads that binding from the segment context rather than holding it, because
/// the binding is rebuilt whenever the arena grows and a pipeline that cached
/// it would be pointing at a buffer that no longer exists.
pub struct CanvasShapePipeline {
    pipeline: wgpu::RenderPipeline,
}

impl CanvasShapePipeline {
    /// Wraps a built pipeline for registration.
    #[must_use]
    pub const fn new(pipeline: wgpu::RenderPipeline) -> Self {
        Self { pipeline }
    }
}

impl super::pipeline::RenderPipeline for CanvasShapePipeline {
    const NAME: &'static str = "canvas_shape";
    type Instance = CanvasShapeInstance;

    fn vertex_layout() -> wgpu::VertexBufferLayout<'static> {
        CanvasShapeInstance::layout()
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &super::pipeline::SegmentDraw<'_>) {
        let range = &cx.ranges.canvas;
        draw(
            pass,
            cx.arena,
            cx.staged.canvas,
            &self.pipeline,
            cx.viewport_bind_group,
            cx.records_bind_group,
            cx.quad_buffer,
            range.len(),
            super::sub_slice(cx.clips.canvas, range),
            cx.clip_ctx,
        );
    }

    fn draw_batch(&self, pass: &mut wgpu::RenderPass<'_>, cx: &super::pipeline::BatchDraw<'_>) {
        if cx.instances.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, cx.viewport_bind_group, &[super::clip_offset(None)]);
        // Group 1 is the shape-record pool, which the pipeline layout requires
        // whether or not this batch's instances head a group.
        pass.set_bind_group(1, cx.records_bind_group, &[]);
        pass.set_vertex_buffer(0, cx.quad_buffer.slice(..));
        pass.set_vertex_buffer(1, cx.arena.slice(cx.instances));
        pass.draw(0..4, 0..cx.count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{
        CANVAS_CAP_BUTT, CANVAS_CAP_ROUND, CANVAS_SHAPE_ARC, CANVAS_SHAPE_LINE, Transform,
    };

    const TAU: f32 = std::f32::consts::TAU;

    /// CPU twin of the WGSL `wrap_angle`: wraps to `[-PI, PI]`.
    fn wrap_angle(a: f32) -> f32 {
        a - TAU * (a / TAU).round()
    }

    /// CPU twin of the WGSL arc stroke distance (round/butt caps).
    fn cpu_arc_stroke(
        p: [f32; 2],
        c: [f32; 2],
        r: f32,
        start: f32,
        sweep: f32,
        half_w: f32,
        round_cap: bool,
    ) -> f32 {
        let rel = [p[0] - c[0], p[1] - c[1]];
        let len = (rel[0] * rel[0] + rel[1] * rel[1]).sqrt();
        let ang = rel[1].atan2(rel[0]);
        let half_sweep = sweep.abs().min(TAU) * 0.5;
        let mid = start + sweep * 0.5;
        let delta = wrap_angle(ang - mid);
        let ring = (len - r).abs() - half_w;
        if delta.abs() <= half_sweep {
            ring
        } else if round_cap {
            let p0 = [c[0] + r * start.cos(), c[1] + r * start.sin()];
            let e = start + sweep;
            let p1 = [c[0] + r * e.cos(), c[1] + r * e.sin()];
            let d0 = ((p[0] - p0[0]).powi(2) + (p[1] - p0[1]).powi(2)).sqrt();
            let d1 = ((p[0] - p1[0]).powi(2) + (p[1] - p1[1]).powi(2)).sqrt();
            d0.min(d1) - half_w
        } else {
            ring.max((delta.abs() - half_sweep) * len.max(1e-3))
        }
    }

    /// CPU twin of the WGSL line stroke distance (round cap).
    fn cpu_line_stroke_round(p: [f32; 2], a: [f32; 2], b: [f32; 2], half_w: f32) -> f32 {
        let ba = [b[0] - a[0], b[1] - a[1]];
        let pa = [p[0] - a[0], p[1] - a[1]];
        let len2 = (ba[0] * ba[0] + ba[1] * ba[1]).max(1e-6);
        let h = ((pa[0] * ba[0] + pa[1] * ba[1]) / len2).clamp(0.0, 1.0);
        let dx = pa[0] - ba[0] * h;
        let dy = pa[1] - ba[1] * h;
        (dx * dx + dy * dy).sqrt() - half_w
    }

    /// CPU twin of the WGSL dash mask edge value (`> 0` = on-segment).
    fn cpu_dash_edge(t: f32, dash_len: f32, dash_gap: f32, dash_offset: f32) -> f32 {
        let period = dash_len + dash_gap.max(0.0);
        let s = ((t + dash_offset) / period).fract() * period;
        let s = if s < 0.0 { s + period } else { s };
        s.min(dash_len - s)
    }

    // ── Arc geometry ──────────────────────────────────────────────────────────

    #[test]
    fn arc_point_on_ring_within_sweep_is_inside_the_stroke() {
        // Quarter arc from 0 to 90° at r=20, stroke 4 (half 2): the point at
        // 45° on the ring is inside.
        let ang = 45f32.to_radians();
        let p = [20.0 * ang.cos(), 20.0 * ang.sin()];
        let d = cpu_arc_stroke(p, [0.0, 0.0], 20.0, 0.0, 90f32.to_radians(), 2.0, false);
        assert!(d < 0.0, "on-ring in-sweep point must be covered, got {d}");
    }

    #[test]
    fn arc_point_outside_sweep_is_not_covered_with_butt_caps() {
        // The same ring point at 180° is far outside the 0..90° sweep.
        let p = [-20.0, 0.0];
        let d = cpu_arc_stroke(p, [0.0, 0.0], 20.0, 0.0, 90f32.to_radians(), 2.0, false);
        assert!(d > 0.0, "out-of-sweep point must not be covered, got {d}");
    }

    #[test]
    fn arc_round_cap_covers_just_past_the_endpoint() {
        // A point 1px past the sweep end, on the ring: a round cap (radius
        // half_w = 2) still covers it; a butt cap does not.
        let end = 90f32.to_radians();
        let past = end + (1.0 / 20.0); // ≈1px of arc length past the end
        let p = [20.0 * past.cos(), 20.0 * past.sin()];
        let round = cpu_arc_stroke(p, [0.0, 0.0], 20.0, 0.0, end, 2.0, true);
        let butt = cpu_arc_stroke(p, [0.0, 0.0], 20.0, 0.0, end, 2.0, false);
        assert!(
            round < 0.0,
            "round cap must cover 1px past the end: {round}"
        );
        assert!(butt > 0.0, "butt cap must stop at the end: {butt}");
    }

    #[test]
    fn full_circle_sweep_covers_every_ring_angle() {
        for deg in [0.0f32, 45.0, 133.0, 200.0, 359.0] {
            let a = deg.to_radians();
            let p = [30.0 * a.cos(), 30.0 * a.sin()];
            let d = cpu_arc_stroke(p, [0.0, 0.0], 30.0, 0.0, TAU, 1.5, false);
            assert!(d < 0.0, "sweep=360° must cover the whole ring at {deg}°");
        }
    }

    // ── Line geometry ─────────────────────────────────────────────────────────

    #[test]
    fn line_stroke_covers_the_segment_band_and_round_cap() {
        // Horizontal segment (0,0)→(100,0), stroke 6 (half 3).
        let inside = cpu_line_stroke_round([50.0, 2.0], [0.0, 0.0], [100.0, 0.0], 3.0);
        let outside = cpu_line_stroke_round([50.0, 5.0], [0.0, 0.0], [100.0, 0.0], 3.0);
        let cap = cpu_line_stroke_round([102.0, 0.0], [0.0, 0.0], [100.0, 0.0], 3.0);
        assert!(inside < 0.0 && outside > 0.0);
        assert!(cap < 0.0, "round cap overhangs the endpoint: {cap}");
    }

    // ── Dash mask ─────────────────────────────────────────────────────────────

    #[test]
    fn dash_mask_alternates_on_and_off_and_offset_shifts_the_phase() {
        // Pattern (10 on, 10 off): t=5 on, t=15 off.
        assert!(cpu_dash_edge(5.0, 10.0, 10.0, 0.0) > 0.0);
        assert!(cpu_dash_edge(15.0, 10.0, 10.0, 0.0) < 0.0);
        // A 10px offset flips both.
        assert!(cpu_dash_edge(5.0, 10.0, 10.0, 10.0) < 0.0);
        assert!(cpu_dash_edge(15.0, 10.0, 10.0, 10.0) > 0.0);
    }

    // ── Instance packing ──────────────────────────────────────────────────────

    #[test]
    fn instance_packs_kind_cap_depth_and_quad_bounds() {
        let s = CanvasShape {
            kind: CANVAS_SHAPE_ARC,
            params: [24.0, 24.0, 20.0, -1.0, 2.0, 0.0, 0.0, 0.0],
            stroke_color: [1.0, 0.0, 0.0, 1.0],
            stroke_width: 4.0,
            cap: CANVAS_CAP_ROUND,
            dash: [6.0, 4.0],
            dash_offset: 2.0,
            opacity: 0.8,
            transform: Transform::IDENTITY,
            fill_color: [0.0; 4],
            dirty: true,
            ..CanvasShape::default()
        };
        let inst = CanvasShapeInstance::new(&s, 0.5);
        // misc = [opacity, depth, kind (ARC = 0), cap (ROUND = 1)]. The
        // packing copies these fields verbatim, no arithmetic, so *bitwise*
        // equality is precisely the claim (and satisfies `float_cmp`).
        assert_eq!(
            inst.misc.map(f32::to_bits),
            [0.8f32, 0.5, 0.0, 1.0].map(f32::to_bits)
        );
        assert_eq!(
            inst.stroke_dash.map(f32::to_bits),
            [4.0f32, 6.0, 4.0, 2.0].map(f32::to_bits)
        );
        // The quad covers the circle plus the stroke margin.
        assert!(inst.rect[0] <= 0.0 && inst.rect[1] <= 0.0);
        assert!(inst.rect[2] >= 48.0 && inst.rect[3] >= 48.0);
        // Line instances use segment bounds, not circle bounds.
        let l = CanvasShape {
            kind: CANVAS_SHAPE_LINE,
            params: [10.0, 20.0, 90.0, 20.0, 0.0, 0.0, 0.0, 0.0],
            stroke_width: 2.0,
            cap: CANVAS_CAP_BUTT,
            ..CanvasShape::default()
        };
        let li = CanvasShapeInstance::new(&l, 0.25);
        assert!(li.rect[0] <= 8.0 && li.rect[0] + li.rect[2] >= 92.0);
    }

    /// RFC-0084: the pipeline's source, as the device is given it, parses and
    /// validates. A WGSL mistake otherwise surfaces only when a pipeline is
    /// built on a real adapter, which a headless test run never does.
    #[test]
    fn the_canvas_shader_validates() {
        let source = format!(
            "{}\n{}\n{}",
            super::super::clip_block(),
            include_str!("gradient.wgsl"),
            include_str!("canvas_shape.wgsl")
        );
        let module = match naga::front::wgsl::parse_str(&source) {
            Ok(m) => m,
            Err(e) => panic!("{}", e.emit_to_string(&source)),
        };
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        if let Err(e) = validator.validate(&module) {
            panic!("{}", e.emit_to_string(&source));
        }
    }

    /// CPU twin of the WGSL `smin_circular` (RFC-0084 §3).
    fn smin_circular(a: f32, b: f32, k: f32) -> f32 {
        let reach_a = (k - a).max(0.0);
        let reach_b = (k - b).max(0.0);
        a.min(b).max(k) - reach_a.hypot(reach_b)
    }

    /// RFC-0084 §3: two members further than `k` from each other's surface
    /// keep their own edges; where both are near, the union is filled in by
    /// an arc of radius `k`.
    #[test]
    fn the_circular_union_is_exact_away_from_the_crease() {
        let k = 12.0;
        for (a, b) in [(-5.0, 20.0), (15.0, 3.0), (30.0, 40.0), (0.0, 12.0)] {
            assert!(
                (smin_circular(a, b, k) - f32::min(a, b)).abs() < 1e-5,
                "({a}, {b}) is not near both surfaces and keeps the plain union"
            );
        }
        // Two perpendicular half-planes meeting at a corner: on the corner's
        // diagonal, at distance `k` from both, the arc's centre sits, so the
        // union's surface passes `k` from there, at `(√2 − 1) k` from the
        // sharp corner.
        let d = k * (std::f32::consts::SQRT_2 - 1.0);
        let along = d / std::f32::consts::SQRT_2;
        assert!(smin_circular(along, along, k).abs() < 1e-3);
        // The union never pulls a surface inward, and a point inside two
        // members is inside their union.
        for (a, b) in [
            (1.0, 2.0),
            (4.0, 9.0),
            (0.5, 0.5),
            (-20.0, -3.0),
            (0.0, -6.0),
        ] {
            assert!(smin_circular(a, b, k) <= f32::min(a, b) + 1e-6);
        }
    }
}
