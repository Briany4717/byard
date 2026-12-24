//! # Encoder
//!
//! Multi-pipeline `wgpu` command dispatch.
//!
//! This subsystem owns the specialised render pipelines compiled at startup:
//!
//! - **`SolidBox`**, Axis-aligned rectangles with solid fill **and per-corner
//!   `border-radius` via an analytical SDF**. A single instanced pipeline
//!   handles both plain and rounded rectangles with zero extra GPU state
//!   switches, because the radius parameters are part of the per-instance vertex
//!   data rather than a pipeline variant.
//! - **`DecoratedBox`**, Rectangles with gradients, box-shadows, an inner
//!   border and opacity ([`decorated_box`]). A box is promoted to it only when
//!   one of those is non-trivial.
//! - **`Light`**, The edge of a piece that holds light ([`light`]), drawn
//!   among the decorated boxes.
//! - **`Ripple`**, The Material ink reveal ([`ripple`]).
//! - **`CanvasShape`**, Arcs, circles, lines and rectangles by their analytic
//!   signed-distance functions ([`canvas_shape`]), and **`CanvasFill`**, filled
//!   paths as tessellated meshes ([`canvas_fill`]).
//! - **`TextureSampler`**, UV-mapped quads for decoded images ([`texture_sampler`]).
//! - **`VectorMSDF`**, Icons and vector glyphs from an MSDF atlas ([`vector_msdf`]).
//! - **`TextGlyph`**, Text rendering via a `glyphon` glyph atlas ([`text_glyph`]).
//! - **Backdrop blur** ([`backdrop`]) and **opacity groups** ([`group`]), which
//!   split the UI pass to sample or composite what was drawn before them.
//! - Any pipeline a package registers ([`package_shader`], RFC-0039).
//!
//! Primitives are batched into Z-bins (stacking contexts) and ordered first by
//! pipeline, then by local Z-index, to minimise GPU context switches.
//!
//! Pipeline creation is wrapped in `Device::push_error_scope` (returns an
//! `ErrorScopeGuard` in wgpu 28+) and `scope.pop().await` with
//! `ErrorFilter::Validation`. Failures are surfaced as
//! [`ByardError::PipelineCompilation`]
//!, the engine never panics on a GPU error.
//!
//! # Where the encode time actually goes (RFC-0030 §I1)
//!
//! `encode.frame` used to be a single row on the `byard dev` readout, and the
//! standing assumption about it, including in RFC-0033's summary, was that
//! it was dominated by the per-frame `create_buffer_init` calls each pipeline
//! made. It was not. Measured before either RFC landed, on Apple M2, debug
//! build with `telemetry`, steady state:
//!
//! | Scope | the profiling example of then | 12 wrapping paragraphs |
//! |---|---|---|
//! | `encode.frame` (inclusive) | 6.55 ms | 45.78 ms |
//! | ↳ `encode.glyphs` | **5.69 ms (84 %)** | **45.13 ms (98 %)** |
//! | ↳ `encode.passes` (inclusive) | 0.25 ms | 0.17 ms |
//! | ↳↳ `encode.buffers` (Σ) | 0.23 ms (3.4 %) | 0.15 ms (0.3 %) |
//! | ↳ `encode.uploads` | 0.00 ms | 0.00 ms |
//!
//! **The encoder's cost is glyph shaping.** And it is paid for text that did
//! not change: the second scene alters exactly one value per frame, a
//! rotation angle, which touches no text at all, yet every paragraph is
//! re-shaped, because the interpreter emits every [`TextLine`] with
//! `dirty: true` and the text pipeline has no other signal to go on. That is
//! the encoder-side price of the dirty set described in RFC-0001 §2.2 not
//! existing yet (see `0001-erratum-memory-and-dirty-model.md` and RFC-0032).
//!
//! Two consequences for anyone optimising here:
//!
//! - Removing per-frame buffer creation (RFC-0033, landed) was worth doing on
//!   determinism grounds, the engine should not allocate and free GPU
//!   resources at the display rate, but it was a **0.1–0.2 ms** change, not a
//!   5 ms one. Do not cite it as a frame-time fix.
//! - The 84–98 % term is now handled by RFC-0032's dirty set: a `TextLine`
//!   that did not change is reported clean and is never re-shaped. On the
//!   text-heavy scene above that took `encode.glyphs` from 45.1 ms to 2.0 ms.
//! - `encode.buffers` is now a **single sample per frame** covering the whole
//!   staging pass. It was one per draw group before the arena, and never one
//!   per allocation: [`crate::telemetry::SampleBlock::self_ns`] recovers direct
//!   children from a bounded scan, so a per-iteration scope inside a loop over
//!   an unbounded primitive list would make the *parent's* self-time wrong on
//!   exactly the frames worth reading.

pub mod backdrop;
pub mod canvas_fill;
mod canvas_records;
pub mod canvas_shape;
pub mod clip_mask;
pub mod decorated_box;
mod device_loss;
#[cfg(feature = "external-textures")]
pub mod external_texture;
pub(crate) mod fill_edges;
mod frame_texture;
pub mod gpu_timer;
pub mod group;
pub mod instance_arena;
pub mod light;
pub mod package_shader;
pub mod persistent_texture;
pub mod pipeline;
pub(crate) mod present;
pub mod ripple;
pub mod text_glyph;
pub mod texture_quad;
pub mod texture_sampler;
pub mod variation_glyphs;
pub mod vector_msdf;
mod wgsl;

pub use gpu_timer::GpuTimer;

/// Name of the single GPU pass this codebase currently times (RFC-0013 §"GPU
/// timing"): `SolidBox`, `DecoratedBox`, `TextureSampler`, `VectorMSDF`,
/// `CanvasShape`, and `TextGlyph` all draw within one `wgpu::RenderPass` (see
/// `draw_ui_pass`), so, unlike the RFC's four-pipeline illustration,
/// there is exactly one pass boundary to time today. Per-pipeline GPU timing
/// needs the encoder to split that pass first; tracked as a follow-up, not
/// attempted here.
pub const GPU_UI_PASS_SCOPE: &str = "gpu.ui_pass";

use std::sync::Arc;

use bytemuck;

use crate::ByardError;
use crate::frame::{
    AtlasUpload, BackdropInstance, LayerMark, Rect, RenderFrame, RippleInstance, Transform,
    VectorInstance, Viewport,
};
use text_glyph::{TextGlyphPipeline, TextLine};
use vector_msdf::VectorAtlas;

/// Re-exported from [`crate::frame`], the canonical definition now lives
/// there so the Logic thread can populate [`RenderFrame::instances`] without
/// importing from the Encoder subsystem (RFC-0001 §9).
pub use crate::frame::BoxInstance;

/// Re-exported so the engine's render-thread drain can downcast the
/// type-erased I/O result back to a decoded image and hand it to
/// [`EncoderSubsystem::apply_decoded`].
pub use texture_sampler::DecodedImage;

/// The async-decode plumbing the engine hands the encoder, cloned out of
/// `Relay`: a Tokio handle to spawn the blocking `image::open` decode on, and
/// the type-erased result sender those tasks report back through. Held as a
/// plain struct (not a `relay` import) so the encoder never depends on the
/// relay subsystem (RFC-0001 §9: subsystems meet only at `frame.rs`).
struct IoContext {
    handle: crate::task::Handle,
    tx: texture_sampler::DecodeResultSender,
}

impl BoxInstance {
    /// Returns the `wgpu` vertex buffer layout for the instance buffer.
    ///
    /// Step mode is [`wgpu::VertexStepMode::Instance`], the GPU advances one
    /// entry per drawn rectangle, not per vertex of the shared unit quad.
    #[must_use]
    pub fn layout() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                // rect: [x, y, w, h]
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x4,
                },
                // color: [r, g, b, a]
                wgpu::VertexAttribute {
                    offset: 16,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32x4,
                },
                // radii: [tl, tr, br, bl]
                wgpu::VertexAttribute {
                    offset: 32,
                    shader_location: 3,
                    format: wgpu::VertexFormat::Float32x4,
                },
                // transform.translate
                wgpu::VertexAttribute {
                    offset: 48,
                    shader_location: 4,
                    format: wgpu::VertexFormat::Float32x2,
                },
                // transform.scale
                wgpu::VertexAttribute {
                    offset: 56,
                    shader_location: 5,
                    format: wgpu::VertexFormat::Float32x2,
                },
                // transform.rotate
                wgpu::VertexAttribute {
                    offset: 64,
                    shader_location: 6,
                    format: wgpu::VertexFormat::Float32,
                },
                // transform.origin
                wgpu::VertexAttribute {
                    offset: 68,
                    shader_location: 7,
                    format: wgpu::VertexFormat::Float32x2,
                },
                // transform.opacity
                wgpu::VertexAttribute {
                    offset: 76,
                    shader_location: 8,
                    format: wgpu::VertexFormat::Float32,
                },
                // smooth (RFC-0031 §S1). Location 10, not 9: the parallel
                // draw-order depth buffer already owns 9 (`solid_depth_layout`).
                wgpu::VertexAttribute {
                    offset: 80,
                    shader_location: 10,
                    format: wgpu::VertexFormat::Float32,
                },
            ],
        }
    }
}

/// Vertices of the shared unit quad (two triangles via `TriangleStrip`).
///
/// All rectangle instances share this single buffer. The vertex shader scales
/// and translates the quad to match each instance's `rect` field.
const QUAD_VERTICES: &[f32] = &[
    0.0, 0.0, // Top-Left
    1.0, 0.0, // Top-Right
    0.0, 1.0, // Bottom-Left
    1.0, 1.0, // Bottom-Right
];

/// Names one surface's state inside an [`EncoderSubsystem`] (RFC-0068 §5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TargetKey(u64);

/// The off-screen incremental-redraw textures owned by one [`TargetState`].
///
/// Dropped after a hidden surface's grace period (RFC-0072 §3) and recreated
/// full-size on the first frame after reveal, which forces a full redraw.
struct PersistentTarget {
    /// Retained colour target that `LoadOp::Load` + scissor draws land on,
    /// counted under [`crate::gpu::Kind::RedrawTarget`] while it lives.
    color: crate::gpu::Tracked<wgpu::Texture>,
    /// Cached view of `color`.
    view: wgpu::TextureView,
    /// Frame-local draw-order depth buffer (RFC-0011), sized to match `color`
    /// and counted with it.
    depth: DepthTarget,
    /// Whether a depth buffer that lives for one pass takes no memory here: a
    /// GPU that draws in tiles keeps it in the tile.
    tiled: bool,
}

/// A draw-order depth buffer.
pub(super) struct DepthTarget {
    texture: crate::gpu::Tracked<wgpu::Texture>,
    view: wgpu::TextureView,
    /// Whether it has no memory of its own, but for what a pass draws in the
    /// GPU's tiles.
    brief: bool,
}

impl PersistentTarget {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat, phys_w: u32, phys_h: u32) -> Self {
        let (color, view) = create_persistent_target(device, format, phys_w, phys_h);
        let tiled = device.adapter_info().transient_saves_memory;
        Self {
            color,
            view,
            depth: DepthTarget::new(
                device,
                crate::gpu::Kind::RedrawTarget,
                (phys_w, phys_h),
                tiled,
            ),
            tiled,
        }
    }

    /// Has the depth buffer the next frame needs: one with memory when the frame
    /// has more geometry than a tile is sure to take.
    fn ready_depth(&mut self, device: &wgpu::Device, brief: bool) {
        let brief = brief && self.tiled;
        if self.depth.brief != brief {
            let size = (self.color.width(), self.color.height());
            self.depth = DepthTarget::new(device, crate::gpu::Kind::RedrawTarget, size, brief);
        }
    }

    /// The bytes it holds.
    fn bytes(&self) -> u64 {
        self.color.bytes() + self.depth.texture.bytes()
    }
}

/// The most things and vertices of paths a frame draws for its depth buffer to
/// stay in the tiles. A GPU that runs out of room for the geometry of a pass
/// draws it in parts, and cannot when that buffer has no memory
/// (`MTLCommandBufferErrorMemoryless`). Far from where that is, and far over
/// what an interface draws.
const BRIEF_DEPTH_GEOMETRY: usize = 1 << 17;

/// Everything one surface keeps between frames: the persistent target
/// incremental redraw draws into, what the last frame drew (so the next one can
/// erase exactly what changed), its size and scale, and its share of the text
/// pipeline (the shaped-line cache and the glyph viewport).
///
/// What is *not* here is shared by every surface: the device, the pipelines, the
/// shader modules, the samplers, the glyph, image and MSDF atlases, and the
/// scratch the encode path reuses from frame to frame (the instance arena, the
/// clip table, the viewport uniform). That scratch is rewritten for each frame
/// and each frame is submitted before the next is encoded, so surfaces take
/// turns with it.
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct TargetState {
    key: TargetKey,
    /// The viewport uniform for this surface (logical pixels), written to the
    /// shared uniform buffer whenever this surface becomes the one drawn.
    viewport: Viewport,
    /// This surface's text state while it is parked; `None` while it is the
    /// bound one, whose text state is the pipeline's.
    text: Option<text_glyph::TextTarget>,
    /// DPI scale factor, derived once per resize from the OS-reported value.
    ///
    /// Stored here so `encode_frame` can pass it to `TextGlyphPipeline::prepare`
    /// without requiring the caller to supply it per-frame.
    scale_factor: f32,
    /// Set by [`update_viewport`](EncoderSubsystem::update_viewport) and
    /// consumed (cleared) by [`encode_frame`](EncoderSubsystem::encode_frame).
    ///
    /// Forces `TextGlyphPipeline::prepare` to re-prepare even when no text
    /// content has changed, necessary after a viewport resize because glyphon's
    /// `Viewport` resolution changed.
    viewport_dirty: bool,
    /// Persistent off-screen colour and depth targets that incremental
    /// (scissored) draws actually land on. `None` once released after a hidden
    /// surface's grace period (RFC-0072 §3); recreated lazily on the next
    /// draw, which forces a full redraw.
    persistent: Option<PersistentTarget>,
    /// Physical-pixel width of the persistent target.
    phys_w: u32,
    /// Physical-pixel height of the persistent target.
    phys_h: u32,
    /// `true` when the next [`encode_frame`](EncoderSubsystem::encode_frame)
    /// must draw everything, ignoring per-`TextLine` dirty bits.
    ///
    /// Set on construction (nothing has been drawn into `persistent_color`
    /// yet) and whenever the surface is resized (the recreated texture's
    /// contents are undefined). Cleared at the end of every `encode_frame`
    /// call. This is intentionally independent of `EvaluatorTick`'s dirty
    /// collection: a freshly registered `Signal` reports an empty dirty set
    /// on its very first collection (nothing has mutated yet), so relying on
    /// `TextLine::dirty` alone would mean the first frame draws nothing.
    needs_full_redraw: bool,
    /// Number of `BoxInstance`s passed to the previous `encode_frame` call.
    ///
    /// `BoxInstance`s carry no per-instance dirty bit (nothing in the current
    /// codebase mutates a `BoxInstance` after construction), so a *count*
    /// change is the only structural signal
    /// available that the instance list changed shape. A mismatch forces a
    /// full redraw so a future caller that does start mutating the instance
    /// list cannot silently lose a newly added box to the scissor rect.
    last_instance_count: usize,
    /// Number of `TextLine`s passed to the previous `encode_frame` call, for
    /// the same structural-change reasoning as
    /// [`last_instance_count`](Self::last_instance_count).
    last_text_count: usize,
    /// Digest of the previous frame's native-view batches (RFC-0039; see the
    /// digest-completeness rule on [`crate::frame::PaintDigest`]).
    ///
    /// A native batch carries no dirty bit, because its instances are a
    /// package's own type and nothing here can read one out of them. The bytes
    /// are the dirty bit: if they differ from last frame's, the widget's
    /// pixels differ, and the frame repaints.
    last_native_digest: u64,
    /// Per-line bounding boxes (logical pixels) from the previous
    /// `encode_frame` call, positionally aligned with that call's `texts`
    /// slice.
    ///
    /// A dirty line's scissor contribution must cover **both** its current
    /// bounds and its bounds from the previous frame: if a line shrinks or
    /// moves, its old footprint can fall entirely outside the new bounds,
    /// leaving stale ink permanently outside the scissor rect (and
    /// therefore never cleared). See [`dirty_text_bounds`].
    last_text_bounds: Vec<Rect>,
    /// Per-`BoxInstance` bounding boxes from the previous `encode_frame` call,
    /// positionally aligned with that call's `instances` slice. Mirrors
    /// [`last_text_bounds`](Self::last_text_bounds) for the solid-box pipeline
    /// so a moved/shrunk box still clears its old footprint.
    last_box_bounds: Vec<Rect>,
    /// Per-`DecoratedBox` bounding boxes from the previous call, aligned
    /// with that call's `decorated` slice. Same shrink/move-safety contract.
    last_decorated_bounds: Vec<Rect>,
    /// Previous-frame bounds of every `CanvasShape` (RFC-0020), for the
    /// incremental dirty-scissor union, same contract as
    /// [`last_decorated_bounds`](Self::last_decorated_bounds).
    last_canvas_bounds: Vec<Rect>,
    /// Previous-frame bounds of every `RippleInstance` (RFC-0023), for the
    /// incremental dirty-scissor union. A ripple animates every frame it is
    /// alive (all instances are treated dirty, like solids) and its element
    /// rect must keep repainting until the last frame *after* it fades, the
    /// previous-bounds union is what erases the final frame of ink.
    last_ripple_bounds: Vec<Rect>,
    /// Previous-frame bounds of every `BackdropInstance` (RFC-0023 §2), same
    /// contract. A backdrop re-samples the scene behind it whenever anything
    /// in the frame changed, so its pane is treated always-dirty like solids.
    last_backdrop_bounds: Vec<Rect>,
    /// Per-`TextureSampler` bounding boxes from the previous call,
    /// aligned with that call's `textures` slice.
    last_texture_bounds: Vec<Rect>,
    /// The [`RenderFrame::version`] (the relay's publish sequence number) of
    /// the last frame rendered via
    /// [`encode_frame_from_relay`](Self::encode_frame_from_relay).
    ///
    /// Diagnostic only. It used to drive a forced full redraw whenever the
    /// sequence jumped, on the reasoning that a skipped frame's dirty bits
    /// were lost; `Relay::publish` now merges those bits forward instead, so
    /// nothing is lost and nothing needs compensating. Kept because "which
    /// published frame is on screen" is the first thing anyone debugging a
    /// stale-frame report wants to know.
    last_relay_version: u64,
    /// Whether the last encoded frame was drawn under an incremental scissor
    /// rather than as a full redraw (RFC-0001 §3.3).
    ///
    /// The third of the audit's inert incremental layers, made assertable: a
    /// frame that changed one colour must not repaint the window, and there is
    /// no way to see that from a timing.
    last_frame_scissored: bool,
    /// Whether the last encoded frame redrew everything (RFC-0001 §3.3), the
    /// other half of [`last_frame_scissored`](Self::last_frame_scissored).
    last_frame_full_redraw: bool,
}

/// Owns all wgpu resources for the `SolidBox` render pipeline.
///
/// Initialised once via [`EncoderSubsystem::init`]. Holds `Arc` handles to
/// the device and queue so the render thread can submit commands without
/// locking the logic thread.
// The four bools (`viewport_dirty`, `needs_full_redraw`, `blur_auto_capable`,
// `gpu_timing_pending`) are orthogonal, independently-set flags owned by
// different subsystem concerns, folding them into a state machine would
// invent states that cannot exist and couple concerns RFC-0001 §9 keeps
// apart, so the lint's suggestion does not apply here.
#[allow(clippy::struct_excessive_bools)]
pub struct EncoderSubsystem {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    /// The ordered set of pipelines this frame draws through (RFC-0039).
    ///
    /// Core pipelines are registered here at startup through the same call a
    /// package's pipeline uses, which is the whole of what RFC-0039 changes at
    /// this level: the set is data, iterated in a declared order (draw order is
    /// declared, never incidental), rather than a sequence of names written
    /// into the pass.
    pipelines: pipeline::PipelineRegistry,
    /// No-blend variant of `SolidBox`'s pipeline, used only to paint a fully
    /// transparent "clear quad" over a dirty rect before it is repainted.
    ///
    /// `render_pipeline`'s `ALPHA_BLENDING` state means
    /// `dst_new = src.rgb * src.a + dst.rgb * (1 - src.a)`, wherever a
    /// fragment's alpha is 0 (most of a glyph's bounding box, since
    /// letterforms are sparse), the destination is left **unchanged**.
    /// Combined with `LoadOp::Load` on an incremental frame, that means old
    /// ink can never be erased by simply redrawing new content with
    /// standard "over" blending.
    /// `clear_pipeline` uses `blend: None`, so the fragment shader's output
    /// unconditionally **replaces** the destination regardless of its
    /// alpha, making it possible to genuinely wipe a rect.
    clear_pipeline: wgpu::RenderPipeline,
    quad_buffer: crate::gpu::Tracked<wgpu::Buffer>,
    viewport_buffer: crate::gpu::Tracked<wgpu::Buffer>,
    /// The frame's clip table, as the fragment shaders read it (RFC-0037 clip
    /// masks). One 256-byte-aligned entry per clip, selected by the dynamic
    /// offset the clip-run walker sets; entry 0 is the "no clip" sentinel, so
    /// an unclipped draw costs one offset and no branch the others do not
    /// already pay.
    ///
    /// Grow-only, like every other per-frame buffer here.
    clip_buffer: crate::gpu::Tracked<wgpu::Buffer>,
    /// How many aligned entries [`clip_buffer`](Self::clip_buffer) can hold.
    clip_capacity: u32,
    /// The coverage strip for `clip(path)` (RFC-0037), bound beside the clip
    /// table so every clippable pipeline can sample it.
    clip_masks: clip_mask::ClipMaskAtlas,
    /// The opacity-group target and composite (RFC-0011 T4).
    groups: group::GroupCompositor,
    viewport_bind_group: wgpu::BindGroup,
    /// Kept so the bind group can be rebuilt when the clip buffer grows.
    viewport_layout: wgpu::BindGroupLayout,
    /// Text rendering pipeline, shares the UI render pass with `SolidBox`.
    text_pipeline: TextGlyphPipeline,
    /// Texture+sampler bind group layout (group 1) for `texture_pipeline`.
    texture_bind_group_layout: wgpu::BindGroupLayout,
    /// Shared linear sampler for all sampled images.
    image_sampler: wgpu::Sampler,
    /// Path-keyed cache of decoded image textures.
    texture_cache: texture_sampler::TextureCache,
    /// Persistent textures native views own across frames, and their
    /// per-view accounting (RFC-0069 §10a).
    persistent_textures: persistent_texture::PersistentTextureStore,
    /// Imported external textures and swap chains (RFC-0069 §10b).
    #[cfg(feature = "external-textures")]
    external_textures: external_texture::ExternalTextureStore,
    /// Detected backend capability for importing external textures.
    #[cfg(feature = "external-textures")]
    external_support: crate::render::ExternalSupport,
    /// Whether the device is lost, and who is told.
    device_lost: Arc<device_loss::DeviceLoss>,
    /// Producer notifications due when the latest encoded frame finishes.
    /// Delivered by `Queue::on_submitted_work_done` in `submit`.
    #[cfg(feature = "external-textures")]
    pending_external_completions: Vec<(
        Arc<crate::render::external::ExternalChainInner>,
        usize,
        external_texture::BufferCompletion,
    )>,
    /// Reports evicted persistent textures to the logic thread, which hands
    /// them to the views that owned them (RFC-0069 §10a). `None` until
    /// [`set_texture_lost_sender`](Self::set_texture_lost_sender), so a bare
    /// encoder (tests) evicts without a receiver.
    texture_lost_tx: Option<crossbeam_channel::Sender<crate::render::TextureLost>>,
    /// `VectorMSDF` pipeline (RFC-0009 §1, the fifth pipeline), samples
    /// [`vector_atlas`](Self::vector_atlas) to draw crisp monochrome icons.
    /// `CanvasShape` pipeline (RFC-0020, the sixth pipeline), analytic-SDF
    /// arcs/circles/lines/rects from `Canvas` shape commands. Shares the
    /// viewport bind group (group 0); transparent geometry, so it tests but
    /// never writes the draw-order depth buffer (RFC-0017 split).
    /// The `CanvasShape` pipeline's shape-record binding (RFC-0031 §S4).
    canvas_records: canvas_records::CanvasRecords,
    /// Draws the finished picture on surfaces that cannot be copied to.
    presenter: Option<present::Presenter>,
    /// `Ripple` pipeline (RFC-0023, the seventh pipeline), the Material ink
    /// reveal: an expanding, fading circle clipped in-shader to its element's
    /// rounded rect, composited with premultiplied-alpha "over" blending (so
    /// ink works on light and dark surfaces alike). Shares the viewport bind
    /// group (group 0); transparent geometry, so it tests but never writes
    /// the draw-order depth buffer (RFC-0017 split).
    /// Backdrop-blur pipelines (RFC-0023 §2, the eighth pipeline pair): the
    /// off-screen blur passes plus the in-pass frosted-glass composite.
    backdrop_pipelines: backdrop::BackdropPipelines,
    /// Per-backdrop-slot blur scratch textures, cached across frames and
    /// recreated only when a pane's region size changes.
    blur_scratch: backdrop::ScratchCache,
    /// Whether the `blur_quality: auto` tier runs at the capable 0.5× base
    /// resolution on this device (RFC-0023 resolved question "blur quality
    /// tiers"; the kernel is always the separable Gaussian, tiers differ in
    /// resolution only). Set by the engine from the adapter probe
    /// ([`set_blur_auto_capable`](Self::set_blur_auto_capable)); defaults to
    /// the cheap 0.25× tier, so a bare encoder (tests) is deterministic.
    blur_auto_capable: bool,
    /// The MSDF atlas: an array texture uploaded to by the JIT/AOT paths via
    /// [`RenderFrame::atlas_uploads`] (RFC-0009 §2-C: no worker writes the GPU
    /// directly, this is the only place `Queue::write_texture` is called for
    /// it).
    vector_atlas: VectorAtlas,
    /// Kept so [`VectorAtlas`] can rebuild its bind group when it grows with new
    /// uploads, or shrinks on critical memory pressure.
    vector_atlas_layout: wgpu::BindGroupLayout,
    vector_sampler: wgpu::Sampler,
    /// `VectorInstance`s from the most recently encoded frame, used on critical
    /// memory pressure to retain only the working set in [`vector_atlas`].
    last_vectors: Vec<VectorInstance>,
    /// Clip count from the most recently encoded frame, used to bound
    /// `clip_buffer` when trimming staging slack.
    last_clip_count: u32,
    /// Reports applied-upload ids back to whoever is re-sending unconfirmed
    /// `AtlasUpload`s (the dev JIT cache), installed via
    /// [`set_vector_ack_sender`](Self::set_vector_ack_sender). `None` skips
    /// acknowledgment (e.g. a bare encoder with no JIT wired at all).
    vector_ack_tx: Option<crossbeam_channel::Sender<u64>>,
    /// Async-decode plumbing: the relay's I/O runtime handle and the
    /// type-erased result sender, installed by the engine via
    /// [`set_io_context`](Self::set_io_context). `None` for a bare encoder
    /// constructed without a relay (e.g. GPU-readback tests that never load
    /// images), in that case [`encode_frame_with_decorations`] decodes
    /// synchronously, since there is no I/O pool to offload to.
    io: Option<IoContext>,
    /// Pixel format shared by `persistent_color` and the swapchain surface.
    ///
    /// Stored so [`update_viewport`](Self::update_viewport) can recreate
    /// `persistent_color` at the new size on resize without requiring the
    /// caller to pass the format again every time.
    surface_format: wgpu::TextureFormat,
    /// The one GPU buffer every instanced pipeline's per-frame data lives in
    /// (RFC-0033).
    arena: instance_arena::InstanceArena,
    /// Reused per-frame staging bookkeeping for that arena.
    staging: FrameStaging,
    /// Async GPU pass timing (RFC-0013 §"GPU timing"), or `None` until
    /// [`time_gpu`](Self::time_gpu) asks for it, and if the device lacks
    /// `wgpu::Features::TIMESTAMP_QUERY` (P5).
    gpu_timer: Option<GpuTimer>,
    /// This frame's `Gpu`-tagged samples, drained from `gpu_timer` at the
    /// start of the next [`encode_frame_with_decorations`](Self::encode_frame_with_decorations)
    /// call and pushed onto the calling (render) thread's telemetry ring,
    /// reused across calls so draining never allocates once warmed up.
    gpu_samples_scratch: Vec<crate::telemetry::Sample>,
    /// Set when [`GpuTimer::resolve_and_copy`] ran during the last
    /// [`encode_frame_with_decorations`](Self::encode_frame_with_decorations)
    /// call (i.e. a pass was actually timed this frame); consumed by
    /// [`submit`](Self::submit), which must only call
    /// [`GpuTimer::request_map`] when there is a fresh copy to map.
    gpu_timing_pending: bool,
    /// The surface the next [`encode_frame`](Self::encode_frame) draws for: its
    /// persistent target and everything the incremental redraw remembers about
    /// the last frame it drew (RFC-0068 §5). A single-surface program has this
    /// one and nothing else.
    t: TargetState,
    /// The other surfaces' state, while they are not the one being drawn
    /// ([`bind_target`](Self::bind_target) swaps one in). Empty, and never
    /// touched, for a single-surface program.
    parked: Vec<TargetState>,
    /// The key the next [`add_target`](Self::add_target) hands out.
    next_target_key: u64,
    /// Whether a round of frames is open ([`begin_round`](Self::begin_round)):
    /// the per-frame housekeeping that must not run between two surfaces of the
    /// same round (the glyph atlas trim, the image cache's eviction) waits for
    /// [`end_round`](Self::end_round).
    round_open: bool,
    /// The surfaces frames are drawn into for native views (RFC-0077 §7),
    /// by the texture they end in.
    frame_targets: frame_texture::FrameTargets,
}

