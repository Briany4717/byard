//! Frames drawn into native views' persistent textures (RFC-0077 §7).
//!
//! A view that shows another program's picture, as Glowjar's preview canvas
//! shows a preview of a view, hands the engine that program's
//! [`RenderFrame`] with [`RenderCtx::draw_frame`](crate::render::RenderCtx::draw_frame).
//! The encoder draws it here, before the window's own frame: each texture
//! has a surface of its own among the encoder's targets (the same state a
//! second window has, sharing every pipeline and atlas), the frame is encoded
//! into it as a window's is, and the result lands in the view's persistent
//! texture, which the window's frame then samples like any other.
//!
//! No second device, no copy across processes and no readback: the cost of a
//! frame drawn this way is its encode and one texture copy on the GPU.

use std::collections::HashMap;

use super::{ByardError, EncoderSubsystem, TargetKey, Viewport};
use crate::frame::RenderFrame;
use crate::render::{
    FrameSize, NativeViewId, OwnedTextureSource, PersistentTextureId, TextureDesc, TextureFormat,
};

/// One texture frames are drawn into: its surface among the encoder's
/// targets, and the size that surface was made for.
#[derive(Debug, Clone, Copy)]
struct FrameTarget {
    key: TargetKey,
    physical: (u32, u32),
    scale: f32,
}

/// Every texture frames are drawn into, by the persistent texture it ends in.
#[derive(Debug, Default)]
pub(super) struct FrameTargets {
    targets: HashMap<PersistentTextureId, FrameTarget>,
    /// Whether a frame was drawn since the window's frame last read this, so
    /// the window's frame draws the texture's new pixels.
    drawn: bool,
    /// Set while a frame is being drawn into a texture, so a frame inside it
    /// that asks for another is not drawn: a picture of a picture has no
    /// window to be shown in.
    nested: bool,
}

impl FrameTargets {
    /// Whether a frame was drawn into a texture since the last call, which
    /// clears it.
    pub(super) fn take_drawn(&mut self) -> bool {
        std::mem::take(&mut self.drawn)
    }

    /// How many textures frames are drawn into.
    pub(super) fn len(&self) -> usize {
        self.targets.len()
    }
}

impl EncoderSubsystem {
    /// Draws every frame `requests` hands over into its texture, before the
    /// frame that carries them is encoded.
    ///
    /// Each one is encoded into its own surface and submitted at once, so the
    /// GPU has drawn it by the time the window's frame samples it: queue
    /// submissions run in order. The bound surface is bound again after.
    ///
    /// # Errors
    ///
    /// What encoding one of the frames returned. The textures drawn before it
    /// keep what they drew.
    pub(super) fn draw_requested_frames(
        &mut self,
        requests: &[crate::render::TextureRequest],
    ) -> Result<(), ByardError> {
        if self.frame_targets.nested {
            return Ok(());
        }
        let mut any = false;
        for request in requests {
            if let OwnedTextureSource::Frame { .. } = request.source {
                any = true;
                break;
            }
        }
        if !any {
            return Ok(());
        }
        // A frame's pixels are sRGB bytes in a `Unorm` target (RFC-0060). The
        // texture keeps the same bytes under the format's sRGB twin, so
        // sampling decodes them, and the window's shader encodes them once.
        let kept = self.surface_format.add_srgb_suffix();
        let Some(format) = TextureFormat::from_wgpu(kept) else {
            refused_format(self.surface_format);
            return Ok(());
        };
        let outer = self.current_target();
        // The window's own scale, which the views' sizes are relative to.
        let window = self.t.scale_factor;
        self.frame_targets.nested = true;
        let mut result = Ok(());
        for request in requests {
            let OwnedTextureSource::Frame {
                view,
                key,
                frame,
                size,
            } = &request.source
            else {
                continue;
            };
            let id = PersistentTextureId {
                view: *view,
                key: *key,
            };
            if let Err(e) = self.draw_frame_into(id, frame, size.on_window(window), format) {
                result = Err(e);
                break;
            }
        }
        self.frame_targets.nested = false;
        self.bind_target(outer);
        result
    }

    /// Draws `frame` into the texture `id`, making the texture and its
    /// surface at `size` when they are not there at that size.
    fn draw_frame_into(
        &mut self,
        id: PersistentTextureId,
        frame: &RenderFrame,
        size: FrameSize,
        format: TextureFormat,
    ) -> Result<(), ByardError> {
        let physical = size.physical();
        let scale = size.effective_scale();
        if physical.0 == 0 || physical.1 == 0 {
            return Ok(());
        }
        self.persistent_textures.keep(
            &self.device,
            &self.texture_bind_group_layout,
            &self.image_sampler,
            id,
            TextureDesc::new(physical, format),
        );
        // The device refused the size: the store said so once, and there is
        // nothing to draw into.
        let Some(texture) = self.persistent_textures.get(id).map(|e| e.texture.clone()) else {
            return Ok(());
        };
        #[allow(clippy::cast_precision_loss)]
        let viewport = Viewport::new(physical.0 as f32 / scale, physical.1 as f32 / scale);
        let target = match self.frame_targets.targets.get(&id).copied() {
            Some(t) if t.physical == physical && t.scale.to_bits() == scale.to_bits() => {
                self.bind_target(t.key);
                t
            }
            Some(t) => {
                self.bind_target(t.key);
                self.update_viewport(viewport, physical.0, physical.1, scale);
                FrameTarget {
                    key: t.key,
                    physical,
                    scale,
                }
            }
            None => {
                let key = self.add_target(physical.0, physical.1, scale);
                self.bind_target(key);
                self.update_viewport(viewport, physical.0, physical.1, scale);
                FrameTarget {
                    key,
                    physical,
                    scale,
                }
            }
        };
        self.frame_targets.targets.insert(id, target);
        // A frame handed over is a picture of its own, not the next step of
        // the last one: nothing of the last is known to still be there.
        self.t.needs_full_redraw = true;
        let commands = self.encode_frame_from_relay(&texture, frame)?;
        self.submit(commands);
        self.frame_targets.drawn = true;
        Ok(())
    }

    /// Drops the surface the texture `id` was drawn through, after the
    /// texture itself is released.
    pub(super) fn release_frame_target(&mut self, id: PersistentTextureId) {
        if let Some(target) = self.frame_targets.targets.remove(&id) {
            self.remove_target(target.key);
        }
    }

    /// Drops the surfaces of every texture of `view`, which unmounted.
    pub(super) fn release_frame_targets_of(&mut self, view: NativeViewId) {
        let mut gone = Vec::new();
        self.frame_targets.targets.retain(|id, target| {
            if id.view == view {
                gone.push(target.key);
                false
            } else {
                true
            }
        });
        for key in gone {
            self.remove_target(key);
        }
    }

    /// How many textures frames are drawn into, for tests.
    #[must_use]
    pub fn frame_texture_count(&self) -> usize {
        self.frame_targets.len()
    }
}

/// Says once per process that frames cannot be drawn into textures on this
/// surface: its format is not one a texture can be kept in (a wide-gamut or
/// float surface). The views that asked show nothing.
fn refused_format(format: wgpu::TextureFormat) {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        crate::tell!(
            "  a native view asked to draw a frame into a texture, which this surface \
             cannot do: its format, {format:?}, is not one a texture is kept in."
        );
    });
}
