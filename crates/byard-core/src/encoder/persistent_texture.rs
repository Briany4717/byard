//! Persistent textures: GPU textures a native view owns across frames
//! (RFC-0069 §10a).
//!
//! A view names one by a [`TextureKey`](crate::render::TextureKey) of its own,
//! and the engine keeps the
//! GPU texture under `(view, key)` until the view unmounts, drops it, or an
//! eviction under memory pressure takes it. Asking again with the same key and
//! description is free, a write uploads only its rectangle, and the bytes a
//! view asked for are accounted per view so one view cannot quietly spend the
//! whole budget.
//!
//! # Budgets
//!
//! Two ceilings, both ceilings and not reservations: a total, and one per
//! view. When either is exceeded, textures that were not used in the current
//! frame are evicted, oldest first, and the views that owned them are told
//! through `on_texture_lost` so they can upload again. A texture drawn this
//! frame is never evicted, so a view showing more than its budget goes over it
//! rather than re-uploading everything every frame, the same rule the decoded
//! image cache follows.
//!
//! RFC-0072 section 4 calls this on memory pressure. The pressure handler is
//! not in this tree; the budget is the pressure signal this store acts on,
//! which is the same policy with the number supplied by configuration instead
//! of by the operating system.

use std::collections::HashMap;

use crate::render::{NativeViewId, PersistentTextureId, TextureDesc};

/// The default ceiling on the GPU bytes persistent textures may hold.
///
/// The same 128 MiB the decoded image cache defaults to, for the same reason:
/// it is a ceiling, not a reservation, and an app that shows a handful of
/// images never gets near it.
pub const DEFAULT_PERSISTENT_TEXTURE_BUDGET_BYTES: u64 = 128 * 1024 * 1024;

/// The default ceiling on one view's persistent textures.
///
/// A quarter of the total, so a page snapshot, a favicon and a thumbnail in
/// one view fit comfortably, and one view with a thousand thumbnails does not
/// starve every other view.
pub const DEFAULT_PER_VIEW_TEXTURE_BUDGET_BYTES: u64 = 32 * 1024 * 1024;

/// One live persistent texture and the binding that samples it.
pub struct PersistentTextureEntry {
    /// The GPU texture. Kept beside the bind group because its size and format
    /// are what a write is validated against.
    pub texture: wgpu::Texture,
    /// Group 1: the texture view and the shared sampler.
    pub bind_group: wgpu::BindGroup,
    /// What it was made as.
    desc: TextureDesc,
}

impl PersistentTextureEntry {
    /// The size and format this texture was made in.
    #[must_use]
    pub const fn desc(&self) -> TextureDesc {
        self.desc
    }
}

struct Entry {
    gpu: PersistentTextureEntry,
    bytes: u64,
    /// The store frame this was last kept, written or drawn in.
    last_used: u64,
}

/// Every persistent texture the engine holds, and the bytes each view spends.
pub struct PersistentTextureStore {
    entries: HashMap<PersistentTextureId, Entry>,
    /// Bytes held per view, the per-view accounting a budget is enforced on.
    view_bytes: HashMap<NativeViewId, u64>,
    /// Frames begun, the clock `last_used` is read against.
    frame: u64,
    resident_bytes: u64,
    budget_bytes: u64,
    per_view_budget_bytes: u64,
    /// Bytes ever uploaded through a write, for tests and telemetry. A steady
    /// frame that only draws must not move it.
    uploaded_bytes: u64,
    evictions: u64,
    /// Reused victim list for [`trim`](Self::trim), so an eviction pass does
    /// not allocate after the first one.
    victims: Vec<(u64, PersistentTextureId, u64)>,
    /// Whether a texture was made, replaced or written since the frame began.
    /// A write changes pixels without changing the instance bytes that draw
    /// them, so the encoder repaints when this is set.
    changed: bool,
}

impl Default for PersistentTextureStore {
    fn default() -> Self {
        Self::with_budgets(
            DEFAULT_PERSISTENT_TEXTURE_BUDGET_BYTES,
            DEFAULT_PER_VIEW_TEXTURE_BUDGET_BYTES,
        )
    }
}

impl PersistentTextureStore {
    /// An empty store with the default budgets.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty store with explicit ceilings.
    #[must_use]
    pub fn with_budgets(budget_bytes: u64, per_view_budget_bytes: u64) -> Self {
        Self {
            entries: HashMap::new(),
            view_bytes: HashMap::new(),
            frame: 0,
            resident_bytes: 0,
            budget_bytes,
            per_view_budget_bytes,
            uploaded_bytes: 0,
            evictions: 0,
            victims: Vec::new(),
            changed: false,
        }
    }