impl EncoderSubsystem {
    /// Compiles all GPU pipelines using an already-created device and queue.
    ///
    /// Adapter selection and device creation are the responsibility of the
    /// caller (typically [`Engine::init`](crate::engine::Engine::init)), which
    /// also configures the `wgpu::Surface` before calling this method.
    ///
    /// Shader compilation and pipeline creation are wrapped in a
    /// `push_error_scope` / `pop_error_scope` pair (RFC §8). Any GPU-side
    /// validation failure is returned as
    /// [`ByardError::PipelineCompilation`]
    ///, this method never panics on a GPU error.
    ///
    /// `width`/`height` are the surface's initial dimensions in **physical
    /// pixels**, used to allocate the persistent intermediate colour target
    /// (see `persistent_color`) at construction
    /// time so the very first [`encode_frame`](Self::encode_frame) call has
    /// somewhere to draw into.
    ///
    /// # Errors
    ///
    /// - [`ByardError::PipelineCompilation`], the WGSL shader or the pipeline
    ///   descriptor failed GPU-side validation.
    // A resource-wiring constructor: it allocates the quad/viewport buffers,
    // five pipelines, the persistent target and the texture cache. Splitting it
    // further would scatter one cohesive setup across helpers with no clarity
    // gain, so the line-count lint is allowed here specifically.
    pub async fn init(
        device: Arc<wgpu::Device>,
        queue: Arc<wgpu::Queue>,
        surface_format: wgpu::TextureFormat,
        scale_factor: f32,
        width: u32,
        height: u32,
    ) -> Result<Self, ByardError> {
        Self::init_with_cache(
            device,
            queue,
            surface_format,
            scale_factor,
            width,
            height,
            None,
        )
        .await
    }

