//! Platform views: OS views Byard places but never draws (RFC-0069 §2 to §4).
//!
//! A [`PlatformView`] is the Rust half of an embedded OS view (a web view, a
//! video layer, a map SDK). It runs on the **main thread**, where `AppKit`, `Win32`
//! and the Wayland connection live, and Byard owns the placement of the OS view
//! it fills: every frame that moves, resizes, clips or hides it is
//! [`Placement`] data carried with the frame, applied in the same transaction
//! that presents Byard's own content.
//!
//! # The split
//!
//! The element lives in the logic thread's tree; the OS view lives on the main
//! thread. They talk through the relay, as surfaces do: the logic thread
//! queues [`PlatformViewChange`]s and the main thread applies them in order,
//! while placement travels with the frame because it has to be applied at the
//! moment that frame is presented. Events go the other way as
//! [`EventKind::PlatformEvent`](crate::platform::EventKind::PlatformEvent)
//! input events, so they are handled in the same tick order as a tap.
//!
//! # Cost when unused
//!
//! A program that registers no platform view has no entries in the registry,
//! no placements on its frames (the vector stays empty and unallocated), and
//! no platform host. The window and present path are the ones that run today.

use std::ptr::NonNull;
use std::sync::RwLock;

use crate::Wake;
use crate::access::{AccessAction, NativeAccessible};
use crate::bridge::HostValue;
use crate::window::WindowContext;

use super::registry::NativeProp;
use super::view::NativeProps;

/// The identity of one mounted platform view (RFC-0069 §2).
///
/// Chosen by the logic thread when the element mounts and carried with every
/// change and placement about it, so the main thread can find the OS view an
/// element owns without either side sharing a pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PlatformViewId(u32);

/// The identity of one `Overlay` promoted above platform views (RFC-0069 §6).
///
/// It is the overlay element's own identity, kept across frames, so the child
/// surface the overlay draws into is found again while the overlay stays open
/// and released when it closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OverlayId(u32);

impl OverlayId {
    /// The id `index` names.
    #[must_use]
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    /// The number as it is written in a trace.
    #[must_use]
    pub const fn index(self) -> u32 {
        self.0
    }
}

/// An `Overlay` whose content is drawn into its own child surface above the
/// platform views it intersects (RFC-0069 §6).
///
/// The frame's own primitives of the overlay stay in the window's surface
/// (for accessibility, input and the part that does not overlap); this carries
/// the second copy the OS composites above the platform view, already moved
/// into the child surface's own coordinates by
/// [`RenderFrame::translate`](crate::frame::RenderFrame::translate).
#[derive(Debug)]
pub struct PromotedOverlay {
    /// Which overlay it is, stable while it stays open.
    pub id: OverlayId,
    /// Where the child surface sits in the window, in logical pixels.
    pub rect: crate::frame::Rect,
    /// Whether it is a modal overlay, whose scrim is part of what it draws (so
    /// the platform view under it is dimmed too).
    pub modal: bool,
    /// What the overlay draws, painted at the window's coordinates and then
    /// translated so the child surface's top-left is `(0, 0)`. Boxed because a
    /// frame holds frames.
    pub frame: Box<crate::frame::RenderFrame>,
}

/// The GPU state a [`PlatformPresenter`] needs to make a child surface for a
/// promoted overlay (RFC-0069 §6).
///
/// The presenter owns the OS views; this lends it the engine's graphics state
/// for the one call that creates a surface, and takes back the surface it made
/// so the engine can render and present the overlay into it.
pub struct OverlayHost<'a> {
    instance: &'a wgpu::Instance,
    adapter: &'a wgpu::Adapter,
    device: &'a wgpu::Device,
    format: wgpu::TextureFormat,
    render: &'a mut dyn FnMut(OverlayShow),
}

/// One promoted overlay the presenter wants drawn this frame.
pub struct OverlayShow {
    /// Which overlay.
    pub id: OverlayId,
    /// Where its child surface is, in the window's logical pixels.
    pub rect: crate::frame::Rect,
    /// The window's scale factor, so the engine sizes the surface in physical
    /// pixels.
    pub scale: f64,
    /// The child surface, on the frame the presenter first shows this overlay;
    /// `None` on the frames after, when the engine already holds it.
    pub surface: Option<wgpu::Surface<'static>>,
}

impl<'a> OverlayHost<'a> {
    /// A host lending `instance`, `adapter`, `device` and `format`, and
    /// handing each shown overlay to `render`.
    #[must_use]
    pub fn new(
        instance: &'a wgpu::Instance,
        adapter: &'a wgpu::Adapter,
        device: &'a wgpu::Device,
        format: wgpu::TextureFormat,
        render: &'a mut dyn FnMut(OverlayShow),
    ) -> Self {
        Self {
            instance,
            adapter,
            device,
            format,
            render,
        }
    }

    /// The instance the window's surfaces were made on, to make the child's.
    #[must_use]
    pub const fn instance(&self) -> &'a wgpu::Instance {
        self.instance
    }

    /// The adapter, to read the child surface's capabilities.
    #[must_use]
    pub const fn adapter(&self) -> &'a wgpu::Adapter {
        self.adapter
    }

    /// The device every surface of the program shares, to configure the child.
    #[must_use]
    pub const fn device(&self) -> &'a wgpu::Device {
        self.device
    }

    /// The format the program's pipelines draw in.
    #[must_use]
    pub const fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// Shows `id` at `rect` this frame, with a new `surface` the first time.
    pub fn show(
        &mut self,
        id: OverlayId,
        rect: crate::frame::Rect,
        scale: f64,
        surface: Option<wgpu::Surface<'static>>,
    ) {
        (self.render)(OverlayShow {
            id,
            rect,
            scale,
            surface,
        });
    }
}

impl std::fmt::Debug for OverlayHost<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OverlayHost")
            .field("format", &self.format)
            .finish_non_exhaustive()
    }
}

impl PlatformViewId {
    /// Namespace for the textures of platform views, distinct from native views.
    #[cfg(feature = "platform-textures")]
    #[must_use]
    pub fn texture_view_id(self) -> super::NativeViewId {
        super::NativeViewId::new((1_u64 << 63) | u64::from(self.index()))
    }

    /// The id `index` names.
    #[must_use]
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    /// The number as it is written in a change or a trace.
    #[must_use]
    pub const fn index(self) -> u32 {
        self.0
    }
}

/// A size in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhysicalSize {
    /// Across.
    pub width: u32,
    /// Down.
    pub height: u32,
}

impl PhysicalSize {
    /// A size of `width` by `height` physical pixels.
    #[must_use]
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// A logical size at `scale`, rounded to whole physical pixels.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn from_logical(width: f32, height: f32, scale: f64) -> Self {
        let scale = scale.max(f64::EPSILON);
        Self {
            width: (f64::from(width.max(0.0)) * scale).round() as u32,
            height: (f64::from(height.max(0.0)) * scale).round() as u32,
        }
    }
}

/// A rectangle in physical pixels, snapped to whole pixels (RFC-0069 §3).
///
/// Byard snaps its own quads at encode time; a platform view is snapped here,
/// with the same rounding, so the OS view and the box drawn around it never
/// disagree by a pixel.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PhysicalRect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Across.
    pub width: f32,
    /// Down.
    pub height: f32,
}

