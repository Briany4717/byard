//! Backend HAL interop, non-blocking fence checks, and lifetime management
//! for external GPU textures (RFC-0069 §10b).
//!
//! Only compiled when the `external-textures` feature is enabled.

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::sync::Arc;

use crate::render::external::{ExternalChainInner, ExternalSource, ImportError};
use crate::render::{NativeViewId, PersistentTextureId, TextureDesc, TextureFormat};

/// Non-blocking status of an external producer fence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FenceStatus {
    /// Producer GPU work has completed and the buffer is safe to sample.
    Signaled,
    /// Producer GPU work is still in flight; Byard must keep drawing the
    /// previous complete frame without waiting.
    Pending,
    /// The producer's fence or device entered a lost/error state.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Lost,
}

/// Platform-specific fence handle checked non-blockingly on the render thread.
enum BackendFence {
    #[cfg(target_os = "macos")]
    Metal(metal_impl::MetalSharedFence),
    #[cfg(target_os = "linux")]
    Vulkan(vulkan_impl::VulkanFence),
    #[cfg(target_os = "windows")]
    Dx12(dx12_impl::Dx12SharedFence),
    None,
}

impl BackendFence {
    fn status(&self, target_value: u64) -> FenceStatus {
        match self {
            #[cfg(target_os = "macos")]
            Self::Metal(fence) => fence.status(target_value),
            #[cfg(target_os = "linux")]
            Self::Vulkan(fence) => fence.status(target_value),
            #[cfg(target_os = "windows")]
            Self::Dx12(fence) => fence.status(target_value),
            Self::None => FenceStatus::Signaled,
        }
    }
}

/// One imported external GPU texture, its bind group, and its fence.
struct ImportedSlot {
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    desc: TextureDesc,
    fence: BackendFence,
}

struct StandaloneEntry {
    active: Option<ImportedSlot>,
    pending: Option<(ImportedSlot, u64)>,
}

/// Why the external texture store asks the GPU queue to notify a producer.
#[derive(Clone, Copy)]
pub enum BufferCompletion {
    /// The submission first sampled the buffer.
    Rendered,
    /// Byard has finished sampling the buffer and returned it to the producer.
    Released,
}

struct ChainEntry {
    chain: Arc<ExternalChainInner>,
    slots: Vec<Option<ImportedSlot>>,
    active_slot: Option<usize>,
    active_seq: u64,
}

/// Render-thread store of imported external textures and active swap chains.
pub struct ExternalTextureStore {
    standalone: HashMap<PersistentTextureId, StandaloneEntry>,
    chains: HashMap<PersistentTextureId, ChainEntry>,
    lost_notices: Vec<PersistentTextureId>,
    changed: bool,
}

impl Default for ExternalTextureStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ExternalTextureStore {
    /// An empty external texture store.
    #[must_use]
    pub fn new() -> Self {
        Self {
            standalone: HashMap::new(),
            chains: HashMap::new(),
            lost_notices: Vec::new(),
            changed: false,
        }
    }

    /// Starts a frame or round: clears the per-frame changed bit.
    pub fn begin_frame(&mut self) {
        self.changed = false;
    }

    /// Whether any external texture was imported, promoted, or switched slot
    /// since [`begin_frame`](Self::begin_frame).
    #[must_use]
    pub const fn changed_this_frame(&self) -> bool {
        self.changed
    }

    /// Returns the bind group to sample for `id`, if ready.
    #[must_use]
    pub fn get_bind_group(&self, id: PersistentTextureId) -> Option<&wgpu::BindGroup> {
        if let Some(entry) = self.standalone.get(&id) {
            return entry.active.as_ref().map(|s| &s.bind_group);
        }
        if let Some(chain) = self.chains.get(&id) {
            let slot = chain.active_slot?;
            return chain
                .slots
                .get(slot)
                .and_then(Option::as_ref)
                .map(|s| &s.bind_group);
        }
        None
    }

    /// Imports a standalone external texture under `id`.
    pub fn import_standalone(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        id: PersistentTextureId,
        format: TextureFormat,
        source: &ExternalSource,
    ) {
        let Ok(imported) = import_slot(device, layout, sampler, format, source) else {
            self.standalone.remove(&id);
            self.lost_notices.push(id);
            self.changed = true;
            return;
        };
        let target_val = fence_target(source);
        let ready = imported.fence.status(target_val);
        let entry = self
            .standalone
            .entry(id)
            .or_insert_with(|| StandaloneEntry {
                active: None,
                pending: None,
            });
        match ready {
            FenceStatus::Signaled => {
                entry.active = Some(imported);
                entry.pending = None;
                self.changed = true;
            }
            FenceStatus::Pending => {
                entry.pending = Some((imported, target_val));
            }
            FenceStatus::Lost => {
                self.standalone.remove(&id);
                self.lost_notices.push(id);
                self.changed = true;
            }
        }
    }