    /// Initializes the encoder with an optional shared `wgpu::PipelineCache`
    /// key (RFC-0076 Phase 1).
    #[allow(clippy::too_many_lines)]
    pub async fn init_with_cache(
        device: Arc<wgpu::Device>,
        queue: Arc<wgpu::Queue>,
        surface_format: wgpu::TextureFormat,
        scale_factor: f32,
        width: u32,
        height: u32,
        cache_key: Option<byard_shared::pipeline_cache::PipelineCacheKey>,
    ) -> Result<Self, ByardError> {
        let pipeline_cache_state = cache_key
            .as_ref()
            .and_then(|key| load_wgpu_pipeline_cache(&device, key));
        let pipeline_cache = pipeline_cache_state.as_ref().map(|(cache, _, _)| cache);
        // Static geometry shared by every SolidBox instance.
        let quad_buffer = crate::gpu::Tracked::buffer_init(
            &device,
            crate::gpu::Kind::Staging,
            &wgpu::util::BufferInitDescriptor {
                label: Some("ByardCore - Static Quad Buffer"),
                contents: bytemuck::cast_slice(QUAD_VERTICES),
                usage: wgpu::BufferUsages::VERTEX,
            },
        );

        let viewport_buffer = crate::gpu::Tracked::buffer(
            &device,
            crate::gpu::Kind::Staging,
            &wgpu::BufferDescriptor {
                label: Some("ByardCore - Viewport Uniform Buffer"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ByardCore - Viewport Bind Group Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
                // The active clip (RFC-0037). A dynamic offset rather than a
                // per-instance lane: `decorated_box` already declares fifteen
                // of the sixteen vertex attributes every adapter guarantees,
                // and spending the last one on a value that changes per clip
                // run, never per instance, would buy nothing and close the
                // door on the next pipeline that needs a lane.
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(CLIP_ENTRY_SIZE),
                    },
                    count: None,
                },
                // The clip coverage strip (RFC-0037 `clip(path)`). Always
                // bound, even by a frame with no path clip at all: a binding
                // that only sometimes exists would mean two shader variants of
                // every clippable pipeline, and the placeholder is one texel.
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        // Room for the sentinel plus a first handful of clips; grown, never
        // shrunk, like the instance arena.
        let clip_capacity: u32 = 16;
        let clip_buffer = crate::gpu::Tracked::buffer(
            &device,
            crate::gpu::Kind::Staging,
            &wgpu::BufferDescriptor {
                label: Some("ByardCore - Clip Table"),
                size: CLIP_STRIDE * u64::from(clip_capacity),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );
        let clip_masks =
            clip_mask::ClipMaskAtlas::new_with_cache(&device, &queue, pipeline_cache).await?;
        let groups = group::GroupCompositor::new_with_cache(
            &device,
            surface_format,
            quad_vertex_layout(),
            pipeline_cache,
        )
        .await?;
        let viewport_bind_group = build_viewport_bind_group(
            &device,
            &bind_group_layout,
            &viewport_buffer,
            &clip_buffer,
            &clip_masks,
        );

        let quad_layout = quad_vertex_layout();

        // `bind_group_layout` is passed into the helper so that `pipeline_layout`
        // can be created inside the error scope alongside the shader and pipeline,
        // matching the full sequence required by RFC §8.
        let render_pipeline = build_solid_box_pipeline(
            &device,
            &bind_group_layout,
            quad_layout,
            surface_format,
            Some(STRAIGHT_ALPHA_OVER),
            draw_depth_stencil(),
            "fs_main",
            "ByardCore - SolidBox Render Pipeline",
            pipeline_cache,
        )
        .await?;

        // The fringe of the same instances (see `fs_fringe`): the partially
        // covered fragments the opaque pipeline above discards, drawn in the
        // transparent pass in paint order. Same shader module, same layout.
        let solid_fringe_pipeline = build_solid_box_pipeline(
            &device,
            &bind_group_layout,
            quad_vertex_layout(),
            surface_format,
            Some(STRAIGHT_ALPHA_OVER),
            draw_depth_stencil_fringe(),
            SOLID_FRINGE_ENTRY,
            "ByardCore - SolidBox Fringe Pipeline",
            pipeline_cache,
        )
        .await?;

        // See `EncoderSubsystem::clear_pipeline`'s doc comment, same shader
        // and layout, only the blend state differs (no blending → the
        // fragment output unconditionally replaces the destination).
        let clear_pipeline = build_solid_box_pipeline(
            &device,
            &bind_group_layout,
            quad_vertex_layout(),
            surface_format,
            None,
            clear_depth_stencil(),
            CLEAR_FRAGMENT_ENTRY,
            "ByardCore - SolidBox Clear Pipeline",
            pipeline_cache,
        )
        .await?;

        let text_pipeline = TextGlyphPipeline::new(&device, &queue, surface_format).await?;

        // Decorated-box and texture pipelines (RFC-0001 §3.1).
        let (decorated_pipeline, texture_pipeline, texture_bind_group_layout, image_sampler) =
            build_decorated_texture_pipelines(
                &device,
                &bind_group_layout,
                surface_format,
                pipeline_cache,
            )
            .await?;
        let light_pipeline = light::build_pipeline_with_cache(
            &device,
            &bind_group_layout,
            quad_vertex_layout(),
            surface_format,
            draw_depth_stencil_no_write(),
            pipeline_cache,
        )
        .await?;
        // The draw half of persistent textures (RFC-0069 §10a): one texture
        // per draw, sampled through the same group-1 layout the image
        // pipeline uses.
        let texture_quad_pipeline = texture_quad::build_pipeline_with_cache(
            &device,
            &bind_group_layout,
            &texture_bind_group_layout,
            surface_format,
            pipeline_cache,
        )
        .await?;

        // `VectorMSDF` pipeline (RFC-0009 §1, the fifth pipeline).
        let vector_atlas_layout = vector_msdf::bind_group_layout(&device);
        let vector_sampler = vector_msdf::sampler(&device);
        let vector_pipeline = vector_msdf::build_pipeline_with_cache(
            &device,
            &bind_group_layout,
            &vector_atlas_layout,
            wgpu::VertexBufferLayout {
                array_stride: 8,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x2,
                }],
            },
            surface_format,
            pipeline_cache,
        )
        .await?;
        // `CanvasShape` pipeline (RFC-0020, the sixth pipeline). Transparent
        // geometry (AA strokes/fills), so it uses the no-write depth state,
        // the same opaque/transparent split as `DecoratedBox` (RFC-0017).
        let canvas_records_layout = canvas_records::layout(&device);
        let canvas_pipeline = canvas_shape::build_pipeline_with_cache(
            &device,
            &bind_group_layout,
            &canvas_records_layout,
            wgpu::VertexBufferLayout {
                array_stride: 8,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x2,
                }],
            },
            surface_format,
            draw_depth_stencil_no_write(),
            pipeline_cache,
        )
        .await?;
        // `CanvasFill` pipeline (RFC-0037, Tier-2 filled paths), registered
        // through the extension ABI like a package's would be (RFC-0039).
        // Transparent geometry, so the same no-write depth state the other
        // anti-aliased pipelines use.
        let canvas_fill_pipeline = canvas_fill::build_pipeline_with_cache(
            &device,
            &bind_group_layout,
            surface_format,
            draw_depth_stencil_no_write(),
            pipeline_cache,
        )
        .await?;
        // `Ripple` pipeline (RFC-0023, the seventh pipeline). Transparent
        // geometry (the ink reveal), so it also uses the no-write depth
        // state, its stamped depth places it between an element's
        // background and its children without ever culling either.
        let ripple_pipeline = ripple::build_pipeline_with_cache(
            &device,
            &bind_group_layout,
            wgpu::VertexBufferLayout {
                array_stride: 8,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x2,
                }],
            },
            surface_format,
            draw_depth_stencil_no_write(),
            pipeline_cache,
        )
        .await?;
        // Backdrop blur + composite pipelines (RFC-0023 §2). The composite is
        // transparent geometry like the decorated pass (no-write depth).
        let backdrop_pipelines = backdrop::build_pipelines_with_cache(
            &device,
            &bind_group_layout,
            wgpu::VertexBufferLayout {
                array_stride: 8,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x2,
                }],
            },
            surface_format,
            draw_depth_stencil_no_write(),
            pipeline_cache,
        )
        .await?;

        // The atlas is an *array* texture (`vector_msdf::ATLAS_LAYERS` layers):
        // it must be a real `GL_TEXTURE_2D_ARRAY` on the GL backend, so a single
        // layer is not an option, see `ATLAS_LAYERS`. It starts small and
        // grows with the icons a program shows.
        let vector_atlas = VectorAtlas::new(
            &device,
            &vector_atlas_layout,
            &vector_sampler,
            vector_msdf::ATLAS_SIZE,
            vector_msdf::ATLAS_LAYERS,
        );

        let persistent = PersistentTarget::new(&device, surface_format, width, height);

        let arena = instance_arena::InstanceArena::new(&device);
        let canvas_records =
            canvas_records::CanvasRecords::new(&device, canvas_records_layout, &arena);
        let presenter =
            present::is_drawn(&device).then(|| present::Presenter::new(&device, surface_format));

        // RFC-0039 §"Pipeline registration": the core set, registered in its
        // historical draw order. A package's pipeline goes in through the same
        // call, after these, and a frame with no package pipeline draws exactly
        // the stream it always did (pixel parity with the old path, and a draw
        // order that is declared rather than incidental).
        let mut pipelines = pipeline::PipelineRegistry::new();
        pipelines.register_core(SolidBoxPipeline::new(
            render_pipeline,
            solid_fringe_pipeline.clone(),
        ))?;
        pipelines.register_core(decorated_box::DecoratedBoxPipeline::new(
            decorated_pipeline,
            solid_fringe_pipeline,
            light_pipeline,
        ))?;
        pipelines.register_core(ripple::RipplePipeline::new(ripple_pipeline))?;
        pipelines.register_core(canvas_shape::CanvasShapePipeline::new(canvas_pipeline))?;
        pipelines.register_core(texture_sampler::TextureSamplerPipeline::new(
            texture_pipeline,
        ))?;
        pipelines.register_core(texture_quad::TextureQuadPipeline::new(
            texture_quad_pipeline,
        ))?;
        pipelines.register_core(vector_msdf::VectorMsdfPipeline::new(vector_pipeline))?;
        // RFC-0037 draws after the Tier-1 shapes it shares a canvas with,
        // which is where a fill belongs: a stroke over its own fill is the
        // shape everybody draws, and the depth each carries orders the rest.
        pipelines.register_core(canvas_fill::CanvasFillPipeline::new(canvas_fill_pipeline))?;
        // The shaders packages registered, after every core pipeline and in
        // the order they were registered.
        let package_pipelines = package_shader::build_registered(
            &pipeline::PipelineCtx {
                device: &device,
                format: surface_format,
                viewport_layout: &bind_group_layout,
            },
            pipeline_cache,
        )
        .await?;
        for built in package_pipelines {
            pipelines.register(pipeline::PipelineOrder::Package, built)?;
        }

        if let (Some((cache, store, previous)), Some(key)) =
            (pipeline_cache_state, cache_key.as_ref())
            && let Some(data) = cache.get_data()
            && previous.as_ref() != Some(&data)
        {
            let _ = store.save(key, &data);
        }

        let device_lost = device_loss::DeviceLoss::of(&device);
        #[cfg(feature = "external-textures")]
        let external_support = crate::render::ExternalSupport::from_device(&device);

        Ok(Self {
            device,
            queue,
            pipelines,
            clear_pipeline,
            quad_buffer,
            viewport_buffer,
            clip_buffer,
            clip_capacity,
            clip_masks,
            groups,
            viewport_bind_group,
            viewport_layout: bind_group_layout,
            text_pipeline,
            texture_bind_group_layout,
            image_sampler,
            texture_cache: texture_sampler::TextureCache::default(),
            persistent_textures: persistent_texture::PersistentTextureStore::default(),
            #[cfg(feature = "external-textures")]
            external_textures: external_texture::ExternalTextureStore::new(),
            #[cfg(feature = "external-textures")]
            external_support,
            device_lost,
            #[cfg(feature = "external-textures")]
            pending_external_completions: Vec::new(),
            texture_lost_tx: None,
            canvas_records,
            presenter,
            backdrop_pipelines,
            blur_scratch: backdrop::ScratchCache::new(),
            blur_auto_capable: false,
            vector_atlas,
            vector_atlas_layout,
            vector_sampler,
            last_vectors: Vec::new(),
            last_clip_count: 0,
            vector_ack_tx: None,
            io: None,
            surface_format,
            arena,
            staging: FrameStaging::default(),
            gpu_timer: None,
            gpu_samples_scratch: Vec::new(),
            gpu_timing_pending: false,
            t: TargetState {
                key: TargetKey(0),
                viewport: Viewport::default(),
                text: None,
                scale_factor,
                viewport_dirty: false,
                persistent: Some(persistent),
                phys_w: width,
                phys_h: height,
                // Nothing has been drawn into `persistent_color` yet, the first
                // `encode_frame` call must draw everything unconditionally.
                needs_full_redraw: true,
                last_instance_count: 0,
                last_text_count: 0,
                last_native_digest: 0,
                last_text_bounds: Vec::new(),
                last_box_bounds: Vec::new(),
                last_decorated_bounds: Vec::new(),
                last_canvas_bounds: Vec::new(),
                last_ripple_bounds: Vec::new(),
                last_backdrop_bounds: Vec::new(),
                last_texture_bounds: Vec::new(),
                last_relay_version: 0,
                last_frame_scissored: false,
                last_frame_full_redraw: false,
            },
            parked: Vec::new(),
            next_target_key: 1,
            round_open: false,
            frame_targets: frame_texture::FrameTargets::default(),
        })
    }

    /// The registered pipelines, in the order this encoder draws them
    /// (RFC-0039; the draw order is declared, never incidental).
    ///
    /// Exposed so the order can be asserted rather than described: a set whose
    /// order is a property of registration should be readable as data.
    #[must_use]
    pub fn pipeline_order(&self) -> Vec<&'static str> {
        self.pipelines.order()
    }

    /// How many erased pipeline calls the last encoded frame made (dispatch
    /// is per pipeline, never per instance).
    ///
    /// The number that must scale with the pipeline count and not with the
    /// instance count. It is a measurement rather than a claim precisely
    /// because "zero-cost" is the sentence this ABI has to keep.
    #[must_use]
    pub fn pipeline_dispatches(&self) -> u32 {
        self.pipelines.dispatches()
    }

    /// Returns a reference to the underlying `wgpu` device.
    ///
    /// Used by [`Engine`](crate::engine::Engine) to configure and reconfigure
    /// the `wgpu::Surface` without duplicating the device handle.
    pub(crate) fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// Resolves the `blur_quality: auto` tier for this device (RFC-0023
    /// resolved question "blur quality tiers"): `true` selects the 0.5× base
    /// resolution, `false` the cheap 0.25× one, the kernel is always the
    /// separable Gaussian. The engine calls this once after adapter probing
    /// (capable on everything except software/virtual adapters); a
    /// per-element `blur_quality: high | low` always overrides it.
    pub fn set_blur_auto_capable(&mut self, capable: bool) {
        self.blur_auto_capable = capable;
    }

    /// Writes the bound surface's viewport into the uniform every pipeline
    /// reads. One uniform serves every surface, so it is written again whenever
    /// the surface being drawn changes (16 bytes, and never for a program with
    /// one surface).
    fn write_viewport_uniform(&self) {
        let Viewport { width, height } = self.t.viewport;
        let size_data = [width, height, self.t.scale_factor, 0.0];
        self.queue
            .write_buffer(&self.viewport_buffer, 0, bytemuck::cast_slice(&size_data));
    }

    /// The surface the next frame is encoded for (RFC-0068 §5). The one made
    /// by [`init`](Self::init) until [`bind_target`](Self::bind_target) says
    /// otherwise.
    #[must_use]
    pub fn current_target(&self) -> TargetKey {
        self.t.key
    }

    /// The target [`init`](Self::init) made, which stays its first however many
    /// are added.
    #[must_use]
    pub const fn first_target(&self) -> TargetKey {
        TargetKey(0)
    }

    /// Whether `key` names a surface this encoder holds state for.
    #[must_use]
    pub fn has_target(&self, key: TargetKey) -> bool {
        self.t.key == key || self.parked.iter().any(|p| p.key == key)
    }

    /// Makes the target's next frame redraw everything.
    ///
    /// The incremental path trusts that a primitive at an index is the same
    /// primitive as last frame. A promoted overlay's copy is rebuilt from
    /// scratch every frame (RFC-0069 §6), so its indices mean nothing across
    /// frames and only a full redraw is honest. Returns `false` for a target
    /// this encoder does not know.
    pub fn force_full_redraw(&mut self, key: TargetKey) -> bool {
        if !self.bind_target(key) {
            return false;
        }
        self.t.needs_full_redraw = true;
        true
    }

    /// The format every surface of this encoder draws in.
    #[must_use]
    pub const fn target_format(&self) -> wgpu::TextureFormat {
        self.surface_format
    }

    /// How many surfaces this encoder holds state for. `1` for a
    /// single-surface program.
    #[must_use]
    pub fn target_count(&self) -> usize {
        1 + self.parked.len()
    }

    /// Adds the state for one more surface, at this size in physical pixels,
    /// and returns the key that names it. The new surface starts with nothing
    /// drawn, so its first frame draws everything, and it shares every
    /// pipeline, sampler and atlas with the surfaces already here: what it
    /// costs is its persistent target and depth buffer.
    ///
    /// It is not made the bound surface; [`bind_target`](Self::bind_target)
    /// does that.
    pub fn add_target(&mut self, phys_w: u32, phys_h: u32, scale: f32) -> TargetKey {
        let key = TargetKey(self.next_target_key);
        self.next_target_key += 1;
        let persistent = PersistentTarget::new(&self.device, self.surface_format, phys_w, phys_h);
        let text = self
            .text_pipeline
            .new_target(&self.device, &self.queue, phys_w, phys_h);
        #[allow(clippy::cast_precision_loss)]
        let viewport = Viewport::new(phys_w as f32 / scale, phys_h as f32 / scale);
        self.parked.push(TargetState {
            key,
            viewport,
            text: Some(text),
            scale_factor: scale,
            viewport_dirty: true,
            persistent: Some(persistent),
            phys_w,
            phys_h,
            needs_full_redraw: true,
            last_instance_count: 0,
            last_text_count: 0,
            last_native_digest: 0,
            last_text_bounds: Vec::new(),
            last_box_bounds: Vec::new(),
            last_decorated_bounds: Vec::new(),
            last_canvas_bounds: Vec::new(),
            last_ripple_bounds: Vec::new(),
            last_backdrop_bounds: Vec::new(),
            last_texture_bounds: Vec::new(),
            last_relay_version: 0,
            last_frame_scissored: false,
            last_frame_full_redraw: false,
        });
        key
    }

    /// Makes `key` the surface [`encode_frame`](Self::encode_frame) and
    /// [`update_viewport`](Self::update_viewport) act on. Does nothing, and
    /// costs one comparison, when it already is. Returns `false` for a key this
    /// encoder does not know (a surface already removed).
    ///
    /// The surface that was bound is parked with everything it remembered, so
    /// binding back finds its incremental state as it left it.
    pub fn bind_target(&mut self, key: TargetKey) -> bool {
        if self.t.key == key {
            return true;
        }
        let Some(index) = self.parked.iter().position(|p| p.key == key) else {
            return false;
        };
        // A parked surface always holds its text state; the bound one never does.
        let Some(incoming_text) = self.parked[index].text.take() else {
            debug_assert!(false, "a parked surface keeps its text state");
            return false;
        };
        self.t.text = Some(self.text_pipeline.swap_target(incoming_text));
        std::mem::swap(&mut self.t, &mut self.parked[index]);
        self.write_viewport_uniform();
        true
    }

    /// Drops the state of one surface: its persistent target, its depth buffer
    /// and its shaped lines. The other surfaces are untouched and keep drawing.
    ///
    /// Returns `false` if the key is unknown, and also if it is the only
    /// surface left, which stays (an encoder always has one to draw into; the
    /// caller drops the whole encoder to drop the last).
    pub fn remove_target(&mut self, key: TargetKey) -> bool {
        if let Some(index) = self.parked.iter().position(|p| p.key == key) {
            self.parked.swap_remove(index);
            return true;
        }
        if self.t.key != key || self.parked.is_empty() {
            return false;
        }
        let next = self.parked[0].key;
        self.bind_target(next);
        // The removed surface was parked by that bind, at the slot the next one
        // came from.
        self.remove_target(key)
    }

    /// Drops the incremental redraw target (persistent colour and depth
    /// textures) of `key` without removing the surface state itself
    /// (RFC-0072 §3). The next draw recreates them at full size and performs a
    /// full redraw. When every target has released its redraw target, CPU
    /// staging scratch is also trimmed.
    ///
    /// Returns `true` if `key` existed and had a redraw target to release.
    pub fn release_target_surface(&mut self, key: TargetKey) -> bool {
        let released = if self.t.key == key {
            self.t.needs_full_redraw = true;
            self.t.persistent.take().is_some()
        } else if let Some(parked) = self.parked.iter_mut().find(|p| p.key == key) {
            parked.needs_full_redraw = true;
            parked.persistent.take().is_some()
        } else {
            return false;
        };
        let all_released =
            self.t.persistent.is_none() && self.parked.iter().all(|p| p.persistent.is_none());
        if all_released {
            self.staging.release();
        }
        released
    }

    /// Whether `key` currently holds an allocated incremental redraw target.
    #[must_use]
    pub fn has_redraw_target(&self, key: TargetKey) -> bool {
        if self.t.key == key {
            self.t.persistent.is_some()
        } else {
            self.parked
                .iter()
                .find(|p| p.key == key)
                .is_some_and(|p| p.persistent.is_some())
        }
    }

    /// Bytes currently held by `key`'s incremental redraw target, or `0` when
    /// released: 4 for each physical pixel of colour, and as many of depth
    /// where the GPU does not keep that in its tiles.
    #[must_use]
    pub fn redraw_target_bytes(&self, key: TargetKey) -> u64 {
        let state = if self.t.key == key {
            Some(&self.t)
        } else {
            self.parked.iter().find(|p| p.key == key)
        };
        let Some(state) = state else {
            return 0;
        };
        state.persistent.as_ref().map_or(0, PersistentTarget::bytes)
    }

    /// Opens a round: the frames of every surface that draws before the next
    /// [`end_round`](Self::end_round) (RFC-0068 §5).
    ///
    /// The housekeeping that frees what the frame in hand did not use (the
    /// glyph atlas trim, the image cache's eviction) is what a round defers to
    /// its end, because between two surfaces of one round it would free what
    /// the second is about to draw. Frames encoded with no round open do that
    /// housekeeping themselves, one frame at a time, as they always did.
    pub fn begin_round(&mut self) {
        self.round_open = true;
        self.text_pipeline.set_defer_atlas_trim(true);
        self.texture_cache.begin_frame();
        self.persistent_textures.begin_frame();
        #[cfg(feature = "external-textures")]
        self.external_textures.begin_frame();
    }

    /// Closes the round: trims the glyph atlas and the image cache once, after
    /// every surface that drew in it.
    pub fn end_round(&mut self) {
        if !self.round_open {
            return;
        }
        self.round_open = false;
        self.text_pipeline.set_defer_atlas_trim(false);
        self.text_pipeline.trim_atlas();
        self.texture_cache.trim();
        self.groups.trim();
        self.trim_persistent_textures();
    }

    /// Evicts hidden persistent textures until their budgets hold, telling
    /// the views that owned them (RFC-0069 §10a).
    ///
    /// Runs once a frame, or once a round, like the image cache's trim: between
    /// two surfaces of one round it would evict what the second is about to
    /// draw.
    fn trim_persistent_textures(&mut self) {
        let store = &mut self.persistent_textures;
        let tx = &self.texture_lost_tx;
        store.trim(|id| {
            if let Some(tx) = tx {
                let _ = tx.send(crate::render::TextureLost {
                    view: id.view,
                    key: id.key,
                });
            }
        });
        #[cfg(feature = "external-textures")]
        if let Some(tx) = &self.texture_lost_tx {
            self.external_textures.drain_lost(|id| {
                let _ = tx.send(crate::render::TextureLost {
                    view: id.view,
                    key: id.key,
                });
            });
        }
    }

    /// How many times the glyph atlas has been trimmed, for the assertion that
    /// a round trims it once however many surfaces drew.
    #[must_use]
    pub fn glyph_atlas_trims(&self) -> u64 {
        self.text_pipeline.atlas_trims()
    }

    /// Whether the last encoded frame redrew the whole target.
    ///
    /// The decision, exposed so a test can ask what the encoder *decided*
    /// rather than infer it from pixels. Reading it from the screen means
    /// reading the persistent target, whose contents across two frames are a
    /// backend's business; the decision is the engine's, and it is the same
    /// everywhere.
    #[must_use]
    pub const fn last_frame_was_full_redraw(&self) -> bool {
        self.t.last_frame_full_redraw
    }

    /// Whether the last encoded frame took the incremental scissored path
    /// instead of redrawing the whole target (RFC-0001 §3.3).
    #[must_use]
    pub const fn last_frame_scissored(&self) -> bool {
        self.t.last_frame_scissored
    }

    /// The frame's shared instance arena (RFC-0033), for the assertions that
    /// keep it honest: zero GPU buffer creations and zero growths on a
    /// steady-state frame.
    #[must_use]
    pub const fn arena(&self) -> &instance_arena::InstanceArena {
        &self.arena
    }

    /// Times the passes from the next frame on, or stops. A timer reads its
    /// figures back through memory the CPU and the GPU share, of which a driver
    /// gives no less than a whole block, so there is none until a tool that
    /// shows them asks.
    pub fn time_gpu(&mut self, on: bool) {
        if on == self.gpu_timer.is_some() {
            return;
        }
        self.gpu_timing_pending = false;
        self.gpu_timer = if on {
            GpuTimer::new(&self.device, &self.queue, &[GPU_UI_PASS_SCOPE])
        } else {
            None
        };
    }

    /// Whether this encoder can time its GPU passes (RFC-0013 **P5**),
    /// `false` when the device lacks `wgpu::Features::TIMESTAMP_QUERY`. Used
    /// by the overlay/CLI to show a clear "GPU timing unavailable" notice
    /// instead of a silently empty GPU section.
    #[must_use]
    pub fn gpu_timing_available(&self) -> bool {
        self.device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
    }

    /// How many text lines the last encoded frame actually re-shaped
    /// (RFC-0032's win, made readable).
    ///
    /// Glyph shaping is the largest per-primitive term in the frame, and the
    /// only honest answer to "did the cache help this frame" is a count of what
    /// it skipped. Timing it says how long the frame took, which is a different
    /// question with a dozen other inputs.
    #[must_use]
    pub const fn last_text_reshapes(&self) -> usize {
        self.text_pipeline.reshaped_lines()
    }

    /// Submits a command buffer to the GPU queue.
    ///
    /// Thin wrapper around `queue.submit` so that callers outside this module
    /// do not need to hold a separate reference to the queue. Also requests
    /// this frame's GPU-timing readback map, if a pass was timed, `wgpu`
    /// requires the `map_async` request to happen only after the command
    /// buffer that writes the mapped buffer has actually been submitted
    /// (see [`GpuTimer::resolve_and_copy`]'s doc comment).
    pub fn submit(&mut self, buffer: wgpu::CommandBuffer) {
        // RFC-0030 §I1: a top-level scope rather than a child of
        // `encode.frame`, because the submission happens after that scope has
        // closed, the caller owns the command buffer in between. It is also
        // where `queue.write_buffer` traffic staged during encoding is
        // flushed, so a rise here is the honest place to look for upload cost
        // that the pipelines themselves do not pay.
        crate::profile_scope!("encode.submit");
        #[cfg(not(feature = "external-textures"))]
        self.queue.submit(std::iter::once(buffer));
        #[cfg(feature = "external-textures")]
        let submission = self.queue.submit(std::iter::once(buffer));
        #[cfg(feature = "external-textures")]
        if !self.pending_external_completions.is_empty() {
            let releases = std::mem::take(&mut self.pending_external_completions);
            let drives_producer = releases
                .iter()
                .any(|(chain, _, _)| chain.retains_active_buffer());
            self.queue.on_submitted_work_done(move || {
                use external_texture::BufferCompletion;
                for (chain, slot, completion) in releases {
                    match completion {
                        BufferCompletion::Rendered => chain.notify_rendered(slot),
                        BufferCompletion::Released => chain.notify_released(slot),
                    }
                }
            });
            // A foreign producer may wait for this callback before it sends
            // a frame that could make Byard submit again. Drive wgpu's
            // callbacks on the I/O pool, never by waiting on the renderer.
            if drives_producer && let Some(io) = &self.io {
                let device = Arc::clone(&self.device);
                io.handle.spawn_blocking(move || {
                    let _ = device.poll(wgpu::PollType::Wait {
                        submission_index: Some(submission),
                        timeout: Some(std::time::Duration::from_secs(5)),
                    });
                });
            }
        }
        if self.gpu_timing_pending {
            self.gpu_timing_pending = false;
            if let Some(timer) = &mut self.gpu_timer {
                timer.request_map();
            }
        }
    }

    /// Drains any GPU pass timings that finished resolving since the last
    /// call (RFC-0013 "GPU timing": never blocks, so a slot may still be
    /// pending, it is simply checked again next time) and pushes them onto
    /// this (render) thread's own telemetry ring, alongside whatever this
    /// thread profiles directly, the overlay drains both. Extracted out of
    /// [`encode_frame_with_decorations`](Self::encode_frame_with_decorations)
    /// purely to keep that function under clippy's line-count threshold.
    fn drain_gpu_samples_into_telemetry(&mut self) {
        let Some(timer) = &mut self.gpu_timer else {
            return;
        };
        self.gpu_samples_scratch.clear();
        timer.drain_ready(&self.device, &mut self.gpu_samples_scratch);
        for sample in self.gpu_samples_scratch.drain(..) {
            crate::telemetry::push_sample(sample);
        }
    }

    /// Writes this frame's clip table into the shared uniform the fragment
    /// shaders read (RFC-0037 clip masks), growing the buffer if the frame has
    /// more clips than it has held before.
    ///
    /// Growing rebuilds the bind group, because a bind group names the buffer
    /// it was built against. That happens on the frame a deeper scene first
    /// appears and never again, which is the same grow-only bargain the
    /// instance arena makes.
    fn upload_clips(&mut self, table: &[crate::frame::ClipRect]) {
        let needed = u32::try_from(table.len() + 1).unwrap_or(u32::MAX);
        self.last_clip_count = needed;
        if needed > self.clip_capacity {
            let capacity = needed.next_power_of_two();
            self.clip_buffer = crate::gpu::Tracked::buffer(
                &self.device,
                crate::gpu::Kind::Staging,
                &wgpu::BufferDescriptor {
                    label: Some("ByardCore - Clip Table"),
                    size: CLIP_STRIDE * u64::from(capacity),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            );
            self.clip_capacity = capacity;
            self.viewport_bind_group = build_viewport_bind_group(
                &self.device,
                &self.viewport_layout,
                &self.viewport_buffer,
                &self.clip_buffer,
                &self.clip_masks,
            );
        }
        let data = clip_entries(
            table,
            self.t.scale_factor,
            self.clip_masks.slots(),
            self.clip_masks.size(),
        );
        self.queue
            .write_buffer(&self.clip_buffer, 0, bytemuck::cast_slice(&data));
    }

    /// Uploads updated viewport dimensions to the GPU uniform buffer and
    /// notifies the text pipeline of the new resolution.
    ///
    /// `phys_w`/`phys_h` are the new surface dimensions in **physical pixels**.
    /// `scale` is the OS DPI scale factor; it is stored so that `encode_frame`
    /// can pass the correct value to [`TextGlyphPipeline::prepare`] without
    /// requiring the caller to supply it per-frame.
    ///
    /// Must be called whenever the surface is resized before the next frame.
    ///
    /// If `phys_w`/`phys_h` differ from the currently allocated
    /// `persistent_color` size, that texture is
    /// recreated at the new size and `needs_full_redraw` is set, the
    /// recreated texture's contents are undefined, so the next
    /// `encode_frame` must repopulate it in full rather than trying to
    /// incrementally patch stale (or garbage) pixels.
    pub fn update_viewport(&mut self, viewport: Viewport, phys_w: u32, phys_h: u32, scale: f32) {
        self.t.viewport = viewport;
        self.t.scale_factor = scale;
        self.write_viewport_uniform();

        // glyphon Viewport (physical pixels, glyphon always operates in physical px).
        self.text_pipeline
            .update_resolution(&self.queue, phys_w, phys_h);

        self.t.viewport_dirty = true;

        if phys_w != self.t.phys_w || phys_h != self.t.phys_h {
            if self.t.persistent.is_some() {
                self.t.persistent = Some(PersistentTarget::new(
                    &self.device,
                    self.surface_format,
                    phys_w,
                    phys_h,
                ));
            }
            self.t.phys_w = phys_w;
            self.t.phys_h = phys_h;
            self.t.needs_full_redraw = true;
        }
    }

    /// Encodes a single UI frame into a `CommandBuffer` ready for queue submission.
    ///
    /// Implements RFC-0001 §3.3 (dirty rectangles and scissor clipping). The
    /// actual incremental drawing target is **not** `target`, it is
    /// `persistent_color`, an off-screen texture
    /// that, unlike the swapchain image, is guaranteed to retain its
    /// contents across frames. See that field's doc comment for why this
    /// indirection exists.
    ///
    /// Three cases, decided by `needs_full_redraw_this_frame`:
    ///
    /// - **Full redraw** (first call, or after a resize, or the
    ///   instance/text count changed shape since the previous call): the
    ///   inner pass clears `persistent_color` and draws every `BoxInstance`
    ///   and every `TextLine` unscissored, identical to this function's
    ///   pre-#31 behaviour.
    /// - **Incremental** (not a full redraw, and at least one `TextLine` is
    ///   dirty): the inner pass loads (does not clear) `persistent_color`,
    ///   restricts fragment writes to `wgpu::RenderPass::set_scissor_rect`
    ///   for the union of the dirty lines' *current and previous* bounding
    ///   boxes (see `dirty_text_bounds`), then draws a fully transparent
    ///   "clear quad" over exactly that rect via `clear_pipeline` before
    ///   redrawing, standard alpha blending alone cannot erase stale content
    ///   (see that field's doc comment), so this step is required, not
    ///   optional. Every `BoxInstance` is
    ///   then redrawn too (the clear quad may have wiped one), bounded by
    ///   the active scissor rect. `TextGlyphPipeline::prepare`/`render_layer`
    ///   still receive the **full, unfiltered** `texts` slice (partitioned by
    ///   z-layer, never filtered); see the note above the `render_layer` call
    ///   in `draw_ui_pass` for why.
    /// - **Nothing dirty**: the inner pass is skipped entirely, zero GPU
    ///   work beyond the mandatory composite step below.
    ///
    /// In every case, the frame ends with an unscissored
    /// `copy_texture_to_texture` of `persistent_color`'s current contents
    /// onto `target` (the swapchain image), since the swapchain's own
    /// previous contents are never assumed valid.
    ///
    /// # Instance buffer lifetime
    ///
    /// The `SolidBox` instance buffer is allocated per call and dropped after
    /// `encoder.finish()`. A persistent ring-buffer strategy is a future sub-issue.
    ///
    /// # Errors
    ///
    /// - [`ByardError::TextPrepare`], glyphon atlas upload failed.
    /// - [`ByardError::TextRender`], glyphon render recording failed.
    pub fn encode_frame(
        &mut self,
        target: &wgpu::Texture,
        instances: &[BoxInstance],
        texts: &[TextLine],
    ) -> Result<wgpu::CommandBuffer, ByardError> {
        // No `RenderFrame` here (raw solid+text convenience path): empty depths
        // → far-plane fallback, i.e. the pre-depth type-grouped pass order;
        // empty layer marks → one z-layer, the pre-layering draw stream.
        self.encode_frame_with_decorations(
            target,
            instances,
            texts,
            (&[], &[]),
            &[],
            &[],
            CanvasPools::default(),
            &[],
            &[],
            (&[], &[]),
            DrawDepths::default(),
            FrameClips::default(),
            FrameDirty::default(),
            &[],
            &[],
            NativeFrameData::default(),
            // This convenience path has no `RenderFrame` and therefore no dev
            // surfaces: every primitive in it is the caller's own.
            None,
        )
    }

    /// Full encode path including the `DecoratedBox`/`TextureSampler`
    /// primitives. [`encode_frame`](Self::encode_frame) forwards here with empty
    /// decoration slices, keeping the common (solid + text) path byte-identical.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub fn encode_frame_with_decorations(
        &mut self,
        target: &wgpu::Texture,
        instances: &[BoxInstance],
        texts: &[TextLine],
        // The decorated pool and the lights its entries name, bundled because
        // an entry that is a light means nothing without them.
        (decorated, lights): (&[crate::frame::DecoratedBox], &[crate::light::Light]),
        textures: &[crate::frame::TextureSampler],
        vectors: &[VectorInstance],
        // Everything a `Canvas` emits: Tier-1 shapes with the record pool its
        // group heads index into (RFC-0031 §S4), and Tier-2 filled paths with
        // their depths (RFC-0037). Bundled because each half is meaningless
        // without the others, a head whose members were not uploaded draws
        // nothing, and a mesh without its depth has no place in the order.
        canvas: CanvasPools<'_>,
        ripples: &[RippleInstance],
        atlas_uploads: &[AtlasUpload],
        // The backdrop pool and its parallel barrier snapshots (RFC-0023 §2),
        // bundled to stay within the argument-count lint.
        (backdrops, backdrop_marks): (&[BackdropInstance], &[LayerMark]),
        depths: DrawDepths<'_>,
        clips: FrameClips<'_>,
        dirty: FrameDirty<'_>,
        layers: &[crate::frame::LayerMark],
        // Opacity groups (RFC-0011 T4): subtrees faded as one picture. Beside
        // the layer marks because it is the same kind of thing, a partition of
        // the draw stream, which here changes *where* a range is drawn rather
        // than *when*.
        groups: &[crate::frame::OpacityGroup],
        // What this frame's native views emitted (RFC-0039). A bundle for the
        // same reason the backdrop pair is one: the batches and the textures
        // they name are meaningless apart.
        native: NativeFrameData<'_>,
        // Where the dev runner's own surfaces begin in every pool
        // (`RenderFrame::dev_base`); `None` for a frame that carries none,
        // which is every frame of a shipped app. Passed explicitly rather than
        // folded into one of the bundles above because it is the one thing
        // here that answers a question about *ownership* rather than about
        // geometry (RFC-0030 erratum "self-accounting").
        dev_base: Option<LayerMark>,
    ) -> Result<wgpu::CommandBuffer, ByardError> {
        // RFC-0030 §I1: the render thread's own frame cost, pipeline
        // preparation, the scissor decision, glyph shaping and command
        // encoding, as distinct from the GPU pass timings resolved
        // asynchronously two frames later by `gpu_timer.rs`. Both land on
        // this thread's ring; the overlay separates them by `ScopeKind`.
        crate::profile_scope!("encode.frame");
        let CanvasPools {
            shapes: canvas_shapes,
            records: shape_records,
            fills,
            fill_depths,
        } = canvas;
        {
            // RFC-0030 §I1 sub-scope: everything this frame hands to the GPU
            // that is *not* instance data, the vector MSDF atlas layers and
            // the texture cache's decoded images. Both are texture writes, so
            // they scale with content churn rather than with node count, and
            // separating them is what tells a one-off upload spike apart from
            // a steady per-frame cost.
            crate::profile_scope!("encode.uploads");
            // RFC-0009 §2-C (no side-channel GPU writes): the single place this
            // atlas is ever written to. Applied unconditionally (not gated on
            // `should_draw` below) so a pending upload is never silently
            // dropped on a skip-frame.
            // The layers native views wrote this frame (RFC-0039), under the
            // same rule: written here and nowhere else, whether or not the
            // frame goes on to draw. Persistent textures (RFC-0069 §10a) are
            // kept, written and released here too, before any pass opens.
            if !self.round_open {
                self.persistent_textures.begin_frame();
                #[cfg(feature = "external-textures")]
                self.external_textures.begin_frame();
            }
            #[cfg(feature = "external-textures")]
            self.pending_external_completions.clear();
            for request in native.textures {
                match &request.source {
                    crate::render::OwnedTextureSource::Layer {
                        pipeline,
                        layer,
                        pixels,
                    } => {
                        if !self
                            .pipelines
                            .write_layer(&self.queue, *pipeline, *layer, pixels)
                        {
                            refused_layer(pipeline.name(), *layer);
                        }
                    }
                    crate::render::OwnedTextureSource::Texture { view, key, desc } => {
                        self.persistent_textures.keep(
                            &self.device,
                            &self.texture_bind_group_layout,
                            &self.image_sampler,
                            crate::render::PersistentTextureId {
                                view: *view,
                                key: *key,
                            },
                            *desc,
                        );
                    }
                    // Drawn into its texture before this frame was encoded;
                    // here it is only used, like a touch.
                    crate::render::OwnedTextureSource::Frame { view, key, .. }
                    | crate::render::OwnedTextureSource::Touch { view, key } => {
                        self.persistent_textures
                            .touch(crate::render::PersistentTextureId {
                                view: *view,
                                key: *key,
                            });
                    }
                    crate::render::OwnedTextureSource::Write {
                        view,
                        key,
                        rect,
                        pixels,
                    } => {
                        self.persistent_textures.write(
                            &self.queue,
                            crate::render::PersistentTextureId {
                                view: *view,
                                key: *key,
                            },
                            *rect,
                            pixels,
                        );
                    }
                    crate::render::OwnedTextureSource::Release { view, key } => {
                        let id = crate::render::PersistentTextureId {
                            view: *view,
                            key: *key,
                        };
                        self.persistent_textures.release(id);
                        self.release_frame_target(id);
                        #[cfg(feature = "external-textures")]
                        self.external_textures.release(id, &self.queue);
                    }
                    crate::render::OwnedTextureSource::ReleaseView { view } => {
                        self.persistent_textures.release_view(*view);
                        self.release_frame_targets_of(*view);
                        #[cfg(feature = "external-textures")]
                        self.external_textures.release_view(*view);
                    }
                    #[cfg(feature = "external-textures")]
                    crate::render::OwnedTextureSource::ImportExternal {
                        view,
                        key,
                        format,
                        source,
                    } => {
                        self.external_textures.import_standalone(
                            &self.device,
                            &self.texture_bind_group_layout,
                            &self.image_sampler,
                            crate::render::PersistentTextureId {
                                view: *view,
                                key: *key,
                            },
                            *format,
                            source,
                        );
                    }
                    #[cfg(feature = "external-textures")]
                    crate::render::OwnedTextureSource::ImportChainSlot {
                        view,
                        chain_key,
                        slot,
                        format,
                        source,
                        chain,
                    } => {
                        self.external_textures.import_chain_slot(
                            &self.device,
                            &self.texture_bind_group_layout,
                            &self.image_sampler,
                            crate::render::PersistentTextureId {
                                view: *view,
                                key: *chain_key,
                            },
                            *slot,
                            *format,
                            source,
                            chain,
                        );
                    }
                    #[cfg(feature = "external-textures")]
                    crate::render::OwnedTextureSource::ResolveChain {
                        view,
                        key,
                        chain: _,
                    } => {
                        self.external_textures.resolve_chain(
                            crate::render::PersistentTextureId {
                                view: *view,
                                key: *key,
                            },
                            &self.device,
                            &mut self.pending_external_completions,
                        );
                    }
                    // The one-frame uploads of RFC-0039: recorded, and drawn
                    // by nothing (see `upload_texture`'s deprecation).
                    crate::render::OwnedTextureSource::Rgba8 { .. }
                    | crate::render::OwnedTextureSource::Path(_) => {}
                }
            }
            #[cfg(feature = "external-textures")]
            {
                self.external_textures.poll_pending(&self.queue);
                if self.is_device_lost() {
                    self.external_textures.handle_device_lost();
                }
            }
            // A batch that names a persistent texture keeps it for this frame
            // even if the view emitted it without asking again.
            for batch in native.batches {
                if let Some(id) = batch.texture {
                    self.persistent_textures.touch(id);
                }
            }
            if !self.round_open {
                self.trim_persistent_textures();
            }
            let applied = self.vector_atlas.apply_uploads(
                vector_msdf::AtlasGpu {
                    device: &self.device,
                    queue: &self.queue,
                    layout: &self.vector_atlas_layout,
                    sampler: &self.vector_sampler,
                },
                atlas_uploads,
            );
            if let Some(tx) = &self.vector_ack_tx {
                for id in applied {
                    // The dev JIT cache may have already dropped this entry (a
                    // hot-reload invalidated it); a disconnected/full receiver is
                    // not this encoder's problem, so ignore the send result.
                    let _ = tx.send(id);
                }
            }

            self.request_textures(textures);
        }

        self.drain_gpu_samples_into_telemetry();

        // RFC-0039 and the digest-completeness rule: a native view's batch is
        // opaque bytes, so there is no per-instance dirty bit to read and no
        // rect to union into the scissor. What there is, is the bytes
        // themselves: a digest of this frame's batches against last frame's
        // answers "did this widget's pixels change" exactly, and a change
        // repaints in full.
        //
        // Full rather than scissored because a batch's bounds are not knowable
        // from here: the instances are the package's own type, and guessing at
        // their extent is how a widget ends up half-painted. A digest over a
        // few kilobytes is cheap; a wrong rect is a bug nobody can see coming.
        let native_digest = native_batch_digest(native.batches);
        let native_changed = native_digest != self.t.last_native_digest;
        self.t.last_native_digest = native_digest;
        // A persistent texture written or remade this frame changes pixels
        // without changing the instance bytes that draw it, so the digest
        // above cannot see it. Repaint in full rather than guess which quads
        // sampled it: a write is occasional, a stale image is forever.
        #[cfg(feature = "external-textures")]
        let persistent_changed = self.persistent_textures.changed_this_frame()
            || self.external_textures.changed_this_frame()
            || self.frame_targets.take_drawn();
        #[cfg(not(feature = "external-textures"))]
        let persistent_changed =
            self.persistent_textures.changed_this_frame() || self.frame_targets.take_drawn();

        if self.t.persistent.is_none() {
            self.t.persistent = Some(PersistentTarget::new(
                &self.device,
                self.surface_format,
                self.t.phys_w,
                self.t.phys_h,
            ));
            self.t.needs_full_redraw = true;
        }
        let full_redraw = needs_full_redraw_this_frame(
            self.t.needs_full_redraw || dirty.full || native_changed || persistent_changed,
            self.t.last_instance_count,
            instances.len(),
            self.t.last_text_count,
            texts.len(),
        );
        // `DecoratedBox`/`TextureSampler` no longer force a full,
        // unscissored redraw just by being present, they now carry their own
        // `dirty` bit and contribute to the same incremental scissor union as
        // text and solid boxes (RFC-0001 §3.3).

        // The per-instance dirty bits the frame carries (RFC-0032 §R3 step 6).
        //
        // This used to be `vec![true; instances.len()]`, and the comment here
        // used to explain why that was the only honest answer: `BoxInstance`
        // is a GPU `Pod` type with no room for a dirty bit, and the lowering
        // re-emitted every instance each tick, so "all of them might have
        // changed" was the truth. It is no longer, the interpreter now
        // compares each instance's resolved values against last frame's and
        // says which ones actually moved, so the scissor union can be the
        // dirty region instead of the whole frame.
        //
        // The fallback is deliberate rather than defensive: a caller that
        // hands over a frame whose bits were never computed (a hand-built
        // frame in a test, a subsystem populating the pools directly) gets the
        // old all-dirty behaviour and a correct picture, not a silently
        // under-drawn one.
        let frame_dirty = dirty.instances;
        let fallback;
        let instances_dirty: &[bool] = if frame_dirty.len() == instances.len() {
            frame_dirty
        } else {
            fallback = vec![true; instances.len()];
            &fallback
        };

        // Only meaningful on a non-full-redraw frame, every primitive is
        // drawn regardless of its dirty bit when `full_redraw` is true.
        //
        // RFC-0030 §I1 sub-scope. This is a linear scan of **every** pool,
        // unioning the bounds of everything dirty with where it was last
        // frame, and it was previously invisible: it lives directly in
        // `encode.frame`, so its cost showed up only as self-time that no row
        // explained. §I1's own standard, a breakdown whose parts add up to
        // its parent, was not being met, and the gap was large enough to
        // matter (it is the second-largest term in the frame on a text-heavy
        // scene). Naming it is what makes "the frame got slower because there
        // are more primitives to *consider*, not more to draw" a readable
        // sentence rather than an inference.
        let scissor = if full_redraw {
            None
        } else {
            crate::profile_scope!("encode.scissor");
            compute_scissor(
                &ScissorInputs {
                    texts,
                    text_wrap: clips.text_wrap,
                    prev_texts: &self.t.last_text_bounds,
                    instances,
                    instances_dirty,
                    prev_boxes: &self.t.last_box_bounds,
                    decorated,
                    prev_decorated: &self.t.last_decorated_bounds,
                    textures,
                    prev_textures: &self.t.last_texture_bounds,
                    canvas_shapes,
                    prev_canvas: &self.t.last_canvas_bounds,
                    ripples,
                    prev_ripples: &self.t.last_ripple_bounds,
                    backdrops,
                    prev_backdrops: &self.t.last_backdrop_bounds,
                    damage: dirty.damage,
                },
                self.t.scale_factor,
                self.t.phys_w,
                self.t.phys_h,
            )
        };

        // Nothing to (re)draw into `persistent_color` this frame: not a full
        // redraw, no `TextLine` is dirty, and no vector glyph just landed. The
        // swapchain still gets a fresh copy of `persistent_color` below, just
        // unchanged from last frame. A fresh `atlas_uploads` entry forces a
        // draw even with an empty scissor, since a placeholder→resident
        // transition changes a `VectorInstance`'s content but not its rect,
        // the scissor union (rect-based) would otherwise miss it entirely.
        let should_draw = full_redraw || scissor.is_some() || !atlas_uploads.is_empty();
        self.t.last_frame_scissored = !full_redraw && scissor.is_some();
        self.t.last_frame_full_redraw = full_redraw;

        // ── Pass segmentation (RFC-0017 z-layers × RFC-0023 backdrops) ────────
        let totals = LayerMark {
            solid: u32::try_from(instances.len()).unwrap_or(u32::MAX),
            decorated: u32::try_from(decorated.len()).unwrap_or(u32::MAX),
            texture: u32::try_from(textures.len()).unwrap_or(u32::MAX),
            vector: u32::try_from(vectors.len()).unwrap_or(u32::MAX),
            text: u32::try_from(texts.len()).unwrap_or(u32::MAX),
            canvas: u32::try_from(canvas_shapes.len()).unwrap_or(u32::MAX),
            ripple: u32::try_from(ripples.len()).unwrap_or(u32::MAX),
            backdrop: u32::try_from(backdrops.len()).unwrap_or(u32::MAX),
            native: u32::try_from(native.batches.len()).unwrap_or(u32::MAX),
            fill: u32::try_from(fills.len()).unwrap_or(u32::MAX),
        };
        let segments = split_groups(compute_segments(layers, backdrop_marks, &totals), groups);
        let persistent = self.t.persistent.get_or_insert_with(|| {
            PersistentTarget::new(
                &self.device,
                self.surface_format,
                self.t.phys_w,
                self.t.phys_h,
            )
        });
        // RFC-0011 T4: the offscreen target exists from the first frame that
        // has a group and never before, so an application with no translucent
        // container holds no extra texture at all.
        if !groups.is_empty() {
            let size = (persistent.color.width(), persistent.color.height());
            self.groups.ensure(&self.device, self.surface_format, size);
        }

        // ── Who owns what, for the rest of this frame ─────────────────────────
        //
        // Dev surfaces are always emitted last and always open their own
        // z-layer, so in every pool they are a *suffix*, and so, therefore,
        // are the segments that draw them. Two indices are all the attribution
        // below needs, and both degrade to "there are none" when the frame
        // carries no dev surfaces.
        let dev_text_start = dev_base.map_or(texts.len(), |b| {
            usize::try_from(b.text)
                .unwrap_or(usize::MAX)
                .min(texts.len())
        });
        let dev_segment_start = dev_base.map_or(segments.len(), |b| {
            segments
                .iter()
                .position(|s| segment_belongs_to(s, b))
                .unwrap_or(segments.len())
        });

        // ── Text prepare (before the render pass) ─────────────────────────────
        if should_draw {
            // RFC-0030 §I1 sub-scope: glyph shaping, atlas residency and the
            // text pipeline's own vertex staging. It is the term RFC-0032
            // exists to skip for clean subtrees, so it has to be readable on
            // its own rather than folded into the pass recording next to it.
            crate::profile_scope!("encode.glyphs");
            let viewport_dirty = self.t.viewport_dirty;
            // One glyph batch per pass segment (z-layer batches, further split
            // at backdrop barriers), shaping inside `prepare` stays global,
            // so this partition costs nothing beyond one extra small vertex
            // buffer per extra segment.
            let text_ranges: Vec<std::ops::Range<usize>> =
                segments.iter().map(|s| s.text.clone()).collect();
            self.text_pipeline.prepare(
                &self.device,
                &self.queue,
                texts,
                depths.text,
                self.t.scale_factor,
                viewport_dirty,
                clips.table,
                clips.text,
                clips.text_wrap,
                &text_ranges,
                dev_text_start,
            )?;
        }
        self.t.viewport_dirty = false;

        // ── Command encoding ──────────────────────────────────────────────────
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ByardCore - Frame Command Encoder"),
            });

        // RFC-0037 `clip(path)`: the masks are rasterised first, in the same
        // command buffer and before the pass that samples them, so the
        // coverage a fragment reads is this frame's and never last frame's.
        // A frame with no path clip records nothing here.
        let masks_moved = self.clip_masks.prepare(
            &self.device,
            &self.queue,
            &mut encoder,
            clips.masks,
            self.t.scale_factor,
        );
        if masks_moved {
            // The strip grew, so the bind group that names it is stale.
            self.viewport_bind_group = build_viewport_bind_group(
                &self.device,
                &self.viewport_layout,
                &self.viewport_buffer,
                &self.clip_buffer,
                &self.clip_masks,
            );
        }

        // The clip table the fragment shaders will read (RFC-0037). Written
        // once per frame, before any pass: a clip is frame data, and the
        // dynamic offset the draw loop sets is the only per-run cost. After
        // the masks, because an entry that names one carries where it landed.
        self.upload_clips(clips.table);

        let persistent = self.t.persistent.get_or_insert_with(|| {
            PersistentTarget::new(
                &self.device,
                self.surface_format,
                self.t.phys_w,
                self.t.phys_h,
            )
        });
        if should_draw {
            let geometry = instances.len()
                + decorated.len()
                + textures.len()
                + vectors.len()
                + canvas_shapes.len()
                + fills.iter().map(|f| f.mesh.vertices.len()).sum::<usize>()
                + native
                    .batches
                    .iter()
                    .map(|b| b.count as usize)
                    .sum::<usize>();
            persistent.ready_depth(&self.device, geometry <= BRIEF_DEPTH_GEOMETRY);
            let mut backdrop_draw = BackdropDraw {
                pipes: &self.backdrop_pipelines,
                scratch: &mut self.blur_scratch,
                persistent: &persistent.color,
                format: self.surface_format,
                auto_capable: self.blur_auto_capable,
                backdrops,
            };
            draw_ui_pass(
                &mut encoder,
                &persistent.view,
                &persistent.depth.view,
                &self.device,
                &DrawPipelines {
                    registry: &self.pipelines,
                    clear: &self.clear_pipeline,
                },
                &self.viewport_bind_group,
                &self.quad_buffer,
                &mut self.text_pipeline,
                full_redraw,
                scissor,
                (self.t.scale_factor, self.t.phys_w, self.t.phys_h),
                &DrawPrimitives {
                    ground: dirty.ground,
                    instances,
                    decorated,
                    lights,
                    textures,
                    texture_cache: &self.texture_cache,
                    vectors,
                    vector_atlas: &self.vector_atlas,
                    canvas_shapes,
                    shape_records,
                    ripples,
                    native: native.batches,
                    fills,
                    fill_depths,
                    solid_depths: depths.solid,
                    decorated_depths: depths.decorated,
                    texture_depths: depths.texture,
                    canvas_depths: depths.canvas,
                    clips,
                    persistent_textures: &self.persistent_textures,
                    #[cfg(feature = "external-textures")]
                    external_textures: &self.external_textures,
                },
                &segments,
                dev_segment_start,
                &mut backdrop_draw,
                GroupDraw {
                    compositor: &self.groups,
                    groups,
                    scale: self.t.scale_factor,
                },
                self.gpu_timer.as_ref(),
                &mut self.arena,
                &mut self.canvas_records,
                &mut self.staging,
                &self.queue,
            )?;
            // Only when a pass actually ran this frame, resolving an
            // untouched query set would read stale or never-written slots.
            // The matching `request_map` happens in `submit`, once this
            // encoder's command buffer has actually reached the queue.
            if let Some(timer) = &mut self.gpu_timer {
                timer.resolve_and_copy(&mut encoder);
                self.gpu_timing_pending = true;
            }
        }

        // ── Composite onto the swapchain image ────────────────────────────────
        //
        // Always a full, unscissored copy, every frame, regardless of
        // `should_draw`, see `persistent_color`'s doc comment for why the
        // swapchain's own previous contents can never be assumed valid.
        //
        // Drawn only where it cannot be copied. A texture a view's frame is kept
        // in can be, on every backend, and has to be: it holds the same bytes
        // under the sRGB twin of the format they were drawn in.
        let presenter = self
            .presenter
            .as_ref()
            .filter(|_| !target.usage().contains(wgpu::TextureUsages::COPY_DST));
        if let Some(presenter) = presenter {
            presenter.draw(&self.device, &mut encoder, &persistent.view, target);
        } else {
            encoder.copy_texture_to_texture(
                persistent.color.as_image_copy(),
                target.as_image_copy(),
                wgpu::Extent3d {
                    width: self.t.phys_w,
                    height: self.t.phys_h,
                    depth_or_array_layers: 1,
                },
            );
        }

        self.last_vectors.clear();
        self.last_vectors.extend_from_slice(vectors);

        // RFC-0030 §I1 sub-scope. Recording every primitive's bounds for next
        // frame's scissor is another whole-pool linear pass that used to sit
        // in `encode.frame`'s unexplained self-time, next to `encode.scissor`
        //, the two are a matched pair, one reading last frame's record and
        // one writing this frame's, and neither was visible.
        {
            crate::profile_scope!("encode.bookkeeping");
            update_frame_bookkeeping(
                self,
                instances,
                texts,
                clips.text_wrap,
                decorated,
                textures,
                canvas_shapes,
                ripples,
                backdrops,
            );
        }

        // RFC-0030 §I1 sub-scope. `finish` is where `wgpu` validates and
        // assembles the whole command buffer, so it scales with how many
        // passes and draws the frame recorded, which is precisely what an
        // overlay with its own layer and its own blurred pane adds. It was the
        // single largest unexplained term in `encode.frame`.
        crate::profile_scope!("encode.finish");
        Ok(encoder.finish())
    }

    /// How many times the clip-mask strip has been rasterised (RFC-0037
    /// `clip(path)`). A frame whose path clips did not change must not add to
    /// it; that is the whole of the steady-state guarantee for masks.
    #[must_use]
    pub const fn clip_mask_rasterisations(&self) -> u64 {
        self.clip_masks.rasterised()
    }

    /// How many bind groups the backdrop blur has created, ever. Steady
    /// frosted panes must not move it (RFC-0033 §G5): the bind groups live with
    /// the scratch textures and are rebuilt only when those are recreated or
    /// the instance arena replaces its buffer.
    #[must_use]
    pub fn backdrop_bind_groups_created(&self) -> u32 {
        self.backdrop_pipelines.bind_groups_created()
    }

    /// How many GPU buffers and bind groups the clip-mask atlas has created,
    /// ever. A frame whose masks change but fit what it already holds must not
    /// move it.
    #[must_use]
    pub const fn clip_mask_gpu_creations(&self) -> u32 {
        self.clip_masks.gpu_creations()
    }

    /// Whether an opacity-group target has ever been allocated (RFC-0011 T4).
    ///
    /// Exposed for the fast-path assertion: a frame with no group must not
    /// have caused one, because a full-frame offscreen texture is exactly the
    /// kind of cost that is invisible until someone measures memory.
    #[must_use]
    pub const fn has_group_target(&self) -> bool {
        self.groups.has_target()
    }

    /// Encodes a frame from a [`RenderFrame`] published by the Relay.
    ///
    /// # Skipped frames
    ///
    /// The relay is latest-wins, so most published frames never reach here.
    /// That used to be handled at this end: [`RenderFrame::version`] carried a
    /// counter, a gap meant "a frame with dirty text was dropped", and the
    /// response was to force a full redraw with every line marked dirty.
    ///
    /// It is handled at the *other* end now. `Relay::publish` folds an
    /// unrendered frame's dirty bits into its replacement
    /// ([`RenderFrame::merge_dirty_from`]), so no dirty bit is ever lost and
    /// there is nothing here to compensate for. The difference is not
    /// cosmetic: a logic thread that outruns the display, i.e. every logic
    /// thread, skipped frames constantly, so the old rule fired on nearly
    /// every frame and handed back the entire benefit of RFC-0032's dirty set.
    ///
    /// # Errors
    ///
    /// Same error variants as [`encode_frame`](Self::encode_frame).
    pub fn encode_frame_from_relay(
        &mut self,
        target: &wgpu::Texture,
        frame: &RenderFrame,
    ) -> Result<wgpu::CommandBuffer, ByardError> {
        // RFC-0034: the paint `FontSystem` is brought level with the logic
        // thread's *before* anything in this frame is shaped. A family the
        // measurer knows and this side does not would shape in the system font
        // and then be cached under a key claiming otherwise, which is exactly
        // the failure the font-agreement rule (see `FontTable`) forbids: every
        // string laid out to the wrong width, nothing visibly broken.
        self.text_pipeline.register_fonts(frame.fonts());
        // Frames native views draw into textures (RFC-0077 §7) are drawn
        // first, so this frame samples what they drew. In one round with it,
        // so the glyph atlas and the image cache keep what both use.
        let own_round = !self.round_open
            && frame
                .native_textures()
                .iter()
                .any(|r| matches!(r.source, crate::render::OwnedTextureSource::Frame { .. }));
        if own_round {
            self.begin_round();
        }
        let drawn = self.draw_requested_frames(frame.native_textures());
        let cmd = drawn.and_then(|()| {
            self.encode_frame_with_decorations(
                target,
                frame.instances(),
                frame.texts(),
                (frame.decorated(), frame.lights()),
                frame.textures(),
                frame.vector_instances(),
                CanvasPools {
                    shapes: frame.canvas_shapes(),
                    records: frame.shape_records(),
                    fills: frame.fills(),
                    fill_depths: frame.fill_depths(),
                },
                frame.ripples(),
                frame.atlas_uploads(),
                (frame.backdrops(), frame.backdrop_marks()),
                frame_draw_depths(frame),
                frame_clips(frame),
                FrameDirty {
                    instances: frame.instances_dirty(),
                    // A rotated group's changed regions are known upright, not
                    // where its rotation puts them on screen: draw such a frame whole.
                    full: frame.wants_full_redraw() || frame.has_rotated_group(),
                    ground: frame.ground(),
                    damage: frame.damage(),
                },
                frame.layer_marks(),
                frame.groups(),
                NativeFrameData {
                    batches: frame.native_batches(),
                    textures: frame.native_textures(),
                },
                frame.dev_base(),
            )
        });
        if own_round {
            self.end_round();
        }
        let cmd = cmd?;
        self.t.last_relay_version = frame.version();
        Ok(cmd)
    }

    /// Requests decode of every texture source in `textures` before the render
    /// pass. With an I/O context the decode runs on the relay's pool and
    /// the upload happens later via [`apply_decoded`](Self::apply_decoded), so
    /// the render thread never blocks on I/O here. A bare encoder with no
    /// relay falls back to a synchronous decode+upload, used only by
    /// GPU-readback tests, which never carry images, so this branch is a safety
    /// net rather than a hot path.
    fn request_textures(&mut self, textures: &[crate::frame::TextureSampler]) {
        // Every frame is a tick of the cache's clock, whether or not it draws an
        // image: that is what lets an image that stopped being drawn age out.
        // Inside a round the clock ticks once, when the round begins, so a
        // second surface does not make the first one's images look older.
        if !self.round_open {
            self.texture_cache.begin_frame();
        }
        if let Some(io) = &self.io {
            let handle = io.handle.clone();
            let tx = io.tx.clone();
            for t in textures {
                self.texture_cache.ensure(
                    &handle,
                    &tx,
                    &crate::imaging::source::key(&t.src, t.rect, self.t.scale_factor),
                );
            }
        } else {
            for t in textures {
                if crate::imaging::source::handles(&t.src) {
                    continue;
                }
                // Already resident: uploaded by the host, as a platform view's
                // snapshot is, so there is no file to decode.
                if self.texture_cache.mark_used(&t.src) {
                    continue;
                }
                let decoded = texture_sampler::DecodedImage {
                    src: t.src.clone(),
                    result: texture_sampler::decode_rgba(&t.src),
                };
                self.texture_cache.apply_decoded(
                    &self.device,
                    &self.queue,
                    &self.texture_bind_group_layout,
                    &self.image_sampler,
                    decoded,
                );
                self.texture_cache.mark_used(&t.src);
            }
        }
        // After every image this frame draws has been marked, so none of them
        // can be chosen. Inside a round, after every surface's has.
        if !self.round_open {
            self.texture_cache.trim();
        }
    }

    /// Sets how much VRAM decoded images may hold before idle ones are
    /// evicted (default [`texture_sampler::DEFAULT_TEXTURE_BUDGET_BYTES`]).
    /// Images drawn in the current frame are never evicted, so a view that
    /// shows more than the budget goes over it instead of thrashing.
    pub fn set_texture_budget(&mut self, bytes: u64) {
        self.texture_cache.set_budget(bytes);
    }

    /// VRAM currently held by decoded images, in bytes.
    #[must_use]
    pub const fn texture_cache_bytes(&self) -> u64 {
        self.texture_cache.resident_bytes()
    }

    /// Sets how much VRAM persistent textures may hold before hidden ones are
    /// evicted (RFC-0069 §10a), default
    /// [`persistent_texture::DEFAULT_PERSISTENT_TEXTURE_BUDGET_BYTES`].
    pub fn set_persistent_texture_budget(&mut self, bytes: u64) {
        self.persistent_textures.set_budget(bytes);
    }

    /// Sets the per-view share of that budget, default
    /// [`persistent_texture::DEFAULT_PER_VIEW_TEXTURE_BUDGET_BYTES`].
    pub fn set_persistent_texture_per_view_budget(&mut self, bytes: u64) {
        self.persistent_textures.set_per_view_budget(bytes);
    }

    /// VRAM currently held by persistent textures, in bytes (RFC-0069 §10a).
    #[must_use]
    pub const fn persistent_texture_bytes(&self) -> u64 {
        self.persistent_textures.resident_bytes()
    }

    /// Bytes ever uploaded into persistent textures through writes
    /// (RFC-0069 §10a). A steady frame that only draws does not move it.
    #[must_use]
    pub const fn persistent_texture_uploads(&self) -> u64 {
        self.persistent_textures.uploaded_bytes()
    }

    /// Persistent textures evicted under a budget, ever (RFC-0069 §10a).
    #[must_use]
    pub const fn persistent_texture_evictions(&self) -> u64 {
        self.persistent_textures.evictions()
    }

    /// How many persistent textures are held (RFC-0069 §10a).
    #[must_use]
    pub fn persistent_texture_count(&self) -> usize {
        self.persistent_textures.len()
    }

    /// VRAM held by the persistent textures of `view`, in bytes
    /// (RFC-0069 §10a).
    #[must_use]
    pub fn persistent_texture_view_bytes(&self, view: crate::render::NativeViewId) -> u64 {
        self.persistent_textures.view_bytes(view)
    }

    /// Installs the channel evicted persistent textures are reported through,
    /// for the logic thread to hand to the views that owned them
    /// (RFC-0069 §10a).
    pub fn set_texture_lost_sender(
        &mut self,
        tx: crossbeam_channel::Sender<crate::render::TextureLost>,
    ) {
        self.texture_lost_tx = Some(tx);
    }

    /// Sets the probed external-texture backend support for this encoder
    /// (RFC-0069 §10b).
    #[cfg(feature = "external-textures")]
    pub fn set_external_support(&mut self, support: crate::render::ExternalSupport) {
        self.external_support = support;
    }

    /// Returns the probed external-texture backend support (RFC-0069 §10b).
    #[cfg(feature = "external-textures")]
    #[must_use]
    pub const fn external_support(&self) -> &crate::render::ExternalSupport {
        &self.external_support
    }

    /// How many standalone external textures and chains are currently imported.
    #[cfg(feature = "external-textures")]
    #[must_use]
    pub fn external_texture_count(&self) -> usize {
        self.external_textures.len()
    }

    /// Whether the device is gone. Nothing drawn with it shows any more, and
    /// everything it held has to be made again on another.
    #[must_use]
    pub fn is_device_lost(&self) -> bool {
        self.device_lost.is_lost()
    }

    /// Calls `waker` when the device is lost, since no event of the host says
    /// so. The first one installed stays.
    pub fn set_device_lost_waker(&self, waker: crate::relay::FrameWaker) {
        self.device_lost.tell(waker);
    }

    /// Total GPU memory footprint of currently imported external textures.
    #[cfg(feature = "external-textures")]
    #[must_use]
    pub fn external_texture_bytes(&self) -> u64 {
        self.external_textures.imported_bytes()
    }

    /// Marks the device lost on the encoder, dropping external textures and
    /// reporting `on_texture_lost` notices (RFC-0069 §10b).
    #[cfg(feature = "external-textures")]
    pub fn notify_external_device_lost(&mut self) {
        self.device_lost.happened();
        self.external_textures.handle_device_lost();
        if let Some(tx) = &self.texture_lost_tx {
            self.external_textures.drain_lost(|id| {
                let _ = tx.send(crate::render::TextureLost {
                    view: id.view,
                    key: id.key,
                });
            });
        }
    }

    /// Installs the async-decode plumbing: the relay's I/O runtime handle
    /// (decode tasks are spawned here) and the type-erased result sender (they
    /// report decoded pixels back through it). Called once by the engine after
    /// it has both a `Relay` and this encoder. Until set, image decode falls
    /// back to a synchronous path (see [`Self::encode_frame_with_decorations`]).
    pub fn set_io_context(
        &mut self,
        handle: crate::task::Handle,
        tx: texture_sampler::DecodeResultSender,
    ) {
        self.io = Some(IoContext { handle, tx });
    }

    /// Installs the channel this encoder reports applied vector-atlas-upload
    /// ids through (RFC-0009 §2-C), so the dev JIT cache stops re-sending an
    /// upload once it knows the render thread actually applied it.
    pub fn set_vector_ack_sender(&mut self, tx: crossbeam_channel::Sender<u64>) {
        self.vector_ack_tx = Some(tx);
    }

    /// Decodes again every image drawn from the file at `changed` (dev hot
    /// reload); the previous picture keeps drawing until the new one lands.
    /// A bare encoder with no I/O context has nothing cached to reload.
    pub fn reload_image(&mut self, changed: &std::path::Path) {
        if let Some(io) = &self.io {
            self.texture_cache.reload(&io.handle, &io.tx, changed);
        }
    }

    /// Prepare extension pictures for a single offscreen shot without a relay.
    /// Live windows queue their decodes automatically and never wait for them.
    pub async fn prepare_pictures(&mut self, textures: &[crate::frame::TextureSampler]) {
        for texture in textures {
            let key = crate::imaging::source::key(&texture.src, texture.rect, self.t.scale_factor);
            if let std::borrow::Cow::Owned(key) = key
                && !self.texture_cache.mark_used(&key)
            {
                self.apply_decoded(texture_sampler::picture(key).await);
            }
        }
    }

    /// Uploads one async decode result on the render thread. Called by
    /// the engine for each [`DecodedImage`] drained from the relay's I/O
    /// channel, before encoding the next frame. The GPU upload is fast; the
    /// expensive decode already happened off-thread. Because every primitive is
    /// re-emitted dirty each tick, the newly-`Ready` texture repaints
    /// on the next frame without any extra dirty signal.
    pub fn apply_decoded(&mut self, decoded: DecodedImage) {
        self.texture_cache.apply_decoded(
            &self.device,
            &self.queue,
            &self.texture_bind_group_layout,
            &self.image_sampler,
            decoded,
        );
    }

    /// Trims GPU and CPU encoder caches in response to system memory pressure
    /// (RFC-0072 §4).
    ///
    /// - `Moderate`: trims off-screen decoded images above budget (0-frame idle
    ///   threshold), shrinks CPU staging scratch and clip buffer slack, trims
    ///   instance arena capacity above the 60-frame high-water mark, and trims
    ///   the glyph atlas.
    /// - `Critical`: all of `Moderate`, plus evicts all off-screen decoded
    ///   images, rebuilds the glyph and vector atlases to the last frame's
    ///   working set, and releases off-screen group and backdrop scratch layers.
    pub fn trim_memory_pressure(&mut self, level: crate::MemoryPressure) {
        #[cfg(feature = "external-textures")]
        self.external_textures.poll_pending(&self.queue);
        self.texture_cache.trim_pressure(level);
        // The decoders' idle buffers go with the decoded images they held,
        // before the heap trim below returns their pages.
        match level {
            crate::MemoryPressure::Moderate => crate::imaging::trim_pool_to_recent(),
            crate::MemoryPressure::Critical => crate::imaging::trim_pool(),
        }
        self.staging.release();
        self.gpu_samples_scratch.clear();
        self.gpu_samples_scratch.shrink_to_fit();

        if self.arena.trim_slack(&self.device) {
            self.canvas_records
                .upload(&self.device, &self.queue, &self.arena);
        }

        let min_clips = self.last_clip_count.max(16).next_power_of_two();
        if self.clip_capacity > min_clips {
            self.clip_buffer = crate::gpu::Tracked::buffer(
                &self.device,
                crate::gpu::Kind::Staging,
                &wgpu::BufferDescriptor {
                    label: Some("ByardCore - Clip Table"),
                    size: CLIP_STRIDE * u64::from(min_clips),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            );
            self.clip_capacity = min_clips;
            self.viewport_bind_group = build_viewport_bind_group(
                &self.device,
                &self.viewport_layout,
                &self.viewport_buffer,
                &self.clip_buffer,
                &self.clip_masks,
            );
        }

        self.text_pipeline
            .trim_pressure(&self.device, &self.queue, level);

        if level == crate::MemoryPressure::Critical {
            self.vector_atlas.rebuild_to_working_set(
                vector_msdf::AtlasGpu {
                    device: &self.device,
                    queue: &self.queue,
                    layout: &self.vector_atlas_layout,
                    sampler: &self.vector_sampler,
                },
                &self.last_vectors,
            );
            self.last_vectors.shrink_to_fit();
            self.groups.release_target();
            self.pipelines.trim_pressure(level);
            self.blur_scratch.clear();
            self.blur_scratch.shrink_to_fit();

            self.t.viewport_dirty = true;
            self.t.needs_full_redraw = true;
            for parked in &mut self.parked {
                parked.viewport_dirty = true;
                parked.needs_full_redraw = true;
                if parked.persistent.is_none()
                    && let Some(text) = parked.text.as_mut()
                {
                    TextGlyphPipeline::clear_parked_target(text);
                }
            }
            // Let the driver finish with the buffers just dropped before the
            // background worker hands the pages back.
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            crate::telemetry::request_heap_trim();
        }
    }

    /// Physical edge length of the MSDF vector atlas texture, for tests.
    #[must_use]
    pub const fn vector_atlas_size(&self) -> u32 {
        self.vector_atlas.physical_size()
    }
}

