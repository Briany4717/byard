//! One persistent GPU buffer for every pipeline's per-frame instance data
//! (RFC-0033).
//!
//! # What this replaces
//!
//! Every render pipeline in this encoder used to create its instance buffer
//! from scratch on every frame, nine or more `create_buffer_init` calls per
//! frame, more with multiple draw batches. The correct pattern (a persistent
//! buffer written with `queue.write_buffer`) existed in the crate in exactly
//! one place: `viewport_buffer`. There was no design reason for the asymmetry;
//! that buffer is simply the one that was written correctly.
//!
//! # This is a determinism fix, not a frame-time fix
//!
//! Worth stating plainly, because RFC-0033's summary projected otherwise and
//! the measurement disagreed. The `encode.frame` sub-scopes added in RFC-0030
//! §I1's second pass put every `create_buffer_init` in the encoder combined at
//! **0.3–3.4 %** of the encode cost; the rest was glyph shaping. So the case
//! for this is not the microseconds, it is that a framework whose central
//! claim is deterministic memory (RFC-0001 §2, *"sin spikes de VRAM"*) should
//! not be allocating and freeing GPU resources at the display rate. Each
//! `create_buffer_init` is a device allocation, a validation pass, a staging
//! allocation, a copy, and a tracker registration the driver reclaims at an
//! unpredictable time, which is precisely the class of non-deterministic
//! pause the project exists to avoid.
//!
//! The second reason is testability: "zero buffer creations per steady-state
//! frame" is a deterministic assertion, and deterministic assertions are the
//! ones that actually catch regressions on shared CI hardware.
//!
//! # Shape
//!
//! One GPU buffer, one reused CPU-side staging `Vec<u8>`, at most one bulk `write_buffer`
//! per frame. Per frame: [`begin_frame`](InstanceArena::begin_frame) →
//! each pipeline appends its instances and records a [`Region`] →
//! [`upload`](InstanceArena::upload) → each draw binds its own slice.
//!
//! **The ordering is not a style choice.** `wgpu` binds a buffer *range*
//! eagerly, so the GPU buffer must be final before any draw is recorded, and
//! growing it replaces it. Every append therefore happens before the first
//! render pass opens, which is why the pipelines in this module are split into
//! a `stage` half and a `draw` half.

/// A byte range this frame's staging buffer handed to one draw.
///
/// Carries its length so a debug build can assert a draw binds exactly the
/// region it staged, and so an empty batch is representable without an
/// `Option` at every call site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Region {
    /// Byte offset into the arena's GPU buffer.
    pub offset: u64,
    /// Length in bytes.
    pub len: u64,
}