    /// Imports one buffer `slot` belonging to `chain` under `chain_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn import_chain_slot(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        chain_id: PersistentTextureId,
        slot: usize,
        format: TextureFormat,
        source: &ExternalSource,
        chain: &Arc<ExternalChainInner>,
    ) {
        if chain.is_lost()
            || (chain.retains_active_buffer()
                && self
                    .chains
                    .get(&chain_id)
                    .and_then(|entry| entry.slots.get(slot))
                    .is_some_and(Option::is_some))
        {
            return;
        }
        let imported = match import_slot(device, layout, sampler, format, source) {
            Ok(imported) => imported,
            Err(error) => {
                if chain.retains_active_buffer() {
                    crate::tell!("byard: external platform view: {error}");
                }
                chain.mark_lost();
                self.chains.remove(&chain_id);
                self.lost_notices.push(chain_id);
                self.changed = true;
                return;
            }
        };
        let entry = self.chains.entry(chain_id).or_insert_with(|| ChainEntry {
            chain: Arc::clone(chain),
            slots: (0..chain.buffer_count()).map(|_| None).collect(),
            active_slot: None,
            active_seq: 0,
        });
        if slot >= entry.slots.len() {
            entry.slots.resize_with(slot + 1, || None);
        }
        entry.slots[slot] = Some(imported);
    }

    /// Checks pending standalone fences, lost chains, and released chains non-blockingly.
    pub fn poll_pending(&mut self, queue: &wgpu::Queue) {
        let mut to_remove = Vec::new();
        for (&id, entry) in &mut self.standalone {
            if let Some((slot, target_val)) = entry.pending.take() {
                match slot.fence.status(target_val) {
                    FenceStatus::Signaled => {
                        entry.active = Some(slot);
                        self.changed = true;
                    }
                    FenceStatus::Pending => {
                        entry.pending = Some((slot, target_val));
                    }
                    FenceStatus::Lost => {
                        to_remove.push(id);
                    }
                }
            }
        }
        for id in to_remove {
            self.standalone.remove(&id);
            self.lost_notices.push(id);
            self.changed = true;
        }

        let mut lost_chains = Vec::new();
        let mut released_chains = Vec::new();
        for (&id, entry) in &self.chains {
            if entry.chain.is_released() {
                released_chains.push(id);
            } else if entry.chain.is_lost() {
                lost_chains.push(id);
            }
        }
        for id in released_chains {
            self.release(id, queue);
            self.changed = true;
        }
        for id in lost_chains {
            self.chains.remove(&id);
            self.lost_notices.push(id);
            self.changed = true;
        }
    }

    /// Resolves `chain_id` non-blockingly to its newest completed buffer,
    /// recording the producer notifications for `Queue::on_submitted_work_done`.
    pub fn resolve_chain(
        &mut self,
        chain_id: PersistentTextureId,
        device: &wgpu::Device,
        pending_completions: &mut Vec<(Arc<ExternalChainInner>, usize, BufferCompletion)>,
    ) {
        let Some(entry) = self.chains.get_mut(&chain_id) else {
            return;
        };
        if entry.chain.is_lost() {
            self.chains.remove(&chain_id);
            self.lost_notices.push(chain_id);
            self.changed = true;
            return;
        }

        // Stack-allocated candidate scan (chains are 2 or 3 buffers; support up
        // to 8 slots inline with zero heap allocation).
        let mut candidates: [(u64, usize, u64); 8] = [(0, 0, 0); 8];
        let mut count = 0_usize;
        let mut lost = false;

        {
            let mut state = entry.chain.lock_state();
            for (idx, sub) in state.slots.iter().enumerate() {
                if idx >= 8 || idx >= entry.slots.len() {
                    break;
                }
                if sub.seq > entry.active_seq && entry.slots[idx].is_some() {
                    candidates[count] = (sub.seq, idx, sub.fence_value);
                    count += 1;
                }
            }
            // Sort newest sequence first (insertion sort on <= 8 elements).
            for i in 1..count {
                let mut j = i;
                while j > 0 && candidates[j - 1].0 < candidates[j].0 {
                    candidates.swap(j - 1, j);
                    j -= 1;
                }
            }

            let mut chosen: Option<(u64, usize)> = None;
            for &(seq, idx, fence_val) in &candidates[..count] {
                let Some(slot_gpu) = entry.slots[idx].as_ref() else {
                    continue;
                };
                let status = if let Some(sub_sync) = state.slots[idx].sync.as_ref() {
                    check_external_sync(device, sub_sync)
                } else {
                    slot_gpu.fence.status(fence_val)
                };
                match status {
                    FenceStatus::Signaled => {
                        chosen = Some((seq, idx));
                        break;
                    }
                    FenceStatus::Pending => {
                        // Producer has not finished this buffer yet; do not
                        // wait, try the next older submission or keep active.
                    }
                    FenceStatus::Lost => {
                        lost = true;
                        break;
                    }
                }
            }

            if let Some((seq, idx)) = chosen {
                if entry.chain.retains_active_buffer() {
                    if let Some(previous) = entry.active_slot {
                        pending_completions.push((
                            Arc::clone(&entry.chain),
                            previous,
                            BufferCompletion::Released,
                        ));
                    }
                    // Any candidate older than `seq` was skipped without being
                    // sampled and can never be chosen once `active_seq` advances.
                    for &(cand_seq, cand_idx, _) in &candidates[..count] {
                        if cand_idx != idx && Some(cand_idx) != entry.active_slot && cand_seq < seq
                        {
                            pending_completions.push((
                                Arc::clone(&entry.chain),
                                cand_idx,
                                BufferCompletion::Released,
                            ));
                        }
                    }
                    pending_completions.push((
                        Arc::clone(&entry.chain),
                        idx,
                        BufferCompletion::Rendered,
                    ));
                } else {
                    pending_completions.push((
                        Arc::clone(&entry.chain),
                        idx,
                        BufferCompletion::Released,
                    ));
                }
                entry.active_seq = seq;
                entry.active_slot = Some(idx);
                state.active_slot = Some(idx);
                state.active_seq = seq;
                self.changed = true;
            }
        }

        if lost {
            entry.chain.mark_lost();
            self.chains.remove(&chain_id);
            self.lost_notices.push(chain_id);
            self.changed = true;
        }
    }

    /// Releases a single texture or chain belonging to `id`.
    pub fn release(&mut self, id: PersistentTextureId, queue: &wgpu::Queue) {
        if self.standalone.remove(&id).is_some() {
            self.changed = true;
        }
        if let Some(entry) = self.chains.remove(&id) {
            self.changed = true;
            if entry.chain.retains_active_buffer() {
                let mut to_release = [None; 8];
                let mut count = 0_usize;
                if let Some(slot) = entry.active_slot {
                    to_release[count] = Some(slot);
                    count += 1;
                }
                {
                    let state = entry.chain.lock_state();
                    for (idx, sub) in state.slots.iter().enumerate() {
                        if count >= to_release.len() {
                            break;
                        }
                        if sub.seq > entry.active_seq && Some(idx) != entry.active_slot {
                            to_release[count] = Some(idx);
                            count += 1;
                        }
                    }
                }
                if count > 0 {
                    queue.on_submitted_work_done(move || {
                        for slot in to_release.into_iter().take(count).flatten() {
                            entry.chain.notify_released(slot);
                        }
                    });
                }
            }
        }
    }

    /// Releases every external texture and chain owned by `view` at unmount.
    pub fn release_view(&mut self, view: NativeViewId) {
        self.standalone.retain(|id, _| id.view != view);
        self.chains.retain(|id, _| id.view != view);
    }

    /// Drops every imported external texture on GPU device loss and queues
    /// `on_texture_lost` notices for their owning views.
    pub fn handle_device_lost(&mut self) {
        for &id in self.standalone.keys() {
            self.lost_notices.push(id);
        }
        for (&id, entry) in &self.chains {
            entry.chain.mark_lost();
            self.lost_notices.push(id);
        }
        self.standalone.clear();
        self.chains.clear();
        if !self.lost_notices.is_empty() {
            self.changed = true;
        }
    }

    /// Drains pending lost notices generated since the previous drain.
    pub fn drain_lost(&mut self, mut notify: impl FnMut(PersistentTextureId)) {
        for id in self.lost_notices.drain(..) {
            notify(id);
        }
    }

    /// Number of active standalone textures plus chains currently held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.standalone.len() + self.chains.len()
    }

    /// Whether no external textures or chains are currently held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.standalone.is_empty() && self.chains.is_empty()
    }

    /// Total GPU memory footprint of imported external buffers currently bound
    /// (for inspection; owned by producers, not Byard's persistent budget).
    #[must_use]
    pub fn imported_bytes(&self) -> u64 {
        let s: u64 = self
            .standalone
            .values()
            .filter_map(|e| e.active.as_ref().map(|a| a.desc.bytes()))
            .sum();
        let c: u64 = self
            .chains
            .values()
            .flat_map(|c| c.slots.iter().flatten().map(|s| s.desc.bytes()))
            .sum();
        s + c
    }
}