impl PhysicalRect {
    /// A rectangle at `(x, y)` of `width` by `height` physical pixels.
    #[must_use]
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// `rect` (logical pixels) at `scale`, each edge rounded to a whole
    /// physical pixel.
    ///
    /// Edges are rounded, not the origin and the size: two adjacent boxes
    /// share an edge exactly, where rounding both origins and both sizes
    /// leaves a gap or an overlap of one pixel between them.
    #[must_use]
    pub fn from_logical(rect: crate::frame::Rect, scale: f64) -> Self {
        let s = scale.max(f64::EPSILON);
        let x0 = (f64::from(rect.x) * s).round();
        let y0 = (f64::from(rect.y) * s).round();
        let x1 = (f64::from(rect.x + rect.width) * s).round();
        let y1 = (f64::from(rect.y + rect.height) * s).round();
        #[allow(clippy::cast_possible_truncation)]
        Self {
            x: x0 as f32,
            y: y0 as f32,
            width: (x1 - x0).max(0.0) as f32,
            height: (y1 - y0).max(0.0) as f32,
        }
    }

    /// The overlap of `self` and `other`, empty when they are disjoint.
    #[must_use]
    pub fn intersect(self, other: Self) -> Self {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.width).min(other.x + other.width);
        let y1 = (self.y + self.height).min(other.y + other.height);
        Self {
            x: x0,
            y: y0,
            width: (x1 - x0).max(0.0),
            height: (y1 - y0).max(0.0),
        }
    }

    /// Whether this has no area.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }
}

/// The shape a platform view is clipped to (RFC-0069 §3, §4).
///
/// A rectangle with per-corner radii: what a `ScrollView` or a `radius: 0`
/// container makes is exact on every platform; a rounded one is exact where
/// the host can set a corner radius (macOS, Windows) and approximated by the
/// rectangle elsewhere, which is the `PlatformViewApproximated` warning.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlatformClip {
    /// The clip rectangle, in the frame's logical pixels.
    pub rect: crate::frame::Rect,
    /// Per-corner radii `[tl, tr, br, bl]`, in physical pixels.
    pub radii: [f32; 4],
}

impl PlatformClip {
    /// A square-cornered clip.
    #[must_use]
    pub const fn rectangular(rect: crate::frame::Rect) -> Self {
        Self {
            rect,
            radii: [0.0; 4],
        }
    }

    /// Whether any corner is rounded.
    #[must_use]
    pub fn is_rounded(&self) -> bool {
        self.radii.iter().any(|r| *r > 0.0)
    }
}

/// How a platform view is presented for a given frame (RFC-0075 §4, Q2).
#[cfg(feature = "platform-textures")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlatformPresentation {
    /// Attached to the platform view's `wl_subsurface` on Wayland so the
    /// compositor displays it with zero copies and without waking Byard.
    #[default]
    Subsurface,
    /// Imported as an external texture into Byard's GPU frame (on X11, or
    /// when non-overlay content, transforms, or shaped clips cover it).
    ExternalTexture,
}

/// Inputs to [`choose_presenter`] for a single platform view frame.
#[cfg(feature = "platform-textures")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent compositing constraints"
)]
pub struct PresenterConditions {
    /// Whether the window host supports zero-copy dmabuf subsurface presentation.
    pub host_supports_subsurface: bool,
    /// Whether any non-overlay Byard primitive overlaps the view's visible rect.
    pub covered_by_content: bool,
    /// Whether a paint transform (rotation or non-unit scale) applies to the view.
    pub has_transform: bool,
    /// Whether a rounded or path clip cuts the view.
    pub has_shaped_clip: bool,
    /// Whether partial opacity requires Byard GPU compositing because the
    /// compositor lacks `wp_alpha_modifier_v1`.
    pub needs_alpha_compositing: bool,
}

/// Chooses the per-view presenter for one frame (RFC-0075 §4, Q2).
///
/// Uses the Wayland subsurface when the host supports it and nothing requires
/// Byard to composite the page itself; otherwise selects external textures.
#[cfg(feature = "platform-textures")]
#[must_use]
pub const fn choose_presenter(conditions: PresenterConditions) -> PlatformPresentation {
    if conditions.host_supports_subsurface
        && !conditions.covered_by_content
        && !conditions.has_transform
        && !conditions.has_shaped_clip
        && !conditions.needs_alpha_compositing
    {
        PlatformPresentation::Subsurface
    } else {
        PlatformPresentation::ExternalTexture
    }
}

/// Where one platform view goes this frame (RFC-0069 §3).
///
/// Written by the layout/paint pass into the surface's frame for every
/// platform view that changed, and applied by the main thread in the
/// transaction that presents that frame. A frame with no platform view
/// carries an empty vector that is never allocated.
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    /// Which mounted view.
    pub view: PlatformViewId,
    /// Its rectangle in the surface, after scroll and layout motion, in the
    /// frame's logical pixels. The platform host scales it by the window's
    /// scale factor when it applies the placement, which is the only place
    /// that factor is current.
    pub rect: crate::frame::Rect,
    /// The intersection of every ancestor clip, when there is one.
    pub clip: Option<PlatformClip>,
    /// The product of ancestor opacities.
    pub opacity: f32,
    /// Whether the element is shown at all this frame.
    pub visible: bool,
    /// Which presentation path the main-thread host should use for this view.
    #[cfg(feature = "platform-textures")]
    pub presentation: PlatformPresentation,
}

impl Placement {
    /// A visible placement with no clip at full opacity.
    #[must_use]
    pub const fn new(view: PlatformViewId, rect: crate::frame::Rect) -> Self {
        Self {
            view,
            rect,
            clip: None,
            opacity: 1.0,
            visible: true,
            #[cfg(feature = "platform-textures")]
            presentation: PlatformPresentation::Subsurface,
        }
    }

    /// The part of the view's rectangle that is actually on screen: its rect
    /// cut by its clip.
    #[must_use]
    pub fn visible_rect(&self) -> crate::frame::Rect {
        match self.clip {
            Some(clip) => intersect(self.rect, clip.rect),
            None => self.rect,
        }
    }

    /// Whether anything of it is on screen.
    #[must_use]
    pub fn is_shown(&self) -> bool {
        let r = self.visible_rect();
        self.visible && r.width > 0.0 && r.height > 0.0 && self.opacity > 0.0
    }
}

/// The overlap of two logical rects, empty when they are disjoint.
fn intersect(a: crate::frame::Rect, b: crate::frame::Rect) -> crate::frame::Rect {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.width).min(b.x + b.width);
    let y1 = (a.y + a.height).min(b.y + b.height);
    crate::frame::Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

/// What kind of OS view Byard made for a platform view (RFC-0069 §2, §3).
///
/// The view is told, because a view that can only work as a child window needs
/// to know it got one, and because the one-frame-lag caveat of that path is
/// something an app should see in the type rather than discover on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostKind {
    /// A layer-backed view in the window's own compositor: an `NSView` above
    /// Byard's `CAMetalLayer` on macOS, a composition visual on Windows.
    /// Placement is exact and atomic with the present.
    Layer,
    /// A child window: an `HWND` on Windows, a child `Window` on X11.
    /// Placement is exact but may lag the frame by one, as RFC-0069 §3
    /// documents (X11 has no atomic commit).
    ChildWindow,
    /// A `wl_subsurface` on Wayland.
    Subsurface,
    /// A view composited by Byard from external GPU textures.
    #[cfg(feature = "platform-textures")]
    ExternalTexture,
}

