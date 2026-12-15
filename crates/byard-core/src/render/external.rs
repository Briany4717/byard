//! External GPU textures: zero-copy shared GPU memory imported into Byard
//! (RFC-0069 §10b).
//!
//! Available only when the `external-textures` feature is enabled. Apps that do
//! not enable it compile none of these types, handles, or backend interop
//! paths.
//!
//! When import is unavailable on the active backend (wrong backend, missing
//! Vulkan extension, or a software adapter), [`RenderCtx::import_texture`] and
//! [`RenderCtx::import`] return [`ImportError`] naming why; the documented
//! fallback is persistent textures ([`RenderCtx::texture`]).
//!
//! [`RenderCtx::import_texture`]: super::RenderCtx::import_texture
//! [`RenderCtx::import`]: super::RenderCtx::import
//! [`RenderCtx::texture`]: super::RenderCtx::texture

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::ctx::{TextureDesc, TextureFormat, TextureKey};

/// Monotonic generator for [`ExternalChain`] draw keys so they never collide
/// with view-chosen [`TextureKey`] values.
static NEXT_CHAIN_ID: AtomicU64 = AtomicU64::new(1);

const CHAIN_DRAW_BIT: u64 = 1 << 63;
const CHAIN_SLOT_BIT: u64 = 1 << 62;

/// Identifies one imported external buffer within a native view (RFC-0069
/// §10b).
///
/// Converts cleanly into [`TextureKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExternalKey(pub u64);

impl From<ExternalKey> for TextureKey {
    fn from(value: ExternalKey) -> Self {
        Self::new(value.0)
    }
}

impl From<TextureKey> for ExternalKey {
    fn from(value: TextureKey) -> Self {
        Self(value.raw())
    }
}

/// Common DRM fourcc pixel format constants for Linux `dmabuf` imports.
pub mod drm_fourcc {
    const fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
        (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
    }

    /// 32-bit RGBA (`[R, G, B, A]` in memory, `VK_FORMAT_R8G8B8A8_*`).
    pub const ABGR8888: u32 = fourcc(b'A', b'B', b'2', b'4');
    /// 32-bit BGRA (`[B, G, R, A]` in memory, `VK_FORMAT_B8G8R8A8_*`).
    pub const ARGB8888: u32 = fourcc(b'A', b'R', b'2', b'4');
    /// 32-bit RGBX (`[R, G, B, X]` in memory, `VK_FORMAT_R8G8B8A8_*`).
    pub const XBGR8888: u32 = fourcc(b'X', b'B', b'2', b'4');
    /// 32-bit BGRX (`[B, G, R, X]` in memory, `VK_FORMAT_B8G8R8A8_*`).
    pub const XRGB8888: u32 = fourcc(b'X', b'R', b'2', b'4');
    /// Linear modifier (`DRM_FORMAT_MOD_LINEAR`).
    pub const MOD_LINEAR: u64 = 0;
    /// Invalid / unspecified modifier (`DRM_FORMAT_MOD_INVALID`).
    pub const MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;
}

/// A shared file descriptor carried across the logic/render boundary.
///
/// On Unix this owns a duplicated `OwnedFd` behind an `Arc` so skipped frames
/// can carry it over without extra `dup()` calls. On non-Unix targets it holds
/// a raw numeric placeholder so cross-platform callers can construct and match
/// [`ExternalSource::DmaBuf`] and receive [`ImportError::WrongBackend`].
#[derive(Debug, Clone)]
pub struct ExternalFd {
    #[cfg(unix)]
    fd: Arc<std::os::fd::OwnedFd>,
    #[cfg(not(unix))]
    fd: i32,
}

impl ExternalFd {
    /// Wraps an owned Unix file descriptor.
    #[cfg(unix)]
    #[must_use]
    pub fn new(fd: std::os::fd::OwnedFd) -> Self {
        Self { fd: Arc::new(fd) }
    }

    /// Creates a placeholder descriptor on non-Unix targets (for testing
    /// wrong-backend diagnostics).
    #[cfg(not(unix))]
    #[must_use]
    pub const fn placeholder(raw: i32) -> Self {
        Self { fd: raw }
    }

    /// Creates a placeholder descriptor on Unix from an existing `OwnedFd`.
    #[cfg(unix)]
    #[must_use]
    pub fn as_raw_fd(&self) -> std::os::fd::RawFd {
        use std::os::fd::AsRawFd as _;
        self.fd.as_raw_fd()
    }

    /// Duplicates the underlying file descriptor.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if `dup` fails.
    #[cfg(unix)]
    pub fn try_clone_fd(&self) -> std::io::Result<std::os::fd::OwnedFd> {
        self.fd.try_clone()
    }

    /// Returns the placeholder descriptor on non-Unix targets.
    #[cfg(not(unix))]
    #[must_use]
    pub const fn raw_placeholder(&self) -> i32 {
        self.fd
    }
}

/// One memory plane of a Linux `dmabuf` export (RFC-0069 §10b).
#[derive(Debug, Clone)]
pub struct DmaBufPlane {
    /// The `dmabuf` file descriptor for this plane.
    pub fd: ExternalFd,
    /// Byte offset from the start of the buffer to the first pixel row.
    pub offset: u32,
    /// Stride in bytes between consecutive pixel rows.
    pub stride: u32,
}

/// A Linux `sync_file` file descriptor signaled when producer GPU work ends.
#[derive(Debug, Clone)]
pub struct SyncFile(pub ExternalFd);

impl SyncFile {
    /// Wraps an owned `sync_file` file descriptor.
    #[cfg(unix)]
    #[must_use]
    pub fn new(fd: std::os::fd::OwnedFd) -> Self {
        Self(ExternalFd::new(fd))
    }

    /// Creates a placeholder `SyncFile` on non-Unix targets.
    #[cfg(not(unix))]
    #[must_use]
    pub const fn placeholder(raw: i32) -> Self {
        Self(ExternalFd::placeholder(raw))
    }
}

/// Explicit synchronization primitive for a Linux `dmabuf` submission
/// (RFC-0069 §10b).
#[derive(Debug, Clone, Default)]
pub enum ExternalSync {
    /// No fence attached (the producer already waited or owns synchronization).
    #[default]
    None,
    /// A `sync_file` descriptor checked non-blockingly with zero-timeout
    /// `poll(POLLIN)`.
    SyncFile(SyncFile),
    /// A Vulkan timeline semaphore exported via `VK_KHR_external_semaphore_fd`
    /// (`OPAQUE_FD`) paired with the target counter value.
    TimelineSemaphore {
        /// Exported semaphore file descriptor.
        fd: ExternalFd,
        /// Fence counter value that must be reached before drawing.
        value: u64,
    },
}

