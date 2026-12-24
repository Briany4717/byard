//! `VectorMSDF` render pipeline (RFC-0009 §1, the fifth pipeline).
//!
//! Samples a multi-channel signed-distance-field (MSDF) **array-texture** atlas
//! to draw crisp monochrome glyphs at any scale. The dev (JIT) and release
//! (AOT-baked) paths produce the same [`VectorInstance`] shape, so this
//! one pipeline serves both modes.
//!
//! Two byard corrections to the RFC draft are realised here and in the WGSL:
//!   - §2-D: no `discard`; premultiplied-alpha output (TBDR-friendly).
//!   - §2-E: anti-aliasing from the baked `px_range` and the UV derivative.
//!
//! Atlas uploads cross `frame.rs` as data ([`AtlasUpload`]) and are applied
//! **only** on the render thread via [`VectorAtlas::apply_uploads`]; a
//! background worker never touches the `wgpu::Queue`.

use std::collections::HashSet;

use crate::ByardError;
use crate::frame::{AtlasUpload, VectorInstance};

/// Edge length, in texels, of the square its cells are addressed in. 2048² holds
/// 4,096 icons a layer; the texture itself is as large as those shown need.
pub const ATLAS_SIZE: u32 = 2048;

/// Array-layer count the dev atlas is created with (and, until the allocator
/// can grow layers, its hard cap, the JIT allocator must not exceed it).
///
/// **Must be ≥ 2.** The shader samples this atlas as a `texture_2d_array` (a
/// `D2Array` view). On the GL backend, wgpu-hal maps a `D2` texture created with
/// a *single* array layer to `GL_TEXTURE_2D`, not `GL_TEXTURE_2D_ARRAY`; binding
/// that to a `sampler2DArray` then samples all-zero, every glyph reads as
/// "fully outside" the field and paints nothing (`alpha 0`). Metal and DX12
/// reinterpret a 1-layer texture as an array freely, which is why a 1-layer
/// atlas only ever broke on Linux/GL (the Ubuntu CI, which has no Vulkan ICD and
/// falls back to Mesa GL). Two layers is the minimum that forces a real array
/// texture on every backend.
pub const ATLAS_LAYERS: u32 = 2;

// Compile-time guard for the invariant the doc comment above depends on: a
// single-layer atlas is a `GL_TEXTURE_2D` on the GL backend, which the shader's
// `sampler2DArray` binding samples as all-zero (invisible glyphs on Linux/GL).
// Never drop below two without also changing the texture-array binding.
const _: () = assert!(
    ATLAS_LAYERS >= 2,
    "the MSDF atlas must be a true array texture for the GL backend"
);

/// Vertex buffer layout for [`VectorInstance`] (locations 1..=5; the static quad
/// occupies location 0). Matches `vector_msdf.wgsl`'s `InstanceInput`.
#[must_use]
pub fn instance_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRS: &[wgpu::VertexAttribute] = &wgpu::vertex_attr_array![
        1 => Float32x4, // atlas_uv
        2 => Float32x4, // screen_rect
        3 => Float32x4, // color
        4 => Float32,   // px_range
        5 => Uint32,    // atlas_layer
        6 => Float32,   // depth (RFC-0011 cross-pass paint order)
    ];
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<VectorInstance>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: ATTRS,
    }
}

/// The MSDF atlas bind group layout (group 1): an array texture + linear sampler.
#[must_use]
pub fn bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ByardCore - VectorMSDF Atlas Bind Group Layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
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
        ],
    })
}

/// The linear-filtering sampler, the whole point of an MSDF: hardware
/// interpolates the field, keeping edges crisp under magnification.
#[must_use]
pub fn sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("ByardCore - VectorMSDF Sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        ..Default::default()
    })
}

/// A cell's pixels and where they are in the texture, kept to write them again
/// when the texture changes size.
struct StoredCell {
    /// Physical coordinates `(x, y, layer)` in the current GPU texture.
    phys: (u32, u32, u32),
    width: u32,
    height: u32,
    bytes: Vec<u8>,
}

/// The edge length, in texels, of an atlas with no icon in it.
const MIN_SIZE: u32 = 64;

