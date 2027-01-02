//! Dev JIT pipeline: cache, dedup, and background dispatch for MSDF vector
//! icons (RFC-0009 §2 as corrected by §2-B/§2-C).
//!
//! Generation runs on its own one-shot worker thread, never the logic or
//! render thread, so neither ever waits on it. Results cross a `crossbeam`
//! channel to whoever calls [`VectorJit::drain_ready`]; that must be the
//! **logic thread**, the only place a UV slot is allocated and an
//! `AtlasUpload` recorded. This module never touches a `wgpu::Queue`: the
//! render thread alone applies the resulting uploads.
//!
//! The atlas allocator is a **free-cell list with LRU eviction**. All glyphs
//! are uniform `GRID_SIZE × GRID_SIZE` cells, so a shelf/skyline allocator
//! would be overkill, a simple free-cell stack is optimal. When the atlas is
//! full, the least-recently-sampled glyph is evicted and its cell reused; the
//! evicted handle falls back to the placeholder → regenerate-on-next-use path.

use std::collections::HashMap;

use byard_core::encoder::vector_msdf::{ATLAS_LAYERS, ATLAS_SIZE, GUEST_ROWS};
use byard_core::frame::{AtlasUpload, Rect};
use crossbeam_channel::{Receiver, Sender};

use super::generate::{GRID_SIZE, PX_RANGE, generate_path};
use crate::diagnostics::Span;

/// A resident glyph's location in the atlas, everything a `VectorInstance`
/// needs besides its screen rect and tint (RFC-0009 §1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResidentGlyph {
    /// Normalized UV rect within the atlas.
    pub uv_rect: Rect,
    /// Array-texture layer.
    pub layer: u32,
    /// Baked distance range (RFC-0009 §2-E).
    pub px_range: f32,
}

enum CacheEntry {
    Pending,
    Resident {
        glyph: ResidentGlyph,
        /// Owned field bytes, kept around so the upload can be **re-emitted**
        /// on every tick until [`ack_receiver`](VectorJit) confirms the render
        /// thread actually applied it.
        bytes: std::sync::Arc<[u8]>,
        width: u32,
        height: u32,
        /// This upload's identity, echoed back through the ack channel.
        upload_id: u64,
        /// Set once the render thread confirms it applied `upload_id`.
        acked: bool,
        /// Tick at which this glyph was last sampled (via `lookup_or_dispatch`).
        /// The LRU eviction policy evicts the entry with the
        /// smallest `last_used_tick` when the atlas is full, ensuring actively
        /// displayed icons are never evicted.
        last_used_tick: u64,
    },
    /// A hot-reload (RFC-0009 §3) is regenerating this asset. The previous
    /// field's atlas cell is retained in `glyph` so the freshly generated field
    /// lands in the **same UV slot**, the consuming `View` does not remount and
    /// an in-flight size animation stays crisp, and a `lookup` keeps returning
    /// that old glyph so the old texels stay on screen until the new ones land.
    Regenerating {
        glyph: ResidentGlyph,
    },
    /// Generation failed; stays a permanent placeholder until a hot-reload
    /// invalidates the entry.
    Failed,
}

struct JitMessage {
    handle: String,
    result: Result<super::generate::MsdfGlyph, String>,
}

/// Reads the icon at `file` and generates its field. A disk hit skips the
/// field math entirely (RFC-0009 §5).
#[cfg(not(target_family = "wasm"))]
fn field_of(
    file: &std::path::Path,
    cache_dir: Option<&std::path::Path>,
) -> Result<super::generate::MsdfGlyph, String> {
    let svg = std::fs::read(file).map_err(|e| format!("failed to read {}: {e}", file.display()))?;
    super::generate_cached(&svg, GRID_SIZE, PX_RANGE, Span::new(0, 0), cache_dir)
        .map_err(|e| e.headline())
}

/// Says there is none: the icons of a page came with it, as fields.
#[cfg(target_family = "wasm")]
fn field_of(
    file: &std::path::Path,
    _: Option<&std::path::Path>,
) -> Result<super::generate::MsdfGlyph, String> {
    Err(format!(
        "{} did not come with the page: name it in `[assets.vectors] include`",
        file.display()
    ))
}

const CELLS_PER_ROW: u32 = ATLAS_SIZE / GRID_SIZE;
const CELLS_PER_LAYER: u32 = CELLS_PER_ROW * CELLS_PER_ROW;
/// Fixed layer cap. Tied to the atlas the render thread actually creates
/// ([`ATLAS_LAYERS`]) so the allocator can never hand out a layer the atlas
/// doesn't have.
const MAX_LAYERS: u32 = ATLAS_LAYERS;
/// Total cells across all layers.
const TOTAL_CELLS: u32 = CELLS_PER_LAYER * MAX_LAYERS;

