//! `DecoratedBox` render pipeline (RFC-0001 §3.1).
//!
//! Draws a rounded rectangle with an optional inner border, a blurred drop
//! shadow, and an overall opacity. The compiler promotes a box to this pipeline
//! (via [`RenderFrame::push_decorated`](crate::frame::RenderFrame::push_decorated))
//! only when one of those decoration fields is non-trivial; plain solid fills
//! (radius alone included) stay on the cheaper `SolidBox` pipeline.

use crate::ByardError;
use crate::frame::DecoratedBox;
use crate::light::Light;

/// GPU-side per-instance data for the `DecoratedBox` pipeline. The field layout
/// must match `decorated_box.wgsl`'s `InstanceInput` exactly.
#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct DecoratedInstance {
    /// `[x, y, width, height]` in logical pixels.
    pub rect: [f32; 4],
    /// Fill colour `[r, g, b, a]`.
    pub color: [f32; 4],
    /// Per-corner radii `[tl, tr, br, bl]`.
    pub radii: [f32; 4],
    /// Border colour `[r, g, b, a]`.
    pub border_color: [f32; 4],
    /// Shadow colour `[r, g, b, a]`.
    pub shadow_color: [f32; 4],
    /// `[border_width, shadow_dx, shadow_dy, shadow_blur]`.
    pub params: [f32; 4],
    /// `[opacity, depth, shadow_spread, smooth]`, `misc.w` is the RFC-0031
    /// §S1 corner smoothing, carried in the lane a gradient present/absent flag
    /// used to occupy. The flag was redundant: `grad_axis` is `(cos θ, sin θ,
    /// …)` for a real ramp and all-zero without one, so the shader answers the
    /// same question from data it already reads, and the lane became the spare
    /// one RFC-0031 §S3 asked for.
    pub misc: [f32; 4],
    /// Paint-time transform translate (RFC-0011), from `d.base.transform`.
    /// Only the geometric fields (`translate`/`scale`/`rotate`/`origin`) are
    /// read here, `d.base.transform.opacity` is **not** consulted; `misc.x`
    /// (above) is the authoritative opacity for decorated boxes, unchanged
    /// since the pipeline was introduced.
    pub t_translate: [f32; 2],
    /// Paint-time transform per-axis scale (RFC-0011).
    pub t_scale: [f32; 2],
    /// Paint-time transform rotation in radians (RFC-0011).
    pub t_rotate: f32,
    /// Paint-time transform pivot (RFC-0011).
    pub t_origin: [f32; 2],
    /// Gradient start colour (RFC-0001 §3.1); all-zero when `misc.w == 0`.
    pub grad_from: [f32; 4],
    /// Gradient mid colour.
    pub grad_mid: [f32; 4],
    /// Gradient end colour.
    pub grad_to: [f32; 4],
    /// The four gradient control floats, **whose meaning depends on
    /// `grad_kind`** (RFC-0035 §Reference):
    ///
    /// | kind   | `grad_axis`                                  |
    /// |--------|----------------------------------------------|
    /// | linear | `[dir_x, dir_y, mid_pos, offset]`            |
    /// | radial | `[center_x, center_y, radius, mid_pos]`      |
    /// | conic  | `[center_x, center_y, start_angle, mid_pos]` |
    ///
    /// Written by [`Gradient::axis`](crate::frame::Gradient::axis), which is
    /// the single place that table exists in code.
    pub grad_axis: [f32; 4],
    /// Which shape the gradient paints, or [`GRADIENT_NONE`] for an instance
    /// with no gradient at all (RFC-0035).
    ///
    /// **This lane has exactly one owner**, like every instance lane. The obvious cheaper
    /// alternatives were both wrong: `misc.w` is RFC-0031's `smooth`, and
    /// inferring presence from `grad_axis.xy` only ever worked because every
    /// gradient was linear, a radial centred on the box's top-left corner is
    /// `(0, 0)` and would read as "no gradient".
    ///
    /// [`GRADIENT_NONE`]: crate::frame::GRADIENT_NONE
    pub grad_kind: u32,
    /// A gap in the top edge of the border, `[start, length]` in logical
    /// pixels from the element's left edge (RFC-0064); `[0, 0]` for none.
    pub border_gap: [f32; 2],
}

