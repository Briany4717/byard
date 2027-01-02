//! [`RenderCtx`], the bounded per-frame handle a native view draws through
//! (RFC-0039 §"`RenderCtx`"). An extension may not keep a GPU resource past
//! the scope that owns it; the borrows below are how that is enforced.
//!
//! # What it exposes, and why the list is short
//!
//! `pipeline`, `emit`, `upload_texture`, `clip`, `request_repaint`, and the
//! persistent texture calls of RFC-0069 §10a (`texture`, `write_texture`,
//! `draw_texture`, `drop_texture`). That is the whole surface. It hands out no
//! `wgpu::Device`, no `Queue`, no buffer, and nothing that outlives the
//! `render` call it was passed to.
//!
//! The reason is not caution about what an extension might do wrong. Byard's
//! memory guarantees, bounded VRAM and release of a view's resources in one
//! linear pass at unmount, are properties of the engine owning every GPU
//! resource. A handle that let a view keep one would make those guarantees
//! conditional on every package author's discipline, which is the same as not
//! having them. Here they are properties of the types: a [`TextureHandle`]
//! borrows the frame, so the borrow checker, not a review, is what stops it
//! being stored in the view. A [`PersistentTexture`] is the other half of the
//! same rule: it is a plain key, the engine keeps the GPU texture and frees it
//! at unmount, so the view may hold the handle without holding a resource.

use std::marker::PhantomData;

use super::batch::{ClipShape, NativeBatches, PipelineKey};
use super::view::Layout;
use crate::encoder::pipeline::RenderPipeline;
use crate::encoder::texture_quad::TextureAlpha;

/// A handle to a registered pipeline, obtained from
/// [`RenderCtx::pipeline`].
///
/// Carries the pipeline's type so [`RenderCtx::emit`] can only be handed
/// instances that pipeline actually draws: emitting a `TextInstance` into a
/// mesh pipeline is a type error rather than a garbled frame.
pub struct PipelineHandle<P: RenderPipeline> {
    key: PipelineKey,
    /// `fn() -> P` rather than `P`, so the handle is `Copy`/`Send` on its own
    /// terms and does not inherit anything from the pipeline type.
    _pipeline: PhantomData<fn() -> P>,
}

impl<P: RenderPipeline> Clone for PipelineHandle<P> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<P: RenderPipeline> Copy for PipelineHandle<P> {}

impl<P: RenderPipeline> PipelineHandle<P> {
    /// The key the encoder resolves against its registry.
    #[must_use]
    pub const fn key(&self) -> PipelineKey {
        self.key
    }
}

/// Pixels a view wants on the GPU, handed to
/// [`RenderCtx::upload_texture`].
pub enum TextureSource<'a> {
    /// Tightly packed 8-bit RGBA, `width * height * 4` bytes.
    Rgba8 {
        /// Width in physical pixels.
        width: u32,
        /// Height in physical pixels.
        height: u32,
        /// The pixels, row-major, no padding.
        pixels: &'a [u8],
    },
    /// An image file the engine's decode cache already knows how to read, by
    /// path. The decode is asynchronous and off the logic thread, exactly as
    /// it is for an `Image` element.
    Path(&'a str),
}

/// A texture the engine holds for this frame.
///
/// The lifetime is the point. `'frame` is the borrow of the [`RenderCtx`] the
/// handle came from, so a view can put one in an instance it emits this frame
/// and cannot put one in a field of itself. The engine owns the
/// texture; this is a way to name it, not a way to keep it.
///
/// For a picture shown for more than one frame, use [`PersistentTexture`]
/// instead: it is a plain key the view may keep, while the engine holds the
/// GPU texture across frames.
///
/// A view that tries to keep one does not compile, which is the whole
/// mechanism:
///
/// ```compile_fail
/// use byard_core::render::{NativeBatches, NativeViewId, RenderCtx, TextureHandle, TextureSource};
///
/// fn escapes() -> TextureHandle<'static> {
///     let mut pool = NativeBatches::new();
///     let mut textures = Vec::new();
///     let mut calls = Vec::new();
///     let mut cx = RenderCtx::new(&mut pool, &mut textures, &mut calls, 0.0, NativeViewId::new(0));
///     cx.upload_texture(&TextureSource::Path("tile.png"))
/// }
/// ```
///
/// Within the frame it belongs to, it is as usable as any other id:
///
/// ```
/// # #![allow(deprecated)]
/// use byard_core::render::{NativeBatches, NativeViewId, RenderCtx, TextureSource};
///
/// let mut pool = NativeBatches::new();
/// let mut textures = Vec::new();
/// let mut calls = Vec::new();
/// let mut cx = RenderCtx::new(&mut pool, &mut textures, &mut calls, 0.0, NativeViewId::new(0));
/// let tile = cx.upload_texture(&TextureSource::Path("tile.png"));
/// assert_eq!(tile.id(), 0);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TextureHandle<'frame> {
    id: u32,
    _frame: PhantomData<&'frame ()>,
}

impl TextureHandle<'_> {
    /// The engine-side id of the texture, which is what a view writes into an
    /// instance field for its shader to sample.
    #[must_use]
    pub const fn id(&self) -> u32 {
        self.id
    }
}

/// Identifies one mounted native view, for the textures it owns
/// (RFC-0069 §10a).
///
/// A `TextureKey` is the view's own counter and two views may use the same
/// number, so the engine scopes persistent textures by the view that named
/// them. The identity is the engine's, handed to `RenderCtx` when it is
/// opened, and never part of what a view writes in byld.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NativeViewId(u64);

impl NativeViewId {
    /// Creates an id from the engine's own counter.
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// The raw id.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Identifies one persistent texture: the view that owns it and the key the
/// view chose (RFC-0069 §10a).
///
/// This is what a `texture_quad` batch names, so the encoder can find the GPU
/// texture and its bind group when it draws the batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PersistentTextureId {
    /// The view that owns the texture.
    pub view: NativeViewId,
    /// The view's own key for it.
    pub key: TextureKey,
}

/// Identifies one persistent texture a native view owns (RFC-0069 §10a).
///
/// The engine keeps the GPU texture for as long as the view that named the key
/// holds it, and releases it when the view unmounts or drops it (see
/// [`RenderCtx::drop_texture`]). The key is the view's own counter for the
/// texture it is showing, so two views may own textures with the same number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TextureKey(u64);

impl TextureKey {
    /// Creates a key from the view's own counter.
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// The raw key.
    #[must_use]
    pub const fn raw(&self) -> u64 {
        self.0
    }
}

/// The pixel format of a persistent texture (RFC-0069 §10a).
///
/// The engine's own enum rather than a `wgpu` one: a native view never sees a
/// `wgpu` type, and the formats a view may ask for are the ones the engine can
/// sample and draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextureFormat {
    /// 8-bit sRGB RGBA, four bytes a pixel, which is what a decoded image is.
    Rgba8Srgb,
    /// 8-bit linear RGBA, four bytes a pixel.
    Rgba8Unorm,
    /// 8-bit sRGB BGRA, four bytes a pixel.
    Bgra8Srgb,
    /// 8-bit linear BGRA, four bytes a pixel.
    Bgra8Unorm,
}