/// Cache + dispatcher for dev-mode MSDF generation, owned by the interpreter.
pub struct VectorJit {
    entries: HashMap<String, CacheEntry>,
    sender: Sender<JitMessage>,
    receiver: Receiver<JitMessage>,
    /// Results a headless host waited for ([`VectorJit::wait_for_pending`])
    /// before the tick that drains them; [`VectorJit::drain_ready`] takes
    /// these first, then whatever else has arrived.
    arrived: Vec<JitMessage>,
    /// Synchronous fields in that queue need no extra wake after upload.
    provided: usize,
    /// Whether the last [`VectorJit::drain_ready`] found a generation done.
    landed: bool,
    /// Free-cell stack. Each entry is `(pixel_x, pixel_y,
    /// layer)`. Initialized with every cell in the atlas; cells are popped on
    /// alloc and pushed back on eviction or `Failed` cleanup. Since all glyphs
    /// are uniform `GRID_SIZE × GRID_SIZE`, a free-cell list is optimal, a
    /// shelf/skyline allocator would add complexity with zero benefit.
    free_cells: Vec<(u32, u32, u32)>,
    next_upload_id: u64,
    /// Monotonic tick counter, incremented once per [`drain_ready`] call.
    /// Used for LRU tracking (logic thread only).
    tick: u64,
    /// Receives the ids of uploads the render thread has actually applied
    /// (wired in by the host via [`VectorJit::set_ack_receiver`]; `None` in
    /// contexts with no render thread, e.g. most unit tests, an upload then
    /// simply keeps resending forever, which is harmless there).
    ack_receiver: Option<Receiver<u64>>,
    /// Persistent field-cache directory (RFC-0009 §5). `None` disables the
    /// disk cache (every generation runs); the dev runner points it at
    /// `.byard/cache/vectors/` so cold starts skip regeneration.
    cache_dir: Option<std::path::PathBuf>,
    /// The directory a relative handle is read from; empty for the working
    /// directory.
    asset_root: std::path::PathBuf,
}

impl Default for VectorJit {
    fn default() -> Self {
        let (sender, receiver) = crossbeam_channel::unbounded();
        // Pre-populate the free-cell stack with every cell, last-to-first so
        // the first `pop()` yields cell (0, 0, 0), the natural fill order.
        let mut free_cells =
            Vec::with_capacity((TOTAL_CELLS - GUEST_ROWS * CELLS_PER_ROW) as usize);
        for layer in (0..MAX_LAYERS).rev() {
            let last = layer == MAX_LAYERS - 1;
            let rows = CELLS_PER_ROW - if last { GUEST_ROWS } else { 0 };
            for cy in (0..rows).rev() {
                for cx in (0..CELLS_PER_ROW).rev() {
                    free_cells.push((cx * GRID_SIZE, cy * GRID_SIZE, layer));
                }
            }
        }
        Self {
            entries: HashMap::new(),
            sender,
            receiver,
            arrived: Vec::new(),
            provided: 0,
            landed: false,
            free_cells,
            next_upload_id: 0,
            tick: 0,
            ack_receiver: None,
            cache_dir: None,
            asset_root: std::path::PathBuf::new(),
        }
    }
}

impl VectorJit {
    /// Creates an empty cache with no in-flight or resident glyphs.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the directory a relative handle is read from.
    pub fn set_asset_root(&mut self, dir: std::path::PathBuf) {
        self.asset_root = dir;
    }

    /// Wires in the channel the render thread reports applied-upload ids
    /// through (see [`byard_core::encoder::EncoderSubsystem::set_vector_ack_sender`]).
    /// Without this, a resident glyph's upload is re-attached to every tick's
    /// frame forever rather than only until acknowledged, correct but
    /// wasteful, so callers with a real render thread should always wire it.
    pub fn set_ack_receiver(&mut self, rx: Receiver<u64>) {
        self.ack_receiver = Some(rx);
    }

    /// Points the JIT at a persistent field-cache directory (RFC-0009 §5),
    /// so generation consults `.byard/cache/vectors/` before running the field
    /// math. Call once at setup; `None` (the default) disables the disk cache.
    pub fn set_cache_dir(&mut self, dir: std::path::PathBuf) {
        self.cache_dir = Some(dir);
    }

    /// Takes in a field that was generated earlier, as `handle` (RFC-0082 §2).
    /// It is resident from the first frame, so nothing is read or generated
    /// for it.
    pub fn provide(&mut self, handle: String, glyph: super::generate::MsdfGlyph) {
        self.entries
            .insert(String::from(&*handle), CacheEntry::Pending);
        self.provided += 1;
        self.arrived.push(JitMessage {
            handle,
            result: Ok(glyph),
        });
    }

    /// Whether a field is still being generated on a worker thread: its result
    /// arrives on a later tick, so a frame drawn now is not the last one.
    #[must_use]
    pub fn is_generating(&self) -> bool {
        self.entries
            .values()
            .any(|e| matches!(e, CacheEntry::Pending | CacheEntry::Regenerating { .. }))
    }

    /// Whether a generation has ended that no tick has seen yet.
    #[must_use]
    pub fn has_arrivals(&self) -> bool {
        !self.arrived.is_empty() || !self.receiver.is_empty()
    }

    /// Whether a generation ended by the last tick, so this frame is the first
    /// one with that icon in it.
    #[must_use]
    pub const fn landed(&self) -> bool {
        self.landed
    }

    /// Looks up `handle` (an SVG file path). Returns its resident atlas
    /// location if already generated; otherwise dispatches a one-shot
    /// generation task (deduped, a second miss on the same handle while one
    /// is already pending does not spawn another) and returns `None`, so the
    /// caller emits a placeholder this tick and the frame never waits.
    pub fn lookup_or_dispatch(&mut self, handle: &str) -> Option<ResidentGlyph> {
        // `"icons/{name}.svg"` of no name is no icon either.
        if handle.is_empty() || handle.ends_with("/.svg") {
            return None;
        }
        match self.entries.get_mut(handle) {
            // While regenerating, keep returning the *old* resident glyph so the
            // previous field stays on screen until the new one lands.
            Some(CacheEntry::Resident {
                glyph,
                last_used_tick,
                ..
            }) => {
                *last_used_tick = self.tick;
                return Some(*glyph);
            }
            Some(CacheEntry::Regenerating { glyph }) => {
                return Some(*glyph);
            }
            Some(CacheEntry::Pending | CacheEntry::Failed) => return None,
            None => {}
        }
        self.entries.insert(handle.to_string(), CacheEntry::Pending);
        self.dispatch(handle.to_string());
        None
    }

