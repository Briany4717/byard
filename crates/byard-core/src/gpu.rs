//! Tracked GPU memory accounting by allocation kind (RFC-0072 §1).
//!
//! Every `wgpu::Buffer`, `wgpu::Texture`, and estimated swapchain allocation in
//! the engine goes through [`Tracked<T>`], which adds the allocation's byte
//! size to an atomic counter for its [`Kind`] on creation and subtracts it on
//! drop. The counters are read by tests, telemetry, and memory-pressure
//! trimming.

use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};

use wgpu::util::DeviceExt as _;

/// What kind of engine resource a GPU allocation belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum Kind {
    /// Estimated swapchain buffers from surface configuration (`width * height * 4 * latency`).
    Swapchain = 0,
    /// Persistent off-screen colour and depth targets for incremental redraw.
    RedrawTarget = 1,
    /// The shared persistent instance arena buffer (RFC-0033).
    InstanceArena = 2,
    /// The glyph atlas owned by the text pipeline.
    GlyphAtlas = 3,
    /// The MSDF vector icon atlas.
    VectorAtlas = 4,
    /// Decoded image textures held in the image cache.
    ImageCache = 5,
    /// Scratch and intermediate layer textures (opacity groups, backdrop blur, clip masks).
    Layers = 6,
    /// General engine textures not belonging to a dedicated cache.
    Textures = 7,
    /// Staging, uniform, and query buffers owned by the encoder.
    Staging = 8,
    /// Buffers and textures allocated for package-registered pipelines (RFC-0039).
    Package = 9,
}

impl Kind {
    /// Total number of [`Kind`] variants.
    pub const COUNT: usize = 10;

    /// Every [`Kind`] in declaration order.
    pub const ALL: [Self; Self::COUNT] = [
        Self::Swapchain,
        Self::RedrawTarget,
        Self::InstanceArena,
        Self::GlyphAtlas,
        Self::VectorAtlas,
        Self::ImageCache,
        Self::Layers,
        Self::Textures,
        Self::Staging,
        Self::Package,
    ];

    /// Short identifier matching RFC-0072 §1.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Swapchain => "swapchain",
            Self::RedrawTarget => "redraw_target",
            Self::InstanceArena => "instance_arena",
            Self::GlyphAtlas => "glyph_atlas",
            Self::VectorAtlas => "vector_atlas",
            Self::ImageCache => "image_cache",
            Self::Layers => "layers",
            Self::Textures => "textures",
            Self::Staging => "staging",
            Self::Package => "package",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// Atomic byte counters indexed by [`Kind`].
pub struct Counters {
    by_kind: [AtomicU64; Kind::COUNT],
}

impl Counters {
    /// Creates a zero-initialised set of counters.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            by_kind: [const { AtomicU64::new(0) }; Kind::COUNT],
        }
    }

    fn add(&self, kind: Kind, bytes: u64) {
        if bytes > 0 {
            self.by_kind[kind.index()].fetch_add(bytes, Ordering::Relaxed);
        }
    }

    fn sub(&self, kind: Kind, bytes: u64) {
        if bytes > 0 {
            self.by_kind[kind.index()].fetch_sub(bytes, Ordering::Relaxed);
        }
    }

    /// Bytes currently live for `kind`.
    #[must_use]
    pub fn get(&self, kind: Kind) -> u64 {
        self.by_kind[kind.index()].load(Ordering::Relaxed)
    }

    /// Point-in-time snapshot of every counter.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            swapchain: self.get(Kind::Swapchain),
            redraw_target: self.get(Kind::RedrawTarget),
            instance_arena: self.get(Kind::InstanceArena),
            glyph_atlas: self.get(Kind::GlyphAtlas),
            vector_atlas: self.get(Kind::VectorAtlas),
            image_cache: self.get(Kind::ImageCache),
            layers: self.get(Kind::Layers),
            textures: self.get(Kind::Textures),
            staging: self.get(Kind::Staging),
            package: self.get(Kind::Package),
        }
    }
}

impl Default for Counters {
    fn default() -> Self {
        Self::new()
    }
}

static GLOBAL: Counters = Counters::new();

/// Point-in-time breakdown of tracked GPU bytes across every [`Kind`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Estimated swapchain buffers (`swapchain`).
    pub swapchain: u64,
    /// Persistent incremental-redraw targets (`redraw_target`).
    pub redraw_target: u64,
    /// Persistent instance arena buffer (`instance_arena`).
    pub instance_arena: u64,
    /// Glyph atlas textures (`glyph_atlas`).
    pub glyph_atlas: u64,
    /// MSDF vector atlas texture (`vector_atlas`).
    pub vector_atlas: u64,
    /// Cached decoded images (`image_cache`).
    pub image_cache: u64,
    /// Layer, blur, and mask scratch textures (`layers`).
    pub layers: u64,
    /// General engine textures (`textures`).
    pub textures: u64,
    /// Encoder uniform, staging, and query buffers (`staging`).
    pub staging: u64,
    /// Package shader textures and buffers (`package`).
    pub package: u64,
}