impl TextureFormat {
    /// The bytes one pixel takes in this format.
    #[must_use]
    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::Rgba8Srgb | Self::Rgba8Unorm | Self::Bgra8Srgb | Self::Bgra8Unorm => 4,
        }
    }

    /// The format of this enum that `format` is, if it is one: what a frame
    /// drawn into a texture is kept in, the format of the surface it is shown
    /// on ([`RenderCtx::draw_frame`]).
    #[must_use]
    pub(crate) const fn from_wgpu(format: wgpu::TextureFormat) -> Option<Self> {
        match format {
            wgpu::TextureFormat::Rgba8UnormSrgb => Some(Self::Rgba8Srgb),
            wgpu::TextureFormat::Rgba8Unorm => Some(Self::Rgba8Unorm),
            wgpu::TextureFormat::Bgra8UnormSrgb => Some(Self::Bgra8Srgb),
            wgpu::TextureFormat::Bgra8Unorm => Some(Self::Bgra8Unorm),
            _ => None,
        }
    }

    /// The `wgpu` format the engine allocates this as.
    #[must_use]
    pub(crate) const fn to_wgpu(self) -> wgpu::TextureFormat {
        match self {
            Self::Rgba8Srgb => wgpu::TextureFormat::Rgba8UnormSrgb,
            Self::Rgba8Unorm => wgpu::TextureFormat::Rgba8Unorm,
            Self::Bgra8Srgb => wgpu::TextureFormat::Bgra8UnormSrgb,
            Self::Bgra8Unorm => wgpu::TextureFormat::Bgra8Unorm,
        }
    }
}

/// The size and pixel format of a persistent texture (RFC-0069 §10a).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureDesc {
    /// Width and height in physical pixels.
    pub size: (u32, u32),
    /// The format the engine allocates the texture in.
    pub format: TextureFormat,
}

impl TextureDesc {
    /// A description of `size` pixels in `format`.
    #[must_use]
    pub const fn new(size: (u32, u32), format: TextureFormat) -> Self {
        Self { size, format }
    }

    /// How many bytes the GPU texture holds, saturating rather than wrapping
    /// for a size no device would accept.
    #[must_use]
    pub const fn bytes(&self) -> u64 {
        (self.size.0 as u64)
            .saturating_mul(self.size.1 as u64)
            .saturating_mul(self.format.bytes_per_pixel() as u64)
    }
}

/// How [`RenderCtx::draw_texture_part`] draws a texture. The default is all of
/// it, opaque where it is opaque, with square corners.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextureDraw {
    /// The part that is drawn, `[x, y, width, height]`, where the whole texture
    /// is `[0, 0, 1, 1]`.
    pub source: [f32; 4],
    /// How the fourth byte of each pixel is read.
    pub alpha: TextureAlpha,
    /// How opaque it is drawn, from 0 to 1.
    pub opacity: f32,
    /// A box it is cut to, `[x, y, width, height]` in the space of the view's
    /// layout, and the radii of its corners, `[tl, tr, br, bl]`.
    pub cut: Option<([f32; 4], [f32; 4])>,
}

impl Default for TextureDraw {
    fn default() -> Self {
        Self {
            source: [0.0, 0.0, 1.0, 1.0],
            alpha: TextureAlpha::Straight,
            opacity: 1.0,
            cut: None,
        }
    }
}

/// The size a frame is drawn at into a texture ([`RenderCtx::draw_frame`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameSize {
    /// The frame's own size in logical pixels: what it was rendered for.
    pub logical: (f32, f32),
    /// How many of the window's logical pixels one of the frame's takes: the
    /// zoom it is shown at. The engine multiplies it by the window's own
    /// scale, so the texture has a pixel for every pixel it covers on screen
    /// and its text stays sharp at any zoom.
    pub scale: f32,
}

impl FrameSize {
    /// The largest side, in physical pixels, a frame is drawn at. A frame
    /// asked for larger is drawn at a lower scale, so a zoomed preview never
    /// asks the device for a texture it cannot make.
    pub const MAX_SIDE: u32 = 4096;

    /// `logical` pixels shown at `scale` window pixels each.
    #[must_use]
    pub const fn new(logical: (f32, f32), scale: f32) -> Self {
        Self { logical, scale }
    }

    /// This size on a window whose own scale is `window`: the texture's
    /// pixels per logical pixel of the frame.
    #[must_use]
    pub fn on_window(self, window: f32) -> Self {
        Self {
            logical: self.logical,
            scale: self.scale * window,
        }
    }

    /// The scale actually drawn at: `scale`, lowered until neither side
    /// passes [`MAX_SIDE`](Self::MAX_SIDE); `0` for a size or scale that
    /// is not a positive finite number, which draws nothing.
    #[must_use]
    pub fn effective_scale(&self) -> f32 {
        let (w, h) = self.logical;
        let ok = |v: f32| v.is_finite() && v > 0.0;
        if !(ok(w) && ok(h) && ok(self.scale)) {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss)]
        let max = Self::MAX_SIDE as f32;
        self.scale.min(max / w).min(max / h)
    }

    /// The texture's size in physical pixels, `(0, 0)` when nothing is drawn.
    #[must_use]
    pub fn physical(&self) -> (u32, u32) {
        let scale = self.effective_scale();
        if scale <= 0.0 {
            return (0, 0);
        }
        // Bounded by `MAX_SIDE` above, and at least one pixel.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let side = |v: f32| ((v * scale).ceil() as u32).clamp(1, Self::MAX_SIDE);
        (side(self.logical.0), side(self.logical.1))
    }
}

/// A handle to a persistent texture the engine keeps for a view (RFC-0069
/// §10a).
///
/// Unlike [`TextureHandle`], which borrows the frame it came from and so can
/// never be stored by a view, this one belongs to the view: the engine holds the
/// GPU texture and this handle names it, so the view may keep it in a field for
/// as long as the element that declared it is mounted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersistentTexture {
    key: TextureKey,
    desc: TextureDesc,
}

impl PersistentTexture {
    /// The key this handle names, the identity the engine keeps the texture
    /// under and releases on unmount or drop.
    #[must_use]
    pub const fn key(&self) -> TextureKey {
        self.key
    }

    /// The description the engine allocated the texture for.
    #[must_use]
    pub const fn desc(&self) -> TextureDesc {
        self.desc
    }
}

/// One persistent texture the engine evicted, reported to the view that owned
/// it so it can upload again (RFC-0069 §10a, RFC-0072 section 4).
///
/// Arrives at [`NativeView::on_texture_lost`](super::NativeView::on_texture_lost)
/// on the logic thread. The view's handle is now stale: asking
/// [`RenderCtx::texture`] for the same key and description makes a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureLost {
    /// The view that owned it.
    pub view: NativeViewId,
    /// Its key.
    pub key: TextureKey,
}

/// One texture a view asked the engine to make available this frame.
///
/// Recorded rather than uploaded on the spot, because uploading is a `Queue`
/// operation and the queue is on the other side of the frame swap. The encoder
/// drains these in the same pass it drains the atlas uploads that have always
/// worked this way.
#[derive(Debug)]
pub struct TextureRequest {
    /// The id handed back to the view for a one-frame upload. Persistent
    /// requests are named by their view and key, so they leave it at zero.
    pub id: u32,
    /// What to upload, keep, touch or release.
    pub source: OwnedTextureSource,
}