    /// RFC-0020 §2 Tier 2: like [`lookup_or_dispatch`](Self::lookup_or_dispatch),
    /// but for a `Canvas` `path(d: …)` command on a canvas of `size`, instead of
    /// a file. `handle` must be a stable content key (derived from the path data
    /// and canvas size), so an unchanged path re-rendered every tick is a pure
    /// cache hit and only a genuinely new `d` string dispatches a generation.
    ///
    /// Everything downstream, dedup, the free-cell allocator, LRU eviction,
    /// re-emitted uploads until ack, is shared with the file-backed path.
    pub fn lookup_or_dispatch_path(
        &mut self,
        handle: &str,
        d: &str,
        size: (f32, f32),
    ) -> Option<ResidentGlyph> {
        if handle.is_empty() {
            return None;
        }
        match self.entries.get_mut(handle) {
            Some(CacheEntry::Resident {
                glyph,
                last_used_tick,
                ..
            }) => {
                *last_used_tick = self.tick;
                return Some(*glyph);
            }
            Some(CacheEntry::Regenerating { glyph }) => {
                return Some(*glyph);
            }
            Some(CacheEntry::Pending | CacheEntry::Failed) => return None,
            None => {}
        }
        self.entries.insert(handle.to_string(), CacheEntry::Pending);
        self.dispatch_path(handle.to_string(), d.to_string(), size);
        None
    }

    /// Invalidates one asset by handle (its source path string) on hot-reload
    /// (RFC-0009 §3). A resident asset re-dispatches generation while
    /// keeping its atlas cell, [`drain_ready`](Self::drain_ready) then reuses
    /// that slot so existing `VectorInstance`s are untouched. A failed asset is
    /// cleared so the next lookup regenerates it fresh. Returns `true` if the
    /// handle was known and a regeneration was (re)started.
    ///
    /// Handles already `Pending`/`Regenerating` are left alone: a worker is
    /// already in flight and re-dispatching would race two writers on one cell;
    /// the freshest bytes are picked up by the *next* invalidation after it
    /// lands. **Logic thread only**, like every other cache mutation.
    pub fn invalidate(&mut self, handle: &str) -> bool {
        match self.entries.get(handle) {
            Some(CacheEntry::Resident { glyph, .. }) => {
                let glyph = *glyph;
                self.entries
                    .insert(handle.to_string(), CacheEntry::Regenerating { glyph });
                self.dispatch(handle.to_string());
                true
            }
            Some(CacheEntry::Failed) => {
                // Drop it; the next `lookup_or_dispatch` dispatches a fresh
                // generation into a newly allocated cell.
                self.entries.remove(handle);
                true
            }
            Some(CacheEntry::Pending | CacheEntry::Regenerating { .. }) | None => false,
        }
    }

    /// Invalidates whichever cached asset(s) resolve to the file at `changed`
    /// (RFC-0009 §3). The file watcher reports absolute paths while a
    /// handle is the (possibly relative) string from source, so both sides are
    /// canonicalized before comparison. Returns `true` if any entry matched.
    pub fn invalidate_path(&mut self, changed: &std::path::Path) -> bool {
        let Ok(target) = std::fs::canonicalize(changed) else {
            return false;
        };
        let matches: Vec<String> = self
            .entries
            .keys()
            .filter(|h| std::fs::canonicalize(self.asset_root.join(h)).is_ok_and(|c| c == target))
            .cloned()
            .collect();
        let mut any = false;
        for handle in matches {
            any |= self.invalidate(&handle);
        }
        any
    }

    fn dispatch(&self, handle: String) {
        let tx = self.sender.clone();
        let cache_dir = self.cache_dir.clone();
        let file = self.asset_root.join(&handle);
        byard_core::task::background(move || {
            let result = field_of(&file, cache_dir.as_deref());
            let _ = tx.send(JitMessage { handle, result });
        });
    }

    /// [`dispatch`](Self::dispatch) for path data (RFC-0020 Tier 2): the same
    /// worker-thread + channel discipline (never on the render or logic
    /// thread) and the same persistent field cache.
    fn dispatch_path(&self, handle: String, d: String, size: (f32, f32)) {
        let tx = self.sender.clone();
        let cache_dir = self.cache_dir.clone();
        byard_core::task::background(move || {
            let source = format!("path {} {} {d}", size.0, size.1);
            let result = super::cache::cached(
                source.as_bytes(),
                GRID_SIZE,
                PX_RANGE,
                cache_dir.as_deref(),
                || generate_path(&d, size, GRID_SIZE, PX_RANGE, Span::new(0, 0)),
            )
            .map_err(|e| e.headline());
            let _ = tx.send(JitMessage { handle, result });
        });
    }