/// Updates the structural-change bookkeeping consulted by
/// [`needs_full_redraw_this_frame`] and [`compute_scissor`] on the *next*
/// `encode_frame` call.
///
/// Extracted out of `encode_frame` purely to keep that function under
/// clippy's line-count threshold.
#[allow(clippy::too_many_arguments)]
fn update_frame_bookkeeping(
    state: &mut EncoderSubsystem,
    instances: &[BoxInstance],
    texts: &[TextLine],
    text_wrap: &[Option<f32>],
    decorated: &[crate::frame::DecoratedBox],
    textures: &[crate::frame::TextureSampler],
    canvas_shapes: &[crate::frame::CanvasShape],
    ripples: &[RippleInstance],
    backdrops: &[BackdropInstance],
) {
    state.t.needs_full_redraw = false;
    state.t.last_instance_count = instances.len();
    state.t.last_text_count = texts.len();
    // Recomputed for every primitive (not just dirty ones), a clean
    // primitive's bounds are unchanged from last frame anyway, so this is a
    // no-op for it, and it keeps each `last_*_bounds` positionally aligned with
    // its slice without needing a separate "did this move" check.
    //
    // Into the vectors the last frame filled rather than into new ones: seven
    // `collect`s here were seven heap allocations every frame, for a result
    // the same length as the one they replaced.
    refill(
        &mut state.t.last_text_bounds,
        texts.iter().enumerate().map(|(i, line)| {
            let wrap = text_wrap.get(i).copied().flatten();
            text_line_bounds(line, wrap)
        }),
    );
    refill(
        &mut state.t.last_box_bounds,
        instances.iter().map(box_bounds),
    );
    refill(
        &mut state.t.last_decorated_bounds,
        decorated.iter().map(decorated_bounds),
    );
    refill(
        &mut state.t.last_canvas_bounds,
        canvas_shapes.iter().map(canvas_bounds),
    );
    refill(
        &mut state.t.last_ripple_bounds,
        ripples.iter().map(ripple_bounds),
    );
    refill(
        &mut state.t.last_backdrop_bounds,
        backdrops.iter().map(backdrop_bounds),
    );
    refill(
        &mut state.t.last_texture_bounds,
        textures.iter().map(|t| rect_of(t.rect)),
    );
}