impl From<&DecoratedBox> for DecoratedInstance {
    fn from(d: &DecoratedBox) -> Self {
        Self {
            rect: d.base.rect,
            color: d.base.color,
            radii: d.base.radii,
            border_color: d.border_color,
            shadow_color: d.shadow_color,
            params: [d.border_width, d.shadow_dx, d.shadow_dy, d.shadow_blur],
            // misc.y (depth) is stamped per-instance in `draw`; misc.z carries
            // the shadow spread (RFC-0011) and misc.w the corner smoothing
            // (RFC-0031 §S1), which the shader turns into the Lⁿ exponent.
            misc: [d.opacity, 0.0, d.shadow_spread, d.base.smooth],
            t_translate: d.base.transform.translate,
            t_scale: d.base.transform.scale,
            t_rotate: d.base.transform.rotate,
            t_origin: d.base.transform.origin,
            grad_from: d.gradient.map_or([0.0; 4], |g| g.from),
            grad_mid: d.gradient.map_or([0.0; 4], |g| g.mid),
            grad_to: d.gradient.map_or([0.0; 4], |g| g.to),
            grad_axis: d.gradient.map_or([0.0; 4], |g| g.axis()),
            grad_kind: d
                .gradient
                .map_or(crate::frame::GRADIENT_NONE, |g| g.kind as u32),
            border_gap: d.border_gap,
        }
    }
}

impl DecoratedInstance {
    /// Vertex buffer layout for the per-instance step (locations 1..=15; the
    /// static quad occupies location 0).
    ///
    /// # Why the transform arrives in two attributes and not four
    ///
    /// A vertex attribute is a scarcer resource than it looks: the portable
    /// floor every conformant adapter guarantees is **16 attributes, at
    /// locations `0..16`** (`wgpu::Limits::default().max_vertex_attributes`).
    /// One attribute per transform field, plus the gradient block, put this
    /// pipeline's last lane at location 16 and it simply failed to build on an
    /// adapter that offers no more than the floor, which is most of them
    /// outside Metal.
    ///
    /// The fields are `repr(C)` and unpadded, so `translate`/`scale` are one
    /// contiguous `vec4` and `rotate`/`origin` one contiguous `vec3` in the
    /// bytes that were already being uploaded. Reading them that way costs
    /// nothing, changes no byte of the instance record, and buys back two
    /// locations. The Rust fields stay separate because that is where their
    /// meaning is, and `decorated_instance_lanes_are_contiguous` pins the
    /// offsets this reading depends on.
    #[must_use]
    pub fn layout() -> wgpu::VertexBufferLayout<'static> {
        const ATTRS: &[wgpu::VertexAttribute] = &wgpu::vertex_attr_array![
            1 => Float32x4, // rect
            2 => Float32x4, // color
            3 => Float32x4, // radii
            4 => Float32x4, // border_color
            5 => Float32x4, // shadow_color
            6 => Float32x4, // params
            7 => Float32x4, // misc
            8 => Float32x4, // transform.translate ++ transform.scale
            9 => Float32x3, // transform.rotate ++ transform.origin
            10 => Float32x4, // gradient from
            11 => Float32x4, // gradient mid
            12 => Float32x4, // gradient to
            13 => Float32x4, // gradient axis (meaning per kind, see the field)
            14 => Uint32,    // gradient kind (RFC-0035)
            15 => Float32x2, // border gap (RFC-0064)
        ];
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<DecoratedInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: ATTRS,
        }
    }
}

/// Compiles the WGSL shader and assembles the `DecoratedBox` pipeline, wrapping
/// the whole create sequence in a single validation error scope (RFC-0001 §8).
///
/// # Errors
///
/// [`ByardError::PipelineCompilation`] if the shader or pipeline fails GPU-side
/// validation, never a panic, never a software fallback.
pub async fn build_pipeline(
    device: &wgpu::Device,
    bind_group_layout: &wgpu::BindGroupLayout,
    quad_layout: wgpu::VertexBufferLayout<'static>,
    surface_format: wgpu::TextureFormat,
    depth_stencil: wgpu::DepthStencilState,
) -> Result<wgpu::RenderPipeline, ByardError> {
    build_pipeline_with_cache(
        device,
        bind_group_layout,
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
    quad_layout: wgpu::VertexBufferLayout<'static>,
    surface_format: wgpu::TextureFormat,
    depth_stencil: wgpu::DepthStencilState,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> Result<wgpu::RenderPipeline, ByardError> {
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("ByardCore - DecoratedBox Pipeline Layout"),
        bind_group_layouts: &[Some(bind_group_layout)],
        immediate_size: 0,
    });

    // The gradient block is prepended rather than duplicated: `canvas_fill`
    // paints the same ramps, and two copies of a colour interpolation agree
    // exactly until somebody improves one of them (RFC-0037).
    let source = format!(
        "{}\n{}\n{}\n{}",
        super::clip_block(),
        include_str!("gradient.wgsl"),
        include_str!("shadow.wgsl"),
        include_str!("decorated_box.wgsl")
    );
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("ByardCore - DecoratedBox WGSL Shader"),
        source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Owned(source)),
    });

    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("ByardCore - DecoratedBox Render Pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[quad_layout, DecoratedInstance::layout()],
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
            pipeline: "DecoratedBox".to_string(),
            reason: error.to_string(),
        });
    }

    Ok(pipeline)
}