/// An owned Win32 NT handle for a DXGI shared resource or `ID3D12Fence`.
#[derive(Debug, Clone)]
pub struct ExternalWinHandle {
    #[cfg(windows)]
    handle: Arc<std::os::windows::io::OwnedHandle>,
    #[cfg(not(windows))]
    handle: usize,
}

impl ExternalWinHandle {
    /// Wraps an owned Windows NT handle.
    #[cfg(windows)]
    #[must_use]
    pub fn new(handle: std::os::windows::io::OwnedHandle) -> Self {
        Self {
            handle: Arc::new(handle),
        }
    }

    /// Returns the raw Windows handle value.
    #[cfg(windows)]
    #[must_use]
    pub fn as_raw_handle(&self) -> std::os::windows::io::RawHandle {
        use std::os::windows::io::AsRawHandle as _;
        self.handle.as_raw_handle()
    }

    /// Creates a placeholder handle on non-Windows targets (for testing
    /// wrong-backend diagnostics).
    #[cfg(not(windows))]
    #[must_use]
    pub const fn placeholder(raw: usize) -> Self {
        Self { handle: raw }
    }

    /// Returns the placeholder handle value on non-Windows targets.
    #[cfg(not(windows))]
    #[must_use]
    pub const fn raw_placeholder(&self) -> usize {
        self.handle
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod macos_handles {
    use objc2_core_foundation::{
        CFDictionary, CFNumber, CFRetained, CFString, kCFTypeDictionaryKeyCallBacks,
        kCFTypeDictionaryValueCallBacks,
    };
    use objc2_io_surface::{
        IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceBytesPerRow, kIOSurfaceHeight,
        kIOSurfacePixelFormat, kIOSurfaceWidth,
    };
    use objc2_metal::{MTLSharedEvent, MTLSharedEventHandle};
    use std::ffi::c_void;

    /// Thread-safe handle to a macOS `IOSurface`.
    #[derive(Debug, Clone)]
    pub struct IoSurfaceHandle {
        inner: CFRetained<IOSurfaceRef>,
    }

    // SAFETY: `IOSurfaceRef` uses atomic CoreFoundation reference counting and
    // is explicitly designed by Apple for cross-thread and cross-process GPU
    // buffer sharing.
    unsafe impl Send for IoSurfaceHandle {}
    // SAFETY: See above; read-only queries and Metal texture creation from an
    // `IOSurfaceRef` are thread-safe.
    unsafe impl Sync for IoSurfaceHandle {}

    impl IoSurfaceHandle {
        /// Wraps a retained `IOSurfaceRef`.
        #[must_use]
        pub fn from_retained(surface: CFRetained<IOSurfaceRef>) -> Self {
            Self { inner: surface }
        }

        /// Looks up a global `IOSurface` by its `IOSurfaceID`.
        #[must_use]
        pub fn from_id(id: u32) -> Option<Self> {
            IOSurfaceRef::lookup(id).map(Self::from_retained)
        }

        /// Looks up an `IOSurface` from a Mach port created by
        /// `IOSurfaceCreateMachPort`.
        #[must_use]
        pub fn from_mach_port(port: u32) -> Option<Self> {
            IOSurfaceRef::lookup_from_mach_port(port).map(Self::from_retained)
        }

        /// Allocates a new 32-bit RGBA/BGRA `IOSurface` for sharing across
        /// Metal devices or processes.
        ///
        /// `pixel_format` is a four-character code such as `u32::from_be_bytes(*b"BGRA")`
        /// or `u32::from_be_bytes(*b"RGBA")`.
        #[must_use]
        pub fn create(width: u32, height: u32, pixel_format: u32) -> Option<Self> {
            if width == 0 || height == 0 {
                return None;
            }
            let bpe = 4_i32;
            let bpr = i32::try_from(width).ok()?.checked_mul(bpe)?;
            let w_i32 = i32::try_from(width).ok()?;
            let h_i32 = i32::try_from(height).ok()?;
            let fmt_i32 = i32::from_ne_bytes(pixel_format.to_ne_bytes());

            let n_width = CFNumber::new_i32(w_i32);
            let n_height = CFNumber::new_i32(h_i32);
            let num_elem_bytes = CFNumber::new_i32(bpe);
            let num_row_bytes = CFNumber::new_i32(bpr);
            let n_fmt = CFNumber::new_i32(fmt_i32);

            let keys: [*const c_void; 5] = [
                std::ptr::from_ref::<CFString>(unsafe { kIOSurfaceWidth }).cast(),
                std::ptr::from_ref::<CFString>(unsafe { kIOSurfaceHeight }).cast(),
                std::ptr::from_ref::<CFString>(unsafe { kIOSurfaceBytesPerElement }).cast(),
                std::ptr::from_ref::<CFString>(unsafe { kIOSurfaceBytesPerRow }).cast(),
                std::ptr::from_ref::<CFString>(unsafe { kIOSurfacePixelFormat }).cast(),
            ];
            let vals: [*const c_void; 5] = [
                CFRetained::as_ptr(&n_width).as_ptr().cast(),
                CFRetained::as_ptr(&n_height).as_ptr().cast(),
                CFRetained::as_ptr(&num_elem_bytes).as_ptr().cast(),
                CFRetained::as_ptr(&num_row_bytes).as_ptr().cast(),
                CFRetained::as_ptr(&n_fmt).as_ptr().cast(),
            ];
            let dict: CFRetained<CFDictionary> = unsafe {
                CFDictionary::new(
                    None,
                    keys.as_ptr().cast_mut(),
                    vals.as_ptr().cast_mut(),
                    5,
                    &raw const kCFTypeDictionaryKeyCallBacks,
                    &raw const kCFTypeDictionaryValueCallBacks,
                )?
            };
            let surface = unsafe { IOSurfaceRef::new(&dict)? };
            Some(Self::from_retained(surface))
        }

        /// Returns the `IOSurfaceID` for this surface.
        #[must_use]
        pub fn id(&self) -> u32 {
            self.inner.id()
        }

        /// Creates a Mach port representing this `IOSurface` for IPC.
        #[must_use]
        pub fn create_mach_port(&self) -> u32 {
            self.inner.create_mach_port()
        }

        /// Width in pixels.
        #[must_use]
        pub fn width(&self) -> usize {
            self.inner.width()
        }

        /// Height in pixels.
        #[must_use]
        pub fn height(&self) -> usize {
            self.inner.height()
        }

        /// Borrows the underlying `IOSurfaceRef`.
        #[must_use]
        pub fn as_surface_ref(&self) -> &IOSurfaceRef {
            &self.inner
        }
    }

    /// Thread-safe handle to a macOS `MTLSharedEvent`.
    #[derive(Debug, Clone)]
    pub struct SharedEventHandle {
        inner: objc2::rc::Retained<MTLSharedEventHandle>,
    }

    impl SharedEventHandle {
        /// Exports a shareable handle from an `MTLSharedEvent`.
        #[must_use]
        pub fn from_event(event: &objc2::runtime::ProtocolObject<dyn MTLSharedEvent>) -> Self {
            Self {
                inner: event.newSharedEventHandle(),
            }
        }

        /// Wraps an existing `MTLSharedEventHandle`.
        #[must_use]
        pub fn from_raw_handle(handle: objc2::rc::Retained<MTLSharedEventHandle>) -> Self {
            Self { inner: handle }
        }

        /// Borrows the underlying `MTLSharedEventHandle`.
        #[must_use]
        pub fn as_raw_handle(&self) -> &MTLSharedEventHandle {
            &self.inner
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod macos_handles {
    /// Placeholder handle to an `IOSurface` on non-macOS targets (for
    /// wrong-backend diagnostics).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct IoSurfaceHandle {
        id: u32,
    }

    impl IoSurfaceHandle {
        /// Creates a placeholder handle from a numeric surface id.
        #[must_use]
        pub const fn from_id(id: u32) -> Self {
            Self { id }
        }

        /// Returns the numeric surface id.
        #[must_use]
        pub const fn id(&self) -> u32 {
            self.id
        }
    }

    /// Placeholder handle to an `MTLSharedEvent` on non-macOS targets.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct SharedEventHandle {
        id: u64,
    }

    impl SharedEventHandle {
        /// Creates a placeholder shared-event handle.
        #[must_use]
        pub const fn placeholder(id: u64) -> Self {
            Self { id }
        }

        /// Returns the placeholder id.
        #[must_use]
        pub const fn id(&self) -> u64 {
            self.id
        }
    }
}

pub use macos_handles::{IoSurfaceHandle, SharedEventHandle};

/// Shared GPU memory produced outside Byard (RFC-0069 §10b).
///
/// All three variants exist on every platform so callers can construct or match
/// them uniformly and invalid-backend imports return
/// [`ImportError::WrongBackend`] instead of failing to compile.
#[derive(Debug, Clone)]
pub enum ExternalSource {
    /// macOS `IOSurface` synchronized with an `MTLSharedEvent`.
    IoSurface {
        /// Retained `IOSurface` backing storage.
        surface: IoSurfaceHandle,
        /// Optional `MTLSharedEventHandle` signaled by the producer.
        event: Option<SharedEventHandle>,
        /// Target fence value that must be signaled before drawing.
        fence_value: u64,
        /// Texture dimensions in physical pixels.
        size: (u32, u32),
    },
    /// Linux `dmabuf` with explicit DRM format modifiers and sync primitive.
    DmaBuf {
        /// Memory planes (typically one for linear/packed RGBA/BGRA).
        planes: Vec<DmaBufPlane>,
        /// DRM fourcc code (see [`drm_fourcc`]).
        fourcc: u32,
        /// DRM format modifier (see [`drm_fourcc::MOD_LINEAR`]).
        modifier: u64,
        /// Texture dimensions in physical pixels.
        size: (u32, u32),
        /// Explicit fence (`sync_file` or timeline semaphore).
        sync: ExternalSync,
    },
    /// Windows DXGI shared NT handle synchronized with an `ID3D12Fence`.
    D3D12Shared {
        /// Shared `ID3D12Resource` NT handle.
        handle: ExternalWinHandle,
        /// Optional shared `ID3D12Fence` NT handle.
        fence: Option<ExternalWinHandle>,
        /// Target fence value that must be completed before drawing.
        fence_value: u64,
        /// Texture dimensions in physical pixels.
        size: (u32, u32),
    },
}

impl ExternalSource {
    /// Dimensions `(width, height)` in physical pixels.
    #[must_use]
    pub const fn size(&self) -> (u32, u32) {
        match self {
            Self::IoSurface { size, .. }
            | Self::DmaBuf { size, .. }
            | Self::D3D12Shared { size, .. } => *size,
        }
    }

    /// Default [`TextureFormat`] matching this source.
    #[must_use]
    pub const fn default_format(&self) -> TextureFormat {
        match self {
            Self::DmaBuf { fourcc, .. } => match *fourcc {
                drm_fourcc::ABGR8888 | drm_fourcc::XBGR8888 => TextureFormat::Rgba8Unorm,
                _ => TextureFormat::Bgra8Unorm,
            },
            Self::IoSurface { .. } | Self::D3D12Shared { .. } => TextureFormat::Bgra8Unorm,
        }
    }

    /// Name of the graphics backend this source targets.
    #[must_use]
    pub const fn backend_name(&self) -> &'static str {
        match self {
            Self::IoSurface { .. } => "Metal (IOSurface)",
            Self::DmaBuf { .. } => "Vulkan (dmabuf)",
            Self::D3D12Shared { .. } => "Direct3D 12 (DXGI shared handle)",
        }
    }
}

/// Description of an external GPU texture to import via
/// [`RenderCtx::import_texture`](super::RenderCtx::import_texture)
/// (RFC-0069 §10b).
#[derive(Debug, Clone)]
pub struct ExternalTexture {
    /// View-scoped key identifying this imported buffer.
    pub key: TextureKey,
    /// Shared GPU memory handle and synchronization metadata.
    pub source: ExternalSource,
    /// Pixel format used when creating the sampled texture view.
    pub format: TextureFormat,
}

impl ExternalTexture {
    /// Creates an external texture import descriptor with the source's default
    /// [`TextureFormat`].
    #[must_use]
    pub fn new(key: impl Into<TextureKey>, source: ExternalSource) -> Self {
        let format = source.default_format();
        Self {
            key: key.into(),
            source,
            format,
        }
    }

    /// Overrides the pixel format used to sample the imported texture.
    #[must_use]
    pub const fn with_format(mut self, format: TextureFormat) -> Self {
        self.format = format;
        self
    }

    /// Dimensions `(width, height)` in physical pixels.
    #[must_use]
    pub const fn size(&self) -> (u32, u32) {
        self.source.size()
    }

    /// Persistent texture description corresponding to this import.
    #[must_use]
    pub const fn desc(&self) -> TextureDesc {
        TextureDesc::new(self.source.size(), self.format)
    }
}

/// Why an external texture import failed (RFC-0069 §10b).
///
/// Every variant names the exact cause; when import is unavailable on the
/// current adapter or backend, the documented fallback is persistent textures
/// ([`RenderCtx::texture`](super::RenderCtx::texture)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    /// The active GPU backend does not match the [`ExternalSource`] variant.
    WrongBackend {
        /// Backend required by the supplied [`ExternalSource`].
        expected: &'static str,
        /// Backend currently running on the adapter/device.
        actual: &'static str,
    },
    /// A required backend or driver extension is absent.
    MissingExtension {
        /// Exact extension name (for example `VK_EXT_external_memory_dma_buf`
        /// or `VK_EXT_image_drm_format_modifier`).
        extension: &'static str,
    },
    /// The selected GPU adapter is a software/CPU rasterizer.
    SoftwareAdapter {
        /// Reported adapter name.
        adapter: String,
    },
    /// The external texture descriptor or handle parameters are invalid.
    InvalidDescriptor {
        /// Human-readable explanation.
        reason: String,
    },
    /// The platform graphics driver rejected the import or reported device loss.
    DriverRejected {
        /// Human-readable explanation from the backend.
        reason: String,
    },
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongBackend { expected, actual } => write!(
                f,
                "external texture import failed: source requires {expected}, \
                 but the active backend is {actual}; fall back to RenderCtx::texture"
            ),
            Self::MissingExtension { extension } => write!(
                f,
                "external texture import unavailable: missing required extension \
                 {extension}; fall back to RenderCtx::texture"
            ),
            Self::SoftwareAdapter { adapter } => write!(
                f,
                "external texture import unavailable on software adapter \
                 \"{adapter}\"; fall back to RenderCtx::texture"
            ),
            Self::InvalidDescriptor { reason } => {
                write!(f, "invalid external texture descriptor: {reason}")
            }
            Self::DriverRejected { reason } => {
                write!(f, "external texture import rejected by driver: {reason}")
            }
        }
    }
}