impl Region {
    /// Whether this region carries no data, an empty draw batch.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Vertex buffer offsets must be a multiple of this (`wgpu` requirement).
///
/// Every instance struct in `frame.rs` is `#[repr(C)]` with explicit padding
/// to 4-byte-or-better alignment, so this is satisfied by construction; the
/// arena asserts it rather than assuming it.
const VERTEX_ALIGNMENT: u64 = 4;

/// Initial GPU buffer size, in bytes.
///
/// Small on purpose (RFC-0033 §G3): the arena sizes itself from the first
/// frames' actual usage, so a small app never reserves for a large one. The
/// cost of starting too small is a handful of growths in the first second and
/// then never again, which is exactly what `grows_this_session` is there to
/// confirm.
const INITIAL_CAPACITY: usize = 64 * 1024;

/// Sliding window (in uploaded frames) used to compute the arena's recent
/// high-water mark when trimming slack under memory pressure (RFC-0072 §4).
const SLACK_WINDOW_FRAMES: usize = 60;

/// A persistent, grow-only GPU buffer shared by every instanced pipeline.
pub struct InstanceArena {
    gpu: crate::gpu::Tracked<wgpu::Buffer>,
    /// What `gpu` may be bound as.
    usage: wgpu::BufferUsages,
    /// The index regions, where a buffer that holds indices can hold nothing
    /// else: WebGL2 (RFC-0082 §5). `None` everywhere else.
    indices: Option<Box<Self>>,
    /// Retain the last upload in place so unchanged prefixes need no copy.
    staging: Vec<u8>,
    /// Length of the prefix staged for this frame.
    used: usize,
    /// Late writes and buffer replacement invalidate the cached contents.
    upload_valid: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    upload_count: usize,
    /// Size of `gpu` in bytes, the session high-water mark.
    capacity: u64,
    /// How many times the GPU buffer has been reallocated this session.
    /// Nonzero after warm-up means something is churning (RFC-0033 §G5).
    grows_this_session: u32,
    /// How many `create_buffer*` calls this arena has made, ever. The
    /// acceptance counter for "zero GPU buffer creations on a steady-state
    /// frame": it starts at 1 (the buffer itself) and must not move again.
    buffer_creations: u32,
    /// `min_uniform_buffer_offset_alignment`, read from the device.
    ///
    /// **Never hardcoded to 256.** It is 256 on many backends, which is
    /// exactly what makes hardcoding it work on the development machine and
    /// fail, or silently corrupt, elsewhere.
    uniform_alignment: u64,
    /// Ring buffer of the last [`SLACK_WINDOW_FRAMES`] uploaded byte sizes.
    recent_peaks: [u64; SLACK_WINDOW_FRAMES],
    /// Next slot to write in `recent_peaks`.
    recent_cursor: usize,
    /// Number of valid entries in `recent_peaks` (up to [`SLACK_WINDOW_FRAMES`]).
    recent_count: usize,
}

impl InstanceArena {
    /// Creates the arena and its single GPU buffer.
    #[must_use]
    pub fn new(device: &wgpu::Device) -> Self {
        use wgpu::BufferUsages as Usage;
        let own = Usage::VERTEX | Usage::UNIFORM;
        // The devices without storage buffers are the ones with that rule.
        if super::canvas_records::has_storage_buffers(device) {
            Self::holding(device, own | Usage::INDEX | Usage::STORAGE)
        } else {
            Self {
                indices: Some(Box::new(Self::holding(device, Usage::INDEX))),
                ..Self::holding(device, own)
            }
        }
    }

    fn holding(device: &wgpu::Device, usage: wgpu::BufferUsages) -> Self {
        let capacity = INITIAL_CAPACITY as u64;
        let gpu = Self::create_buffer(device, capacity, usage);
        Self {
            gpu,
            usage,
            indices: None,
            staging: Vec::with_capacity(INITIAL_CAPACITY),
            used: 0,
            upload_valid: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            upload_count: 0,
            capacity,
            grows_this_session: 0,
            buffer_creations: 1,
            uniform_alignment: u64::from(device.limits().min_uniform_buffer_offset_alignment),
            recent_peaks: [0; SLACK_WINDOW_FRAMES],
            recent_cursor: 0,
            recent_count: 0,
        }
    }

