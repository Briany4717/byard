//! Backdrop blur pipelines (RFC-0023 §2): the iOS frosted-glass / vibrancy
//! effect.
//!
//! A [`BackdropInstance`] is a **barrier**:
//! everything emitted before it must be rasterised into the colour target
//! before the pane can sample it. The encoder therefore splits its UI pass
//! at each backdrop and, between the split passes, this module records the
//! off-screen work (RFC-0023 §2 steps 2–4):
//!
//! 1. copy the region behind the pane (its on-screen AABB + the ±2.5σ
//!    kernel halo) out of the persistent colour target,
//! 2. shrink it into a scratch target, reading every pixel, and blur that with
//!    a two-pass separable 21-tap Gaussian (`σ` = the `blur` prop, the CSS
//!    `backdrop-filter` convention the RFC cites). The quality tiers differ
//!    only in *base resolution*, high 0.75×, auto-on-capable-GPUs 0.5×, low
//!    (and auto on software adapters) 0.25×, which is halved until the taps
//!    are at most a texel apart (see `blur.wgsl`),
//! 3. composite the result back inside the resumed main pass, clipped to
//!    the element's rounded rect, saturation-boosted and tinted
//!    (`backdrop.wgsl`).
//!
//! Scratch textures are cached per backdrop slot and only recreated when
//! the region size changes, so a steady frosted nav-bar allocates nothing
//! per frame after the first.

use crate::ByardError;
use crate::frame::{BLUR_QUALITY_HIGH, BLUR_QUALITY_LOW, BackdropInstance};

/// GPU-side per-instance data for the composite quad. Field order must match
/// `backdrop.wgsl`'s `InstanceInput`.
#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct CompositeQuad {
    /// Element rect `[x, y, w, h]` in logical px.
    rect: [f32; 4],
    /// Per-corner clip radii.
    radii: [f32; 4],
    /// `backdrop_tint` colour.
    tint: [f32; 4],
    /// `(saturation, opacity, depth, 0)`.
    params: [f32; 4],
    /// Copied-region mapping `(origin_x, origin_y, 1/w, 1/h)` in physical px.
    region: [f32; 4],
    /// Paint-time transform (RFC-0011).
    t_translate: [f32; 2],
    t_scale: [f32; 2],
    t_rotate: f32,
    t_origin: [f32; 2],
}

impl CompositeQuad {
    fn layout() -> wgpu::VertexBufferLayout<'static> {
        const ATTRS: &[wgpu::VertexAttribute] = &wgpu::vertex_attr_array![
            1 => Float32x4, // rect
            2 => Float32x4, // radii
            3 => Float32x4, // tint
            4 => Float32x4, // params
            5 => Float32x4, // region
            6 => Float32x2, // transform.translate
            7 => Float32x2, // transform.scale
            8 => Float32,   // transform.rotate
            9 => Float32x2, // transform.origin
        ];
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<CompositeQuad>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: ATTRS,
        }
    }
}

/// The composite quad's instance layout, for the encoder-wide check that no
/// pipeline asks for more vertex attributes than every adapter guarantees.
///
/// The type itself stays private; what the check needs is the shape of what it
/// declares, not the record.
#[cfg(test)]
pub(super) fn composite_instance_layout() -> wgpu::VertexBufferLayout<'static> {
    CompositeQuad::layout()
}

/// Uniforms of one off-screen blur pass; must match `blur.wgsl`'s
/// `BlurParams`.
#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct BlurParams {
    texel: [f32; 2],
    dir: [f32; 2],
    sigma: f32,
    reads: f32,
    _pad: [f32; 2],
}