impl std::error::Error for ImportError {}

/// Active GPU backend kind reported by [`ExternalSupport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalBackend {
    /// Apple Metal (supports `IOSurface`).
    Metal,
    /// Khronos Vulkan (supports `dmabuf` when extensions are present).
    Vulkan,
    /// Microsoft Direct3D 12 (supports DXGI shared NT handles).
    Dx12,
    /// OpenGL / GLES (external import unsupported).
    Gl,
    /// Another or headless/unavailable backend.
    Other(&'static str),
}

impl ExternalBackend {
    /// Human-readable backend name used in [`ImportError::WrongBackend`].
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Metal => "Metal",
            Self::Vulkan => "Vulkan",
            Self::Dx12 => "Direct3D 12",
            Self::Gl => "OpenGL",
            Self::Other(name) => name,
        }
    }
}

/// Packed DRM pixel formats and modifiers importable by Byard's Vulkan device.
#[cfg(all(target_os = "linux", feature = "platform-textures"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmaBufSupport {
    /// The primary node corresponding to the render node.
    pub primary_node: std::path::PathBuf,
    /// The render node backing this Vulkan device.
    pub render_node: std::path::PathBuf,
    /// Supported pairs of DRM fourcc and DRM modifier for sRGB sampling.
    pub formats: Vec<(u32, u64)>,
}

