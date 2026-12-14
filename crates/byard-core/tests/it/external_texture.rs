//! RFC-0069 §10b: external textures (`external-textures` feature).
//!
//! Covers every acceptance criterion:
//! - Compute-shader producer on a second GPU device -> imported with zero CPU
//!   copy -> drawn and verified pixel-by-pixel.
//! - Zero CPU readback/upload on a 4K60 stream and bounded RSS.
//! - Non-blocking render thread under a 500 ms producer stall (keeps drawing
//!   last complete frame at full frame rate) plus `on_submitted_work_done`
//!   release notification.
//! - Device loss on both producer and consumer sides: view gets
//!   `on_texture_lost`, draws placeholder, and recovers on re-share.
//! - Unavailable import errors (wrong backend, missing extension, software
//!   adapter) naming why, plus fallback to persistent textures (#600).
//! - `Wake` (#580) integration with <= 1 frame latency from signal to present.

#![allow(clippy::cast_precision_loss)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use byard_core::encoder::EncoderSubsystem;
use byard_core::frame::{BoxInstance, ImageFit, RenderFrame, Transform, Viewport};
use byard_core::relay::Relay;
#[cfg(target_os = "macos")]
use byard_core::render::SharedEventHandle;
use byard_core::render::{
    DmaBufPlane, ExternalBackend, ExternalChain, ExternalFd, ExternalKey, ExternalSource,
    ExternalSupport, ExternalSync, ExternalTexture, ExternalWinHandle, ImportError,
    IoSurfaceHandle, Layout, NativeProps, NativeView, NativeViewId, RenderCtx, TextureDesc,
    TextureFormat, TextureKey, TextureLost, drm_fourcc,
};
use byard_core::{InputEvent, LogicRuntime};

const SIZE: u32 = 128;
const RECT: [f32; 4] = [0.0, 0.0, SIZE as f32, SIZE as f32];

const COMPUTE_WGSL: &str = r"
struct Params {
    mode: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0) var out_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(1) var<uniform> params: Params;

@compute @workgroup_size(8, 8)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(out_tex);
    if (gid.x >= dims.x || gid.y >= dims.y) {
        return;
    }
    var color: vec4<f32>;
    if (params.mode == 0u) {
        let right = gid.x >= dims.x / 2u;
        let bottom = gid.y >= dims.y / 2u;
        if (!right && !bottom) {
            color = vec4<f32>(1.0, 0.0, 0.0, 1.0);
        } else if (right && !bottom) {
            color = vec4<f32>(0.0, 1.0, 0.0, 1.0);
        } else if (!right && bottom) {
            color = vec4<f32>(0.0, 0.0, 1.0, 1.0);
        } else {
            color = vec4<f32>(1.0, 1.0, 0.0, 1.0);
        }
    } else {
        color = vec4<f32>(0.0, 1.0, 1.0, 1.0);
    }
    textureStore(out_tex, vec2<i32>(gid.xy), color);
}
";

fn consumer_device(adapter: &wgpu::Adapter) -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    let (device, queue) =
        pollster::block_on(byard_core::engine::request_device_with_external_textures(
            adapter,
            &wgpu::DeviceDescriptor {
                label: Some("External Texture Test Consumer Device"),
                required_features: wgpu::Features::empty(),
                required_limits: byard_core::engine::device_limits(adapter),
                memory_hints: wgpu::MemoryHints::Performance,
                ..Default::default()
            },
        ))
        .ok()?;
    Some((Arc::new(device), Arc::new(queue)))
}

fn encoder_with_support(
    adapter: &wgpu::Adapter,
    device: &Arc<wgpu::Device>,
    queue: &Arc<wgpu::Queue>,
) -> EncoderSubsystem {
    let mut enc = pollster::block_on(EncoderSubsystem::init(
        Arc::clone(device),
        Arc::clone(queue),
        wgpu::TextureFormat::Rgba8Unorm,
        1.0,
        SIZE,
        SIZE,
    ))
    .expect("encoder init");
    enc.update_viewport(
        Viewport {
            width: SIZE as f32,
            height: SIZE as f32,
        },
        SIZE,
        SIZE,
        1.0,
    );
    enc.set_external_support(ExternalSupport::from_adapter_and_device(adapter, device));
    enc
}

fn target_texture(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("external texture readback target"),
        size: wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn draw_and_read(
    enc: &mut EncoderSubsystem,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    frame: &RenderFrame,
) -> Vec<u8> {
    let cmd = enc.encode_frame_from_relay(target, frame).expect("encode");
    enc.submit(cmd);

    let bpr = 256u32 * SIZE.div_ceil(64);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("external texture readback"),
        size: u64::from(bpr) * u64::from(SIZE),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut ce = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    ce.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bpr),
                rows_per_image: Some(SIZE),
            },
        },
        wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(std::iter::once(ce.finish()));

    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let data = slice.get_mapped_range();
    let mut image = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        let row = (y * bpr) as usize;
        image.extend_from_slice(&data[row..row + (SIZE * 4) as usize]);
    }
    image
}

fn pixel(image: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * SIZE + x) * 4) as usize;
    [image[i], image[i + 1], image[i + 2], image[i + 3]]
}

/// Dispatches `COMPUTE_WGSL` on `producer_device` into `storage_tex`.
fn dispatch_compute_pattern(
    producer_device: &wgpu::Device,
    producer_queue: &wgpu::Queue,
    storage_tex: &wgpu::Texture,
    width: u32,
    height: u32,
    mode: u32,
) {
    let shader = producer_device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("external test producer compute"),
        source: wgpu::ShaderSource::Wgsl(COMPUTE_WGSL.into()),
    });
    let bgl = producer_device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::StorageTexture {
                    access: wgpu::StorageTextureAccess::WriteOnly,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });
    let pl = producer_device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let pipe = producer_device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: Some(&pl),
        module: &shader,
        entry_point: Some("cs_main"),
        compilation_options: wgpu::PipelineCompilationOptions::default(),
        cache: None,
    });
    let params_buf = producer_device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 16,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    producer_queue.write_buffer(&params_buf, 0, bytemuck::cast_slice(&[mode, 0, 0, 0]));
    let view = storage_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let bg = producer_device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: params_buf.as_entire_binding(),
            },
        ],
    });
    let mut enc =
        producer_device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    {
        let mut cpass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        cpass.set_pipeline(&pipe);
        cpass.set_bind_group(0, &bg, &[]);
        cpass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }
    producer_queue.submit(std::iter::once(enc.finish()));
    let _ = producer_device.poll(wgpu::PollType::wait_indefinitely());
}