/// The MSDF atlas: an RGBA8 array texture plus its sampling bind group. Glyph
/// fields land in cells via [`apply_uploads`](Self::apply_uploads).
///
/// The texture is as large as the icons a program has shown need, and not the
/// `logical_size` its cells are addressed in: that one takes 32 MB, and most
/// programs show a few dozen icons, or none. Until it is that large its cells
/// are packed in a grid, and [`remap_instance`](Self::remap_instance) says
/// where each one is.
pub struct VectorAtlas {
    texture: crate::gpu::Tracked<wgpu::Texture>,
    /// The group-1 bind group (atlas view + sampler), rebuilt when the texture
    /// grows or shrinks.
    bind_group: wgpu::BindGroup,
    /// Logical edge length (`2048`) that upstream `AtlasUpload`s and
    /// `VectorInstance` UVs address.
    logical_size: u32,
    /// Current physical texture edge length (`<= logical_size`).
    physical_size: u32,
    layers: u32,
    /// The edge of a square of the packed grid: its largest cell's.
    stride: u32,
    /// How many squares of the grid are taken, along the rows and then the
    /// layers.
    taken: u32,
    /// Uploaded cells keyed by logical `(x, y, layer)` origin.
    cells: rustc_hash::FxHashMap<(u32, u32, u32), StoredCell>,
}

/// What an atlas makes a texture and its bind group with.
#[derive(Clone, Copy)]
pub struct AtlasGpu<'a> {
    /// The device the texture is made on.
    pub device: &'a wgpu::Device,
    /// The queue its cells are written through.
    pub queue: &'a wgpu::Queue,
    /// The layout of [`bind_group_layout`].
    pub layout: &'a wgpu::BindGroupLayout,
    /// The sampler of [`sampler`].
    pub sampler: &'a wgpu::Sampler,
}

/// Where the `index`th square of a grid of `stride` is, in a texture of `size`
/// with `layers`. `None` past the last one.
fn square(index: u32, size: u32, stride: u32, layers: u32) -> Option<(u32, u32, u32)> {
    let per_row = size / stride.max(1);
    let layer = index.checked_div(per_row * per_row)?;
    let rest = index % (per_row * per_row);
    (layer < layers).then_some((rest % per_row * stride, rest / per_row * stride, layer))
}

impl VectorAtlas {
    /// Creates an empty atlas whose cells are addressed in `size × size` texels
    /// and `layers` array layers.
    #[must_use]
    pub fn new(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        size: u32,
        layers: u32,
    ) -> Self {
        let layers = layers.max(1);
        let physical_size = MIN_SIZE.min(size);
        let texture = Self::create_texture(device, physical_size, layers);
        let bind_group = Self::make_bind_group(device, layout, sampler, &texture);
        Self {
            texture,
            bind_group,
            logical_size: size,
            physical_size,
            layers,
            stride: 1,
            taken: 0,
            cells: rustc_hash::FxHashMap::default(),
        }
    }