/// A picture a platform view can hand to a headless run (RFC-0069 §11).
///
/// In `App::shot` there is no window, so no OS view can be made. A view that
/// can draw itself as pixels returns one of these from
/// [`PlatformView::snapshot`], and the shot draws it at the element's rect in
/// place of the placeholder. Pixels are tightly packed RGBA8 rows (four bytes
/// a pixel, width times height of them), the format the encoder uploads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Image {
    /// An image of `width` by `height` from tightly packed RGBA8 rows, or
    /// `None` when `rgba` is not exactly `4 * width * height` bytes.
    #[must_use]
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        let expected = usize::try_from(width)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?
            .checked_mul(4)?;
        (rgba.len() == expected).then_some(Self {
            width,
            height,
            rgba,
        })
    }

    /// An image of `width` by `height`, every pixel `color` (RGBA8).
    #[must_use]
    pub fn solid(width: u32, height: u32, color: [u8; 4]) -> Self {
        let len = usize::try_from(width)
            .unwrap_or(0)
            .saturating_mul(usize::try_from(height).unwrap_or(0))
            .saturating_mul(4);
        let mut rgba = Vec::with_capacity(len);
        for _ in 0..width.saturating_mul(height) {
            rgba.extend_from_slice(&color);
        }
        Self {
            width,
            height,
            rgba,
        }
    }

    /// Its width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Its height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Its pixels, tightly packed RGBA8 rows.
    #[must_use]
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// Its pixels, owned, for the encoder's upload path.
    #[must_use]
    pub fn into_rgba(self) -> Vec<u8> {
        self.rgba
    }
}

/// Why a platform view could not be made (RFC-0069 §2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlatformViewError {
    /// The platform has no way to host this kind of view, with what it
    /// would need.
    Unsupported(String),
    /// The OS refused, with what it said.
    Failed(String),
}

impl std::fmt::Display for PlatformViewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(what) => write!(f, "platform view unsupported: {what}"),
            Self::Failed(what) => write!(f, "platform view failed: {what}"),
        }
    }
}

impl std::error::Error for PlatformViewError {}

/// The OS view Byard made for a platform view to fill (RFC-0069 §2).
///
/// What it points at depends on [`HostKind`]: an `NSView` on macOS, an `HWND`
/// (or an `IDCompositionVisual`) on Windows, a `wl_surface` on Wayland and an
/// X11 `Window`. It is a borrowed raw pointer: valid for the call it is handed
/// to, never stored.
#[derive(Clone, Copy, Debug)]
pub struct HostParent {
    ptr: NonNull<std::ffi::c_void>,
    kind: HostKind,
}

impl HostParent {
    /// The host view at `ptr`, of `kind`.
    ///
    /// Safe to construct: making a raw pointer is not unsafe, using it as a
    /// platform object is, and that is the platform view's own code.
    #[must_use]
    pub const fn new(ptr: NonNull<std::ffi::c_void>, kind: HostKind) -> Self {
        Self { ptr, kind }
    }

    /// The raw pointer, to be cast to the platform's type inside the
    /// platform view's own `unsafe` block. Texture hosts carry a sentinel
    /// pointer and publish buffers through [`Host::emitter`].
    #[must_use]
    pub const fn as_ptr(self) -> NonNull<std::ffi::c_void> {
        self.ptr
    }

    /// What kind of host this is.
    #[must_use]
    pub const fn kind(self) -> HostKind {
        self.kind
    }
}

/// Which end of a platform view focus entered from (RFC-0069 §7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusFrom {
    /// Tab reached it: the OS view's first control takes focus.
    #[default]
    Start,
    /// Shift+Tab reached it: the last one does.
    End,
}

/// Which way focus moves when a platform view lets Tab go (RFC-0069 §7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusDirection {
    /// Tab went past the last control: focus moves to the next stop.
    Forward,
    /// Shift+Tab went past the first: focus moves to the previous stop.
    Backward,
}

/// A `Send` handle that raises a platform view's events (RFC-0069 §2).
///
/// The view keeps one, or gives it to the engine inside it: an event it raises
/// enters the logic thread's input queue as
/// [`EventKind::PlatformEvent`](crate::platform::EventKind::PlatformEvent), in
/// the same tick order as a tap, so a `title(t) => …` handler runs where the
/// language expects it.
#[derive(Clone, Debug)]
pub struct PlatformEmitter {
    view: PlatformViewId,
    surface: crate::SurfaceId,
    input: crate::relay::InputSender,
    #[cfg(feature = "platform-textures")]
    texture: Option<super::PlatformTexture>,
}

impl PlatformEmitter {
    /// An emitter for `view`, drawn in `surface`, that pushes into `input`.
    #[must_use]
    pub fn new(
        view: PlatformViewId,
        surface: crate::SurfaceId,
        input: crate::relay::InputSender,
    ) -> Self {
        Self {
            view,
            surface,
            input,
            #[cfg(feature = "platform-textures")]
            texture: None,
        }
    }

    /// Attaches the texture presenter for a view that draws into Byard.
    #[cfg(feature = "platform-textures")]
    #[must_use]
    pub fn with_texture(mut self, texture: Option<super::PlatformTexture>) -> Self {
        self.texture = texture;
        self
    }

    /// The presenter for an external texture view, if this view has one.
    #[cfg(feature = "platform-textures")]
    #[must_use]
    pub const fn texture(&self) -> Option<&super::PlatformTexture> {
        self.texture.as_ref()
    }

    /// The surface the view is placed in, which its events belong to.
    #[must_use]
    pub const fn surface(&self) -> crate::SurfaceId {
        self.surface
    }

    /// Which view this raises events for.
    #[must_use]
    pub const fn view(&self) -> PlatformViewId {
        self.view
    }

    /// Raises `event` with `value` on the view.
    pub fn emit(&self, event: &str, value: HostValue) {
        self.input.send(crate::platform::InputEvent {
            surface: self.surface,
            kind: crate::platform::EventKind::PlatformEvent,
            payload: Some(crate::platform::InputPayload::Platform {
                view: self.view,
                event: event.to_string(),
                value,
            }),
            time_ms: 0,
            ..crate::platform::InputEvent::default()
        });
    }

    /// Tells Byard the OS view gained (`true`) or lost (`false`) keyboard
    /// focus, as a click on it or away from it does (RFC-0069 §7).
    pub fn focus(&self, focused: bool) {
        self.focus_event(if focused {
            crate::platform::PlatformFocusChange::Gained
        } else {
            crate::platform::PlatformFocusChange::Lost
        });
    }

    /// Tells Byard that the OS view let Tab go past its end (RFC-0069 §7):
    /// focus moves to the next or previous stop.
    pub fn focus_left(&self, direction: FocusDirection) {
        self.focus_event(match direction {
            FocusDirection::Forward => crate::platform::PlatformFocusChange::LeftForward,
            FocusDirection::Backward => crate::platform::PlatformFocusChange::LeftBackward,
        });
    }