/// The compiled backdrop pipelines plus their shared bind-group layouts and
/// sampler, built once at encoder init.
pub struct BackdropPipelines {
    /// Shrinks the region behind a pane (`blur.wgsl`, `fs_down`).
    down: wgpu::RenderPipeline,
    /// Off-screen blur pass pipeline (fullscreen triangle, `blur.wgsl`).
    blur: wgpu::RenderPipeline,
    /// Bind-group layout of a blur pass: source texture + sampler + params.
    blur_bgl: wgpu::BindGroupLayout,
    /// In-pass composite pipeline (`backdrop.wgsl`).
    composite: wgpu::RenderPipeline,
    /// Bind-group layout of the composite's group 1: blurred texture + sampler.
    composite_bgl: wgpu::BindGroupLayout,
    /// Shared bilinear sampler (clamping, the halo padding keeps edge taps
    /// in-region, and clamping avoids wrap artefacts on the border).
    sampler: wgpu::Sampler,
    /// How many bind groups [`prepare`] has created, ever. A steady frosted
    /// pane must not move it: the acceptance counter for "no per-frame bind
    /// group", read through
    /// [`EncoderSubsystem::backdrop_bind_groups_created`](super::EncoderSubsystem::backdrop_bind_groups_created).
    bind_groups_created: std::sync::atomic::AtomicU32,
}

impl BackdropPipelines {
    /// Bind groups created for blur and composite so far, across all slots.
    #[must_use]
    pub fn bind_groups_created(&self) -> u32 {
        self.bind_groups_created
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn count_bind_group(&self) {
        self.bind_groups_created
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The largest Gaussian σ, in texels of the shrunk picture, that the 21-tap
/// kernel covers with no gap: its taps are σ/4 apart.
const SIGMA_CAP: f32 = 4.0;

/// The least a region is shrunk to. σ stops growing past `SIGMA_CAP` times
/// its inverse: 128 physical pixels.
const SMALLEST: f32 = 1.0 / 32.0;

/// The step a pane's copied region grows by, in physical pixels: a multiple of
/// what the smallest shrink makes one texel of.
const GRID: u32 = 64;

/// The per-slot scratch cache: backdrop pool index → its blur textures.
pub type ScratchCache = std::collections::HashMap<usize, BlurScratch>;

/// Per-backdrop-slot scratch textures, cached across frames and recreated
/// only when the region size changes.
pub struct BlurScratch {
    /// Full-resolution copy of the region behind the pane.
    src_size: (u32, u32),
    src: crate::gpu::Tracked<wgpu::Texture>,
    src_view: wgpu::TextureView,
    /// Downsampled ping/pong targets for the blur passes.
    scaled_size: (u32, u32),
    a_view: wgpu::TextureView,
    b_view: wgpu::TextureView,
    /// Format the textures were created in.
    format: wgpu::TextureFormat,
    /// Group 1 of the composite: the blurred texture (`a_view`) and the
    /// sampler. Depends on nothing but the textures, so it lives and dies
    /// with them.
    composite_bg: wgpu::BindGroup,
    /// The off-screen passes' bind groups, built against the arena's buffer.
    blur_bgs: Option<BlurBindGroups>,
    /// Keep the ping/pong textures alive alongside their views.
    _a: crate::gpu::Tracked<wgpu::Texture>,
    _b: crate::gpu::Tracked<wgpu::Texture>,
}

/// The bind groups of the three off-screen passes (the shrink reads `src`, the
/// horizontal blur `a` and the vertical one `b`) and what they were built against.
///
/// They bind the arena's buffer whole, with the parameters selected by dynamic
/// offset at draw time, so there is exactly one thing that can make them stale
/// besides the textures: the arena replacing its buffer. The arena only ever
/// grows, and counts every buffer it makes in `buffer_creations`, which is the
/// same record the canvas-shape record binding already trusts; capacity alone
/// would not do (a second arena, or one rebuilt at the same size, would match).
struct BlurBindGroups {
    arena_buffers: u32,
    /// The bytes of one parameter block as bound; the padded region length.
    binding_len: u64,
    down: wgpu::BindGroup,
    horizontal: wgpu::BindGroup,
    vertical: wgpu::BindGroup,
}

/// A blur job prepared between two main-pass segments: everything
/// `draw_composite` needs once the next segment's pass is open.
pub struct PreparedBackdrop {
    /// Group-1 bind group sampling the blurred scratch target.
    bind_group: wgpu::BindGroup,
    /// The composite quad's region in the frame's instance arena.
    instance: super::instance_arena::Region,
}

/// The arena regions one backdrop needs, reserved during the frame's staging
/// pass and filled while the pane is being prepared (RFC-0033 §G2).
///
/// The backdrop is the one pipeline whose data is not known before the render
/// passes open: a pane samples what is behind it, so it can only be prepared
/// once that has been rasterised. Reserving up front keeps the arena's rule
/// intact, the GPU buffer is final before the first pass, while still
/// removing the per-frame `create_buffer_init` calls.
///
/// It is also the **alignment case**: the blur parameters are a uniform, so
/// their regions are padded to the device's own
/// `min_uniform_buffer_offset_alignment` rather than to 4.
#[derive(Debug, Clone, Copy, Default)]
pub struct BackdropRegions {
    /// The composite quad's single vertex instance.
    pub instance: super::instance_arena::Region,
    /// Parameters of the pass that shrinks the region.
    pub down: super::instance_arena::Region,
    /// Blur parameters for the horizontal pass.
    pub blur_h: super::instance_arena::Region,
    /// Blur parameters for the vertical pass.
    pub blur_v: super::instance_arena::Region,
}

/// Reserves one backdrop's arena regions during the staging pass.
pub fn reserve(arena: &mut super::instance_arena::InstanceArena) -> BackdropRegions {
    BackdropRegions {
        instance: arena.reserve_vertex(std::mem::size_of::<CompositeQuad>() as u64),
        down: arena.reserve_uniform(std::mem::size_of::<BlurParams>() as u64),
        blur_h: arena.reserve_uniform(std::mem::size_of::<BlurParams>() as u64),
        blur_v: arena.reserve_uniform(std::mem::size_of::<BlurParams>() as u64),
    }
}

/// Builds a texture+sampler+uniform bind-group layout entry set shared by
/// the blur passes.
fn texture_bgl(device: &wgpu::Device, with_uniform: bool) -> wgpu::BindGroupLayout {
    let mut entries = vec![
        wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
    ];
    if with_uniform {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            // The blur parameters are addressed by dynamic offset into the
            // frame's instance arena, so the bind group names the arena's
            // buffer and not where in it a pane's parameters happened to be
            // staged. Where they sit shifts whenever anything staged before
            // them changes size; the bind group must not follow.
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: None,
            },
            count: None,
        });
    }
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ByardCore - Backdrop Texture BGL"),
        entries: &entries,
    })
}

