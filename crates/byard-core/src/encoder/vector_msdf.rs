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

use std::collections::{HashMap, HashSet};

use crate::ByardError;
use crate::frame::{AtlasUpload, VectorInstance};

/// Default MSDF atlas edge length in texels (one layer). 2048² holds many glyph
/// cells; the dev allocator grows layers on top of this.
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

/// Stored cell pixels and physical placement for rebuilding the MSDF atlas to a
/// smaller working set under critical memory pressure (RFC-0072 §4).
struct StoredCell {
    /// Physical coordinates `(x, y, layer)` in the current GPU texture.
    phys: (u32, u32, u32),
    width: u32,
    height: u32,
    bytes: Vec<u8>,
}

/// Minimum edge length (in texels) when rebuilding the MSDF atlas to a compact
/// working set under critical memory pressure.
const COMPACT_MIN_SIZE: u32 = 64;

/// The MSDF atlas: an RGBA8 array texture plus its sampling bind group. Glyph
/// fields land in cells via [`apply_uploads`](Self::apply_uploads).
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
    /// Whether the physical texture has been compacted below `logical_size`.
    compacted: bool,
    /// Uploaded cells keyed by logical `(x, y, layer)` origin.
    cells: HashMap<(u32, u32, u32), StoredCell>,
}