    fn focus_event(&self, change: crate::platform::PlatformFocusChange) {
        self.input.send(crate::platform::InputEvent::new(
            self.surface,
            crate::platform::EventKind::PlatformFocus,
            (0.0, 0.0),
            (0.0, 0.0),
            Some(crate::platform::InputPayload::PlatformFocus {
                view: self.view,
                change,
            }),
            0,
            crate::platform::KeyModifiers::default(),
        ));
    }

    /// Offers a key the OS view did not handle back to Byard (RFC-0069 §7),
    /// so a shortcut or the focused element sees it as any key.
    pub fn key(
        &self,
        pressed: bool,
        key: &str,
        mods: crate::platform::KeyModifiers,
        physical: crate::platform::PhysicalKey,
        repeat: bool,
    ) {
        let mut event = crate::platform::InputEvent::new(
            self.surface,
            if pressed {
                crate::platform::EventKind::KeyDown
            } else {
                crate::platform::EventKind::KeyUp
            },
            (0.0, 0.0),
            (0.0, 0.0),
            Some(crate::platform::InputPayload::Key(key.to_string())),
            0,
            mods,
        );
        event.physical = physical;
        event.repeat = repeat;
        self.input.send(event);
    }
}

/// What a platform view is handed each time Byard calls it (RFC-0069 §2).
///
/// Everything borrows from the call: the parent view is valid only while the
/// method runs, and the window context only for the call that made it.
pub struct Host<'a> {
    parent: HostParent,
    window: WindowContext<'a>,
    size: PhysicalSize,
    emitter: PlatformEmitter,
    wake: Wake,
    focus_left: Option<FocusDirection>,
    #[cfg(all(target_os = "linux", feature = "external-textures"))]
    subsurface: Option<super::PlatformSubsurface>,
}

impl<'a> Host<'a> {
    /// A host filling `parent` in `window`, currently `size` physical pixels.
    #[must_use]
    pub fn new(
        parent: HostParent,
        window: WindowContext<'a>,
        size: PhysicalSize,
        emitter: PlatformEmitter,
        wake: Wake,
    ) -> Self {
        Self {
            parent,
            window,
            size,
            emitter,
            wake,
            focus_left: None,
            #[cfg(all(target_os = "linux", feature = "external-textures"))]
            subsurface: None,
        }
    }

    /// Attaches the Wayland subsurface presenter for zero-copy dmabuf commits.
    #[cfg(all(target_os = "linux", feature = "external-textures"))]
    #[must_use]
    pub fn with_subsurface(mut self, subsurface: Option<super::PlatformSubsurface>) -> Self {
        self.subsurface = subsurface;
        self
    }

    /// The Wayland subsurface presenter for this view, when hosted on Wayland
    /// with dmabuf support.
    #[cfg(all(target_os = "linux", feature = "external-textures"))]
    #[must_use]
    pub const fn subsurface(&self) -> Option<&super::PlatformSubsurface> {
        self.subsurface.as_ref()
    }

    /// The OS view Byard made for this platform view, to attach the real one
    /// to and fill.
    #[must_use]
    pub const fn parent(&self) -> HostParent {
        self.parent
    }

    /// The window it is in, for a library that wants the native handle.
    #[must_use]
    pub const fn window(&self) -> &WindowContext<'a> {
        &self.window
    }

    /// The host's size in physical pixels.
    #[must_use]
    pub const fn size(&self) -> PhysicalSize {
        self.size
    }

    /// The window's scale factor.
    #[must_use]
    pub fn scale(&self) -> f64 {
        self.window.scale_factor()
    }

    /// The handle to raise this view's events with, from any thread.
    #[must_use]
    pub fn emitter(&self) -> PlatformEmitter {
        self.emitter.clone()
    }

    /// Asks for another frame, or for this view to render again (RFC-0070 §3).
    #[must_use]
    pub fn wake(&self) -> Wake {
        self.wake.clone()
    }

    /// Reports that the OS view let Tab go past its end (RFC-0069 §7): Byard
    /// moves focus to the next (`Forward`) or previous (`Backward`) stop.
    pub fn focus_left(&mut self, direction: FocusDirection) {
        self.focus_left = Some(direction);
    }

    /// The focus departure reported during this call, taken by the engine.
    #[must_use]
    pub fn take_focus_left(&mut self) -> Option<FocusDirection> {
        self.focus_left.take()
    }
}

/// Applies a frame's platform work and presents it.
///
/// The engine calls it instead of presenting itself when the frame carries
/// placements or there are queued changes, so the placement and the present
/// are one platform transaction (RFC-0069 §3): `CATransaction` on macOS, a
/// `DirectComposition` commit on Windows, a synchronised subsurface commit on
/// Wayland. A host with no platform view leaves it unset and presents exactly
/// as before.
pub trait PlatformPresenter {
    /// Applies `changes` and `placements` for `surface`, shows each of
    /// `overlays` through `host` (which renders and presents it), calls
    /// `present`, then commits the transaction.
    ///
    /// Runs on the main thread, where the platform's window objects live.
    fn present(
        &mut self,
        surface: crate::SurfaceId,
        changes: &[PlatformViewChange],
        placements: &[Placement],
        overlays: &[PromotedOverlay],
        host: Option<&mut OverlayHost<'_>>,
        present: &mut dyn FnMut(),
    );

    /// Forwards a system memory-pressure notification to every live platform view
    /// (RFC-0072 §4, RFC-0075 §6).
    fn on_memory_pressure(&mut self, level: crate::MemoryPressure) {
        let _ = level;
    }
}

/// The GPU bytes the promoted-overlay child surfaces hold (RFC-0072 §1).
///
/// A promoted overlay costs one swapchain and one persistent target for as
/// long as it is open above a platform view, and nothing after it closes. The
/// engine keeps one of these so the cost is a number a test can read rather
/// than a claim: every surface is added when its target is made and removed
/// when it is dropped.
#[derive(Debug, Default)]
pub struct OverlayMemory {
    live: std::collections::BTreeMap<OverlayId, u64>,
}

impl OverlayMemory {
    /// An empty ledger.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The bytes a swapchain of `size` costs, estimated from the surface
    /// configuration the way RFC-0072 §1 estimates every swapchain: width
    /// times height times four bytes, for the frames in flight.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn swapchain_bytes(size: PhysicalSize) -> u64 {
        const FRAMES_IN_FLIGHT: u64 = 2;
        u64::from(size.width) * u64::from(size.height) * 4 * FRAMES_IN_FLIGHT
    }

    /// Records that `id` holds `bytes`.
    pub fn add(&mut self, id: OverlayId, bytes: u64) {
        self.live.insert(id, bytes);
    }

    /// Releases `id`, returning what it held.
    pub fn remove(&mut self, id: OverlayId) -> u64 {
        self.live.remove(&id).unwrap_or(0)
    }

    /// The bytes held now, across every open promoted overlay.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.live.values().sum()
    }

    /// How many promoted overlays hold a surface.
    #[must_use]
    pub fn len(&self) -> usize {
        self.live.len()
    }

    /// Whether no promoted overlay holds a surface.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }
}