impl Snapshot {
    /// Sum of tracked GPU bytes across every kind.
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.swapchain
            + self.redraw_target
            + self.instance_arena
            + self.glyph_atlas
            + self.vector_atlas
            + self.image_cache
            + self.layers
            + self.textures
            + self.staging
            + self.package
    }

    /// Bytes recorded for `kind` in this snapshot.
    #[must_use]
    pub const fn get(&self, kind: Kind) -> u64 {
        match kind {
            Kind::Swapchain => self.swapchain,
            Kind::RedrawTarget => self.redraw_target,
            Kind::InstanceArena => self.instance_arena,
            Kind::GlyphAtlas => self.glyph_atlas,
            Kind::VectorAtlas => self.vector_atlas,
            Kind::ImageCache => self.image_cache,
            Kind::Layers => self.layers,
            Kind::Textures => self.textures,
            Kind::Staging => self.staging,
            Kind::Package => self.package,
        }
    }
}

/// Snapshot of the process-wide GPU memory counters.
#[must_use]
pub fn snapshot() -> Snapshot {
    GLOBAL.snapshot()
}

/// Currently tracked GPU bytes for `kind` across the process.
#[must_use]
pub fn bytes(kind: Kind) -> u64 {
    GLOBAL.get(kind)
}

/// Total currently tracked GPU bytes across all kinds.
#[must_use]
pub fn total_bytes() -> u64 {
    GLOBAL.snapshot().total()
}

/// A GPU resource (or byte estimate) whose byte size is added to its [`Kind`]
/// counter on creation and subtracted on drop.
pub struct Tracked<T> {
    inner: T,
    kind: Kind,
    bytes: u64,
    counters: &'static Counters,
}

impl<T> Tracked<T> {
    /// Wraps an existing resource or opaque owner, recording `bytes` under `kind`.
    pub fn new(kind: Kind, inner: T, bytes: u64) -> Self {
        Self::new_in(&GLOBAL, kind, inner, bytes)
    }

    /// Wraps `inner` against an explicit [`Counters`] instance (used by tests).
    pub fn new_in(counters: &'static Counters, kind: Kind, inner: T, bytes: u64) -> Self {
        counters.add(kind, bytes);
        Self {
            inner,
            kind,
            bytes,
            counters,
        }
    }

    /// Updates the tracked byte size in place (for reconfigured swapchains or
    /// opaque objects whose size changed).
    pub fn resize(&mut self, new_bytes: u64) {
        if new_bytes >= self.bytes {
            self.counters.add(self.kind, new_bytes - self.bytes);
        } else {
            self.counters.sub(self.kind, self.bytes - new_bytes);
        }
        self.bytes = new_bytes;
    }

    /// Borrows the wrapped resource (also usable in `const fn`).
    #[must_use]
    pub const fn get(&self) -> &T {
        &self.inner
    }