/// Assembles an off-screen pipeline (`blur.wgsl`, its `entry_point`, fullscreen
/// triangle, no depth). Called inside [`build_pipelines`]'s validation
/// error scope, so any GPU-side failure is captured there (RFC-0001 §8).
fn blur_pipeline(
    device: &wgpu::Device,
    blur_bgl: &wgpu::BindGroupLayout,
    entry_point: &str,
    surface_format: wgpu::TextureFormat,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("ByardCore - Blur WGSL Shader"),
        source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(super::wgsl::wgsl!(
            "blur.wgsl"
        ))),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("ByardCore - Blur Pipeline Layout"),
        bind_group_layouts: &[Some(blur_bgl)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("ByardCore - Blur Render Pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(entry_point),
            targets: &[Some(wgpu::ColorTargetState {
                format: surface_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: pipeline_cache,
    })
}

/// Assembles the in-pass frosted-glass composite pipeline (`backdrop.wgsl`).
/// Called inside [`build_pipelines`]'s validation error scope (RFC-0001 §8).
fn composite_pipeline(
    device: &wgpu::Device,
    viewport_layout: &wgpu::BindGroupLayout,
    composite_bgl: &wgpu::BindGroupLayout,
    quad_layout: wgpu::VertexBufferLayout<'static>,
    surface_format: wgpu::TextureFormat,
    depth_stencil: wgpu::DepthStencilState,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("ByardCore - Backdrop WGSL Shader"),
        source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Owned(format!(
            "{}\n{}",
            crate::color::wgsl_transfer(),
            super::wgsl::wgsl!("backdrop.wgsl")
        ))),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("ByardCore - Backdrop Pipeline Layout"),
        bind_group_layouts: &[Some(viewport_layout), Some(composite_bgl)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("ByardCore - Backdrop Render Pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[quad_layout, CompositeQuad::layout()],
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
    })
}

/// Compiles both backdrop pipelines, wrapping the whole create sequence in a
/// single validation error scope (RFC-0001 §8).
///
/// # Errors
///
/// [`ByardError::PipelineCompilation`] if a shader or pipeline fails GPU-side
/// validation, never a panic, never a software fallback.
pub async fn build_pipelines(
    device: &wgpu::Device,
    viewport_layout: &wgpu::BindGroupLayout,
    quad_layout: wgpu::VertexBufferLayout<'static>,
    surface_format: wgpu::TextureFormat,
    depth_stencil: wgpu::DepthStencilState,
) -> Result<BackdropPipelines, ByardError> {
    build_pipelines_with_cache(
        device,
        viewport_layout,
        quad_layout,
        surface_format,
        depth_stencil,
        None,
    )
    .await
}

pub(crate) async fn build_pipelines_with_cache(
    device: &wgpu::Device,
    viewport_layout: &wgpu::BindGroupLayout,
    quad_layout: wgpu::VertexBufferLayout<'static>,
    surface_format: wgpu::TextureFormat,
    depth_stencil: wgpu::DepthStencilState,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> Result<BackdropPipelines, ByardError> {
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

    let blur_bgl = texture_bgl(device, true);
    let composite_bgl = texture_bgl(device, false);
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("ByardCore - Backdrop Sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });

    let down = blur_pipeline(device, &blur_bgl, "fs_down", surface_format, pipeline_cache);
    let blur = blur_pipeline(device, &blur_bgl, "fs_main", surface_format, pipeline_cache);
    let composite = composite_pipeline(
        device,
        viewport_layout,
        &composite_bgl,
        quad_layout,
        surface_format,
        depth_stencil,
        pipeline_cache,
    );

    if let Some(error) = scope.pop().await {
        return Err(ByardError::PipelineCompilation {
            pipeline: "Backdrop".to_string(),
            reason: error.to_string(),
        });
    }

    Ok(BackdropPipelines {
        down,
        blur,
        blur_bgl,
        composite,
        composite_bgl,
        sampler,
        bind_groups_created: std::sync::atomic::AtomicU32::new(0),
    })
}

/// The *base* downsample factor of a backdrop's scratch targets (RFC-0023
/// resolved questions "blur quality tiers" + "blur texture resolution"):
/// the tiers differ only in resolution, the kernel is always the same
/// separable Gaussian. `high` forces 0.75×, `low` forces the cheap 0.25×,
/// and `auto` picks 0.5× on capable GPUs (the startup probe) or 0.25× on
/// software/virtual adapters. The adaptive σ cap in [`prepare`] may deepen
/// this further for large radii.
fn base_downsample(b: &BackdropInstance, auto_capable: bool) -> f32 {
    match b.quality {
        BLUR_QUALITY_HIGH => 0.75,
        BLUR_QUALITY_LOW => 0.25,
        _ if auto_capable => 0.5,
        _ => 0.25,
    }
}

/// Creates one scratch texture of `size` in the target's format.
fn scratch_texture(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    size: (u32, u32),
    label: &str,
) -> (crate::gpu::Tracked<wgpu::Texture>, wgpu::TextureView) {
    let tex = crate::gpu::Tracked::texture(
        device,
        crate::gpu::Kind::Layers,
        &wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size.0.max(1),
                height: size.1.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        },
    );
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    (tex, view)
}

/// Ensures the scratch cache holds textures of exactly the required sizes
/// and format for `slot`, and bind groups built against them and against the
/// arena's current buffer, reusing the previous frame's when nothing changed.
/// Keyed by slot (the backdrop's pool index) so a skipped slot, a pane whose
/// region degenerated off-screen, never misaligns the others.
///
/// What each cached object depends on:
/// - textures: `src_size`, `scaled_size`, `format`;
/// - the composite bind group: the textures, plus the pipeline set's layout and
///   sampler, which are built once with the encoder and live as long as it;
/// - the blur bind groups: the textures, the arena's buffer, and the length of
///   a parameter block. Not the regions' offsets, which are dynamic.
#[allow(clippy::too_many_arguments)]
fn ensure_scratch(
    scratch: &mut ScratchCache,
    slot: usize,
    device: &wgpu::Device,
    pipes: &BackdropPipelines,
    arena: &super::instance_arena::InstanceArena,
    regions: BackdropRegions,
    format: wgpu::TextureFormat,
    src_size: (u32, u32),
    scaled_size: (u32, u32),
) {
    let stale_textures = scratch.get(&slot).is_none_or(|s| {
        s.src_size != src_size || s.scaled_size != scaled_size || s.format != format
    });
    if stale_textures {
        let (src, src_view) = scratch_texture(device, format, src_size, "ByardCore - Backdrop Src");
        let (a, a_view) = scratch_texture(device, format, scaled_size, "ByardCore - Backdrop A");
        let (b, b_view) = scratch_texture(device, format, scaled_size, "ByardCore - Backdrop B");
        let composite_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ByardCore - Backdrop Composite BG"),
            layout: &pipes.composite_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&a_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&pipes.sampler),
                },
            ],
        });
        pipes.count_bind_group();
        scratch.insert(
            slot,
            BlurScratch {
                src_size,
                src,
                src_view,
                scaled_size,
                a_view,
                b_view,
                format,
                composite_bg,
                blur_bgs: None,
                _a: a,
                _b: b,
            },
        );
    }

    let s = scratch
        .get_mut(&slot)
        .expect("the scratch slot was just inserted");
    let binding_len = regions.blur_h.len;
    let stale_bgs = s.blur_bgs.as_ref().is_none_or(|bgs| {
        bgs.arena_buffers != arena.buffer_creations() || bgs.binding_len != binding_len
    });
    if stale_bgs {
        s.blur_bgs = Some(BlurBindGroups {
            arena_buffers: arena.buffer_creations(),
            binding_len,
            down: create_blur_bind_group(device, arena, binding_len, pipes, &s.src_view),
            horizontal: create_blur_bind_group(device, arena, binding_len, pipes, &s.a_view),
            vertical: create_blur_bind_group(device, arena, binding_len, pipes, &s.b_view),
        });
        pipes.count_bind_group();
        pipes.count_bind_group();
        pipes.count_bind_group();
    }
}

