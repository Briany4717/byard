//! `Light` render pipeline: the edge of a piece that holds light.
//!
//! A light is an entry of the decorated pool
//! ([`RenderFrame::push_light`](crate::frame::RenderFrame::push_light)), staged
//! among the decorated boxes with a record of the same size and drawn from the
//! same buffer. That is what gives it their paint order: a lit piece on a lit
//! panel is over the panel's light, and one behind a scrim is under it. The
//! decorated pass switches to this pipeline for the runs that are lights, so a
//! box with no light runs none of this shader.

use super::decorated_box::DecoratedInstance;
use crate::ByardError;
use crate::color::linear_to_srgb;
use crate::frame::DecoratedBox;
use crate::light::Light;

/// GPU-side per-instance data. The field layout must match `light.wgsl`'s
/// `InstanceInput`, and the size [`DecoratedInstance`]'s.
#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct LightInstance {
    /// `[x, y, width, height]` in logical pixels.
    pub rect: [f32; 4],
    /// Per-corner radii `[tl, tr, br, bl]`.
    pub radii: [f32; 4],
    /// Paint-time translate and per-axis scale (RFC-0011).
    pub t_translate_scale: [f32; 4],
    /// Paint-time rotation in radians, and the pivot.
    pub t_rotate_origin: [f32; 3],
    /// `[depth, smooth, opacity, spill]`.
    pub frame: [f32; 4],
    /// The light, encoded for the screen.
    pub color: [f32; 4],
    /// The wide halo's colour, encoded.
    pub halo: [f32; 4],
    /// The hottest colour of the edge, encoded.
    pub hot: [f32; 4],
    /// `[look, edge, rest, ring]`.
    pub held: [f32; 4],
    /// `[at.x, at.y, reach.x, reach.y]`.
    pub gather: [f32; 4],
    /// `[hand.x, hand.y, heat, dark]`.
    pub hand: [f32; 4],
    /// `[press.x, press.y, run, alpha]`.
    pub press: [f32; 4],
    /// The hand's first four colours, eight bits a channel.
    pub five: [u32; 4],
    /// The fifth.
    pub fifth: u32,
    /// Up to the size of a decorated box's record.
    pub pad: [u32; 2],
}

const _: () = assert!(
    std::mem::size_of::<LightInstance>() == std::mem::size_of::<DecoratedInstance>(),
    "a light is staged in the decorated boxes' buffer"
);

fn encoded(c: [f32; 4]) -> [f32; 4] {
    [
        linear_to_srgb(c[0]),
        linear_to_srgb(c[1]),
        linear_to_srgb(c[2]),
        c[3],
    ]
}

fn packed(c: [f32; 4]) -> u32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let bytes = encoded(c).map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
    u32::from_le_bytes(bytes)
}

impl LightInstance {
    /// The record of `light` on the piece `d` describes, at `depth`.
    #[must_use]
    pub fn new(d: &DecoratedBox, light: &Light, depth: f32) -> Self {
        let t = &d.base.transform;
        let [first, second, third, fourth, fifth] = light.hand_colors.map(packed);
        Self {
            rect: d.base.rect,
            radii: d.base.radii,
            t_translate_scale: [t.translate[0], t.translate[1], t.scale[0], t.scale[1]],
            t_rotate_origin: [t.rotate, t.origin[0], t.origin[1]],
            frame: [depth, d.base.smooth, d.opacity, light.spill()],
            color: encoded(light.color),
            halo: encoded(light.halo),
            hot: encoded(light.hot),
            #[allow(clippy::cast_precision_loss)]
            held: [light.look as u32 as f32, light.edge, light.rest, light.ring],
            gather: [light.at[0], light.at[1], light.reach[0], light.reach[1]],
            hand: [
                light.hand[0],
                light.hand[1],
                light.heat,
                f32::from(u8::from(light.dark)),
            ],
            press: [light.press[0], light.press[1], light.run, light.press_alpha],
            five: [first, second, third, fourth],
            fifth,
            pad: [0; 2],
        }
    }

    /// Vertex buffer layout for the per-instance step (locations 1..=14; the
    /// static quad occupies location 0).
    #[must_use]
    pub fn layout() -> wgpu::VertexBufferLayout<'static> {
        const ATTRS: &[wgpu::VertexAttribute] = &wgpu::vertex_attr_array![
            1 => Float32x4, // rect
            2 => Float32x4, // radii
            3 => Float32x4, // transform.translate ++ transform.scale
            4 => Float32x3, // transform.rotate ++ transform.origin
            5 => Float32x4, // frame
            6 => Float32x4, // color
            7 => Float32x4, // halo
            8 => Float32x4, // hot
            9 => Float32x4, // held
            10 => Float32x4, // gather
            11 => Float32x4, // hand
            12 => Float32x4, // press
            13 => Uint32x4, // five
            14 => Uint32,   // fifth
        ];
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<LightInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: ATTRS,
        }
    }
}

/// Compiles the WGSL shader and assembles the `Light` pipeline, wrapping the
/// whole create sequence in a single validation error scope (RFC-0001 §8).
///
/// # Errors
///
/// [`ByardError::PipelineCompilation`] if the shader or pipeline fails GPU-side
/// validation, never a panic, never a software fallback.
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
        label: Some("ByardCore - Light Pipeline Layout"),
        bind_group_layouts: &[Some(bind_group_layout)],
        immediate_size: 0,
    });
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("ByardCore - Light WGSL Shader"),
        source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Owned(format!(
            "{}\n{}\n{}",
            super::clip_block(),
            include_str!("shadow.wgsl"),
            include_str!("light.wgsl")
        ))),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("ByardCore - Light Render Pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[quad_layout, LightInstance::layout()],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: surface_format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..wgpu::PrimitiveState::default()
        },
        depth_stencil: Some(depth_stencil),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: pipeline_cache,
    });

    if let Some(error) = scope.pop().await {
        return Err(ByardError::PipelineCompilation {
            pipeline: "Light".to_string(),
            reason: error.to_string(),
        });
    }
    Ok(pipeline)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hand_colours_are_packed_as_the_shader_unpacks_them() {
        // `unpack4x8unorm` reads red from the lowest byte.
        assert_eq!(packed([1.0, 0.0, 0.0, 1.0]), 0xFF00_00FF);
        assert_eq!(packed([0.0, 0.0, 1.0, 0.0]), 0x00FF_0000);
    }
}