/// The Rust half of an OS view Byard places (RFC-0069 §2).
///
/// It is not `Send`: every method runs on the main thread. It shares
/// [`NativeProps`] with a native view, so `#[prop]`, `#[event]` and
/// `#[command]` mean the same thing on both.
pub trait PlatformView: NativeProps + 'static {
    /// The host view exists: attach the OS view to it and fill it.
    ///
    /// # Errors
    ///
    /// When the OS view cannot be made on this platform, or the platform
    /// refused; the message is what the developer is told.
    fn create(&mut self, host: &mut Host<'_>) -> Result<(), PlatformViewError>;

    /// Whether this type uses an external texture in place of an OS child.
    #[cfg(feature = "platform-textures")]
    #[must_use]
    fn uses_external_texture() -> bool
    where
        Self: Sized,
    {
        false
    }

    /// The host changed size, in physical pixels.
    fn resized(&mut self, size: PhysicalSize, host: &mut Host<'_>) {
        let _ = (size, host);
    }

    /// A declared prop was set to a new value.
    fn prop_changed(&mut self, name: &str, host: &mut Host<'_>) {
        let _ = (name, host);
    }

    /// The element was shown or hidden (a `when` branch, a `NavStack` screen
    /// underneath, a hidden surface, a scrolled-out view).
    ///
    /// A hidden view keeps its OS view: a web page would lose its scroll, its
    /// form and its process if it were destroyed on every navigation. It is
    /// told so it can throttle itself, and RFC-0072 gives it the memory
    /// pressure signal to free more.
    fn visibility(&mut self, visible: bool, host: &mut Host<'_>) {
        let _ = (visible, host);
    }

    /// Focus entered (`true`) or left (`false`) the view (RFC-0069 §7).
    ///
    /// Returns whether the view took it: `true` when it moved focus into its
    /// OS view, `false` when it has nothing focusable and Byard should move on.
    fn focus(&mut self, from: FocusFrom, host: &mut Host<'_>) -> bool {
        let _ = (from, host);
        false
    }

    /// Byard's focus left the view (RFC-0069 §7). An OS view loses first
    /// responder without being told; a view that draws into Byard and takes
    /// its keys from it, such as a web page, is told here so its own focus
    /// (a caret, a focused field) goes too.
    fn blur(&mut self, host: &mut Host<'_>) {
        let _ = host;
    }

    /// A command from the program reached the view (RFC-0070 §4).
    fn command(&mut self, name: &str, args: &HostValue, host: &mut Host<'_>) {
        let _ = (name, args, host);
    }

    /// An event Byard routed to the view (RFC-0069 §5, RFC-0075 §4).
    ///
    /// A view whose pixels are on Byard's surfaces, a texture or a subsurface
    /// of Byard's connection, has no input of its own: the OS gives every
    /// event over it to Byard. Byard hit-tests as usual, overlays first, and
    /// gives the view what lands on it: a pointer event with `pos` in the
    /// view's own logical pixels, the moves and release of a press that began
    /// on it wherever they are, and, while its element has focus, the keys no
    /// shortcut took. An OS view that gets its input from the OS never sees
    /// one, and the default ignores it.
    fn input(&mut self, event: &crate::platform::InputEvent, host: &mut Host<'_>) {
        let _ = (event, host);
    }

    /// The commands this view exposes to `byld` (RFC-0070 §4), empty for a
    /// view that has none.
    ///
    /// `#[byard::commands]` on the `impl PlatformView` block writes this from
    /// the methods marked `#[command]`, and the catalog the compiler checks a
    /// call against is read from here when the view is registered.
    #[must_use]
    fn commands() -> &'static [super::registry::NativeCommand]
    where
        Self: Sized,
    {
        &[]
    }

    /// What this view says about its OS accessibility tree, or `None` for
    /// nothing of its own (RFC-0069 §8). The OS view keeps its own tree; this
    /// only adds a role or a name Byard can place.
    fn accessibility(&self, host: &Host<'_>) -> Option<NativeAccessible> {
        let _ = host;
        None
    }

    /// An assistive technology asked this view's OS accessibility tree to act
    /// (RFC-0069 §8). Most views leave it to the OS view and say nothing.
    fn on_access_action(&mut self, action: AccessAction, host: &mut Host<'_>) {
        let _ = (action, host);
    }

    /// A picture to draw in this view's place when no OS view can be made,
    /// which is every headless run (RFC-0069 §11).
    ///
    /// The default is `None`, which draws the placeholder panel instead. A
    /// view that can render a fixture, a last frame, or static content returns
    /// one so `App::shot` shows something meaningful where the view would be.
    fn snapshot(&self) -> Option<Image> {
        None
    }

    /// The element unmounted: release the OS view.
    fn destroy(&mut self, host: &mut Host<'_>) {
        let _ = host;
    }

    /// System memory pressure reached `level` (RFC-0072 §4, RFC-0075 §6).
    fn on_memory_pressure(&mut self, level: crate::MemoryPressure, host: &mut Host<'_>) {
        let _ = (level, host);
    }
}

/// Everything the compiler needs to treat a platform view as an element
/// (RFC-0069 §2, §Q8).
#[derive(Clone, Copy, Debug)]
pub struct PlatformViewInfo {
    /// The element name written in `byld`.
    pub name: &'static str,
    /// The props it accepts.
    pub props: &'static [NativeProp],
    /// The events it can raise.
    pub events: &'static [&'static str],
    /// The commands it exposes, empty for a view that has none.
    pub commands: &'static [super::registry::NativeCommand],
}

/// A platform view that can be registered: it knows its catalog entry and how
/// to make one of itself.
///
/// Generated by `#[byard::platform_view]`.
pub trait PlatformViewMeta: PlatformView {
    /// This view's catalog entry.
    const INFO: PlatformViewInfo;

    /// Makes a fresh instance, called once per element that declares it.
    fn create() -> Box<dyn PlatformView>;
}

/// One registered platform view: its catalog entry and its factory.
struct Entry {
    info: PlatformViewInfo,
    factory: fn() -> Box<dyn PlatformView>,
    #[cfg(feature = "platform-textures")]
    texture: bool,
}

/// The registered platform views, in registration order.
static REGISTRY: RwLock<Vec<Entry>> = RwLock::new(Vec::new());

/// Registers `V` so `byld` can name it (RFC-0069 §2).
///
/// The first registration of a name wins and this returns `false` for a
/// second one, as [`registry::register`](super::registry::register) does: which
/// view appears must not depend on link order.
pub fn register<V: PlatformViewMeta>() -> bool {
    let Ok(mut registry) = REGISTRY.write() else {
        return false;
    };
    if registry.iter().any(|e| e.info.name == V::INFO.name) {
        return false;
    }
    let mut info = V::INFO;
    let commands = <V as PlatformView>::commands();
    if !commands.is_empty() {
        info.commands = commands;
    }
    registry.push(Entry {
        info,
        factory: <V as PlatformViewMeta>::create,
        #[cfg(feature = "platform-textures")]
        texture: V::uses_external_texture(),
    });
    true
}

/// A platform view that stands in for one whose Rust is not linked into this
/// program, so `byard check` and the editor can still read the declaration
/// from `byard.toml` (RFC-0069 §2, §Q8).
struct StandIn;