/// Helper for tests and multi-device Rust producers: allocates a shared GPU
/// storage texture (`STORAGE_BINDING`) on `device` alongside an
/// [`ExternalSource`] ready to be imported by Byard.
#[doc(hidden)]
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "three cfg-gated platform branches for test producer allocation"
)]
pub fn allocate_shared_storage_texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
) -> Option<(wgpu::Texture, ExternalSource)> {
    #[cfg(target_os = "macos")]
    {
        use objc2_metal::{
            MTLDevice as _, MTLPixelFormat, MTLSharedEvent as _, MTLStorageMode,
            MTLTextureDescriptor, MTLTextureType, MTLTextureUsage,
        };
        let surface =
            crate::render::IoSurfaceHandle::create(width, height, u32::from_be_bytes(*b"RGBA"))?;
        let hal_dev = unsafe { device.as_hal::<wgpu::hal::api::Metal>() }?;
        let shared_event = hal_dev.raw_device().newSharedEvent()?;
        shared_event.setSignaledValue(1);
        let event_handle = crate::render::SharedEventHandle::from_event(&shared_event);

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
            device.create_texture_from_hal::<wgpu::hal::api::Metal>(
                hal_tex,
                &wgpu::TextureDescriptor {
                    label: Some("ByardCore - Shared Storage Texture"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::STORAGE_BINDING,
                    view_formats: &[],
                },
            )
        };
        Some((
            wgpu_tex,
            ExternalSource::IoSurface {
                surface,
                event: Some(event_handle),
                fence_value: 1,
                size: (width, height),
            },
        ))
    }
    #[cfg(target_os = "linux")]
    {
        use ash::vk;
        use std::os::fd::{FromRawFd as _, OwnedFd};

        let hal_dev = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }?;
        let exts = hal_dev.enabled_device_extensions();
        if !exts.contains(&ash::khr::external_memory_fd::NAME)
            || !exts.contains(&ash::ext::external_memory_dma_buf::NAME)
            || !exts.contains(&ash::ext::image_drm_format_modifier::NAME)
        {
            return None;
        }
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
        let hal_desc = wgpu::hal::TextureDescriptor {
            label: Some("ByardCore - Shared Storage Texture"),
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
            device.create_texture_from_hal::<wgpu::hal::api::Vulkan>(
                hal_tex,
                &wgpu::TextureDescriptor {
                    label: Some("ByardCore - Shared Storage Texture"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::STORAGE_BINDING,
                    view_formats: &[],
                },
            )
        };
        Some((
            wgpu_tex,
            ExternalSource::DmaBuf {
                planes: vec![crate::render::DmaBufPlane {
                    fd: crate::render::ExternalFd::new(owned_fd),
                    offset: u32::try_from(sub_layout.offset).unwrap_or(0),
                    stride: u32::try_from(sub_layout.row_pitch).unwrap_or(width * 4),
                }],
                fourcc: crate::render::drm_fourcc::ABGR8888,
                modifier: crate::render::drm_fourcc::MOD_LINEAR,
                size: (width, height),
                sync: crate::render::ExternalSync::None,
            },
        ))
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::io::FromRawHandle as _;
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_HEAP_FLAG_SHARED, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT,
            D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON,
            D3D12_TEXTURE_LAYOUT_UNKNOWN, ID3D12Resource,
        };
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
        };

        let hal_dev = unsafe { device.as_hal::<wgpu::hal::api::Dx12>() }?;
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
        let handle = crate::render::ExternalWinHandle::new(unsafe {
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
            device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                hal_tex,
                &wgpu::TextureDescriptor {
                    label: Some("ByardCore - Shared Storage Texture"),
                    size: extent,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::STORAGE_BINDING,
                    view_formats: &[],
                },
            )
        };
        Some((
            wgpu_tex,
            ExternalSource::D3D12Shared {
                handle,
                fence: None,
                fence_value: 0,
                size: (width, height),
            },
        ))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = (device, width, height);
        None
    }
}