/// Formats shared by the compositor and the texture importer, in compositor order.
#[cfg(all(target_os = "linux", feature = "external-textures"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompositorDmaBufFeedback {
    /// DRM fourcc and modifier pairs.
    pub formats: Vec<(u32, u64)>,
}

/// Completion callbacks delivered by a Wayland subsurface presenter to a producer.
#[cfg(all(target_os = "linux", feature = "external-textures"))]
pub trait SubsurfaceCallbacks: Send + Sync + 'static {
    /// Called when the compositor's `wl_surface.frame` callback fires after
    /// committing `buffer_id`.
    fn rendered(&self, buffer_id: u64);

    /// Called once the compositor has finished reading the buffer.
    fn released(&self, buffer_id: u64);
}

/// Result of offering a producer frame to a Wayland subsurface presenter.
#[cfg(all(target_os = "linux", feature = "external-textures"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubsurfaceCommit {
    /// Attached and committed directly to the subsurface.
    Committed,
    /// Staged as the pending handoff buffer for the imminent switch to
    /// subsurface mode on the main thread.
    Deferred,
    /// The view is presenting through the external texture path.
    UseTexture,
}

/// Platform-owned Wayland subsurface presenter used by an out-of-process or
/// external-buffer producer (`byard-webview`) without exposing Wayland crate
/// types across the `byard` facade boundary.
#[cfg(all(target_os = "linux", feature = "external-textures"))]
pub trait SubsurfaceBackend: Send + Sync + 'static {
    /// Compositor `zwp_linux_dmabuf_v1` format feedback.
    fn feedback(&self) -> &CompositorDmaBufFeedback;

    /// Whether the subsurface compositor supports `wp_alpha_modifier_v1`.
    fn supports_alpha(&self) -> bool {
        false
    }

    /// Installs completion callbacks for subsurface commits and buffer releases.
    fn set_callbacks(&self, callbacks: Arc<dyn SubsurfaceCallbacks>);

    /// Imports a ready buffer on first use and commits it to the subsurface.
    ///
    /// Returns [`SubsurfaceCommit::Committed`] if the buffer was attached and
    /// committed to the subsurface, [`SubsurfaceCommit::Deferred`] if the
    /// subsurface switch is pending on the main thread and the buffer was staged
    /// for handoff, or [`SubsurfaceCommit::UseTexture`] if the view is
    /// presenting through the external texture path instead.
    ///
    /// # Errors
    ///
    /// Returns a human-readable error if creating or committing the `wl_buffer`
    /// fails.
    fn commit_buffer(
        &self,
        generation: u64,
        slot: usize,
        buffer_id: u64,
        source: &ExternalSource,
    ) -> Result<SubsurfaceCommit, String>;

    /// Releases any cached `wl_buffer` and syncobj resources for `buffer_id`.
    fn drop_buffer(&self, buffer_id: u64);

    /// Detaches any buffer currently held on the subsurface so memory pressure
    /// can reclaim it.
    fn clear(&self) {}

    /// Whether the subsurface is currently the active presenter for this view.
    fn is_active(&self) -> bool;
}

/// Shared handle to a platform subsurface presenter for a platform view on Linux.
#[cfg(all(target_os = "linux", feature = "external-textures"))]
#[derive(Clone)]
pub struct PlatformSubsurface(Arc<dyn SubsurfaceBackend>);

#[cfg(all(target_os = "linux", feature = "external-textures"))]
impl fmt::Debug for PlatformSubsurface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlatformSubsurface")
            .field("active", &self.0.is_active())
            .finish_non_exhaustive()
    }
}