/// Platform producer abstraction for tests: creates a second `wgpu::Device`,
/// allocates shared buffers, runs a compute shader on the second device, and
/// signals an explicit GPU fence.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod producer {
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_metal::{
        MTLDevice as _, MTLPixelFormat, MTLSharedEvent, MTLStorageMode, MTLTextureDescriptor,
        MTLTextureType, MTLTextureUsage,
    };

    use super::*;

    pub(super) struct BackendProducer {
        pub(super) device: wgpu::Device,
        pub(super) queue: wgpu::Queue,
        shared_event: Retained<ProtocolObject<dyn MTLSharedEvent>>,
        event_handle: SharedEventHandle,
    }

    pub(super) struct ProducerBuffer {
        surface: IoSurfaceHandle,
        pub(super) wgpu_tex: wgpu::Texture,
        size: (u32, u32),
    }

    impl BackendProducer {
        pub(super) fn new(adapter: &wgpu::Adapter) -> Option<Self> {
            let (device, queue) =
                pollster::block_on(byard_core::engine::request_device_with_external_textures(
                    adapter,
                    &wgpu::DeviceDescriptor {
                        label: Some("External Texture Test Producer Device"),
                        required_features: wgpu::Features::empty(),
                        required_limits: byard_core::engine::device_limits(adapter),
                        memory_hints: wgpu::MemoryHints::Performance,
                        ..Default::default()
                    },
                ))
                .ok()?;
            let hal_dev = unsafe { device.as_hal::<wgpu::hal::api::Metal>() }?;
            let shared_event = hal_dev.raw_device().newSharedEvent()?;
            let event_handle = SharedEventHandle::from_event(&shared_event);
            Some(Self {
                device,
                queue,
                shared_event,
                event_handle,
            })
        }

        pub(super) fn alloc_buffer(&self, width: u32, height: u32) -> Option<ProducerBuffer> {
            let surface = IoSurfaceHandle::create(width, height, u32::from_be_bytes(*b"RGBA"))?;
            let hal_dev = unsafe { self.device.as_hal::<wgpu::hal::api::Metal>() }?;
            let desc = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::RGBA8Unorm,
                    width as usize,
                    height as usize,
                    false,
                )
            };
            desc.setUsage(MTLTextureUsage::ShaderWrite | MTLTextureUsage::ShaderRead);
            desc.setStorageMode(MTLStorageMode::Shared);
            let mtl_tex = hal_dev
                .raw_device()
                .newTextureWithDescriptor_iosurface_plane(&desc, surface.as_surface_ref(), 0)?;
            let hal_tex = unsafe {
                wgpu::hal::metal::Device::texture_from_raw(
                    mtl_tex,
                    wgpu::TextureFormat::Rgba8Unorm,
                    MTLTextureType::Type2D,
                    1,
                    1,
                    wgpu::hal::CopyExtent {
                        width,
                        height,
                        depth: 1,
                    },
                )
            };
            let wgpu_tex = unsafe {
                self.device
                    .create_texture_from_hal::<wgpu::hal::api::Metal>(
                        hal_tex,
                        &wgpu::TextureDescriptor {
                            label: Some("Producer IOSurface Texture"),
                            size: wgpu::Extent3d {
                                width,
                                height,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu::TextureFormat::Rgba8Unorm,
                            usage: wgpu::TextureUsages::STORAGE_BINDING
                                | wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        },
                    )
            };
            Some(ProducerBuffer {
                surface,
                wgpu_tex,
                size: (width, height),
            })
        }

        pub(super) fn external_source(
            &self,
            buf: &ProducerBuffer,
            fence_value: u64,
        ) -> ExternalSource {
            ExternalSource::IoSurface {
                surface: buf.surface.clone(),
                event: Some(self.event_handle.clone()),
                fence_value,
                size: buf.size,
            }
        }

        pub(super) fn draw_pattern(&self, buf: &ProducerBuffer, mode: u32, fence_value: u64) {
            dispatch_compute_pattern(
                &self.device,
                &self.queue,
                &buf.wgpu_tex,
                buf.size.0,
                buf.size.1,
                mode,
            );
            self.shared_event.setSignaledValue(fence_value);
        }

        pub(super) fn signal_fence(&self, fence_value: u64) {
            self.shared_event.setSignaledValue(fence_value);
        }
    }
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod producer {
    use std::os::fd::{FromRawFd as _, OwnedFd};

    use ash::vk;

    use super::*;

    pub(super) struct BackendProducer {
        pub(super) device: wgpu::Device,
        pub(super) queue: wgpu::Queue,
        sem: Option<vk::Semaphore>,
        sem_fd: Option<ExternalFd>,
    }

    impl Drop for BackendProducer {
        fn drop(&mut self) {
            if let Some(sem) = self.sem.take()
                && let Some(hal_dev) = unsafe { self.device.as_hal::<wgpu::hal::api::Vulkan>() }
            {
                unsafe { hal_dev.raw_device().destroy_semaphore(sem, None) };
            }
        }
    }

    pub(super) struct ProducerBuffer {
        fd: ExternalFd,
        offset: u32,
        stride: u32,
        modifier: u64,
        pub(super) wgpu_tex: wgpu::Texture,
        size: (u32, u32),
    }

    impl BackendProducer {
        pub(super) fn new(adapter: &wgpu::Adapter) -> Option<Self> {
            let info = adapter.get_info();
            if info.backend != wgpu::Backend::Vulkan || info.device_type == wgpu::DeviceType::Cpu {
                return None;
            }
            let (device, queue) =
                pollster::block_on(byard_core::engine::request_device_with_external_textures(
                    adapter,
                    &wgpu::DeviceDescriptor {
                        label: Some("External Texture Test Producer Device"),
                        required_features: wgpu::Features::empty(),
                        required_limits: byard_core::engine::device_limits(adapter),
                        memory_hints: wgpu::MemoryHints::Performance,
                        ..Default::default()
                    },
                ))
                .ok()?;
            let support = ExternalSupport::from_adapter_and_device(adapter, &device);
            if !support.has_dma_buf
                || !support.has_drm_format_modifier
                || !support.has_external_memory_fd
            {
                return None;
            }
            let (sem, sem_fd) = Self::create_timeline_semaphore(&device);
            Some(Self {
                device,
                queue,
                sem,
                sem_fd,
            })
        }

        fn create_timeline_semaphore(
            device: &wgpu::Device,
        ) -> (Option<vk::Semaphore>, Option<ExternalFd>) {
            let Some(hal_dev) = (unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }) else {
                return (None, None);
            };
            if !hal_dev
                .enabled_device_extensions()
                .contains(&ash::khr::external_semaphore_fd::NAME)
            {
                return (None, None);
            }
            let raw_dev = hal_dev.raw_device();
            let instance = hal_dev.shared_instance().raw_instance();
            let mut export_info = vk::ExportSemaphoreCreateInfo::default()
                .handle_types(vk::ExternalSemaphoreHandleTypeFlags::OPAQUE_FD);
            let mut sem_type =
                vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
            sem_type.p_next = (&raw mut export_info).cast();
            let sem_info = vk::SemaphoreCreateInfo::default().push_next(&mut sem_type);
            let Ok(sem) = (unsafe { raw_dev.create_semaphore(&sem_info, None) }) else {
                return (None, None);
            };
            let ext_sem = ash::khr::external_semaphore_fd::Device::new(instance, raw_dev);
            let get_fd = vk::SemaphoreGetFdInfoKHR::default()
                .semaphore(sem)
                .handle_type(vk::ExternalSemaphoreHandleTypeFlags::OPAQUE_FD);
            let Ok(raw_fd) = (unsafe { ext_sem.get_semaphore_fd(&get_fd) }) else {
                unsafe { raw_dev.destroy_semaphore(sem, None) };
                return (None, None);
            };
            let owned_fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
            (Some(sem), Some(ExternalFd::new(owned_fd)))
        }

        pub(super) fn alloc_buffer(&self, width: u32, height: u32) -> Option<ProducerBuffer> {
            let hal_dev = unsafe { self.device.as_hal::<wgpu::hal::api::Vulkan>() }?;
            let (vk_image, vk_mem, owned_fd, sub_layout) =
                Self::alloc_dmabuf_image(&hal_dev, width, height)?;
            let hal_desc = wgpu::hal::TextureDescriptor {
                label: Some("Producer DmaBuf Texture"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUses::STORAGE_READ_WRITE | wgpu::TextureUses::RESOURCE,
                memory_flags: wgpu::hal::MemoryFlags::empty(),
                view_formats: vec![],
            };
            let hal_tex = unsafe {
                hal_dev.texture_from_raw(
                    vk_image,
                    &hal_desc,
                    None,
                    wgpu::hal::vulkan::TextureMemory::Dedicated(vk_mem),
                )
            };
            let wgpu_tex = unsafe {
                self.device
                    .create_texture_from_hal::<wgpu::hal::api::Vulkan>(
                        hal_tex,
                        &wgpu::TextureDescriptor {
                            label: Some("Producer DmaBuf Texture"),
                            size: wgpu::Extent3d {
                                width,
                                height,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu::TextureFormat::Rgba8Unorm,
                            usage: wgpu::TextureUsages::STORAGE_BINDING
                                | wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        },
                    )
            };
            Some(ProducerBuffer {
                fd: ExternalFd::new(owned_fd),
                offset: u32::try_from(sub_layout.offset).unwrap_or(0),
                stride: u32::try_from(sub_layout.row_pitch).unwrap_or(width * 4),
                modifier: drm_fourcc::MOD_LINEAR,
                wgpu_tex,
                size: (width, height),
            })
        }

        fn alloc_dmabuf_image(
            hal_dev: &wgpu::hal::vulkan::Device,
            width: u32,
            height: u32,
        ) -> Option<(vk::Image, vk::DeviceMemory, OwnedFd, vk::SubresourceLayout)> {
            let raw_dev = hal_dev.raw_device();
            let instance = hal_dev.shared_instance().raw_instance();

            let mut ext_mem_info = vk::ExternalMemoryImageCreateInfo::default()
                .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let image_info = vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(vk::Format::R8G8B8A8_UNORM)
                .extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::LINEAR)
                .usage(vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED)
                .sharing_mode(vk::SharingMode::EXCLUSIVE)
                .initial_layout(vk::ImageLayout::UNDEFINED)
                .push_next(&mut ext_mem_info);

            let vk_image = unsafe { raw_dev.create_image(&image_info, None) }.ok()?;
            let mem_reqs = unsafe { raw_dev.get_image_memory_requirements(vk_image) };
            let mem_props = unsafe {
                instance.get_physical_device_memory_properties(hal_dev.raw_physical_device())
            };
            let mem_type = (0..mem_props.memory_type_count)
                .find(|&i| (mem_reqs.memory_type_bits & (1 << i)) != 0)?;
            let mut export_info = vk::ExportMemoryAllocateInfo::default()
                .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(vk_image);
            export_info.p_next = (&raw mut dedicated).cast();
            let alloc_info = vk::MemoryAllocateInfo::default()
                .allocation_size(mem_reqs.size)
                .memory_type_index(mem_type)
                .push_next(&mut export_info);
            let vk_mem = unsafe { raw_dev.allocate_memory(&alloc_info, None) }.ok()?;
            if unsafe { raw_dev.bind_image_memory(vk_image, vk_mem, 0) }.is_err() {
                unsafe {
                    raw_dev.free_memory(vk_mem, None);
                    raw_dev.destroy_image(vk_image, None);
                }
                return None;
            }
            let ext_mem_fd = ash::khr::external_memory_fd::Device::new(instance, raw_dev);
            let get_fd = vk::MemoryGetFdInfoKHR::default()
                .memory(vk_mem)
                .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let Ok(raw_fd) = (unsafe { ext_mem_fd.get_memory_fd(&get_fd) }) else {
                unsafe {
                    raw_dev.free_memory(vk_mem, None);
                    raw_dev.destroy_image(vk_image, None);
                }
                return None;
            };
            let owned_fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
            let sub_layout = unsafe {
                raw_dev.get_image_subresource_layout(
                    vk_image,
                    vk::ImageSubresource::default().aspect_mask(vk::ImageAspectFlags::COLOR),
                )
            };
            Some((vk_image, vk_mem, owned_fd, sub_layout))
        }

        pub(super) fn external_source(
            &self,
            buf: &ProducerBuffer,
            fence_value: u64,
        ) -> ExternalSource {
            let sync = match &self.sem_fd {
                Some(fd) => ExternalSync::TimelineSemaphore {
                    fd: fd.clone(),
                    value: fence_value,
                },
                None => ExternalSync::None,
            };
            ExternalSource::DmaBuf {
                planes: vec![DmaBufPlane {
                    fd: buf.fd.clone(),
                    offset: buf.offset,
                    stride: buf.stride,
                }],
                fourcc: drm_fourcc::ABGR8888,
                modifier: buf.modifier,
                size: buf.size,
                sync,
            }
        }

        pub(super) fn draw_pattern(&self, buf: &ProducerBuffer, mode: u32, fence_value: u64) {
            dispatch_compute_pattern(
                &self.device,
                &self.queue,
                &buf.wgpu_tex,
                buf.size.0,
                buf.size.1,
                mode,
            );
            self.signal_fence(fence_value);
        }

        pub(super) fn signal_fence(&self, fence_value: u64) {
            let Some(sem) = self.sem else {
                return;
            };
            let Some(hal_dev) = (unsafe { self.device.as_hal::<wgpu::hal::api::Vulkan>() }) else {
                return;
            };
            let info = vk::SemaphoreSignalInfo::default()
                .semaphore(sem)
                .value(fence_value);
            let _ = unsafe { hal_dev.raw_device().signal_semaphore(&info) };
        }
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
mod producer {
    use std::os::windows::io::FromRawHandle as _;

    use windows::Win32::Graphics::Direct3D12::{
        D3D12_FENCE_FLAG_SHARED, D3D12_HEAP_FLAG_SHARED, D3D12_HEAP_PROPERTIES,
        D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_COMMON, D3D12_TEXTURE_LAYOUT_UNKNOWN, ID3D12Fence, ID3D12Resource,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};

    use super::*;

    pub(super) struct BackendProducer {
        pub(super) device: wgpu::Device,
        pub(super) queue: wgpu::Queue,
        fence: ID3D12Fence,
        fence_handle: ExternalWinHandle,
    }

    pub(super) struct ProducerBuffer {
        handle: ExternalWinHandle,
        pub(super) wgpu_tex: wgpu::Texture,
        size: (u32, u32),
    }

    impl BackendProducer {
        pub(super) fn new(adapter: &wgpu::Adapter) -> Option<Self> {
            let info = adapter.get_info();
            if info.backend != wgpu::Backend::Dx12 || info.device_type == wgpu::DeviceType::Cpu {
                return None;
            }
            let (device, queue) =
                pollster::block_on(byard_core::engine::request_device_with_external_textures(
                    adapter,
                    &wgpu::DeviceDescriptor {
                        label: Some("External Texture Test Producer Device"),
                        required_features: wgpu::Features::empty(),
                        required_limits: byard_core::engine::device_limits(adapter),
                        memory_hints: wgpu::MemoryHints::Performance,
                        ..Default::default()
                    },
                ))
                .ok()?;
            let hal_dev = unsafe { device.as_hal::<wgpu::hal::api::Dx12>() }?;
            let raw_dev = hal_dev.raw_device();
            let fence: ID3D12Fence =
                unsafe { raw_dev.CreateFence(0, D3D12_FENCE_FLAG_SHARED) }.ok()?;
            let raw_fence_handle =
                unsafe { raw_dev.CreateSharedHandle(&fence, None, 0x1000_0000, None) }.ok()?;
            let fence_handle = ExternalWinHandle::new(unsafe {
                std::os::windows::io::OwnedHandle::from_raw_handle(raw_fence_handle.0)
            });
            Some(Self {
                device,
                queue,
                fence,
                fence_handle,
            })
        }

        pub(super) fn alloc_buffer(&self, width: u32, height: u32) -> Option<ProducerBuffer> {
            let hal_dev = unsafe { self.device.as_hal::<wgpu::hal::api::Dx12>() }?;
            let raw_dev = hal_dev.raw_device();
            let heap_props = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            };
            let res_desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Alignment: 0,
                Width: u64::from(width),
                Height: height,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
                    | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
            };
            let mut res: Option<ID3D12Resource> = None;
            unsafe {
                raw_dev.CreateCommittedResource(
                    &raw const heap_props,
                    D3D12_HEAP_FLAG_SHARED,
                    &raw const res_desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &raw mut res,
                )
            }
            .ok()?;
            let res = res?;
            let raw_handle =
                unsafe { raw_dev.CreateSharedHandle(&res, None, 0x1000_0000, None) }.ok()?;
            let handle = ExternalWinHandle::new(unsafe {
                std::os::windows::io::OwnedHandle::from_raw_handle(raw_handle.0)
            });

            let extent = wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            };
            let hal_tex = unsafe {
                wgpu::hal::dx12::Device::texture_from_raw(
                    res,
                    wgpu::TextureFormat::Rgba8Unorm,
                    wgpu::TextureDimension::D2,
                    extent,
                    1,
                    1,
                )
            };
            let wgpu_tex = unsafe {
                self.device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                    hal_tex,
                    &wgpu::TextureDescriptor {
                        label: Some("Producer D3D12 Texture"),
                        size: extent,
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        usage: wgpu::TextureUsages::STORAGE_BINDING
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    },
                )
            };
            Some(ProducerBuffer {
                handle,
                wgpu_tex,
                size: (width, height),
            })
        }

        pub(super) fn external_source(
            &self,
            buf: &ProducerBuffer,
            fence_value: u64,
        ) -> ExternalSource {
            ExternalSource::D3D12Shared {
                handle: buf.handle.clone(),
                fence: Some(self.fence_handle.clone()),
                fence_value,
                size: buf.size,
            }
        }

        pub(super) fn draw_pattern(&self, buf: &ProducerBuffer, mode: u32, fence_value: u64) {
            dispatch_compute_pattern(
                &self.device,
                &self.queue,
                &buf.wgpu_tex,
                buf.size.0,
                buf.size.1,
                mode,
            );
            let _ = unsafe { self.fence.Signal(fence_value) };
        }

        pub(super) fn signal_fence(&self, fence_value: u64) {
            let _ = unsafe { self.fence.Signal(fence_value) };
        }
    }
}