    fn create_buffer(
        device: &wgpu::Device,
        size: u64,
        usage: wgpu::BufferUsages,
    ) -> crate::gpu::Tracked<wgpu::Buffer> {
        crate::gpu::Tracked::buffer(
            device,
            crate::gpu::Kind::InstanceArena,
            &wgpu::BufferDescriptor {
                label: Some("ByardCore - Instance Arena"),
                size,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        )
    }

    /// Rewind the staging cursor while retaining the previous bytes.
    pub fn begin_frame(&mut self) {
        self.used = 0;
        if let Some(indices) = &mut self.indices {
            indices.begin_frame();
        }
    }

    /// Appends `data` as a **vertex** region and returns its location.
    ///
    /// An empty slice returns an empty [`Region`] without touching the
    /// staging buffer, so a pipeline with nothing to draw costs nothing.
    pub fn push_vertex<T: bytemuck::Pod>(&mut self, data: &[T]) -> Region {
        self.push_bytes(bytemuck::cast_slice(data), VERTEX_ALIGNMENT, false)
    }

    /// Appends already-`Pod` bytes as a **vertex** region (RFC-0039).
    ///
    /// The entry a native view's batch takes. A view emitted its instances as
    /// its own concrete type, on the logic thread, and by the time they reach
    /// here the engine no longer knows what that type was, only that they are
    /// `Pod` bytes with an instance stride. That is exactly the information
    /// [`push_vertex`](Self::push_vertex) has after `cast_slice`, so the two
    /// land the same bytes at the same alignment, and a package pool and a
    /// core pool are indistinguishable to the arena (dispatch
    /// is per pipeline, never per instance).
    pub fn push_vertex_bytes(&mut self, bytes: &[u8]) -> Region {
        self.push_bytes(bytes, VERTEX_ALIGNMENT, false)
    }

    /// Appends `data` as an **index** region (RFC-0037).
    ///
    /// Indices are `u32` and align like any other four-byte data, so this is
    /// [`push_vertex`](Self::push_vertex) with a name that says what the
    /// region is for. It exists because a tessellated mesh is indexed: a
    /// filled path shares its interior vertices between triangles, and
    /// expanding them out would triple the geometry a chart uploads for no
    /// reason other than avoiding this call.
    pub fn push_index(&mut self, data: &[u32]) -> Region {
        if let Some(indices) = &mut self.indices {
            return indices.push_index(data);
        }
        self.push_bytes(bytemuck::cast_slice(data), VERTEX_ALIGNMENT, false)
    }

    /// Appends `value` as a **uniform** region, padded to the device's
    /// reported `min_uniform_buffer_offset_alignment`.
    pub fn push_uniform<T: bytemuck::Pod>(&mut self, value: &T) -> Region {
        let alignment = self.uniform_alignment;
        self.push_bytes(bytemuck::bytes_of(value), alignment, true)
    }

    /// Appends `data` as a **storage** region, aligned to `T`'s own size, and
    /// returns the index of its first element in an `array<T>` view of the
    /// whole buffer.
    ///
    /// Element-aligned rather than device-aligned on purpose: a shader indexes
    /// a runtime-sized array by element, so an offset that is an exact multiple
    /// of the stride lets the binding cover the entire buffer at offset zero
    /// and the index arrive as ordinary per-instance data. That removes the
    /// dynamic offset, and with it the per-frame bind group a dynamic offset
    /// would otherwise need whenever the region moved, which is the property
    /// RFC-0033 exists to keep.
    ///
    /// Returns `None` for an empty slice: there is nothing to index.
    pub fn push_storage<T: bytemuck::Pod>(&mut self, data: &[T]) -> Option<u32> {
        if data.is_empty() {
            return None;
        }
        let stride = std::mem::size_of::<T>() as u64;
        let region = self.push_bytes(bytemuck::cast_slice(data), stride, false);
        u32::try_from(region.offset / stride).ok()
    }

    fn push_bytes(&mut self, bytes: &[u8], alignment: u64, pad_len: bool) -> Region {
        if bytes.is_empty() {
            return Region::default();
        }
        self.reserve_at(bytes.len() as u64, alignment, pad_len, bytes)
    }

    /// Reserves `bytes` of **vertex** space without supplying the data yet.
    ///
    /// For the handful of regions whose contents are not known until *after*
    /// [`upload`](Self::upload) has run, the backdrop pipeline computes its
    /// composite quad while recording, because the pane can only be sampled
    /// once the geometry behind it has been rasterised. Reserving keeps the
    /// arena's single-growth-point guarantee (the buffer is still final before
    /// any pass opens); the contents arrive later via
    /// [`write_region`](Self::write_region).
    pub fn reserve_vertex(&mut self, bytes: u64) -> Region {
        self.reserve_at(bytes, VERTEX_ALIGNMENT, false, &[])
    }

    /// [`reserve_vertex`](Self::reserve_vertex) for a **uniform** region,
    /// padded to the device's reported alignment.
    pub fn reserve_uniform(&mut self, bytes: u64) -> Region {
        let alignment = self.uniform_alignment;
        self.reserve_at(bytes, alignment, true, &[])
    }

    /// Stage an aligned region, zeroing gaps, reservations and trailing padding.
    ///
    /// `pad_len` additionally rounds the region's **length** up to `alignment`,
    /// which uniform regions require and vertex regions do not.
    ///
    /// # Why a uniform region's length is padded too
    ///
    /// Aligning the offset is the part RFC-0033 §G2 names, and it is not
    /// sufficient. D3D12 describes a constant-buffer view with a `SizeInBytes`
    /// that must itself be a multiple of 256, so a 32-byte binding is widened
    /// by the backend, and a 32-byte region sitting near the end of the
    /// buffer is then described as reaching past it. On Metal and Vulkan
    /// nothing happens; on DX12 it is an out-of-bounds descriptor, which
    /// surfaced as a hard `STATUS_ACCESS_VIOLATION` in the backdrop readback
    /// test rather than as a validation error.
    ///
    /// This is the same failure §G2 predicted, one level down: the offset rule
    /// is the documented one, the size rule is the one that bites, and both
    /// only bite on a backend the author is not developing on.
    fn reserve_at(&mut self, bytes: u64, alignment: u64, pad_len: bool, data: &[u8]) -> Region {
        if bytes == 0 {
            return Region::default();
        }
        let len = if pad_len {
            bytes + align_padding(bytes, alignment)
        } else {
            bytes
        };
        let padding = align_padding(self.used as u64, alignment);
        let offset = self.used as u64 + padding;
        debug_assert_eq!(
            offset % alignment,
            0,
            "instance arena produced a misaligned region at {offset} \
             (alignment {alignment})"
        );
        let start = usize_of(offset);
        let end = usize_of(offset + len);
        let valid = self.upload_valid.get_mut();
        // Compare against the last upload only up to the first difference.
        // A changed layout may put padding where the previous frame had data.
        if !*valid
            || end > self.staging.len()
            || self.staging[start..start + data.len()] != *data
            || self.staging[self.used..start].iter().any(|&v| v != 0)
            || self.staging[start + data.len()..end]
                .iter()
                .any(|&v| v != 0)
        {
            *valid = false;
            self.staging.truncate(self.used);
            self.staging.resize(start, 0);
            self.staging.extend_from_slice(data);
            self.staging.resize(end, 0);
        }
        self.used = end;
        Region { offset, len }
    }

    /// Writes `bytes` into an already-reserved region.
    ///
    /// # Panics
    ///
    /// Debug builds panic if `bytes` does not fit the region, writing past it
    /// would corrupt whichever pipeline owns the next one, which is the one
    /// drawback a single shared arena has over per-pipeline buffers.
    pub fn write_region(&self, queue: &wgpu::Queue, region: Region, bytes: &[u8]) {
        debug_assert!(
            bytes.len() as u64 <= region.len,
            "{} bytes do not fit the {} byte region reserved for them",
            bytes.len(),
            region.len
        );
        if bytes.is_empty() {
            return;
        }
        self.upload_valid
            .store(false, std::sync::atomic::Ordering::Relaxed);
        queue.write_buffer(&self.gpu, region.offset, bytes);
    }

    /// Uploads changed staged bytes in a single `write_buffer`, growing
    /// the GPU buffer first if they no longer fit. Identical contents can
    /// remain on the GPU until a late write or buffer replacement occurs.
    ///
    /// **Must be called before any region is bound.** Growth replaces the GPU
    /// buffer, and a draw recorded against the old one would read freed
    /// memory; the debug assertion in [`slice`](Self::slice) is the backstop.
    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if let Some(indices) = &mut self.indices {
            indices.upload(device, queue);
        }
        let needed = self.used as u64;
        self.recent_peaks[self.recent_cursor] = needed;
        self.recent_cursor = (self.recent_cursor + 1) % SLACK_WINDOW_FRAMES;
        self.recent_count = (self.recent_count + 1).min(SLACK_WINDOW_FRAMES);
        if needed > self.capacity {
            // Grow-only, doubling, never shrinking (RFC-0033 §G3). Shrinking
            // would recreate the buffer, the operation being eliminated, at
            // the least predictable moment, and a UI's instance high-water
            // mark is bounded by the UI rather than by an unbounded workload.
            let mut capacity = self.capacity.max(1);
            while capacity < needed {
                capacity *= 2;
            }
            self.gpu = Self::create_buffer(device, capacity, self.usage);
            self.upload_valid
                .store(false, std::sync::atomic::Ordering::Relaxed);
            self.capacity = capacity;
            self.grows_this_session += 1;
            self.buffer_creations += 1;
        }
        if needed > 0 && !*self.upload_valid.get_mut() {
            self.staging.truncate(self.used);
            queue.write_buffer(&self.gpu, 0, &self.staging);
            *self.upload_valid.get_mut() = true;
            #[cfg(test)]
            {
                self.upload_count += 1;
            }
        }
    }