    /// Changes the total budget. Takes effect at the next
    /// [`trim`](Self::trim).
    pub fn set_budget(&mut self, budget_bytes: u64) {
        self.budget_bytes = budget_bytes;
    }

    /// Changes the per-view budget. Takes effect at the next
    /// [`trim`](Self::trim).
    pub fn set_per_view_budget(&mut self, per_view_budget_bytes: u64) {
        self.per_view_budget_bytes = per_view_budget_bytes;
    }

    /// The total ceiling.
    #[must_use]
    pub const fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }

    /// The per-view ceiling.
    #[must_use]
    pub const fn per_view_budget_bytes(&self) -> u64 {
        self.per_view_budget_bytes
    }

    /// GPU bytes held now.
    #[must_use]
    pub const fn resident_bytes(&self) -> u64 {
        self.resident_bytes
    }

    /// GPU bytes held for `view` now.
    #[must_use]
    pub fn view_bytes(&self, view: NativeViewId) -> u64 {
        self.view_bytes.get(&view).copied().unwrap_or(0)
    }

    /// Bytes uploaded through writes, ever.
    #[must_use]
    pub const fn uploaded_bytes(&self) -> u64 {
        self.uploaded_bytes
    }

    /// Textures evicted, ever.
    #[must_use]
    pub const fn evictions(&self) -> u64 {
        self.evictions
    }

    /// How many textures are held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether none is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Starts a frame (or a round of surfaces): every texture used after this
    /// carries the new frame number, and everything older is a candidate for
    /// eviction.
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        self.changed = false;
    }

    /// Whether a texture was made, replaced or written since the frame began.
    #[must_use]
    pub const fn changed_this_frame(&self) -> bool {
        self.changed
    }

    /// The texture `id` names, if it is held.
    #[must_use]
    pub fn get(&self, id: PersistentTextureId) -> Option<&PersistentTextureEntry> {
        self.entries.get(&id).map(|e| &e.gpu)
    }

    /// Makes `id` exist with `desc`, or keeps the one already there, and marks
    /// it used this frame.
    ///
    /// A different description replaces the texture: the view asked for
    /// another size or format under the same key, and the old one is not what
    /// it will write or draw.
    pub fn keep(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        id: PersistentTextureId,
        desc: TextureDesc,
    ) {
        if let Some(entry) = self.entries.get_mut(&id) {
            entry.last_used = self.frame;
            if entry.gpu.desc == desc {
                return;
            }
        }
        self.remove(id);
        if desc.size.0 == 0 || desc.size.1 == 0 {
            return;
        }
        let max = device.limits().max_texture_dimension_2d;
        if desc.size.0 > max || desc.size.1 > max {
            refused_desc(id, desc, max);
            return;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ByardCore - Persistent Texture"),
            size: wgpu::Extent3d {
                width: desc.size.0,
                height: desc.size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: desc.format.to_wgpu(),
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let texture_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ByardCore - Persistent Texture Binding"),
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
        let bytes = desc.bytes();
        self.entries.insert(
            id,
            Entry {
                gpu: PersistentTextureEntry {
                    texture,
                    bind_group,
                    desc,
                },
                bytes,
                last_used: self.frame,
            },
        );
        self.resident_bytes += bytes;
        *self.view_bytes.entry(id.view).or_insert(0) += bytes;
        self.changed = true;
    }

    /// Marks `id` used this frame, if it is held.
    pub fn touch(&mut self, id: PersistentTextureId) {
        if let Some(entry) = self.entries.get_mut(&id) {
            entry.last_used = self.frame;
        }
    }

    /// Uploads `pixels` into `rect` of `id`, only that rectangle.
    ///
    /// Does nothing when the texture is not held (it was evicted, and the view
    /// is told separately) or when the rectangle does not fit it or the pixels
    /// are not exactly that many bytes.
    pub fn write(
        &mut self,
        queue: &wgpu::Queue,
        id: PersistentTextureId,
        rect: (u32, u32, u32, u32),
        pixels: &[u8],
    ) {
        let frame = self.frame;
        let Some(entry) = self.entries.get_mut(&id) else {
            return;
        };
        entry.last_used = frame;
        let (x, y, width, height) = rect;
        let bpp = entry.gpu.desc.format.bytes_per_pixel();
        let expected = u64::from(width) * u64::from(height) * u64::from(bpp);
        if width == 0
            || height == 0
            || x.saturating_add(width) > entry.gpu.desc.size.0
            || y.saturating_add(height) > entry.gpu.desc.size.1
            || pixels.len() as u64 != expected
        {
            refused_write(id, expected);
            return;
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &entry.gpu.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * bpp),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.uploaded_bytes += pixels.len() as u64;
        self.changed = true;
    }

    /// Releases `id`, if it is held.
    pub fn release(&mut self, id: PersistentTextureId) {
        self.remove(id);
    }

    /// Releases every texture `view` owned, because it unmounted.
    pub fn release_view(&mut self, view: NativeViewId) {
        let mut freed = 0;
        self.entries.retain(|id, entry| {
            if id.view == view {
                freed += entry.bytes;
                false
            } else {
                true
            }
        });
        if freed > 0 {
            self.resident_bytes = self.resident_bytes.saturating_sub(freed);
            self.view_bytes.remove(&view);
        }
    }

    fn remove(&mut self, id: PersistentTextureId) -> Option<Entry> {
        let entry = self.entries.remove(&id)?;
        self.resident_bytes = self.resident_bytes.saturating_sub(entry.bytes);
        if let Some(bytes) = self.view_bytes.get_mut(&id.view) {
            *bytes = bytes.saturating_sub(entry.bytes);
            if *bytes == 0 {
                self.view_bytes.remove(&id.view);
            }
        }
        Some(entry)
    }

    /// Evicts hidden textures until both budgets hold, reporting each eviction
    /// through `notify`.
    ///
    /// Hidden means not used in this frame: drawn, kept or written. Entries are
    /// considered oldest first, so a view that stopped showing something long
    /// ago goes before one that was hidden a moment ago. A texture that is on
    /// screen is never chosen, however far over the budget the frame is: the
    /// alternative is evicting what is drawn and uploading it again next
    /// frame, forever.
    pub fn trim(&mut self, mut notify: impl FnMut(PersistentTextureId)) {
        if self.entries.is_empty() {
            return;
        }
        let within = self.resident_bytes <= self.budget_bytes
            && self
                .view_bytes
                .values()
                .all(|bytes| *bytes <= self.per_view_budget_bytes);
        if within {
            return;
        }

        let mut victims = std::mem::take(&mut self.victims);
        victims.clear();
        for (id, entry) in &self.entries {
            if entry.last_used < self.frame {
                victims.push((entry.last_used, *id, entry.bytes));
            }
        }
        // Ties broken by identity so which one goes is the same on every run,
        // not whatever order the map happened to iterate in.
        victims
            .sort_unstable_by_key(|&(last_used, id, _)| (last_used, id.view.raw(), id.key.raw()));

        for &(_, id, _) in &victims {
            let over_total = self.resident_bytes > self.budget_bytes;
            let over_view =
                self.view_bytes.get(&id.view).copied().unwrap_or(0) > self.per_view_budget_bytes;
            if (over_total || over_view) && self.remove(id).is_some() {
                self.evictions += 1;
                notify(id);
            }
        }
        self.victims = victims;
    }
}

/// Names a description the store refused, once per process: the texture is
/// larger than the device can make. A mistake in a view, true on every frame or
/// none, and refusing it keeps it from taking the app down in `create_texture`.
fn refused_desc(id: PersistentTextureId, desc: TextureDesc, max: u32) {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        crate::tell!(
            "  a native view asked for texture {} of view {} at {}x{}, which the \
             device cannot make (its largest is {max}x{max}); nothing was kept.",
            id.key.raw(),
            id.view.raw(),
            desc.size.0,
            desc.size.1
        );
    });
}

/// Names a write the store refused, once per process: the rectangle is outside
/// the texture or the pixels are not exactly its size. A mistake in how a view
/// was written, true on every frame or none, like a refused layer write.
fn refused_write(id: PersistentTextureId, expected: u64) {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        crate::tell!(
            "  a native view wrote texture {} of view {}, which refused it: the \
             rectangle does not fit the texture, or the pixels are not exactly \
             its width x height x 4 bytes ({expected}).",
            id.key.raw(),
            id.view.raw()
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_store_holds_nothing_and_evicts_nothing() {
        let mut store = PersistentTextureStore::new();
        store.begin_frame();
        store.trim(|_| panic!("nothing to evict"));
        assert!(store.is_empty());
        assert_eq!(store.resident_bytes(), 0);
        assert_eq!(store.uploaded_bytes(), 0);
    }

    #[test]
    fn a_description_counts_its_pixels() {
        let desc = TextureDesc::new((16, 8), crate::render::TextureFormat::Rgba8Srgb);
        assert_eq!(desc.bytes(), 16 * 8 * 4);
    }
}
