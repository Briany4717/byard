//! The `CanvasShape` pipeline's shape-record pool (RFC-0031 §S4).
//!
//! The pool lives in the instance arena, bound whole at offset zero, so a group
//! head's member index is an element index into the entire buffer. That keeps
//! the bind group *stable*: it only has to be rebuilt when the arena replaces
//! its buffer, which RFC-0033 bounds to a handful of times per session. A
//! dynamic offset would instead have meant a fresh bind group on every frame
//! whose staging order shifted, a per-frame GPU allocation, which is the exact
//! thing RFC-0033 removed from this encoder.
//!
//! WebGL2 has no storage buffers (RFC-0082 §5). There the pool is a texture of
//! its own, five texels to a record, and the shader reads it through the same
//! function.

use bytemuck::Zeroable;

use super::instance_arena::InstanceArena;
use crate::frame::ShapeRecord;

/// How many records a row of the texture holds.
const PER_ROW: u32 = 64;
/// How many `vec4`s a record is.
const TEXELS: u32 = 5;
const RECORD_BYTES: u32 = 16 * TEXELS;
const _: () = assert!(size_of::<ShapeRecord>() == RECORD_BYTES as usize);

/// Whether `device` lets a shader read a buffer.
pub(super) fn has_storage_buffers(device: &wgpu::Device) -> bool {
    device.limits().max_storage_buffers_per_shader_stage > 0
}

/// The WGSL that declares the pool and the function that reads it, for the
/// form it has on `device`.
pub(super) fn shader(device: &wgpu::Device) -> &'static str {
    if has_storage_buffers(device) {
        super::wgsl::wgsl!("canvas_records_buffer.wgsl")
    } else {
        super::wgsl::wgsl!("canvas_records_texture.wgsl")
    }
}

/// The layout of the pool's bind group: one entry, at binding 0.
pub(super) fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let ty = if has_storage_buffers(device) {
        wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        }
    } else {
        wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        }
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ByardCore - CanvasShape Records Layout"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        }],
    })
}

fn bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    resource: wgpu::BindingResource<'_>,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ByardCore - CanvasShape Records"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource,
        }],
    })
}

fn texture(device: &wgpu::Device, rows: u32) -> crate::gpu::Tracked<wgpu::Texture> {
    crate::gpu::Tracked::texture(
        device,
        crate::gpu::Kind::InstanceArena,
        &wgpu::TextureDescriptor {
            label: Some("ByardCore - CanvasShape Records"),
            size: wgpu::Extent3d {
                width: PER_ROW * TEXELS,
                height: rows,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        },
    )
}

/// Where the records are.
enum Pool {
    /// In the arena. The number is its `buffer_creations` count when the bind
    /// group was built. Not a pointer comparison: `buffer_creations` is the
    /// arena's own public record of "the buffer you were given is no longer
    /// the buffer I have".
    Arena(u32),
    /// In a texture, with this frame's records on their way to it.
    Texture(crate::gpu::Tracked<wgpu::Texture>, Vec<ShapeRecord>),
}

/// The pool and its bind group.
pub(super) struct CanvasRecords {
    layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    pool: Pool,
}

impl CanvasRecords {
    pub(super) fn new(
        device: &wgpu::Device,
        layout: wgpu::BindGroupLayout,
        arena: &InstanceArena,
    ) -> Self {
        let (bind_group, pool) = if has_storage_buffers(device) {
            let bind_group = bind(device, &layout, arena.buffer().as_entire_binding());
            (bind_group, Pool::Arena(arena.buffer_creations()))
        } else {
            let texture = texture(device, 1);
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = bind(device, &layout, wgpu::BindingResource::TextureView(&view));
            (bind_group, Pool::Texture(texture, Vec::new()))
        };
        Self {
            layout,
            bind_group,
            pool,
        }
    }

    pub(super) const fn bind_group(&self) -> &wgpu::BindGroup {
        &self.bind_group
    }

    /// Stages this frame's records, whole, and says which number the first of
    /// them has in the shader.
    pub(super) fn stage(&mut self, arena: &mut InstanceArena, records: &[ShapeRecord]) -> u32 {
        match &mut self.pool {
            Pool::Arena(_) => arena.push_storage(records).unwrap_or(0),
            Pool::Texture(_, staged) => {
                staged.clear();
                staged.extend_from_slice(records);
                0
            }
        }
    }

    /// Makes the bind group read what was staged. Must run **after**
    /// `arena.upload`, which is where a growth replaces the arena's buffer,
    /// and before any draw binds it.
    pub(super) fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        arena: &InstanceArena,
    ) {
        match &mut self.pool {
            Pool::Arena(creations) => {
                if *creations != arena.buffer_creations() {
                    let buffer = arena.buffer().as_entire_binding();
                    self.bind_group = bind(device, &self.layout, buffer);
                    *creations = arena.buffer_creations();
                }
            }
            Pool::Texture(held, staged) => {
                if staged.is_empty() {
                    return;
                }
                // Whole rows, which is what a write to a texture takes.
                let full = staged.len().next_multiple_of(PER_ROW as usize);
                staged.resize(full, ShapeRecord::zeroed());
                let rows = u32::try_from(full / PER_ROW as usize).unwrap_or(u32::MAX);
                if rows > held.height() {
                    *held = texture(device, rows.next_power_of_two());
                    let view = held.create_view(&wgpu::TextureViewDescriptor::default());
                    let view = wgpu::BindingResource::TextureView(&view);
                    self.bind_group = bind(device, &self.layout, view);
                }
                queue.write_texture(
                    held.as_image_copy(),
                    bytemuck::cast_slice(staged),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(PER_ROW * RECORD_BYTES),
                        rows_per_image: None,
                    },
                    wgpu::Extent3d {
                        width: PER_ROW * TEXELS,
                        height: rows,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
    }
}