    fn create_texture(
        device: &wgpu::Device,
        size: u32,
        layers: u32,
    ) -> crate::gpu::Tracked<wgpu::Texture> {
        crate::gpu::Tracked::texture(
            device,
            crate::gpu::Kind::VectorAtlas,
            &wgpu::TextureDescriptor {
                label: Some("ByardCore - VectorMSDF Atlas"),
                size: wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: layers,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
        )
    }

    fn make_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        texture: &wgpu::Texture,
    ) -> wgpu::BindGroup {
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("ByardCore - VectorMSDF Atlas View"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ByardCore - VectorMSDF Atlas Bind Group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    /// The group-1 bind group for the draw call.
    #[must_use]
    pub fn bind_group(&self) -> &wgpu::BindGroup {
        &self.bind_group
    }

    /// The number of array layers in the atlas.
    #[must_use]
    pub fn layers(&self) -> u32 {
        self.layers
    }

    /// Current physical edge length in texels.
    #[must_use]
    pub const fn physical_size(&self) -> u32 {
        self.physical_size
    }

    /// Whether the texture is smaller than the size its cells are addressed in,
    /// so instances need [`remap_instance`](Self::remap_instance) when they are
    /// staged.
    #[must_use]
    pub const fn is_packed(&self) -> bool {
        self.physical_size < self.logical_size
    }

    /// Remaps a [`VectorInstance`] from logical atlas coordinates to where its
    /// cell is while the atlas [`is_packed`](Self::is_packed). One whose cell
    /// has not arrived draws nothing, as it does in an atlas that is not.
    #[must_use]
    pub fn remap_instance(&self, mut inst: VectorInstance) -> VectorInstance {
        if !self.is_packed() {
            return inst;
        }
        let Some((at, cell)) = self.cell_of(inst.atlas_uv_rect, inst.atlas_layer) else {
            inst.color = [0.0; 4];
            return inst;
        };
        #[allow(clippy::cast_precision_loss)]
        let moved = |uv: f32, from: u32, to: u32| {
            (uv * self.logical_size as f32 - from as f32 + to as f32) / self.physical_size as f32
        };
        let [left, top, right, bottom] = inst.atlas_uv_rect;
        inst.atlas_uv_rect = [
            moved(left, at.0, cell.phys.0),
            moved(top, at.1, cell.phys.1),
            moved(right, at.0, cell.phys.0),
            moved(bottom, at.1, cell.phys.1),
        ];
        inst.atlas_layer = cell.phys.2;
        inst
    }

    /// The cell `uv` is in, and where that is addressed. An icon draws the whole
    /// of its cell, so it is found by where it starts; anything else is looked
    /// for among them all.
    fn cell_of(&self, uv: [f32; 4], layer: u32) -> Option<((u32, u32, u32), &StoredCell)> {
        let key = self.logical_key(uv, layer);
        if let Some(cell) = self.cells.get(&key) {
            return Some((key, cell));
        }
        let inside = |at: u32, from: u32, len: u32| at >= from && at < from + len;
        self.cells
            .iter()
            .find(|((x, y, l), cell)| {
                *l == layer && inside(key.0, *x, cell.width) && inside(key.1, *y, cell.height)
            })
            .map(|(at, cell)| (*at, cell))
    }

    fn logical_key(&self, uv: [f32; 4], layer: u32) -> (u32, u32, u32) {
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let lx = (uv[0] * self.logical_size as f32).round().max(0.0) as u32;
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let ly = (uv[1] * self.logical_size as f32).round().max(0.0) as u32;
        (lx, ly, layer)
    }

    /// Applies pending MSDF-field uploads to the atlas (RFC-0009 §2-C).
    /// **Render thread only**, this is the single place a `Queue::write_texture`
    /// for the atlas is issued. Out-of-bounds uploads are skipped defensively.
    /// Returns the `id` of every upload actually applied, so the caller can
    /// acknowledge them back to whoever is resending unconfirmed uploads.
    #[must_use]
    pub fn apply_uploads(&mut self, gpu: AtlasGpu<'_>, uploads: &[AtlasUpload]) -> Vec<u64> {
        let mut applied = Vec::with_capacity(uploads.len());
        self.reserve(gpu, uploads);
        for up in uploads {
            if up.layer >= self.layers || up.width == 0 || up.height == 0 {
                crate::tell!(
                    "vector: dropping out-of-bounds atlas upload (layer {} of {}, {}x{})",
                    up.layer,
                    self.layers,
                    up.width,
                    up.height
                );
                continue;
            }
            let expected = (up.width as usize) * (up.height as usize) * 4;
            if up.bytes.len() < expected {
                crate::tell!(
                    "vector: dropping undersized atlas upload ({} bytes, expected {expected})",
                    up.bytes.len()
                );
                continue;
            }
            let key = (up.x, up.y, up.layer);
            let phys = if !self.is_packed() {
                key
            } else if let Some(there) = self.cells.get(&key).filter(|c| c.holds(up)) {
                there.phys
            } else if let Some(free) =
                square(self.taken, self.physical_size, self.stride, self.layers)
            {
                self.taken += 1;
                free
            } else {
                // `reserve` left a square for each of them.
                self.place(gpu, self.logical_size);
                key
            };
            let bytes = up.bytes[..expected].to_vec();
            Self::write_cell(&self.texture, gpu.queue, phys, up.width, up.height, &bytes);
            self.cells.insert(
                key,
                StoredCell {
                    phys,
                    width: up.width,
                    height: up.height,
                    bytes,
                },
            );
            applied.push(up.id);
        }
        applied
    }

    /// Makes the texture as large as `uploads` need, once for all of them.
    fn reserve(&mut self, gpu: AtlasGpu<'_>, uploads: &[AtlasUpload]) {
        if !self.is_packed() {
            return;
        }
        let (mut new, mut stride) = (0_u32, self.stride);
        for up in uploads {
            if up.layer >= self.layers || up.width == 0 || up.height == 0 {
                continue;
            }
            let there = self.cells.get(&(up.x, up.y, up.layer));
            if !there.is_some_and(|c| c.holds(up)) {
                new += 1;
                stride = stride.max(up.width).max(up.height);
            }
        }
        if new == 0 {
            return;
        }
        let last = self.taken + new - 1;
        if stride > self.stride || square(last, self.physical_size, stride, self.layers).is_none() {
            self.stride = stride;
            let held = u32::try_from(self.cells.len()).unwrap_or(u32::MAX);
            self.place(gpu, self.size_for(held.saturating_add(new)));
        }
    }

    /// The smallest texture with a square for each of `count` cells: a power of
    /// two, so it grows a few times at most.
    fn size_for(&self, count: u32) -> u32 {
        let mut size = MIN_SIZE;
        while size < self.logical_size
            && count > 0
            && square(count - 1, size, self.stride, self.layers).is_none()
        {
            size *= 2;
        }
        size.min(self.logical_size)
    }

    /// Makes the texture anew at `size` and writes every cell in it: packed, or
    /// each where it is addressed when it is the logical size.
    fn place(&mut self, gpu: AtlasGpu<'_>, size: u32) {
        let texture = Self::create_texture(gpu.device, size, self.layers);
        self.bind_group = Self::make_bind_group(gpu.device, gpu.layout, gpu.sampler, &texture);
        self.physical_size = size;
        self.taken = 0;
        for (&key, cell) in &mut self.cells {
            cell.phys = key;
            if size < self.logical_size
                && let Some(free) = square(self.taken, size, self.stride, self.layers)
            {
                cell.phys = free;
                self.taken += 1;
            }
            Self::write_cell(
                &texture,
                gpu.queue,
                cell.phys,
                cell.width,
                cell.height,
                &cell.bytes,
            );
        }
        self.texture = texture;
    }

    fn write_cell(
        texture: &wgpu::Texture,
        queue: &wgpu::Queue,
        (x, y, layer): (u32, u32, u32),
        width: u32,
        height: u32,
        bytes: &[u8],
    ) {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: layer },
                aspect: wgpu::TextureAspect::All,
            },
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Makes the texture the smallest that holds the cells `working_set` draws
    /// (RFC-0072 §4). The others are dropped.
    pub fn rebuild_to_working_set(&mut self, gpu: AtlasGpu<'_>, working_set: &[VectorInstance]) {
        let live: HashSet<(u32, u32, u32)> = working_set
            .iter()
            .filter_map(|inst| self.cell_of(inst.atlas_uv_rect, inst.atlas_layer))
            .map(|(at, _)| at)
            .collect();
        let before = self.cells.len();
        self.cells.retain(|k, _| live.contains(k));
        self.cells.shrink_to_fit();
        self.stride = self
            .cells
            .values()
            .map(|c| c.width.max(c.height))
            .max()
            .unwrap_or(1)
            .max(1);
        let size = self.size_for(u32::try_from(self.cells.len()).unwrap_or(u32::MAX));
        if size < self.physical_size || (self.is_packed() && self.cells.len() < before) {
            self.place(gpu, size);
        }
    }
}

impl StoredCell {
    /// Whether `up` fits where this cell is.
    fn holds(&self, up: &AtlasUpload) -> bool {
        self.width >= up.width && self.height >= up.height
    }
}

/// Compiles the WGSL shader and assembles the `VectorMSDF` pipeline inside a
/// single validation error scope (RFC-0001 §8).
///
/// # Errors
///
/// [`ByardError::PipelineCompilation`] (`pipeline: "VectorMSDF"`) on GPU-side
/// validation failure, never a panic.
pub async fn build_pipeline(
    device: &wgpu::Device,
    viewport_layout: &wgpu::BindGroupLayout,
    atlas_layout: &wgpu::BindGroupLayout,
    quad_layout: wgpu::VertexBufferLayout<'static>,
    surface_format: wgpu::TextureFormat,
) -> Result<wgpu::RenderPipeline, ByardError> {
    build_pipeline_with_cache(
        device,
        viewport_layout,
        atlas_layout,
        quad_layout,
        surface_format,
        None,
    )
    .await
}

pub(crate) async fn build_pipeline_with_cache(
    device: &wgpu::Device,
    viewport_layout: &wgpu::BindGroupLayout,
    atlas_layout: &wgpu::BindGroupLayout,
    quad_layout: wgpu::VertexBufferLayout<'static>,
    surface_format: wgpu::TextureFormat,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> Result<wgpu::RenderPipeline, ByardError> {
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("ByardCore - VectorMSDF Pipeline Layout"),
        bind_group_layouts: &[Some(viewport_layout), Some(atlas_layout)],
        immediate_size: 0,
    });

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("ByardCore - VectorMSDF WGSL Shader"),
        source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Owned(format!(
            "{}
{}",
            super::clip_block(),
            super::wgsl::wgsl!("vector_msdf.wgsl")
        ))),
    });

    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("ByardCore - VectorMSDF Render Pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[quad_layout, instance_layout()],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: surface_format,
                // §2-D: premultiplied-alpha output blends correctly with
                // standard "over"; `PREMULTIPLIED_ALPHA_BLENDING` expects
                // already-multiplied rgb, which `fs_main` produces.
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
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
        // Shares the pass's draw-order depth buffer with the other pipelines
        // (RFC-0011 cross-pass paint order), required for pipeline/pass
        // compatibility even where a caller doesn't care about ordering.
        depth_stencil: Some(crate::encoder::draw_depth_stencil()),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: pipeline_cache,
    });

    if let Some(error) = scope.pop().await {
        return Err(ByardError::PipelineCompilation {
            pipeline: "VectorMSDF".to_string(),
            reason: error.to_string(),
        });
    }

    Ok(pipeline)
}