/// A blur pass's group 0: `src`, the sampler, and the arena's buffer bound
/// `binding_len` bytes at a time, positioned per draw by dynamic offset.
fn create_blur_bind_group(
    device: &wgpu::Device,
    arena: &super::instance_arena::InstanceArena,
    binding_len: u64,
    pipes: &BackdropPipelines,
    src: &wgpu::TextureView,
) -> wgpu::BindGroup {
    let uniform = wgpu::BufferBinding {
        buffer: arena.buffer(),
        offset: 0,
        size: std::num::NonZeroU64::new(binding_len),
    };
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ByardCore - Blur Pass BG"),
        layout: &pipes.blur_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(src),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&pipes.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Buffer(uniform),
            },
        ],
    })
}

/// A region's offset as the `u32` a dynamic offset is. The arena would have to
/// reach 4 GiB first; it grows by doubling from 64 KiB to the size of the UI.
fn dynamic_offset(region: super::instance_arena::Region) -> u32 {
    u32::try_from(region.offset).expect("the instance arena stays below 4 GiB")
}

/// One off-screen blur pass: fullscreen triangle from the bind group's source
/// texture into `dst`, with its parameters at `region` of the arena.
#[allow(clippy::too_many_arguments)]
fn blur_pass(
    encoder: &mut wgpu::CommandEncoder,
    queue: &wgpu::Queue,
    arena: &super::instance_arena::InstanceArena,
    region: super::instance_arena::Region,
    pipeline: &wgpu::RenderPipeline,
    bind: &wgpu::BindGroup,
    dst: &wgpu::TextureView,
    params: BlurParams,
    label: &str,
) {
    arena.write_region(queue, region, bytemuck::bytes_of(&params));
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: dst,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    // The blur pass binds its own group 0 (the source texture and sampler),
    // not the shared viewport group, so it takes no clip offset.
    pass.set_bind_group(0, bind, &[dynamic_offset(region)]);
    pass.draw(0..3, 0..1);
}