/// The owned form of [`TextureSource`], as it crosses to the render thread.
#[derive(Debug)]
pub enum OwnedTextureSource {
    /// Decoded pixels, ready to upload.
    Rgba8 {
        /// Width in physical pixels.
        width: u32,
        /// Height in physical pixels.
        height: u32,
        /// The pixels, row-major, no padding.
        pixels: Vec<u8>,
    },
    /// A path for the decode cache.
    Path(String),
    /// One layer of a package shader's array texture.
    Layer {
        /// The pipeline whose texture it is.
        pipeline: PipelineKey,
        /// Which layer.
        layer: u32,
        /// Tightly packed 8-bit sRGB RGBA, exactly one layer's worth. Shared
        /// with the controller reply it came from.
        pixels: crate::bridge::Bytes,
    },
    /// Keep the persistent texture `key` of `view`, making it with `desc` if
    /// the engine does not hold it (RFC-0069 §10a).
    Texture {
        /// The view that owns it.
        view: NativeViewId,
        /// Its key within that view.
        key: TextureKey,
        /// The size and format to make it in, if it is not there.
        desc: TextureDesc,
    },
    /// The view still uses the persistent texture `key`, without changing it
    /// (RFC-0069 §10a). A draw of it says this, so a texture drawn every frame
    /// is never the one an eviction picks.
    Touch {
        /// The view that owns it.
        view: NativeViewId,
        /// Its key within that view.
        key: TextureKey,
    },
    /// Write `pixels` into `rect` of the persistent texture `key`
    /// (RFC-0069 §10a).
    Write {
        /// The view that owns it.
        view: NativeViewId,
        /// Its key within that view.
        key: TextureKey,
        /// `[x, y, width, height]` in physical pixels.
        rect: (u32, u32, u32, u32),
        /// Tightly packed pixels for that rectangle, row-major. Shared with the
        /// frames after it while none of them is drawn.
        pixels: std::sync::Arc<Vec<u8>>,
    },
    /// Draw `frame` into the persistent texture `key` of `view`, made at
    /// `size` in the surface's own format (RFC-0077 §7): the encoder runs on
    /// the frame as it runs on a window's, into that texture, before the
    /// frame that asked is drawn.
    Frame {
        /// The view that owns the texture.
        view: NativeViewId,
        /// Its key within that view.
        key: TextureKey,
        /// The frame to draw, shared with whatever rendered it.
        frame: std::sync::Arc<crate::frame::RenderFrame>,
        /// The size to draw it at.
        size: FrameSize,
    },
    /// Release the persistent texture `key` of `view` (RFC-0069 §10a).
    Release {
        /// The view that owned it.
        view: NativeViewId,
        /// Its key within that view.
        key: TextureKey,
    },
    /// Release every persistent texture of `view`, which unmounted
    /// (RFC-0069 §10a).
    ReleaseView {
        /// The view that unmounted.
        view: NativeViewId,
    },
    /// Leave a copy of the window in memory once it is drawn.
    Capture(super::capture::CaptureRequest),
    /// Import external shared GPU memory under `(view, key)` (RFC-0069 §10b).
    #[cfg(feature = "external-textures")]
    ImportExternal {
        /// The view that owns the imported texture.
        view: NativeViewId,
        /// Key within that view.
        key: TextureKey,
        /// Pixel format to sample in.
        format: TextureFormat,
        /// Shared GPU memory source.
        source: std::sync::Arc<super::external::ExternalSource>,
    },
    /// Import one buffer slot of an [`ExternalChain`](super::external::ExternalChain)
    /// (RFC-0069 §10b).
    #[cfg(feature = "external-textures")]
    ImportChainSlot {
        /// The view that owns the chain.
        view: NativeViewId,
        /// The chain's draw key (`chain.draw_key()`).
        chain_key: TextureKey,
        /// Buffer slot index within the chain.
        slot: usize,
        /// Pixel format to sample in.
        format: TextureFormat,
        /// Shared GPU memory source for this slot.
        source: std::sync::Arc<super::external::ExternalSource>,
        /// Shared chain metadata.
        chain: std::sync::Arc<super::external::ExternalChainInner>,
    },
    /// Resolve an [`ExternalChain`](super::external::ExternalChain) non-blockingly
    /// on the render thread to its newest completed buffer (RFC-0069 §10b).
    #[cfg(feature = "external-textures")]
    ResolveChain {
        /// The view drawing the chain.
        view: NativeViewId,
        /// The chain's draw key (`chain.draw_key()`).
        key: TextureKey,
        /// Shared chain state.
        chain: std::sync::Arc<super::external::ExternalChainInner>,
    },
}

impl OwnedTextureSource {
    /// Whether nothing of this is left to see once `later` is done too: a write
    /// that a later one covers, or that was to a texture let go of since.
    pub(crate) fn is_undone_by(&self, later: &Self) -> bool {
        let Self::Write {
            view,
            key,
            rect: (x, y, w, h),
            ..
        } = self
        else {
            return false;
        };
        match later {
            Self::Write {
                view: in_view,
                key: to,
                rect: (left, top, width, height),
                ..
            } => {
                (in_view, to) == (view, key)
                    && left <= x
                    && top <= y
                    && u64::from(*x) + u64::from(*w) <= u64::from(*left) + u64::from(*width)
                    && u64::from(*y) + u64::from(*h) <= u64::from(*top) + u64::from(*height)
            }
            Self::Release {
                view: in_view,
                key: gone,
            } => (in_view, gone) == (view, key),
            Self::ReleaseView { view: gone } => gone == view,
            _ => false,
        }
    }

    /// A clone of what a later frame still owes when this frame is dropped:
    /// the relay is latest-wins, and a texture made once, a write and a
    /// release are not repeated by the next frame.
    ///
    /// One-frame uploads are not owed: they are asked again every frame by
    /// definition, which is what one frame means.
    /// The same, asked by `view`: for a guest, which does not know which view it
    /// is drawn in.
    #[cfg(feature = "scene")]
    pub(crate) fn of_view(mut self, view: NativeViewId) -> Self {
        if let Self::Write { view: of, .. } | Self::Release { view: of, .. } = &mut self {
            *of = view;
        }
        self
    }

    pub(crate) fn carried_over(&self) -> Option<Self> {
        match self {
            Self::Layer {
                pipeline,
                layer,
                pixels,
            } => Some(Self::Layer {
                pipeline: *pipeline,
                layer: *layer,
                pixels: pixels.clone(),
            }),
            Self::Texture { view, key, desc } => Some(Self::Texture {
                view: *view,
                key: *key,
                desc: *desc,
            }),
            Self::Touch { view, key } => Some(Self::Touch {
                view: *view,
                key: *key,
            }),
            Self::Write {
                view,
                key,
                rect,
                pixels,
            } => Some(Self::Write {
                view: *view,
                key: *key,
                rect: *rect,
                pixels: std::sync::Arc::clone(pixels),
            }),
            Self::Frame {
                view,
                key,
                frame,
                size,
            } => Some(Self::Frame {
                view: *view,
                key: *key,
                frame: std::sync::Arc::clone(frame),
                size: *size,
            }),
            Self::Release { view, key } => Some(Self::Release {
                view: *view,
                key: *key,
            }),
            Self::ReleaseView { view } => Some(Self::ReleaseView { view: *view }),
            Self::Capture(request) => Some(Self::Capture(super::capture::CaptureRequest::clone(
                request,
            ))),
            #[cfg(feature = "external-textures")]
            Self::ImportExternal {
                view,
                key,
                format,
                source,
            } => Some(Self::ImportExternal {
                view: *view,
                key: *key,
                format: *format,
                source: std::sync::Arc::clone(source),
            }),
            #[cfg(feature = "external-textures")]
            Self::ImportChainSlot {
                view,
                chain_key,
                slot,
                format,
                source,
                chain,
            } => Some(Self::ImportChainSlot {
                view: *view,
                chain_key: *chain_key,
                slot: *slot,
                format: *format,
                source: std::sync::Arc::clone(source),
                chain: std::sync::Arc::clone(chain),
            }),
            #[cfg(feature = "external-textures")]
            Self::ResolveChain { view, key, chain } => Some(Self::ResolveChain {
                view: *view,
                key: *key,
                chain: std::sync::Arc::clone(chain),
            }),
            Self::Rgba8 { .. } | Self::Path(_) => None,
        }
    }
}

/// One controller request a view issued this frame (RFC-0039 §"Async across
/// the boundary").
///
/// A view does no I/O of its own. It names a controller the app registered
/// (RFC-0028), the engine dispatches it on the pool exactly as an action's
/// call is dispatched, and the answer comes back to
/// [`on_result`](super::NativeView::on_result) on the logic thread. Nothing
/// here is a second I/O path; it is the same one, reached from a widget.
#[derive(Debug)]
pub struct NativeCall {
    /// The view's own key for this request, handed back with the answer.
    pub key: super::view::RequestKey,
    /// The controller type's name, as the app registered it.
    pub controller: String,
    /// The method to call.
    pub method: String,
    /// The arguments, as data.
    pub args: Vec<crate::bridge::HostValue>,
}