/// Draws every [`VectorInstance`], batched against the atlas bind group. Group 0
/// (viewport) must already be bound by the caller. A no-op on an empty list, so
/// the render path is unchanged when no vector glyphs are present.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    render_pass: &mut wgpu::RenderPass<'_>,
    arena: &super::instance_arena::InstanceArena,
    region: super::instance_arena::Region,
    pipeline: &wgpu::RenderPipeline,
    viewport_bind_group: &wgpu::BindGroup,
    quad_buffer: &wgpu::Buffer,
    atlas: &VectorAtlas,
    count: usize,
    clip_slice: &[Option<u16>],
    ctx: super::ClipCtx<'_>,
) {
    if region.is_empty() {
        return;
    }
    render_pass.set_pipeline(pipeline);
    render_pass.set_bind_group(0, viewport_bind_group, &[super::clip_offset(None)]);
    render_pass.set_bind_group(1, atlas.bind_group(), &[]);
    render_pass.set_vertex_buffer(0, quad_buffer.slice(..));
    render_pass.set_vertex_buffer(1, arena.slice(region));
    // Content-clip runs (RFC-0005): an icon scrolled out of its viewport is
    // scissored away (a zero-area run is skipped entirely).
    super::for_each_clip_run(render_pass, count, clip_slice, ctx, |p, s, e| {
        p.draw(0..4, s..e);
    });
}