    /// Blocks until every field still being generated has arrived, or until
    /// `timeout` passes. For a headless host (`byard shot`, `byard test`): a
    /// field then lands on the tick after the one that asked for it, however
    /// fast the machine is, so the same command draws the same picture. A
    /// windowed app never calls it; its frames don't wait.
    pub fn wait_for_pending(&mut self, timeout: std::time::Duration) {
        let deadline = byard_core::time::Instant::now() + timeout;
        loop {
            let waiting = self
                .entries
                .iter()
                .filter(|(handle, e)| {
                    matches!(e, CacheEntry::Pending | CacheEntry::Regenerating { .. })
                        && !self.arrived.iter().any(|m| &m.handle == *handle)
                })
                .count();
            if waiting == 0 {
                return;
            }
            let left = deadline.saturating_duration_since(byard_core::time::Instant::now());
            match self.receiver.recv_timeout(left) {
                Ok(msg) => self.arrived.push(msg),
                Err(_) => return,
            }
        }
    }

    /// Drains every generation that completed since the last call, allocates
    /// each a fresh atlas cell, marks it resident, and returns the
    /// [`AtlasUpload`]s to attach to this tick's frame, plus a re-send of
    /// every still-unacknowledged resident upload, so a `RenderFrame` the
    /// render thread happens to skip never permanently loses one. **Logic
    /// thread only**, call once per tick, before building the frame.
    pub fn drain_ready(&mut self) -> Vec<AtlasUpload> {
        self.tick += 1;
        let mut uploads = Vec::new();

        // Mark acknowledged uploads first, so the resend pass below doesn't
        // re-attach one the render thread already confirmed this same tick.
        if let Some(rx) = &self.ack_receiver {
            let mut acked_ids = std::collections::HashSet::new();
            while let Ok(id) = rx.try_recv() {
                acked_ids.insert(id);
            }
            if !acked_ids.is_empty() {
                for entry in self.entries.values_mut() {
                    if let CacheEntry::Resident {
                        upload_id, acked, ..
                    } = entry
                    {
                        if acked_ids.contains(upload_id) {
                            *acked = true;
                        }
                    }
                }
            }
        }

        // Handles that just became resident this call already have their one
        // upload pushed below; skip them in the resend pass so they aren't
        // double-uploaded on their very first tick.
        let mut just_completed: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut done = std::mem::take(&mut self.arrived);
        while let Ok(msg) = self.receiver.try_recv() {
            done.push(msg);
        }
        self.landed = done.len() > std::mem::take(&mut self.provided);
        for msg in done {
            match msg.result {
                Ok(glyph) => {
                    // A hot-reload regeneration reuses the retained cell so the
                    // UV slot is stable; a first-time miss allocates one.
                    let cell = match self.entries.get(&msg.handle) {
                        Some(CacheEntry::Regenerating { glyph }) => Some(cell_of(glyph)),
                        _ => self.alloc_cell_or_evict(),
                    };
                    if let Some((x, y, layer)) = cell {
                        just_completed.insert(msg.handle.clone());
                        self.place_glyph(msg.handle, &glyph, x, y, layer, &mut uploads);
                    } else {
                        // Should never happen: eviction guarantees a cell unless
                        // every entry is Pending/Regenerating (no evictable target).
                        byard_core::tell!(
                            "vector atlas is full with no evictable entry; {} could not be placed",
                            msg.handle
                        );
                        self.entries.insert(msg.handle, CacheEntry::Failed);
                    }
                }
                Err(reason) => {
                    byard_core::tell!(
                        "failed to generate an MSDF field for {}: {reason}",
                        msg.handle
                    );
                    self.entries.insert(msg.handle, CacheEntry::Failed);
                }
            }
        }
        // Re-attach every still-unacknowledged resident upload so a skipped
        // RenderFrame never loses it permanently, no arbitrary time or tick
        // limit, since generation/render pacing can't be bounded in general;
        // this simply stops once the render thread confirms receipt.
        for (handle, entry) in &mut self.entries {
            if just_completed.contains(handle) {
                continue;
            }
            if let CacheEntry::Resident {
                glyph,
                bytes,
                width,
                height,
                upload_id,
                acked,
                ..
            } = entry
            {
                if !*acked {
                    let (x, y, layer) = cell_of(glyph);
                    uploads.push(AtlasUpload {
                        layer,
                        x,
                        y,
                        width: *width,
                        height: *height,
                        bytes: bytes.to_vec(),
                        id: *upload_id,
                    });
                }
            }
        }
        uploads
    }

    /// Records a freshly generated `glyph` as resident in the cell at
    /// (`x`, `y`, `layer`) and appends its [`AtlasUpload`] to `uploads`. Used
    /// for both a first-time placement (a newly allocated cell) and a hot-reload
    /// regeneration (the retained cell), so the two paths can't drift.
    fn place_glyph(
        &mut self,
        handle: String,
        glyph: &super::generate::MsdfGlyph,
        x: u32,
        y: u32,
        layer: u32,
        uploads: &mut Vec<AtlasUpload>,
    ) {
        #[allow(clippy::cast_precision_loss)]
        let atlas_size = ATLAS_SIZE as f32;
        #[allow(clippy::cast_precision_loss)]
        let cell_size = GRID_SIZE as f32;
        let uv_rect = Rect::new(
            x as f32 / atlas_size,
            y as f32 / atlas_size,
            cell_size / atlas_size,
            cell_size / atlas_size,
        );
        let upload_id = self.next_upload_id;
        self.next_upload_id += 1;
        let bytes: std::sync::Arc<[u8]> = glyph.bitmap.clone().into();
        uploads.push(AtlasUpload {
            layer,
            x,
            y,
            width: glyph.width,
            height: glyph.height,
            bytes: bytes.to_vec(),
            id: upload_id,
        });

        self.entries.insert(
            handle,
            CacheEntry::Resident {
                glyph: ResidentGlyph {
                    uv_rect,
                    layer,
                    px_range: glyph.px_range,
                },
                bytes,
                width: glyph.width,
                height: glyph.height,
                upload_id,
                acked: false,
                last_used_tick: self.tick,
            },
        );
    }