/// Draws every [`DecoratedBox`], scissored to its content clip (RFC-0005). The
/// active GPU scissor bounds which pixels are actually touched.
///
/// The whole decorated pass is **transparent geometry**, shadows (blurred, a
/// transparent fill), borders (a stroked ring over a transparent interior), and
/// translucent fills (`opacity < 1`). Its pipeline therefore *tests* the
/// draw-order depth buffer (so a nearer opaque surface still occludes a border
/// or a scrim) but never *writes* to it. That is the standard opaque/transparent
/// split: only opaque geometry (the `SolidBox`/`TextureSampler`/`VectorMSDF`
/// passes) writes depth. Writing depth here would make a translucent box stamp a
/// nearer z across its whole rect and cull every earlier-emitted primitive drawn
/// in a later pass, most visibly all the app text beneath an overlay scrim or a
/// shadow's halo, which would simply vanish (RFC-0017). Opaque fills never reach
/// this pass; the compiler routes them to `SolidBox`, which occludes correctly.
/// Stages this batch's instances into the frame's arena (RFC-0033 §G1).
///
/// Split from the pass because `wgpu` binds a buffer *range* eagerly: the
/// arena's GPU buffer has to be final, and therefore fully staged and
/// uploaded, before the first render pass opens.
pub fn stage(
    arena: &mut super::instance_arena::InstanceArena,
    scratch: &mut Vec<DecoratedInstance>,
    boxes: &[DecoratedBox],
    lights: &[Light],
    depths: &[f32],
) -> super::instance_arena::Region {
    if boxes.is_empty() {
        return super::instance_arena::Region::default();
    }
    // Stamp each instance's draw-order depth into `misc.y` (the shader reads it
    // as NDC-z). `depths` is parallel to `boxes`; a short/empty slice falls back
    // to the far plane so a missing depth can't push a box in front of others.
    scratch.clear();
    scratch.extend(boxes.iter().enumerate().map(|(i, b)| {
        let depth = depths
            .get(i)
            .copied()
            .unwrap_or(crate::frame::DRAW_DEPTH_CLEAR);
        if let Some(light) = b.light.and_then(|l| lights.get(l.index as usize)) {
            return bytemuck::cast(super::light::LightInstance::new(b, light, depth));
        }
        let mut inst = DecoratedInstance::from(b);
        inst.misc[1] = depth;
        inst
    }));
    arena.push_vertex(scratch)
}

/// The registered `DecoratedBox` pipeline (RFC-0039).
///
/// A thin wrapper over the `wgpu` pipeline this module already built. What it
/// adds is the answer to "who draws, and when", which used to be a line of
/// source in the encoder and is now an entry in the registry.
///
/// It also draws the solid boxes' fringe, and that is why it is the one that
/// does. The fringe (the partially covered pixels the opaque pass leaves, see
/// `solid_box.wgsl`) is transparent geometry, and the transparent pass is where
/// paint order against translucent boxes is decided: a box's edge has to land
/// over a translucent background painted before it and under a scrim painted
/// after it. Both pools are in emission order, so the two are merged by their
/// draw-order depth into alternating runs. The lights are entries of the
/// decorated pool with a pipeline of their own, and make runs of their own too.
pub struct DecoratedBoxPipeline {
    pipeline: wgpu::RenderPipeline,
    /// The solid boxes' fringe pipeline, drawing the solid pool's own staged
    /// instances.
    solid_fringe: wgpu::RenderPipeline,
    /// The lights' pipeline, drawing the entries of this pool that are one.
    light: wgpu::RenderPipeline,
}