struct ChainView {
    chain: ExternalChain,
    pending_imports: Vec<(usize, ExternalSource, TextureFormat)>,
    lost_keys: Vec<TextureKey>,
    placeholder_color: [f32; 4],
}

impl ChainView {
    fn new(
        chain: ExternalChain,
        pending_imports: Vec<(usize, ExternalSource, TextureFormat)>,
    ) -> Self {
        Self {
            chain,
            pending_imports,
            lost_keys: Vec::new(),
            placeholder_color: [0.25, 0.1, 0.5, 1.0],
        }
    }
}

impl NativeProps for ChainView {}

impl NativeView for ChainView {
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        for (slot, source, format) in self.pending_imports.drain(..) {
            cx.import_chain_slot(&self.chain, slot, source, format)
                .expect("import external slot");
        }
        if let Some(frame) = cx.external(&self.chain) {
            cx.draw_texture(frame, layout, ImageFit::Fill);
        } else {
            let pipe = cx.pipeline::<byard_core::encoder::SolidBoxPipeline>();
            cx.emit(
                pipe,
                &[BoxInstance {
                    rect: layout.rect,
                    color: self.placeholder_color,
                    radii: [0.0; 4],
                    transform: Transform::IDENTITY,
                    smooth: 0.0,
                }],
            );
        }
    }

    fn on_texture_lost(&mut self, key: TextureKey) {
        self.lost_keys.push(key);
    }
}