    /// Pops a free cell, or LRU-evicts the least-recently-sampled **acked**
    /// resident glyph to reclaim one. Evicted handles are
    /// removed from `entries` so a subsequent `lookup_or_dispatch` dispatches
    /// a fresh generation, the placeholder path handles the one-frame
    /// gap transparently. Returns `None` only if every cell is occupied by a
    /// non-evictable entry (Pending, Regenerating, or unacked Resident).
    fn alloc_cell_or_evict(&mut self) -> Option<(u32, u32, u32)> {
        if let Some(cell) = self.free_cells.pop() {
            return Some(cell);
        }
        // Atlas full, find the LRU eviction candidate. Only evict acked
        // Resident entries: an unacked entry's upload hasn't reached the
        // render thread yet (evicting it would leak a GPU cell), and
        // Pending/Regenerating entries have in-flight workers.
        let victim = self
            .entries
            .iter()
            .filter_map(|(handle, entry)| match entry {
                CacheEntry::Resident {
                    acked: true,
                    last_used_tick,
                    glyph,
                    ..
                } => Some((handle.clone(), *last_used_tick, *glyph)),
                _ => None,
            })
            .min_by_key(|(_, tick, _)| *tick);

        if let Some((handle, _, glyph)) = victim {
            let cell = cell_of(&glyph);
            self.entries.remove(&handle);
            Some(cell)
        } else {
            None
        }
    }

    /// Evicts every resident glyph not sampled during the most recent tick,
    /// returning its cell to the free list (RFC-0072 §4 critical pressure).
    pub fn evict_offscreen(&mut self) {
        let current_tick = self.tick;
        let mut evicted = Vec::new();
        for (handle, entry) in &self.entries {
            if let CacheEntry::Resident {
                glyph,
                last_used_tick,
                ..
            } = entry
                && *last_used_tick < current_tick
            {
                evicted.push((handle.clone(), cell_of(glyph)));
            }
        }
        for (handle, cell) in evicted {
            self.entries.remove(&handle);
            self.free_cells.push(cell);
        }
        self.entries.shrink_to_fit();
    }

    /// Returns the number of free cells currently available (for testing).
    #[cfg(test)]
    fn free_cell_count(&self) -> usize {
        self.free_cells.len()
    }

    /// Creates a `VectorJit` with a tiny atlas for tests that need to exercise
    /// eviction without spawning thousands of threads. `n_cells` cells are
    /// placed in layer 0, each at `(i * GRID_SIZE, 0)`.
    #[cfg(test)]
    fn new_tiny(n_cells: u32) -> Self {
        let (sender, receiver) = crossbeam_channel::unbounded();
        let mut free_cells = Vec::with_capacity(n_cells as usize);
        for i in (0..n_cells).rev() {
            free_cells.push((i * GRID_SIZE, 0, 0));
        }
        Self {
            entries: HashMap::new(),
            sender,
            receiver,
            arrived: Vec::new(),
            provided: 0,
            landed: false,
            free_cells,
            next_upload_id: 0,
            tick: 0,
            ack_receiver: None,
            cache_dir: None,
            asset_root: std::path::PathBuf::new(),
        }
    }
}