/// Replaces the contents of `bounds` with `rects`, keeping its allocation.
fn refill(bounds: &mut Vec<Rect>, rects: impl Iterator<Item = Rect>) {
    bounds.clear();
    bounds.extend(rects);
}

/// Draws the UI render pass: a scissored clear quad (incremental frames
/// only), every `SolidBox` instance, then every `TextLine`, see
/// `EncoderSubsystem::encode_frame`'s doc comment for the full three-case
/// behaviour this implements.
///
/// Extracted out of `encode_frame` purely to keep that function under
/// clippy's line-count threshold. Every parameter here is a field
/// `encode_frame` already owns or borrows, the long parameter list is
/// mechanical (one argument per resource the pass needs), not a sign of
/// fresh coupling between subsystems, so `too_many_arguments` is allowed
/// rather than worked around with an ad-hoc bundling struct.
/// The four UI pipelines `draw_ui_pass` needs, bundled to keep its argument
/// count within the lint threshold (mechanical grouping, not fresh coupling).
#[derive(Clone, Copy)]
struct DrawPipelines<'a> {
    /// The registered set, iterated once per segment (RFC-0039).
    registry: &'a pipeline::PipelineRegistry,
    /// The clear quad's no-blend pipeline. Not a registered pipeline: it draws
    /// no pool and belongs to the incremental-redraw machinery rather than to
    /// the frame's content.
    clear: &'a wgpu::RenderPipeline,
}

/// Draw-order depth slices for one frame (RFC-0011 cross-pass paint order),
/// parallel to the four primitive pools. Bundled so the encode entry points
/// stay within the argument-count lint. An empty slice means "no depth info"
/// and falls back to the far plane, reproducing the pre-depth pass order.
#[derive(Clone, Copy, Default)]
pub struct DrawDepths<'a> {
    /// Parallel to solid `BoxInstance`s.
    pub solid: &'a [f32],
    /// Parallel to `DecoratedBox`es.
    pub decorated: &'a [f32],
    /// Parallel to `TextureSampler`s.
    pub texture: &'a [f32],
    /// Parallel to `TextLine`s (applied via glyphon per-glyph metadata).
    pub text: &'a [f32],
    /// Parallel to `CanvasShape`s (RFC-0020).
    pub canvas: &'a [f32],
}

/// Everything one frame stages into the [`instance_arena::InstanceArena`]
/// before any render pass opens (RFC-0033 §G1).
///
/// Owned by the encoder and reused, so a steady-state frame reallocates none
/// of it, which is the point: an arena that removed nine GPU allocations by
/// adding nine CPU ones would not be an improvement.
#[derive(Default)]
pub(crate) struct FrameStaging {
    /// One entry per pass segment, in segment order.
    segments: Vec<SegmentStaging>,
    /// The incremental frame's clear quad: instance + depth regions.
    clear_quad: Option<(instance_arena::Region, instance_arena::Region)>,
    /// One reservation per backdrop in the pool (RFC-0033 §G2's alignment
    /// case), indexed by backdrop slot.
    backdrops: Vec<backdrop::BackdropRegions>,
    /// One composite instance per opacity group (RFC-0011 T4), indexed by
    /// group.
    groups: Vec<instance_arena::Region>,
    /// Reused conversion buffers, so the per-pipeline instance builds do not
    /// allocate either.
    scratch: StagingScratch,
}

/// The reusable conversion buffers, grouped so one segment's staging can take
/// them as a single `&mut` alongside a `&mut` into `FrameStaging::segments`,
/// which is what lets [`stage_segment`] be a free function shared by the app's
/// and the dev runner's halves of the staging loop.
#[derive(Default)]
pub(crate) struct StagingScratch {
    decorated: Vec<decorated_box::DecoratedInstance>,
    canvas: Vec<canvas_shape::CanvasShapeInstance>,
    vectors: Vec<VectorInstance>,
    depth: Vec<f32>,
}

/// One pass segment's staged regions.
#[derive(Default)]
pub struct SegmentStaging {
    solid: (instance_arena::Region, instance_arena::Region),
    decorated: instance_arena::Region,
    ripple: instance_arena::Region,
    canvas: instance_arena::Region,
    vector: instance_arena::Region,
    /// This segment's tessellated filled paths (RFC-0037), staged. One entry
    /// per path, because a mesh is variable-length and cannot share a stride
    /// with the next one.
    fills: Vec<canvas_fill::StagedFill>,
    textures: Vec<texture_sampler::StagedImage>,
    /// This segment's native-view batches, staged (RFC-0039). One entry per
    /// batch, in emission order, cleared and refilled like `textures`.
    native: Vec<StagedBatch>,
}

/// One native-view batch, staged into the arena and ready to draw
/// (RFC-0039).
#[derive(Clone, Copy)]
pub struct StagedBatch {
    /// Which pipeline draws it.
    key: crate::render::PipelineKey,
    /// Where its instances landed.
    instances: instance_arena::Region,
    /// Where its parallel depths landed, one `f32` per instance.
    depths: instance_arena::Region,
    /// How many instances.
    count: u32,
    /// The clip in force when the view emitted it (RFC-0039).
    ///
    /// Carried through staging rather than dropped: the batches draw straight
    /// after the core pools, which leave the GPU scissor at their last clip
    /// run, so a batch that forgets its own clip does not draw unclipped, it
    /// draws under whatever rectangle the scene happened to leave behind.
    clip: Option<crate::render::ClipShape>,
    /// The persistent texture it draws, for `texture_quad` (RFC-0069 §10a).
    texture: Option<crate::render::PersistentTextureId>,
}

impl FrameStaging {
    /// Resets for a new frame while keeping every buffer's capacity.
    fn begin(&mut self, segment_count: usize) {
        self.clear_quad = None;
        self.backdrops.clear();
        self.groups.clear();
        // Grown, never shrunk, and each segment's own `Vec` is cleared in
        // place rather than dropped, the same reasoning as the arena's
        // grow-only policy, one layer up.
        while self.segments.len() < segment_count {
            self.segments.push(SegmentStaging::default());
        }
        for seg in &mut self.segments[..segment_count] {
            seg.solid = Default::default();
            seg.decorated = instance_arena::Region::default();
            seg.ripple = instance_arena::Region::default();
            seg.canvas = instance_arena::Region::default();
            seg.vector = instance_arena::Region::default();
            seg.textures.clear();
            seg.fills.clear();
            seg.native.clear();
        }
    }

    /// Drops retained staging scratch when every surface is hidden and has
    /// released its redraw target (RFC-0072 §3).
    fn release(&mut self) {
        self.clear_quad = None;
        self.backdrops.clear();
        self.backdrops.shrink_to_fit();
        self.groups.clear();
        self.groups.shrink_to_fit();
        self.segments.clear();
        self.segments.shrink_to_fit();
        self.scratch.decorated.clear();
        self.scratch.decorated.shrink_to_fit();
        self.scratch.canvas.clear();
        self.scratch.canvas.shrink_to_fit();
        self.scratch.vectors.clear();
        self.scratch.vectors.shrink_to_fit();
        self.scratch.depth.clear();
        self.scratch.depth.shrink_to_fit();
    }
}

/// Everything a `Canvas` put on this frame.
///
/// [`Default`] is empty on every field, which is what the raw solid+text
/// convenience path passes and what an app with no `Canvas` produces.
#[derive(Clone, Copy, Default)]
pub struct CanvasPools<'a> {
    /// Tier-1 analytic shapes (RFC-0020).
    pub shapes: &'a [crate::frame::CanvasShape],
    /// The shape-record pool group heads index into (RFC-0031 §S4).
    pub records: &'a [crate::frame::ShapeRecord],
    /// Tier-2 tessellated filled paths (RFC-0037).
    pub fills: &'a [crate::frame::CanvasFill],
    /// Draw-order depths, parallel to `fills`.
    pub fill_depths: &'a [f32],
}

/// What a frame's native views emitted, as the encoder reads it (RFC-0039).
///
/// [`Default`] is empty, which is every frame of every app that uses no native
/// view: the pool costs nothing to carry and nothing to skip.
#[derive(Clone, Copy, Default)]
pub struct NativeFrameData<'a> {
    /// This frame's batches, in emission order.
    pub batches: &'a [crate::render::NativeBatch],
    /// Textures the views asked for, to be resolved before the pass opens.
    pub textures: &'a [crate::render::TextureRequest],
}

/// The per-primitive dirty bits a frame carries that do not fit on the
/// primitive itself (RFC-0032 §R3 step 6), today, solid boxes, because
/// [`BoxInstance`] is a GPU `Pod` vertex type with nowhere to put one.
///
/// [`Default`] is an **empty** slice, not an all-true one: a length that does
/// not match the instance pool is treated as "no information" by
/// [`encode_frame_with_decorations`](EncoderSubsystem::encode_frame_with_decorations),
/// which then falls back to redrawing everything. Erring towards over-draw is
/// the only safe direction here, the alternative is a frame that is quietly
/// missing pixels.
#[derive(Clone, Copy, Default)]
pub struct FrameDirty<'a> {
    /// Parallel to solid `BoxInstance`s.
    pub instances: &'a [bool],
    /// The frame asked for a full, unscissored redraw
    /// ([`RenderFrame::request_full_redraw`]).
    pub full: bool,
    /// Where what has no dirty bit changed ([`RenderFrame::damage`]).
    pub damage: Option<Rect>,
    /// What the picture is cleared to ([`RenderFrame::ground`]).
    pub ground: [f32; 4],
}

/// A frame's content-clip table plus the parallel per-pool clip slices
/// (RFC-0005 `ScrollView`), the [`DrawDepths`] analogue for clips.
#[derive(Clone, Copy, Default)]
pub struct FrameClips<'a> {
    /// The clip-rect table; a pool's `Option<u16>` indexes into this.
    pub table: &'a [crate::frame::ClipRect],
    /// Parallel to solid `BoxInstance`s.
    pub solid: &'a [Option<u16>],
    /// Parallel to `DecoratedBox`es.
    pub decorated: &'a [Option<u16>],
    /// Parallel to `TextureSampler`s.
    pub texture: &'a [Option<u16>],
    /// Parallel to `TextLine`s (applied via glyphon `TextBounds`).
    pub text: &'a [Option<u16>],
    /// Parallel to `VectorInstance`s.
    pub vector: &'a [Option<u16>],
    /// Parallel to `CanvasShape`s (RFC-0020).
    pub canvas: &'a [Option<u16>],
    /// Parallel to `CanvasFill`s (RFC-0037).
    pub fill: &'a [Option<u16>],
    /// Parallel to `RippleInstance`s (RFC-0023).
    pub ripple: &'a [Option<u16>],
    /// Parallel to `BackdropInstance`s (RFC-0023 §2).
    pub backdrop: &'a [Option<u16>],
    /// Per-`TextLine` wrap width in logical px (RFC-0018 text wrap); `Some(w)`
    /// shapes that line bounded to `w` so it wraps. Carried alongside the clip
    /// slices because it is another per-text-line parallel slice consumed by the
    /// same text `prepare` call.
    pub text_wrap: &'a [Option<f32>],
    /// The path masks a clip entry may name (RFC-0037 `clip(path)`).
    pub masks: &'a [crate::frame::ClipMask],
}

/// Bundles a frame's clip table and per-pool clip slices into a [`FrameClips`].
fn frame_clips(frame: &RenderFrame) -> FrameClips<'_> {
    FrameClips {
        table: frame.clips(),
        solid: frame.solid_clips(),
        decorated: frame.decorated_clips(),
        texture: frame.texture_clips(),
        text: frame.text_clips(),
        vector: frame.vector_clips(),
        canvas: frame.canvas_clips(),
        fill: frame.fill_clips(),
        ripple: frame.ripple_clips(),
        backdrop: frame.backdrop_clips(),
        text_wrap: frame.text_wraps(),
        masks: frame.clip_masks(),
    }
}

/// Bundles a frame's parallel draw-order depth slices into a [`DrawDepths`].
fn frame_draw_depths(frame: &RenderFrame) -> DrawDepths<'_> {
    DrawDepths {
        solid: frame.solid_depths(),
        decorated: frame.decorated_depths(),
        texture: frame.texture_depths(),
        text: frame.text_depths(),
        canvas: frame.canvas_depths(),
    }
}

/// The per-frame primitive lists `draw_ui_pass` draws, similarly bundled.
#[derive(Clone, Copy)]
struct DrawPrimitives<'a> {
    /// What the picture is cleared to (`RenderFrame::ground`).
    ground: [f32; 4],
    instances: &'a [BoxInstance],
    decorated: &'a [crate::frame::DecoratedBox],
    /// The lights that entries of `decorated` name, for the whole frame.
    lights: &'a [crate::light::Light],
    textures: &'a [crate::frame::TextureSampler],
    texture_cache: &'a texture_sampler::TextureCache,
    /// MSDF vector-glyph instances (RFC-0009 §1).
    vectors: &'a [VectorInstance],
    /// The MSDF atlas these `vectors` sample; not drawn without one.
    vector_atlas: &'a VectorAtlas,
    /// `Canvas` shape primitives (RFC-0020, the sixth pipeline).
    canvas_shapes: &'a [crate::frame::CanvasShape],
    /// This frame's shape-record pool (RFC-0031 §S4), staged once, whole,
    /// before any segment, because a group head's member index is global to
    /// the frame rather than to its segment.
    shape_records: &'a [crate::frame::ShapeRecord],
    /// Ripple ink reveals (RFC-0023, the seventh pipeline); depth is a field
    /// on `RippleInstance` itself (stamped by `RenderFrame::push_ripple`),
    /// like `vectors`.
    ripples: &'a [RippleInstance],
    /// Native-view batches (RFC-0039). Each carries its own depth, like
    /// `ripples`, because a batch is emitted as a unit.
    native: &'a [crate::render::NativeBatch],
    /// Tessellated filled paths (RFC-0037), with their parallel depths.
    fills: &'a [crate::frame::CanvasFill],
    fill_depths: &'a [f32],
    /// Draw-order depths, parallel to `instances`/`decorated`/`textures`
    /// respectively (RFC-0011 cross-pass paint order). `texts` depth is applied
    /// inside `TextGlyphPipeline::prepare` via glyphon's per-glyph metadata;
    /// `vectors`' depth is a field on `VectorInstance` itself (stamped by
    /// `RenderFrame::push_vector`), not a parallel slice like these three.
    solid_depths: &'a [f32],
    decorated_depths: &'a [f32],
    texture_depths: &'a [f32],
    canvas_depths: &'a [f32],
    /// Content-clip table + per-pool clip slices (RFC-0005 `ScrollView`).
    clips: FrameClips<'a>,
    /// Persistent textures a `texture_quad` batch binds (RFC-0069 §10a).
    persistent_textures: &'a persistent_texture::PersistentTextureStore,
    #[cfg(feature = "external-textures")]
    external_textures: &'a external_texture::ExternalTextureStore,
}

/// One contiguous slice of the frame's draw stream, rendered inside a single
/// `wgpu` render pass: per-pool index ranges plus an optional RFC-0023 §2
/// backdrop barrier to honour after drawing it.
///
/// Segments are the product of two partitions of the same emission-ordered
/// stream: RFC-0017 z-layer boundaries (which never split the pass, they
/// only order batches within it) and RFC-0023 backdrop barriers (which *do*
/// split the pass, because the pane must sample everything drawn before it).
/// A frame with no layers and no backdrops is exactly one segment, the
/// classic single-pass draw stream, byte for byte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentRanges {
    solid: std::ops::Range<usize>,
    decorated: std::ops::Range<usize>,
    texture: std::ops::Range<usize>,
    vector: std::ops::Range<usize>,
    text: std::ops::Range<usize>,
    canvas: std::ops::Range<usize>,
    ripple: std::ops::Range<usize>,
    /// This segment's native-view batches (RFC-0039).
    native: std::ops::Range<usize>,
    /// This segment's tessellated filled paths (RFC-0037).
    fill: std::ops::Range<usize>,
    /// `Some(b)`: after drawing this segment, end the pass, blur what has
    /// been rasterised so far for backdrop `b`, and composite `b` at the
    /// start of the next segment's pass.
    backdrop_after: Option<usize>,
    /// `Some(g)`: this segment belongs to opacity group `g` (RFC-0011 T4) and
    /// is drawn into the group's offscreen target rather than the frame.
    group: Option<usize>,
    /// `Some(g)`: this is the last segment of group `g`; its picture is
    /// complete, and the next segment drawn into the frame composites it.
    group_end: Option<usize>,
}

/// The scope charged with a dev surface's own render pass, interned once.
///
/// Cached exactly as [`profile_scope!`](crate::profile_scope) caches its own:
/// the scope registry is a mutex, and a per-segment loop is not the place to
/// lock it.
static DEV_SEGMENT_SCOPE: std::sync::OnceLock<crate::telemetry::ScopeId> =
    std::sync::OnceLock::new();

/// Appends one pass segment's instance data to the arena (RFC-0033 §G1).
///
/// A free function rather than an inlined loop body so the app's segments and
/// the dev runner's can go through *identical* code under different
/// attribution. Nothing here knows about owners; the caller opens the
/// attribution, which is what makes it impossible for the two halves to drift.
fn stage_segment(
    seg: &SegmentRanges,
    out: &mut SegmentStaging,
    arena: &mut instance_arena::InstanceArena,
    scratch: &mut StagingScratch,
    primitives: &DrawPrimitives<'_>,
    // Where this frame's shape records landed in the arena, as an element
    // index (RFC-0031 §S4). Added to each group head's own member offset, so
    // the shader indexes the whole buffer without a dynamic offset.
    record_base: u32,
    clip_ctx: ClipCtx<'_>,
) {
    out.solid = stage_solid_box_instances(
        arena,
        &mut scratch.depth,
        &primitives.instances[seg.solid.clone()],
        sub_slice(primitives.solid_depths, &seg.solid),
    );
    out.decorated = decorated_box::stage(
        arena,
        &mut scratch.decorated,
        &primitives.decorated[seg.decorated.clone()],
        primitives.lights,
        sub_slice(primitives.decorated_depths, &seg.decorated),
    );
    out.ripple = arena.push_vertex(&primitives.ripples[seg.ripple.clone()]);
    out.canvas = canvas_shape::stage(
        arena,
        &mut scratch.canvas,
        &primitives.canvas_shapes[seg.canvas.clone()],
        sub_slice(primitives.canvas_depths, &seg.canvas),
        record_base,
    );
    out.vector = if primitives.vector_atlas.is_packed() {
        let slice = &primitives.vectors[seg.vector.clone()];
        scratch.vectors.clear();
        scratch.vectors.extend(
            slice
                .iter()
                .map(|&inst| primitives.vector_atlas.remap_instance(inst)),
        );
        arena.push_vertex(&scratch.vectors)
    } else {
        arena.push_vertex(&primitives.vectors[seg.vector.clone()])
    };
    canvas_fill::stage(
        arena,
        &mut out.fills,
        &primitives.fills[seg.fill.clone()],
        sub_slice(primitives.fill_depths, &seg.fill),
        sub_slice(primitives.clips.fill, &seg.fill),
    );
    stage_native_batches(
        &primitives.native[seg.native.clone()],
        &mut out.native,
        arena,
        &mut scratch.depth,
    );
    texture_sampler::stage(
        arena,
        &mut out.textures,
        primitives.texture_cache,
        &primitives.textures[seg.texture.clone()],
        sub_slice(primitives.texture_depths, &seg.texture),
        sub_slice(primitives.clips.texture, &seg.texture),
        clip_ctx,
    );
}