/// The physical-pixel copy region behind a pane: the **on-screen** AABB of
/// its rect, mapped through its paint transform, which is also where any
/// enclosing scroll displacement lives (RFC-0005), plus the ±2.5σ kernel
/// halo, clamped to the target. The composite shader maps each fragment's
/// framebuffer position into this region, so the two must agree on where
/// the pane actually is, not where layout placed it. `None` when the region
/// degenerates to zero pixels (a fully off-screen pane).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn sample_region(
    b: &BackdropInstance,
    scale: f32,
    phys: (u32, u32),
    halo_phys: f32,
) -> Option<(u32, u32, u32, u32)> {
    let corners = [
        [b.rect[0], b.rect[1]],
        [b.rect[0] + b.rect[2], b.rect[1]],
        [b.rect[0], b.rect[1] + b.rect[3]],
        [b.rect[0] + b.rect[2], b.rect[1] + b.rect[3]],
    ]
    .map(|p| b.transform.apply_point(p));
    let min_x = corners.iter().map(|p| p[0]).fold(f32::INFINITY, f32::min);
    let min_y = corners.iter().map(|p| p[1]).fold(f32::INFINITY, f32::min);
    let max_x = corners
        .iter()
        .map(|p| p[0])
        .fold(f32::NEG_INFINITY, f32::max);
    let max_y = corners
        .iter()
        .map(|p| p[1])
        .fold(f32::NEG_INFINITY, f32::max);
    let x0 = ((min_x * scale) - halo_phys).floor().max(0.0) as u32;
    let y0 = ((min_y * scale) - halo_phys).floor().max(0.0) as u32;
    let x1 = (((max_x * scale) + halo_phys).ceil() as u32).min(phys.0);
    let y1 = (((max_y * scale) + halo_phys).ceil() as u32).min(phys.1);
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
}