#[cfg(all(target_os = "linux", feature = "external-textures"))]
impl PlatformSubsurface {
    /// Wraps a `SubsurfaceBackend` implementation.
    #[must_use]
    pub fn new(backend: Arc<dyn SubsurfaceBackend>) -> Self {
        Self(backend)
    }

    /// Compositor `zwp_linux_dmabuf_v1` format feedback.
    #[must_use]
    pub fn feedback(&self) -> &CompositorDmaBufFeedback {
        self.0.feedback()
    }

    /// Whether the subsurface compositor supports `wp_alpha_modifier_v1`.
    #[must_use]
    pub fn supports_alpha(&self) -> bool {
        self.0.supports_alpha()
    }

    /// Installs completion callbacks for subsurface commits and buffer releases.
    pub fn set_callbacks(&self, callbacks: Arc<dyn SubsurfaceCallbacks>) {
        self.0.set_callbacks(callbacks);
    }

    /// Imports a ready buffer on first use and commits it to the subsurface.
    ///
    /// # Errors
    ///
    /// Returns a human-readable error if creating or committing the `wl_buffer`
    /// fails.
    pub fn commit_buffer(
        &self,
        generation: u64,
        slot: usize,
        buffer_id: u64,
        source: &ExternalSource,
    ) -> Result<SubsurfaceCommit, String> {
        self.0.commit_buffer(generation, slot, buffer_id, source)
    }

    /// Releases any cached `wl_buffer` and syncobj resources for `buffer_id`.
    pub fn drop_buffer(&self, buffer_id: u64) {
        self.0.drop_buffer(buffer_id);
    }

    /// Detaches any buffer currently held on the subsurface.
    pub fn clear(&self) {
        self.0.clear();
    }

    /// Whether the subsurface is currently the active presenter for this view.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.0.is_active()
    }
}

/// Capabilities of the active GPU device for importing external textures.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each bool corresponds to one probed driver capability or extension"
)]
pub struct ExternalSupport {
    /// Active graphics backend.
    pub backend: ExternalBackend,
    /// Whether the adapter is a software/CPU device.
    pub is_software_adapter: bool,
    /// Adapter name for diagnostics.
    pub adapter_name: String,
    /// Whether `VK_KHR_external_memory_fd` is enabled (Vulkan).
    pub has_external_memory_fd: bool,
    /// Whether `VK_EXT_external_memory_dma_buf` is enabled (Vulkan).
    pub has_dma_buf: bool,
    /// Whether `VK_EXT_image_drm_format_modifier` is enabled (Vulkan).
    pub has_drm_format_modifier: bool,
    /// Whether `VK_KHR_external_semaphore_fd` is enabled (Vulkan).
    pub has_external_semaphore_fd: bool,
    /// Linux format negotiation for producers that allocate their own buffers.
    #[cfg(all(target_os = "linux", feature = "platform-textures"))]
    pub dma_buf_support: Option<std::sync::Arc<DmaBufSupport>>,
}

impl ExternalSupport {
    /// Probes support from a live `wgpu::Adapter` and `wgpu::Device`.
    #[must_use]
    pub fn from_adapter_and_device(adapter: &wgpu::Adapter, device: &wgpu::Device) -> Self {
        let info = adapter.get_info();
        let mut support = Self::from_device(device);
        support.is_software_adapter = info.device_type == wgpu::DeviceType::Cpu;
        support.adapter_name = info.name;
        support.backend = match info.backend {
            wgpu::Backend::Metal => ExternalBackend::Metal,
            wgpu::Backend::Vulkan => ExternalBackend::Vulkan,
            wgpu::Backend::Dx12 => ExternalBackend::Dx12,
            wgpu::Backend::Gl => ExternalBackend::Gl,
            wgpu::Backend::BrowserWebGpu => ExternalBackend::Other("WebGPU"),
            wgpu::Backend::Noop => ExternalBackend::Other("Noop"),
        };
        support
    }

    /// Probes support from a `wgpu::Device` alone.
    #[must_use]
    pub fn from_device(device: &wgpu::Device) -> Self {
        #[cfg(target_os = "macos")]
        {
            if let Some(hal_dev) = unsafe_hal::metal_device_present(device) {
                return Self {
                    backend: ExternalBackend::Metal,
                    is_software_adapter: false,
                    adapter_name: hal_dev,
                    has_external_memory_fd: false,
                    has_dma_buf: false,
                    has_drm_format_modifier: false,
                    has_external_semaphore_fd: false,
                };
            }
        }
        #[cfg(target_os = "linux")]
        {
            if let Some(vk) = unsafe_hal::vulkan_support(device) {
                return vk;
            }
        }
        #[cfg(target_os = "windows")]
        {
            if unsafe_hal::dx12_device_present(device) {
                return Self {
                    backend: ExternalBackend::Dx12,
                    is_software_adapter: false,
                    adapter_name: String::from("Direct3D 12"),
                    has_external_memory_fd: false,
                    has_dma_buf: false,
                    has_drm_format_modifier: false,
                    has_external_semaphore_fd: false,
                };
            }
        }
        Self::host_default()
    }

    /// Conservative host default when no `wgpu::Device` has been bound yet.
    #[must_use]
    pub fn host_default() -> Self {
        #[cfg(target_os = "macos")]
        let backend = ExternalBackend::Metal;
        #[cfg(target_os = "linux")]
        let backend = ExternalBackend::Vulkan;
        #[cfg(target_os = "windows")]
        let backend = ExternalBackend::Dx12;
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        let backend = ExternalBackend::Other("Unknown");

        Self {
            backend,
            is_software_adapter: false,
            adapter_name: String::from("default"),
            has_external_memory_fd: cfg!(target_os = "linux"),
            has_dma_buf: cfg!(target_os = "linux"),
            has_drm_format_modifier: cfg!(target_os = "linux"),
            has_external_semaphore_fd: cfg!(target_os = "linux"),
            #[cfg(all(target_os = "linux", feature = "platform-textures"))]
            dma_buf_support: None,
        }
    }

    /// Creates a synthetic support description for unit tests.
    #[must_use]
    pub fn for_backend(backend: ExternalBackend) -> Self {
        Self {
            backend,
            is_software_adapter: false,
            adapter_name: backend.as_str().to_string(),
            has_external_memory_fd: backend == ExternalBackend::Vulkan,
            has_dma_buf: backend == ExternalBackend::Vulkan,
            has_drm_format_modifier: backend == ExternalBackend::Vulkan,
            has_external_semaphore_fd: backend == ExternalBackend::Vulkan,
            #[cfg(all(target_os = "linux", feature = "platform-textures"))]
            dma_buf_support: None,
        }
    }