/// Stages one segment's native-view batches into the arena (RFC-0039).
///
/// Each batch takes two regions: its instances, exactly as the view laid them
/// out, and a parallel run of its draw-order depth, one `f32` per instance.
/// The depth run is staged for every batch rather than for the pipelines known
/// to read one, because "which pipelines read it" is a fact about pipelines a
/// package may add to, and four bytes an instance is a smaller price than an
/// extension whose depth silently does not work.
fn stage_native_batches(
    batches: &[crate::render::NativeBatch],
    out: &mut Vec<StagedBatch>,
    arena: &mut instance_arena::InstanceArena,
    depth_scratch: &mut Vec<f32>,
) {
    for batch in batches {
        if batch.count == 0 {
            continue;
        }
        let instances = arena.push_vertex_bytes(&batch.bytes);
        depth_scratch.clear();
        depth_scratch.resize(batch.count as usize, batch.depth);
        let depths = arena.push_vertex(depth_scratch);
        out.push(StagedBatch {
            key: batch.pipeline,
            instances,
            depths,
            count: batch.count,
            clip: batch.clip,
            texture: batch.texture,
        });
    }
}

/// A digest of this frame's native-view batches (RFC-0039; see the
/// digest-completeness rule on [`crate::frame::PaintDigest`]).
///
/// Over everything that decides the pixels: which pipeline, how many
/// instances, the instance bytes, the clip, the depth. `to_bits` for the
/// floats, so a `NaN` is not permanently dirty and `-0.0` is not permanently
/// clean, the fingerprint rule RFC-0032 already documented.
///
/// An empty pool digests to zero, which is the value every frame of every app
/// with no native view produces, so nothing about this costs those apps a
/// thing.
fn native_batch_digest(batches: &[crate::render::NativeBatch]) -> u64 {
    use std::hash::{Hash, Hasher};

    if batches.is_empty() {
        return 0;
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for batch in batches {
        batch.pipeline.name().hash(&mut hasher);
        batch.count.hash(&mut hasher);
        batch.bytes.hash(&mut hasher);
        batch.texture.hash(&mut hasher);
        batch.depth.to_bits().hash(&mut hasher);
        match batch.clip {
            None => 0u8.hash(&mut hasher),
            Some(crate::render::ClipShape::Rect(r)) => {
                1u8.hash(&mut hasher);
                for v in r {
                    v.to_bits().hash(&mut hasher);
                }
            }
            Some(crate::render::ClipShape::RoundedRect { rect, radii }) => {
                2u8.hash(&mut hasher);
                for v in rect.iter().chain(radii.iter()) {
                    v.to_bits().hash(&mut hasher);
                }
            }
        }
    }
    hasher.finish()
}

/// Names a native view's batch that no registered pipeline draws (no silent
/// failures).
///
/// A view emitting into a pipeline the app never registered draws nothing, and
/// "nothing" is indistinguishable from a widget that had nothing to say. Once
/// per pipeline per process, because it is a fact about how the app was put
/// together rather than about this frame: it is either wrong every frame or
/// never.
fn unregistered_pipeline(key: crate::render::PipelineKey) {
    use std::collections::HashSet;
    use std::sync::Mutex;
    static SAID: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let Ok(mut said) = SAID.lock() else { return };
    if said.get_or_insert_with(HashSet::new).insert(key.name()) {
        crate::tell!(
            "  a native view drew through the `{}` pipeline, which is not \
             registered. Register it at startup, or the view paints nothing \
             (RFC-0039).",
            key.name()
        );
    }
}

/// Whether every primitive this segment draws sits at or after `base` in its
/// own pool, i.e. whether the segment belongs entirely to the dev runner
/// (RFC-0030 erratum "self-accounting").
///
/// Dev surfaces open their own z-layer (RFC-0017) before emitting anything, so
/// a segment boundary always falls exactly on `base` and no segment is ever
/// half one owner's. A frosted pane inside a dev surface splits that layer
/// further, and both halves still start at or after `base`, which is why this
/// is a per-pool comparison rather than a layer-index one.
///
/// The conservative direction is deliberate: a segment that fails this test is
/// left with the app. Over-attributing to the dev runner would let a profiler
/// hide the app's cost inside its own row, which is the failure this whole
/// erratum exists to remove, in the opposite direction.
fn segment_belongs_to(seg: &SegmentRanges, base: LayerMark) -> bool {
    let at_or_after =
        |start: usize, cursor: u32| start >= usize::try_from(cursor).unwrap_or(usize::MAX);
    at_or_after(seg.solid.start, base.solid)
        && at_or_after(seg.decorated.start, base.decorated)
        && at_or_after(seg.texture.start, base.texture)
        && at_or_after(seg.vector.start, base.vector)
        && at_or_after(seg.text.start, base.text)
        && at_or_after(seg.canvas.start, base.canvas)
        && at_or_after(seg.ripple.start, base.ripple)
        && at_or_after(seg.native.start, base.native)
        && at_or_after(seg.fill.start, base.fill)
}

/// Field-wise clamp of a pool-cursor snapshot into `[lo, hi]`, the same
/// monotonic-degrade contract as the old per-pool range partitioning: a
/// decreasing or overshooting cursor (a logic-thread bug) collapses to an
/// empty sub-range on the render thread, never a panic or an out-of-bounds
/// slice.
fn mark_clamped(m: &LayerMark, lo: &LayerMark, hi: &LayerMark) -> LayerMark {
    LayerMark {
        solid: m.solid.clamp(lo.solid, hi.solid),
        decorated: m.decorated.clamp(lo.decorated, hi.decorated),
        texture: m.texture.clamp(lo.texture, hi.texture),
        vector: m.vector.clamp(lo.vector, hi.vector),
        text: m.text.clamp(lo.text, hi.text),
        canvas: m.canvas.clamp(lo.canvas, hi.canvas),
        ripple: m.ripple.clamp(lo.ripple, hi.ripple),
        backdrop: m.backdrop.clamp(lo.backdrop, hi.backdrop),
        native: m.native.clamp(lo.native, hi.native),
        fill: m.fill.clamp(lo.fill, hi.fill),
    }
}

/// The [`SegmentRanges`] between two clamped cursor snapshots.
fn ranges_between(a: &LayerMark, b: &LayerMark, backdrop_after: Option<usize>) -> SegmentRanges {
    SegmentRanges {
        solid: a.solid as usize..b.solid as usize,
        decorated: a.decorated as usize..b.decorated as usize,
        texture: a.texture as usize..b.texture as usize,
        vector: a.vector as usize..b.vector as usize,
        text: a.text as usize..b.text as usize,
        canvas: a.canvas as usize..b.canvas as usize,
        ripple: a.ripple as usize..b.ripple as usize,
        native: a.native as usize..b.native as usize,
        fill: a.fill as usize..b.fill as usize,
        backdrop_after,
        group: None,
        group_end: None,
    }
}

/// The start and end cursors a segment covers, recovered from its ranges.
/// `backdrop` is not a range of the segment and reads as zero; nothing that
/// splits on these marks consults it.
fn segment_marks(seg: &SegmentRanges) -> (LayerMark, LayerMark) {
    let at = |start: bool| {
        let pick = |r: &std::ops::Range<usize>| {
            u32::try_from(if start { r.start } else { r.end }).unwrap_or(u32::MAX)
        };
        LayerMark {
            solid: pick(&seg.solid),
            decorated: pick(&seg.decorated),
            texture: pick(&seg.texture),
            vector: pick(&seg.vector),
            text: pick(&seg.text),
            canvas: pick(&seg.canvas),
            ripple: pick(&seg.ripple),
            backdrop: 0,
            native: pick(&seg.native),
            fill: pick(&seg.fill),
        }
    };
    (at(true), at(false))
}

/// The last of the segments the pass opened for segment `i` draws. Layers of the
/// frame share one: on a tile-based GPU each pass more is the whole picture written
/// out and read back. A frosted pane ends it, since it reads what is drawn so far,
/// and so does a group, which is drawn into a target of its own.
fn pass_end(segments: &[SegmentRanges], i: usize) -> usize {
    let goes_on = |pair: &[SegmentRanges]| {
        pair[0].group.is_none() && pair[0].backdrop_after.is_none() && pair[1].group.is_none()
    };
    i + segments[i..]
        .windows(2)
        .take_while(|pair| goes_on(pair))
        .count()
}

/// Splits `segments` at every opacity group's boundaries and tags each piece
/// with the group it belongs to (RFC-0011 T4).
///
/// A post-pass over the layer/backdrop segmentation rather than a third kind
/// of barrier inside it, because a group is a *target* change and not a pass
/// order change: the pieces are drawn in exactly the order they were before,
/// and only where each one lands differs. A frame with no groups returns its
/// segments unchanged, which is the frame every application without a
/// translucent container renders.
///
/// When the last piece of the frame belongs to a group, an empty frame
/// segment is appended so there is always a pass for its composite to be drawn
/// in.
fn split_groups(
    segments: Vec<SegmentRanges>,
    groups: &[crate::frame::OpacityGroup],
) -> Vec<SegmentRanges> {
    if groups.is_empty() {
        return segments;
    }
    let mut out = Vec::with_capacity(segments.len() + groups.len() * 2);
    for seg in segments {
        let (lo, hi) = segment_marks(&seg);
        let (klo, khi) = (lo.key(), hi.key());
        // Every group boundary strictly inside this segment, in frame order.
        let mut cuts: Vec<LayerMark> = groups
            .iter()
            .flat_map(|g| [g.start, g.end])
            .map(|m| mark_clamped(&m, &lo, &hi))
            .filter(|m| {
                let k = m.key();
                k > klo && k < khi
            })
            .collect();
        cuts.sort_by_key(LayerMark::key);
        cuts.dedup();
        let mut points = Vec::with_capacity(cuts.len() + 2);
        points.push(lo);
        points.extend(cuts);
        points.push(hi);
        let pieces = points.len() - 1;
        for (i, w) in points.windows(2).enumerate() {
            let mut piece = ranges_between(&w[0], &w[1], None);
            // The piece's midpoint decides its group: a piece lies entirely
            // inside or entirely outside each group once the cuts are in.
            let (ka, kb) = (w[0].key(), w[1].key());
            piece.group = groups
                .iter()
                .position(|g| g.start.key() <= ka && kb <= g.end.key() && ka < kb);
            if i + 1 == pieces {
                piece.backdrop_after = seg.backdrop_after;
            }
            out.push(piece);
        }
    }
    // Mark each group's last piece, so the draw loop knows when its picture
    // is complete.
    for g in 0..groups.len() {
        if let Some(last) = out.iter().rposition(|s| s.group == Some(g)) {
            out[last].group_end = Some(g);
        }
    }
    // A completed group is composited in the next segment drawn into the
    // frame. If the next piece is another group's, that picture would be
    // drawn into the one offscreen target before the first was composited
    // out of it, so an empty frame segment goes between them: the composite
    // costs a pass boundary, and the target stays one texture however many
    // groups a frame has.
    let mut spaced = Vec::with_capacity(out.len() + groups.len());
    let mut pieces = out.into_iter().peekable();
    while let Some(seg) = pieces.next() {
        let completes = seg.group_end.is_some();
        let end = segment_marks(&seg).1;
        spaced.push(seg);
        if completes && pieces.peek().is_none_or(|next| next.group.is_some()) {
            spaced.push(ranges_between(&end, &end, None));
        }
    }
    spaced
}

/// Partitions the frame's draw stream into render-pass segments: one per
/// z-layer (RFC-0017), further split at every RFC-0023 backdrop barrier that
/// falls inside that layer. Pure and unit-testable without any GPU state,
/// per the project's CPU-mirror pattern. Always returns at least one segment
/// covering `0..totals` for every pool.
fn compute_segments(
    layers: &[LayerMark],
    backdrop_marks: &[LayerMark],
    totals: &LayerMark,
) -> Vec<SegmentRanges> {
    let mut segments = Vec::with_capacity(layers.len() + backdrop_marks.len() + 1);
    let mut cursor = LayerMark::default();
    for l in 0..=layers.len() {
        let end = mark_clamped(layers.get(l).unwrap_or(totals), &cursor, totals);
        // Backdrops emitted inside this layer, in emission order.
        let b_start = cursor.backdrop as usize;
        let b_end = (end.backdrop as usize).min(backdrop_marks.len());
        for (b, mark) in backdrop_marks.iter().enumerate().take(b_end).skip(b_start) {
            let mut mid = mark_clamped(mark, &cursor, &end);
            segments.push(ranges_between(&cursor, &mid, Some(b)));
            mid.backdrop = u32::try_from(b + 1).unwrap_or(u32::MAX);
            cursor = mid;
        }
        segments.push(ranges_between(&cursor, &end, None));
        cursor = end;
    }
    segments
}

/// Everything `draw_ui_pass` needs to draw opacity groups (RFC-0011 T4).
#[derive(Clone, Copy)]
struct GroupDraw<'a> {
    /// The offscreen target and the composite pipeline.
    compositor: &'a group::GroupCompositor,
    /// The frame's groups, indexed by `SegmentRanges::group`.
    groups: &'a [crate::frame::OpacityGroup],
    /// Device pixels per logical pixel: a rotated group's pivot is logical,
    /// the composite turns physical pixels.
    scale: f32,
}

/// Everything `draw_ui_pass` needs to honour RFC-0023 backdrop barriers,
/// bundled (with the mutable scratch cache) to stay within the
/// argument-count lint.
struct BackdropDraw<'a> {
    /// The blur + composite pipelines.
    pipes: &'a backdrop::BackdropPipelines,
    /// Per-slot scratch texture cache (mutable: recreated on size change).
    scratch: &'a mut backdrop::ScratchCache,
    /// The persistent colour target the regions are copied out of.
    persistent: &'a wgpu::Texture,
    /// Its pixel format (scratch textures match it).
    format: wgpu::TextureFormat,
    /// The startup GPU probe's answer for the `auto` quality tier.
    auto_capable: bool,
    /// The frame's backdrop pool.
    backdrops: &'a [BackdropInstance],
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn draw_ui_pass(
    encoder: &mut wgpu::CommandEncoder,
    persistent_view: &wgpu::TextureView,
    depth_view: &wgpu::TextureView,
    device: &wgpu::Device,
    pipelines: &DrawPipelines<'_>,
    viewport_bind_group: &wgpu::BindGroup,
    quad_buffer: &wgpu::Buffer,
    text_pipeline: &mut TextGlyphPipeline,
    full_redraw: bool,
    scissor: Option<(Rect, u32, u32, u32, u32)>,
    // (scale_factor, physical width, physical height), for clip→scissor math.
    dims: (f32, u32, u32),
    primitives: &DrawPrimitives<'_>,
    // The pass segmentation (z-layers × backdrop barriers) computed by
    // `encode_frame_with_decorations`, also the text batch partition.
    segments: &[SegmentRanges],
    // The first segment that belongs to the dev runner; `segments.len()` when
    // none do. Dev surfaces are a suffix of every pool, so this is a split
    // point rather than a per-segment predicate.
    dev_segment_start: usize,
    bd: &mut BackdropDraw<'_>,
    groups: GroupDraw<'_>,
    gpu_timer: Option<&GpuTimer>,
    arena: &mut instance_arena::InstanceArena,
    records: &mut canvas_records::CanvasRecords,
    staging: &mut FrameStaging,
    queue: &wgpu::Queue,
) -> Result<(), ByardError> {
    // RFC-0030 §I1 sub-scope: render-pass recording and draw-call submission
    // for every segment. Its one `encode.buffers` child is the staging pass
    // below, since RFC-0033 there are no per-draw buffer creations left to
    // measure, only one arena append per pipeline and a single upload.
    crate::profile_scope!("encode.passes");
    let DrawPipelines {
        registry,
        clear: clear_pipeline,
    } = *pipelines;
    // One dispatch counter per frame (dispatch is per pipeline): the number
    // this ends on must track the pipeline count, never the instance count.
    registry.begin_frame();
    // Only what the *recording* half still reads directly. The pools and their
    // depth slices are consumed by `stage_segment`, which takes `primitives`
    // whole so the two owner-split staging loops share one body.
    let DrawPrimitives {
        textures,
        texture_cache,
        vector_atlas,
        clips,
        ..
    } = *primitives;
    // The base scissor every clipped draw intersects with: the dirty region on
    // an incremental frame, or the whole physical target on a full redraw.
    let (scale, phys_w, phys_h) = dims;
    let base_scissor: Scissor = match scissor {
        Some((_, x, y, w, h)) => (x, y, w, h),
        None => (0, 0, phys_w, phys_h),
    };
    let clip_ctx = ClipCtx {
        clips: clips.table,
        base: base_scissor,
        scale,
        phys_w,
        phys_h,
        viewport_bind_group,
    };
    // ── Segmented draw (RFC-0017 z-layers × RFC-0023 backdrop barriers) ───────
    //
    // One iteration per segment. Without backdrops there is one segment per
    // z-layer and, critically, every segment after the first is only ever
    // *created* when a backdrop barrier or additional layer exists, so the
    // no-effects frame still renders inside batches of the very first pass:
    // the classic single-pass stream, byte for byte. A backdrop barrier ends
    // the pass (everything behind the pane is now rasterised), records the
    // region copy + blur passes, and the next segment's pass opens by
    // compositing the pane before drawing its own primitives. Within any
    // pass the shared depth buffer keeps resolving paint order exactly as
    // before; across passes nothing has to, since a pass draws only what was
    // emitted after all of the pass before it.
    // ── Staging (RFC-0033 §G1) ───────────────────────────────────────────────
    //
    // Every pipeline's instance data for every segment is appended to the one
    // arena, and uploaded in a single `write_buffer`, **before** the first
    // render pass opens. This ordering is a hard requirement rather than a
    // preference: `wgpu` binds a buffer range eagerly, and growing the arena
    // replaces the buffer, so a draw recorded before the upload could be
    // pointing at a buffer that no longer exists.
    {
        crate::profile_scope!("encode.buffers");
        arena.begin_frame();
        staging.begin(segments.len());
        // RFC-0031 §S4: the shape-record pool, staged whole and first. First
        // because every canvas instance's member index is relative to this
        // base, and whole because a group's members are frame-global, a head
        // in segment 3 may index records appended while walking segment 1.
        let record_base = records.stage(arena, primitives.shape_records);
        if let Some((bounds, ..)) = scissor {
            staging.clear_quad = Some(stage_clear_quad(arena, bounds, primitives.ground));
        }
        // Two halves, split at the dev boundary, running identical code, the
        // second under `Owner::DevTools`, so a dev overlay's instance staging
        // is charged to the dev runner instead of to the app's row. The guard
        // is entered once rather than per segment, and the shared body is a
        // free function so the two halves cannot drift apart.
        for (seg, out) in segments
            .iter()
            .zip(staging.segments.iter_mut())
            .take(dev_segment_start)
        {
            stage_segment(
                seg,
                out,
                arena,
                &mut staging.scratch,
                primitives,
                record_base,
                clip_ctx,
            );
        }
        if dev_segment_start < segments.len() {
            let _dev = crate::telemetry::attribute_to(crate::telemetry::Owner::DevTools);
            crate::profile_scope!("encode.buffers.dev");
            for (seg, out) in segments
                .iter()
                .zip(staging.segments.iter_mut())
                .skip(dev_segment_start)
            {
                stage_segment(
                    seg,
                    out,
                    arena,
                    &mut staging.scratch,
                    primitives,
                    record_base,
                    clip_ctx,
                );
            }
        }
        for _ in 0..bd.backdrops.len() {
            let regions = backdrop::reserve(arena);
            staging.backdrops.push(regions);
        }
        for g in groups.groups {
            let (sin, cos) = g.rotate.sin_cos();
            let region = arena.push_vertex(&[group::GroupInstance {
                params: [g.opacity, g.depth],
                rotation: [
                    cos,
                    sin,
                    g.pivot[0] * groups.scale,
                    g.pivot[1] * groups.scale,
                ],
            }]);
            staging.groups.push(region);
        }
        arena.upload(device, queue);
        // After the upload, because that is where a growth replaces the buffer
        // the bind group points at, and before the first pass opens, because
        // `wgpu` resolves a binding eagerly.
        records.upload(device, queue, arena);
    }

    let mut pending: Option<(usize, backdrop::PreparedBackdrop)> = None;
    // Opacity groups whose picture is complete and not yet composited.
    let mut pending_groups: Vec<usize> = Vec::new();
    // The pass the segments before this one were drawn in, while it goes on.
    let mut open_pass: Option<wgpu::RenderPass<'static>> = None;
    for (i, seg) in segments.iter().enumerate() {
        // A dev surface's segment records its own pass, including, for the
        // HUD, the copy/blur/composite of its frosted pane, which is by far
        // the largest thing it asks the GPU to do. Charging that to the app
        // was most of what §V4 was under-reporting after the glyph half was
        // fixed. The loop body is untouched: only who it is billed to moves.
        let _dev = (i >= dev_segment_start).then(|| {
            crate::telemetry::attributed_scope(
                *DEV_SEGMENT_SCOPE.get_or_init(|| crate::telemetry::scope_id("encode.passes.dev")),
                crate::telemetry::Owner::DevTools,
            )
        });
        // RFC-0011 T4: a group's pieces are drawn into the group's offscreen
        // target and every other segment into the frame. "First" is therefore
        // asked of the frame's own segments, because that is the one that wipes
        // what the frame draws again, and a group's first piece is the one that
        // clears the group's picture.
        let group = seg.group;
        let first = segments.iter().position(|s| s.group.is_none()) == Some(i);
        let ends = pass_end(segments, i);
        let group_first = group.is_some_and(|g| segments[..i].iter().all(|s| s.group != Some(g)));
        let (color_view, pass_depth_view) = match (group, groups.compositor.views()) {
            (Some(_), Some(views)) => views,
            _ => (persistent_view, depth_view),
        };
        let clears_color = if group.is_some() {
            group_first
        } else {
            first && full_redraw
        };
        let color_load = if clears_color {
            // A group is drawn over nothing, and laid on the frame after.
            let [r, g, b, a] = if group.is_some() {
                [0.0; 4]
            } else {
                primitives.ground.map(f64::from)
            };
            wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a })
        } else {
            wgpu::LoadOp::Load
        };
        // Composite prepared between the previous segment and this one; held
        // in a local so it outlives this pass's recording.
        let taken = pending.take();
        let begin = || {
            encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ByardCore - UI Render Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: color_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: color_load,
                            store: wgpu::StoreOp::Store,
                        },
                        // wgpu 29: new field; None = standard 2-D rendering.
                        depth_slice: None,
                    })],
                    // The draw-order depth buffer is a pass's own scratch. Passes are cut in
                    // emission order, so all that one draws is nearer than all that was
                    // drawn before it, and no pass has to know how near that was.
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: pass_depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(crate::frame::DRAW_DEPTH_CLEAR),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    // The single GPU-timed scope brackets the first segment (the
                    // whole frame when no backdrop splits the pass).
                    timestamp_writes: if i == 0 {
                        gpu_timer.and_then(|t| t.timestamp_writes(GPU_UI_PASS_SCOPE))
                    } else {
                        None
                    },
                    occlusion_query_set: None,
                    // wgpu 28: new required field; None disables multiview rendering.
                    multiview_mask: None,
                })
                .forget_lifetime()
        };
        let mut render_pass = open_pass.take().unwrap_or_else(begin);

        // Restrict fragment writes to the dirty region on an incremental
        // frame, and wipe exactly that region first (see
        // `EncoderSubsystem::clear_pipeline`), first segment only: later
        // segments keep drawing into the already-cleared region (every draw
        // below re-establishes its own scissor via the clip runs).
        if first {
            if let (Some((_, x, y, w, h)), Some(regions)) = (scissor, staging.clear_quad) {
                render_pass.set_scissor_rect(x, y, w, h);
                draw_clear_quad(
                    &mut render_pass,
                    arena,
                    regions,
                    clear_pipeline,
                    viewport_bind_group,
                    quad_buffer,
                );
            }
        }

        // The frosted-glass pane whose barrier ended the previous segment:
        // its blurred sample is ready, composite it before this segment's
        // own primitives (its stamped depth keeps it below them anyway).
        if let Some((bidx, prep)) = taken.as_ref() {
            backdrop::draw_composite(
                &mut render_pass,
                arena,
                bd.pipes,
                viewport_bind_group,
                quad_buffer,
                prep,
                clips.backdrop.get(*bidx).copied().flatten(),
                clip_ctx,
            );
        }

        // RFC-0011 T4: every group completed since the last frame segment is
        // composited here, at the start of a frame pass and before this
        // segment's own primitives. Each carries the depth reserved before its
        // first primitive, so the picture lands between what was drawn before
        // the group and what is drawn after it, whichever pass that is.
        if group.is_none() && !pending_groups.is_empty() {
            let (x, y, w, h) = base_scissor;
            if w > 0 && h > 0 {
                render_pass.set_scissor_rect(x, y, w, h);
                for g in pending_groups.drain(..) {
                    if let Some(region) = staging.groups.get(g) {
                        groups.compositor.draw_composite(
                            &mut render_pass,
                            arena,
                            quad_buffer,
                            *region,
                        );
                    }
                }
            }
            pending_groups.clear();
        }

        // ── The registered pipelines, in declared order (RFC-0039) ──────
        //
        // What used to be seven calls written out here is one iteration over
        // the registry. The order is the order they were registered in, which
        // is the order they were written in before, so the draw stream is the
        // same stream, pixel for pixel. A package's pipeline joins it after the
        // core ones without this loop knowing anything new, in an order that is
        // declared rather than incidental.
        registry.draw_segment(
            &mut render_pass,
            &pipeline::SegmentDraw {
                arena,
                staged: &staging.segments[i],
                ranges: seg,
                clips,
                clip_ctx,
                viewport_bind_group,
                quad_buffer,
                records_bind_group: records.bind_group(),
                vector_atlas,
                texture_cache,
                textures: &textures[seg.texture.clone()],
                solid_depths: sub_slice(primitives.solid_depths, &seg.solid),
                decorated_depths: sub_slice(primitives.decorated_depths, &seg.decorated),
                decorated: &primitives.decorated[seg.decorated.start..seg.decorated.end],
            },
        );

        // This segment's native-view batches (RFC-0039), after the core pools
        // and before the text batch, which is where they sit in emission order:
        // the depth each batch carries is what actually orders it against
        // everything else, exactly as it does for a core primitive.
        for staged in &staging.segments[i].native {
            // The batch's own clip, not the one the core pools left behind.
            let Some((sx, sy, sw, sh)) = native_batch_scissor(clip_ctx, staged.clip) else {
                continue;
            };
            render_pass.set_scissor_rect(sx, sy, sw, sh);
            let known = registry.draw_batch(
                &mut render_pass,
                staged.key,
                &pipeline::BatchDraw {
                    arena,
                    instances: staged.instances,
                    depths: staged.depths,
                    count: staged.count,
                    viewport_bind_group,
                    quad_buffer,
                    records_bind_group: records.bind_group(),
                    vector_atlas,
                    texture: staged.texture,
                    persistent_textures: primitives.persistent_textures,
                    #[cfg(feature = "external-textures")]
                    external_textures: primitives.external_textures,
                },
            );
            if !known {
                unregistered_pipeline(staged.key);
            }
        }

        // Restore the base scissor before this layer's text: the pool draws
        // above left the GPU scissor at their last clip run, but text is
        // clipped per-line via glyphon's own `TextBounds` (set in `prepare`),
        // so its render must run under the full base region, not a stale
        // ScrollView run.
        {
            let (x, y, w, h) = base_scissor;
            if w > 0 && h > 0 {
                render_pass.set_scissor_rect(x, y, w, h);
            }
        }

        // This segment's glyph batch. `prepare` (called before any pass
        // began) saw the full, unfiltered `texts` slice partitioned by the
        // same segment ranges, its internal cache is positionally
        // index-aligned with that slice, so filtering to only the dirty
        // lines here would silently associate a non-dirty line's cached
        // glyph buffer with the wrong line. The scissor rect set above (on
        // incremental frames) is what actually limits which pixels this
        // call may write, not the slice contents.
        if !seg.text.is_empty() {
            text_pipeline.render_layer(&mut render_pass, i)?;
        }

        // RFC-0011 T4: this was the group's last piece, so its picture is
        // complete; the next frame segment composites it. (`split_groups`
        // guarantees there is one before the target is reused.)
        if let Some(g) = seg.group_end {
            pending_groups.push(g);
        }

        if i < ends {
            open_pass = Some(render_pass);
            continue;
        }
        // A backdrop barrier: end this pass (dropping the recorder), record
        // the region copy + blur for the pane, and let the next segment's
        // pass composite it (RFC-0023 §2 steps 2–4).
        drop(render_pass);
        if let Some(b) = seg.backdrop_after {
            if let Some(instance) = bd.backdrops.get(b) {
                pending = backdrop::prepare(
                    encoder,
                    device,
                    queue,
                    arena,
                    staging.backdrops.get(b).copied().unwrap_or_default(),
                    bd.pipes,
                    bd.scratch,
                    b,
                    bd.persistent,
                    instance,
                    scale,
                    (phys_w, phys_h),
                    bd.format,
                    bd.auto_capable,
                )
                .map(|p| (b, p));
            }
        }
    }

    Ok(())
}