    /// Which [`Kind`] this allocation is accounted under.
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// Byte size currently charged to this allocation's counter.
    #[must_use]
    pub const fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Tracked<wgpu::Buffer> {
    /// Creates a `wgpu::Buffer` via `device.create_buffer` and tracks its size.
    #[must_use]
    pub fn buffer(device: &wgpu::Device, kind: Kind, desc: &wgpu::BufferDescriptor<'_>) -> Self {
        let buf = device.create_buffer(desc);
        Self::new(kind, buf, desc.size)
    }

    /// Creates a `wgpu::Buffer` via `device.create_buffer_init` and tracks its size.
    #[must_use]
    pub fn buffer_init(
        device: &wgpu::Device,
        kind: Kind,
        desc: &wgpu::util::BufferInitDescriptor<'_>,
    ) -> Self {
        let len = u64::try_from(desc.contents.len()).unwrap_or(u64::MAX);
        // `create_buffer_init` rounds non-empty buffers up to `COPY_BUFFER_ALIGNMENT` (4).
        let align = wgpu::COPY_BUFFER_ALIGNMENT;
        let bytes = if len == 0 {
            0
        } else {
            len.div_ceil(align) * align
        };
        let buf = device.create_buffer_init(desc);
        Self::new(kind, buf, bytes)
    }
}

impl Tracked<wgpu::Texture> {
    /// Creates a `wgpu::Texture` via `device.create_texture` and tracks its byte size.
    #[must_use]
    pub fn texture(device: &wgpu::Device, kind: Kind, desc: &wgpu::TextureDescriptor<'_>) -> Self {
        let bytes = texture_bytes(desc);
        let tex = device.create_texture(desc);
        Self::new(kind, tex, bytes)
    }
}

impl Tracked<()> {
    /// Records a standalone byte estimate (such as a surface swapchain) without
    /// a `wgpu` handle of its own.
    #[must_use]
    pub fn estimate(kind: Kind, bytes: u64) -> Self {
        Self::new(kind, (), bytes)
    }
}

impl<T> Deref for Tracked<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl<T> DerefMut for Tracked<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl<T> Drop for Tracked<T> {
    fn drop(&mut self) {
        self.counters.sub(self.kind, self.bytes);
    }
}

/// Estimates the swapchain memory for a `wgpu::SurfaceConfiguration` per RFC-0072 §1:
/// `width * height * 4 * frames_in_flight`.
#[must_use]
pub fn swapchain_bytes(config: &wgpu::SurfaceConfiguration) -> u64 {
    let latency = u64::from(config.desired_maximum_frame_latency.max(1));
    u64::from(config.width) * u64::from(config.height) * 4 * latency
}

/// Computes the byte size of a `wgpu::TextureDescriptor` from its extent,
/// mip levels, sample count, and pixel format.
#[must_use]
pub fn texture_bytes(desc: &wgpu::TextureDescriptor<'_>) -> u64 {
    let bpp = format_bytes_per_pixel(desc.format);
    let layers = u64::from(desc.size.depth_or_array_layers.max(1));
    let samples = u64::from(desc.sample_count.max(1));
    let mips = desc.mip_level_count.max(1);
    let mut w = u64::from(desc.size.width.max(1));
    let mut h = u64::from(desc.size.height.max(1));
    let mut total = 0_u64;
    for _ in 0..mips {
        total = total.saturating_add(w * h * layers * samples * bpp);
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    total
}

fn format_bytes_per_pixel(format: wgpu::TextureFormat) -> u64 {
    match format {
        wgpu::TextureFormat::R8Unorm
        | wgpu::TextureFormat::R8Snorm
        | wgpu::TextureFormat::R8Uint
        | wgpu::TextureFormat::R8Sint => 1,
        wgpu::TextureFormat::Depth16Unorm => 2,
        wgpu::TextureFormat::Depth24Plus
        | wgpu::TextureFormat::Depth24PlusStencil8
        | wgpu::TextureFormat::Depth32Float => 4,
        other => u64::from(other.block_copy_size(None).unwrap_or(4)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracked_adds_on_create_and_subtracts_on_drop() {
        static COUNTERS: Counters = Counters::new();
        let a = Tracked::new_in(&COUNTERS, Kind::InstanceArena, 1_u8, 4096);
        let b = Tracked::new_in(&COUNTERS, Kind::RedrawTarget, 2_u8, 8192);
        assert_eq!(COUNTERS.get(Kind::InstanceArena), 4096);
        assert_eq!(COUNTERS.get(Kind::RedrawTarget), 8192);
        assert_eq!(COUNTERS.snapshot().total(), 12288);

        drop(a);
        assert_eq!(COUNTERS.get(Kind::InstanceArena), 0);
        assert_eq!(COUNTERS.get(Kind::RedrawTarget), 8192);

        drop(b);
        assert_eq!(COUNTERS.snapshot().total(), 0);
    }

    #[test]
    fn tracked_resize_adjusts_delta_both_ways() {
        static COUNTERS: Counters = Counters::new();
        let mut x = Tracked::new_in(&COUNTERS, Kind::Swapchain, (), 1000);
        assert_eq!(COUNTERS.get(Kind::Swapchain), 1000);
        x.resize(2500);
        assert_eq!(COUNTERS.get(Kind::Swapchain), 2500);
        x.resize(400);
        assert_eq!(COUNTERS.get(Kind::Swapchain), 400);
        drop(x);
        assert_eq!(COUNTERS.get(Kind::Swapchain), 0);
    }

    #[test]
    fn texture_bytes_accounts_for_format_layers_and_samples() {
        let rgba = wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 256,
                height: 256,
                depth_or_array_layers: 4,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        };
        assert_eq!(texture_bytes(&rgba), 256 * 256 * 4 * 4);

        let msaa_r8 = wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 100,
                height: 50,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 4,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        };
        assert_eq!(texture_bytes(&msaa_r8), 100 * 50 * 4);
    }
}