    /// Binds `region` as a buffer slice.
    ///
    /// # Panics
    ///
    /// Debug builds panic if the region falls outside the uploaded range,
    /// which means either that it was staged after [`upload`](Self::upload),
    /// or that the arena grew between staging and binding.
    #[must_use]
    pub fn slice(&self, region: Region) -> wgpu::BufferSlice<'_> {
        debug_assert!(
            region.offset + region.len <= self.capacity,
            "instance arena region {region:?} is outside the {} byte buffer, \
             it was staged after `upload`, or the arena grew in between",
            self.capacity
        );
        self.gpu.slice(region.offset..region.offset + region.len)
    }

    /// Binds `region`, one that [`push_index`](Self::push_index) gave.
    ///
    /// # Panics
    ///
    /// As [`slice`](Self::slice).
    #[must_use]
    pub fn index_slice(&self, region: Region) -> wgpu::BufferSlice<'_> {
        self.indices.as_deref().unwrap_or(self).slice(region)
    }

    /// The arena's GPU buffer, for a bind group entry that needs the buffer
    /// itself (a uniform binding) rather than a vertex slice.
    #[must_use]
    pub const fn buffer(&self) -> &wgpu::Buffer {
        self.gpu.get()
    }

    /// Bytes staged so far this frame.
    #[must_use]
    pub fn staged_len(&self) -> u64 {
        self.used as u64
    }

    /// Current GPU buffer size in bytes, the session high-water mark.
    #[must_use]
    pub const fn capacity(&self) -> u64 {
        self.capacity
    }

    /// How many times the GPU buffer has been reallocated this session
    /// (RFC-0033 §G5). Must be stable after warm-up.
    #[must_use]
    pub const fn grows_this_session(&self) -> u32 {
        self.grows_this_session
    }

    /// How many GPU buffers this arena has created, ever, one at
    /// construction plus one per growth. The counter the frame budget suite
    /// asserts is stationary across a steady-state frame.
    #[must_use]
    pub const fn buffer_creations(&self) -> u32 {
        self.buffer_creations
    }

    /// The device's reported uniform offset alignment.
    #[must_use]
    pub const fn uniform_alignment(&self) -> u64 {
        self.uniform_alignment
    }

    /// Releases capacity above the high-water mark of the last 60 frames under
    /// memory pressure (RFC-0072 §4), shrinking both the GPU buffer and CPU
    /// staging capacity. Returns `true` if the GPU buffer was shrunk.
    pub fn trim_slack(&mut self, device: &wgpu::Device) -> bool {
        if let Some(indices) = &mut self.indices {
            indices.trim_slack(device);
        }
        let high_water = if self.recent_count == 0 {
            0
        } else {
            self.recent_peaks[..self.recent_count]
                .iter()
                .copied()
                .max()
                .unwrap_or(0)
        };
        let target = high_water.max(INITIAL_CAPACITY as u64).next_power_of_two();
        let target_cpu = usize_of(target);
        if self.staging.capacity() > target_cpu {
            self.used = 0;
            self.staging.clear();
            self.staging.shrink_to(target_cpu);
        }
        if self.capacity > target {
            self.gpu = Self::create_buffer(device, target, self.usage);
            self.upload_valid
                .store(false, std::sync::atomic::Ordering::Relaxed);
            self.capacity = target;
            self.buffer_creations += 1;
            return true;
        }
        false
    }
}

