//! External textures painted at a platform view's place in the draw order.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{
    ExternalChain, ExternalSource, ExternalSupport, Layout, RenderCtx, TextureFormat, TextureKey,
};
use crate::frame::ImageFit;

#[derive(Debug, Default)]
struct Content {
    text_input: Option<(
        crate::frame::Rect,
        Option<Arc<crate::frame::SurroundingText>>,
    )>,
    support: Option<Arc<ExternalSupport>>,
    chain: Option<ExternalChain>,
    imports: Vec<(usize, ExternalSource, TextureFormat)>,
    retired: Vec<TextureKey>,
}

/// The texture presenter shared by a platform view's producer and Byard's
/// logic thread. Holds only descriptors and synchronization, never pixels.
#[derive(Clone, Debug, Default)]
pub struct PlatformTexture(Arc<Mutex<Content>>);

impl PlatformTexture {
    fn content(&self) -> MutexGuard<'_, Content> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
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
            if let Some(old) = content.chain.replace(chain.clone()) {
                content.retired.push(old.draw_key());
            }
            content.imports.clear();
        }
        if let Some((source, format)) = import {
            content.imports.push((slot, source, format));
        }
        chain.submit(slot, 0);
    }

    /// Drops the current chain and any pending imports so its last frame is no
    /// longer held or painted, while notifying the producer when GPU reads end.
    pub fn clear(&self) {
        let mut content = self.content();
        if let Some(old) = content.chain.take() {
            old.mark_released();
            content.retired.push(old.draw_key());
        }
        content.imports.clear();
    }

    pub(crate) fn paint(&self, cx: &mut RenderCtx<'_>, layout: Layout) -> bool {
        let mut content = self.content();
        for key in content.retired.drain(..) {
            cx.drop_texture(key);
        }
        let Content { chain, imports, .. } = &mut *content;
        let Some(chain) = chain else { return false };
        if chain.is_lost() {
            return false;
        }
        // The relay carries these requests forward if it skips this frame.
        for (slot, source, format) in imports.drain(..) {
            if let Err(error) = cx.import_chain_slot(chain, slot, source, format) {
                eprintln!("byard: external platform view: {error}");
                chain.mark_lost();
                return false;
            }
        }
        if let Some(texture) = cx.external(chain) {
            cx.draw_texture(texture, layout, ImageFit::Fill);
            true
        } else {
            false
        }
    }
}
