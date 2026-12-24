//! External textures and subsurface lease coordination for platform views.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{
    ExternalChain, ExternalSource, ExternalSupport, ExternalSync, Layout, PlatformPresentation,
    RenderCtx, TextureFormat, TextureKey,
};
use crate::frame::ImageFit;

#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each consumer holds an independent lease"
)]
struct SharedSlot {
    buffer_id: u64,
    source: ExternalSource,
    format: TextureFormat,
    sync: ExternalSync,
    imported_in_chain: bool,
    subsurface_busy: bool,
    texture_busy: bool,
    handoff_pending: bool,
}

impl SharedSlot {
    fn is_busy(&self) -> bool {
        self.subsurface_busy || self.texture_busy || self.handoff_pending
    }
}

type ChainFactory = Arc<dyn Fn() -> ExternalChain + Send + Sync>;
type SlotFreeCallback = Arc<dyn Fn(u64, usize) + Send + Sync>;

#[derive(Default)]
struct Content {
    text_input: Option<(
        crate::frame::Rect,
        Option<Arc<crate::frame::SurroundingText>>,
    )>,
    support: Option<Arc<ExternalSupport>>,
    chain: Option<ExternalChain>,
    chain_submitted_to_encoder: bool,
    chain_factory: Option<ChainFactory>,
    on_slot_free: Option<SlotFreeCallback>,
    generation: u64,
    slots: Vec<Option<SharedSlot>>,
    retired_slots: Vec<(u64, Vec<Option<SharedSlot>>)>,
    latest_slot: Option<usize>,
    pending_handoff: Option<(u64, u64, usize, ExternalSource)>,
    imports: Vec<(usize, ExternalSource, TextureFormat)>,
    retired: Vec<TextureKey>,
}

impl Content {
    fn clear_pending_handoff(
        &mut self,
        only_if_stale: bool,
    ) -> Option<(SlotFreeCallback, u64, usize)> {
        let (h_gen, _, h_idx, _) = self.pending_handoff.take()?;
        let stale = h_gen != self.generation || self.latest_slot != Some(h_idx);
        let slots = if self.generation == h_gen {
            Some(&mut self.slots)
        } else {
            self.retired_slots
                .iter_mut()
                .find(|(g, _)| *g == h_gen)
                .map(|(_, retired)| retired)
        };
        let mut notice = None;
        if let Some(slots) = slots
            && let Some(Some(entry)) = slots.get_mut(h_idx)
        {
            entry.handoff_pending = false;
            if (!only_if_stale || stale)
                && !entry.is_busy()
                && let Some(cb) = self.on_slot_free.clone()
            {
                notice = Some((cb, h_gen, h_idx));
            }
        }
        if self.generation != h_gen {
            self.retired_slots
                .retain(|(_, s)| s.iter().flatten().any(SharedSlot::is_busy));
        }
        notice
    }

    fn prepare_paint_slot(&mut self) {
        if self.chain.is_none()
            && let Some(factory) = self.chain_factory.as_ref()
        {
            self.chain = Some(factory());
            self.chain_submitted_to_encoder = false;
        }
        if let Some(idx) = self.latest_slot
            && self.chain.is_some()
            && let Some(Some(entry)) = self.slots.get_mut(idx)
            && !entry.texture_busy
        {
            entry.texture_busy = true;
            let sync = entry.sync.clone();
            let import = if entry.imported_in_chain {
                None
            } else {
                entry.imported_in_chain = true;
                Some((entry.source.clone(), entry.format))
            };
            if let Some((source, format)) = import {
                self.imports.push((idx, source, format));
            }
            if let Some(chain) = self.chain.as_ref() {
                if matches!(sync, ExternalSync::None) {
                    chain.submit_quiet(idx, 0);
                } else {
                    chain.submit_sync_quiet(idx, 0, sync);
                }
            }
        }
    }