const fn fence_target(source: &ExternalSource) -> u64 {
    match source {
        ExternalSource::IoSurface { fence_value, .. }
        | ExternalSource::D3D12Shared { fence_value, .. } => *fence_value,
        ExternalSource::DmaBuf { sync, .. } => match sync {
            crate::render::external::ExternalSync::TimelineSemaphore { value, .. } => *value,
            _ => 0,
        },
    }
}

fn check_external_sync(
    device: &wgpu::Device,
    sync: &crate::render::external::ExternalSync,
) -> FenceStatus {
    match sync {
        crate::render::external::ExternalSync::None => FenceStatus::Signaled,
        #[cfg(target_os = "linux")]
        crate::render::external::ExternalSync::SyncFile(sf) => vulkan_impl::poll_sync_file(&sf.0),
        #[cfg(target_os = "linux")]
        crate::render::external::ExternalSync::TimelineSemaphore { fd, value } => {
            vulkan_impl::check_timeline_fd(device, fd, *value)
        }
        #[cfg(not(target_os = "linux"))]
        _ => {
            let _ = device;
            FenceStatus::Signaled
        }
    }
}

fn import_slot(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    format: TextureFormat,
    source: &ExternalSource,
) -> Result<ImportedSlot, ImportError> {
    let (texture, fence) = match source {
        ExternalSource::IoSurface {
            surface,
            event,
            size,
            ..
        } => {
            #[cfg(target_os = "macos")]
            {
                metal_impl::import_iosurface(device, format, *size, surface, event.as_ref())?
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (surface, event, size);
                return Err(ImportError::WrongBackend {
                    expected: "Metal (macOS)",
                    actual: "non-macOS",
                });
            }
        }
        ExternalSource::DmaBuf {
            planes,
            fourcc,
            modifier,
            size,
            sync,
        } => {
            #[cfg(target_os = "linux")]
            {
                vulkan_impl::import_dmabuf(device, format, planes, *fourcc, *modifier, *size, sync)?
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (planes, fourcc, modifier, size, sync);
                return Err(ImportError::WrongBackend {
                    expected: "Vulkan (Linux)",
                    actual: "non-Linux",
                });
            }
        }
        ExternalSource::D3D12Shared {
            handle,
            fence,
            size,
            ..
        } => {
            #[cfg(target_os = "windows")]
            {
                dx12_impl::import_d3d12_shared(device, format, *size, handle, fence.as_ref())?
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = (handle, fence, size);
                return Err(ImportError::WrongBackend {
                    expected: "Direct3D 12 (Windows)",
                    actual: "non-Windows",
                });
            }
        }
    };

    let texture_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ByardCore - External Texture Binding"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&texture_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    let desc = TextureDesc::new(source.size(), format);
    Ok(ImportedSlot {
        _texture: texture,
        bind_group,
        desc,
        fence,
    })
}