/// How many padding bytes take `offset` up to a multiple of `alignment`.
const fn align_padding(offset: u64, alignment: u64) -> u64 {
    let rem = offset % alignment;
    if rem == 0 { 0 } else { alignment - rem }
}

/// `u64` → `usize` for a value that is always a small padding count.
#[allow(clippy::cast_possible_truncation)]
const fn usize_of(v: u64) -> usize {
    v as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn try_device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>, byard_test_gpu::Turn)> {
        byard_test_gpu::device(crate::engine::device_limits)
    }

    #[test]
    fn unchanged_frames_skip_upload_until_contents_are_invalidated() {
        let Some((device, queue, _turn)) = try_device() else {
            eprintln!("no GPU adapter, skipping arena test");
            return;
        };
        let mut arena = InstanceArena::new(&device);
        arena.begin_frame();
        let region = arena.push_vertex(&[1u32, 2]);
        arena.upload(&device, &queue);
        assert_eq!(arena.upload_count, 1);

        arena.begin_frame();
        let _ = arena.push_vertex(&[1u32, 2]);
        arena.upload(&device, &queue);
        assert_eq!(arena.upload_count, 1);

        arena.write_region(&queue, region, bytemuck::cast_slice(&[9u32, 2]));
        arena.upload(&device, &queue);
        assert_eq!(arena.upload_count, 2, "late writes invalidate the cache");

        arena.begin_frame();
        let _ = arena.push_vertex(&[1u32, 3]);
        arena.upload(&device, &queue);
        assert_eq!(arena.upload_count, 3, "changed bytes must be uploaded");

        arena.begin_frame();
        let _ = arena.push_vertex(&[1u32]);
        arena.upload(&device, &queue);
        assert_eq!(arena.staged_len(), 4);
        assert_eq!(arena.upload_count, 3, "the prefix is already resident");

        arena.begin_frame();
        let _ = arena.reserve_vertex(8);
        assert_eq!(&arena.staging[..8], &[0; 8]);
        arena.upload(&device, &queue);
        assert_eq!(arena.upload_count, 4);
    }

    /// RFC-0031 §S4: a storage region's returned index must be an *exact*
    /// element index into an `array<T>` view of the whole buffer, whatever was
    /// staged before it, that exactness is what lets the shape-record binding
    /// cover the buffer at offset zero and stay stable across frames.
    /// A stand-in for `frame::ShapeRecord`: the same 80-byte, `Pod`, 16-byte
    /// aligned shape, without the dependency direction that would make the
    /// arena know about a specific pipeline's payload.
    #[repr(C)]
    #[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
    struct Rec {
        v: [f32; 20],
    }

    #[test]
    fn a_native_batch_stages_exactly_what_the_core_path_stages() {
        // RFC-0039's zero-cost claim, at the one place it can be checked
        // without a GPU: the arena cannot tell a package's instances from a
        // core intrinsic's, because by the time they reach it there is nothing
        // left to tell them apart by.
        let Some((device, _queue, _turn)) = try_device() else {
            eprintln!("no GPU adapter, skipping arena test");
            return;
        };
        let instances = [Rec { v: [3.5; 20] }, Rec { v: [-1.0; 20] }];

        let mut core_path = InstanceArena::new(&device);
        core_path.begin_frame();
        let core_region = core_path.push_vertex(&instances);

        let mut native_path = InstanceArena::new(&device);
        native_path.begin_frame();
        let native_region =
            native_path.push_vertex_bytes(bytemuck::cast_slice::<Rec, u8>(&instances));

        assert_eq!(core_region, native_region, "same offset, same length");
        assert_eq!(
            core_path.staging, native_path.staging,
            "same bytes, byte for byte"
        );
    }

    #[test]
    fn a_storage_region_returns_an_exact_element_index() {
        let Some((device, _queue, _turn)) = try_device() else {
            eprintln!("no GPU adapter, skipping arena test");
            return;
        };
        let mut arena = InstanceArena::new(&device);
        arena.begin_frame();
        // Stage something awkward first, so the region cannot land at zero by
        // luck: 12 bytes is 4-byte aligned and not a multiple of 80.
        let _ = arena.push_vertex(&[1.0_f32, 2.0, 3.0]);
        let base = arena
            .push_storage(&[Rec { v: [7.0; 20] }, Rec { v: [9.0; 20] }])
            .expect("a non-empty slice has a base");
        let stride = std::mem::size_of::<Rec>() as u64;
        let offset = u64::from(base) * stride;
        assert_eq!(offset % stride, 0, "the index must be exact, not rounded");
        let staged: &[u8] = &arena.staging[usize_of(offset)..usize_of(offset) + 80];
        assert_eq!(
            bytemuck::cast_slice::<u8, f32>(staged)[0].to_bits(),
            7.0_f32.to_bits(),
            "element {base} is not where the region was written"
        );
        assert_eq!(arena.push_storage::<Rec>(&[]), None, "nothing to index");
    }

    #[test]
    fn padding_takes_an_offset_up_to_the_next_multiple() {
        assert_eq!(align_padding(0, 256), 0);
        assert_eq!(align_padding(1, 256), 255);
        assert_eq!(align_padding(256, 256), 0);
        assert_eq!(align_padding(257, 256), 255);
        assert_eq!(align_padding(6, 4), 2);
    }

    #[test]
    fn appended_regions_are_contiguous_and_aligned() {
        let Some((device, _queue, _turn)) = try_device() else {
            eprintln!("no GPU adapter, skipping");
            return;
        };
        let mut arena = InstanceArena::new(&device);
        arena.begin_frame();

        let a = arena.push_vertex(&[1u32, 2, 3]);
        let b = arena.push_vertex(&[4u32]);
        assert_eq!(a.offset, 0);
        assert_eq!(a.len, 12);
        assert_eq!(b.offset, 12, "4-byte data needs no padding between regions");
        assert_eq!(b.len, 4);
        assert_eq!(arena.staged_len(), 16);
    }

    #[test]
    fn a_uniform_region_is_padded_to_the_devices_own_alignment() {
        // The trap RFC-0033 §G2 names: 256 is *a* value this limit takes, not
        // *the* value, and assuming it is the least useful thing to assume
        // because it works on the machine you are writing on.
        let Some((device, _queue, _turn)) = try_device() else {
            eprintln!("no GPU adapter, skipping");
            return;
        };
        let mut arena = InstanceArena::new(&device);
        let alignment = arena.uniform_alignment();
        assert_eq!(
            alignment,
            u64::from(device.limits().min_uniform_buffer_offset_alignment),
            "the alignment must come from the device, not from a constant"
        );

        arena.begin_frame();
        let _vertex = arena.push_vertex(&[1u32]);
        let uniform = arena.push_uniform(&[0.5f32; 4]);
        assert_eq!(
            uniform.offset % alignment,
            0,
            "a uniform region must start on the device's alignment"
        );
        assert!(uniform.offset >= 4, "and after the vertex region before it");
        assert_eq!(
            uniform.len % alignment,
            0,
            "and its *length* must be a multiple of it too, D3D12 widens a \
             constant-buffer view's size to the same granularity, so a short \
             region near the end of the buffer is described as reaching past it"
        );
        assert!(
            arena.staged_len() >= uniform.offset + uniform.len,
            "the padded length must actually be reserved, not merely reported"
        );
    }

    #[test]
    fn a_reserved_uniform_is_alignment_sized_and_fits_inside_the_staging() {
        // The reservation path is the one the backdrop takes, and it is the
        // one that crashed on DX12 while passing everywhere else.
        let Some((device, queue, _turn)) = try_device() else {
            eprintln!("no GPU adapter, skipping");
            return;
        };
        let mut arena = InstanceArena::new(&device);
        let alignment = arena.uniform_alignment();
        arena.begin_frame();
        let _ = arena.push_vertex(&[1u32, 2, 3]);
        let region = arena.reserve_uniform(32);
        arena.upload(&device, &queue);

        assert_eq!(region.offset % alignment, 0);
        assert_eq!(region.len % alignment, 0);
        assert!(region.offset + region.len <= arena.capacity());
        // And the region is writable at its full reported length.
        arena.write_region(&queue, region, &[0u8; 32]);
    }

    #[test]
    fn an_empty_push_costs_nothing_and_returns_an_empty_region() {
        let Some((device, _queue, _turn)) = try_device() else {
            eprintln!("no GPU adapter, skipping");
            return;
        };
        let mut arena = InstanceArena::new(&device);
        arena.begin_frame();
        let region = arena.push_vertex::<u32>(&[]);
        assert!(region.is_empty());
        assert_eq!(arena.staged_len(), 0, "an empty batch must not pad");
    }

    #[test]
    fn growth_doubles_and_never_shrinks() {
        let Some((device, queue, _turn)) = try_device() else {
            eprintln!("no GPU adapter, skipping");
            return;
        };
        let mut arena = InstanceArena::new(&device);
        let initial = arena.capacity();

        // One frame that overflows the initial capacity.
        arena.begin_frame();
        let big = vec![0u32; INITIAL_CAPACITY / 4 + 16];
        let _ = arena.push_vertex(&big);
        arena.upload(&device, &queue);
        assert!(arena.capacity() > initial);
        assert_eq!(arena.grows_this_session(), 1);
        let grown = arena.capacity();
        assert_eq!(grown, initial * 2, "growth doubles");

        // A tiny frame afterwards must not give the memory back, shrinking
        // recreates the buffer, which is the operation being removed.
        arena.begin_frame();
        let _ = arena.push_vertex(&[1u32]);
        arena.upload(&device, &queue);
        assert_eq!(arena.capacity(), grown);
        assert_eq!(arena.grows_this_session(), 1);
    }

    #[test]
    fn a_steady_state_frame_creates_no_buffers_and_reallocates_no_staging() {
        // The two acceptance conditions of RFC-0033 §G5, asserted rather than
        // benchmarked: after warm-up a frame of the same shape must create
        // zero GPU buffers and must not grow the staging `Vec` either.
        let Some((device, queue, _turn)) = try_device() else {
            eprintln!("no GPU adapter, skipping");
            return;
        };
        let mut arena = InstanceArena::new(&device);
        let data = vec![7u32; 4096];

        for _ in 0..3 {
            arena.begin_frame();
            let _ = arena.push_vertex(&data);
            arena.upload(&device, &queue);
        }
        let creations = arena.buffer_creations();
        let staging_capacity = arena.staging.capacity();

        for _ in 0..20 {
            arena.begin_frame();
            let _ = arena.push_vertex(&data);
            arena.upload(&device, &queue);
        }

        assert_eq!(
            arena.buffer_creations(),
            creations,
            "a steady-state frame must create no GPU buffers"
        );
        assert_eq!(arena.grows_this_session(), 0, "and must not grow the arena");
        assert_eq!(
            arena.staging.capacity(),
            staging_capacity,
            "and the CPU-side staging vector must not reallocate either"
        );
    }

    #[test]
    #[should_panic(expected = "outside the")]
    fn binding_a_region_the_arena_never_uploaded_fails_in_debug() {
        let Some((device, _queue, _turn)) = try_device() else {
            // `should_panic` needs a panic even on the skip path, or the test
            // fails for the wrong reason on a machine with no GPU.
            panic!("outside the, no GPU adapter, skipping");
        };
        let arena = InstanceArena::new(&device);
        let _ = arena.slice(Region {
            offset: arena.capacity(),
            len: 16,
        });
    }

    #[test]
    fn trim_slack_releases_capacity_above_60_frame_high_water_mark() {
        let Some((device, queue, _turn)) = try_device() else {
            eprintln!("no GPU adapter, skipping arena slack test");
            return;
        };
        let mut arena = InstanceArena::new(&device);
        let initial = arena.capacity();

        // One large frame doubles the arena.
        arena.begin_frame();
        let big = vec![0u32; INITIAL_CAPACITY / 4 + 16];
        let _ = arena.push_vertex(&big);
        arena.upload(&device, &queue);
        let grown = arena.capacity();
        assert_eq!(grown, initial * 2);

        // Within the 60-frame window, the peak is still remembered so trim_slack keeps it.
        for _ in 0..10 {
            arena.begin_frame();
            let _ = arena.push_vertex(&[1u32]);
            arena.upload(&device, &queue);
        }
        assert!(!arena.trim_slack(&device));
        assert_eq!(arena.capacity(), grown);

        // Once 60 small frames flush the peak out of the window, trim_slack shrinks back.
        for _ in 0..SLACK_WINDOW_FRAMES {
            arena.begin_frame();
            let _ = arena.push_vertex(&[1u32]);
            arena.upload(&device, &queue);
        }
        assert!(arena.trim_slack(&device));
        assert_eq!(arena.capacity(), initial);
    }
}