    fn release_unsubmitted_texture_leases(&mut self) -> Vec<(u64, usize)> {
        let mut free_notices = Vec::new();
        let gen_id = self.generation;
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if let Some(entry) = slot
                && entry.texture_busy
            {
                entry.texture_busy = false;
                if !entry.is_busy() {
                    free_notices.push((gen_id, idx));
                }
            }
        }
        for (r_gen, slots) in &mut self.retired_slots {
            for (idx, slot) in slots.iter_mut().enumerate() {
                if let Some(entry) = slot
                    && entry.texture_busy
                {
                    entry.texture_busy = false;
                    if !entry.is_busy() {
                        free_notices.push((*r_gen, idx));
                    }
                }
            }
        }
        free_notices
    }
}

impl fmt::Debug for Content {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Content")
            .field("generation", &self.generation)
            .field("latest_slot", &self.latest_slot)
            .field("has_chain", &self.chain.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct Inner {
    content: Mutex<Content>,
    subsurface_capable: AtomicBool,
    subsurface_supports_alpha: AtomicBool,
    subsurface_has_frame: AtomicBool,
    presentation: AtomicU8,
}

/// The presenter coordinator shared by a platform view's producer, Byard's
/// logic thread, and the platform host. Holds only descriptors and
/// synchronization, never pixels.
#[derive(Clone, Debug, Default)]
pub struct PlatformTexture(Arc<Inner>);

impl PlatformTexture {
    fn content(&self) -> MutexGuard<'_, Content> {
        self.0
            .content
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Publishes a focused field's page-local caret and input context.
    pub fn set_text_input(
        &self,
        state: Option<(
            crate::frame::Rect,
            Option<Arc<crate::frame::SurroundingText>>,
        )>,
    ) {
        self.content().text_input = state;
    }

    /// The current page-local input state, or none outside an editable field.
    #[must_use]
    pub fn text_input(
        &self,
    ) -> Option<(
        crate::frame::Rect,
        Option<Arc<crate::frame::SurroundingText>>,
    )> {
        self.content().text_input.clone()
    }

    /// The capabilities of the GPU that will draw this view.
    #[must_use]
    pub fn support(&self) -> Option<Arc<ExternalSupport>> {
        self.content().support.clone()
    }

    pub(crate) fn set_support(&self, support: Option<&Arc<ExternalSupport>>) {
        self.content().support = support.map(Arc::clone);
    }

    /// Records whether the platform host can present this view on a Wayland
    /// subsurface and whether the compositor supports `wp_alpha_modifier_v1`.
    pub fn set_subsurface_caps(&self, capable: bool, supports_alpha: bool) {
        self.0.subsurface_capable.store(capable, Ordering::Release);
        self.0
            .subsurface_supports_alpha
            .store(supports_alpha, Ordering::Release);
    }

    /// Whether the platform host supports zero-copy dmabuf subsurface
    /// presentation for this view.
    #[must_use]
    pub fn subsurface_capable(&self) -> bool {
        self.0.subsurface_capable.load(Ordering::Acquire)
    }

    /// Whether the Wayland compositor supports `wp_alpha_modifier_v1` on the
    /// subsurface.
    #[must_use]
    pub fn subsurface_supports_alpha(&self) -> bool {
        self.0.subsurface_supports_alpha.load(Ordering::Acquire)
    }

    /// Marks that at least one frame has been committed to the subsurface.
    /// Returns `true` only on the first transition from `false` to `true`.
    #[must_use]
    pub fn mark_subsurface_frame(&self) -> bool {
        !self.0.subsurface_has_frame.swap(true, Ordering::AcqRel)
    }

    /// Whether at least one frame has been committed to the subsurface.
    #[must_use]
    pub fn has_subsurface_frame(&self) -> bool {
        self.0.subsurface_has_frame.load(Ordering::Acquire)
    }

    /// The presentation mode chosen for this view on the most recent frame.
    #[must_use]
    pub fn presentation(&self) -> PlatformPresentation {
        match self.0.presentation.load(Ordering::Acquire) {
            1 => PlatformPresentation::ExternalTexture,
            _ => PlatformPresentation::Subsurface,
        }
    }

    /// Updates the current presentation mode for this view.
    pub fn set_presentation(&self, mode: PlatformPresentation) {
        let raw = match mode {
            PlatformPresentation::Subsurface => 0,
            PlatformPresentation::ExternalTexture => 1,
        };
        self.0.presentation.store(raw, Ordering::Release);
    }

    /// Installs callbacks used to create fresh [`ExternalChain`] instances when
    /// switching back to external-texture mode and to notify when a canceled
    /// handoff frees a buffer slot.
    pub fn set_coordination_hooks(
        &self,
        chain_factory: ChainFactory,
        on_slot_free: SlotFreeCallback,
    ) {
        let mut content = self.content();
        content.chain_factory = Some(chain_factory);
        content.on_slot_free = Some(on_slot_free);
    }

    /// Starts a new buffer-set generation (e.g. after `buffers-changed`).
    pub fn begin_generation(&self, generation: u64, chain: ExternalChain) {
        let mut free_notices: Vec<(u64, usize)> = Vec::new();
        let free_cb;
        {
            let mut content = self.content();
            let submitted = content.chain_submitted_to_encoder;
            content.chain_submitted_to_encoder = false;
            free_cb = content.on_slot_free.clone();
            if !content.slots.is_empty() {
                let old_gen = content.generation;
                let mut old_slots = std::mem::take(&mut content.slots);
                if !submitted {
                    for (idx, slot) in old_slots.iter_mut().enumerate() {
                        if let Some(entry) = slot
                            && entry.texture_busy
                        {
                            entry.texture_busy = false;
                            if !entry.is_busy() {
                                free_notices.push((old_gen, idx));
                            }
                        }
                    }
                }
                if old_slots.iter().flatten().any(SharedSlot::is_busy) {
                    content.retired_slots.push((old_gen, old_slots));
                }
            }
            if let Some(old) = content.chain.replace(chain)
                && submitted
                && old.has_submission()
            {
                content.retired.push(old.draw_key());
            }
            content.generation = generation;
            content.latest_slot = None;
            content.imports.clear();
            if let Some((h_gen, _, h_idx, _)) = content.pending_handoff
                && h_gen != generation
            {
                content.pending_handoff = None;
                if let Some((_, slots)) =
                    content.retired_slots.iter_mut().find(|(g, _)| *g == h_gen)
                    && let Some(Some(slot)) = slots.get_mut(h_idx)
                {
                    slot.handoff_pending = false;
                    if !slot.is_busy() {
                        free_notices.push((h_gen, h_idx));
                    }
                }
                content
                    .retired_slots
                    .retain(|(_, s)| s.iter().flatten().any(SharedSlot::is_busy));
            }
        }
        if let Some(cb) = free_cb {
            for (g, s) in free_notices {
                cb(g, s);
            }
        }
    }

    /// Registers a newly seen producer buffer slot for `generation`.
    pub fn register_slot(
        &self,
        generation: u64,
        slot: usize,
        buffer_id: u64,
        source: ExternalSource,
        format: TextureFormat,
    ) {
        let mut content = self.content();
        if content.generation != generation {
            return;
        }
        if slot >= content.slots.len() {
            content.slots.resize_with(slot + 1, || None);
        }
        if content.slots[slot].is_none() {
            content.slots[slot] = Some(SharedSlot {
                buffer_id,
                source,
                format,
                sync: ExternalSync::None,
                imported_in_chain: false,
                subsurface_busy: false,
                texture_busy: false,
                handoff_pending: false,
            });
        }
    }

    /// Records that `slot` in `generation` was committed to the subsurface with
    /// optional explicit `sync`.
    pub fn record_subsurface_commit(&self, generation: u64, slot: usize, sync: ExternalSync) {
        let mut content = self.content();
        if content.generation != generation {
            return;
        }
        if let Some(Some(entry)) = content.slots.get_mut(slot) {
            entry.subsurface_busy = true;
            entry.sync = sync;
            content.latest_slot = Some(slot);
        }
    }

    /// Marks that the compositor has displayed `slot` in `generation`, so its
    /// acquire fence has already passed if a switch to textures occurs later.
    pub fn mark_subsurface_rendered(&self, generation: u64, slot: usize) {
        let mut content = self.content();
        let entry = if content.generation == generation {
            content.slots.get_mut(slot).and_then(Option::as_mut)
        } else {
            content
                .retired_slots
                .iter_mut()
                .find(|(g, _)| *g == generation)
                .and_then(|(_, slots)| slots.get_mut(slot))
                .and_then(Option::as_mut)
        };
        if let Some(entry) = entry {
            entry.sync = ExternalSync::None;
        }
    }

    /// Releases the subsurface lease on `slot` in `generation`.
    /// Returns `true` when neither the texture path nor a pending handoff
    /// holds the slot, so the buffer may be returned to the producer.
    #[must_use]
    pub fn release_subsurface(&self, generation: u64, slot: usize) -> bool {
        let mut content = self.content();
        Self::release_lease(&mut content, generation, slot, true)
    }

    /// Releases the external-texture lease on `slot` in `generation`.
    /// Returns `true` when neither the subsurface nor a pending handoff
    /// holds the slot, so the buffer may be returned to the producer.
    #[must_use]
    pub fn release_texture(&self, generation: u64, slot: usize) -> bool {
        let mut content = self.content();
        Self::release_lease(&mut content, generation, slot, false)
    }

    fn release_lease(
        content: &mut Content,
        generation: u64,
        slot: usize,
        from_subsurface: bool,
    ) -> bool {
        let slots = if content.generation == generation {
            &mut content.slots
        } else if let Some((_, retired)) = content
            .retired_slots
            .iter_mut()
            .find(|(g, _)| *g == generation)
        {
            retired
        } else {
            return false;
        };
        let Some(Some(entry)) = slots.get_mut(slot) else {
            return false;
        };
        if !(if from_subsurface {
            entry.subsurface_busy
        } else {
            entry.texture_busy
        }) {
            return false;
        }
        if from_subsurface {
            entry.subsurface_busy = false;
        } else {
            entry.texture_busy = false;
        }
        let free = !entry.is_busy();
        if content.generation != generation {
            content
                .retired_slots
                .retain(|(_, s)| s.iter().flatten().any(SharedSlot::is_busy));
        }
        free
    }

    /// Submits `slot` in `generation` to the external texture chain and wakes
    /// the view.
    pub fn submit_texture(&self, generation: u64, slot: usize, sync: ExternalSync) {
        let mut content = self.content();
        if content.generation != generation {
            return;
        }
        if content.chain.is_none()
            && let Some(factory) = content.chain_factory.as_ref()
        {
            content.chain = Some(factory());
            content.chain_submitted_to_encoder = false;
        }
        let Some(chain) = content.chain.clone() else {
            return;
        };
        let Some(Some(entry)) = content.slots.get_mut(slot) else {
            return;
        };
        entry.texture_busy = true;
        entry.sync = sync.clone();
        let import = if entry.imported_in_chain {
            None
        } else {
            entry.imported_in_chain = true;
            Some((entry.source.clone(), entry.format))
        };
        content.latest_slot = Some(slot);
        if let Some((source, format)) = import {
            content.imports.push((slot, source, format));
        }
        if matches!(sync, ExternalSync::None) {
            chain.submit(slot, 0);
        } else {
            chain.submit_sync(slot, 0, sync);
        }
    }

    /// Submits a buffer from a producer that has already synchronized its writes.
    ///
    /// Supply the descriptor on the first submission to a slot. A different
    /// chain retires the previous chain's GPU imports on the next frame.
    pub fn submit(
        &self,
        chain: &ExternalChain,
        slot: usize,
        import: Option<(ExternalSource, TextureFormat)>,
    ) {
        let mut content = self.content();
        if content
            .chain
            .as_ref()
            .is_none_or(|old| old.draw_key() != chain.draw_key())
        {
            let submitted = content.chain_submitted_to_encoder;
            content.chain_submitted_to_encoder = false;
            if let Some(old) = content.chain.replace(chain.clone())
                && submitted
                && old.has_submission()
            {
                content.retired.push(old.draw_key());
            }
            content.imports.clear();
        }
        if let Some((source, format)) = import {
            content.imports.push((slot, source, format));
        }
        chain.submit(slot, 0);
    }

    /// Drops the current chain, pending imports, and any staged or cached
    /// frame state so the last frame is no longer held or painted, while
    /// notifying the producer when GPU reads end.
    pub fn clear(&self) {
        let mut free_notices: Vec<(u64, usize)> = Vec::new();
        let free_cb;
        {
            let mut content = self.content();
            free_cb = content.on_slot_free.clone();
            if let Some((_, g, s)) = content.clear_pending_handoff(false) {
                free_notices.push((g, s));
            }
            let submitted = content.chain_submitted_to_encoder;
            content.chain_submitted_to_encoder = false;
            if let Some(old) = content.chain.take() {
                old.mark_released();
                if submitted && old.has_submission() {
                    content.retired.push(old.draw_key());
                } else {
                    free_notices.extend(content.release_unsubmitted_texture_leases());
                }
            }
            let old_gen = content.generation;
            let mut old_slots = std::mem::take(&mut content.slots);
            for entry in old_slots.iter_mut().flatten() {
                entry.imported_in_chain = false;
            }
            if old_slots.iter().flatten().any(SharedSlot::is_busy) {
                content.retired_slots.push((old_gen, old_slots));
            }
            content.latest_slot = None;
            content.imports.clear();
            content
                .retired_slots
                .retain(|(_, s)| s.iter().flatten().any(SharedSlot::is_busy));
            self.0.subsurface_has_frame.store(false, Ordering::Release);
        }
        if let Some(cb) = free_cb {
            for (g, s) in free_notices {
                cb(g, s);
            }
        }
    }

    /// Prepares a zero-gap handoff from `ExternalTexture` back to `Subsurface`:
    /// locks the currently displayed buffer slot for the main thread's
    /// subsurface attach and retires the active GPU texture chain.
    pub(crate) fn prepare_subsurface_handoff(&self, cx: &mut RenderCtx<'_>) {
        let mut free_notices: Vec<(u64, usize)> = Vec::new();
        let mut free_cb: Option<SlotFreeCallback> = None;
        {
            let mut content = self.content();
            for key in content.retired.drain(..) {
                cx.drop_texture(key);
            }
            let active_slot = content
                .chain
                .as_ref()
                .and_then(ExternalChain::active_slot)
                .or(content.latest_slot);
            let gen_id = content.generation;
            if let Some(idx) = active_slot
                && let Some(Some(slot)) = content.slots.get_mut(idx)
            {
                let buffer_id = slot.buffer_id;
                let source = slot.source.clone();
                slot.handoff_pending = true;
                content.pending_handoff = Some((gen_id, buffer_id, idx, source));
            }
            let submitted = content.chain_submitted_to_encoder;
            content.chain_submitted_to_encoder = false;
            if let Some(old) = content.chain.take() {
                if submitted && old.has_submission() {
                    cx.drop_texture(old.draw_key());
                } else {
                    free_cb.clone_from(&content.on_slot_free);
                    free_notices.extend(content.release_unsubmitted_texture_leases());
                    content
                        .retired_slots
                        .retain(|(_, s)| s.iter().flatten().any(SharedSlot::is_busy));
                }
            }
            content.imports.clear();
            for slot in content.slots.iter_mut().flatten() {
                slot.imported_in_chain = false;
            }
        }
        if let Some(cb) = free_cb {
            for (g, s) in free_notices {
                cb(g, s);
            }
        }
    }

    /// Stages `slot` in `generation` as the pending handoff buffer when the
    /// view is switching back to subsurface mode on the main thread.
    pub fn stage_subsurface_handoff(
        &self,
        generation: u64,
        buffer_id: u64,
        slot: usize,
        source: ExternalSource,
    ) {
        let free_notice = {
            let mut content = self.content();
            if content.generation != generation {
                return;
            }
            let notice = content.clear_pending_handoff(false);
            if let Some(Some(entry)) = content.slots.get_mut(slot) {
                entry.handoff_pending = true;
                content.latest_slot = Some(slot);
                content.pending_handoff = Some((generation, buffer_id, slot, source));
            }
            notice
        };
        if let Some((cb, g, s)) = free_notice {
            cb(g, s);
        }
    }

    /// Whether a handoff buffer is currently staged for the main thread's
    /// subsurface attach.
    #[must_use]
    pub fn has_pending_handoff(&self) -> bool {
        self.content().pending_handoff.is_some()
    }

    /// Takes a pending `ExternalTexture -> Subsurface` handoff buffer for the
    /// main thread to attach inside `wl_subsurface.set_sync()`.
    #[must_use]
    pub fn take_subsurface_handoff(&self) -> Option<(u64, u64, usize, ExternalSource)> {
        self.content().pending_handoff.take()
    }

    /// Completes a handoff taken with [`take_subsurface_handoff`](Self::take_subsurface_handoff).
    pub fn complete_subsurface_handoff(&self, generation: u64, slot: usize, attached: bool) {
        let free_cb = {
            let mut content = self.content();
            let slots = if content.generation == generation {
                &mut content.slots
            } else if let Some((_, retired)) = content
                .retired_slots
                .iter_mut()
                .find(|(g, _)| *g == generation)
            {
                retired
            } else {
                return;
            };
            let Some(Some(entry)) = slots.get_mut(slot) else {
                return;
            };
            entry.handoff_pending = false;
            if attached {
                entry.subsurface_busy = true;
                None
            } else if !entry.is_busy() {
                content.on_slot_free.clone()
            } else {
                None
            }
        };
        if let Some(cb) = free_cb {
            cb(generation, slot);
        }
    }

    pub(crate) fn paint(&self, cx: &mut RenderCtx<'_>, layout: Layout) -> bool {
        let (free_notice, drawn) = {
            let mut content = self.content();
            for key in content.retired.drain(..) {
                cx.drop_texture(key);
            }
            let free_notice = content.clear_pending_handoff(true);
            content.prepare_paint_slot();
            let Content {
                chain,
                chain_submitted_to_encoder,
                imports,
                ..
            } = &mut *content;
            let drawn = if let Some(chain) = chain
                && !chain.is_lost()
            {
                let mut ok = true;
                // The relay carries these requests forward if it skips this frame.
                for (slot, source, format) in std::mem::take(imports) {
                    if let Err(error) = cx.import_chain_slot(chain, slot, source, format) {
                        crate::tell!("byard: external platform view: {error}");
                        chain.mark_lost();
                        ok = false;
                        break;
                    }
                }
                if ok {
                    *chain_submitted_to_encoder = true;
                    if let Some(texture) = cx.external(chain) {
                        cx.draw_texture(texture, layout, ImageFit::Fill);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };
            (free_notice, drawn)
        };
        if let Some((cb, g, s)) = free_notice {
            cb(g, s);
        }
        drawn
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::frame::RenderFrame;
    use crate::render::PlatformViewId;

    fn buffer() -> ExternalSource {
        ExternalSource::DmaBuf {
            planes: Vec::new(),
            fourcc: super::super::drm_fourcc::ARGB8888,
            modifier: 0,
            size: (200, 100),
            sync: ExternalSync::None,
        }
    }

    #[test]
    fn handoff_holds_the_last_page_until_both_consumers_release_it() {
        let texture = PlatformTexture::default();
        let chain = ExternalChain::retained(2, |_| {}, |_| {});
        texture.begin_generation(3, chain);
        texture.register_slot(3, 0, 24, buffer(), TextureFormat::Bgra8Srgb);
        texture.submit_texture(3, 0, ExternalSync::None);
        let mut frame = RenderFrame::new();
        frame.retire_platform_texture(PlatformViewId::new(1), &texture);
        assert!(!texture.release_texture(3, 0));
        let (generation, id, index, _) = texture.take_subsurface_handoff().unwrap();
        assert_eq!((generation, id, index), (3, 24, 0));
        texture.complete_subsurface_handoff(3, 0, true);
        texture.begin_generation(4, ExternalChain::retained(2, |_| {}, |_| {}));
        assert!(texture.release_subsurface(3, 0));
        assert!(!texture.release_subsurface(3, 0));
    }

    #[test]
    fn only_the_last_reader_releases_a_shared_buffer() {
        let texture = PlatformTexture::default();
        texture.begin_generation(1, ExternalChain::retained(2, |_| {}, |_| {}));
        texture.register_slot(1, 0, 8, buffer(), TextureFormat::Bgra8Srgb);
        texture.record_subsurface_commit(1, 0, ExternalSync::None);
        texture.submit_texture(1, 0, ExternalSync::None);
        assert!(!texture.release_subsurface(1, 0));
        assert!(texture.release_texture(1, 0));
        assert!(!texture.release_texture(1, 0));
    }

    #[test]
    fn retiring_unimported_chain_releases_busy_slots_immediately() {
        let freed = Arc::new(Mutex::new(Vec::new()));
        let freed_cb = Arc::clone(&freed);
        let texture = PlatformTexture::default();
        texture.set_coordination_hooks(
            Arc::new(|| ExternalChain::retained(2, |_| {}, |_| {})),
            Arc::new(move |generation, slot| {
                freed_cb.lock().unwrap().push((generation, slot));
            }),
        );
        texture.begin_generation(2, ExternalChain::retained(2, |_| {}, |_| {}));
        texture.register_slot(2, 0, 16, buffer(), TextureFormat::Bgra8Srgb);
        texture.register_slot(2, 1, 17, buffer(), TextureFormat::Bgra8Srgb);
        texture.submit_texture(2, 0, ExternalSync::None);
        texture.submit_texture(2, 1, ExternalSync::None);
        let mut frame = RenderFrame::new();
        frame.retire_platform_texture(PlatformViewId::new(1), &texture);
        assert_eq!(*freed.lock().unwrap(), vec![(2, 0)]);
        let (generation, id, index, _) = texture.take_subsurface_handoff().unwrap();
        assert_eq!((generation, id, index), (2, 17, 1));
        texture.complete_subsurface_handoff(2, 1, true);
        assert!(texture.release_subsurface(2, 1));
    }

    #[test]
    fn staging_handoff_replaces_previous_pending_slot_and_frees_it() {
        let freed = Arc::new(Mutex::new(Vec::new()));
        let freed_cb = Arc::clone(&freed);
        let texture = PlatformTexture::default();
        texture.set_coordination_hooks(
            Arc::new(|| ExternalChain::retained(2, |_| {}, |_| {})),
            Arc::new(move |generation, slot| {
                freed_cb.lock().unwrap().push((generation, slot));
            }),
        );
        texture.begin_generation(5, ExternalChain::retained(2, |_| {}, |_| {}));
        texture.register_slot(5, 0, 40, buffer(), TextureFormat::Bgra8Srgb);
        texture.register_slot(5, 1, 41, buffer(), TextureFormat::Bgra8Srgb);
        texture.stage_subsurface_handoff(5, 40, 0, buffer());
        assert!(texture.has_pending_handoff());
        assert!(freed.lock().unwrap().is_empty());
        texture.stage_subsurface_handoff(5, 41, 1, buffer());
        assert_eq!(*freed.lock().unwrap(), vec![(5, 0)]);
        let (generation, id, index, _) = texture.take_subsurface_handoff().unwrap();
        assert_eq!((generation, id, index), (5, 41, 1));
        assert!(!texture.has_pending_handoff());
    }

    #[test]
    fn clear_drops_staged_handoff_and_subsurface_frame_and_frees_unsubmitted_slots() {
        let freed = Arc::new(Mutex::new(Vec::new()));
        let freed_cb = Arc::clone(&freed);
        let texture = PlatformTexture::default();
        texture.set_coordination_hooks(
            Arc::new(|| ExternalChain::retained(2, |_| {}, |_| {})),
            Arc::new(move |generation, slot| {
                freed_cb.lock().unwrap().push((generation, slot));
            }),
        );
        texture.begin_generation(6, ExternalChain::retained(2, |_| {}, |_| {}));
        texture.register_slot(6, 0, 48, buffer(), TextureFormat::Bgra8Srgb);
        texture.register_slot(6, 1, 49, buffer(), TextureFormat::Bgra8Srgb);
        texture.submit_texture(6, 0, ExternalSync::None);
        texture.stage_subsurface_handoff(6, 49, 1, buffer());
        assert!(texture.mark_subsurface_frame());
        assert!(texture.has_subsurface_frame());
        assert!(texture.has_pending_handoff());

        texture.clear();
        assert!(!texture.has_subsurface_frame());
        assert!(!texture.has_pending_handoff());
        let mut freed_slots = freed.lock().unwrap().clone();
        freed_slots.sort_unstable();
        assert_eq!(freed_slots, vec![(6, 0), (6, 1)]);

        let mut frame = RenderFrame::new();
        assert!(!frame.render_platform_texture(
            PlatformViewId::new(1),
            &texture,
            Layout::new([0.0, 0.0, 200.0, 100.0]),
        ));
    }
}