/// Median of three channels, the MSDF reconstruction of the true signed
/// distance (Chlumský 2015). The CPU twin of the WGSL `median3`, used by
/// generator/packer tests to verify field correctness without a GPU.
#[must_use]
pub fn median3(r: f32, g: f32, b: f32) -> f32 {
    (r.min(g)).max((r.max(g)).min(b))
}

/// Screen-pixel coverage width from the baked distance range and the screen-space
/// UV derivative (RFC-0009 §2-E). The CPU twin of the WGSL computation, exposed
/// for unit testing the anti-aliasing math. `uv_fwidth` is the per-axis
/// `fwidth(uv)`; `atlas_dims` is the atlas size in texels.
#[must_use]
pub fn screen_px_range(px_range: f32, uv_fwidth: [f32; 2], atlas_dims: [f32; 2]) -> f32 {
    let unit_range = [px_range / atlas_dims[0], px_range / atlas_dims[1]];
    let screen_tex_size = [1.0 / uv_fwidth[0], 1.0 / uv_fwidth[1]];
    let dot = unit_range[0] * screen_tex_size[0] + unit_range[1] * screen_tex_size[1];
    (0.5 * dot).max(1.0)
}

/// The registered `VectorMSDF` pipeline (RFC-0039).
pub struct VectorMsdfPipeline {
    pipeline: wgpu::RenderPipeline,
}

impl VectorMsdfPipeline {
    /// Wraps a built pipeline for registration.
    #[must_use]
    pub const fn new(pipeline: wgpu::RenderPipeline) -> Self {
        Self { pipeline }
    }
}

impl super::pipeline::RenderPipeline for VectorMsdfPipeline {
    const NAME: &'static str = "vector_msdf";
    type Instance = crate::frame::VectorInstance;

