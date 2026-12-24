//! How a finished picture reaches a surface that cannot be copied to.
//!
//! The encoder draws on a texture it keeps (`PersistentTarget`) and copies it to
//! the surface's image of the frame. A surface of OpenGL, WebGL2 included,
//! only takes drawing, so there the picture is drawn: one triangle, one texel
//! read for each pixel.

/// Whether pictures reach the surfaces of `device` by drawing them.
pub(super) fn is_drawn(device: &wgpu::Device) -> bool {
    device.adapter_info().backend == wgpu::Backend::Gl
}

/// What a surface of `device` is configured for.
pub(crate) fn surface_usage(device: &wgpu::Device) -> wgpu::TextureUsages {
    if is_drawn(device) {
        wgpu::TextureUsages::RENDER_ATTACHMENT
    } else {
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST
    }
}

/// What the kept picture has to allow besides being drawn on and copied.
pub(super) fn extra_usage(device: &wgpu::Device) -> wgpu::TextureUsages {
    if is_drawn(device) {
        wgpu::TextureUsages::TEXTURE_BINDING
    } else {
        wgpu::TextureUsages::empty()
    }
}

/// Which channels are drawn. A page's canvas is opaque, as WebGPU makes it, and
/// WebGL2 has no such setting: the picture's alpha, which is short of whole
/// where the edges of shapes were blended, would show the page through it.
const CHANNELS: wgpu::ColorWrites = if cfg!(target_family = "wasm") {
    wgpu::ColorWrites::COLOR
} else {
    wgpu::ColorWrites::ALL
};

/// What is under the picture, which is all there is of what [`CHANNELS`] leaves
/// out.
const UNDER: wgpu::Color = if cfg!(target_family = "wasm") {
    wgpu::Color::BLACK
} else {
    wgpu::Color::TRANSPARENT
};

/// The pipeline that draws it.
pub(super) struct Presenter {
    pipeline: wgpu::RenderPipeline,
    format: wgpu::TextureFormat,
}

impl Presenter {
    pub(super) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ByardCore - Present WGSL Shader"),
            source: wgpu::ShaderSource::Wgsl(super::wgsl::wgsl!("present.wgsl").into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ByardCore - Present Render Pipeline"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: CHANNELS,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self { pipeline, format }
    }

    /// Draws `picture` over the whole of `target`, which has its size.
    pub(super) fn draw(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        picture: &wgpu::TextureView,
        target: &wgpu::Texture,
    ) {
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ByardCore - Present"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(picture),
            }],
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor {
            format: Some(self.format),
            ..Default::default()
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ByardCore - Present"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(UNDER),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}