/// How a native view's text is set ([`RenderCtx::text`]).
#[derive(Debug, Clone, Copy)]
pub struct TextStyle<'a> {
    /// The height of the letters, in logical pixels.
    pub size: f32,
    /// How heavy they are, from 100 to 900, with 400 the regular weight.
    pub weight: u16,
    /// The family they are of, by the name its files give it, or `None` for
    /// the system's sans-serif. [`monospace_family`](crate::text::monospace_family)
    /// names the one the system writes code in.
    pub family: Option<&'a std::sync::Arc<str>>,
    /// Their colour, as [`rgba`](super::rgba) gives it.
    pub color: [f32; 4],
}

impl Default for TextStyle<'_> {
    fn default() -> Self {
        Self {
            size: 14.0,
            weight: 400,
            family: None,
            color: [0.0, 0.0, 0.0, 1.0],
        }
    }
}

/// What shapes the text of the surface a view is drawn in, shared with the rest
/// of its text, and made by the first that needs it.
pub type SharedMeasurer = std::cell::RefCell<Option<crate::text::TextMeasurer>>;

/// What the surface a view is drawn in has for it
/// ([`RenderFrame::render_native_in`](crate::frame::RenderFrame::render_native_in)).
#[derive(Clone, Copy)]
pub struct NativeHost<'a> {
    /// What measures its text, when the host has it.
    pub measurer: Option<&'a SharedMeasurer>,
    /// Whether the keyboard is the view's.
    pub focused: bool,
    /// How many pixels of the sharpest of the program's screens a logical one
    /// takes.
    pub scale: f32,
    /// Whether the program is in its dark scheme.
    pub dark: bool,
    /// Whether the person asked for less motion.
    pub reduced_motion: bool,
}

impl Default for NativeHost<'_> {
    fn default() -> Self {
        Self {
            measurer: None,
            focused: false,
            scale: 1.0,
            dark: false,
            reduced_motion: false,
        }
    }
}

/// Where the lines a view writes wait until it is done, and what measures them.
pub(crate) struct Writing<'frame> {
    /// The lines, drawn over the view's batches.
    pub lines: &'frame mut Vec<crate::frame::TextLine>,
    /// Buffers of lines that are no longer drawn.
    pub spare: &'frame mut Vec<String>,
    /// What measures, when the host has it.
    pub measurer: Option<&'frame SharedMeasurer>,
}

/// The per-frame handle a native view's `render` receives (RFC-0039).
///
/// Not `Send`, by construction: it borrows the frame's pools, which the logic
/// thread owns while it assembles a frame. A view that tries
/// to move one to another thread does not compile, which is the difference
/// between an invariant and a request:
///
/// ```compile_fail
/// use byard_core::render::{NativeBatches, NativeViewId, RenderCtx};
///
/// fn only_takes_send<T: Send>(_: T) {}
///
/// let mut pool = NativeBatches::new();
/// let mut textures = Vec::new();
/// let mut calls = Vec::new();
/// let cx = RenderCtx::new(&mut pool, &mut textures, &mut calls, 0.0, NativeViewId::new(0));
/// only_takes_send(cx);
/// ```
pub struct RenderCtx<'frame> {
    batches: &'frame mut NativeBatches,
    textures: &'frame mut Vec<TextureRequest>,
    calls: &'frame mut Vec<NativeCall>,
    /// Which mounted view this context draws for, the scope its persistent
    /// textures are keyed by (RFC-0069 §10a).
    view: NativeViewId,
    /// Where this view's calls start in `calls`, so the engine can tell whose
    /// they are without the view having to know its own identity.
    calls_base: usize,
    /// The clip in force, the intersection of every enclosing
    /// [`clip`](Self::clip).
    clip: Option<ClipShape>,
    /// Draw-order depth for everything this view emits, so it sorts against
    /// core primitives instead of landing on top of them.
    depth: f32,
    repaint: bool,
    /// Where the view asked the input method's candidate window to go, in its
    /// own logical pixels (RFC-0069 §10c).
    ime_area: Option<[f32; 4]>,
    /// The text half, which a context made by hand does not have.
    writing: Option<Writing<'frame>>,
    /// The surface it is drawn in, without what measures.
    host: NativeHost<'static>,
    /// What the view told its element this frame.
    raised: Vec<super::Raised>,
    /// The cursor the view wants over it (RFC-0073 §4).
    cursor: Option<crate::platform::CursorIcon>,
    #[cfg(feature = "external-textures")]
    external_support: Option<std::sync::Arc<super::external::ExternalSupport>>,
    /// A raw pointer field is the plain way to say "this type is not `Send`",
    /// and being explicit here is better than depending on which of the
    /// borrowed fields happens to be `!Send` today.
    _not_send: PhantomData<*const ()>,
}

impl<'frame> RenderCtx<'frame> {
    /// Opens a context over a frame's native-view pools, for the mounted view
    /// `view`.
    ///
    /// Called by the engine once per view per frame, never by a view.
    pub fn new(
        batches: &'frame mut NativeBatches,
        textures: &'frame mut Vec<TextureRequest>,
        calls: &'frame mut Vec<NativeCall>,
        depth: f32,
        view: NativeViewId,
    ) -> Self {
        let calls_base = calls.len();
        Self {
            batches,
            textures,
            calls,
            view,
            calls_base,
            clip: None,
            depth,
            repaint: false,
            ime_area: None,
            writing: None,
            host: NativeHost::default(),
            raised: Vec::new(),
            cursor: None,
            #[cfg(feature = "external-textures")]
            external_support: None,
            _not_send: PhantomData,
        }
    }

    /// Lets the view write, into `writing`, in a surface that is `host` to it.
    pub(crate) fn set_host(&mut self, writing: Writing<'frame>, host: NativeHost<'_>) {
        self.writing = Some(writing);
        self.host = NativeHost {
            measurer: None,
            ..host
        };
    }

    /// Whether the program is in its dark scheme, for a view whose colours are
    /// its own.
    #[must_use]
    pub const fn is_dark(&self) -> bool {
        self.host.dark
    }

    /// Whether the person asked the system for less motion.
    #[must_use]
    pub const fn reduced_motion(&self) -> bool {
        self.host.reduced_motion
    }

    /// How many pixels a logical one takes on the sharpest of the program's
    /// screens, for a view that makes a picture as large as it is shown. `1`
    /// where the host has not said.
    #[must_use]
    pub const fn scale(&self) -> f32 {
        self.host.scale
    }

    /// Whether the keyboard is the view's, for one that shows it: a caret that
    /// is filled, a ring (RFC-0069 §10c).
    #[must_use]
    pub const fn focused(&self) -> bool {
        self.host.focused
    }

    /// Takes what the view raised, in order.
    pub(crate) fn take_raised(&mut self) -> Vec<super::Raised> {
        std::mem::take(&mut self.raised)
    }

    /// Overrides the external-texture backend support probed for this frame.
    #[cfg(feature = "external-textures")]
    pub fn set_external_support(&mut self, support: super::external::ExternalSupport) {
        self.external_support = Some(std::sync::Arc::new(support));
    }

    /// Installs a shared external-texture capability probe with zero allocations.
    #[cfg(feature = "external-textures")]
    pub(crate) fn set_shared_external_support(
        &mut self,
        support: Option<&std::sync::Arc<super::external::ExternalSupport>>,
    ) {
        self.external_support = support.map(std::sync::Arc::clone);
    }