/// `region`, out to lines of a grid of [`GRID`] pixels on the target, and no
/// further than the target.
///
/// A pane that grows, like a button that becomes a dialog, has another region
/// every frame. On the grid it has the same one for many of them, so its
/// textures and bind groups are made once and not once a frame, and the shrunk
/// picture is always of the same pixels, so what is behind does not swim in it.
/// One that moves has a cell to spare, so it is as many cells wherever it starts, and
/// by the far edge of the target it is moved back and not cut.
fn on_grid(region: (u32, u32, u32, u32), phys: (u32, u32)) -> (u32, u32, u32, u32) {
    let (x0, y0, x1, y1) = region;
    let cells = |from: u32, to: u32, most: u32| {
        let length = ((to - from).next_multiple_of(GRID) + GRID).min(most);
        let start = (from - from % GRID).min(most - length);
        (start, start + length)
    };
    let (left, right) = cells(x0, x1, phys.0);
    let (top, bottom) = cells(y0, y1, phys.1);
    (left, top, right, bottom)
}

/// The three off-screen passes of one pane: shrinks the copied region into `a` by
/// `ds`, blurs it along x into `b` and along y back into `a`, by `sigma` of its
/// texels.
#[allow(clippy::too_many_arguments, clippy::cast_precision_loss)]
fn blur_region(
    encoder: &mut wgpu::CommandEncoder,
    queue: &wgpu::Queue,
    arena: &super::instance_arena::InstanceArena,
    regions: BackdropRegions,
    pipes: &BackdropPipelines,
    s: &BlurScratch,
    ds: f32,
    sigma: f32,
) {
    let bgs = s
        .blur_bgs
        .as_ref()
        .expect("ensure_scratch always leaves the blur bind groups built");
    let params = BlurParams {
        texel: [1.0 / s.scaled_size.0 as f32, 1.0 / s.scaled_size.1 as f32],
        dir: [0.0, 0.0],
        sigma,
        reads: (0.5 / ds).ceil(),
        _pad: [0.0; 2],
    };
    blur_pass(
        encoder,
        queue,
        arena,
        regions.down,
        &pipes.down,
        &bgs.down,
        &s.a_view,
        params,
        "ByardCore - Backdrop Shrink",
    );
    blur_pass(
        encoder,
        queue,
        arena,
        regions.blur_h,
        &pipes.blur,
        &bgs.horizontal,
        &s.b_view,
        BlurParams {
            dir: [1.0, 0.0],
            ..params
        },
        "ByardCore - Backdrop Blur H",
    );
    blur_pass(
        encoder,
        queue,
        arena,
        regions.blur_v,
        &pipes.blur,
        &bgs.vertical,
        &s.a_view,
        BlurParams {
            dir: [0.0, 1.0],
            ..params
        },
        "ByardCore - Backdrop Blur V",
    );
}