/// Clamped subslice: `slice[range]` where the range is first clamped to the
/// slice's bounds. The per-layer pool ranges are computed against the pool's
/// own length, but the parallel depth/clip slices may legitimately be shorter
/// (their contracts allow it, falling back to far-plane / unclipped), so this
/// keeps that leniency instead of panicking on the render thread.
fn sub_slice<'a, T>(slice: &'a [T], range: &std::ops::Range<usize>) -> &'a [T] {
    let start = range.start.min(slice.len());
    let end = range.end.clamp(start, slice.len());
    &slice[start..end]
}

/// Creates the persistent off-screen colour target and its view.
///
/// Shared by [`EncoderSubsystem::init`] and
/// [`EncoderSubsystem::update_viewport`] so both call sites build the
/// texture identically. `RENDER_ATTACHMENT` lets the UI render pass draw
/// into it; `COPY_SRC` lets [`EncoderSubsystem::encode_frame`] copy its
/// contents onto the swapchain image every frame.
fn create_persistent_target(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
) -> (crate::gpu::Tracked<wgpu::Texture>, wgpu::TextureView) {
    // wgpu textures must be at least 1×1; a window can in principle report
    // a momentary zero-sized client area mid-resize.
    let width = width.max(1);
    let height = height.max(1);
    let texture = crate::gpu::Tracked::texture(
        device,
        crate::gpu::Kind::RedrawTarget,
        &wgpu::TextureDescriptor {
            label: Some("ByardCore - Persistent UI Colour Target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | present::extra_usage(device),
            view_formats: &[],
        },
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

impl DepthTarget {
    /// The draw-order depth buffer (RFC-0011) of a colour target of this size;
    /// `RENDER_ATTACHMENT` only, as it is each pass's own scratch and is never
    /// read after one. A `brief` one stays in the GPU's tiles.
    fn new(
        device: &wgpu::Device,
        kind: crate::gpu::Kind,
        (width, height): (u32, u32),
        brief: bool,
    ) -> Self {
        let desc = wgpu::TextureDescriptor {
            label: Some("ByardCore - Draw-Order Depth Target"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: if brief {
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TRANSIENT
            } else {
                wgpu::TextureUsages::RENDER_ATTACHMENT
            },
            view_formats: &[],
        };
        let texture = if brief {
            crate::gpu::Tracked::new(kind, device.create_texture(&desc), 0)
        } else {
            crate::gpu::Tracked::texture(device, kind, &desc)
        };
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            texture,
            view,
            brief,
        }
    }
}

/// Estimates where a [`TextLine`] is painted, in logical pixels, for the
/// incremental scissor (RFC-0001 §3.3).
///
/// An estimate, and a generous one: what shaping would say is only known after
/// it, and this decides whether to shape at all. Text wider or taller than it
/// is costs a slightly larger redraw.
///
/// A wrapping `Text` occupies `wrap` pixels of width and *several* lines of
/// height, and estimating it as one line leaves the tail of every paragraph
/// outside the dirty union, stale glyphs below the first line whenever a
/// paragraph moves or is edited. So does one with line breaks written in it.
///
/// The line-count estimate deliberately uses a **wider** per-character
/// estimate than the width estimate does. Over-counting lines costs a slightly
/// larger redraw; under-counting leaves pixels on screen that should not be
/// there, and this is not a place to be precise and occasionally wrong.
// A `TextLine` will never hold enough characters (2^24) for these casts to
// lose precision.
#[allow(clippy::cast_precision_loss)]
fn text_line_bounds(line: &TextLine, wrap: Option<f32>) -> Rect {
    /// Generous enough to cover the widest glyphs in typical Latin text.
    const CHAR_WIDTH_FACTOR: f32 = 0.75;
    /// Deliberately above [`CHAR_WIDTH_FACTOR`]: a *narrower* assumed glyph
    /// would under-count lines, and a paragraph one line shorter than it
    /// really is leaves its last line outside the scissor.
    const LINE_COUNT_CHAR_WIDTH: f32 = 0.95;
    /// Generous enough to cover ascender + descender.
    const LINE_HEIGHT_FACTOR: f32 = 1.5;

    let char_count = line.text.chars().count() as f32;
    let natural_width = line.font_size * CHAR_WIDTH_FACTOR * char_count;
    let (width, lines) = match wrap {
        Some(w) if w > 0.0 => {
            let wide = line.font_size * LINE_COUNT_CHAR_WIDTH * char_count;
            (w.max(natural_width.min(w)), (wide / w).ceil().max(1.0))
        }
        _ => (natural_width, 1.0),
    };
    let lines = lines + line.text.matches('\n').count() as f32;
    Rect::new(
        line.x,
        line.y,
        width,
        lines * line.font_size * line.spacing.line.max(LINE_HEIGHT_FACTOR),
    )
}

/// Builds a [`Rect`] from a primitive's `[x, y, width, height]` paint rect.
const fn rect_of(rect: [f32; 4]) -> Rect {
    Rect::new(rect[0], rect[1], rect[2], rect[3])
}

/// What a solid box paints over.
fn box_bounds(b: &BoxInstance) -> Rect {
    b.transform.bounds_of(rect_of(b.rect))
}

/// What a decoration paints over: its rect grown by the drop shadow's offset,
/// spread and blur, or by how far its light spills, where its transform puts
/// them.
///
/// A shadow paints outside the box it belongs to by construction, so
/// `base.rect` alone leaves the shadow's outer half stale whenever the box
/// moves.
fn decorated_bounds(d: &crate::frame::DecoratedBox) -> Rect {
    let rect = rect_of(d.base.rect);
    let painted = if let Some(light) = d.light {
        let (s, twice) = (light.spill, light.spill * 2.0);
        Rect::new(
            rect.x - s,
            rect.y - s,
            rect.width + twice,
            rect.height + twice,
        )
    } else if d.shadow_color[3] <= 0.0 {
        rect
    } else {
        let reach = d.shadow_blur.max(0.0) * 1.5 + d.shadow_spread.max(0.0);
        let x0 = (rect.x + d.shadow_dx.min(0.0)) - reach;
        let y0 = (rect.y + d.shadow_dy.min(0.0)) - reach;
        let x1 = (rect.x + rect.width + d.shadow_dx.max(0.0)) + reach;
        let y1 = (rect.y + rect.height + d.shadow_dy.max(0.0)) + reach;
        Rect::new(x0, y0, x1 - x0, y1 - y0).union(&rect)
    };
    d.base.transform.bounds_of(painted)
}

/// What a canvas shape paints over, stroke and caps included.
fn canvas_bounds(s: &crate::frame::CanvasShape) -> Rect {
    s.transform.bounds_of(s.bounds())
}

/// What a ripple may paint over: the element it spreads in.
fn ripple_bounds(r: &RippleInstance) -> Rect {
    let transform = crate::frame::Transform {
        translate: r.t_translate,
        scale: r.t_scale,
        rotate: r.t_rotate,
        origin: r.t_origin,
        opacity: 1.0,
    };
    transform.bounds_of(rect_of(r.rect))
}

/// What a backdrop pane paints over.
fn backdrop_bounds(b: &BackdropInstance) -> Rect {
    b.transform.bounds_of(rect_of(b.rect))
}

/// What a frame has to repaint of one pool (RFC-0001 §3.3): where every
/// **dirty** primitive is, joined with where it was in the last frame
/// (`previous`, positionally aligned), so a shrunk or moved one still clears
/// its old footprint, and where those that are gone were.
///
/// `items` yields `(bounds, is_dirty)` in slice order, the bounds as the
/// functions above give them, which is also what `previous` was filled with.
/// Several at once are merged into one box rather than issued as separate
/// scissored passes, one scissor and draw call instead of N, at the cost of a
/// marginally larger over-draw when they are far apart. Returns `None` when
/// nothing changed.
fn union_dirty_rects(
    items: impl ExactSizeIterator<Item = (Rect, bool)>,
    previous: &[Rect],
) -> Option<Rect> {
    let gone = previous.get(items.len()..).unwrap_or_default();
    items
        .enumerate()
        .filter(|(_, (_, dirty))| *dirty)
        .map(|(i, (current, _))| match previous.get(i) {
            Some(prev) => current.union(prev),
            None => current,
        })
        .chain(gone.iter().copied())
        .reduce(|acc, r| acc.union(&r))
}

/// [`union_dirty_rects`] for solid boxes, whose dirty bits are beside them.
fn dirty_box_bounds(instances: &[BoxInstance], dirty: &[bool], previous: &[Rect]) -> Option<Rect> {
    let boxes = instances.iter().zip(dirty);
    union_dirty_rects(boxes.map(|(b, dirty)| (box_bounds(b), *dirty)), previous)
}

/// [`union_dirty_rects`] for pictures.
fn dirty_texture_bounds(
    textures: &[crate::frame::TextureSampler],
    previous: &[Rect],
) -> Option<Rect> {
    union_dirty_rects(
        textures.iter().map(|t| (rect_of(t.rect), t.dirty)),
        previous,
    )
}

/// [`union_dirty_rects`] for text, each line with the width it wraps at.
fn dirty_text_bounds(texts: &[TextLine], wraps: &[Option<f32>], previous: &[Rect]) -> Option<Rect> {
    let lines = texts.iter().enumerate();
    let lines = lines.map(|(i, line)| {
        let wrap = wraps.get(i).copied().flatten();
        (text_line_bounds(line, wrap), line.dirty)
    });
    union_dirty_rects(lines, previous)
}

/// Every per-primitive dirty input [`compute_scissor`] unions into one
/// scissor rect, bundled so the call site stays under the argument-count lint
/// and reads as one coherent "what changed this frame" snapshot. Each
/// `prev_*` slice is positionally aligned with its primitive slice (the
/// previous frame's bounds) for the shrink/move-safety contract in
/// [`union_dirty_rects`].
struct ScissorInputs<'a> {
    texts: &'a [TextLine],
    /// Per-line wrap width, parallel to `texts`, a wrapped paragraph is
    /// several lines tall and its bounds must say so.
    text_wrap: &'a [Option<f32>],
    prev_texts: &'a [Rect],
    instances: &'a [BoxInstance],
    instances_dirty: &'a [bool],
    prev_boxes: &'a [Rect],
    decorated: &'a [crate::frame::DecoratedBox],
    prev_decorated: &'a [Rect],
    textures: &'a [crate::frame::TextureSampler],
    prev_textures: &'a [Rect],
    canvas_shapes: &'a [crate::frame::CanvasShape],
    prev_canvas: &'a [Rect],
    ripples: &'a [RippleInstance],
    prev_ripples: &'a [Rect],
    backdrops: &'a [BackdropInstance],
    prev_backdrops: &'a [Rect],
    /// Of the pools whose primitives have no dirty bit.
    damage: Option<Rect>,
}

#[cfg(test)]
impl<'a> ScissorInputs<'a> {
    /// Builds inputs that carry only text (no boxes/decorations/textures),
    /// the original text-only `compute_scissor` shape, kept so the text-path
    /// unit tests read unchanged.
    fn text_only(texts: &'a [TextLine], prev_texts: &'a [Rect]) -> Self {
        Self {
            texts,
            text_wrap: &[],
            prev_texts,
            instances: &[],
            instances_dirty: &[],
            prev_boxes: &[],
            decorated: &[],
            prev_decorated: &[],
            textures: &[],
            prev_textures: &[],
            canvas_shapes: &[],
            ripples: &[],
            prev_ripples: &[],
            backdrops: &[],
            prev_backdrops: &[],
            damage: None,
            prev_canvas: &[],
        }
    }
}

/// A physical-pixel scissor tuple `(x, y, w, h)` as
/// `wgpu::RenderPass::set_scissor_rect` expects.
pub(crate) type Scissor = (u32, u32, u32, u32);

/// The per-frame context a clipped draw needs (RFC-0005 `ScrollView`): the clip
/// table, the frame's base scissor (the dirty region on an incremental frame,
/// or the whole target on a full one), and the physical-pixel conversion. Small
/// and `Copy` so it threads cheaply into every pool draw.
#[derive(Clone, Copy)]
pub struct ClipCtx<'a> {
    clips: &'a [crate::frame::ClipRect],
    base: Scissor,
    scale: f32,
    phys_w: u32,
    phys_h: u32,
    /// The shared group-0 bind group, rebound per clip run with the run's
    /// dynamic offset so the fragment shaders see the clip in force.
    viewport_bind_group: &'a wgpu::BindGroup,
}

/// Axis-aligned intersection of two physical scissor rects; `None` if empty
/// (wgpu rejects a zero-size scissor).
fn intersect_scissor(a: Scissor, b: Scissor) -> Option<Scissor> {
    let x0 = a.0.max(b.0);
    let y0 = a.1.max(b.1);
    let x1 = (a.0 + a.2).min(b.0 + b.2);
    let y1 = (a.1 + a.3).min(b.1 + b.3);
    // `then`, not `then_some`: the size is only valid when the rects
    // overlap, and `then_some` would evaluate it (and underflow) regardless.
    (x1 > x0 && y1 > y0).then(|| (x0, y0, x1 - x0, y1 - y0))
}

/// The physical scissor for a primitive with clip index `clip`: the frame's
/// base scissor when unclipped, else that base intersected with the clip's
/// viewport. `None` means fully clipped away (draw nothing).
pub(crate) fn clip_scissor(ctx: ClipCtx<'_>, clip: Option<u16>) -> Option<Scissor> {
    match clip {
        None => Some(ctx.base),
        Some(idx) => ctx.clips.get(idx as usize).and_then(|c| {
            let cr = logical_rect_to_physical_scissor(c.rect, ctx.scale, ctx.phys_w, ctx.phys_h);
            intersect_scissor(ctx.base, cr)
        }),
    }
}

/// The shared group-0 bind group: the viewport uniform, and the clip table as
/// a dynamic-offset window onto one entry.
fn build_viewport_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    viewport_buffer: &wgpu::Buffer,
    clip_buffer: &wgpu::Buffer,
    masks: &clip_mask::ClipMaskAtlas,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ByardCore - Viewport Bind Group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: viewport_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: clip_buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(CLIP_ENTRY_SIZE),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(masks.view()),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(masks.sampler()),
            },
        ],
    })
}

/// Stride between clip entries in [`clip_buffer`]. A dynamic uniform offset
/// must be a multiple of `min_uniform_buffer_offset_alignment`, whose maximum
/// guaranteed value across adapters is 256, so the stride is 256 everywhere
/// rather than a per-device number the CPU mirror would have to track.
///
/// [`clip_buffer`]: EncoderSubsystem::clip_buffer
pub(crate) const CLIP_STRIDE: u64 = 256;

/// "Over" for straight-alpha colour: the colour is `src.rgb * src.a + dst.rgb *
/// (1 - src.a)` as `ALPHA_BLENDING` has it, and the alpha is `src.a + dst.a *
/// (1 - src.a)`. `ALPHA_BLENDING` multiplies the source alpha by itself, so an
/// antialiased edge over an opaque pixel leaves alpha below 1: invisible in an
/// opaque window, and a see-through hairline on a transparent surface (a
/// `Panel`, RFC-0068 §3). The colour channels are the same as before, byte for
/// byte.
pub(crate) const STRAIGHT_ALPHA_OVER: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendState::ALPHA_BLENDING.color,
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
};

/// Bytes bound for one clip entry.
///
/// The payload is six `vec4`s (see `ClipEntry` in `clip.wgsl`), but the binding
/// is the **whole stride**, because a D3D12 constant-buffer view must be a
/// multiple of 256 bytes in both offset and size. Asking for a 32-byte window
/// is legal on Metal and Vulkan and is not on D3D12, and the way it failed was
/// not an error: the shader read the entry shifted, so `rect` came back holding
/// `radii`. A square clip then had a zero-sized rect and painted nothing, while
/// a rounded one had a degenerate-but-nonzero rect and still painted an arc,
/// which is exactly the split Windows CI reported.
pub(crate) const CLIP_ENTRY_SIZE: u64 = CLIP_STRIDE;

/// The clip table as the GPU reads it: entry 0 is the "no clip" sentinel and
/// every real clip follows in table order, so a clip index maps to an offset
/// by `(index + 1) * CLIP_STRIDE`.
///
/// The sentinel is a rect large enough to contain any viewport with zero
/// radii, which makes the shader's test uniform: there is no "is there a clip"
/// branch, only a test every fragment passes when nothing is clipping.
pub(crate) fn clip_entries(
    clips: &[crate::frame::ClipRect],
    scale: f32,
    slots: &[clip_mask::MaskSlot],
    strip: (u32, u32),
) -> Vec<f32> {
    let stride = (CLIP_STRIDE / 4) as usize;
    let mut out = vec![0.0_f32; stride * (clips.len() + 1)];
    // The sentinel.
    out[0..8].copy_from_slice(&[-1.0e7, -1.0e7, 2.0e7, 2.0e7, 0.0, 0.0, 0.0, 0.0]);
    for (i, c) in clips.iter().enumerate() {
        let base = stride * (i + 1);
        // Written in physical pixels, because the fragment shader tests
        // against `@builtin(position)`, which is in framebuffer space. Scaling
        // here means no shader needs to know the DPI factor, and no shader
        // needs a new varying to carry a logical position it already has a
        // physical one for.
        out[base..base + 4].copy_from_slice(&[
            c.rect.x * scale,
            c.rect.y * scale,
            c.rect.width * scale,
            c.rect.height * scale,
        ]);
        for (o, r) in c.radii.iter().enumerate() {
            out[base + 4 + o] = r * scale;
        }
        // RFC-0037 `clip(path)`: where this clip's mask sits in the strip, as
        // the physical rect it covers and the UV rect it was rasterised into.
        // An entry with no mask leaves both at zero, which the shader reads as
        // "no path": a zero-width mask rect is not a region anything can fall
        // inside, so the test is a width check rather than a flag.
        if let Some(slot) = c.mask.and_then(|m| slots.get(m as usize)) {
            #[allow(clippy::cast_precision_loss)]
            let (sw, sh) = (strip.0.max(1) as f32, strip.1.max(1) as f32);
            #[allow(clippy::cast_precision_loss)]
            let uv = [
                slot.x as f32 / sw,
                0.0,
                (slot.x + slot.width) as f32 / sw,
                slot.height as f32 / sh,
            ];
            // The mask's rect is the clip's own rect *before* nesting
            // intersected it: `begin_clip_path` opened it at the mask's
            // bounds, so a nested parent can only have shrunk `rect`. The
            // mapping must use the unshrunk bounds or the coverage would be
            // stretched onto the smaller box.
            out[base + 8..base + 12].copy_from_slice(&[
                c.mask_bounds.x * scale,
                c.mask_bounds.y * scale,
                c.mask_bounds.width * scale,
                c.mask_bounds.height * scale,
            ]);
            out[base + 12..base + 16].copy_from_slice(&uv);
        }
        if let Some(outer) = c.outer {
            let Rect {
                x,
                y,
                width,
                height,
            } = outer.rect;
            let entry = [x, y, width, height].into_iter().chain(outer.radii);
            for (o, length) in entry.enumerate() {
                out[base + 16 + o] = length * scale;
            }
        }
    }
    out
}

/// The dynamic offset for clip `idx`, or the sentinel's when unclipped.
#[must_use]
pub(crate) fn clip_offset(idx: Option<u16>) -> u32 {
    let slot = idx.map_or(0, |i| u32::from(i) + 1);
    #[allow(clippy::cast_possible_truncation)]
    {
        slot * CLIP_STRIDE as u32
    }
}

/// Names a layer write the pipeline refused, once per process: the layer is
/// out of range, the pixels are not one layer's worth, or the pipeline has no
/// layers. A mistake in how a view was written, true on every frame or none.
fn refused_layer(pipeline: &str, layer: u32) {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        crate::tell!(
            "  a native view wrote layer {layer} of `{pipeline}`, which refused it: the \
             shader declares no such layer, or the pixels are not exactly one layer \
             (width x height x 4 bytes)."
        );
    });
}

/// The physical scissor for a native view's batch (RFC-0039): the frame's base
/// scissor when the view drew unclipped, else that base intersected with the
/// clip's bounding box. `None` means fully clipped away, so the batch is
/// skipped.
///
/// A [`ClipShape::RoundedRect`] contributes its bounding box here and its
/// corners in the shader (RFC-0037 clip masks); the scissor is the conservative
/// half either way, which is why both variants read their `bounds`.
///
/// [`ClipShape::RoundedRect`]: crate::render::ClipShape::RoundedRect
pub(crate) fn native_batch_scissor(
    ctx: ClipCtx<'_>,
    clip: Option<crate::render::ClipShape>,
) -> Option<Scissor> {
    let Some(shape) = clip else {
        return Some(ctx.base);
    };
    let bounds = shape.bounds();
    let logical = crate::frame::Rect::new(bounds[0], bounds[1], bounds[2], bounds[3]);
    let phys = logical_rect_to_physical_scissor(logical, ctx.scale, ctx.phys_w, ctx.phys_h);
    intersect_scissor(ctx.base, phys)
}