    fn vertex_layout() -> wgpu::VertexBufferLayout<'static> {
        instance_layout()
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &super::pipeline::SegmentDraw<'_>) {
        let range = &cx.ranges.vector;
        draw(
            pass,
            cx.arena,
            cx.staged.vector,
            &self.pipeline,
            cx.viewport_bind_group,
            cx.quad_buffer,
            cx.vector_atlas,
            range.len(),
            super::sub_slice(cx.clips.vector, range),
            cx.clip_ctx,
        );
    }

    fn draw_batch(&self, pass: &mut wgpu::RenderPass<'_>, cx: &super::pipeline::BatchDraw<'_>) {
        if cx.instances.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, cx.viewport_bind_group, &[super::clip_offset(None)]);
        pass.set_bind_group(1, cx.vector_atlas.bind_group(), &[]);
        pass.set_vertex_buffer(0, cx.quad_buffer.slice(..));
        pass.set_vertex_buffer(1, cx.arena.slice(cx.instances));
        pass.draw(0..4, 0..cx.count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median3_matches_the_middle_value() {
        assert!((median3(0.1, 0.9, 0.5) - 0.5).abs() < 1e-6);
        assert!((median3(0.9, 0.5, 0.1) - 0.5).abs() < 1e-6);
        assert!((median3(0.5, 0.5, 0.5) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn screen_px_range_is_floored_at_one() {
        // Extremely large texels per screen pixel (tiny derivative) → big range,
        // but a degenerate case must never fall below 1 (avoids div-by-zero AA).
        let big = screen_px_range(4.0, [0.0001, 0.0001], [2048.0, 2048.0]);
        assert!(big >= 1.0);
        // A glyph drawn near 1:1 still clamps to at least one pixel of softness.
        let small = screen_px_range(4.0, [1.0, 1.0], [2048.0, 2048.0]);
        assert!((small - 1.0).abs() < 1e-6);
    }

    /// A 32 texel cell at column `cx` and row `cy` of `layer`, and an instance
    /// that draws it.
    fn icon(id: u64, (cx, cy): (u32, u32), layer: u32) -> (AtlasUpload, VectorInstance) {
        let (x, y) = (cx * 32, cy * 32);
        let upload = AtlasUpload {
            id,
            layer,
            x,
            y,
            width: 32,
            height: 32,
            bytes: vec![200; 32 * 32 * 4],
        };
        #[allow(clippy::cast_precision_loss)]
        let at = |texels: u32| texels as f32 / ATLAS_SIZE as f32;
        let instance = VectorInstance::new(
            crate::frame::Rect::new(0.0, 0.0, 24.0, 24.0),
            crate::frame::Rect::new(at(x), at(y), at(32), at(32)),
            [1.0; 4],
            4.0,
            layer,
        );
        (upload, instance)
    }

    /// The texels of the texture `inst` samples, as `(x, y, layer)`.
    fn texels(atlas: &VectorAtlas, inst: VectorInstance) -> (u32, u32, u32) {
        let drawn = atlas.remap_instance(inst);
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let [x, y, right, bottom] = drawn
            .atlas_uv_rect
            .map(|uv| (uv * atlas.physical_size() as f32).round() as u32);
        assert_eq!((right - x, bottom - y), (32, 32));
        assert!(right <= atlas.physical_size() && bottom <= atlas.physical_size());
        (x, y, drawn.atlas_layer)
    }

    /// A program with no icon pays for none: 32 KB, and not the 32 MB of the
    /// size its cells are addressed in. The texture grows with them, and each
    /// keeps a place of its own.
    #[test]
    fn the_atlas_is_as_large_as_its_icons_need() {
        let Some((device, queue, _turn)) = byard_test_gpu::device(crate::engine::device_limits)
        else {
            eprintln!("no GPU adapter, skipping vector atlas growth test");
            return;
        };
        let (layout, sampler) = (bind_group_layout(&device), sampler(&device));
        let gpu = AtlasGpu {
            device: &device,
            queue: &queue,
            layout: &layout,
            sampler: &sampler,
        };
        let mut atlas = VectorAtlas::new(&device, &layout, &sampler, ATLAS_SIZE, ATLAS_LAYERS);
        assert_eq!(atlas.texture.bytes(), 64 * 64 * 4 * 2);

        let (uploads, instances): (Vec<_>, Vec<_>) = (0..200)
            .map(|i| icon(u64::from(i), (i % 64, i / 64), i % 2))
            .unzip();
        // One whose cell is on its way draws nothing.
        assert_eq!(atlas.remap_instance(instances[0]).color, [0.0; 4]);
        for (some, size) in [(3, 64), (30, 128), (100, 256), (200, 512)] {
            // Those that were there are sent again, as an upload nobody
            // acknowledged is.
            let applied = atlas.apply_uploads(gpu, &uploads[..some]);
            assert_eq!(applied.len(), some);
            assert_eq!(atlas.physical_size(), size);
            let places: HashSet<_> = instances[..some]
                .iter()
                .map(|inst| texels(&atlas, *inst))
                .collect();
            assert_eq!(places.len(), some, "two icons share a place at {size}");
        }

        // More than fit in a smaller one: each is where it is addressed.
        let (uploads, instances): (Vec<_>, Vec<_>) = (0..2_100)
            .map(|i| icon(u64::from(i), (i % 64, i / 64), 0))
            .unzip();
        assert_eq!(atlas.apply_uploads(gpu, &uploads).len(), 2_100);
        assert!(!atlas.is_packed());
        assert_eq!(texels(&atlas, instances[2_099]), (51 * 32, 32 * 32, 0));
    }

    /// A cell larger than the others makes every square larger.
    #[test]
    fn a_larger_cell_moves_the_others_to_larger_squares() {
        let Some((device, queue, _turn)) = byard_test_gpu::device(crate::engine::device_limits)
        else {
            eprintln!("no GPU adapter, skipping vector atlas growth test");
            return;
        };
        let (layout, sampler) = (bind_group_layout(&device), sampler(&device));
        let gpu = AtlasGpu {
            device: &device,
            queue: &queue,
            layout: &layout,
            sampler: &sampler,
        };
        let mut atlas = VectorAtlas::new(&device, &layout, &sampler, ATLAS_SIZE, ATLAS_LAYERS);
        let (up, inst) = icon(1, (0, 0), 0);
        let (other, second) = icon(2, (1, 0), 0);
        assert_eq!(atlas.apply_uploads(gpu, &[up, other]), [1, 2]);
        let large = AtlasUpload {
            id: 3,
            layer: 0,
            x: 512,
            y: 0,
            width: 100,
            height: 60,
            bytes: vec![1; 100 * 60 * 4],
        };
        assert_eq!(atlas.apply_uploads(gpu, &[large]), [3]);
        assert_eq!(atlas.stride, 100);
        let (a, b) = (texels(&atlas, inst), texels(&atlas, second));
        assert_ne!(a, b);
        assert!([a, b].iter().all(|p| p.0 % 100 == 0 && p.1 % 100 == 0));
    }

    /// Short of memory, the icons that are not on the screen are let go and the
    /// texture is as large as the others need.
    #[test]
    fn a_working_set_keeps_its_icons_and_lets_the_others_go() {
        let Some((device, queue, _turn)) = byard_test_gpu::device(crate::engine::device_limits)
        else {
            eprintln!("no GPU adapter, skipping vector atlas trim test");
            return;
        };
        let (layout, sampler) = (bind_group_layout(&device), sampler(&device));
        let gpu = AtlasGpu {
            device: &device,
            queue: &queue,
            layout: &layout,
            sampler: &sampler,
        };
        let mut atlas = VectorAtlas::new(&device, &layout, &sampler, ATLAS_SIZE, ATLAS_LAYERS);
        let (uploads, instances): (Vec<_>, Vec<_>) =
            (0..60).map(|i| icon(u64::from(i), (i, 3), 1)).unzip();
        assert_eq!(atlas.apply_uploads(gpu, &uploads).len(), 60);
        assert_eq!(atlas.physical_size(), 256);

        atlas.rebuild_to_working_set(gpu, &instances[40..42]);
        assert_eq!(atlas.physical_size(), MIN_SIZE);
        assert_ne!(texels(&atlas, instances[40]), texels(&atlas, instances[41]));
        assert_eq!(atlas.remap_instance(instances[0]).color, [0.0; 4]);

        atlas.rebuild_to_working_set(gpu, &[]);
        assert!(atlas.cells.is_empty());
        // What was let go comes back when it is sent again.
        assert_eq!(atlas.apply_uploads(gpu, &uploads[..1]), [0]);
        assert_eq!(texels(&atlas, instances[0]), (0, 0, 0));
    }
}