    /// Validates whether `source` can be imported under this device's
    /// capabilities.
    pub fn validate_source(&self, source: &ExternalSource) -> Result<(), ImportError> {
        if self.is_software_adapter {
            return Err(ImportError::SoftwareAdapter {
                adapter: self.adapter_name.clone(),
            });
        }
        let (w, h) = source.size();
        if w == 0 || h == 0 {
            return Err(ImportError::InvalidDescriptor {
                reason: format!("texture size must be non-zero, got {w}x{h}"),
            });
        }

        match source {
            ExternalSource::IoSurface { .. } => {
                if self.backend != ExternalBackend::Metal {
                    return Err(ImportError::WrongBackend {
                        expected: "Metal",
                        actual: self.backend.as_str(),
                    });
                }
                #[cfg(not(target_os = "macos"))]
                {
                    Err(ImportError::WrongBackend {
                        expected: "Metal (macOS)",
                        actual: self.backend.as_str(),
                    })
                }
                #[cfg(target_os = "macos")]
                Ok(())
            }
            ExternalSource::DmaBuf {
                planes,
                fourcc,
                sync,
                ..
            } => {
                if self.backend != ExternalBackend::Vulkan {
                    return Err(ImportError::WrongBackend {
                        expected: "Vulkan",
                        actual: self.backend.as_str(),
                    });
                }
                if !self.has_external_memory_fd {
                    return Err(ImportError::MissingExtension {
                        extension: "VK_KHR_external_memory_fd",
                    });
                }
                if !self.has_dma_buf {
                    return Err(ImportError::MissingExtension {
                        extension: "VK_EXT_external_memory_dma_buf",
                    });
                }
                if !self.has_drm_format_modifier {
                    return Err(ImportError::MissingExtension {
                        extension: "VK_EXT_image_drm_format_modifier",
                    });
                }
                if matches!(sync, ExternalSync::TimelineSemaphore { .. })
                    && !self.has_external_semaphore_fd
                {
                    return Err(ImportError::MissingExtension {
                        extension: "VK_KHR_external_semaphore_fd",
                    });
                }
                if planes.is_empty() || planes.len() > 4 {
                    return Err(ImportError::InvalidDescriptor {
                        reason: format!("dmabuf plane count must be 1..=4, got {}", planes.len()),
                    });
                }
                if !matches!(
                    *fourcc,
                    drm_fourcc::ABGR8888
                        | drm_fourcc::ARGB8888
                        | drm_fourcc::XBGR8888
                        | drm_fourcc::XRGB8888
                ) {
                    return Err(ImportError::InvalidDescriptor {
                        reason: format!("unsupported DRM fourcc 0x{fourcc:08x}"),
                    });
                }
                Ok(())
            }
            ExternalSource::D3D12Shared { .. } => {
                if self.backend != ExternalBackend::Dx12 {
                    return Err(ImportError::WrongBackend {
                        expected: "Direct3D 12",
                        actual: self.backend.as_str(),
                    });
                }
                #[cfg(not(target_os = "windows"))]
                {
                    Err(ImportError::WrongBackend {
                        expected: "Direct3D 12 (Windows)",
                        actual: self.backend.as_str(),
                    })
                }
                #[cfg(target_os = "windows")]
                Ok(())
            }
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[allow(unsafe_code)]
mod unsafe_hal {
    #[cfg(all(target_os = "linux", feature = "platform-textures"))]
    use super::{DmaBufSupport, drm_fourcc};
    #[cfg(target_os = "linux")]
    use super::{ExternalBackend, ExternalSupport};

    #[cfg(target_os = "macos")]
    pub(super) fn metal_device_present(device: &wgpu::Device) -> Option<String> {
        use objc2_metal::MTLDevice as _;
        // SAFETY: `device.as_hal` borrows the underlying Metal device without
        // destroying or transferring ownership of it.
        let hal_dev = unsafe { device.as_hal::<wgpu::hal::api::Metal>() }?;
        Some(hal_dev.raw_device().name().to_string())
    }

    #[cfg(target_os = "linux")]
    pub(super) fn vulkan_support(device: &wgpu::Device) -> Option<ExternalSupport> {
        // SAFETY: `device.as_hal` borrows the underlying Vulkan device without
        // destroying or transferring ownership of it.
        let hal_dev = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }?;
        let exts = hal_dev.enabled_device_extensions();
        let has_ext = |name: &std::ffi::CStr| exts.contains(&name);
        let props = unsafe {
            hal_dev
                .shared_instance()
                .raw_instance()
                .get_physical_device_properties(hal_dev.raw_physical_device())
        };
        let is_cpu = props.device_type == ash::vk::PhysicalDeviceType::CPU;
        let name = props
            .device_name_as_c_str()
            .ok()
            .and_then(|s| s.to_str().ok())
            .unwrap_or("Vulkan")
            .to_string();
        Some(ExternalSupport {
            backend: ExternalBackend::Vulkan,
            is_software_adapter: is_cpu,
            adapter_name: name,
            has_external_memory_fd: has_ext(ash::khr::external_memory_fd::NAME),
            has_dma_buf: has_ext(ash::ext::external_memory_dma_buf::NAME),
            has_drm_format_modifier: has_ext(ash::ext::image_drm_format_modifier::NAME),
            has_external_semaphore_fd: has_ext(ash::khr::external_semaphore_fd::NAME),
            #[cfg(feature = "platform-textures")]
            dma_buf_support: if !is_cpu
                && has_ext(ash::khr::external_memory_fd::NAME)
                && has_ext(ash::ext::external_memory_dma_buf::NAME)
                && has_ext(ash::ext::image_drm_format_modifier::NAME)
            {
                dma_buf_support(&hal_dev).map(std::sync::Arc::new)
            } else {
                None
            },
        })
    }

    #[cfg(all(target_os = "linux", feature = "platform-textures"))]
    fn dma_buf_support(device: &wgpu::hal::vulkan::Device) -> Option<DmaBufSupport> {
        use ash::vk;
        let instance = device.shared_instance().raw_instance();
        let physical = device.raw_physical_device();
        let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
        let mut props = vk::PhysicalDeviceProperties2::default().push_next(&mut drm);
        // SAFETY: all outputs are initialized Vulkan structs borrowed for the call.
        unsafe { instance.get_physical_device_properties2(physical, &mut props) };
        if drm.has_render == 0 || drm.has_primary == 0 {
            return None;
        }
        let node = |major, minor| {
            let uevent =
                std::fs::read_to_string(format!("/sys/dev/char/{major}:{minor}/uevent")).ok()?;
            let name = uevent
                .lines()
                .find_map(|line| line.strip_prefix("DEVNAME="))?;
            Some(std::path::Path::new("/dev").join(name))
        };
        let primary_node = node(drm.primary_major, drm.primary_minor)?;
        let render_node = node(drm.render_major, drm.render_minor)?;
        let mut formats = Vec::new();
        for (fourccs, format) in [
            (
                [drm_fourcc::ARGB8888, drm_fourcc::XRGB8888],
                vk::Format::B8G8R8A8_SRGB,
            ),
            (
                [drm_fourcc::ABGR8888, drm_fourcc::XBGR8888],
                vk::Format::R8G8B8A8_SRGB,
            ),
        ] {
            let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
            let mut props = vk::FormatProperties2::default().push_next(&mut list);
            // SAFETY: the first call writes the length, the second fills that many entries.
            unsafe {
                instance.get_physical_device_format_properties2(physical, format, &mut props);
            };
            let mut modifiers = vec![
                vk::DrmFormatModifierPropertiesEXT::default();
                list.drm_format_modifier_count as usize
            ];
            let mut list = list.drm_format_modifier_properties(&mut modifiers);
            let mut props = vk::FormatProperties2::default().push_next(&mut list);
            unsafe {
                instance.get_physical_device_format_properties2(physical, format, &mut props);
            };
            for modifier in modifiers {
                if !(1..=4).contains(&modifier.drm_format_modifier_plane_count) {
                    continue;
                }
                let mut drm = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
                    .drm_format_modifier(modifier.drm_format_modifier)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE);
                let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default()
                    .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
                let image = vk::PhysicalDeviceImageFormatInfo2::default()
                    .format(format)
                    .ty(vk::ImageType::TYPE_2D)
                    .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                    .usage(vk::ImageUsageFlags::SAMPLED)
                    .push_next(&mut drm)
                    .push_next(&mut external);
                let mut external = vk::ExternalImageFormatProperties::default();
                let mut props = vk::ImageFormatProperties2::default().push_next(&mut external);
                // SAFETY: the device and all structures are valid for this query.
                if unsafe {
                    instance
                        .get_physical_device_image_format_properties2(physical, &image, &mut props)
                }
                .is_ok()
                    && external
                        .external_memory_properties
                        .external_memory_features
                        .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
                {
                    formats.extend(fourccs.map(|fourcc| (fourcc, modifier.drm_format_modifier)));
                }
            }
        }
        formats.sort_unstable();
        (!formats.is_empty()).then_some(DmaBufSupport {
            primary_node,
            render_node,
            formats,
        })
    }

    #[cfg(target_os = "windows")]
    pub(super) fn dx12_device_present(device: &wgpu::Device) -> bool {
        // SAFETY: `device.as_hal` checks backend identity without destroying
        // or transferring ownership.
        unsafe { device.as_hal::<wgpu::hal::api::Dx12>() }.is_some()
    }
}

/// Per-slot submission record shared between producer and Byard.
#[derive(Debug, Clone, Default)]
pub(crate) struct ChainSlotState {
    pub(crate) seq: u64,
    pub(crate) fence_value: u64,
    pub(crate) sync: Option<ExternalSync>,
    pub(crate) desc: Option<TextureDesc>,
}

/// Shared state inside an [`ExternalChain`].
pub(crate) struct ChainSharedState {
    pub(crate) slots: Vec<ChainSlotState>,
    pub(crate) next_seq: u64,
    pub(crate) active_slot: Option<usize>,
    pub(crate) active_seq: u64,
    pub(crate) desc: Option<TextureDesc>,
}

/// Internal shared core of [`ExternalChain`].
pub struct ExternalChainInner {
    id: u64,
    buffer_count: usize,
    state: Mutex<ChainSharedState>,
    lost: AtomicBool,
    released: AtomicBool,
    wake: Mutex<Option<crate::Wake>>,
    on_release: Box<dyn Fn(usize) + Send + Sync>,
    on_rendered: Option<Box<dyn Fn(usize) + Send + Sync>>,
}

impl fmt::Debug for ExternalChainInner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExternalChainInner")
            .field("id", &self.id)
            .field("buffer_count", &self.buffer_count)
            .field("lost", &self.lost.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl ExternalChainInner {
    /// Synthetic [`TextureKey`] bound when [`RenderCtx::external`](super::ctx::RenderCtx::external) draws this chain.
    #[must_use]
    pub const fn draw_key(&self) -> TextureKey {
        TextureKey::new(CHAIN_DRAW_BIT | self.id)
    }

    /// Number of buffers in this chain.
    #[must_use]
    pub const fn buffer_count(&self) -> usize {
        self.buffer_count
    }

    /// Locks the shared chain state.
    pub(crate) fn lock_state(&self) -> std::sync::MutexGuard<'_, ChainSharedState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Records the description of a freshly imported slot.
    pub(crate) fn record_import(&self, slot: usize, desc: TextureDesc) {
        let mut guard = self.lock_state();
        if let Some(s) = guard.slots.get_mut(slot) {
            s.desc = Some(desc);
        }
        guard.desc = Some(desc);
    }

    pub(crate) fn retains_active_buffer(&self) -> bool {
        self.on_rendered.is_some()
    }

    pub(crate) fn notify_rendered(&self, slot: usize) {
        if let Some(callback) = &self.on_rendered {
            callback(slot);
        }
    }

    /// Whether the chain has been marked lost.
    #[must_use]
    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    /// Marks the chain released by its producer without treating it as an error.
    pub fn mark_released(&self) {
        self.released.store(true, Ordering::Release);
    }

    /// Whether the producer released the chain.
    #[must_use]
    pub fn is_released(&self) -> bool {
        self.released.load(Ordering::Acquire)
    }

    /// Marks the chain lost (e.g. on producer or consumer device loss).
    pub fn mark_lost(&self) {
        if !self.lost.swap(true, Ordering::AcqRel)
            && let Some(wake) = self
                .wake
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
        {
            wake.view();
        }
    }

    /// Notifies the producer that Byard's GPU commands finished reading `slot`.
    pub fn notify_released(&self, slot: usize) {
        (self.on_release)(slot);
    }
}

/// Double- or triple-buffered swap chain shared between an external producer
/// and a Byard native view (RFC-0069 §10b).
///
/// The producer imports its 2 or 3 buffers once, writes a buffer, signals its
/// GPU fence, calls [`submit`](Self::submit) (or [`submit_sync`](Self::submit_sync)),
/// and wakes the view. Byard's render thread inspects fences without blocking,
/// always draws the newest completed buffer, and notifies `on_release(slot)`
/// after `Queue::on_submitted_work_done` completes.
#[derive(Clone, Debug)]
pub struct ExternalChain {
    inner: Arc<ExternalChainInner>,
}

impl ExternalChain {
    /// Creates a chain for `buffer_count` buffers (clamped to at least 1),
    /// invoking `on_release(slot)` whenever Byard's GPU work finishes reading
    /// a buffer slot.
    #[must_use]
    pub fn new(buffer_count: usize, on_release: impl Fn(usize) + Send + Sync + 'static) -> Self {
        Self::with_callbacks(buffer_count, Box::new(on_release), None)
    }

    /// Creates a chain whose active buffer stays borrowed until replaced.
    ///
    /// Consumers may redraw the active buffer while waiting for a new frame.
    /// The rendered callback runs after the GPU first samples a submission.
    /// The release callback runs after the last GPU read of a retired buffer.
    #[must_use]
    pub fn retained(
        buffer_count: usize,
        on_rendered: impl Fn(usize) + Send + Sync + 'static,
        on_release: impl Fn(usize) + Send + Sync + 'static,
    ) -> Self {
        Self::with_callbacks(
            buffer_count,
            Box::new(on_release),
            Some(Box::new(on_rendered)),
        )
    }

    fn with_callbacks(
        buffer_count: usize,
        on_release: Box<dyn Fn(usize) + Send + Sync>,
        on_rendered: Option<Box<dyn Fn(usize) + Send + Sync>>,
    ) -> Self {
        let count = buffer_count.max(1);
        let id = NEXT_CHAIN_ID.fetch_add(1, Ordering::Relaxed);
        Self {
            inner: Arc::new(ExternalChainInner {
                id,
                buffer_count: count,
                state: Mutex::new(ChainSharedState {
                    slots: vec![ChainSlotState::default(); count],
                    next_seq: 0,
                    active_slot: None,
                    active_seq: 0,
                    desc: None,
                }),
                lost: AtomicBool::new(false),
                released: AtomicBool::new(false),
                wake: Mutex::new(None),
                on_release,
                on_rendered,
            }),
        }
    }

    /// Attaches a [`Wake`](crate::Wake) handle so [`submit`](Self::submit) and
    /// [`submit_sync`](Self::submit_sync) wake the owning view automatically.
    pub fn set_wake(&self, wake: crate::Wake) {
        *self
            .inner
            .wake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(wake);
    }

    /// Borrows the internal shared chain handle.
    #[must_use]
    pub(crate) fn inner(&self) -> &Arc<ExternalChainInner> {
        &self.inner
    }

    /// Number of buffer slots in this chain.
    #[must_use]
    pub fn buffer_count(&self) -> usize {
        self.inner.buffer_count
    }

    /// Synthetic draw key used by [`RenderCtx::draw_texture`](super::RenderCtx::draw_texture).
    #[must_use]
    pub fn draw_key(&self) -> TextureKey {
        self.inner.draw_key()
    }

    /// Key for slot `slot`, derived deterministically from this chain's id.
    #[must_use]
    pub fn slot_key(&self, slot: usize) -> TextureKey {
        let slot_bits = u64::try_from(slot).unwrap_or(0) & 0xff;
        TextureKey::new(CHAIN_SLOT_BIT | ((self.inner.id & 0x000f_ffff_ffff_ffff) << 8) | slot_bits)
    }

    /// Current description of the imported buffers, if any slot has been
    /// imported.
    #[must_use]
    pub fn desc(&self) -> Option<TextureDesc> {
        self.inner.lock_state().desc
    }

    /// Whether at least one buffer in this chain has been submitted by the
    /// producer.
    #[must_use]
    pub fn has_submission(&self) -> bool {
        self.inner.lock_state().next_seq > 0
    }

    /// Marks `slot` as submitted with fence value `fence_value` and wakes the
    /// view if a [`Wake`](crate::Wake) is attached.
    pub fn submit(&self, slot: usize, fence_value: u64) {
        self.submit_inner(slot, fence_value, None, true);
    }

    /// Marks `slot` as submitted with explicit Linux synchronization `sync`
    /// and wakes the view if a [`Wake`](crate::Wake) is attached.
    pub fn submit_sync(&self, slot: usize, fence_value: u64, sync: ExternalSync) {
        self.submit_inner(slot, fence_value, Some(sync), true);
    }

    /// Marks `slot` as submitted without waking the view (for handoff inside an
    /// already-active frame).
    pub fn submit_quiet(&self, slot: usize, fence_value: u64) {
        self.submit_inner(slot, fence_value, None, false);
    }

    /// Marks `slot` as submitted with explicit Linux synchronization `sync`
    /// without waking the view.
    pub fn submit_sync_quiet(&self, slot: usize, fence_value: u64, sync: ExternalSync) {
        self.submit_inner(slot, fence_value, Some(sync), false);
    }

    fn submit_inner(
        &self,
        slot: usize,
        fence_value: u64,
        sync: Option<ExternalSync>,
        notify_wake: bool,
    ) {
        {
            let mut guard = self.inner.lock_state();
            if slot >= guard.slots.len() {
                return;
            }
            guard.next_seq += 1;
            let seq = guard.next_seq;
            guard.slots[slot].seq = seq;
            guard.slots[slot].fence_value = fence_value;
            guard.slots[slot].sync = sync;
        }
        if notify_wake
            && let Some(wake) = self
                .inner
                .wake
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
        {
            wake.view();
        }
    }

    /// Marks the chain lost (for example after producer device loss).
    ///
    /// On the next render, Byard drops its imported buffers for this chain,
    /// calls `on_texture_lost`, and draws the view's placeholder until
    /// [`clear_lost`](Self::clear_lost) is called and buffers are re-imported.
    pub fn mark_lost(&self) {
        self.inner.mark_lost();
    }

    /// Marks the chain released by its producer without treating it as an error.
    pub fn mark_released(&self) {
        self.inner.mark_released();
    }

    /// Whether the producer released the chain.
    #[must_use]
    pub fn is_released(&self) -> bool {
        self.inner.is_released()
    }

    /// Clears the lost flag and resets pending submissions so the producer can
    /// re-share new buffers after recovering from device loss.
    pub fn clear_lost(&self) {
        self.inner.lost.store(false, Ordering::Release);
        self.inner.released.store(false, Ordering::Release);
        let mut guard = self.inner.lock_state();
        guard.active_slot = None;
        guard.active_seq = 0;
        guard.desc = None;
        for slot in &mut guard.slots {
            slot.seq = 0;
            slot.fence_value = 0;
            slot.sync = None;
            slot.desc = None;
        }
    }

    /// Whether the chain is currently marked lost.
    #[must_use]
    pub fn is_lost(&self) -> bool {
        self.inner.is_lost()
    }

    /// Last slot index Byard chose to draw on the render thread, if any.
    #[must_use]
    pub fn active_slot(&self) -> Option<usize> {
        self.inner.lock_state().active_slot
    }
}