#[cfg(target_os = "macos")]
mod metal_impl {
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_metal::{
        MTLDevice as _, MTLPixelFormat, MTLSharedEvent, MTLStorageMode, MTLTextureDescriptor,
        MTLTextureType, MTLTextureUsage,
    };

    use super::{BackendFence, FenceStatus};
    use crate::render::TextureFormat;
    use crate::render::external::{ImportError, IoSurfaceHandle, SharedEventHandle};

    pub(super) struct MetalSharedFence {
        event: Retained<ProtocolObject<dyn MTLSharedEvent>>,
    }

    // SAFETY: `MTLSharedEvent::signaledValue` is documented by Apple as thread-safe
    // for polling event progress across threads.
    unsafe impl Send for MetalSharedFence {}
    // SAFETY: See above.
    unsafe impl Sync for MetalSharedFence {}

    impl MetalSharedFence {
        pub(super) fn status(&self, target_value: u64) -> FenceStatus {
            if self.event.signaledValue() >= target_value {
                FenceStatus::Signaled
            } else {
                FenceStatus::Pending
            }
        }
    }

    const fn map_mtl_format(format: TextureFormat) -> MTLPixelFormat {
        match format {
            TextureFormat::Rgba8Srgb => MTLPixelFormat::RGBA8Unorm_sRGB,
            TextureFormat::Rgba8Unorm => MTLPixelFormat::RGBA8Unorm,
            TextureFormat::Bgra8Srgb => MTLPixelFormat::BGRA8Unorm_sRGB,
            TextureFormat::Bgra8Unorm => MTLPixelFormat::BGRA8Unorm,
        }
    }

    pub(super) fn import_iosurface(
        device: &wgpu::Device,
        format: TextureFormat,
        size: (u32, u32),
        surface: &IoSurfaceHandle,
        event: Option<&SharedEventHandle>,
    ) -> Result<(wgpu::Texture, BackendFence), ImportError> {
        let Some(hal_dev) = (unsafe { device.as_hal::<wgpu::hal::api::Metal>() }) else {
            return Err(ImportError::WrongBackend {
                expected: "Metal",
                actual: "non-Metal",
            });
        };

        if size.0 == 0 || size.1 == 0 {
            return Err(ImportError::InvalidDescriptor {
                reason: format!("zero external texture size {}x{}", size.0, size.1),
            });
        }
        if surface.width() < size.0 as usize || surface.height() < size.1 as usize {
            return Err(ImportError::InvalidDescriptor {
                reason: format!(
                    "IOSurface is {}x{}, smaller than requested {}x{}",
                    surface.width(),
                    surface.height(),
                    size.0,
                    size.1
                ),
            });
        }

        let mtl_fmt = map_mtl_format(format);
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                mtl_fmt,
                size.0 as usize,
                size.1 as usize,
                false,
            )
        };
        desc.setUsage(MTLTextureUsage::ShaderRead);
        desc.setStorageMode(MTLStorageMode::Shared);

        let mtl_tex = hal_dev
            .raw_device()
            .newTextureWithDescriptor_iosurface_plane(&desc, surface.as_surface_ref(), 0)
            .ok_or_else(|| ImportError::DriverRejected {
                reason: String::from(
                    "MTLDevice::newTextureWithDescriptor:iosurface:plane: returned nil",
                ),
            })?;

        let fence = match event {
            Some(handle) => {
                let ev = hal_dev
                    .raw_device()
                    .newSharedEventWithHandle(handle.as_raw_handle())
                    .ok_or_else(|| ImportError::DriverRejected {
                        reason: String::from("MTLDevice::newSharedEventWithHandle returned nil"),
                    })?;
                BackendFence::Metal(MetalSharedFence { event: ev })
            }
            None => BackendFence::None,
        };

        let wgpu_fmt = format.to_wgpu();
        let hal_tex = unsafe {
            wgpu::hal::metal::Device::texture_from_raw(
                mtl_tex,
                wgpu_fmt,
                MTLTextureType::Type2D,
                1,
                1,
                wgpu::hal::CopyExtent {
                    width: size.0,
                    height: size.1,
                    depth: 1,
                },
            )
        };
        let texture = unsafe {
            device.create_texture_from_hal::<wgpu::hal::api::Metal>(
                hal_tex,
                &wgpu::TextureDescriptor {
                    label: Some("ByardCore - External IOSurface Texture"),
                    size: wgpu::Extent3d {
                        width: size.0,
                        height: size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu_fmt,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
            )
        };
        Ok((texture, fence))
    }
}

#[cfg(target_os = "linux")]
mod vulkan_impl {
    use std::os::fd::{FromRawFd as _, IntoRawFd as _, OwnedFd};

    use ash::vk;

    use super::{BackendFence, FenceStatus};
    use crate::render::TextureFormat;
    use crate::render::external::{
        DmaBufPlane, ExternalFd, ExternalSync, ImportError, SyncFile, drm_fourcc,
    };

    pub(super) enum VulkanFence {
        SyncFile(SyncFile),
        Timeline {
            device: Box<ash::Device>,
            semaphore: vk::Semaphore,
        },
    }