/// The atlas cell (pixel `x`, pixel `y`, `layer`) a resident glyph occupies,
/// recovered from its normalized UV rect, the inverse of the placement math in
/// [`VectorJit::place_glyph`]. Used to reuse a cell on regeneration and to
/// re-address an unacknowledged upload.
fn cell_of(glyph: &ResidentGlyph) -> (u32, u32, u32) {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let x = (glyph.uv_rect.x * ATLAS_SIZE as f32).round() as u32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let y = (glyph.uv_rect.y * ATLAS_SIZE as f32).round() as u32;
    (x, y, glyph.layer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prebuilt_field_needs_no_worker_wake_but_a_concurrent_generation_does() {
        let mut jit = VectorJit::new_tiny(3);
        let field = || super::super::generate::MsdfGlyph {
            bitmap: vec![0; (GRID_SIZE * GRID_SIZE * 4) as usize],
            width: GRID_SIZE,
            height: GRID_SIZE,
            px_range: PX_RANGE,
        };
        jit.provide("first".into(), field());
        assert_eq!(jit.drain_ready().len(), 1);
        assert!(!jit.landed());
        jit.provide("second".into(), field());
        jit.sender
            .send(JitMessage {
                handle: "worker".into(),
                result: Ok(field()),
            })
            .unwrap();
        jit.drain_ready();
        assert!(jit.landed());
        jit.drain_ready();
        assert!(!jit.landed());
    }

    fn write_gear_fixture() -> String {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/svg/gear.svg").to_string();
        assert!(std::path::Path::new(&path).exists(), "fixture must exist");
        path
    }

    fn wait_for_drain(jit: &mut VectorJit) -> Vec<AtlasUpload> {
        // Generation is fast (32x32 grid); a short poll loop is enough and
        // keeps the test from being flaky under CI load.
        for _ in 0..200 {
            let uploads = jit.drain_ready();
            if !uploads.is_empty() {
                return uploads;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Vec::new()
    }

    /// Drains and acknowledges until every handle in `handles` is resident
    /// and a drain returns nothing, which only happens once every upload has
    /// been acknowledged (an unacknowledged one is re-sent on every drain).
    ///
    /// Acknowledging only some drains is a race: a glyph that completes in an
    /// unacknowledged drain stays unacked, so it cannot be evicted, and its
    /// resends look like new uploads to whatever the test checks next.
    fn settle_acked(
        jit: &mut VectorJit,
        ack_tx: &crossbeam_channel::Sender<u64>,
        handles: &[&str],
    ) {
        for _ in 0..500 {
            let uploads = jit.drain_ready();
            for up in &uploads {
                ack_tx.send(up.id).unwrap();
            }
            if uploads.is_empty() && handles.iter().all(|h| jit.lookup_or_dispatch(h).is_some()) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the glyphs did not become resident and acknowledged within 5s");
    }

    #[test]
    fn first_miss_returns_none_and_dispatches() {
        let path = write_gear_fixture();
        let mut jit = VectorJit::new();
        assert!(jit.lookup_or_dispatch(&path).is_none());
    }

    #[test]
    fn an_icon_with_no_name_is_not_looked_for() {
        let mut jit = VectorJit::new();
        for handle in ["", "assets/icons/.svg"] {
            assert!(jit.lookup_or_dispatch(handle).is_none());
            assert!(!jit.is_generating(), "{handle}");
        }
    }

    #[test]
    fn after_a_wait_the_next_drain_has_the_field_however_slow_the_worker() {
        // A headless shot waits for what the last frame asked for, so the
        // field lands on the very next tick: no poll loop, no sleep.
        let path = write_gear_fixture();
        let mut jit = VectorJit::new();
        assert!(jit.lookup_or_dispatch(&path).is_none());
        assert!(jit.is_generating());
        jit.wait_for_pending(std::time::Duration::from_secs(30));
        assert_eq!(
            jit.drain_ready().len(),
            1,
            "the field lands on the first drain"
        );
        assert!(!jit.is_generating());
        assert!(jit.lookup_or_dispatch(&path).is_some());
    }

    #[test]
    fn a_wait_with_nothing_pending_returns_at_once() {
        let mut jit = VectorJit::new();
        let start = std::time::Instant::now();
        jit.wait_for_pending(std::time::Duration::from_secs(30));
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        assert_eq!(jit.drain_ready().len(), 0);
    }

    #[test]
    fn a_later_tick_resolves_the_same_handle_to_resident() {
        let path = write_gear_fixture();
        let mut jit = VectorJit::new();
        assert!(jit.lookup_or_dispatch(&path).is_none());
        let uploads = wait_for_drain(&mut jit);
        assert_eq!(
            uploads.len(),
            1,
            "exactly one glyph should have been generated"
        );
        let resident = jit
            .lookup_or_dispatch(&path)
            .expect("the handle must be resident after draining");
        assert_eq!(resident.layer, 0);
    }

    #[test]
    fn an_unacknowledged_upload_is_resent_on_subsequent_ticks() {
        // Regression: `RenderFrame`s are read latest-wins by the render
        // thread (RFC-0001 §5.2). A one-shot upload attached to exactly the
        // tick it completed on can land in a skipped frame and be lost
        // forever, even though the cache believes the glyph is resident. The
        // fix re-attaches the same upload every tick until acknowledged.
        let path = write_gear_fixture();
        let mut jit = VectorJit::new();
        assert!(jit.lookup_or_dispatch(&path).is_none());
        let first = wait_for_drain(&mut jit);
        assert_eq!(
            first.len(),
            1,
            "the completing tick emits exactly one upload"
        );

        let second = jit.drain_ready();
        assert_eq!(
            second.len(),
            1,
            "the very next tick must resend the same upload, not drop it"
        );
        assert_eq!(second[0].id, first[0].id);
        assert_eq!(second[0].layer, first[0].layer);
        assert_eq!(second[0].x, first[0].x);
        assert_eq!(second[0].y, first[0].y);
        assert_eq!(second[0].bytes, first[0].bytes);
    }

    #[test]
    fn resend_survives_a_burst_of_ticks_before_any_render_read() {
        // Regression (found via manual testing): a real dev session can burst
        // through hundreds of logic ticks before the render thread's very
        // first draw (e.g. a flurry of startup/resize input keeps the logic
        // thread off the idle-park path, RFC-0001 §5.1). Since there is no
        // time or tick limit, only "has it been acknowledged?", no burst,
        // however large, can exhaust the resend.
        let path = write_gear_fixture();
        let mut jit = VectorJit::new();
        assert!(jit.lookup_or_dispatch(&path).is_none());
        let first = wait_for_drain(&mut jit);
        assert_eq!(first.len(), 1);

        for _ in 0..500 {
            jit.drain_ready();
        }

        let after_burst = jit.drain_ready();
        assert_eq!(
            after_burst.len(),
            1,
            "an unacknowledged upload must still be attached after hundreds of ticks"
        );
    }

    #[test]
    fn acknowledging_an_upload_stops_the_resend() {
        let path = write_gear_fixture();
        let mut jit = VectorJit::new();
        let (ack_tx, ack_rx) = crossbeam_channel::unbounded();
        jit.set_ack_receiver(ack_rx);

        assert!(jit.lookup_or_dispatch(&path).is_none());
        let first = wait_for_drain(&mut jit);
        assert_eq!(first.len(), 1);

        ack_tx.send(first[0].id).unwrap();
        let after_ack = jit.drain_ready();
        assert!(
            after_ack.is_empty(),
            "an acknowledged upload must not be resent"
        );
    }

    #[test]
    fn duplicate_misses_before_drain_generate_only_once() {
        let path = write_gear_fixture();
        let mut jit = VectorJit::new();
        assert!(jit.lookup_or_dispatch(&path).is_none());
        // A second miss on the same handle while it is still pending must not
        // spawn a second generation task.
        assert!(jit.lookup_or_dispatch(&path).is_none());
        let uploads = wait_for_drain(&mut jit);
        assert_eq!(
            uploads.len(),
            1,
            "the duplicate miss must not have generated twice"
        );
    }

    #[test]
    fn a_missing_file_fails_without_panicking() {
        let mut jit = VectorJit::new();
        assert!(jit.lookup_or_dispatch("/nonexistent/icon.svg").is_none());
        for _ in 0..100 {
            jit.drain_ready();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // A second lookup on the now-`Failed` handle must stay `None`, not panic.
        assert!(jit.lookup_or_dispatch("/nonexistent/icon.svg").is_none());
    }

    // ── Hot-reload invalidation ──────────────────────────────────────

    /// Writes `content` to a fresh, uniquely named temp `.svg` and returns its
    /// path. Each test gets its own file so overwrites never race a sibling.
    fn temp_svg(tag: &str, content: &str) -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("byard_jit_{tag}_{nanos}.svg"));
        std::fs::write(&path, content).unwrap();
        path.to_str().unwrap().to_string()
    }

    const SQUARE_SMALL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
        <path d="M8 8 L16 8 L16 16 L8 16 Z" fill="#000000"/></svg>"##;
    const SQUARE_LARGE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
        <path d="M2 2 L22 2 L22 22 L2 22 Z" fill="#000000"/></svg>"##;

    /// Poll `drain_ready` until an upload whose id differs from `known` appears
    /// (i.e. a *new* generation landed, not a resend of the old one).
    fn wait_for_new_upload(jit: &mut VectorJit, known: u64) -> Option<AtlasUpload> {
        for _ in 0..200 {
            for up in jit.drain_ready() {
                if up.id != known {
                    return Some(up);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        None
    }

    #[test]
    fn invalidate_regenerates_the_field_into_the_same_atlas_cell() {
        let path = temp_svg("reuse", SQUARE_SMALL);
        let mut jit = VectorJit::new();
        assert!(jit.lookup_or_dispatch(&path).is_none());
        let first = wait_for_drain(&mut jit);
        assert_eq!(first.len(), 1, "one glyph should have been generated");
        let resident1 = jit.lookup_or_dispatch(&path).expect("must be resident");

        // Edit the asset on disk and invalidate it, as a hot-reload would.
        std::fs::write(&path, SQUARE_LARGE).unwrap();
        assert!(jit.invalidate(&path), "a resident asset must invalidate");

        let regen = wait_for_new_upload(&mut jit, first[0].id)
            .expect("the regenerated field must produce a fresh upload");

        // Same cell (stable UV slot) so in-flight instances stay valid...
        assert_eq!(
            (regen.x, regen.y, regen.layer),
            (first[0].x, first[0].y, first[0].layer),
            "the regenerated field must reuse the original atlas cell"
        );
        // ...but genuinely new texels and a new upload id.
        assert_ne!(
            regen.bytes, first[0].bytes,
            "a changed SVG must produce a different field"
        );
        assert_ne!(regen.id, first[0].id);

        // The resident glyph the call site samples is unchanged (same UV rect).
        let resident2 = jit.lookup_or_dispatch(&path).expect("still resident");
        assert_eq!(resident2.uv_rect, resident1.uv_rect);
        assert_eq!(resident2.layer, resident1.layer);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn lookup_during_regeneration_keeps_returning_the_old_glyph() {
        let path = temp_svg("regen_lookup", SQUARE_SMALL);
        let mut jit = VectorJit::new();
        assert!(jit.lookup_or_dispatch(&path).is_none());
        let _ = wait_for_drain(&mut jit);
        let old = jit.lookup_or_dispatch(&path).expect("resident");

        std::fs::write(&path, SQUARE_LARGE).unwrap();
        assert!(jit.invalidate(&path));

        // Before the new field lands, the call site must still get the old
        // glyph, never a `None` placeholder that would blink the icon out.
        assert_eq!(
            jit.lookup_or_dispatch(&path),
            Some(old),
            "regenerating must not drop the previous field"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn invalidate_is_a_noop_for_an_unknown_handle() {
        let mut jit = VectorJit::new();
        assert!(!jit.invalidate("/never/looked/up.svg"));
    }

    #[test]
    fn invalidate_path_matches_a_resident_asset_by_canonical_path() {
        let path = temp_svg("bypath", SQUARE_SMALL);
        let mut jit = VectorJit::new();
        assert!(jit.lookup_or_dispatch(&path).is_none());
        let _ = wait_for_drain(&mut jit);

        assert!(
            jit.invalidate_path(std::path::Path::new(&path)),
            "an absolute path to a resident asset must invalidate it"
        );
        assert!(
            !jit.invalidate_path(std::path::Path::new("/no/such/file.svg")),
            "an unrelated path must not invalidate anything"
        );

        let _ = std::fs::remove_file(&path);
    }

    // ── LRU eviction ────────────────────────────────────────────────

    #[test]
    fn free_cells_are_consumed_and_correct() {
        let jit = VectorJit::new();
        let for_apps = GUEST_ROWS * CELLS_PER_ROW;
        assert_eq!(jit.free_cell_count(), (TOTAL_CELLS - for_apps) as usize);
    }

    /// Number of cells for the tiny test atlas, small enough to fill with
    /// real MSDF generations without spawning thousands of threads.
    const TINY_CELLS: u32 = 4;

    #[test]
    fn filling_the_atlas_evicts_the_lru_glyph() {
        // Use a tiny atlas (4 cells) so we only spawn 5 worker threads total.
        let mut jit = VectorJit::new_tiny(TINY_CELLS);
        let (ack_tx, ack_rx) = crossbeam_channel::unbounded();
        jit.set_ack_receiver(ack_rx);

        let total = TINY_CELLS as usize;
        let mut paths = Vec::with_capacity(total);
        for i in 0..total {
            let path = temp_svg(&format!("lru_{i}"), SQUARE_SMALL);
            assert!(jit.lookup_or_dispatch(&path).is_none());
            paths.push(path);
        }
        // Each gets a cell, and every upload is acknowledged, so each is
        // evictable.
        let handles: Vec<&str> = paths.iter().map(String::as_str).collect();
        settle_acked(&mut jit, &ack_tx, &handles);
        assert_eq!(jit.free_cell_count(), 0, "atlas should be full");

        // Access all except the first one to make it the LRU.
        jit.drain_ready(); // bump tick
        for p in &paths[1..] {
            jit.lookup_or_dispatch(p);
        }

        // Now add one more, it should evict the LRU (paths[0]).
        let extra = temp_svg("lru_extra", SQUARE_SMALL);
        assert!(jit.lookup_or_dispatch(&extra).is_none());
        // On a full atlas it can only be placed by evicting one.
        settle_acked(&mut jit, &ack_tx, &[&extra]);

        // The evicted glyph (paths[0]) should no longer be resident.
        assert!(
            jit.lookup_or_dispatch(&paths[0]).is_none(),
            "the LRU glyph must have been evicted"
        );
        // The new glyph should be resident.
        assert!(
            jit.lookup_or_dispatch(&extra).is_some(),
            "the newly placed glyph must be resident"
        );

        // Clean up.
        for p in &paths {
            let _ = std::fs::remove_file(p);
        }
        let _ = std::fs::remove_file(&extra);
    }

    #[test]
    fn evicted_then_recalled_glyph_resolves_correctly() {
        // A glyph that was evicted and then looked up again must dispatch a
        // fresh generation and resolve correctly, never panic.
        let mut jit = VectorJit::new_tiny(TINY_CELLS);
        let (ack_tx, ack_rx) = crossbeam_channel::unbounded();
        jit.set_ack_receiver(ack_rx);

        let total = TINY_CELLS as usize;
        let mut paths = Vec::with_capacity(total);
        for i in 0..total {
            let path = temp_svg(&format!("recall_{i}"), SQUARE_SMALL);
            assert!(jit.lookup_or_dispatch(&path).is_none());
            paths.push(path);
        }
        let handles: Vec<&str> = paths.iter().map(String::as_str).collect();
        settle_acked(&mut jit, &ack_tx, &handles);

        // Make paths[0] the LRU.
        jit.drain_ready();
        for p in &paths[1..] {
            jit.lookup_or_dispatch(p);
        }

        // Trigger eviction by adding a new glyph.
        let extra = temp_svg("recall_extra", SQUARE_SMALL);
        jit.lookup_or_dispatch(&extra);
        // Drain and ack the extra glyph so its resends don't pollute later drains.
        settle_acked(&mut jit, &ack_tx, &[&extra]);

        // paths[0] was evicted. Look it up again, must re-dispatch.
        assert!(
            jit.lookup_or_dispatch(&paths[0]).is_none(),
            "evicted glyph must return None (placeholder)"
        );
        // Drain and ack until the re-dispatched glyph becomes resident.
        settle_acked(&mut jit, &ack_tx, &[&paths[0]]);
        assert!(
            jit.lookup_or_dispatch(&paths[0]).is_some(),
            "re-dispatched glyph must be resident again"
        );

        for p in &paths {
            let _ = std::fs::remove_file(p);
        }
        let _ = std::fs::remove_file(&extra);
    }

    #[test]
    fn a_field_made_earlier_is_there_on_the_first_tick() {
        let mut jit = VectorJit::new();
        let glyph = super::super::generate::MsdfGlyph {
            bitmap: vec![9; (GRID_SIZE * GRID_SIZE * 4) as usize],
            width: GRID_SIZE,
            height: GRID_SIZE,
            px_range: PX_RANGE,
        };
        jit.provide("no/such/file.svg".to_string(), glyph);
        assert_eq!(jit.drain_ready().len(), 1);
        assert!(jit.lookup_or_dispatch("no/such/file.svg").is_some());
        assert!(!jit.is_generating());
    }
}