/// Records the whole between-segments blur job for one backdrop: region
/// copy out of `persistent`, the tier's blur pass(es) into the slot's
/// scratch targets, and returns the [`PreparedBackdrop`] the resumed main
/// pass composites with. `None` when the region degenerates to zero pixels
/// (a fully off-screen pane).
#[allow(
    clippy::too_many_arguments,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::missing_panics_doc
)]
pub fn prepare(
    encoder: &mut wgpu::CommandEncoder,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    arena: &super::instance_arena::InstanceArena,
    regions: BackdropRegions,
    pipes: &BackdropPipelines,
    scratch: &mut ScratchCache,
    slot: usize,
    persistent: &wgpu::Texture,
    b: &BackdropInstance,
    scale: f32,
    phys: (u32, u32),
    format: wgpu::TextureFormat,
    auto_capable: bool,
) -> Option<PreparedBackdrop> {
    // The `blur` prop is the Gaussian σ (the CSS `backdrop-filter: blur(N)`
    // convention the RFC cites); the kernel samples ±2.5σ around each pixel.
    let sigma_phys = (b.blur * scale).max(0.0);
    let region = sample_region(b, scale, phys, 2.5 * sigma_phys)?;
    let (x0, y0, x1, y1) = on_grid(region, phys);
    let src_size = (x1 - x0, y1 - y0);

    // Halve the tier's base factor until σ, in texels of the shrunk picture,
    // is one the kernel covers with no gap. By halves, so that a `blur` that
    // moves keeps one resolution for most of its way.
    let mut ds = base_downsample(b, auto_capable);
    while sigma_phys * ds > SIGMA_CAP && ds > SMALLEST {
        ds *= 0.5;
    }
    let ds = ds.max(SMALLEST);
    let sigma_scaled = (sigma_phys * ds).min(SIGMA_CAP);
    let scaled_size = (
        ((src_size.0 as f32) * ds).ceil().max(1.0) as u32,
        ((src_size.1 as f32) * ds).ceil().max(1.0) as u32,
    );
    ensure_scratch(
        scratch,
        slot,
        device,
        pipes,
        arena,
        regions,
        format,
        src_size,
        scaled_size,
    );
    let s = &scratch[&slot];

    // 1. Copy the region behind the pane.
    encoder.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo {
            texture: persistent,
            mip_level: 0,
            origin: wgpu::Origin3d { x: x0, y: y0, z: 0 },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyTextureInfo {
            texture: &s.src,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::Extent3d {
            width: src_size.0,
            height: src_size.1,
            depth_or_array_layers: 1,
        },
    );

    // 2. Blur it into `a`.
    blur_region(encoder, queue, arena, regions, pipes, s, ds, sigma_scaled);

    // 3. Everything the resumed main pass needs to composite.
    Some(composite_resources(
        queue,
        arena,
        regions,
        s.composite_bg.clone(),
        b,
        (x0, y0, x1, y1),
    ))
}

/// Builds the bind group and single-instance quad the resumed main pass
/// composites with, the hand-off half of [`prepare`].
#[allow(clippy::cast_precision_loss)]
fn composite_resources(
    queue: &wgpu::Queue,
    arena: &super::instance_arena::InstanceArena,
    regions: BackdropRegions,
    bind_group: wgpu::BindGroup,
    b: &BackdropInstance,
    (x0, y0, x1, y1): (u32, u32, u32, u32),
) -> PreparedBackdrop {
    let quad = CompositeQuad {
        rect: b.rect,
        radii: b.radii,
        tint: b.tint,
        params: [b.saturation, b.opacity, b.depth, b.smooth],
        region: [
            x0 as f32,
            y0 as f32,
            1.0 / (x1 - x0) as f32,
            1.0 / (y1 - y0) as f32,
        ],
        t_translate: b.transform.translate,
        t_scale: b.transform.scale,
        t_rotate: b.transform.rotate,
        t_origin: b.transform.origin,
    };
    arena.write_region(queue, regions.instance, bytemuck::bytes_of(&quad));
    PreparedBackdrop {
        bind_group,
        instance: regions.instance,
    }
}

/// Draws one prepared backdrop composite inside the (resumed) main UI pass,
/// scissored to its content clip (RFC-0005).
#[allow(clippy::too_many_arguments)]
pub fn draw_composite(
    render_pass: &mut wgpu::RenderPass<'_>,
    arena: &super::instance_arena::InstanceArena,
    pipes: &BackdropPipelines,
    viewport_bind_group: &wgpu::BindGroup,
    quad_buffer: &wgpu::Buffer,
    prepared: &PreparedBackdrop,
    clip: Option<u16>,
    ctx: super::ClipCtx<'_>,
) {
    render_pass.set_pipeline(&pipes.composite);
    render_pass.set_bind_group(0, viewport_bind_group, &[super::clip_offset(None)]);
    render_pass.set_bind_group(1, &prepared.bind_group, &[]);
    render_pass.set_vertex_buffer(0, quad_buffer.slice(..));
    render_pass.set_vertex_buffer(1, arena.slice(prepared.instance));
    super::for_each_clip_run(render_pass, 1, &[clip], ctx, |p, s, e| {
        p.draw(0..4, s..e);
    });
}

#[cfg(test)]
mod grid_tests {
    use super::{GRID, on_grid};

    #[test]
    fn a_pane_that_grows_or_moves_keeps_its_size_until_the_next_line_of_the_grid() {
        let phys = (1000, 700);
        let small = on_grid((70, 70, 180, 180), phys);
        assert_eq!(small, (GRID, GRID, 4 * GRID, 4 * GRID));
        assert_eq!(on_grid((66, 65, 190, 191), phys), small);
        for x in 0..=890 {
            let (left, _, right, _) = on_grid((x, 70, x + 110, 180), phys);
            assert!(left <= x && right >= x + 110, "{left} to {right} at {x}");
            assert_eq!(right - left, 3 * GRID);
        }
        // It holds what it was asked for, and stays on the target.
        assert_eq!(on_grid((0, 0, 990, 690), phys), (0, 0, 1000, 700));
    }
}