    /// What this device can import, once it is known (RFC-0069 §10b).
    ///
    /// A view that takes buffers from other programs tells them which formats
    /// to make from here. It is `None` in a frame that no device will draw.
    #[cfg(feature = "external-textures")]
    #[must_use]
    pub fn external_support(&self) -> Option<&super::external::ExternalSupport> {
        self.external_support.as_deref()
    }

    #[cfg(feature = "external-textures")]
    fn validate_external_source(
        &self,
        source: &super::external::ExternalSource,
    ) -> Result<(), super::external::ImportError> {
        match &self.external_support {
            Some(support) => support.validate_source(source),
            None => super::external::ExternalSupport::host_default().validate_source(source),
        }
    }

    /// Imports an external GPU texture (`IOSurface`, `dmabuf`, or DXGI shared
    /// handle) into Byard with zero CPU copy (RFC-0069 §10b).
    ///
    /// On success, returns a [`PersistentTexture`] handle that can be passed to
    /// [`draw_texture`](Self::draw_texture). When import is unavailable on the
    /// active backend (wrong backend, missing extension, or software adapter),
    /// returns [`ImportError`](super::external::ImportError) naming why; use
    /// [`texture`](Self::texture) as the persistent-texture fallback.
    #[cfg(feature = "external-textures")]
    pub fn import_texture(
        &mut self,
        texture: super::external::ExternalTexture,
    ) -> Result<PersistentTexture, super::external::ImportError> {
        self.validate_external_source(&texture.source)?;
        let desc = texture.desc();
        self.textures.push(TextureRequest {
            id: 0,
            source: OwnedTextureSource::ImportExternal {
                view: self.view,
                key: texture.key,
                format: texture.format,
                source: std::sync::Arc::new(texture.source),
            },
        });
        Ok(PersistentTexture {
            key: texture.key,
            desc,
        })
    }

    /// Imports an external GPU source under `key` with its default format
    /// (RFC-0069 §10b).
    ///
    /// Shorthand for [`import_texture`](Self::import_texture) with
    /// [`ExternalTexture::new`](super::external::ExternalTexture::new).
    #[cfg(feature = "external-textures")]
    pub fn import(
        &mut self,
        key: impl Into<TextureKey>,
        source: super::external::ExternalSource,
    ) -> Result<PersistentTexture, super::external::ImportError> {
        self.import_texture(super::external::ExternalTexture::new(key, source))
    }

    /// Imports buffer `slot` of a double/triple-buffered
    /// [`ExternalChain`](super::external::ExternalChain) (RFC-0069 §10b).
    #[cfg(feature = "external-textures")]
    pub fn import_chain_slot(
        &mut self,
        chain: &super::external::ExternalChain,
        slot: usize,
        source: super::external::ExternalSource,
        format: TextureFormat,
    ) -> Result<(), super::external::ImportError> {
        if slot >= chain.buffer_count() {
            return Err(super::external::ImportError::InvalidDescriptor {
                reason: format!(
                    "chain slot {slot} out of range for buffer count {}",
                    chain.buffer_count()
                ),
            });
        }
        self.validate_external_source(&source)?;
        let desc = TextureDesc::new(source.size(), format);
        chain.inner().record_import(slot, desc);
        self.textures.push(TextureRequest {
            id: 0,
            source: OwnedTextureSource::ImportChainSlot {
                view: self.view,
                chain_key: chain.draw_key(),
                slot,
                format,
                source: std::sync::Arc::new(source),
                chain: std::sync::Arc::clone(chain.inner()),
            },
        });
        Ok(())
    }

    /// Selects the newest completed buffer in `chain` for [`draw_texture`](Self::draw_texture)
    /// without blocking (RFC-0069 §10b).
    ///
    /// Returns `None` if no buffer has been submitted yet or if the chain was
    /// lost, so the caller can draw a placeholder until recovery.
    #[cfg(feature = "external-textures")]
    pub fn external(
        &mut self,
        chain: &super::external::ExternalChain,
    ) -> Option<PersistentTexture> {
        if chain.is_lost() || !chain.has_submission() {
            return None;
        }
        let desc = chain.desc()?;
        let key = chain.draw_key();
        self.textures.push(TextureRequest {
            id: 0,
            source: OwnedTextureSource::ResolveChain {
                view: self.view,
                key,
                chain: std::sync::Arc::clone(chain.inner()),
            },
        });
        Some(PersistentTexture { key, desc })
    }

    /// Asks a controller for something, to be answered through
    /// [`on_result`](super::NativeView::on_result) (RFC-0039).
    ///
    /// Fire and forget from the view's point of view: it returns immediately,
    /// nothing blocks, and the answer arrives on a later tick keyed by `key`.
    /// A view that awaited here would be holding the logic thread, which is
    /// the one thing a widget must never do.
    ///
    /// The arguments are data. There is no way to pass a handle,
    /// because the pool worker that runs the call is on the other side of the
    /// thread boundary that exists to keep handles here.
    pub fn call(
        &mut self,
        key: super::view::RequestKey,
        controller: &str,
        method: &str,
        args: Vec<crate::bridge::HostValue>,
    ) {
        self.calls.push(NativeCall {
            key,
            controller: controller.to_string(),
            method: method.to_string(),
            args,
        });
    }

    /// How many calls this view issued, for the engine that dispatches them.
    #[must_use]
    pub fn calls_issued(&self) -> std::ops::Range<usize> {
        self.calls_base..self.calls.len()
    }

    /// A handle to the registered pipeline `P`.
    ///
    /// Free: the handle is the pipeline's type identity, resolved to a
    /// registry entry once per frame by the encoder rather than once per call
    /// here. A view is expected to ask for it every frame and to keep nothing.
    #[must_use]
    pub fn pipeline<P: RenderPipeline>(&self) -> PipelineHandle<P> {
        PipelineHandle {
            key: PipelineKey::of::<P>(),
            _pipeline: PhantomData,
        }
    }

    /// A handle to the pipeline the engine built for the package shader `S`.
    #[must_use]
    pub fn shader<S: crate::encoder::package_shader::Shader>(
        &self,
    ) -> PipelineHandle<crate::encoder::package_shader::ShaderPipeline<S>> {
        self.pipeline()
    }

    /// Writes `pixels` into layer `layer` of the shader `S`'s array texture.
    ///
    /// Called once, when the view has the pixels: the engine keeps them until
    /// the layer is written again, so a view does not send an image every
    /// frame. `pixels` is tightly packed 8-bit sRGB RGBA, exactly the size
    /// `S::LAYERS` declares. Which image is in which layer is the view's own
    /// bookkeeping.
    ///
    /// The pixels are shared, not copied: the [`Bytes`](crate::bridge::Bytes)
    /// a controller answered with, or a `Vec<u8>` handed over, is what the
    /// GPU upload reads.
    pub fn write_layer<S: crate::encoder::package_shader::Shader>(
        &mut self,
        layer: u32,
        pixels: impl Into<crate::bridge::Bytes>,
    ) {
        self.textures.push(TextureRequest {
            id: layer,
            source: OwnedTextureSource::Layer {
                pipeline: PipelineKey::of::<crate::encoder::package_shader::ShaderPipeline<S>>(),
                layer,
                pixels: pixels.into(),
            },
        });
    }