impl VectorAtlas {
    /// Creates an empty `size × size` atlas with `layers` array layers.
    #[must_use]
    pub fn new(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        size: u32,
        layers: u32,
    ) -> Self {
        let layers = layers.max(1);
        let texture = Self::create_texture(device, size, layers);
        let bind_group = Self::make_bind_group(device, layout, sampler, &texture);
        Self {
            texture,
            bind_group,
            logical_size: size,
            physical_size: size,
            layers,
            compacted: false,
            cells: HashMap::new(),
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

    /// Whether the atlas is currently compacted below its logical size and
    /// needs instance UV remapping when staging vectors.
    #[must_use]
    pub const fn is_compacted(&self) -> bool {
        self.compacted
    }

    /// Remaps a [`VectorInstance`] from logical atlas coordinates into the
    /// compacted physical atlas when [`is_compacted`](Self::is_compacted) is
    /// `true`.
    #[must_use]
    pub fn remap_instance(&self, mut inst: VectorInstance) -> VectorInstance {
        if !self.compacted {
            return inst;
        }
        let key = self.logical_key(inst.atlas_uv_rect, inst.atlas_layer);
        if let Some(cell) = self.cells.get(&key) {
            #[allow(clippy::cast_precision_loss)]
            let denom = self.physical_size as f32;
            #[allow(clippy::cast_precision_loss)]
            let (px, py, pw, ph) = (
                cell.phys.0 as f32,
                cell.phys.1 as f32,
                cell.width as f32,
                cell.height as f32,
            );
            inst.atlas_uv_rect = [px / denom, py / denom, (px + pw) / denom, (py + ph) / denom];
            inst.atlas_layer = cell.phys.2;
        }
        inst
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
    pub fn apply_uploads(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        uploads: &[AtlasUpload],
    ) -> Vec<u64> {
        let mut applied = Vec::with_capacity(uploads.len());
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
            let phys = if !self.compacted {
                key
            } else if let Some(existing) = self.cells.get(&key) {
                if existing.width >= up.width && existing.height >= up.height {
                    existing.phys
                } else {
                    self.expand_to_logical(device, queue, layout, sampler);
                    key
                }
            } else if let Some(slot) = self.find_compact_slot(up.width, up.height) {
                slot
            } else {
                self.expand_to_logical(device, queue, layout, sampler);
                key
            };
            let bytes = up.bytes[..expected].to_vec();
            Self::write_cell(&self.texture, queue, phys, up.width, up.height, &bytes);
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

    fn find_compact_slot(&self, width: u32, height: u32) -> Option<(u32, u32, u32)> {
        let cell_stride = self
            .cells
            .values()
            .map(|c| c.width.max(c.height))
            .fold(width.max(height), u32::max)
            .max(1);
        let per_row = self.physical_size / cell_stride;
        if per_row == 0 {
            return None;
        }
        for layer in 0..self.layers {
            for cy in 0..per_row {
                for cx in 0..per_row {
                    let x = cx * cell_stride;
                    let y = cy * cell_stride;
                    let occupied = self.cells.values().any(|c| {
                        c.phys.2 == layer
                            && x < c.phys.0 + c.width
                            && x + width > c.phys.0
                            && y < c.phys.1 + c.height
                            && y + height > c.phys.1
                    });
                    if !occupied {
                        return Some((x, y, layer));
                    }
                }
            }
        }
        None
    }

    fn expand_to_logical(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
    ) {
        let texture = Self::create_texture(device, self.logical_size, self.layers);
        let bind_group = Self::make_bind_group(device, layout, sampler, &texture);
        for (&key, cell) in &mut self.cells {
            cell.phys = key;
            Self::write_cell(&texture, queue, key, cell.width, cell.height, &cell.bytes);
        }
        self.texture = texture;
        self.bind_group = bind_group;
        self.physical_size = self.logical_size;
        self.compacted = false;
    }

    /// Rebuilds the atlas texture to the smallest power-of-two square (down to
    /// `COMPACT_MIN_SIZE`) that holds only the cells referenced by
    /// `working_set` (RFC-0072 §4). Off-screen cells are dropped.
    pub fn rebuild_to_working_set(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        working_set: &[VectorInstance],
    ) {
        let live: HashSet<(u32, u32, u32)> = working_set
            .iter()
            .map(|inst| self.logical_key(inst.atlas_uv_rect, inst.atlas_layer))
            .collect();
        self.cells.retain(|k, _| live.contains(k));
        self.cells.shrink_to_fit();

        if self.cells.is_empty() {
            if self.physical_size > COMPACT_MIN_SIZE {
                let texture = Self::create_texture(device, COMPACT_MIN_SIZE, self.layers);
                self.bind_group = Self::make_bind_group(device, layout, sampler, &texture);
                self.texture = texture;
                self.physical_size = COMPACT_MIN_SIZE;
                self.compacted = COMPACT_MIN_SIZE < self.logical_size;
            }
            return;
        }

        let cell_stride = self
            .cells
            .values()
            .map(|c| c.width.max(c.height))
            .max()
            .unwrap_or(32)
            .max(1);
        let count = u32::try_from(self.cells.len()).unwrap_or(u32::MAX);
        let mut new_size = COMPACT_MIN_SIZE.max(cell_stride.next_power_of_two());
        while new_size < self.logical_size {
            let per_row = new_size / cell_stride;
            let capacity = per_row.saturating_mul(per_row).saturating_mul(self.layers);
            if capacity >= count {
                break;
            }
            new_size = (new_size * 2).min(self.logical_size);
        }

        if new_size >= self.physical_size && !self.compacted {
            return;
        }

        let texture = Self::create_texture(device, new_size, self.layers);
        let bind_group = Self::make_bind_group(device, layout, sampler, &texture);
        let per_row = (new_size / cell_stride).max(1);
        let mut keys: Vec<(u32, u32, u32)> = self.cells.keys().copied().collect();
        keys.sort_unstable();
        for (idx, key) in keys.into_iter().enumerate() {
            let idx_u32 = u32::try_from(idx).unwrap_or(0);
            let per_layer = per_row * per_row;
            let layer = (idx_u32 / per_layer).min(self.layers - 1);
            let rem = idx_u32 % per_layer;
            let px = (rem % per_row) * cell_stride;
            let py = (rem / per_row) * cell_stride;
            if let Some(cell) = self.cells.get_mut(&key) {
                cell.phys = (px, py, layer);
                Self::write_cell(
                    &texture,
                    queue,
                    cell.phys,
                    cell.width,
                    cell.height,
                    &cell.bytes,
                );
            }
        }
        self.texture = texture;
        self.bind_group = bind_group;
        self.physical_size = new_size;
        self.compacted = new_size < self.logical_size;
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

    #[test]
    fn rebuild_to_working_set_compacts_atlas_and_remaps_live_instances() {
        let Some((device, queue, _turn)) = byard_test_gpu::device(crate::engine::device_limits)
        else {
            eprintln!("no GPU adapter, skipping vector atlas compaction test");
            return;
        };
        let layout = bind_group_layout(&device);
        let smp = sampler(&device);
        let mut atlas = VectorAtlas::new(&device, &layout, &smp, ATLAS_SIZE, ATLAS_LAYERS);
        let before_bytes = crate::gpu::bytes(crate::gpu::Kind::VectorAtlas);

        let uploads = vec![
            AtlasUpload {
                id: 1,
                layer: 0,
                x: 0,
                y: 0,
                width: 32,
                height: 32,
                bytes: vec![200; 32 * 32 * 4],
            },
            AtlasUpload {
                id: 2,
                layer: 1,
                x: 64,
                y: 96,
                width: 32,
                height: 32,
                bytes: vec![150; 32 * 32 * 4],
            },
        ];
        assert_eq!(
            atlas.apply_uploads(&device, &queue, &layout, &smp, &uploads),
            vec![1, 2]
        );

        #[allow(clippy::cast_precision_loss)]
        let u0 = 64.0 / ATLAS_SIZE as f32;
        #[allow(clippy::cast_precision_loss)]
        let v0 = 96.0 / ATLAS_SIZE as f32;
        #[allow(clippy::cast_precision_loss)]
        let d = 32.0 / ATLAS_SIZE as f32;
        let live = VectorInstance::new(
            crate::frame::Rect::new(0.0, 0.0, 24.0, 24.0),
            crate::frame::Rect::new(u0, v0, d, d),
            [1.0; 4],
            4.0,
            1,
        );

        atlas.rebuild_to_working_set(&device, &queue, &layout, &smp, &[live]);
        let after_bytes = crate::gpu::bytes(crate::gpu::Kind::VectorAtlas);
        assert!(
            after_bytes < before_bytes / 16,
            "expected compacted atlas to shrink drastically: before={before_bytes}, after={after_bytes}"
        );
        assert_eq!(atlas.physical_size(), COMPACT_MIN_SIZE);
        assert!(atlas.is_compacted());

        let remapped = atlas.remap_instance(live);
        #[allow(clippy::cast_precision_loss)]
        let expected_span = 32.0 / COMPACT_MIN_SIZE as f32;
        assert!((remapped.atlas_uv_rect[0] - 0.0).abs() < 1e-6);
        assert!((remapped.atlas_uv_rect[1] - 0.0).abs() < 1e-6);
        assert!((remapped.atlas_uv_rect[2] - expected_span).abs() < 1e-6);
        assert!((remapped.atlas_uv_rect[3] - expected_span).abs() < 1e-6);
        assert_eq!(remapped.atlas_layer, 0);
    }
}