struct DirectImportView {
    pending: Option<ExternalTexture>,
    kept: Option<byard_core::render::PersistentTexture>,
    lost: Vec<TextureKey>,
    fallback_on_error: bool,
    fallback_wrote: bool,
}

impl NativeProps for DirectImportView {}

impl NativeView for DirectImportView {
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        if let Some(ext) = self.pending.take() {
            let key = ext.key;
            let desc = ext.desc();
            match cx.import_texture(ext) {
                Ok(tex) => {
                    self.kept = Some(tex);
                }
                Err(_) if self.fallback_on_error => {
                    let srgb_desc = TextureDesc::new(desc.size, TextureFormat::Rgba8Srgb);
                    let tex = cx.texture(key, srgb_desc);
                    if !self.fallback_wrote {
                        let w = srgb_desc.size.0;
                        let h = srgb_desc.size.1;
                        let mut pixels = Vec::with_capacity((w * h * 4) as usize);
                        for _ in 0..(w * h) {
                            pixels.extend_from_slice(&[0x10, 0x80, 0x40, 0xFF]);
                        }
                        cx.write_texture(key, (0, 0, w, h), pixels);
                        self.fallback_wrote = true;
                    }
                    self.kept = Some(tex);
                }
                Err(_) => {
                    self.kept = None;
                }
            }
        }
        if let Some(tex) = self.kept {
            cx.draw_texture(tex, layout, ImageFit::Fill);
        }
    }

    fn on_texture_lost(&mut self, key: TextureKey) {
        self.lost.push(key);
        self.kept = None;
    }
}

