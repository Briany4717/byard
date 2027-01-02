//! The native render extension ABI: what a package draws through (RFC-0039).
//!
//! This module is the front door. A package that ships a custom-drawn widget
//! reaches the engine here and nowhere else, which is what makes the boundary
//! reviewable: everything an extension can do to the GPU is a method in this
//! directory.
//!
//! # What crosses, and on which thread
//!
//! A native view runs on the **logic thread**, where the rest of the frame is
//! assembled. It never sees a `wgpu` type, so it cannot hold one, so
//! the `!Send` graphics state cannot follow it anywhere. What it
//! produces is instance bytes and the identity of the pipeline that draws
//! them, both plain data, and the encoder stages those into the persistent
//! arena (RFC-0033) in the same single linear pass it stages every core pool
//! in.
//!
//! That is a delta against RFC-0039's wording, which says `cx.emit` writes
//! "directly into the persistent instance arena". The arena lives on the
//! render thread behind the frame swap, so writing into it from a view would
//! be exactly the cross-thread graphics access the same RFC forbids two
//! paragraphs later. The claim the wording is defending is that a package
//! instance and a core instance reach the arena **by the same code**, and they
//! do: [`RenderCtx::emit`] is one monomorphized memcpy into a reused buffer,
//! per pipeline per frame, and the arena sees both pools identically.
//!
//! # Where the dynamic dispatch is not
//!
//! Nowhere on the per-instance path. [`RenderCtx::emit`] is generic over the
//! pipeline's own `Instance` type, so a batch of ten thousand instances is one
//! `extend_from_slice` of a `Pod` slice, and the only indirection in the whole
//! frame is the encoder choosing which registered pipeline draws.

pub mod batch;
pub(crate) mod capture;
pub mod ctx;
#[cfg(feature = "external-textures")]
pub mod external;
pub mod platform;
#[cfg(feature = "platform-textures")]
mod platform_texture;
pub mod registry;
mod shared;
pub mod view;

pub use crate::Wake;
pub use crate::encoder::package_shader::{
    Lane, Layers, Shader, ShaderPipeline, register as register_shader,
};
pub use batch::{ClipShape, NativeBatch, NativeBatches, PipelineKey};
/// The crate a [`Shader`]'s instance record derives `Pod` from, re-exported
/// so an app needs no dependency of its own to write one.
pub use bytemuck;
pub use capture::{CaptureRequest, CaptureWhen, Captured};
pub use ctx::{
    FrameSize, NativeCall, NativeHost, NativeViewId, OwnedTextureSource, PersistentTexture,
    PersistentTextureId, PipelineHandle, RenderCtx, SharedMeasurer, TextStyle, TextureDesc,
    TextureDraw, TextureFormat, TextureHandle, TextureKey, TextureLost, TextureRequest,
    TextureSource,
};
#[cfg(all(target_os = "linux", feature = "platform-textures"))]
pub use external::DmaBufSupport;
#[cfg(all(target_os = "linux", feature = "external-textures"))]
pub use external::{
    CompositorDmaBufFeedback, PlatformSubsurface, SubsurfaceBackend, SubsurfaceCallbacks,
    SubsurfaceCommit,
};
#[cfg(feature = "external-textures")]
pub use external::{
    DmaBufPlane, ExternalBackend, ExternalChain, ExternalFd, ExternalKey, ExternalSource,
    ExternalSupport, ExternalSync, ExternalTexture, ExternalWinHandle, ImportError,
    IoSurfaceHandle, SharedEventHandle, SyncFile, drm_fourcc,
};
pub use platform::{
    FocusDirection, FocusFrom, Host, HostKind, HostParent, Image, OverlayHost, OverlayId,
    OverlayMemory, OverlayShow, PhysicalRect, PhysicalSize, Placement, PlatformClip,
    PlatformEmitter, PlatformPresenter, PlatformView, PlatformViewChange, PlatformViewError,
    PlatformViewId, PlatformViewInfo, PlatformViewMeta, PromotedOverlay,
};
#[cfg(feature = "platform-textures")]
pub use platform::{PlatformPresentation, PresenterConditions, choose_presenter};
#[cfg(feature = "platform-textures")]
pub use platform_texture::PlatformTexture;
pub use registry::{
    DeclaredCommand, DeclaredProp, NativeCommand, NativeProp, NativePropType, NativeViewInfo,
    NativeViewMeta,
};
pub use shared::Shared;
pub use view::{
    AttachCtx, Event, EventCtx, Handled, Layout, Measure, NativeProps, NativeView, Raised,
    RequestKey,
};

/// How a texture is fitted into the rectangle it is drawn in, for
/// [`RenderCtx::draw_texture`].
pub use crate::frame::ImageFit;

// ── What a package needs to draw with, in one import ──────────────────────
//
// A native view lives in a package, and a package depends on the `byard`
// façade, not on `byard-core` directly. Everything a view legitimately
// touches is therefore re-exported here rather than left for an author to
// reach across the crate graph for: the core pipelines it may emit into, the
// instance records those pipelines draw, the colour conversion the engine
// itself uses, and the event vocabulary its `on_event` receives.

/// Turns a written colour (`0xRRGGBB`, `0xAARRGGBB`) into the linear RGBA the
/// engine paints in.
pub use crate::color::rgba;
/// The `SolidBox` pipeline, the cheapest way for a view to put a rectangle on
/// screen.
pub use crate::encoder::SolidBoxPipeline;
/// The `CanvasShape` pipeline (RFC-0020), for analytic strokes.
pub use crate::encoder::canvas_shape::CanvasShapePipeline;
/// The `DecoratedBox` pipeline, for a rectangle with a border, a shadow or a
/// gradient.
pub use crate::encoder::decorated_box::DecoratedBoxPipeline;
pub use crate::encoder::pipeline::{BatchDraw, PipelineCtx, RenderPipeline, SegmentDraw};
/// The trait a package implements to register a pipeline of its own, and the
/// contexts its methods receive.
pub use crate::encoder::texture_quad::TextureAlpha;
/// The instance records the core pipelines draw.
pub use crate::frame::{BoxInstance, CanvasShape, DecoratedBox, Transform};
/// The event vocabulary [`Event`] carries and the cursor shapes [`EventCtx`] takes,
/// and the whole event [`PlatformView::input`] is given.
pub use crate::platform::{
    CursorIcon, EventKind, InputEvent, InputPayload, KeyModifiers, PhysicalKey, PointerButton,
    PointerId,
};
/// The family the system writes code in, for a [`TextStyle`].
pub use crate::text::monospace_family;