impl DecoratedBoxPipeline {
    /// Wraps a built pipeline, and the solid fringe and light pipelines it
    /// interleaves with, for registration.
    #[must_use]
    pub const fn new(
        pipeline: wgpu::RenderPipeline,
        solid_fringe: wgpu::RenderPipeline,
        light: wgpu::RenderPipeline,
    ) -> Self {
        Self {
            pipeline,
            solid_fringe,
            light,
        }
    }

    /// Draws the decorated boxes and the solid boxes' fringe in paint order.
    fn draw_merged(&self, pass: &mut wgpu::RenderPass<'_>, cx: &super::pipeline::SegmentDraw<'_>) {
        let decorated = &cx.ranges.decorated;
        let solid = &cx.ranges.solid;
        let dec_clips = super::sub_slice(cx.clips.decorated, decorated);
        let sol_clips = super::sub_slice(cx.clips.solid, solid);
        let (nd, ns) = (decorated.len(), solid.len());
        let have_dec = !cx.staged.decorated.is_empty();
        let have_sol = !cx.staged.solid.0.is_empty();
        let (mut i, mut j) = (0, 0);
        // The depth of an entry past the end is "never": the far plane, which
        // loses every comparison below.
        let depth = |slice: &[f32], at: usize| {
            slice
                .get(at)
                .copied()
                .unwrap_or(crate::frame::DRAW_DEPTH_CLEAR)
        };
        while (i < ns && have_sol) || (j < nd && have_dec) {
            // A larger depth is an earlier primitive. Decorated boxes first on a
            // tie: no two primitives share a depth, so a tie is a missing one.
            let from = j;
            while j < nd && (i >= ns || depth(cx.decorated_depths, j) >= depth(cx.solid_depths, i))
            {
                j += 1;
            }
            if have_dec && j > from {
                pass.set_vertex_buffer(0, cx.quad_buffer.slice(..));
                pass.set_vertex_buffer(1, cx.arena.slice(cx.staged.decorated));
                let mut at = from;
                for run in
                    cx.decorated[from..j].chunk_by(|a, b| a.light.is_some() == b.light.is_some())
                {
                    let lit = run[0].light.is_some();
                    pass.set_pipeline(if lit { &self.light } else { &self.pipeline });
                    draw_run(pass, at, at + run.len(), dec_clips, cx);
                    at += run.len();
                }
            }
            let from = i;
            while i < ns && (j >= nd || depth(cx.solid_depths, i) > depth(cx.decorated_depths, j)) {
                i += 1;
            }
            if have_sol && i > from {
                pass.set_pipeline(&self.solid_fringe);
                pass.set_vertex_buffer(0, cx.quad_buffer.slice(..));
                pass.set_vertex_buffer(1, cx.arena.slice(cx.staged.solid.0));
                pass.set_vertex_buffer(2, cx.arena.slice(cx.staged.solid.1));
                draw_run(pass, from, i, sol_clips, cx);
            }
        }
    }
}

/// Draws instances `from..to` of the bound pool, in content-clip runs.
fn draw_run(
    pass: &mut wgpu::RenderPass<'_>,
    from: usize,
    to: usize,
    clips: &[Option<u16>],
    cx: &super::pipeline::SegmentDraw<'_>,
) {
    let clips = &clips[from.min(clips.len())..to.min(clips.len())];
    super::for_each_clip_run(pass, to - from, clips, cx.clip_ctx, |p, s, e| {
        #[allow(clippy::cast_possible_truncation)]
        p.draw(0..4, from as u32 + s..from as u32 + e);
    });
}

impl super::pipeline::RenderPipeline for DecoratedBoxPipeline {
    const NAME: &'static str = "decorated_box";
    type Instance = DecoratedInstance;

    fn vertex_layout() -> wgpu::VertexBufferLayout<'static> {
        DecoratedInstance::layout()
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &super::pipeline::SegmentDraw<'_>) {
        pass.set_bind_group(0, cx.viewport_bind_group, &[super::clip_offset(None)]);
        self.draw_merged(pass, cx);
    }

    fn draw_batch(&self, pass: &mut wgpu::RenderPass<'_>, cx: &super::pipeline::BatchDraw<'_>) {
        if cx.instances.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, cx.viewport_bind_group, &[super::clip_offset(None)]);
        pass.set_vertex_buffer(0, cx.quad_buffer.slice(..));
        pass.set_vertex_buffer(1, cx.arena.slice(cx.instances));
        pass.draw(0..4, 0..cx.count);
    }
}
