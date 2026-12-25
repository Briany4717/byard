//! Pipelines made when something they draw first appears.
//!
//! A pipeline costs a shader compiled at start and the memory the driver and
//! `wgpu` keep for it, and most programs draw with a few of them: one with no
//! image, icon, drawing or blur has no use for the pipelines of those. Each is
//! made by the first frame that draws with it, which takes a millisecond or
//! two, and is kept from then on.

use std::cell::{Cell, OnceCell, RefCell};
use std::future::Future as _;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use byard_shared::pipeline_cache::{PipelineCacheKey, PipelineCacheStore};

use crate::ByardError;

/// What the core pipelines are made with: the device, the format they draw to
/// and the layouts of what they bind.
pub struct Kit {
    /// The device they are made on.
    pub device: Arc<wgpu::Device>,
    /// The format of every target they draw into.
    pub format: wgpu::TextureFormat,
    /// Group 0 of them all: the viewport and the clip.
    pub viewport: wgpu::BindGroupLayout,
    /// Group 1 of those that sample a picture.
    pub texture: wgpu::BindGroupLayout,
    /// Group 1 of the one that draws icons.
    pub vectors: wgpu::BindGroupLayout,
    /// Group 1 of the one that draws shapes.
    pub records: wgpu::BindGroupLayout,
    /// Where the driver keeps what it compiles, when the program asks for it.
    pub cache: Option<DiskCache>,
    /// How many pipelines, or groups of them, were made.
    made: Cell<u32>,
    /// How many there were at the end of the last frame.
    settled: Cell<u32>,
    /// The first pipeline the GPU refused, which ends the program.
    refused: OnceCell<ByardError>,
}

impl Kit {
    /// The kit of a device and a format, with the layouts of the core pipelines.
    pub(super) fn new(
        device: Arc<wgpu::Device>,
        format: wgpu::TextureFormat,
        viewport: wgpu::BindGroupLayout,
        cache: Option<DiskCache>,
    ) -> Self {
        Self {
            texture: super::texture_sampler::bind_group_layout(&device),
            vectors: super::vector_msdf::bind_group_layout(&device),
            records: super::canvas_records::layout(&device),
            device,
            format,
            viewport,
            cache,
            made: Cell::new(0),
            settled: Cell::new(0),
            refused: OnceCell::new(),
        }
    }

    /// How many pipelines were made so far, those only used together as one.
    #[must_use]
    pub fn made(&self) -> u32 {
        self.made.get()
    }

    /// The cache a pipeline is compiled through, if there is one.
    #[must_use]
    pub fn pipeline_cache(&self) -> Option<&wgpu::PipelineCache> {
        self.cache.as_ref().map(|cache| &cache.cache)
    }

    /// Ends a frame. Fails if the GPU refused a pipeline it was the first to
    /// draw with, and keeps on disk what the driver compiled for it.
    ///
    /// # Errors
    ///
    /// [`ByardError::PipelineCompilation`], with what it said of the first.
    pub fn settle(&self) -> Result<(), ByardError> {
        if self.settled.replace(self.made.get()) != self.made.get()
            && let Some(cache) = &self.cache
        {
            cache.save();
        }
        match self.refused.get() {
            Some(ByardError::PipelineCompilation { pipeline, reason }) => {
                Err(super::pipeline::build_error(pipeline, reason))
            }
            _ => Ok(()),
        }
    }

    /// Runs `make`, and keeps what the GPU says against it for
    /// [`settle`](Self::settle) (RFC-0001 §8).
    fn checked<T>(&self, name: &str, make: impl FnOnce() -> T) -> T {
        self.made.set(self.made.get() + 1);
        // In a page the answer comes later than the frame, so there the browser
        // is left to say it in its console.
        if cfg!(target_family = "wasm") {
            return make();
        }
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let result = make();
        let mut said = std::pin::pin!(scope.pop());
        let mut now = Context::from_waker(Waker::noop());
        if let Poll::Ready(Some(error)) = said.as_mut().poll(&mut now) {
            let _ = self
                .refused
                .set(super::pipeline::build_error(name, &error.to_string()));
        }
        result
    }
}

/// The driver's cache of compiled pipelines, kept on disk between runs
/// (RFC-0076).
pub struct DiskCache {
    cache: wgpu::PipelineCache,
    store: PipelineCacheStore,
    key: PipelineCacheKey,
    /// What the file holds.
    saved: RefCell<Option<Vec<u8>>>,
}

impl DiskCache {
    pub(super) const fn new(
        cache: wgpu::PipelineCache,
        store: PipelineCacheStore,
        key: PipelineCacheKey,
        saved: Option<Vec<u8>>,
    ) -> Self {
        Self {
            cache,
            store,
            key,
            saved: RefCell::new(saved),
        }
    }

    /// Writes what the driver compiled since it was last written.
    fn save(&self) {
        let Some(data) = self.cache.get_data() else {
            return;
        };
        let mut saved = self.saved.borrow_mut();
        if saved.as_ref() != Some(&data) && self.store.save(&self.key, &data).is_ok() {
            *saved = Some(data);
        }
    }
}

/// What a pipeline is made by.
type Make<T> = fn(&Kit) -> T;

/// A pipeline, or a few that are only used together, made on first use.
pub struct OnDemand<T = wgpu::RenderPipeline> {
    name: &'static str,
    make: Make<T>,
    made: OnceCell<T>,
}

impl<T> OnDemand<T> {
    /// One that `make` makes, called `name` in what the GPU says against it.
    #[must_use]
    pub const fn new(name: &'static str, make: Make<T>) -> Self {
        Self {
            name,
            make,
            made: OnceCell::new(),
        }
    }

    /// It, made now if it is the first time it is asked for.
    pub fn get(&self, kit: &Kit) -> &T {
        self.made
            .get_or_init(|| kit.checked(self.name, || (self.make)(kit)))
    }

    /// It, if something has asked for it.
    #[must_use]
    pub fn made(&self) -> Option<&T> {
        self.made.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pipeline whose shader is not one.
    fn broken(kit: &Kit) -> wgpu::RenderPipeline {
        let module = kit
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl("this is not a shader".into()),
            });
        kit.device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: None,
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: None,
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
    }

    #[test]
    fn a_pipeline_the_gpu_refuses_is_said_when_the_frame_ends() {
        let Some((device, _queue, _turn)) = byard_test_gpu::device(crate::engine::device_limits)
        else {
            eprintln!("no GPU adapter, skipping");
            return;
        };
        let viewport = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[],
        });
        let kit = Kit::new(device, wgpu::TextureFormat::Rgba8Unorm, viewport, None);
        assert!(kit.settle().is_ok());

        let pipeline: OnDemand = OnDemand::new("Broken", broken);
        assert!(pipeline.made().is_none());
        let _ = pipeline.get(&kit);
        assert_eq!(kit.made(), 1);
        let said = kit.settle();
        assert!(
            matches!(&said, Err(ByardError::PipelineCompilation { pipeline, .. }) if pipeline == "Broken"),
            "{said:?}"
        );
    }
}