impl NativeProps for StandIn {}

impl PlatformView for StandIn {
    fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
        Ok(())
    }
}

/// Declares a platform view by name, properties, events and commands for a
/// tool that cannot link the Rust implementing it (RFC-0069 §Q8, RFC-0070
/// §4): `byard check`, `byard dev` and the editor read `[platform_views]` from
/// the manifest.
///
/// A name already registered is left alone and this returns `false`.
pub fn declare(
    name: &str,
    props: &[crate::render::registry::DeclaredProp],
    events: &[String],
    commands: &[crate::render::registry::DeclaredCommand],
) -> bool {
    let Ok(mut registry) = REGISTRY.write() else {
        return false;
    };
    if registry.iter().any(|e| e.info.name == name) {
        return false;
    }
    let props: Vec<NativeProp> = props
        .iter()
        .map(|p| NativeProp {
            name: Box::leak(p.name.clone().into_boxed_str()),
            ty: p.ty,
            layout: p.layout,
        })
        .collect();
    let events: Vec<&'static str> = events
        .iter()
        .map(|event| &*Box::leak(event.clone().into_boxed_str()))
        .collect();
    let commands: Vec<super::registry::NativeCommand> = commands
        .iter()
        .map(|c| super::registry::NativeCommand {
            name: Box::leak(c.name.clone().into_boxed_str()),
            args: Box::leak(c.args.clone().into_boxed_slice()),
            returns: c.returns,
        })
        .collect();
    registry.push(Entry {
        info: PlatformViewInfo {
            name: Box::leak(name.to_string().into_boxed_str()),
            props: Box::leak(props.into_boxed_slice()),
            events: Box::leak(events.into_boxed_slice()),
            commands: Box::leak(commands.into_boxed_slice()),
        },
        factory: || Box::new(StandIn),
        #[cfg(feature = "platform-textures")]
        texture: false,
    });
    true
}

/// The catalog entry registered under `name`, if any.
#[must_use]
pub fn info(name: &str) -> Option<PlatformViewInfo> {
    let registry = REGISTRY.read().ok()?;
    registry
        .iter()
        .find(|e| e.info.name == name)
        .map(|e| e.info)
}

/// Whether the registered view supplies textures to Byard instead of an OS child.
#[cfg(feature = "platform-textures")]
#[must_use]
pub fn uses_external_texture(name: &str) -> bool {
    REGISTRY.read().is_ok_and(|registry| {
        registry
            .iter()
            .any(|entry| entry.info.name == name && entry.texture)
    })
}

/// Every registered platform view's name, in registration order.
#[must_use]
pub fn names() -> Vec<&'static str> {
    REGISTRY
        .read()
        .map(|r| r.iter().map(|e| e.info.name).collect())
        .unwrap_or_default()
}

/// Makes an instance of the view registered under `name`.
#[must_use]
pub fn create(name: &str) -> Option<Box<dyn PlatformView>> {
    let registry = REGISTRY.read().ok()?;
    let factory = registry.iter().find(|e| e.info.name == name)?.factory;
    Some(factory())
}

/// One thing the logic thread asks the main thread to do to a platform view
/// (RFC-0069 §2).
///
/// Queued on the relay in order, never carried by a frame: a change must not be
/// lost when frames are skipped between two renders, while a placement is
/// state and may be.
#[derive(Clone, Debug)]
pub enum PlatformViewChange {
    /// The element mounted: make the OS view and call its `create`.
    Create {
        /// Which view.
        view: PlatformViewId,
        /// The registered element name, to make the Rust type.
        name: String,
        /// The surface whose window it is placed in.
        surface: crate::SurfaceId,
        /// A wake handle for the view's own worker code (RFC-0070 §3).
        wake: Wake,
        /// The handle it raises events with.
        emitter: PlatformEmitter,
    },
    /// A declared prop reached a new value.
    Props {
        /// Which view.
        view: PlatformViewId,
        /// The prop's name.
        name: String,
        /// Its value this tick.
        value: HostValue,
    },
    /// Byard's focus entered the view (RFC-0069 §7): give the OS view focus,
    /// from the end `from` names.
    Focus {
        /// Which view.
        view: PlatformViewId,
        /// Which end focus entered from.
        from: FocusFrom,
    },
    /// Byard's focus left the view (RFC-0069 §7): take first responder back,
    /// which is also what commits or cancels the OS view's composition.
    Blur {
        /// Which view.
        view: PlatformViewId,
    },
    /// An event over the view, or a key while it has focus, for its
    /// [`PlatformView::input`] (RFC-0075 §4). Positions are in the view's own
    /// logical pixels.
    Input {
        /// Which view.
        view: PlatformViewId,
        /// The event, boxed: it is much larger than the other changes.
        event: Box<crate::platform::InputEvent>,
    },
    /// The program sent a command to the view (RFC-0070 §4).
    Command {
        /// Which view.
        view: PlatformViewId,
        /// The command's name.
        name: String,
        /// Its arguments.
        args: HostValue,
    },
    /// The element unmounted: call `destroy` and release the OS view.
    Destroy {
        /// Which view.
        view: PlatformViewId,
    },
}

impl PlatformViewChange {
    /// Which view this is about.
    #[must_use]
    pub fn view(&self) -> PlatformViewId {
        match self {
            Self::Create { view, .. }
            | Self::Props { view, .. }
            | Self::Focus { view, .. }
            | Self::Blur { view }
            | Self::Command { view, .. }
            | Self::Input { view, .. }
            | Self::Destroy { view } => *view,
        }
    }
}

