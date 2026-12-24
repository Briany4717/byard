//! The `texture_quad` core pipeline (RFC-0069 §10a): one persistent texture
//! per draw, sampled with a fit transform.
//!
//! This is the draw half of persistent textures. The texture itself lives in
//! [`PersistentTextureStore`](super::persistent_texture::PersistentTextureStore),
//! kept across frames and scoped to the native view that owns it; a view draws
//! one through
//! [`RenderCtx::draw_texture`](crate::render::RenderCtx::draw_texture), which
//! emits this pipeline's instance.
//!
//! # Why one draw per texture
//!
//! Sampling means binding *that* texture's bind group before a draw, so the
//! unit of work is one texture, not a run of instances. That is the same reason
//! `texture_sampler` is the one core pipeline a native view cannot emit into;
//! here the ABI knows it, so the batch carries the texture it names and the
//! pipeline binds it.

use super::pipeline::{BatchDraw, RenderPipeline, SegmentDraw};
use crate::ByardError;

/// The per-instance record of a `texture_quad` draw: where the quad goes and
/// how the texture is fitted into it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct TextureQuadInstance {
    /// `[x, y, width, height]` in logical pixels.
    pub rect: [f32; 4],
    /// `[uv_scale_x, uv_scale_y, uv_offset_x, uv_offset_y]`, the `fit`
    /// transform resolved against the texture's size.
    pub uv_xform: [f32; 4],
}

impl TextureQuadInstance {
    /// One quad at `rect`, sampling `uv_xform` of its texture.
    #[must_use]
    pub const fn new(rect: [f32; 4], uv_xform: [f32; 4]) -> Self {
        Self { rect, uv_xform }
    }

    /// Vertex buffer layout (locations 1 and 2; the static quad occupies 0).
    #[must_use]
    pub fn layout() -> wgpu::VertexBufferLayout<'static> {
        const ATTRS: &[wgpu::VertexAttribute] = &wgpu::vertex_attr_array![
            1 => Float32x4, // rect
            2 => Float32x4, // uv_xform
        ];
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: ATTRS,
        }
    }
}

/// The registered `texture_quad` pipeline (RFC-0069 §10a).
pub struct TextureQuadPipeline {
    pipeline: wgpu::RenderPipeline,
}

impl TextureQuadPipeline {
    /// Wraps a built pipeline for registration.
    #[must_use]
    pub const fn new(pipeline: wgpu::RenderPipeline) -> Self {
        Self { pipeline }
    }
}

/// Compiles the WGSL and builds the `texture_quad` pipeline inside one
/// validation error scope.
///
/// # Errors
///
/// [`ByardError::PipelineCompilation`] on GPU-side validation failure.
pub async fn build_pipeline(
    device: &wgpu::Device,
    viewport_layout: &wgpu::BindGroupLayout,
    texture_layout: &wgpu::BindGroupLayout,
    surface_format: wgpu::TextureFormat,
) -> Result<wgpu::RenderPipeline, ByardError> {
    build_pipeline_with_cache(
        device,
        viewport_layout,
        texture_layout,
        surface_format,
        None,
    )
    .await
}

pub(crate) async fn build_pipeline_with_cache(
    device: &wgpu::Device,
    viewport_layout: &wgpu::BindGroupLayout,
    texture_layout: &wgpu::BindGroupLayout,
    surface_format: wgpu::TextureFormat,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> Result<wgpu::RenderPipeline, ByardError> {
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("ByardCore - TextureQuad Pipeline Layout"),
        bind_group_layouts: &[Some(viewport_layout), Some(texture_layout)],
        immediate_size: 0,
    });

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("ByardCore - TextureQuad WGSL Shader"),
        source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Owned(format!(
            "{}\n{}",
            super::clip_block(),
            super::wgsl::wgsl!("texture_quad.wgsl")
        ))),
    });

    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("ByardCore - TextureQuad Render Pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[
                super::package_shader::quad_layout(),
                TextureQuadInstance::layout(),
                super::package_shader::depth_layout(),
            ],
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
            ..wgpu::PrimitiveState::default()
        },
        // Transparent geometry: it tests the draw order and does not write it,
        // like the image pipeline it stands beside.
        depth_stencil: Some(super::draw_depth_stencil_no_write()),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: pipeline_cache,
    });

    if let Some(error) = scope.pop().await {
        return Err(ByardError::PipelineCompilation {
            pipeline: "TextureQuad".to_string(),
            reason: error.to_string(),
        });
    }
    Ok(pipeline)
}

impl RenderPipeline for TextureQuadPipeline {
    const NAME: &'static str = "texture_quad";
    type Instance = TextureQuadInstance;

    fn vertex_layout() -> wgpu::VertexBufferLayout<'static> {
        TextureQuadInstance::layout()
    }

    /// Nothing: this pipeline has no core pool. Everything it draws is a
    /// native view's batch.
    fn draw(&self, _pass: &mut wgpu::RenderPass<'_>, _cx: &SegmentDraw<'_>) {}

    fn draw_batch(&self, pass: &mut wgpu::RenderPass<'_>, cx: &BatchDraw<'_>) {
        if cx.count == 0 {
            return;
        }
        let Some(id) = cx.texture else {
            return;
        };
        let bind_group = cx
            .persistent_textures
            .get(id)
            .map(|entry| &entry.bind_group);
        #[cfg(feature = "external-textures")]
        let bind_group = bind_group.or_else(|| cx.external_textures.get_bind_group(id));
        let Some(bind_group) = bind_group else {
            // Released, evicted, or not yet signaled by an external producer.
            // The view is told through `on_texture_lost` when lost and draws
            // again when it has pixels.
            return;
        };
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, cx.viewport_bind_group, &[super::clip_offset(None)]);
        pass.set_bind_group(1, bind_group, &[]);
        pass.set_vertex_buffer(0, cx.quad_buffer.slice(..));
        pass.set_vertex_buffer(1, cx.arena.slice(cx.instances));
        pass.set_vertex_buffer(2, cx.arena.slice(cx.depths));
        pass.draw(0..4, 0..cx.count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instance_is_the_two_lanes_the_shader_reads() {
        let instance = TextureQuadInstance::new([1.0, 2.0, 3.0, 4.0], [1.0, 1.0, 0.0, 0.0]);
        assert_eq!(instance.rect, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(instance.uv_xform, [1.0, 1.0, 0.0, 0.0]);
        assert_eq!(
            std::mem::size_of::<TextureQuadInstance>(),
            32,
            "two vec4 lanes, no padding"
        );
        let layout = TextureQuadInstance::layout();
        assert_eq!(layout.attributes.len(), 2);
    }
}