/// Draws `count` instances grouped by content clip (RFC-0005 `ScrollView`).
/// Walks maximal runs of equal clip in `clip_slice`, which is contiguous
/// because emission is tree-order, and for each run sets the scissor to
/// `clip ∩ base` (physical) and invokes `draw_range(pass, start, end)`. A run
/// whose effective scissor is empty is skipped entirely: an off-screen scroll
/// row costs zero fragments (a bonus cull on top of emission culling). Callers
/// bind the pipeline/buffers once, before this.
pub(crate) fn for_each_clip_run(
    pass: &mut wgpu::RenderPass<'_>,
    count: usize,
    clip_slice: &[Option<u16>],
    ctx: ClipCtx<'_>,
    mut draw_range: impl FnMut(&mut wgpu::RenderPass<'_>, u32, u32),
) {
    // The run's clip also selects its entry in the shared clip uniform
    // (RFC-0037), rebound here rather than per instance because a run is
    // exactly the span over which the clip does not change.
    let clip_at = |i: usize| clip_slice.get(i).copied().flatten();
    let mut i = 0;
    while i < count {
        let cur = clip_at(i);
        let mut j = i + 1;
        while j < count && clip_at(j) == cur {
            j += 1;
        }
        if let Some((x, y, w, h)) = clip_scissor(ctx, cur) {
            #[allow(clippy::cast_possible_truncation)]
            {
                pass.set_scissor_rect(x, y, w, h);
                pass.set_bind_group(0, ctx.viewport_bind_group, &[clip_offset(cur)]);
                draw_range(pass, i as u32, j as u32);
            }
        }
        i = j;
    }
}

/// Unions every dirty primitive's bounds (text + solid boxes + decorations +
/// textures, RFC-0001 §3.3) and converts the result into the single
/// [`EncoderSubsystem::encode_frame`] needs to scissor an incremental frame:
/// the logical bounds (needed to size the clear quad) alongside the physical
/// `(x, y, width, height)` tuple `wgpu::RenderPass::set_scissor_rect` expects.
///
/// Pure and unit-testable independent of any `wgpu` state, following the
/// project's established pattern of extracting CPU-mirror decision logic
/// into free functions (see `text_glyph::needs_reshape`). Returns `None`
/// both when nothing is dirty and when the dirty bounds degenerate to a
/// zero-size physical rect (wgpu rejects a zero-size scissor rect).
/// How far, in logical pixels, a primitive's paint can fall outside its own
/// rect.
///
/// Every rounded/analytic pipeline in this encoder antialiases its edge with a
/// smoothstep about half a pixel wide, so a box's paint bleeds *just* past its
/// geometric rect. While every primitive was emitted dirty this never showed:
/// the union spanned the whole frame and there was no boundary to fall off.
/// With a real dirty union, a scissor cut exactly at the rect clips the
/// antialiased fringe and leaves a one-pixel halo of the previous frame, a
/// defect that is visible, is not the interpreter's fault, and is not
/// something a caller can compensate for.
///
/// Two pixels rather than one: the fringe is under a pixel wide in logical
/// space, and rounding to physical pixels can move the boundary by another.
/// The cost of being generous here is a marginally larger redraw region; the
/// cost of being exact and wrong is a stale outline around everything that
/// moves.
const AA_MARGIN_PX: f32 = 2.0;

/// Grows `rect` by `margin` on every side.
fn inflate(rect: Rect, margin: f32) -> Rect {
    Rect::new(
        rect.x - margin,
        rect.y - margin,
        rect.width + margin * 2.0,
        rect.height + margin * 2.0,
    )
}

fn compute_scissor(
    inputs: &ScissorInputs<'_>,
    scale: f32,
    max_w: u32,
    max_h: u32,
) -> Option<(Rect, u32, u32, u32, u32)> {
    let pools = [
        dirty_text_bounds(inputs.texts, inputs.text_wrap, inputs.prev_texts),
        dirty_box_bounds(inputs.instances, inputs.instances_dirty, inputs.prev_boxes),
        union_dirty_rects(
            inputs
                .decorated
                .iter()
                .map(|d| (decorated_bounds(d), d.dirty)),
            inputs.prev_decorated,
        ),
        dirty_texture_bounds(inputs.textures, inputs.prev_textures),
        union_dirty_rects(
            inputs
                .canvas_shapes
                .iter()
                .map(|s| (canvas_bounds(s), s.dirty)),
            inputs.prev_canvas,
        ),
        // A live ripple animates every frame by definition (its radius and
        // alpha are re-sampled each tick), and a pane re-samples whatever is
        // behind it on every drawn frame, so both are always dirty.
        union_dirty_rects(
            inputs.ripples.iter().map(|r| (ripple_bounds(r), true)),
            inputs.prev_ripples,
        ),
        union_dirty_rects(
            inputs.backdrops.iter().map(|b| (backdrop_bounds(b), true)),
            inputs.prev_backdrops,
        ),
        inputs.damage,
    ];
    let bounds = pools.into_iter().flatten().reduce(|a, b| a.union(&b))?;
    let bounds = inflate(bounds, AA_MARGIN_PX);
    let (x, y, w, h) = logical_rect_to_physical_scissor(bounds, scale, max_w, max_h);
    if w > 0 && h > 0 {
        Some((bounds, x, y, w, h))
    } else {
        None
    }
}

/// Converts a logical-pixel `Rect` into the `(x, y, width, height)` tuple
/// expected by `wgpu::RenderPass::set_scissor_rect`, in physical pixels,
/// clamped to `[0, max_w] × [0, max_h]`.
///
/// wgpu validates that a scissor rect lies entirely within the render
/// target's bounds, a rect computed from logical coordinates can overshoot
/// the physical target by a few pixels from rounding (`x * scale` truncation
/// at the high end), so clamping here is required, not defensive cruft.
// `max_w_f`/`max_h_f` are intentionally parallel names for parallel
// quantities (the f32 form of `max_w`/`max_h`, used only for the `.min`
// clamp below), not a real ambiguity risk. The u32 → f32 cast is lossless
// in practice: a physical surface dimension exceeding 2^24px (16M+) does
// not exist on any real display.
#[allow(clippy::similar_names, clippy::cast_precision_loss)]
fn logical_rect_to_physical_scissor(
    rect: Rect,
    scale: f32,
    max_w: u32,
    max_h: u32,
) -> (u32, u32, u32, u32) {
    let x0 = (rect.x * scale).floor().max(0.0);
    let y0 = (rect.y * scale).floor().max(0.0);
    let x1 = ((rect.x + rect.width) * scale).ceil().max(x0);
    let y1 = ((rect.y + rect.height) * scale).ceil().max(y0);

    let max_w_f = max_w as f32;
    let max_h_f = max_h as f32;

    let x0 = x0.min(max_w_f);
    let y0 = y0.min(max_h_f);
    let x1 = x1.min(max_w_f);
    let y1 = y1.min(max_h_f);

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    (x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32)
}

/// Decides whether [`EncoderSubsystem::encode_frame`] must perform a full
/// redraw this frame.
///
/// Pure and unit-testable independent of any `wgpu` state, following the
/// project's established pattern of extracting CPU-mirror decision logic
/// into free functions (see `text_glyph::needs_reshape`).
///
/// A full redraw is forced by `sticky` (set on construction, after a resize,
/// see [`EncoderSubsystem::needs_full_redraw`], and when the frame itself
/// asked for one via [`RenderFrame::request_full_redraw`]) OR by a structural
/// change in the instance/text counts since the previous frame, since neither
/// `BoxInstance` nor `TextLine` carries an "added this frame" bit.
fn needs_full_redraw_this_frame(
    sticky: bool,
    prev_instance_count: usize,
    instance_count: usize,
    prev_text_count: usize,
    text_count: usize,
) -> bool {
    sticky || prev_instance_count != instance_count || prev_text_count != text_count
}

/// Compiles the WGSL shader and assembles a `SolidBox`-shaped render
/// pipeline, parameterised by `blend` so the same shader and vertex layout
/// can back both [`EncoderSubsystem::render_pipeline`] (alpha-blended) and
/// [`EncoderSubsystem::clear_pipeline`] (`blend: None`, unconditional
/// replace).
///
/// Separated from [`EncoderSubsystem::init`] to keep that function under the
/// 100-line lint threshold.
///
/// Per RFC §8, the full creation sequence, `create_pipeline_layout`,
/// `create_shader_module`, and `create_render_pipeline`, is wrapped inside a
/// single `push_error_scope` / `pop_error_scope` pair so that any GPU-side
/// validation failure is captured and returned as
/// [`ByardError::PipelineCompilation`].
/// Builds the `DecoratedBox` and `TextureSampler` pipelines plus the texture
/// bind-group layout and shared sampler. Extracted from
/// [`EncoderSubsystem::init`] to keep that function under the line-count lint.
async fn build_decorated_texture_pipelines(
    device: &wgpu::Device,
    viewport_layout: &wgpu::BindGroupLayout,
    surface_format: wgpu::TextureFormat,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> Result<
    (
        wgpu::RenderPipeline,
        wgpu::RenderPipeline,
        wgpu::BindGroupLayout,
        wgpu::Sampler,
    ),
    ByardError,
> {
    let quad = || wgpu::VertexBufferLayout {
        array_stride: 8,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[wgpu::VertexAttribute {
            offset: 0,
            shader_location: 0,
            format: wgpu::VertexFormat::Float32x2,
        }],
    };

    // RFC-0017: the decorated pass is transparent geometry (shadows, borders,
    // translucent fills), so it *tests* draw-order depth but never *writes* it,
    // otherwise a translucent box or a shadow halo would cull the app text drawn
    // beneath it in the later text pass. Only opaque passes write depth.
    let decorated_pipeline = decorated_box::build_pipeline_with_cache(
        device,
        viewport_layout,
        quad(),
        surface_format,
        draw_depth_stencil_no_write(),
        pipeline_cache,
    )
    .await?;

    let texture_bind_group_layout = texture_sampler::bind_group_layout(device);
    let image_sampler = texture_sampler::sampler(device);
    let texture_pipeline = texture_sampler::build_pipeline_with_cache(
        device,
        viewport_layout,
        &texture_bind_group_layout,
        quad(),
        surface_format,
        pipeline_cache,
    )
    .await?;

    Ok((
        decorated_pipeline,
        texture_pipeline,
        texture_bind_group_layout,
        image_sampler,
    ))
}

/// What every shader that writes a colour starts with: the transfer to sRGB
/// (`byard_out`, RFC-0060, generated from `color`) and the clip block.
pub(crate) fn clip_block() -> String {
    format!(
        "{}\n{}",
        crate::color::wgsl_transfer(),
        wgsl::wgsl!("clip.wgsl")
    )
}

/// Depth-buffer format used to resolve draw order across the four UI pipelines.
pub(crate) const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Depth-stencil state for the *drawing* pipelines (solid/decorated/texture/
/// vector/text): write each primitive's draw-order z and keep the nearest,
/// i.e. the later-emitted, fragment (`LessEqual`, since later = smaller z,
/// buffer cleared to the far plane). `pub(crate)` so `vector_msdf` (a sibling
/// submodule) shares it instead of duplicating the state.
pub(crate) fn draw_depth_stencil() -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(true),
        depth_compare: Some(wgpu::CompareFunction::LessEqual),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    }
}

/// Depth-stencil state for the **transparent** geometry pass, the whole
/// `DecoratedBox` pipeline (shadows, borders, translucent fills; RFC-0017). It
/// still *tests* draw-order depth (`LessEqual`, so a nearer opaque surface
/// occludes a border or a scrim) but does **not** *write* it. Only opaque
/// geometry (solids/textures/vectors) writes depth; a transparent primitive that
/// wrote its nearer depth would cull every earlier-emitted primitive drawn in a
/// later pass, most visibly all app text beneath a modal scrim or a shadow's
/// halo, which would simply vanish. This is the standard opaque/transparent
/// split. `pub(crate)` so `decorated_box` builds its pipeline from it.
pub(crate) fn draw_depth_stencil_no_write() -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(false),
        depth_compare: Some(wgpu::CompareFunction::LessEqual),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    }
}

/// Depth-stencil state for the solid boxes' **fringe** (`fs_fringe`): the
/// partially covered edge of an opaque shape, or the body of a translucent one.
///
/// It *writes* depth, like the opaque pass it belongs to, because a fringe pixel
/// hides what is behind it as much as the interior does: whatever was painted
/// earlier and is drawn after this (a canvas, a vector glyph, text) must stay
/// under it. Writing is safe here, and was not for the decorated pass, because
/// the fringe is drawn in paint order against the decorated boxes (see
/// `DecoratedBoxPipeline::draw`): everything painted before it is already on
/// the target, and everything painted after it carries a nearer depth and so
/// passes. The compare is `Less` rather than `LessEqual`: the opaque pass wrote
/// this instance's own depth over its interior, and `Less` turns that into an
/// early rejection, so the fringe pass does not shade the interior at all.
pub(crate) fn draw_depth_stencil_fringe() -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(true),
        depth_compare: Some(wgpu::CompareFunction::Less),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    }
}

/// The fragment entry point of `solid_box.wgsl` the fringe pipeline runs.
const SOLID_FRINGE_ENTRY: &str = "fs_fringe";

/// The fragment entry point of `solid_box.wgsl` the clear pipeline runs. It
/// must be the one that writes every pixel the quad covers (see the shader).
const CLEAR_FRAGMENT_ENTRY: &str = "fs_clear";

/// Depth-stencil state for the clear pipeline: never tests or writes depth
/// (`Always` + no write), so wiping colour in the incremental scissor region
/// leaves the draw-order depth buffer (already cleared this frame) untouched.
fn clear_depth_stencil() -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(false),
        depth_compare: Some(wgpu::CompareFunction::Always),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    }
}

#[allow(clippy::too_many_arguments)]
async fn build_solid_box_pipeline(
    device: &wgpu::Device,
    bind_group_layout: &wgpu::BindGroupLayout,
    quad_layout: wgpu::VertexBufferLayout<'static>,
    surface_format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    depth_stencil: wgpu::DepthStencilState,
    fragment_entry: &str,
    debug_name: &str,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> Result<wgpu::RenderPipeline, ByardError> {
    // --- GPU VALIDATION ERROR SCOPE (RFC §8) ---
    // Covers create_pipeline_layout + create_shader_module + create_render_pipeline,
    // the three operations listed in RFC §8 as requiring capture.
    // wgpu 28+: push_error_scope returns an owned scope handle; pop is on the handle.
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("ByardCore - SolidBox Pipeline Layout"),
        // wgpu 29: bind_group_layouts is now &[Option<&BindGroupLayout>].
        bind_group_layouts: &[Some(bind_group_layout)],
        // wgpu 28: push_constant_ranges removed; replaced by immediate_size: u32.
        immediate_size: 0,
    });

    let shader_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("ByardCore - SolidBox WGSL Shader"),
        source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Owned(format!(
            "{}
{}",
            clip_block(),
            wgsl::wgsl!("solid_box.wgsl")
        ))),
    });

    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(debug_name),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader_module,
            entry_point: Some("vs_main"),
            buffers: &[quad_layout, BoxInstance::layout(), solid_depth_layout()],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader_module,
            entry_point: Some(fragment_entry),
            targets: &[Some(wgpu::ColorTargetState {
                format: surface_format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: Some(depth_stencil),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: pipeline_cache,
    });

    if let Some(error) = scope.pop().await {
        return Err(ByardError::PipelineCompilation {
            pipeline: debug_name.to_string(),
            reason: error.to_string(),
        });
    }

    Ok(pipeline)
}

/// Loads a validated `wgpu::PipelineCache` from the shared disk store when
/// `wgpu::Features::PIPELINE_CACHE` is enabled on `device`.
#[allow(unsafe_code)]
fn load_wgpu_pipeline_cache(
    device: &wgpu::Device,
    key: &byard_shared::pipeline_cache::PipelineCacheKey,
) -> Option<(
    wgpu::PipelineCache,
    byard_shared::pipeline_cache::PipelineCacheStore,
    Option<Vec<u8>>,
)> {
    if std::env::var_os("BYARD_PIPELINE_CACHE").as_deref() != Some(std::ffi::OsStr::new("1"))
        || !device.features().contains(wgpu::Features::PIPELINE_CACHE)
    {
        return None;
    }
    let store = byard_shared::pipeline_cache::PipelineCacheStore::default_store()?;
    byard_shared::paths::ensure_private_dir(store.dir()).ok()?;
    let cached = store.load(key);
    // SAFETY: explicit opt-in trusts this user's private cache and its writers.
    // We only persist get_data() for this adapter. Owner, mode and digest
    // checks reject foreign files and accidental corruption before driver use.
    let cache = unsafe {
        device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
            label: Some("ByardCore - Shared Pipeline Cache"),
            data: cached.as_deref(),
            fallback: true,
        })
    };
    Some((cache, store, cached))
}

/// Stages the clear quad's instance and depth (RFC-0033 §G4: the "depth"
/// buffers are ordinary per-instance vertex data, not depth attachments, so
/// they join the same arena as another region).
fn stage_clear_quad(
    arena: &mut instance_arena::InstanceArena,
    bounds: Rect,
    ground: [f32; 4],
) -> (instance_arena::Region, instance_arena::Region) {
    let clear_instance = BoxInstance {
        rect: [bounds.x, bounds.y, bounds.width, bounds.height],
        color: ground,
        radii: [0.0; 4],
        transform: Transform::IDENTITY,
        smooth: 0.0,
    };
    let instance = arena.push_vertex(std::slice::from_ref(&clear_instance));
    // The clear pipeline shares `solid_box.wgsl`, which reads a depth at
    // location 9, so the clear draw must still supply the buffer. The value is
    // irrelevant: the clear pipeline runs with depth-write disabled and an
    // `Always` compare (see `build_solid_box_pipeline`), so it never touches
    // the depth buffer, it only wipes colour in the scissor region.
    let depth = arena.push_vertex(std::slice::from_ref(&crate::frame::DRAW_DEPTH_CLEAR));
    (instance, depth)
}

/// Draws a single quad of the frame's ground covering the staged bounds using
/// `pipeline`'s no-blend state, so the fragment shader's output
/// unconditionally **replaces** the destination instead of blending with
/// it, see [`EncoderSubsystem::clear_pipeline`]'s doc comment for why this
/// is required before an incremental redraw can erase stale content.
///
/// Must be called while `render_pass`'s active scissor rect already
/// restricts writes to (at most) those bounds, otherwise this would wipe
/// unrelated content outside the dirty region.
fn draw_clear_quad(
    render_pass: &mut wgpu::RenderPass<'_>,
    arena: &instance_arena::InstanceArena,
    regions: (instance_arena::Region, instance_arena::Region),
    pipeline: &wgpu::RenderPipeline,
    bind_group: &wgpu::BindGroup,
    quad_buffer: &wgpu::Buffer,
) {
    render_pass.set_pipeline(pipeline);
    render_pass.set_bind_group(0, bind_group, &[clip_offset(None)]);
    render_pass.set_vertex_buffer(0, quad_buffer.slice(..));
    render_pass.set_vertex_buffer(1, arena.slice(regions.0));
    render_pass.set_vertex_buffer(2, arena.slice(regions.1));
    render_pass.draw(0..4, 0..1);
}

/// Stages one segment's solid boxes and their parallel draw-order depths.
///
/// The depths are fed as a second per-instance vertex buffer (shader location
/// 9), which keeps `BoxInstance`'s `Pod` layout untouched, and are padded to
/// the instance count with the far plane so a length mismatch can never index
/// out of range on the GPU.
fn stage_solid_box_instances(
    arena: &mut instance_arena::InstanceArena,
    depth_scratch: &mut Vec<f32>,
    instances: &[BoxInstance],
    depths: &[f32],
) -> (instance_arena::Region, instance_arena::Region) {
    if instances.is_empty() {
        return (
            instance_arena::Region::default(),
            instance_arena::Region::default(),
        );
    }
    let instance_region = arena.push_vertex(instances);
    depth_scratch.clear();
    depth_scratch.extend_from_slice(depths);
    depth_scratch.resize(instances.len(), crate::frame::DRAW_DEPTH_CLEAR);
    let depth_region = arena.push_vertex(depth_scratch);
    (instance_region, depth_region)
}

/// Draws every `BoxInstance` staged for this segment using `pipeline`'s
/// alpha-blended state.
///
/// On an incremental frame, the caller's active GPU scissor rect (not this
/// function) is what actually bounds the pixels touched here, so calling this
/// unconditionally on every `should_draw` frame is still proportional to the
/// dirty region's bandwidth, not the full instance list's.
/// The registered `SolidBox` pipeline (RFC-0039).
///
/// The oldest pipeline in the engine, and now an ordinary entry in the
/// registry like every other: the only thing that makes it "core" is that the
/// engine registers it first.
///
/// It draws the opaque half of every solid box: the fragments a box fully
/// covers, which write depth. The partially covered rest, the fringe, is drawn
/// by `DecoratedBoxPipeline::draw`, in paint order against the translucent
/// geometry, from the same staged instances (so the fringe costs no staging).
pub struct SolidBoxPipeline {
    pipeline: wgpu::RenderPipeline,
    fringe: wgpu::RenderPipeline,
}

impl SolidBoxPipeline {
    /// Wraps the built opaque and fringe pipelines for registration.
    #[must_use]
    pub const fn new(pipeline: wgpu::RenderPipeline, fringe: wgpu::RenderPipeline) -> Self {
        Self { pipeline, fringe }
    }
}

impl pipeline::RenderPipeline for SolidBoxPipeline {
    const NAME: &'static str = "solid_box";
    type Instance = BoxInstance;

    fn vertex_layout() -> wgpu::VertexBufferLayout<'static> {
        BoxInstance::layout()
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &pipeline::SegmentDraw<'_>) {
        let range = &cx.ranges.solid;
        if range.is_empty() {
            return;
        }
        draw_solid_box_instances(
            pass,
            cx.arena,
            cx.staged.solid,
            &self.pipeline,
            cx.viewport_bind_group,
            cx.quad_buffer,
            range.len(),
            sub_slice(cx.clips.solid, range),
            cx.clip_ctx,
        );
    }

    fn draw_batch(&self, pass: &mut wgpu::RenderPass<'_>, cx: &pipeline::BatchDraw<'_>) {
        if cx.instances.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, cx.viewport_bind_group, &[clip_offset(None)]);
        pass.set_vertex_buffer(0, cx.quad_buffer.slice(..));
        pass.set_vertex_buffer(1, cx.arena.slice(cx.instances));
        // This pipeline reads its draw-order depth from a parallel buffer
        // rather than from the instance record, which is why every batch is
        // staged with one: a native view emitting solid boxes gets the same
        // depth handling the interpreter's own boxes get, without having to
        // know that is how this pipeline works.
        pass.set_vertex_buffer(2, cx.arena.slice(cx.depths));
        pass.draw(0..4, 0..cx.count);
        // A batch is one primitive run with nothing interleaved, so its fringe
        // follows it at once.
        pass.set_pipeline(&self.fringe);
        pass.draw(0..4, 0..cx.count);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_solid_box_instances(
    render_pass: &mut wgpu::RenderPass<'_>,
    arena: &instance_arena::InstanceArena,
    regions: (instance_arena::Region, instance_arena::Region),
    pipeline: &wgpu::RenderPipeline,
    bind_group: &wgpu::BindGroup,
    quad_buffer: &wgpu::Buffer,
    count: usize,
    clip_slice: &[Option<u16>],
    ctx: ClipCtx<'_>,
) {
    if regions.0.is_empty() {
        return;
    }
    render_pass.set_pipeline(pipeline);
    render_pass.set_bind_group(0, bind_group, &[clip_offset(None)]);
    render_pass.set_vertex_buffer(0, quad_buffer.slice(..));
    render_pass.set_vertex_buffer(1, arena.slice(regions.0));
    render_pass.set_vertex_buffer(2, arena.slice(regions.1));
    // Draw in content-clip runs (RFC-0005), each scissored to its viewport.
    for_each_clip_run(render_pass, count, clip_slice, ctx, |p, s, e| {
        p.draw(0..4, s..e);
    });
}

/// The unit quad every instanced pipeline expands, at shader location 0.
///
/// One definition rather than one per call site, because location 0 being the
/// quad's is a fact about the whole encoder: every instance layout in this
/// directory starts counting at 1 for that reason, and the portability check
/// in `tests.rs` measures a pipeline's attribute budget starting here.
fn quad_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRS: &[wgpu::VertexAttribute] = &wgpu::vertex_attr_array![0 => Float32x2];
    wgpu::VertexBufferLayout {
        array_stride: 8, // 2 × f32
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: ATTRS,
    }
}

/// Vertex buffer layout for the `SolidBox` pipeline's parallel draw-order depth
/// buffer (a lone `f32` per instance at shader location 9).
fn solid_depth_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRS: &[wgpu::VertexAttribute] = &wgpu::vertex_attr_array![9 => Float32];
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<f32>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: ATTRS,
    }
}

#[cfg(test)]
mod tests;

/// `encode.submit` lives on `submit`, which is `pub(crate)`, reachable from
/// `Engine` but not from an integration test, so the assertion that production
/// takes it has to live in-crate. Everything else about the encode breakdown is
/// covered by `tests/instrumentation.rs`.
#[cfg(all(test, feature = "telemetry"))]
mod submit_scope_tests;

#[cfg(test)]
mod clear_quad_shader_tests {
    /// The clear quad wipes every pixel it covers or it is not a clear.
    ///
    /// Run through `fs_main`, the quad drops fragments whose distance-field
    /// coverage is zero, and the coverage comes from screen-space derivatives.
    /// On WARP that left a one-pixel diagonal, where the quad's two triangles
    /// meet, of the previous frame's ink standing in a region that had been
    /// redrawn: the picture of a line that changed was not the picture of that
    /// line drawn alone. Lavapipe does not show it, so this reads the shader:
    /// the entry point the clear pipeline runs has no `discard` and takes no
    /// derivative.
    #[test]
    fn the_clear_fragment_stage_cannot_drop_or_smear_a_pixel() {
        let source = include_str!("solid_box.wgsl");
        let entry = super::CLEAR_FRAGMENT_ENTRY;
        assert_ne!(
            entry, "fs_main",
            "the clear pipeline runs the drawing stage"
        );
        let start = source
            .find(&format!("fn {entry}("))
            .unwrap_or_else(|| panic!("solid_box.wgsl has no `{entry}`"));
        let body = &source[start..];
        let body = &body[..body.find("\n}").map_or(body.len(), |i| i + 2)];
        for banned in ["discard", "dpdx", "dpdy", "fwidth", "smoothstep"] {
            assert!(!body.contains(banned), "`{entry}` uses `{banned}`:\n{body}");
        }
    }
}