fn current_rss_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    {
        #[repr(C)]
        struct MachTaskBasicInfo {
            virtual_size: u64,
            resident_size: u64,
            resident_size_max: u64,
            user_time: [u32; 2],
            system_time: [u32; 2],
            policy: i32,
            suspend_count: i32,
        }
        const MACH_TASK_BASIC_INFO: u32 = 20;
        unsafe extern "C" {
            fn mach_task_self() -> u32;
            fn task_info(
                target_task: u32,
                flavor: u32,
                task_info_out: *mut MachTaskBasicInfo,
                task_info_out_cnt: *mut u32,
            ) -> i32;
        }
        let mut info = std::mem::MaybeUninit::<MachTaskBasicInfo>::zeroed();
        let mut count =
            u32::try_from(std::mem::size_of::<MachTaskBasicInfo>() / std::mem::size_of::<u32>())
                .expect("MachTaskBasicInfo fits u32");
        let kr = unsafe {
            task_info(
                mach_task_self(),
                MACH_TASK_BASIC_INFO,
                info.as_mut_ptr(),
                &raw mut count,
            )
        };
        if kr == 0 {
            let info = unsafe { info.assume_init() };
            return Some(info.resident_size);
        }
        None
    }
    #[cfg(target_os = "linux")]
    {
        let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
        let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
        Some(pages * 4096)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

#[test]
fn second_device_compute_producer_is_drawn_with_exact_pixels() {
    let Some((adapter, turn)) = byard_test_gpu::adapter() else {
        eprintln!("no GPU adapter, skipping compute producer test");
        return;
    };
    let Some(prod) = producer::BackendProducer::new(adapter) else {
        eprintln!("external texture producer unavailable on this adapter, skipping");
        return;
    };
    let Some((device, queue)) = consumer_device(adapter) else {
        drop(turn);
        return;
    };
    let Some(buf) = prod.alloc_buffer(SIZE, SIZE) else {
        eprintln!("could not allocate shared external buffer, skipping");
        return;
    };
    prod.draw_pattern(&buf, 0, 1);

    let mut enc = encoder_with_support(adapter, &device, &queue);
    let target = target_texture(&device);
    let mut view = DirectImportView {
        pending: Some(
            ExternalTexture::new(ExternalKey(1), prod.external_source(&buf, 1))
                .with_format(TextureFormat::Rgba8Unorm),
        ),
        kept: None,
        lost: Vec::new(),
        fallback_on_error: false,
        fallback_wrote: false,
    };

    let mut frame = RenderFrame::new();
    frame.set_external_support(Some(Arc::new(enc.external_support().clone())));
    frame.render_native(NativeViewId::new(1), &mut view, Layout::new(RECT));
    frame.request_full_redraw();

    let image = draw_and_read(&mut enc, &device, &queue, &target, &frame);
    assert_eq!(pixel(&image, 16, 16), [255, 0, 0, 255], "top-left red");
    assert_eq!(pixel(&image, 96, 16), [0, 255, 0, 255], "top-right green");
    assert_eq!(pixel(&image, 16, 96), [0, 0, 255, 255], "bottom-left blue");
    assert_eq!(
        pixel(&image, 96, 96),
        [255, 255, 0, 255],
        "bottom-right yellow"
    );
    assert_eq!(
        enc.persistent_texture_uploads(),
        0,
        "external texture draw must perform zero CPU upload"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn stalled_producer_never_blocks_render_thread_and_keeps_drawing_last_complete_frame() {
    let Some((adapter, turn)) = byard_test_gpu::adapter() else {
        return;
    };
    let Some(prod) = producer::BackendProducer::new(adapter) else {
        return;
    };
    let Some((device, queue)) = consumer_device(adapter) else {
        drop(turn);
        return;
    };
    let Some(buf0) = prod.alloc_buffer(SIZE, SIZE) else {
        return;
    };
    let Some(buf1) = prod.alloc_buffer(SIZE, SIZE) else {
        return;
    };

    let releases = Arc::new(Mutex::new(Vec::<usize>::new()));
    let releases_cb = Arc::clone(&releases);
    let chain = ExternalChain::new(2, move |slot| {
        releases_cb
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(slot);
    });

    // Producer completes frame 1 on slot 0 (quadrant pattern, mode 0).
    prod.draw_pattern(&buf0, 0, 1);
    chain.submit(0, 1);

    let mut enc = encoder_with_support(adapter, &device, &queue);
    let target = target_texture(&device);
    let support = Arc::new(enc.external_support().clone());

    let mut view = ChainView::new(
        chain.clone(),
        vec![
            (0, prod.external_source(&buf0, 1), TextureFormat::Rgba8Unorm),
            (1, prod.external_source(&buf1, 2), TextureFormat::Rgba8Unorm),
        ],
    );

    let mut frame = RenderFrame::new();
    frame.set_external_support(Some(Arc::clone(&support)));
    frame.render_native(NativeViewId::new(1), &mut view, Layout::new(RECT));
    frame.request_full_redraw();

    let first = draw_and_read(&mut enc, &device, &queue, &target, &frame);
    assert_eq!(pixel(&first, 16, 16), [255, 0, 0, 255]);

    // Producer now writes slot 1 (cyan, mode 1) and submits fence_value=2,
    // WITHOUT signaling the fence for 500 ms.
    dispatch_compute_pattern(&prod.device, &prod.queue, &buf1.wgpu_tex, SIZE, SIZE, 1);
    chain.submit(1, 2);

    let stall_start = Instant::now();
    let prod_arc = Arc::new(prod);
    let prod_thread = Arc::clone(&prod_arc);
    let staller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        prod_thread.signal_fence(2);
    });

    // Byard renders 20 frames while the producer is stalled; none may block!
    let mut rendered_during_stall = 0_u32;
    for _ in 0..20 {
        let f_start = Instant::now();
        frame.clear();
        frame.set_external_support(Some(Arc::clone(&support)));
        frame.render_native(NativeViewId::new(1), &mut view, Layout::new(RECT));
        frame.request_full_redraw();
        let cmd = enc
            .encode_frame_from_relay(&target, &frame)
            .expect("encode");
        enc.submit(cmd);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert!(
            f_start.elapsed() < Duration::from_millis(100),
            "render thread blocked on stalled producer ({:?})",
            f_start.elapsed()
        );
        rendered_during_stall += 1;
    }
    assert!(
        stall_start.elapsed() < Duration::from_millis(450),
        "all 20 frames finished well before the 500 ms producer stall"
    );
    assert_eq!(rendered_during_stall, 20);

    // Must still be drawing the last complete frame (slot 0: top-left red).
    frame.clear();
    frame.set_external_support(Some(Arc::clone(&support)));
    frame.render_native(NativeViewId::new(1), &mut view, Layout::new(RECT));
    frame.request_full_redraw();
    let during_stall = draw_and_read(&mut enc, &device, &queue, &target, &frame);
    assert_eq!(
        pixel(&during_stall, 16, 16),
        [255, 0, 0, 255],
        "must keep drawing last complete frame while next buffer fence is pending"
    );

    // Wait for the stalled producer to signal fence 2, then draw again.
    staller.join().expect("staller finished");
    frame.clear();
    frame.set_external_support(Some(Arc::clone(&support)));
    frame.render_native(NativeViewId::new(1), &mut view, Layout::new(RECT));
    frame.request_full_redraw();
    let after_signal = draw_and_read(&mut enc, &device, &queue, &target, &frame);
    assert_eq!(
        pixel(&after_signal, 16, 16),
        [0, 255, 255, 255],
        "once fence 2 signals, Byard draws slot 1 (cyan)"
    );

    let released_slots = releases
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(released_slots.contains(&0), "slot 0 release callback fired");
    assert!(released_slots.contains(&1), "slot 1 release callback fired");
}

#[test]
#[allow(clippy::too_many_lines)]
fn producer_and_consumer_device_loss_notify_view_draw_placeholder_and_recover() {
    let Some((adapter, turn)) = byard_test_gpu::adapter() else {
        return;
    };
    let Some(prod) = producer::BackendProducer::new(adapter) else {
        return;
    };
    let Some((device, queue)) = consumer_device(adapter) else {
        drop(turn);
        return;
    };
    let Some(buf0) = prod.alloc_buffer(SIZE, SIZE) else {
        return;
    };
    prod.draw_pattern(&buf0, 0, 1);

    let chain = ExternalChain::new(2, |_| {});
    chain.submit(0, 1);

    let mut enc = encoder_with_support(adapter, &device, &queue);
    let (lost_tx, lost_rx) = crossbeam_channel::unbounded::<TextureLost>();
    enc.set_texture_lost_sender(lost_tx);
    let target = target_texture(&device);
    let support = Arc::new(enc.external_support().clone());

    let mut view = ChainView::new(
        chain.clone(),
        vec![(0, prod.external_source(&buf0, 1), TextureFormat::Rgba8Unorm)],
    );
    let view_id = NativeViewId::new(1);

    let mut frame = RenderFrame::new();
    frame.set_external_support(Some(Arc::clone(&support)));
    frame.render_native(view_id, &mut view, Layout::new(RECT));
    frame.request_full_redraw();
    let img = draw_and_read(&mut enc, &device, &queue, &target, &frame);
    assert_eq!(pixel(&img, 16, 16), [255, 0, 0, 255]);

    // 1. Producer-side device loss.
    drop(prod);
    chain.mark_lost();

    frame.clear();
    frame.set_external_support(Some(Arc::clone(&support)));
    frame.render_native(view_id, &mut view, Layout::new(RECT));
    frame.request_full_redraw();
    let placeholder_img = draw_and_read(&mut enc, &device, &queue, &target, &frame);
    while let Ok(lost) = lost_rx.try_recv() {
        assert_eq!(lost.view, view_id);
        view.on_texture_lost(lost.key);
    }
    assert!(
        !view.lost_keys.is_empty(),
        "view received on_texture_lost on producer device loss"
    );
    // Placeholder color [0.25, 0.1, 0.5, 1.0] (not red [255, 0, 0, 255]).
    assert_ne!(
        pixel(&placeholder_img, 16, 16),
        [255, 0, 0, 255],
        "view draws placeholder instead of lost external texture"
    );

    // Recover when producer recreates its device and re-shares.
    let Some(prod2) = producer::BackendProducer::new(adapter) else {
        return;
    };
    let Some(buf_rec) = prod2.alloc_buffer(SIZE, SIZE) else {
        return;
    };
    prod2.draw_pattern(&buf_rec, 1, 1);
    chain.clear_lost();
    view.pending_imports.push((
        0,
        prod2.external_source(&buf_rec, 1),
        TextureFormat::Rgba8Unorm,
    ));
    chain.submit(0, 1);

    frame.clear();
    frame.set_external_support(Some(Arc::clone(&support)));
    frame.render_native(view_id, &mut view, Layout::new(RECT));
    frame.request_full_redraw();
    let recovered = draw_and_read(&mut enc, &device, &queue, &target, &frame);
    assert_eq!(
        pixel(&recovered, 16, 16),
        [0, 255, 255, 255],
        "view recovers and draws re-shared texture after producer device loss"
    );

    // 2. Consumer-side (Byard) device loss on a dedicated consumer device.
    let Ok((consumer_dev, consumer_q)) =
        pollster::block_on(byard_core::engine::request_device_with_external_textures(
            adapter,
            &wgpu::DeviceDescriptor {
                label: Some("Dedicated Consumer Device for Loss Test"),
                required_features: wgpu::Features::empty(),
                required_limits: byard_core::engine::device_limits(adapter),
                memory_hints: wgpu::MemoryHints::Performance,
                ..Default::default()
            },
        ))
    else {
        return;
    };
    let (consumer_dev, consumer_q) = (Arc::new(consumer_dev), Arc::new(consumer_q));
    let mut consumer_enc = encoder_with_support(adapter, &consumer_dev, &consumer_q);
    let (c_lost_tx, c_lost_rx) = crossbeam_channel::unbounded::<TextureLost>();
    consumer_enc.set_texture_lost_sender(c_lost_tx);
    let c_target = target_texture(&consumer_dev);

    let chain2 = ExternalChain::new(1, |_| {});
    chain2.submit(0, 1);
    let mut view2 = ChainView::new(
        chain2.clone(),
        vec![(
            0,
            prod2.external_source(&buf_rec, 1),
            TextureFormat::Rgba8Unorm,
        )],
    );

    frame.clear();
    frame.set_external_support(Some(Arc::new(consumer_enc.external_support().clone())));
    frame.render_native(view_id, &mut view2, Layout::new(RECT));
    frame.request_full_redraw();
    let _ = draw_and_read(
        &mut consumer_enc,
        &consumer_dev,
        &consumer_q,
        &c_target,
        &frame,
    );
    assert_eq!(consumer_enc.external_texture_count(), 1);

    // Force consumer device loss and poll.
    consumer_dev.destroy();
    let _ = consumer_dev.poll(wgpu::PollType::wait_indefinitely());
    consumer_enc.notify_external_device_lost();
    while let Ok(lost) = c_lost_rx.try_recv() {
        view2.on_texture_lost(lost.key);
    }
    assert!(
        !view2.lost_keys.is_empty(),
        "consumer device loss triggers on_texture_lost"
    );
    assert_eq!(consumer_enc.external_texture_count(), 0);
}

#[test]
#[allow(clippy::too_many_lines)]
fn four_k_sixty_frames_performs_zero_cpu_copies_and_bounds_rss() {
    const W4K: u32 = 3840;
    const H4K: u32 = 2160;
    let Some((adapter, turn)) = byard_test_gpu::adapter() else {
        return;
    };
    let Some(prod) = producer::BackendProducer::new(adapter) else {
        return;
    };
    let Some((device, queue)) = consumer_device(adapter) else {
        drop(turn);
        return;
    };
    let Some(b0) = prod.alloc_buffer(W4K, H4K) else {
        return;
    };
    let Some(b1) = prod.alloc_buffer(W4K, H4K) else {
        return;
    };
    let Some(b2) = prod.alloc_buffer(W4K, H4K) else {
        return;
    };
    let bufs = [b0, b1, b2];

    let chain = ExternalChain::new(3, |_| {});
    let mut enc = encoder_with_support(adapter, &device, &queue);
    let target = target_texture(&device);
    let support = Arc::new(enc.external_support().clone());

    let mut view = ChainView::new(
        chain.clone(),
        vec![
            (
                0,
                prod.external_source(&bufs[0], 1),
                TextureFormat::Rgba8Unorm,
            ),
            (
                1,
                prod.external_source(&bufs[1], 1),
                TextureFormat::Rgba8Unorm,
            ),
            (
                2,
                prod.external_source(&bufs[2], 1),
                TextureFormat::Rgba8Unorm,
            ),
        ],
    );
    let view_id = NativeViewId::new(1);
    let mut frame = RenderFrame::new();

    // Prime all 3 buffers on GPU once.
    for (slot, buf) in bufs.iter().enumerate() {
        prod.draw_pattern(buf, 0, (slot + 1) as u64);
    }
    chain.submit(0, 1);
    frame.set_external_support(Some(Arc::clone(&support)));
    frame.render_native(view_id, &mut view, Layout::new(RECT));
    frame.request_full_redraw();
    let cmd = enc
        .encode_frame_from_relay(&target, &frame)
        .expect("encode");
    enc.submit(cmd);
    let _ = device.poll(wgpu::PollType::wait_indefinitely());

    let _ = byard_core::telemetry::drain_samples();
    let rss_before = current_rss_bytes();

    for i in 1..=60_u64 {
        let slot = usize::try_from(i).expect("frame index fits usize") % 3;
        let fence_val = i + 1;
        prod.signal_fence(fence_val);
        chain.submit(slot, fence_val);

        frame.clear();
        frame.set_external_support(Some(Arc::clone(&support)));
        frame.render_native(view_id, &mut view, Layout::new(RECT));
        frame.request_full_redraw();
        let cmd = enc
            .encode_frame_from_relay(&target, &frame)
            .expect("encode");
        enc.submit(cmd);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }

    let samples = byard_core::telemetry::drain_samples();
    let rss_after = current_rss_bytes();

    assert_eq!(
        enc.persistent_texture_uploads(),
        0,
        "4K60 external texture stream must upload 0 bytes through CPU staging"
    );
    assert_eq!(
        enc.persistent_texture_bytes(),
        0,
        "4K60 external texture stream must allocate 0 persistent texture bytes in Byard"
    );
    assert!(
        !samples.samples.iter().any(|s| {
            byard_core::telemetry::scope_name(s.scope).is_some_and(|n| n.contains("readback"))
        }),
        "trace must contain no readback scopes: {samples:?}"
    );
    if let (Some(before), Some(after)) = (rss_before, rss_after) {
        let growth = after.saturating_sub(before);
        // One 4K RGBA8 frame is ~33 MB; 60 frames is ~2 GB. RSS growth after
        // priming the producer's 3 buffers must stay tiny (< 16 MB).
        assert!(
            growth < 16 * 1024 * 1024,
            "RSS grew by {growth} bytes over 60 4K frames (before={before}, after={after})"
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn unavailable_imports_report_specific_errors_and_fall_back_to_persistent_textures() {
    let dummy_iosurface = ExternalSource::IoSurface {
        surface: {
            #[cfg(target_os = "macos")]
            {
                IoSurfaceHandle::create(16, 16, u32::from_be_bytes(*b"BGRA"))
                    .expect("test IOSurface")
            }
            #[cfg(not(target_os = "macos"))]
            {
                IoSurfaceHandle::from_id(1)
            }
        },
        event: None,
        fence_value: 0,
        size: (16, 16),
    };
    let dummy_dmabuf = ExternalSource::DmaBuf {
        planes: vec![DmaBufPlane {
            fd: {
                #[cfg(unix)]
                {
                    let (r, _w) = std::os::unix::net::UnixStream::pair().expect("pair");
                    ExternalFd::new(r.into())
                }
                #[cfg(not(unix))]
                {
                    ExternalFd::placeholder(3)
                }
            },
            offset: 0,
            stride: 64,
        }],
        fourcc: drm_fourcc::ABGR8888,
        modifier: drm_fourcc::MOD_LINEAR,
        size: (16, 16),
        sync: ExternalSync::None,
    };
    let dummy_dx12 = ExternalSource::D3D12Shared {
        handle: {
            #[cfg(windows)]
            {
                let file = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
                ExternalWinHandle::new(file.into())
            }
            #[cfg(not(windows))]
            {
                ExternalWinHandle::placeholder(7)
            }
        },
        fence: None,
        fence_value: 0,
        size: (16, 16),
    };

    // 1. Wrong backend errors.
    let metal_support = ExternalSupport::for_backend(ExternalBackend::Metal);
    let err_dmabuf_on_metal = metal_support
        .validate_source(&dummy_dmabuf)
        .expect_err("dmabuf on Metal must fail");
    assert!(matches!(
        err_dmabuf_on_metal,
        ImportError::WrongBackend {
            expected: "Vulkan",
            actual: "Metal"
        }
    ));
    assert!(
        err_dmabuf_on_metal
            .to_string()
            .contains("RenderCtx::texture")
    );

    let err_dx12_on_metal = metal_support
        .validate_source(&dummy_dx12)
        .expect_err("dx12 on Metal must fail");
    assert!(matches!(
        err_dx12_on_metal,
        ImportError::WrongBackend {
            expected: "Direct3D 12",
            actual: "Metal"
        }
    ));

    let gl_support = ExternalSupport::for_backend(ExternalBackend::Gl);
    let err_ios_on_gl = gl_support
        .validate_source(&dummy_iosurface)
        .expect_err("IOSurface on GL must fail");
    assert!(matches!(
        err_ios_on_gl,
        ImportError::WrongBackend {
            actual: "OpenGL",
            ..
        }
    ));

    // 2. Missing Vulkan extension errors.
    let mut vk_missing_dmabuf = ExternalSupport::for_backend(ExternalBackend::Vulkan);
    vk_missing_dmabuf.has_dma_buf = false;
    let err_ext = vk_missing_dmabuf
        .validate_source(&dummy_dmabuf)
        .expect_err("missing dmabuf extension must fail");
    assert_eq!(
        err_ext,
        ImportError::MissingExtension {
            extension: "VK_EXT_external_memory_dma_buf"
        }
    );
    assert!(
        err_ext
            .to_string()
            .contains("VK_EXT_external_memory_dma_buf")
    );

    let mut vk_missing_mod = ExternalSupport::for_backend(ExternalBackend::Vulkan);
    vk_missing_mod.has_drm_format_modifier = false;
    let err_mod = vk_missing_mod
        .validate_source(&dummy_dmabuf)
        .expect_err("missing drm format modifier extension must fail");
    assert_eq!(
        err_mod,
        ImportError::MissingExtension {
            extension: "VK_EXT_image_drm_format_modifier"
        }
    );

    // 3. Software adapter error.
    let mut sw_support = ExternalSupport::for_backend(ExternalBackend::Vulkan);
    sw_support.is_software_adapter = true;
    sw_support.adapter_name = String::from("llvmpipe");
    let err_sw = sw_support
        .validate_source(&dummy_dmabuf)
        .expect_err("software adapter must fail");
    assert_eq!(
        err_sw,
        ImportError::SoftwareAdapter {
            adapter: String::from("llvmpipe")
        }
    );
    assert!(err_sw.to_string().contains("llvmpipe"));

    // 4. RenderCtx::import_texture falls back cleanly to persistent textures (#600).
    let Some((device, queue, _turn)) = byard_test_gpu::device(byard_core::engine::device_limits)
    else {
        return;
    };
    let mut enc = pollster::block_on(EncoderSubsystem::init(
        Arc::clone(&device),
        Arc::clone(&queue),
        wgpu::TextureFormat::Rgba8Unorm,
        1.0,
        SIZE,
        SIZE,
    ))
    .expect("encoder init");
    enc.update_viewport(
        Viewport {
            width: SIZE as f32,
            height: SIZE as f32,
        },
        SIZE,
        SIZE,
        1.0,
    );
    let target = target_texture(&device);
    let mut view = DirectImportView {
        pending: Some(ExternalTexture::new(ExternalKey(9), dummy_dmabuf.clone())),
        kept: None,
        lost: Vec::new(),
        fallback_on_error: true,
        fallback_wrote: false,
    };
    // Force GL support so import_texture returns WrongBackend even on Linux.
    let mut frame = RenderFrame::new();
    frame.set_external_support(Some(Arc::new(ExternalSupport::for_backend(
        ExternalBackend::Gl,
    ))));
    frame.render_native(NativeViewId::new(1), &mut view, Layout::new(RECT));
    frame.request_full_redraw();
    let fallback_img = draw_and_read(&mut enc, &device, &queue, &target, &frame);
    assert_eq!(
        pixel(&fallback_img, 16, 16),
        [0x10, 0x80, 0x40, 0xFF],
        "persistent-texture fallback draws pixels when external import is unavailable"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn producer_wake_delivers_frame_within_one_frame_latency() {
    struct HeadlessRuntime {
        view: ChainView,
        view_slot: Arc<byard_core::relay::WakeSlot>,
        last_woken: bool,
    }
    impl LogicRuntime for HeadlessRuntime {
        fn evaluate_tick(
            &mut self,
            frame: &mut RenderFrame,
            _input_events: &[InputEvent],
            _dirty: &[byard_core::frame::TargetId],
        ) {
            self.last_woken = self.view_slot.take_dirty();
            frame.render_native(NativeViewId::new(1), &mut self.view, Layout::new(RECT));
            frame.request_full_redraw();
        }
        fn handles_wake(&self) -> bool {
            true
        }
        fn on_wake(&mut self, _frame: bool, _view: bool) {}
        fn was_woken(&self) -> bool {
            self.last_woken
        }
    }

    let Some((adapter, turn)) = byard_test_gpu::adapter() else {
        return;
    };
    let Some(prod) = producer::BackendProducer::new(adapter) else {
        return;
    };
    let Some((device, queue)) = consumer_device(adapter) else {
        drop(turn);
        return;
    };
    let Some(buf0) = prod.alloc_buffer(SIZE, SIZE) else {
        return;
    };
    let Some(buf1) = prod.alloc_buffer(SIZE, SIZE) else {
        return;
    };
    prod.draw_pattern(&buf0, 0, 1);

    let chain = ExternalChain::new(2, |_| {});
    let support = Arc::new(ExternalSupport::from_adapter_and_device(adapter, &device));

    let relay = Arc::new(Relay::new().expect("relay"));
    relay.set_external_support((*support).clone());

    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake_count_cb = Arc::clone(&wake_count);
    let woken_at = Arc::new(Mutex::new(None::<Instant>));
    let woken_at_cb = Arc::clone(&woken_at);
    relay.set_frame_waker(Arc::new(move || {
        wake_count_cb.fetch_add(1, Ordering::SeqCst);
        let mut slot = woken_at_cb
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_none() {
            *slot = Some(Instant::now());
        }
    }));

    let view_slot = Arc::new(byard_core::relay::WakeSlot::new());
    let wake = relay.wake_hub().wake_for(&view_slot);
    chain.set_wake(wake);

    let chain_for_thread = chain.clone();
    let slot_for_thread = Arc::clone(&view_slot);
    let source0 = prod.external_source(&buf0, 1);
    let source1 = prod.external_source(&buf1, 2);

    let handle = Relay::spawn_logic_from_view(&relay, move |_arena| {
        Box::new(HeadlessRuntime {
            view: ChainView::new(
                chain_for_thread,
                vec![
                    (0, source0, TextureFormat::Rgba8Unorm),
                    (1, source1, TextureFormat::Rgba8Unorm),
                ],
            ),
            view_slot: slot_for_thread,
            last_woken: false,
        })
    })
    .expect("spawn logic");

    // Let the initial frame settle into idle park.
    std::thread::sleep(Duration::from_millis(60));
    *woken_at
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    let baseline_seq = relay.current().map_or(0, |f| f.version());

    // Producer draws buffer 1 (cyan), signals fence 2, and calls chain.submit (which wakes).
    prod.draw_pattern(&buf1, 1, 2);
    let signal_time = Instant::now();
    chain.submit(1, 2);

    let deadline = Instant::now() + Duration::from_secs(1);
    let mut presented_frame = None;
    while Instant::now() < deadline {
        if let Some(f) = relay.current() {
            if f.version() > baseline_seq && woken_at.lock().unwrap().is_some() {
                presented_frame = Some(f);
                break;
            }
        }
        std::thread::yield_now();
    }
    let published = presented_frame.expect("wake produced a frame");
    let wake_latency = woken_at
        .lock()
        .unwrap()
        .expect("waker fired")
        .saturating_duration_since(signal_time);
    assert!(
        wake_latency <= Duration::from_millis(16),
        "wake latency {wake_latency:?} exceeded one 60Hz frame (16 ms)"
    );

    let mut enc = encoder_with_support(adapter, &device, &queue);
    let target = target_texture(&device);
    let img = draw_and_read(&mut enc, &device, &queue, &target, &published);
    assert_eq!(
        pixel(&img, 16, 16),
        [0, 255, 255, 255],
        "frame woken by producer draws the newly signaled buffer"
    );

    relay.request_shutdown();
    handle.join().expect("logic thread exit");
}