    impl Drop for VulkanFence {
        fn drop(&mut self) {
            if let Self::Timeline { device, semaphore } = self {
                unsafe { device.destroy_semaphore(*semaphore, None) };
            }
        }
    }

    impl VulkanFence {
        pub(super) fn status(&self, target_value: u64) -> FenceStatus {
            match self {
                Self::SyncFile(sf) => poll_sync_file(&sf.0),
                Self::Timeline { device, semaphore } => {
                    match unsafe { device.get_semaphore_counter_value(*semaphore) } {
                        Ok(v) if v >= target_value => FenceStatus::Signaled,
                        Ok(_) => FenceStatus::Pending,
                        Err(_) => FenceStatus::Lost,
                    }
                }
            }
        }
    }

    pub(super) fn poll_sync_file(fd: &ExternalFd) -> FenceStatus {
        let mut pfd = libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&raw mut pfd, 1, 0) };
        if rc < 0 {
            FenceStatus::Lost
        } else if rc == 0 {
            FenceStatus::Pending
        } else if (pfd.revents & (libc::POLLERR | libc::POLLNVAL)) != 0 {
            FenceStatus::Lost
        } else if (pfd.revents & libc::POLLIN) != 0 {
            FenceStatus::Signaled
        } else {
            FenceStatus::Pending
        }
    }

    pub(super) fn check_timeline_fd(
        device: &wgpu::Device,
        fd: &ExternalFd,
        target_value: u64,
    ) -> FenceStatus {
        let Some(hal_dev) = (unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }) else {
            return FenceStatus::Lost;
        };
        let Ok(fence) = import_timeline_semaphore(&hal_dev, fd) else {
            return FenceStatus::Lost;
        };
        fence.status(target_value)
    }

    fn import_timeline_semaphore(
        hal_dev: &wgpu::hal::vulkan::Device,
        fd: &ExternalFd,
    ) -> Result<VulkanFence, ImportError> {
        let raw_dev = hal_dev.raw_device();
        let instance = hal_dev.shared_instance().raw_instance();
        let ext_sem = ash::khr::external_semaphore_fd::Device::new(instance, raw_dev);

        let mut sem_type =
            vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
        let sem_info = vk::SemaphoreCreateInfo::default().push_next(&mut sem_type);
        let semaphore = unsafe { raw_dev.create_semaphore(&sem_info, None) }.map_err(|e| {
            ImportError::DriverRejected {
                reason: format!("vkCreateSemaphore failed: {e:?}"),
            }
        })?;

        let dup_fd = fd
            .try_clone_fd()
            .map_err(|e| ImportError::InvalidDescriptor {
                reason: format!("dup timeline semaphore fd failed: {e}"),
            })?;
        let raw_fd = dup_fd.into_raw_fd();
        let import_info = vk::ImportSemaphoreFdInfoKHR::default()
            .semaphore(semaphore)
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::OPAQUE_FD)
            .fd(raw_fd);
        if let Err(e) = unsafe { ext_sem.import_semaphore_fd(&import_info) } {
            unsafe {
                let _ = OwnedFd::from_raw_fd(raw_fd);
                raw_dev.destroy_semaphore(semaphore, None);
            }
            return Err(ImportError::DriverRejected {
                reason: format!("vkImportSemaphoreFdKHR failed: {e:?}"),
            });
        }
        Ok(VulkanFence::Timeline {
            device: Box::new(raw_dev.clone()),
            semaphore,
        })
    }

    fn map_vk_format(fourcc: u32, format: TextureFormat) -> Result<vk::Format, ImportError> {
        match (fourcc, format) {
            (drm_fourcc::ABGR8888 | drm_fourcc::XBGR8888, TextureFormat::Rgba8Srgb) => {
                Ok(vk::Format::R8G8B8A8_SRGB)
            }
            (drm_fourcc::ABGR8888 | drm_fourcc::XBGR8888, TextureFormat::Rgba8Unorm) => {
                Ok(vk::Format::R8G8B8A8_UNORM)
            }
            (drm_fourcc::ARGB8888 | drm_fourcc::XRGB8888, TextureFormat::Bgra8Srgb) => {
                Ok(vk::Format::B8G8R8A8_SRGB)
            }
            (drm_fourcc::ARGB8888 | drm_fourcc::XRGB8888, TextureFormat::Bgra8Unorm) => {
                Ok(vk::Format::B8G8R8A8_UNORM)
            }
            _ => Err(ImportError::InvalidDescriptor {
                reason: format!(
                    "DRM fourcc 0x{fourcc:08x} is incompatible with texture format {format:?}"
                ),
            }),
        }
    }

    fn create_dmabuf_image(
        raw_dev: &ash::Device,
        vk_fmt: vk::Format,
        planes: &[DmaBufPlane],
        modifier: u64,
        size: (u32, u32),
    ) -> Result<vk::Image, ImportError> {
        let layouts: Vec<vk::SubresourceLayout> = planes
            .iter()
            .map(|p| {
                vk::SubresourceLayout::default()
                    .offset(u64::from(p.offset))
                    .row_pitch(u64::from(p.stride))
            })
            .collect();

        let mut mod_info = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
            .drm_format_modifier(modifier)
            .plane_layouts(&layouts);
        let mut ext_mem_info = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);

        let image_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk_fmt)
            .extent(vk::Extent3D {
                width: size.0,
                height: size.1,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::SAMPLED)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut ext_mem_info)
            .push_next(&mut mod_info);

        unsafe { raw_dev.create_image(&image_info, None) }.map_err(|e| {
            ImportError::DriverRejected {
                reason: format!("vkCreateImage for dmabuf failed: {e:?}"),
            }
        })
    }

    fn bind_dmabuf_memory(
        hal_dev: &wgpu::hal::vulkan::Device,
        vk_image: vk::Image,
        primary_fd: &ExternalFd,
    ) -> Result<vk::DeviceMemory, ImportError> {
        let raw_dev = hal_dev.raw_device();
        let instance = hal_dev.shared_instance().raw_instance();
        let mem_reqs = unsafe { raw_dev.get_image_memory_requirements(vk_image) };
        let ext_mem_fd = ash::khr::external_memory_fd::Device::new(instance, raw_dev);
        let mut fd_props = vk::MemoryFdPropertiesKHR::default();
        unsafe {
            ext_mem_fd.get_memory_fd_properties(
                vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                primary_fd.as_raw_fd(),
                &mut fd_props,
            )
        }
        .map_err(|e| ImportError::DriverRejected {
            reason: format!("vkGetMemoryFdPropertiesKHR failed: {e:?}"),
        })?;

        let mem_props = unsafe {
            instance.get_physical_device_memory_properties(hal_dev.raw_physical_device())
        };
        let allowed_bits = mem_reqs.memory_type_bits & fd_props.memory_type_bits;
        let mem_type_index = (0..mem_props.memory_type_count)
            .find(|&i| (allowed_bits & (1_u32 << i)) != 0)
            .ok_or_else(|| ImportError::DriverRejected {
                reason: String::from("no compatible Vulkan memory type for dmabuf fd"),
            })?;

        let raw_fd = primary_fd
            .try_clone_fd()
            .map_err(|e| ImportError::InvalidDescriptor {
                reason: format!("dup dmabuf fd failed: {e}"),
            })?
            .into_raw_fd();

        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(vk_image);
        let mut import_fd_info = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
            .fd(raw_fd);
        import_fd_info.p_next = (&raw mut dedicated).cast();

        let alloc_info = vk::MemoryAllocateInfo::default()
            .allocation_size(mem_reqs.size)
            .memory_type_index(mem_type_index)
            .push_next(&mut import_fd_info);

        let vk_memory = unsafe { raw_dev.allocate_memory(&alloc_info, None) }.map_err(|e| {
            let _ = unsafe { OwnedFd::from_raw_fd(raw_fd) };
            ImportError::DriverRejected {
                reason: format!("vkAllocateMemory for dmabuf failed: {e:?}"),
            }
        })?;

        if let Err(e) = unsafe { raw_dev.bind_image_memory(vk_image, vk_memory, 0) } {
            unsafe { raw_dev.free_memory(vk_memory, None) };
            return Err(ImportError::DriverRejected {
                reason: format!("vkBindImageMemory for dmabuf failed: {e:?}"),
            });
        }
        Ok(vk_memory)
    }

    fn import_dmabuf_fence(
        hal_dev: &wgpu::hal::vulkan::Device,
        exts: &[&core::ffi::CStr],
        sync: &ExternalSync,
    ) -> Result<BackendFence, ImportError> {
        match sync {
            ExternalSync::None => Ok(BackendFence::None),
            ExternalSync::SyncFile(sf) => {
                Ok(BackendFence::Vulkan(VulkanFence::SyncFile(sf.clone())))
            }
            ExternalSync::TimelineSemaphore { fd, .. } => {
                if !exts.contains(&ash::khr::external_semaphore_fd::NAME) {
                    return Err(ImportError::MissingExtension {
                        extension: "VK_KHR_external_semaphore_fd",
                    });
                }
                import_timeline_semaphore(hal_dev, fd).map(BackendFence::Vulkan)
            }
        }
    }

    pub(super) fn import_dmabuf(
        device: &wgpu::Device,
        format: TextureFormat,
        planes: &[DmaBufPlane],
        fourcc: u32,
        modifier: u64,
        size: (u32, u32),
        sync: &ExternalSync,
    ) -> Result<(wgpu::Texture, BackendFence), ImportError> {
        let Some(hal_dev) = (unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }) else {
            return Err(ImportError::WrongBackend {
                expected: "Vulkan",
                actual: "non-Vulkan",
            });
        };
        let exts = hal_dev.enabled_device_extensions();
        for (ext, name) in [
            (
                ash::khr::external_memory_fd::NAME,
                "VK_KHR_external_memory_fd",
            ),
            (
                ash::ext::external_memory_dma_buf::NAME,
                "VK_EXT_external_memory_dma_buf",
            ),
            (
                ash::ext::image_drm_format_modifier::NAME,
                "VK_EXT_image_drm_format_modifier",
            ),
        ] {
            if !exts.contains(&ext) {
                return Err(ImportError::MissingExtension { extension: name });
            }
        }
        if planes.is_empty() || planes.len() > 4 {
            return Err(ImportError::InvalidDescriptor {
                reason: format!("dmabuf plane count must be 1..=4, got {}", planes.len()),
            });
        }

        let vk_fmt = map_vk_format(fourcc, format)?;
        let raw_dev = hal_dev.raw_device();
        let vk_image = create_dmabuf_image(raw_dev, vk_fmt, planes, modifier, size)?;

        let vk_memory = match bind_dmabuf_memory(&hal_dev, vk_image, &planes[0].fd) {
            Ok(mem) => mem,
            Err(e) => {
                unsafe { raw_dev.destroy_image(vk_image, None) };
                return Err(e);
            }
        };

        let fence = match import_dmabuf_fence(&hal_dev, exts, sync) {
            Ok(f) => f,
            Err(e) => {
                unsafe {
                    raw_dev.free_memory(vk_memory, None);
                    raw_dev.destroy_image(vk_image, None);
                }
                return Err(e);
            }
        };

        let wgpu_fmt = format.to_wgpu();
        let hal_desc = wgpu::hal::TextureDescriptor {
            label: Some("ByardCore - External DmaBuf Texture"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu_fmt,
            usage: wgpu::TextureUses::RESOURCE,
            memory_flags: wgpu::hal::MemoryFlags::empty(),
            view_formats: vec![],
        };
        let hal_tex = unsafe {
            hal_dev.texture_from_raw(
                vk_image,
                &hal_desc,
                None,
                wgpu::hal::vulkan::TextureMemory::Dedicated(vk_memory),
            )
        };
        let texture = unsafe {
            device.create_texture_from_hal::<wgpu::hal::api::Vulkan>(
                hal_tex,
                &wgpu::TextureDescriptor {
                    label: Some("ByardCore - External DmaBuf Texture"),
                    size: wgpu::Extent3d {
                        width: size.0,
                        height: size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu_fmt,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
            )
        };
        Ok((texture, fence))
    }
}

#[cfg(target_os = "windows")]
mod dx12_impl {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Graphics::Direct3D12::{ID3D12Fence, ID3D12Resource};

    use super::{BackendFence, FenceStatus};
    use crate::render::TextureFormat;
    use crate::render::external::{ExternalWinHandle, ImportError};

    pub(super) struct Dx12SharedFence {
        fence: ID3D12Fence,
    }

    unsafe impl Send for Dx12SharedFence {}
    unsafe impl Sync for Dx12SharedFence {}

    impl Dx12SharedFence {
        pub(super) fn status(&self, target_value: u64) -> FenceStatus {
            let completed = unsafe { self.fence.GetCompletedValue() };
            if completed == u64::MAX {
                FenceStatus::Lost
            } else if completed >= target_value {
                FenceStatus::Signaled
            } else {
                FenceStatus::Pending
            }
        }
    }

    pub(super) fn import_d3d12_shared(
        device: &wgpu::Device,
        format: TextureFormat,
        size: (u32, u32),
        handle: &ExternalWinHandle,
        fence: Option<&ExternalWinHandle>,
    ) -> Result<(wgpu::Texture, BackendFence), ImportError> {
        let Some(hal_dev) = (unsafe { device.as_hal::<wgpu::hal::api::Dx12>() }) else {
            return Err(ImportError::WrongBackend {
                expected: "Direct3D 12",
                actual: "non-Direct3D 12",
            });
        };
        let raw_dev = hal_dev.raw_device();

        let mut resource: Option<ID3D12Resource> = None;
        unsafe { raw_dev.OpenSharedHandle(HANDLE(handle.as_raw_handle()), &raw mut resource) }
            .map_err(|e| ImportError::DriverRejected {
                reason: format!("ID3D12Device::OpenSharedHandle(resource) failed: {e}"),
            })?;
        let resource = resource.ok_or_else(|| ImportError::DriverRejected {
            reason: String::from("OpenSharedHandle returned null ID3D12Resource"),
        })?;

        let fence = match fence {
            Some(fence_handle) => {
                let mut f: Option<ID3D12Fence> = None;
                unsafe {
                    raw_dev.OpenSharedHandle(HANDLE(fence_handle.as_raw_handle()), &raw mut f)
                }
                .map_err(|e| ImportError::DriverRejected {
                    reason: format!("ID3D12Device::OpenSharedHandle(fence) failed: {e}"),
                })?;
                let f = f.ok_or_else(|| ImportError::DriverRejected {
                    reason: String::from("OpenSharedHandle returned null ID3D12Fence"),
                })?;
                BackendFence::Dx12(Dx12SharedFence { fence: f })
            }
            None => BackendFence::None,
        };

        let wgpu_fmt = format.to_wgpu();
        let extent = wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        };
        let hal_tex = unsafe {
            wgpu::hal::dx12::Device::texture_from_raw(
                resource,
                wgpu_fmt,
                wgpu::TextureDimension::D2,
                extent,
                1,
                1,
            )
        };
        let texture = unsafe {
            device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                hal_tex,
                &wgpu::TextureDescriptor {
                    label: Some("ByardCore - External D3D12 Texture"),
                    size: extent,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu_fmt,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
            )
        };
        Ok((texture, fence))
    }
}