    /// Appends `instances` to this frame's batch for `handle`'s pipeline.
    ///
    /// The whole per-instance path, and the whole of the zero-cost claim: one
    /// monomorphized copy of a `Pod` slice into a buffer this pool has been
    /// reusing since the first frame. No dynamic dispatch, no allocation in
    /// the steady state, and byte-for-byte what a core intrinsic's staging
    /// does (dispatch is per pipeline, never per instance).
    ///
    /// An empty slice emits nothing rather than an empty batch, so a view that
    /// has nothing to draw this frame costs the encoder nothing at all.
    pub fn emit<P: RenderPipeline>(
        &mut self,
        handle: PipelineHandle<P>,
        instances: &[P::Instance],
    ) {
        if instances.is_empty() {
            return;
        }
        let count = u32::try_from(instances.len()).unwrap_or(u32::MAX);
        self.batches.push_with(
            handle.key,
            std::mem::size_of::<P::Instance>(),
            count,
            self.clip,
            self.depth,
            |bytes| bytes.extend_from_slice(bytemuck::cast_slice(instances)),
        );
    }

    /// Makes a texture available to this frame's draws, returning the handle a
    /// view writes into an instance.
    ///
    /// The returned handle borrows `self`, which is what stops a view from
    /// keeping it: it cannot outlive the `render` call, so a texture can never
    /// be retained past the frame that asked for it.
    ///
    /// For anything shown more than once, use [`texture`](Self::texture)
    /// instead: this one uploads again every frame it is asked, by design.
    #[deprecated(
        note = "one frame only; use `RenderCtx::texture` for a texture kept across frames"
    )]
    pub fn upload_texture(&mut self, source: &TextureSource<'_>) -> TextureHandle<'_> {
        let id = u32::try_from(self.textures.len()).unwrap_or(u32::MAX);
        let source = match *source {
            TextureSource::Rgba8 {
                width,
                height,
                pixels,
            } => OwnedTextureSource::Rgba8 {
                width,
                height,
                pixels: pixels.to_vec(),
            },
            TextureSource::Path(p) => OwnedTextureSource::Path(p.to_string()),
        };
        self.textures.push(TextureRequest { id, source });
        TextureHandle {
            id,
            _frame: PhantomData,
        }
    }

    /// Asks the engine to keep the persistent texture `key` for this view until
    /// it unmounts or drops it (RFC-0069 §10a).
    ///
    /// The engine holds the GPU texture and this handle names it, so a view can
    /// keep the handle in a field for as long as the element that declared it is
    /// mounted, and draw it again without re-uploading: a frame that asks again
    /// with the same key and description is free, because the engine already
    /// holds the texture it made the first time, and a different description
    /// replaces it.
    pub fn texture(&mut self, key: TextureKey, desc: TextureDesc) -> PersistentTexture {
        self.textures.push(TextureRequest {
            id: 0,
            source: OwnedTextureSource::Texture {
                view: self.view,
                key,
                desc,
            },
        });
        PersistentTexture { key, desc }
    }

    /// Writes `pixels` into the persistent texture `key`, uploading only `rect`
    /// (RFC-0069 §10a).
    ///
    /// `rect` is `[x, y, width, height]` in physical pixels of the texture the
    /// key names, and `pixels` is tightly packed 8-bit sRGB RGBA, `width *
    /// height * 4` bytes. `pixels` may be a borrowed slice (copied once into
    /// the frame's request, which crosses to the render thread) or an owned
    /// `Vec` (moved, with no copy at all). The upload on the render thread moves
    /// only this rectangle, so a cursor blink into a large texture uploads a
    /// fraction of what a whole upload would, and a view that shows one image
    /// for a minute uploads it once rather than once per frame.
    pub fn write_texture(
        &mut self,
        key: TextureKey,
        rect: (u32, u32, u32, u32),
        pixels: impl Into<Vec<u8>>,
    ) {
        self.textures.push(TextureRequest {
            id: 0,
            source: OwnedTextureSource::Write {
                view: self.view,
                key,
                rect,
                pixels: std::sync::Arc::new(pixels.into()),
            },
        });
    }

    /// Has `take` called with what the window shows, once the frame that `when` says is
    /// drawn and the GPU has given a copy of it.
    ///
    /// The copy is of all of the window, with what is over the view too, and without
    /// the views of the platform that are over it. It is called on a thread that waits
    /// for the GPU, and is dropped without a call if the GPU is lost. A view that asks
    /// between frames [wakes](super::Wake) itself first.
    pub fn capture(
        &mut self,
        when: super::CaptureWhen,
        take: impl FnOnce(super::Captured<'_>) + Send + 'static,
    ) {
        self.textures.push(TextureRequest {
            id: 0,
            source: OwnedTextureSource::Capture(super::capture::CaptureRequest::new(when, take)),
        });
    }

    /// Draws `texture` into `dest` with `fit` (RFC-0069 §10a).
    ///
    /// Emits one instance into the core `texture_quad` pipeline, which draws
    /// one texture per draw call with a sampler and the fit mode. The draw also
    /// says the texture was used this frame, so it is never what an eviction
    /// picks while it is on screen.
    pub fn draw_texture(
        &mut self,
        texture: PersistentTexture,
        dest: Layout,
        fit: crate::frame::ImageFit,
    ) {
        let spec = texture.desc();
        let uv = crate::encoder::texture_sampler::uv_transform(
            fit,
            spec.size.0,
            spec.size.1,
            dest.rect[2],
            dest.rect[3],
        );
        self.textures.push(TextureRequest {
            id: 0,
            source: OwnedTextureSource::Touch {
                view: self.view,
                key: texture.key(),
            },
        });
        let handle = self.pipeline::<crate::encoder::texture_quad::TextureQuadPipeline>();
        self.emit(
            handle,
            &[crate::encoder::texture_quad::TextureQuadInstance::new(
                dest.rect, uv,
            )],
        );
        self.batches.set_last_texture(PersistentTextureId {
            view: self.view,
            key: texture.key(),
        });
    }

    /// Draws a part of `texture` into `dest`, as `draw` says.
    ///
    /// What [`draw_texture`](Self::draw_texture) does for a picture, this does
    /// for a surface that another program drew: which part of it is shown, how
    /// its fourth byte is read, and the corners it is cut to.
    pub fn draw_texture_part(
        &mut self,
        texture: PersistentTexture,
        dest: Layout,
        draw: &TextureDraw,
    ) {
        if draw.opacity <= 0.0 || dest.width() <= 0.0 || dest.height() <= 0.0 {
            return;
        }
        self.textures.push(TextureRequest {
            id: 0,
            source: OwnedTextureSource::Touch {
                view: self.view,
                key: texture.key(),
            },
        });
        let [u, v, across, down] = draw.source;
        let mut quad =
            crate::encoder::texture_quad::TextureQuadInstance::new(dest.rect, [across, down, u, v])
                .painted(draw.opacity.min(1.0), draw.alpha);
        if let Some((rect, radii)) = draw.cut {
            quad = quad.cut_to(rect, radii);
        }
        let handle = self.pipeline::<crate::encoder::texture_quad::TextureQuadPipeline>();
        // Inside its own rectangle, which says where the batch is: what is beside
        // it then needs no layer of its own.
        self.clip(ClipShape::Rect(dest.rect), |cx| cx.emit(handle, &[quad]));
        self.batches.set_last_texture(PersistentTextureId {
            view: self.view,
            key: texture.key(),
        });
    }

    /// Draws `frame` into the persistent texture `key` and shows the texture
    /// in `dest` (RFC-0077 §7).
    ///
    /// The engine runs the same encoder a window's frame goes through, into
    /// the texture, on the device it already has, before the frame this view
    /// is part of is drawn: a view that shows another program's picture (a
    /// preview of a view) draws it this way rather than as pixels it read
    /// back. With `frame` `None`, the texture is drawn as the last frame left
    /// it, which costs nothing on the GPU but the quad. A texture the engine
    /// evicted is said so through
    /// [`NativeView::on_texture_lost`](super::NativeView::on_texture_lost),
    /// and the view hands the frame again.
    ///
    /// Text and shapes are drawn at `size`'s scale times the window's, so a
    /// frame shown zoomed is drawn at the zoom rather than stretched.
    pub fn draw_frame(
        &mut self,
        key: TextureKey,
        frame: Option<&std::sync::Arc<crate::frame::RenderFrame>>,
        size: FrameSize,
        dest: Layout,
    ) {
        if size.physical() == (0, 0) {
            return;
        }
        self.textures.push(TextureRequest {
            id: 0,
            source: match frame {
                Some(frame) => OwnedTextureSource::Frame {
                    view: self.view,
                    key,
                    frame: std::sync::Arc::clone(frame),
                    size,
                },
                None => OwnedTextureSource::Touch {
                    view: self.view,
                    key,
                },
            },
        });
        let handle = self.pipeline::<crate::encoder::texture_quad::TextureQuadPipeline>();
        self.emit(
            handle,
            &[crate::encoder::texture_quad::TextureQuadInstance::new(
                dest.rect,
                // The texture is the frame's own size, so it fills `dest`.
                [1.0, 1.0, 0.0, 0.0],
            )
            .painted(
                1.0,
                crate::encoder::texture_quad::TextureAlpha::Premultiplied,
            )],
        );
        self.batches.set_last_texture(PersistentTextureId {
            view: self.view,
            key,
        });
    }

    /// Drops the persistent texture `key`, releasing the GPU texture the engine
    /// kept for it (RFC-0069 §10a).
    ///
    /// Unmounting the view releases everything it kept, so a view only needs
    /// this for a texture it stops showing while it stays mounted.
    pub fn drop_texture(&mut self, key: TextureKey) {
        self.textures.push(TextureRequest {
            id: 0,
            source: OwnedTextureSource::Release {
                view: self.view,
                key,
            },
        });
    }

    /// Runs `draw` with everything it emits clipped to `shape`.
    ///
    /// A closure rather than a push/pop pair, because an unbalanced clip stack
    /// is a bug that shows up as a clip leaking across half the scene, and the
    /// shape of this call makes it unrepresentable. Nesting intersects, so an
    /// inner clip can only ever narrow an outer one.
    pub fn clip<R>(&mut self, shape: ClipShape, draw: impl FnOnce(&mut Self) -> R) -> R {
        let previous = self.clip;
        self.clip = Some(match previous {
            Some(outer) => shape.intersect(outer),
            None => shape,
        });
        let result = draw(self);
        self.clip = previous;
        result
    }

    /// The clip in force right now, if any.
    #[must_use]
    pub const fn current_clip(&self) -> Option<ClipShape> {
        self.clip
    }

    /// Asks for one more frame after this one (RFC-0032).
    ///
    /// For a view that is animating from its own state rather than from a
    /// signal the engine can see. It marks exactly the next frame, not a
    /// standing subscription: a view that wants to keep animating asks again
    /// each frame, so an animation that ends stops costing frames without
    /// anybody remembering to cancel it.
    pub const fn request_repaint(&mut self) {
        self.repaint = true;
    }

    /// Whether this view asked for another frame.
    #[must_use]
    pub const fn wants_repaint(&self) -> bool {
        self.repaint
    }

    /// Writes `text` on one line, its top left corner at `at`, in the space
    /// [`Layout`](super::Layout) is in.
    ///
    /// Shaped and drawn as a `Text` is, by the same pipeline, and kept between
    /// frames by it: a line that says what it said costs no shaping. It is cut
    /// at the view's box, and lies over everything the view emits, whatever the
    /// order of the calls.
    pub fn text(&mut self, at: [f32; 2], text: &str, style: TextStyle<'_>) {
        let Some(writing) = &mut self.writing else {
            return;
        };
        if text.is_empty() || style.color[3] <= 0.0 {
            return;
        }
        let mut buffer = writing.spare.pop().unwrap_or_default();
        buffer.push_str(text);
        writing.lines.push(crate::frame::TextLine {
            x: at[0],
            y: at[1],
            text: buffer,
            font_size: style.size,
            weight: style.weight,
            family: style.family.map(std::sync::Arc::clone),
            variations: None,
            spacing: crate::text::TypeSpacing::default(),
            color: style.color,
            align: crate::frame::TextAlign::Start,
            max_lines: 0,
            ellipsis: false,
            dirty: true,
        });
    }

    /// How wide and how tall `text` is when [`text`](Self::text) writes it in
    /// `style`, in logical pixels.
    ///
    /// Measured with the fonts the line is drawn in, and remembered. A host
    /// with no fonts at hand, such as a test, is given a guess.
    #[must_use]
    pub fn measure_text(&self, text: &str, style: TextStyle<'_>) -> (f32, f32) {
        let Some(measurer) = self.writing.as_ref().and_then(|w| w.measurer) else {
            #[allow(clippy::cast_precision_loss)]
            let letters = text.chars().count() as f32;
            return (letters * style.size * 0.6, style.size * 1.2);
        };
        measurer
            .borrow_mut()
            .get_or_insert_with(crate::text::TextMeasurer::new)
            .measure_wrapped(
                text,
                style.size,
                None,
                style.weight,
                style.family.map(AsRef::as_ref),
            )
    }

    /// Tells the element that `event`, one of its `#[event]`s, happened, with
    /// `value`. Its handler runs once this frame is drawn.
    pub fn raise(&mut self, event: &'static str, value: crate::bridge::HostValue) {
        self.raised.push(super::Raised { event, value });
    }

    /// Places the input method's candidate window at `rect` (RFC-0069 §10c).
    ///
    /// `rect` is in the view's own logical pixels, the space
    /// [`Event::local`](super::Event::local) is in: the engine adds the box
    /// layout gave this view and hands the result to the platform's
    /// `set_ime_cursor_area`, so the candidate window sits beside the caret
    /// the view drew. The last call in a frame wins, and a view that does not
    /// call it leaves the IME where it was.
    pub const fn set_ime_area(&mut self, rect: [f32; 4]) {
        self.ime_area = Some(rect);
    }

    /// Where this view asked the input method to go, if it asked.
    #[must_use]
    pub const fn ime_area(&self) -> Option<[f32; 4]> {
        self.ime_area
    }

    /// Sets the cursor shown while the pointer is over this view, from this frame on
    /// (RFC-0073 §4).
    ///
    /// [`EventCtx::set_cursor`](super::EventCtx::set_cursor) answers what the pointer
    /// does. This is for a cursor that changes under a pointer that is still, as when
    /// what the view shows begins to work on something.
    pub const fn set_cursor(&mut self, icon: crate::platform::CursorIcon) {
        self.cursor = Some(icon);
    }

    /// The cursor this view set in this frame, if it did.
    #[must_use]
    pub const fn cursor(&self) -> Option<crate::platform::CursorIcon> {
        self.cursor
    }

    /// The draw-order depth this view's emissions carry.
    #[must_use]
    pub const fn depth(&self) -> f32 {
        self.depth
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoder::SolidBoxPipeline;
    use crate::frame::{BoxInstance, Transform};

    fn boxes(n: usize) -> Vec<BoxInstance> {
        (0..n)
            .map(|i| BoxInstance {
                #[allow(clippy::cast_precision_loss)]
                rect: [i as f32, 0.0, 10.0, 10.0],
                color: [1.0, 0.0, 0.0, 1.0],
                radii: [0.0; 4],
                transform: Transform::IDENTITY,
                smooth: 0.0,
            })
            .collect()
    }

    #[test]
    fn emitted_instances_are_the_bytes_a_core_pool_would_have_staged() {
        // The claim the whole ABI rests on: a package's instances reach the
        // arena as the same bytes a core intrinsic's do. Not "equivalent",
        // the same, which is checkable.
        let mut pool = NativeBatches::new();
        let mut textures = Vec::new();
        let mut calls = Vec::new();
        let mut cx = RenderCtx::new(
            &mut pool,
            &mut textures,
            &mut calls,
            0.5,
            NativeViewId::new(0),
        );
        let instances = boxes(3);
        let handle = cx.pipeline::<SolidBoxPipeline>();
        cx.emit(handle, &instances);

        let batch = &pool.batches()[0];
        assert_eq!(batch.count, 3);
        assert_eq!(batch.instance_size, std::mem::size_of::<BoxInstance>());
        assert_eq!(
            batch.bytes,
            bytemuck::cast_slice::<BoxInstance, u8>(&instances),
            "a native view stages the same bytes the core path stages"
        );
        assert_eq!(batch.pipeline, PipelineKey::of::<SolidBoxPipeline>());
        assert!((batch.depth - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn emitting_nothing_costs_the_encoder_nothing() {
        let mut pool = NativeBatches::new();
        let mut textures = Vec::new();
        let mut calls = Vec::new();
        let mut cx = RenderCtx::new(
            &mut pool,
            &mut textures,
            &mut calls,
            0.0,
            NativeViewId::new(0),
        );
        let handle = cx.pipeline::<SolidBoxPipeline>();
        cx.emit(handle, &[]);
        assert!(pool.is_empty(), "an empty emit is not an empty batch");
    }

    #[test]
    fn a_batch_carries_the_clip_that_was_in_force() {
        let mut pool = NativeBatches::new();
        let mut textures = Vec::new();
        let mut calls = Vec::new();
        let mut cx = RenderCtx::new(
            &mut pool,
            &mut textures,
            &mut calls,
            0.0,
            NativeViewId::new(0),
        );
        let handle = cx.pipeline::<SolidBoxPipeline>();
        let outer = ClipShape::Rect([0.0, 0.0, 100.0, 100.0]);
        let inner = ClipShape::Rect([50.0, 50.0, 100.0, 100.0]);
        cx.emit(handle, &boxes(1));
        cx.clip(outer, |cx| {
            cx.emit(handle, &boxes(1));
            cx.clip(inner, |cx| cx.emit(handle, &boxes(1)));
            cx.emit(handle, &boxes(1));
        });
        cx.emit(handle, &boxes(1));

        let clips: Vec<Option<ClipShape>> = pool.batches().iter().map(|b| b.clip).collect();
        assert_eq!(
            clips,
            vec![
                None,
                Some(outer),
                Some(ClipShape::Rect([50.0, 50.0, 50.0, 50.0])),
                Some(outer),
                None,
            ],
            "a clip narrows inside its closure and is restored on the way out"
        );
    }

    #[test]
    #[allow(
        deprecated,
        reason = "the one-frame API is kept working; that is what this tests"
    )]
    fn a_texture_request_is_recorded_for_the_encoder_to_drain() {
        let mut pool = NativeBatches::new();
        let mut textures = Vec::new();
        let mut calls = Vec::new();
        let mut cx = RenderCtx::new(
            &mut pool,
            &mut textures,
            &mut calls,
            0.0,
            NativeViewId::new(0),
        );
        let first = cx.upload_texture(&TextureSource::Rgba8 {
            width: 1,
            height: 1,
            pixels: &[255, 0, 0, 255],
        });
        assert_eq!(first.id(), 0);
        let second = cx.upload_texture(&TextureSource::Path("tile.png"));
        assert_eq!(second.id(), 1);
        assert_eq!(textures.len(), 2);
    }

    #[test]
    fn an_ime_area_is_recorded_for_the_frame() {
        let mut pool = NativeBatches::new();
        let mut textures = Vec::new();
        let mut calls = Vec::new();
        let mut cx = RenderCtx::new(
            &mut pool,
            &mut textures,
            &mut calls,
            0.0,
            NativeViewId::new(0),
        );
        assert_eq!(
            cx.ime_area(),
            None,
            "a view that says nothing moves nothing"
        );
        cx.set_ime_area([1.0, 2.0, 3.0, 4.0]);
        assert_eq!(cx.ime_area(), Some([1.0, 2.0, 3.0, 4.0]));
    }

    #[test]
    fn a_persistent_texture_is_kept_written_drawn_and_dropped_under_its_view() {
        let mut pool = NativeBatches::new();
        let mut textures = Vec::new();
        let mut calls = Vec::new();
        let view = NativeViewId::new(3);
        let mut cx = RenderCtx::new(&mut pool, &mut textures, &mut calls, 0.5, view);
        let key = TextureKey::new(7);
        let desc = TextureDesc::new((16, 16), TextureFormat::Rgba8Srgb);
        let handle = cx.texture(key, desc);
        assert_eq!(handle.key(), key);
        assert_eq!(handle.desc(), desc);
        cx.write_texture(key, (0, 0, 16, 16), vec![9u8; 16 * 16 * 4]);
        cx.draw_texture(
            handle,
            Layout::new([0.0, 0.0, 10.0, 10.0]),
            crate::frame::ImageFit::Fill,
        );
        cx.drop_texture(key);

        assert_eq!(
            textures.len(),
            4,
            "keep, write, touch and release; the draw itself is a batch"
        );
        let id = PersistentTextureId { view, key };
        assert!(matches!(
            &textures[0].source,
            OwnedTextureSource::Texture { view: v, key: k, desc: d } if *v == view && *k == key && *d == desc
        ));
        assert!(matches!(
            &textures[1].source,
            OwnedTextureSource::Write { view: v, key: k, rect: (0, 0, 16, 16), pixels } if *v == view && *k == key && pixels.len() == 1024
        ));
        assert!(matches!(
            &textures[2].source,
            OwnedTextureSource::Touch { view: v, key: k } if *v == view && *k == key
        ));
        assert!(matches!(
            &textures[3].source,
            OwnedTextureSource::Release { view: v, key: k } if *v == view && *k == key
        ));
        assert_eq!(
            pool.batches()[0].texture,
            Some(id),
            "the batch names the texture it draws"
        );
    }

    #[test]
    fn a_skipped_frames_persistent_requests_are_carried_over_and_one_frame_uploads_are_not() {
        let view = NativeViewId::new(1);
        let key = TextureKey::new(2);
        let write = OwnedTextureSource::Write {
            view,
            key,
            rect: (1, 2, 3, 4),
            pixels: std::sync::Arc::new(vec![5; 3 * 4 * 4]),
        };
        match write.carried_over() {
            Some(OwnedTextureSource::Write {
                view: v,
                key: k,
                rect,
                pixels,
            }) => {
                assert_eq!((v, k, rect), (view, key, (1, 2, 3, 4)));
                assert_eq!(*pixels, vec![5; 3 * 4 * 4]);
            }
            _ => panic!("a write the frame never rendered is owed to the next one"),
        }
        assert!(matches!(
            OwnedTextureSource::Release { view, key }.carried_over(),
            Some(OwnedTextureSource::Release { .. })
        ));
        assert!(
            OwnedTextureSource::Rgba8 {
                width: 1,
                height: 1,
                pixels: vec![0; 4]
            }
            .carried_over()
            .is_none(),
            "a one-frame upload is asked again every frame by definition"
        );
    }

    #[test]
    fn a_repaint_request_is_for_the_next_frame_and_not_a_subscription() {
        let mut pool = NativeBatches::new();
        let mut textures = Vec::new();
        let mut calls = Vec::new();
        let mut cx = RenderCtx::new(
            &mut pool,
            &mut textures,
            &mut calls,
            0.0,
            NativeViewId::new(0),
        );
        assert!(!cx.wants_repaint());
        cx.request_repaint();
        assert!(cx.wants_repaint());

        // The next frame's context is a new one, and starts unasked.
        let mut next = RenderCtx::new(
            &mut pool,
            &mut textures,
            &mut calls,
            0.0,
            NativeViewId::new(0),
        );
        assert!(
            !next.wants_repaint(),
            "asking once must not keep the app awake forever"
        );
        next.request_repaint();
    }
}