/// The parts of a platform view's event payload, as the language reads them.
#[must_use]
pub fn event_parts(
    payload: &crate::platform::InputPayload,
) -> Option<(PlatformViewId, &str, &HostValue)> {
    match payload {
        crate::platform::InputPayload::Platform { view, event, value } => {
            Some((*view, event.as_str(), value))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::registry::{DeclaredProp, NativePropType};
    use std::ptr::NonNull;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> crate::frame::Rect {
        crate::frame::Rect::new(x, y, w, h)
    }

    #[test]
    fn a_logical_rect_is_snapped_by_its_edges_at_the_scale() {
        // 10.3 -> 10 at 1x, 10.6 -> 11: the same round the encoder does.
        let r = PhysicalRect::from_logical(rect(10.3, 20.6, 100.2, 50.4), 1.0);
        assert_eq!(r, PhysicalRect::new(10.0, 21.0, 101.0, 50.0));
        // At 2x every edge doubles before rounding: 20.6 -> 21 and 71.0 -> 71,
        // so the height is 101, not twice the 1x height: the edges are what
        // round, not the size.
        let r = PhysicalRect::from_logical(rect(10.3, 20.6, 100.2, 50.4), 2.0);
        assert_eq!(r, PhysicalRect::new(21.0, 41.0, 200.0, 101.0));
    }

    #[test]
    fn adjacent_rects_share_their_edge_exactly() {
        let a = PhysicalRect::from_logical(rect(0.0, 0.0, 10.3, 10.0), 1.5);
        let b = PhysicalRect::from_logical(rect(10.3, 0.0, 10.0, 10.0), 1.5);
        assert_eq!(
            a.x + a.width,
            b.x,
            "no gap and no overlap between neighbours"
        );
    }

    #[test]
    fn a_clip_is_the_intersection_of_what_it_cuts() {
        let a = PhysicalRect::new(0.0, 0.0, 100.0, 100.0);
        let b = PhysicalRect::new(50.0, 20.0, 100.0, 100.0);
        assert_eq!(a.intersect(b), PhysicalRect::new(50.0, 20.0, 50.0, 80.0));
        let apart = PhysicalRect::new(200.0, 0.0, 10.0, 10.0);
        assert!(a.intersect(apart).is_empty());
        assert!(!a.is_empty());
    }

    #[test]
    fn a_placement_is_shown_only_when_it_is_visible_unclipped_and_opaque() {
        let id = PlatformViewId::new(3);
        let mut p = Placement::new(id, crate::frame::Rect::new(0.0, 0.0, 10.0, 10.0));
        assert!(p.is_shown());
        assert_eq!(p.visible_rect(), p.rect);

        p.clip = Some(PlatformClip::rectangular(crate::frame::Rect::new(
            5.0, 0.0, 10.0, 10.0,
        )));
        assert_eq!(
            p.visible_rect(),
            crate::frame::Rect::new(5.0, 0.0, 5.0, 10.0)
        );
        assert!(p.is_shown());

        p.clip = Some(PlatformClip::rectangular(crate::frame::Rect::new(
            50.0, 0.0, 10.0, 10.0,
        )));
        assert!(!p.is_shown(), "clipped away is not shown");

        p.clip = None;
        p.visible = false;
        assert!(!p.is_shown(), "a hidden view is not shown even with a rect");

        p.visible = true;
        p.opacity = 0.0;
        assert!(!p.is_shown(), "fully transparent is not shown");
    }

    #[derive(Default)]
    struct Stub {
        created: u32,
        destroyed: u32,
        resized: Vec<(u32, u32)>,
        visible: Vec<bool>,
    }

    impl NativeProps for Stub {}

    impl PlatformView for Stub {
        fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
            self.created += 1;
            Ok(())
        }

        fn resized(&mut self, size: PhysicalSize, _host: &mut Host<'_>) {
            self.resized.push((size.width, size.height));
        }

        fn visibility(&mut self, visible: bool, _host: &mut Host<'_>) {
            self.visible.push(visible);
        }

        fn destroy(&mut self, _host: &mut Host<'_>) {
            self.destroyed += 1;
        }
    }

    struct Window;

    impl raw_window_handle::HasWindowHandle for Window {
        fn window_handle(
            &self,
        ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
            Err(raw_window_handle::HandleError::NotSupported)
        }
    }

    impl raw_window_handle::HasDisplayHandle for Window {
        fn display_handle(
            &self,
        ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
            Err(raw_window_handle::HandleError::NotSupported)
        }
    }

    fn host(window: WindowContext<'_>, emitter: PlatformEmitter, wake: Wake) -> Host<'_> {
        Host::new(
            HostParent::new(NonNull::dangling(), HostKind::Layer),
            window,
            PhysicalSize::new(40, 30),
            emitter,
            wake,
        )
    }

    #[test]
    fn a_platform_view_is_created_resized_hidden_and_destroyed() {
        let window = Window;
        let context = WindowContext::new(&window, crate::SurfaceId::MAIN, 2.0);
        let hub = std::sync::Arc::new(crate::relay::WakeHub::standalone());
        let slot = std::sync::Arc::new(crate::relay::WakeSlot::new());
        let wake = hub.wake_for(&slot);
        let (tx, rx) = crossbeam_channel::unbounded();
        let emitter = PlatformEmitter::new(
            PlatformViewId::new(1),
            crate::SurfaceId::MAIN,
            crate::relay::InputSender::new(tx),
        );
        let mut view = Stub::default();
        let mut h = host(context, emitter, wake);
        view.create(&mut h).unwrap();
        view.resized(PhysicalSize::new(40, 30), &mut h);
        view.visibility(false, &mut h);
        view.destroy(&mut h);
        assert_eq!(view.created, 1);
        assert_eq!(view.resized, [(40, 30)]);
        assert_eq!(view.visible, [false]);
        assert_eq!(view.destroyed, 1);
        // Nothing was emitted, so the queue is empty.
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn an_event_from_a_view_carries_its_id_name_and_value() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let id = PlatformViewId::new(7);
        let emitter = PlatformEmitter::new(
            id,
            crate::SurfaceId::MAIN,
            crate::relay::InputSender::new(tx),
        );
        emitter.emit("title", HostValue::Str("Docs".into()));
        let event = rx.try_recv().unwrap();
        assert_eq!(event.kind, crate::platform::EventKind::PlatformEvent);
        assert!(!event.kind.is_positional());
        let (view, name, value) = event_parts(event.payload.as_ref().unwrap()).unwrap();
        assert_eq!(view, id);
        assert_eq!(name, "title");
        assert_eq!(value, &HostValue::Str("Docs".into()));
    }

    #[test]
    fn focus_and_keys_from_a_view_come_back_as_input_for_byard() {
        use crate::platform::{
            EventKind, InputPayload, KeyModifiers, PhysicalKey, PlatformFocusChange,
        };

        let (tx, rx) = crossbeam_channel::unbounded();
        let id = PlatformViewId::new(3);
        let emitter = PlatformEmitter::new(
            id,
            crate::SurfaceId::MAIN,
            crate::relay::InputSender::new(tx),
        );
        emitter.focus(true);
        emitter.focus(false);
        emitter.focus_left(FocusDirection::Forward);
        emitter.focus_left(FocusDirection::Backward);
        let focus: Vec<PlatformFocusChange> = rx
            .try_iter()
            .map(|e| {
                assert_eq!(e.kind, EventKind::PlatformFocus);
                match e.payload {
                    Some(InputPayload::PlatformFocus { view, change }) => {
                        assert_eq!(view, id);
                        change
                    }
                    other => panic!("not a focus change: {other:?}"),
                }
            })
            .collect();
        assert_eq!(
            focus,
            [
                PlatformFocusChange::Gained,
                PlatformFocusChange::Lost,
                PlatformFocusChange::LeftForward,
                PlatformFocusChange::LeftBackward,
            ]
        );

        // A key the OS view did not handle is offered back with everything a
        // key event carries, so a shortcut sees it as any other key.
        let mods = KeyModifiers {
            meta: true,
            ..KeyModifiers::default()
        };
        emitter.key(true, "l", mods, PhysicalKey::Named("KeyL"), false);
        let key = rx.try_recv().unwrap();
        assert_eq!(key.kind, EventKind::KeyDown);
        assert_eq!(key.mods, mods);
        assert_eq!(key.physical, PhysicalKey::Named("KeyL"));
        assert_eq!(key.payload, Some(InputPayload::Key("l".into())));
    }

    #[test]
    fn a_focus_departure_is_reported_once() {
        let window = Window;
        let context = WindowContext::new(&window, crate::SurfaceId::MAIN, 1.0);
        let hub = std::sync::Arc::new(crate::relay::WakeHub::standalone());
        let slot = std::sync::Arc::new(crate::relay::WakeSlot::new());
        let (tx, _rx) = crossbeam_channel::unbounded();
        let emitter = PlatformEmitter::new(
            PlatformViewId::new(1),
            crate::SurfaceId::MAIN,
            crate::relay::InputSender::new(tx),
        );
        let mut h = host(context, emitter, hub.wake_for(&slot));
        assert_eq!(h.take_focus_left(), None);
        h.focus_left(FocusDirection::Backward);
        assert_eq!(h.take_focus_left(), Some(FocusDirection::Backward));
        assert_eq!(h.take_focus_left(), None);
    }

    #[test]
    fn a_registered_view_is_found_and_a_second_one_under_its_name_is_refused() {
        struct Registered;
        impl NativeProps for Registered {}
        impl PlatformView for Registered {
            fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
                Ok(())
            }

            fn commands() -> &'static [crate::render::registry::NativeCommand]
            where
                Self: Sized,
            {
                &[crate::render::registry::NativeCommand {
                    name: "reload",
                    args: &[NativePropType::Bool],
                    returns: None,
                }]
            }
        }
        impl PlatformViewMeta for Registered {
            const INFO: PlatformViewInfo = PlatformViewInfo {
                name: "PlatformRegisteredProbe",
                props: &[NativeProp {
                    name: "value",
                    ty: NativePropType::Float,
                    layout: false,
                }],
                events: &["changed"],
                commands: &[],
            };
            fn create() -> Box<dyn PlatformView> {
                Box::new(Self)
            }
        }
        assert!(register::<Registered>());
        assert!(!register::<Registered>(), "one name, one view");
        let info = info("PlatformRegisteredProbe").unwrap();
        assert_eq!(info.props[0].name, "value");
        assert_eq!(info.events, ["changed"]);
        assert_eq!(info.commands.len(), 1);
        assert_eq!(info.commands[0].name, "reload");
        assert_eq!(info.commands[0].args, &[NativePropType::Bool]);
        assert_eq!(info.commands[0].returns, None);
        assert!(names().contains(&"PlatformRegisteredProbe"));
        assert!(create("PlatformRegisteredProbe").is_some());
        assert!(create("NothingRegistered").is_none());
    }

    #[test]
    fn a_declared_view_stands_in_for_a_tool_that_cannot_link_its_rust() {
        use crate::render::registry::DeclaredCommand;
        let props = [DeclaredProp {
            name: "url".into(),
            ty: NativePropType::Str,
            layout: false,
        }];
        let events = ["title".to_string()];
        let commands = [DeclaredCommand {
            name: "find".into(),
            args: vec![NativePropType::Str],
            returns: None,
        }];
        assert!(declare("PlatformDeclaredProbe", &props, &events, &commands));
        assert!(!declare(
            "PlatformDeclaredProbe",
            &props,
            &events,
            &commands
        ));
        let info = info("PlatformDeclaredProbe").unwrap();
        assert_eq!(info.props[0].name, "url");
        assert_eq!(info.events, ["title"]);
        assert_eq!(info.commands.len(), 1);
        assert_eq!(info.commands[0].name, "find");
        assert_eq!(info.commands[0].args, &[NativePropType::Str]);
        assert_eq!(info.commands[0].returns, None);
        assert!(create("PlatformDeclaredProbe").is_some());
    }

    #[test]
    fn a_change_names_its_view_whatever_it_does() {
        let id = PlatformViewId::new(9);
        let changes = [
            PlatformViewChange::Destroy { view: id },
            PlatformViewChange::Focus {
                view: id,
                from: FocusFrom::Start,
            },
            PlatformViewChange::Blur { view: id },
            PlatformViewChange::Props {
                view: id,
                name: "url".into(),
                value: HostValue::Str("x".into()),
            },
        ];
        for change in &changes {
            assert_eq!(change.view(), id);
        }
    }

    #[test]
    fn a_child_surface_is_counted_while_open_and_released_when_it_closes() {
        // RFC-0072 §1: the swapchain estimate is the only GPU memory a promoted
        // overlay costs, and closing it returns the ledger to zero.
        let size = PhysicalSize::new(320, 200);
        let bytes = OverlayMemory::swapchain_bytes(size);
        assert_eq!(bytes, 320 * 200 * 4 * 2);
        let mut memory = OverlayMemory::new();
        assert!(memory.is_empty());
        assert_eq!(memory.bytes(), 0);
        memory.add(OverlayId::new(1), bytes);
        memory.add(OverlayId::new(2), bytes);
        assert_eq!(memory.len(), 2);
        assert_eq!(memory.bytes(), bytes * 2);
        assert_eq!(memory.remove(OverlayId::new(1)), bytes);
        assert_eq!(memory.remove(OverlayId::new(1)), 0, "released once");
        assert_eq!(memory.bytes(), bytes);
        memory.remove(OverlayId::new(2));
        assert!(memory.is_empty());
        assert_eq!(memory.bytes(), 0, "nothing is held after the last closes");
    }

    #[test]
    fn an_image_is_rgba_rows_of_exactly_its_size() {
        let solid = Image::solid(2, 2, [10, 20, 30, 255]);
        assert_eq!(solid.width(), 2);
        assert_eq!(solid.height(), 2);
        assert_eq!(solid.rgba().len(), 16);
        assert_eq!(&solid.rgba()[..4], &[10, 20, 30, 255]);
        assert!(Image::new(2, 2, vec![0; 16]).is_some());
        assert!(Image::new(2, 2, vec![0; 15]).is_none(), "short rows");
        assert!(Image::new(0, 0, Vec::new()).is_some(), "nothing is valid");
    }

    #[test]
    fn ids_and_sizes_compare_by_what_they_hold() {
        assert_eq!(PlatformViewId::new(1), PlatformViewId::new(1));
        assert_ne!(PlatformViewId::new(1), PlatformViewId::new(2));
        assert_eq!(PlatformViewId::new(1).index(), 1);
        assert_eq!(
            PhysicalSize::from_logical(10.5, 20.5, 2.0),
            PhysicalSize::new(21, 41)
        );
    }

    #[cfg(feature = "platform-textures")]
    #[test]
    fn choose_presenter_picks_subsurface_only_when_unobstructed_and_untransformed() {
        let base = PresenterConditions {
            host_supports_subsurface: true,
            covered_by_content: false,
            has_transform: false,
            has_shaped_clip: false,
            needs_alpha_compositing: false,
        };
        assert_eq!(choose_presenter(base), PlatformPresentation::Subsurface);
        assert_eq!(
            choose_presenter(PresenterConditions {
                host_supports_subsurface: false,
                ..base
            }),
            PlatformPresentation::ExternalTexture
        );
        assert_eq!(
            choose_presenter(PresenterConditions {
                covered_by_content: true,
                ..base
            }),
            PlatformPresentation::ExternalTexture
        );
        assert_eq!(
            choose_presenter(PresenterConditions {
                has_transform: true,
                ..base
            }),
            PlatformPresentation::ExternalTexture
        );
        assert_eq!(
            choose_presenter(PresenterConditions {
                has_shaped_clip: true,
                ..base
            }),
            PlatformPresentation::ExternalTexture
        );
        assert_eq!(
            choose_presenter(PresenterConditions {
                needs_alpha_compositing: true,
                ..base
            }),
            PlatformPresentation::ExternalTexture
        );
    }
}
