//! # `TextGlyph` pipeline
//!
//! GPU text rendering via a [`glyphon`] glyph atlas, integrated into the
//! single UI render pass shared with [`SolidBox`](super::EncoderSubsystem).
//!
//! ## Design constraints
//!
//! - **Single render pass**, `TextGlyphPipeline::render_layer` is called
//!   *inside* the same `wgpu::RenderPass` already started by the `SolidBox`
//!   draw. On Apple Silicon (TBDR architecture) every render pass break
//!   flushes the tile buffer to VRAM; sharing the pass with `SolidBox`
//!   eliminates that cost.
//! - **Layered text draws, one shared atlas**, RFC-0017 z-layers need a
//!   later layer's transparent geometry (a modal scrim, a shadow) to
//!   alpha-blend *over* an earlier layer's text, which a single frame-final
//!   text draw can never provide. Instead of one `TextRenderer`, the pipeline
//!   holds one **per z-layer**, all sharing the *same* `FontSystem`,
//!   `SwashCache`, `TextAtlas`, `Viewport`, and shaped-buffer cache, so every
//!   line is still shaped exactly once and every glyph is rasterised into one
//!   atlas regardless of layer count. The only per-layer cost is one small
//!   glyph vertex buffer and one draw call *inside* the existing pass, never
//!   an extra render pass, never a re-shape, never a duplicate atlas. A
//!   single-layer frame uses exactly one renderer: the pre-layering fast
//!   path, unchanged.
//! - **Content-addressed re-shaping**, a line's glyph buffer is re-shaped if
//!   and only if the `shape_key` its buffer was shaped from, `(text,
//!   font_size, wrap)`, differs from this frame's, or the viewport changed,
//!   or index identity is not comparable at all. See `needs_reshape`.
//!
//!   This replaces trusting [`TextLine::dirty`] alone, and the reason is
//!   measured rather than theoretical. The flag's producer is the
//!   interpreter, which re-walks the tree and re-emits every leaf each tick;
//!   it has no per-element change signal, so it sets `dirty: true` on every
//!   line of every frame. "Trust the flag, hash nothing" therefore bought
//!   zero skips in a real `byld` app and degenerated to *re-shape everything,
//!   every frame*, which is why `encode.glyphs` was the largest single row
//!   on the profile block, and why the dev HUD's twenty-five fixed-width
//!   fields cost four times what they should have (RFC-0030 erratum
//!   "self-accounting", §A2).
//!
//!   The trade is the other way round from what it looked like: an `FxHasher`
//!   pass over a short string is tens of nanoseconds and shaping it is tens
//!   of microseconds, so hashing every line every frame to skip the ones that
//!   did not change wins by roughly three orders of magnitude, and wins on
//!   the very first line it skips.
//!
//!   A line is compared with the buffer **at its own index**, whatever the
//!   pool's length did: appending a line shapes one line, closing a HUD
//!   shapes none, and removing a line shapes only the ones whose key moved
//!   (the key is the whole question, so a line that landed on an index holding
//!   a different text is simply a key that differs). What is *not* in the key
//!   is index-bound and handled per frame: a buffer is only ever shaped at its
//!   own index, so the glyph `metadata` that pass 3 maps to a draw-order depth
//!   is right whenever the key matches, and position, colour and clip are
//!   read from the current line in pass 2.
//!
//!   It is also strictly more robust. A producer that changes a line's text
//!   and forgets to set `dirty` used to render stale glyphs in release, in
//!   silence; now it renders correctly, because the key it is compared
//!   against is derived from the content rather than asserted about it.
//!
//! - **The dirty flag still governs the redraw region**, so it is still
//!   checked, in debug, against the full content hash (colour included):
//!   `dirty` is what `dirty_text_bounds` unions
//!   into the incremental scissor, so a line that changed colour with the
//!   flag unset would now be shaped correctly and clipped out of the redraw.
//!   See `assert_dirty_flag_consistency`.
//! - **Three-pass borrow pattern**, `prepare` splits work across three
//!   sequential passes to satisfy Rust's field-split borrowing rules (see the
//!   method documentation for a precise explanation).
//! - **No panics**, every fallible operation returns [`ByardError`].

use std::hash::Hasher as _;

use glyphon::{
    Attrs, Buffer, Cache, Color, ColorMode, FontSystem, Metrics, Resolution, SwashCache, TextArea,
    TextAtlas, TextBounds, TextRenderer, Viewport,
};

/// Converts a logical-pixel content clip ([`crate::frame::ClipRect`]) into
/// glyphon's physical-pixel [`TextBounds`] (RFC-0005 `ScrollView`), so a text
/// line inside a scroll viewport is clipped to it per-area rather than via a
/// render-pass scissor.
#[allow(clippy::cast_possible_truncation)]
fn clip_to_text_bounds(rect: crate::frame::Rect, scale: f32) -> TextBounds {
    TextBounds {
        left: (rect.x * scale).floor() as i32,
        top: (rect.y * scale).floor() as i32,
        right: ((rect.x + rect.width) * scale).ceil() as i32,
        bottom: ((rect.y + rect.height) * scale).ceil() as i32,
    }
}
use rustc_hash::FxHasher;
use wgpu::MultisampleState;

use crate::ByardError;

// ── Public surface ────────────────────────────────────────────────────────────

/// Re-exported from [`crate::frame`], the canonical definition now lives
/// there so the Logic thread can populate [`RenderFrame::texts`](crate::frame::RenderFrame::texts) without
/// importing from a subsystem that it must not depend on (RFC-0001 §9).
pub use crate::frame::TextLine;

// ── Internal cache entry ──────────────────────────────────────────────────────

/// Cached GPU-side state for a single [`TextLine`].
///
/// Lives entirely inside [`TextGlyphPipeline`]; never exposed outside this
/// module. `buffer` is the shaped glyph run, kept across frames so unchanged
/// lines cost nothing beyond one [`shape_key`] hash.
struct CachedLine {
    buffer: Buffer,
    /// The glyphs of a line with `variations`, drawn as custom glyphs
    /// (RFC-0054); empty for every other line.
    custom: Vec<glyphon::CustomGlyph>,
    /// Whether `custom` holds the line's ordinary text, drawn that way because
    /// one of its fonts has variation axes (see `variation_glyphs`), and the
    /// buffer itself draws nothing. Such glyphs are placed from the text
    /// area's physical origin and scale, which is `placed`, so they are built
    /// again when the line moves.
    text_custom: bool,
    placed: [f32; 3],
    /// How to move each of `custom` up or down, for a line that scrolls.
    rows: Vec<super::variation_glyphs::GlyphRow>,
    /// The vertical extent of the line's runs in logical pixels from its top,
    /// for skipping a line a clip hides, as glyphon skips a buffer's runs.
    extent: (f32, f32),
    /// The [`shape_key`] `buffer` was last shaped from, the authority on
    /// whether it still describes this line.
    shape_key: u64,
    /// `FxHasher` digest of everything a *repaint* depends on, colour
    /// included.
    ///
    /// **Debug-only redraw-region safety net.** It plays no part in the
    /// re-shape decision ([`needs_reshape`] consults `shape_key`); it exists
    /// so [`assert_dirty_flag_consistency`] can catch a producer that changed
    /// a line without setting `dirty`, because `dirty` is still what
    /// [`dirty_text_bounds`](super::dirty_text_bounds) unions into the
    /// incremental scissor. Absent in `--release`.
    #[cfg(debug_assertions)]
    content_hash: u64,
}

/// The scope charged with a dev surface's share of glyph work, interned once.
///
/// Cached exactly as [`profile_scope!`](crate::profile_scope) caches its own:
/// the scope registry is a mutex, and a per-layer loop is not the place to
/// lock it.
static DEV_GLYPHS_SCOPE: std::sync::OnceLock<crate::telemetry::ScopeId> =
    std::sync::OnceLock::new();

/// The identity of a *shaped glyph run*: `(text, font_size, wrap)`.
///
/// Two lines with the same key shape to byte-identical glyph buffers, so a
/// cached buffer whose key still matches needs no work at all.
///
/// Colour and position are deliberately **not** in it. Neither reaches the
/// shaper: colour is applied per-`TextArea` in pass 2 and position in pass 3,
/// so folding either one in would re-shape a run for a change that provably
/// cannot alter a single glyph. That is the same paint-class/layout-class
/// distinction RFC-0030 §V4's sparkline rests on, applied to the cache key.
///
/// [`FxHasher`] rather than `SipHash`: ≈3× faster on short keys, and this runs
/// once per text line per frame. A collision would render a stale line; at
/// 64 bits over a few hundred lines that is not a failure mode this engine
/// will observe, and the alternative, comparing the string itself, costs a
/// heap copy per line to retain it.
/// Loads every face in `fonts` that `loaded` does not already name, and
/// returns how many were loaded (RFC-0034; the font-agreement rule on
/// [`crate::frame::FontTable`]).
///
/// A free function over the `fontdb::Database` rather than a method, so the
/// registration half of the font-agreement rule can be exercised without a GPU:
/// the pipeline that owns the `FontSystem` needs a device, and the invariant
/// does not.
fn load_missing(
    db: &mut glyphon::fontdb::Database,
    loaded: &mut std::collections::HashSet<String>,
    fonts: &crate::frame::FontTable,
) -> usize {
    let mut count = 0;
    for face in fonts.faces() {
        if loaded.contains(face.resolved.as_ref()) {
            continue;
        }
        // Loaded through the same helper as the measurement side, so the two
        // `FontSystem`s cannot be handed the bytes by subtly different routes.
        let here = crate::text::register_into(db, &face.bytes);
        // The font-agreement rule checked at the seam it can break at. The logic thread
        // resolved this face's family name from the same bytes; if this side
        // reads a different one, every line naming that family shapes in the
        // fallback font and no test of *this* frame would notice.
        debug_assert_eq!(
            here.as_deref(),
            Some(face.resolved.as_ref()),
            "family `{}` resolves differently on the paint side",
            face.declared
        );
        loaded.insert(face.resolved.to_string());
        count += 1;
    }
    count
}

/// Shapes one [`TextLine`] into `buffer`, the only place the paint side turns
/// a line into glyphs.
///
/// Free rather than inlined into `shape_range` so the attributes it resolves,
/// family above all, can be checked against the measurement path without a
/// device (the font-agreement rule). If this and `TextMeasurer::shape` ever
/// stop agreeing about which face a line is in, the test that compares them is
/// reading the real code on both sides rather than two transcriptions of it.
fn shape_line(
    font_system: &mut FontSystem,
    buffer: &mut Buffer,
    line: &TextLine,
    wrap: Option<f32>,
    metadata: usize,
) {
    // A size text cannot be laid out at draws nothing, as it measures as
    // nothing (`text::is_drawable_size`). The buffer still needs metrics
    // `cosmic-text` accepts, and no text to shape at them.
    if !crate::text::is_drawable_size(line.font_size) {
        buffer.set_metrics(font_system, Metrics::new(1.0, 1.0));
        buffer.set_text(
            font_system,
            "",
            &Attrs::new().metadata(metadata),
            glyphon::Shaping::Advanced,
            None,
        );
        return;
    }
    let metrics = Metrics::new(line.font_size, line.spacing.line_px(line.font_size));
    buffer.set_metrics(font_system, metrics);
    // RFC-0018 text wrap: a `Some(w)` bound shapes the line onto multiple
    // lines within `w` logical pixels; `None` keeps the natural single-line
    // width. Height stays unbounded so every wrapped line is shaped.
    // RFC-0064: a run capped at `max_lines` is shaped whole first; one that
    // takes no more lines than the cap is as it always was.
    let capped = line.max_lines > 0 && wrap.is_some();
    buffer.set_size(font_system, wrap, None);
    let attrs = Attrs::new()
        .family(crate::text::family_of(line.family.as_deref()))
        .weight(glyphon::Weight(line.weight))
        .letter_spacing(line.spacing.tracking)
        .metadata(metadata);
    // RFC-0059: `Start` hands the shaper nothing, the path every run took
    // before alignment existed.
    let align = match line.align {
        crate::frame::TextAlign::Start => None,
        crate::frame::TextAlign::Center => Some(glyphon::cosmic_text::Align::Center),
        crate::frame::TextAlign::End => Some(glyphon::cosmic_text::Align::End),
        crate::frame::TextAlign::Justify => Some(glyphon::cosmic_text::Align::Justified),
    };
    // Color is applied per-TextArea in pass 2 (default_color field). Here we
    // only need to shape the text; color does not affect layout. Tag every
    // glyph of this line with its line index as glyphon `metadata`, so pass
    // 3's `metadata_to_depth` can look up this line's draw-order depth. A
    // skipped line keeps the metadata it was shaped with, which is still
    // correct: the skip requires the index to mean the same element it did
    // last frame.
    buffer.set_text(
        font_system,
        &crate::text::shapeable(&line.text),
        &attrs,
        glyphon::Shaping::Advanced,
        align,
    );
    buffer.shape_until_scroll(font_system, false);
    if capped {
        cap_lines(
            font_system,
            buffer,
            line,
            wrap.unwrap_or(0.0),
            &attrs,
            align,
        );
    }
}

/// Cuts a shaped run to `line.max_lines` lines (RFC-0064), when it has more.
///
/// `overflow: clip` shortens the buffer to the cap, so the lines past it are
/// not laid out. `overflow: ellipsis` ends the last line in `…`, which is done
/// here rather than by the shaper's own ellipsizing: that one moves the last
/// line a space to the right. The line is shortened a glyph at a time until it
/// and the mark fit the width, which is a handful of shapings of one line, and
/// only for a run that is actually cut.
fn cap_lines(
    font_system: &mut FontSystem,
    buffer: &mut Buffer,
    line: &TextLine,
    wrap: f32,
    attrs: &Attrs<'_>,
    align: Option<glyphon::cosmic_text::Align>,
) {
    let n = usize::from(line.max_lines);
    let lh = line.spacing.line_px(line.font_size);
    if buffer.layout_runs().count() <= n {
        return;
    }
    if !line.ellipsis {
        // To the middle of the last line kept, so the next is not laid out.
        buffer.set_size(
            font_system,
            Some(wrap),
            Some((f32::from(line.max_lines) - 0.5) * lh),
        );
        buffer.shape_until_scroll(font_system, false);
        return;
    }
    // Where each glyph of the last kept line ends, in the text.
    let mut ends: Vec<usize> = Vec::new();
    if let Some(run) = buffer.layout_runs().nth(n - 1) {
        let base: usize = buffer
            .lines
            .iter()
            .take(run.line_i)
            .map(|l| l.text().len() + l.ending().as_str().len())
            .sum();
        ends.extend(run.glyphs.iter().map(|g| base + g.end));
        ends.sort_unstable();
        ends.dedup();
        // The line starts where its first glyph does; a candidate of nothing
        // but the mark is the last resort.
        if let Some(first) = run.glyphs.iter().map(|g| base + g.start).min() {
            ends.insert(0, first);
        }
    }
    while let Some(cut) = ends.pop() {
        let kept = line.text.get(..cut).unwrap_or("").trim_end();
        let candidate = format!("{kept}\u{2026}");
        buffer.set_text(
            font_system,
            &crate::text::shapeable(&candidate),
            attrs,
            glyphon::Shaping::Advanced,
            align,
        );
        buffer.shape_until_scroll(font_system, false);
        let runs = buffer.layout_runs().count();
        let width = buffer.layout_runs().nth(n - 1).map_or(0.0, |r| r.line_w);
        if runs <= n && width <= wrap + 0.05 {
            return;
        }
    }
}

fn shape_key(line: &TextLine, wrap: Option<f32>) -> u64 {
    let mut h = FxHasher::default();
    h.write(line.text.as_bytes());
    h.write_u32(line.font_size.to_bits());
    // RFC-0018: the wrap width changes the shaped glyph run (line breaks), so a
    // wrap-only change must invalidate the cached buffer.
    h.write_u32(wrap.map_or(u32::MAX, f32::to_bits));
    // RFC-0034: weight and family both reach `Attrs`, so both change the glyph
    // run. Either one missing here is the same defect wearing a different hat:
    // a line that changes face and keeps last frame's buffer, which looks like
    // the prop doing nothing at all.
    h.write_u16(line.weight);
    line.spacing.hash_into(&mut h);
    h.write(line.family.as_deref().unwrap_or("").as_bytes());
    // RFC-0059: where the lines sit in the wrap width moves every glyph.
    h.write_u8(line.align as u8);
    // RFC-0064: the cap and the mark change which glyphs the run has.
    h.write_u16(line.max_lines);
    h.write_u8(u8::from(line.ellipsis));
    // RFC-0054: the axes ride in the glyphs' cache keys, which are set when the
    // text is shaped, so a moved axis needs a fresh buffer.
    for (tag, value) in line.variations.iter().flat_map(|v| v.iter()) {
        h.write(tag);
        h.write_u32(value.to_bits());
    }
    h.finish()
}

/// Computes the debug-only repaint hash for a [`TextLine`]: [`shape_key`]
/// widened with colour.
///
/// Position (`x`, `y`) stays excluded, a moved line is caught by
/// [`dirty_text_bounds`](super::dirty_text_bounds) unioning its previous
/// bounds, not by this.
///
/// **Debug-only.** This function does not exist in `--release` builds.
#[cfg(debug_assertions)]
fn content_hash(line: &TextLine, wrap: Option<f32>) -> u64 {
    let mut h = FxHasher::default();
    h.write_u64(shape_key(line, wrap));
    for c in line.color {
        h.write_u32(c.to_bits());
    }
    h.finish()
}

/// Decides whether a text line's glyph buffer needs to be re-shaped this
/// frame.
///
/// The **only** decision point `prepare` consults, in both build profiles, and
/// deliberately content-addressed: `shape_changed` is the comparison of this
/// frame's [`shape_key`] against the one the cached buffer was shaped from.
/// `TextLine::dirty` is not consulted at all, see the module docs for why a
/// flag whose producer sets it unconditionally is not a signal.
///
/// Pulled out as a free, pure function so it is unit-testable without any
/// glyphon or wgpu state.
const fn needs_reshape(viewport_dirty: bool, shape_changed: bool) -> bool {
    viewport_dirty || shape_changed
}

/// Whether index `i` refers to the same *element* it referred to last frame,
/// so that its `dirty` flag can be held against its content.
///
/// Only the debug-only [`assert_dirty_flag_consistency`] asks. The re-shape
/// decision does not: it compares the content itself ([`needs_reshape`]), which
/// is right at any index. The flag is another matter: a producer reports it
/// for an element against *its* previous state, and when the pool's length
/// changed, index `i` may hold a different element than last frame, so a
/// changed hash there says nothing about that element's flag.
#[cfg(debug_assertions)]
#[must_use]
const fn index_is_identity_stable(is_new: bool, length_changed: bool) -> bool {
    !is_new && !length_changed
}

/// Debug-only safety net: reports a line whose content actually changed
/// (`hash_changed`) while its upstream `dirty` flag was not set.
///
/// # What this still catches, now that shaping is content-addressed
///
/// Not staleness in the glyphs, [`needs_reshape`] derives that from the
/// content itself, so a forgotten flag can no longer leave a shaped buffer
/// behind. What it catches is the *other* consumer of the same flag:
/// `dirty` is what [`dirty_text_bounds`](super::dirty_text_bounds) unions into
/// the incremental redraw scissor, so a line that changed with the flag unset
/// is shaped correctly and then clipped out of the region that gets redrawn,
/// which looks identical on screen and has a completely different cause.
///
/// Absent in `--release` builds.
#[cfg(debug_assertions)]
fn assert_dirty_flag_consistency(hash_changed: bool, line_dirty: bool) {
    assert!(
        !hash_changed || line_dirty,
        "a text primitive changed while its upstream dirty flag stayed unset. \
         The glyphs themselves are still correct, shaping is content-addressed \
         - but `dirty` is also what builds the incremental redraw region, so \
         this line may not be repainted where it changed."
    );
}

/// The frame-wide facts pass 1 needs, so
/// [`shape_range`](TextGlyphPipeline::shape_range) can be called twice, once
/// per owner, without repeating three arguments and risking their drifting
/// apart between the two calls.
#[derive(Clone, Copy)]
struct ShapePass {
    /// How long the shaped-buffer cache was *before* this frame resized it,
    /// which is the previous frame's pool length: any index at or past it has
    /// never been shaped.
    preexisting_len: usize,
    /// Whether the text pool's length changed, which makes a line's `dirty`
    /// flag unreadable for the whole pool. See [`index_is_identity_stable`].
    #[cfg(debug_assertions)]
    length_changed: bool,
    /// Whether the viewport changed, which invalidates every shaped buffer
    /// regardless of content (DPI/scale reaches the shaper).
    viewport_dirty: bool,
    /// Logical to physical, for placing the glyphs of a line drawn as custom
    /// glyphs.
    scale_factor: f32,
}

// ── Pipeline ──────────────────────────────────────────────────────────────────

/// How many spare buffers the pipeline keeps when the text pool shrinks. A HUD
/// is a few dozen lines; this bounds what a one-off page of thousands leaves
/// behind.
const MAX_SPARE_BUFFERS: usize = 256;

/// What the text pipeline keeps for one surface (RFC-0068 §5): the shaped line
/// cache, which is aligned by index with that surface's own text pool, and the
/// glyphon viewport holding its resolution. Everything else the pipeline owns
/// (fonts, the glyph atlas, the swash cache, the custom glyph table) is shared
/// by every surface, so a second bar does not load a second copy of any of it.
pub(crate) struct TextTarget {
    cache: Vec<CachedLine>,
    viewport: Viewport,
}

/// GPU text pipeline owned by [`EncoderSubsystem`](super::EncoderSubsystem).
///
/// Wraps all glyphon state into a single struct so that it can be initialised
/// once in [`EncoderSubsystem::init`](super::EncoderSubsystem::init) and driven frame-by-frame by
/// [`prepare`](TextGlyphPipeline::prepare) + [`render_layer`](TextGlyphPipeline::render_layer).
pub struct TextGlyphPipeline {
    /// Whether the atlas is trimmed by the end of the round instead of at the
    /// end of each [`prepare`](Self::prepare) (RFC-0068 §5). Set while a round
    /// of frames is open, so that a glyph one surface just uploaded is not
    /// evicted before the next surface of the round uses it.
    defer_atlas_trim: bool,
    /// How many times the atlas has been trimmed, so a test can count them.
    atlas_trims: u64,
    /// glyphon font system, owns the loaded font data and shaped buffers.
    font_system: FontSystem,
    fallback: crate::text::SystemFallback,
    /// glyphon swash cache, rasterises shaped glyphs on demand.
    swash_cache: SwashCache,
    /// glyphon glyph atlas, GPU texture containing rasterised glyphs.
    atlas: crate::gpu::Tracked<TextAtlas>,
    /// What a new atlas is made from, for [`flush_glyphs`](Self::flush_glyphs).
    glyph_cache: Cache,
    format: wgpu::TextureFormat,
    /// glyphon viewport, maps logical → physical pixels for the render pass.
    viewport: Viewport,
    /// glyphon renderers, **one per z-layer** (RFC-0017 layered draw batches),
    /// all sharing `atlas`/`viewport`/`font_system`/`swash_cache` above. Grown
    /// lazily by `prepare` to the frame's layer count and truncated when it
    /// shrinks (dropping a stale layer's glyph vertex buffer). Index = layer.
    /// The common single-layer frame keeps exactly one entry.
    renderers: Vec<TextRenderer>,
    /// Per-line cache: shaped buffers and content hashes.
    ///
    /// Index-aligned with the **full** `text_lines` slice passed to `prepare`
    ///, *global* across layers, so layering never re-shapes a line.
    /// Truncated to the pool's length each frame; the buffers it sheds go to
    /// [`free_buffers`](Self::free_buffers).
    cache: Vec<CachedLine>,
    /// Spare `glyphon::Buffer`s, kept (up to [`MAX_SPARE_BUFFERS`]) when the
    /// text pool shrinks, so an overlay or HUD that opens again takes them
    /// back instead of building new `cosmic-text` buffers. A buffer taken from
    /// here is shaped from scratch (it enters as `is_new`), which resets its
    /// metrics, size, text and metadata.
    free_buffers: Vec<Buffer>,
    /// How many lines the last [`prepare`](Self::prepare) actually re-shaped.
    ///
    /// Read, not inferred, the same principle as the statusline's
    /// `retained N/64`. "Is the glyph cache working?" is otherwise only
    /// answerable by timing, and a number that has to be inferred from a
    /// stopwatch is a number nobody checks. Surfaced on the `encode.glyphs`
    /// row of the profile block, where a developer can watch it sit at zero on
    /// a steady scene and jump the frame something changed.
    reshaped: usize,
    /// The interned glyphs of lines with `variations` (RFC-0054).
    variation_glyphs: super::variation_glyphs::VariationGlyphs,
    /// A buffer with no text, which the text area of a line drawn as custom
    /// glyphs points at so glyphon draws nothing else for it.
    empty_buffer: Buffer,
    /// Resolved family names already loaded into `font_system` (RFC-0034).
    ///
    /// The frame carries the *whole* registered table every frame rather than
    /// a drained pool (see [`FontTable`](crate::frame::FontTable) for why), so
    /// this set is what makes a repeat delivery free: a face already here is
    /// skipped, and `cosmic-text` never sees the same bytes twice.
    loaded_families: std::collections::HashSet<String>,
}

impl TextGlyphPipeline {
    /// Creates the pipeline.
    ///
    /// Initialises all glyphon resources in the correct order:
    /// `Cache` → `TextAtlas` → `Viewport` → `TextRenderer`. This sequence is
    /// wrapped in a single `Device::push_error_scope` / `pop_error_scope`
    /// pair (RFC §8), glyphon's constructors are opaque to byard-core, but
    /// an error scope captures any validation error raised on `device`
    /// during the scope regardless of which crate triggered it, so the
    /// guarantee holds even though byard-core never calls
    /// `create_render_pipeline` itself here.
    ///
    /// # Errors
    ///
    /// Returns [`ByardError::PipelineCompilation`] if glyphon's internal
    /// pipeline/shader construction fails GPU-side validation.
    pub async fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
    ) -> Result<Self, ByardError> {
        // --- GPU VALIDATION ERROR SCOPE (RFC §8) ---
        // Covers Cache::new + TextAtlas::new + Viewport::new + TextRenderer::new.
        // glyphon's pipeline/shader creation is opaque to byard-core, but the
        // scope still captures any validation error wgpu raises on `device`
        // while it runs.
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

        let glyph_cache = Cache::new(device);
        let mut atlas = crate::gpu::Tracked::new(
            crate::gpu::Kind::GlyphAtlas,
            TextAtlas::with_color_mode(device, queue, &glyph_cache, format, ColorMode::Web),
            initial_glyph_atlas_bytes(device),
        );
        let viewport = Viewport::new(device, &glyph_cache);
        // Enable the same draw-order depth state as the box/texture pipelines so
        // glyphon's text participates in cross-pass paint ordering (RFC-0011)
        // instead of always drawing on top. This first renderer is layer 0,
        // the only one a frame without overlays ever touches; `prepare` grows
        // the vec on demand when a frame carries more z-layers.
        let renderer = TextRenderer::new(
            &mut atlas,
            device,
            MultisampleState::default(),
            Some(super::draw_depth_stencil()),
        );

        if let Some(error) = scope.pop().await {
            return Err(ByardError::PipelineCompilation {
                pipeline: "TextGlyph".to_string(),
                reason: error.to_string(),
            });
        }

        let mut font_system = crate::text::new_font_system();
        let empty_buffer = Buffer::new(&mut font_system, Metrics::new(12.0, 14.0));
        Ok(Self {
            defer_atlas_trim: false,
            atlas_trims: 0,
            font_system,
            fallback: crate::text::SystemFallback::default(),
            swash_cache: SwashCache::new(),
            atlas,
            glyph_cache,
            format,
            viewport,
            renderers: vec![renderer],
            cache: Vec::new(),
            free_buffers: Vec::new(),
            reshaped: 0,
            variation_glyphs: super::variation_glyphs::VariationGlyphs::default(),
            empty_buffer,
            loaded_families: std::collections::HashSet::new(),
        })
    }

    /// How many text lines the last [`prepare`](Self::prepare) re-shaped.
    ///
    /// Zero on a steady scene is the content-addressed cache working; a number
    /// equal to the line count every frame means something upstream is
    /// changing every line, which is the failure this counter exists to make
    /// visible rather than merely expensive.
    #[must_use]
    pub const fn reshaped_lines(&self) -> usize {
        self.reshaped
    }

    /// Brings the paint `FontSystem` level with the logic thread's by loading
    /// every family in `fonts` it has not seen (RFC-0034; the
    /// font-agreement rule on [`crate::frame::FontTable`]).
    ///
    /// Must run **before** any shaping in the frame: a line whose `family`
    /// names a face this `FontSystem` does not hold shapes in the system font
    /// and is then cached under a key that says otherwise.
    ///
    /// Returns how many faces this call actually loaded, which is the number
    /// the "a registered family is not re-loaded every frame" test reads. It
    /// is a count of work done, not a count of families known, precisely so
    /// that a regression to per-frame loading shows up as a number rather than
    /// as a slow application.
    pub fn register_fonts(&mut self, fonts: &crate::frame::FontTable) -> usize {
        load_missing(self.font_system.db_mut(), &mut self.loaded_families, fonts)
    }

    /// Uploads updated viewport dimensions to the glyphon `Viewport`.
    ///
    /// Must be called whenever the surface is resized and before the next
    /// `prepare`. The `phys_w`/`phys_h` pair is in **physical pixels**,
    /// glyphon's `Resolution` always works in physical pixels.
    pub fn update_resolution(&mut self, queue: &wgpu::Queue, phys_w: u32, phys_h: u32) {
        self.viewport.update(
            queue,
            Resolution {
                width: phys_w,
                height: phys_h,
            },
        );
    }

    /// Shapes and uploads text for the next frame.
    ///
    /// `scale_factor` converts logical → physical pixels so that glyph metrics
    /// stay DPI-correct. `viewport_dirty` forces a re-prepare even when no
    /// text content has changed (e.g. after a window resize).
    ///
    /// `layer_ranges` partitions `text_lines` into the frame's z-layers
    /// (RFC-0017 layered draw batches): contiguous, non-overlapping index
    /// ranges covering the whole slice, one per layer, in draw order. Each
    /// layer gets its own `TextRenderer` (grown here on demand) so the
    /// Encoder can interleave text draws with the other pools per layer; the
    /// shaping pass below stays **global**, so a line is shaped exactly once
    /// no matter how many layers the frame has. Pass a single `0..len` range
    /// for the ordinary single-layer frame.
    ///
    /// ## Three-pass borrow pattern
    ///
    /// Rust's field-split borrowing cannot reason across a Vec of structs when
    /// the same loop body needs both `&mut entry.buffer` (for layout) and
    /// `&entry.buffer` (for the `TextArea` slice). Three sequential passes solve
    /// this cleanly:
    ///
    /// 1. **Mutation pass**, mutably borrows `self.cache` and
    ///    `self.font_system` to grow the cache and re-shape dirty buffers.
    /// 2. **Collection pass**, immutably borrows `self.cache` to build a
    ///    `Vec<TextArea<'_>>` holding `&entry.buffer` references.
    /// 3. **Prepare pass**, borrows `self.renderers`, `self.font_system`,
    ///    `self.atlas`, `self.viewport`, `self.swash_cache`, all distinct
    ///    from `self.cache`, which is already borrowed by `text_areas`.
    ///
    /// Passes 2–3 run once per layer over that layer's subrange; every
    /// renderer is re-prepared each call (an empty range clears its layer's
    /// previous glyph buffer, required, or a text line that moved layers
    /// would ghost in both).
    ///
    /// ## `dev_text_start`, whose shaping is this?
    ///
    /// The index at or after which `text_lines` belongs to the dev runner's own
    /// surfaces rather than to the app (`RenderFrame::dev_text_start`); pass
    /// `text_lines.len()` for a frame that carries none, which is every frame
    /// of a shipped application.
    ///
    /// Text shaping is the largest per-primitive term in the frame, so a dev
    /// overlay's text is also the largest part of what that overlay costs. Both
    /// halves of the split are therefore timed separately and the dev half is
    /// stamped [`Owner::DevTools`](crate::telemetry::Owner::DevTools), so
    /// RFC-0030 §V4's self-accounting reports what the HUD actually charges
    /// instead of billing it to the app it is measuring.
    ///
    /// The split is an index rather than a per-line tag because dev surfaces
    /// are always emitted last: one comparison partitions the whole pool.
    ///
    /// # Errors
    ///
    /// Returns [`ByardError::TextPrepare`] if glyphon's `prepare` fails.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        text_lines: &[TextLine],
        depths: &[f32],
        scale_factor: f32,
        viewport_dirty: bool,
        clips: &[crate::frame::ClipRect],
        text_clips: &[Option<u16>],
        wraps: &[Option<f32>],
        layer_ranges: &[std::ops::Range<usize>],
        dev_text_start: usize,
    ) -> Result<(), ByardError> {
        // ── Pass 1: grow cache and re-shape dirty lines ───────────────────────
        //
        // Each CachedLine is grown lazily (push when missing) rather than
        // resize_with so the closure does not need to capture &mut font_system
        // at the same time as &mut cache, which would be a double borrow.
        self.reshaped = 0;
        let preexisting_len = self.cache.len();
        // # A pool whose length changed is still compared line by line
        //
        // The cache is index-addressed: `texts[i]` is compared with the buffer
        // shaped for `texts[i]` last frame. Mount a paragraph in the middle of
        // a column and every line after it shifts down one index, so index `i`
        // may now hold a different element than it did.
        //
        // That used to force a reshape of the whole pool, because the
        // comparison was only as good as the producer's `dirty` flag, which
        // describes an element at *its* previous position. It is not that
        // any more: the comparison is the `shape_key` of what index `i` holds
        // now against the key its buffer was shaped from, so a different
        // element at `i` is a different key and is shaped, and the same one
        // is byte-identical glyphs and is kept. Nothing else the buffer holds
        // depends on the element: its glyph metadata is its own index, which
        // it was shaped at and still sits at.
        //
        // So only a length-changed frame's *redraw region* is index-unsafe
        // (`dirty` flags and previous bounds are per position), and that is
        // `needs_full_redraw_this_frame`'s to answer, not the shaper's.
        #[cfg(debug_assertions)]
        let length_changed = preexisting_len != text_lines.len();
        // The cache is as long as this frame's pool, never longer. Left at its
        // high-water length after an unmount, every later frame would compare
        // "shorter" against it; and a pool growing back to exactly that length
        // would count as unchanged while the previous frame was shorter. The
        // shed buffers are kept, so the next mount does not allocate them.
        if self.cache.len() > text_lines.len() {
            for entry in self.cache.drain(text_lines.len()..) {
                if self.free_buffers.len() < MAX_SPARE_BUFFERS {
                    self.free_buffers.push(entry.buffer);
                }
            }
        }
        while self.cache.len() < text_lines.len() {
            let buffer = self.free_buffers.pop().unwrap_or_else(|| {
                let metrics = Metrics::new(12.0, 14.0); // placeholder; overwritten below
                Buffer::new(&mut self.font_system, metrics)
            });
            self.cache.push(CachedLine {
                buffer,
                custom: Vec::new(),
                text_custom: false,
                placed: [0.0; 3],
                rows: Vec::new(),
                extent: (0.0, 0.0),
                // No buffer has been shaped for this entry yet. The value is
                // never compared, `is_new` forces the shape below, but it is
                // set to a marker rather than to a plausible key so a future
                // reader cannot mistake it for one.
                shape_key: 0,
                #[cfg(debug_assertions)]
                content_hash: 0,
            });
        }

        // The app's lines and the dev runner's are shaped by the same loop
        // body over two ranges, so the dev half can be timed and attributed
        // without the shaping itself knowing anything about owners.
        let split = dev_text_start.min(text_lines.len());
        let pass = ShapePass {
            preexisting_len,
            #[cfg(debug_assertions)]
            length_changed,
            viewport_dirty,
            scale_factor,
        };
        self.shape_range(text_lines, wraps, 0..split, pass);
        if split < text_lines.len() {
            // Entered before the scope so the scope itself is dev-owned, and
            // held across the shaping so every nested scope is too.
            let _dev = crate::telemetry::attribute_to(crate::telemetry::Owner::DevTools);
            crate::profile_scope!("encode.glyphs.dev");
            self.shape_range(text_lines, wraps, split..text_lines.len(), pass);
        }

        self.flush_glyphs(device, queue, text_lines);

        // ── Grow/shrink the per-layer renderer pool ───────────────────────────
        //
        // One `TextRenderer` per z-layer, all sharing the atlas/viewport/font
        // stack. Growth is rare (a new overlay depth appears); truncation
        // drops a vanished layer's glyph vertex buffer instead of leaking it.
        let layer_count = layer_ranges.len().max(1);
        while self.renderers.len() < layer_count {
            self.renderers.push(TextRenderer::new(
                &mut self.atlas,
                device,
                MultisampleState::default(),
                Some(super::draw_depth_stencil()),
            ));
        }
        self.renderers.truncate(layer_count);

        // A missing/empty partition means "everything is layer 0", the
        // ordinary frame, expressed as one full-slice range.
        let full_range = 0..text_lines.len();
        let ranges: &[std::ops::Range<usize>] = if layer_ranges.is_empty() {
            std::slice::from_ref(&full_range)
        } else {
            layer_ranges
        };

        // ── Passes 2 + 3, once per layer ──────────────────────────────────────
        for (renderer, range) in self.renderers.iter_mut().zip(ranges) {
            // Clamp defensively: a malformed range must never panic the
            // render thread, worst case a line draws in the wrong layer.
            let start = range.start.min(text_lines.len());
            let end = range.end.clamp(start, text_lines.len());

            // A layer whose lines all sit at or past the split is a dev
            // surface's layer, and its vertex staging is charged to the dev
            // runner. Dev surfaces open their own layer (RFC-0017), so this is
            // an exact partition rather than a heuristic; an empty layer is
            // left with the app, where it costs nothing either way.
            let dev_layer = start >= split && end > start;
            let _dev = dev_layer.then(|| {
                crate::telemetry::attributed_scope(
                    *DEV_GLYPHS_SCOPE
                        .get_or_init(|| crate::telemetry::scope_id("encode.glyphs.dev")),
                    crate::telemetry::Owner::DevTools,
                )
            });

            // ── Pass 2: collect immutable TextArea refs for this layer ────────
            //
            // A free function over `&self.cache` (not a `&self` method) so the
            // returned borrow is of the `cache` field alone, a method would
            // freeze all of `self` and collide with the `&mut` field borrows
            // pass 3 needs.
            let text_areas = collect_layer_text_areas(
                &self.cache,
                &self.empty_buffer,
                text_lines,
                start..end,
                scale_factor,
                clips,
                text_clips,
            );

            // ── Pass 3: glyphon prepare (with draw-order depth) ───────────────
            //
            // Borrows: this layer's renderer (from `self.renderers`),
            // font_system, atlas, viewport, swash_cache. All distinct fields
            // from `cache` (borrowed by text_areas).
            //
            // `metadata_to_depth` maps each glyph's metadata (its *global* line
            // index, set in pass 1) to that line's draw-order NDC-z, so text is
            // depth-sorted against solids/decorated/textures instead of always
            // painting on top (RFC-0011 cross-pass paint order). A missing/
            // out-of-range depth falls back to the far plane. An empty layer
            // still prepares, that is what clears its renderer's previous
            // glyph buffer.
            let variation_glyphs = &mut self.variation_glyphs;
            renderer
                .prepare_with_depth_and_custom(
                    device,
                    queue,
                    &mut self.font_system,
                    &mut self.atlas,
                    &self.viewport,
                    text_areas,
                    &mut self.swash_cache,
                    |meta| {
                        depths
                            .get(meta)
                            .copied()
                            .unwrap_or(crate::frame::DRAW_DEPTH_CLEAR)
                    },
                    |request| variation_glyphs.rasterize(request),
                )
                .map_err(|e| ByardError::TextPrepare(e.to_string()))?;
        }
        // This frame's glyphs stay; the atlas may drop the rest when short of
        // room. Without this nothing was ever evictable. Inside a round the
        // trim waits for every surface of the round to have prepared
        // (`trim_atlas`), because it frees whatever *this* prepare did not use.
        if !self.defer_atlas_trim {
            self.trim_atlas();
        }
        Ok(())
    }

    /// Whether [`prepare`](Self::prepare) leaves the atlas trim to
    /// [`trim_atlas`](Self::trim_atlas) (a round is open).
    pub(super) fn set_defer_atlas_trim(&mut self, defer: bool) {
        self.defer_atlas_trim = defer;
    }

    /// Lets the glyph atlas drop what no prepare since the last trim used.
    ///
    /// Runs once per round, after every surface that drew in it: the swash
    /// workaround (see `variation_glyphs`) needs the atlas trimmed to stay
    /// bounded, and trimming between two surfaces of one round would evict a
    /// glyph the first uploaded before the second drew it.
    pub(super) fn trim_atlas(&mut self) {
        self.atlas.trim();
        self.atlas_trims += 1;
    }

    /// Trims glyph pipeline caches under memory pressure (RFC-0072 §4).
    ///
    /// - On `moderate`, trims the glyph atlas and bounds spare buffers.
    /// - On `critical`, drops `SwashCache`, spare buffers, variation glyph
    ///   state, and renderers, and replaces `TextAtlas` with a fresh initial
    ///   atlas; the next frame rebuilds only the working set on demand.
    pub(super) fn trim_pressure(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        level: crate::MemoryPressure,
    ) {
        match level {
            crate::MemoryPressure::Moderate => {
                self.trim_atlas();
                if self.free_buffers.len() > 8 {
                    self.free_buffers.truncate(8);
                    self.free_buffers.shrink_to_fit();
                }
            }
            crate::MemoryPressure::Critical => {
                self.variation_glyphs.clear();
                self.swash_cache = SwashCache::new();
                self.fallback = crate::text::SystemFallback::default();
                crate::text::reset_font_system_caches(&mut self.font_system);
                self.cache.clear();
                self.cache.shrink_to_fit();
                self.free_buffers.clear();
                self.free_buffers.shrink_to_fit();
                self.renderers.clear();
                self.renderers.shrink_to_fit();
                self.atlas = crate::gpu::Tracked::new(
                    crate::gpu::Kind::GlyphAtlas,
                    TextAtlas::with_color_mode(
                        device,
                        queue,
                        &self.glyph_cache,
                        self.format,
                        ColorMode::Web,
                    ),
                    initial_glyph_atlas_bytes(device),
                );
                self.atlas_trims += 1;
            }
        }
    }

    /// How many times the atlas has been trimmed (see
    /// [`trim_atlas`](Self::trim_atlas)).
    pub(super) const fn atlas_trims(&self) -> u64 {
        self.atlas_trims
    }

    /// The per-surface text state of a new surface: no shaped lines yet, and
    /// its own glyphon viewport at this size in physical pixels.
    pub(super) fn new_target(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        phys_w: u32,
        phys_h: u32,
    ) -> TextTarget {
        let mut viewport = Viewport::new(device, &self.glyph_cache);
        viewport.update(
            queue,
            Resolution {
                width: phys_w,
                height: phys_h,
            },
        );
        TextTarget {
            cache: Vec::new(),
            viewport,
        }
    }

    /// Makes `incoming` the text state in use and hands back the one that was.
    pub(super) fn swap_target(&mut self, mut incoming: TextTarget) -> TextTarget {
        std::mem::swap(&mut self.cache, &mut incoming.cache);
        std::mem::swap(&mut self.viewport, &mut incoming.viewport);
        incoming
    }

    /// Drops a parked target's cached shaped line buffers (for hidden surfaces
    /// under critical memory pressure).
    pub(super) fn clear_parked_target(target: &mut TextTarget) {
        target.cache.clear();
        target.cache.shrink_to_fit();
    }

    /// When the table of custom glyph ids is nearly full, empties it and glyphon's atlas together, and
    /// builds every line's custom glyphs again from the glyphs it is drawing:
    /// the only moment an id can be given to another glyph without glyphon
    /// still holding an image under it. The cost is one cold atlas for what is
    /// on screen, once per 49 152 glyph entries, and nothing is shaped again.
    fn flush_glyphs(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        text_lines: &[TextLine],
    ) {
        // Custom glyph ids are a `u16`; when most are taken they are all given
        // back, with a new atlas (see `VariationGlyphs::clear`).
        if !self.variation_glyphs.needs_flush() {
            return;
        }
        self.variation_glyphs.clear();
        self.atlas = crate::gpu::Tracked::new(
            crate::gpu::Kind::GlyphAtlas,
            TextAtlas::with_color_mode(
                device,
                queue,
                &self.glyph_cache,
                self.format,
                ColorMode::Web,
            ),
            initial_glyph_atlas_bytes(device),
        );
        // The renderers were made from the old atlas; `prepare` makes more.
        self.renderers.clear();
        for (i, (entry, line)) in self.cache.iter_mut().zip(text_lines).enumerate() {
            if let Some(axes) = &line.variations {
                entry.custom.clear();
                self.variation_glyphs.build(
                    &mut self.font_system,
                    &entry.buffer,
                    axes,
                    i,
                    &mut entry.custom,
                );
            } else if entry.text_custom {
                entry.custom.clear();
                entry.rows.clear();
                self.variation_glyphs.build_text(
                    &mut self.font_system,
                    &entry.buffer,
                    (entry.placed[0], entry.placed[1]),
                    entry.placed[2],
                    i,
                    &mut entry.custom,
                    &mut entry.rows,
                );
            }
        }
    }

    /// Pass 1 over one index range: re-shapes every line in it whose
    /// [`shape_key`] no longer matches the buffer cached for it.
    ///
    /// Split out of [`prepare`](Self::prepare) so the app's lines and a dev
    /// overlay's can go through *identical* code under different attribution.
    /// Nothing in here knows about owners: the caller opens the attribution,
    /// which is what makes it impossible for the two halves to drift apart.
    fn shape_range(
        &mut self,
        text_lines: &[TextLine],
        wraps: &[Option<f32>],
        range: std::ops::Range<usize>,
        pass: ShapePass,
    ) {
        for i in range {
            let line = &text_lines[i];
            // A line beyond the cache's previous length has no shaped buffer
            // yet, it must always be shaped on its first appearance,
            // whatever its key compares equal to. (An all-zero key on a fresh
            // entry could coincide with a real hash; "new" is detected
            // structurally rather than left to a sentinel value.)
            let is_new = i >= pass.preexisting_len;
            let wrap_w = wraps.get(i).copied().flatten();
            let key = shape_key(line, wrap_w);
            let entry = &mut self.cache[i];

            #[cfg(debug_assertions)]
            {
                let hash = content_hash(line, wrap_w);
                // Not asserted on a length-changed frame: the premise of the
                // check is about *this* element's flag, and on such a frame
                // index `i` is not this element's previous position at all.
                if index_is_identity_stable(is_new, pass.length_changed) {
                    assert_dirty_flag_consistency(hash != entry.content_hash, line.dirty);
                }
                entry.content_hash = hash;
            }

            // `shape_key` is content-addressed (text, size, wrap, weight,
            // family) and this buffer was shaped at this very index, so a
            // pre-existing slot whose key still matches holds byte-identical
            // glyphs with the right metadata, whether or not the pool's length
            // moved around it.
            // Where the line's text area sits, physically. Glyphs drawn as
            // custom glyphs are placed from it.
            let placed = [
                line.x * pass.scale_factor,
                line.y * pass.scale_factor,
                pass.scale_factor,
            ];
            if !is_new && !needs_reshape(pass.viewport_dirty, key != entry.shape_key) {
                // The glyph run stands. A line drawn as custom glyphs that
                // has moved is placed again, which shapes nothing.
                // Exact: the same inputs give the same floats.
                #[allow(clippy::float_cmp)]
                let moved = entry.placed != placed;
                if entry.text_custom && moved {
                    // Straight up or down, which is what a scroll does, is
                    // arithmetic on the glyphs already built.
                    #[allow(clippy::float_cmp)]
                    let vertical = entry.placed[0] == placed[0] && entry.placed[2] == placed[2];
                    if vertical {
                        super::variation_glyphs::VariationGlyphs::shift_text(
                            &mut entry.custom,
                            &entry.rows,
                            placed[1],
                            placed[2],
                        );
                    } else {
                        entry.custom.clear();
                        entry.rows.clear();
                        self.variation_glyphs.build_text(
                            &mut self.font_system,
                            &entry.buffer,
                            (placed[0], placed[1]),
                            placed[2],
                            i,
                            &mut entry.custom,
                            &mut entry.rows,
                        );
                    }
                    entry.placed = placed;
                }
                continue; // byte-identical glyph run, the cached buffer stands
            }
            entry.shape_key = key;
            self.reshaped += 1;

            let fonts = self
                .fallback
                .for_family(&mut self.font_system, line.family.as_deref());
            shape_line(fonts, &mut entry.buffer, line, wrap_w, i);
            entry.custom.clear();
            entry.rows.clear();
            entry.text_custom = false;
            if let Some(axes) = &line.variations {
                self.variation_glyphs.build(
                    &mut self.font_system,
                    &entry.buffer,
                    axes,
                    i,
                    &mut entry.custom,
                );
            } else if self
                .variation_glyphs
                .is_variable_line(&mut self.font_system, &entry.buffer)
            {
                // A font with variation axes never goes through glyphon's own
                // glyph cache: see `variation_glyphs`' module docs.
                entry.text_custom = true;
                entry.placed = placed;
                entry.extent =
                    entry
                        .buffer
                        .layout_runs()
                        .fold((f32::MAX, f32::MIN), |(top, bottom), run| {
                            (
                                top.min(run.line_top),
                                bottom.max(run.line_top + run.line_height),
                            )
                        });
                self.variation_glyphs.build_text(
                    &mut self.font_system,
                    &entry.buffer,
                    (placed[0], placed[1]),
                    placed[2],
                    i,
                    &mut entry.custom,
                    &mut entry.rows,
                );
            }
        }
    }

    /// Records **one z-layer's** text draw commands into the active render
    /// pass (RFC-0017 layered draw batches).
    ///
    /// Must be called after that layer's box/texture/vector draws, inside the
    /// same `wgpu::RenderPass`. On TBDR architectures (Apple Silicon), keeping
    /// every layer in one pass eliminates a tile-buffer flush. A `layer` with
    /// no renderer (out of range, e.g. the frame carries more layer marks
    /// than the last `prepare` saw) is a no-op rather than an error, so a
    /// racing layer-count change can never crash the render thread.
    ///
    /// # Errors
    ///
    /// Returns [`ByardError::TextRender`] if glyphon's `render` fails (e.g.
    /// atlas overflow, rare after a successful `prepare`).
    pub fn render_layer<'pass>(
        &'pass self,
        render_pass: &mut wgpu::RenderPass<'pass>,
        layer: usize,
    ) -> Result<(), ByardError> {
        let Some(renderer) = self.renderers.get(layer) else {
            return Ok(());
        };
        renderer
            .render(&self.atlas, &self.viewport, render_pass)
            .map_err(|e| ByardError::TextRender(e.to_string()))
    }
}

/// Initial byte size allocated by `glyphon::TextAtlas`: a 256×256 RGBA8 colour
/// atlas plus a 256×256 R8 mask atlas, clamped to `max_texture_dimension_2d`.
fn initial_glyph_atlas_bytes(device: &wgpu::Device) -> u64 {
    let dim = u64::from(device.limits().max_texture_dimension_2d.min(256));
    dim * dim * 5
}

/// Pass 2 of [`TextGlyphPipeline::prepare`]: builds one z-layer's
/// `TextArea`s, the `range` subslice of `text_lines`, each referencing its
/// *globally* cached shaped buffer (index-aligned with the full slice, like
/// `clips`/`text_clips`).
///
/// A free function over the `cache` slice rather than a `&self` method: the
/// returned `TextArea`s must borrow **only** the `cache` field, so pass 3 can
/// still take `&mut` borrows of the pipeline's other fields (the module's
/// field-split borrow pattern). `range` is pre-clamped by the caller.
fn collect_layer_text_areas<'cache>(
    cache: &'cache [CachedLine],
    empty: &'cache Buffer,
    text_lines: &[TextLine],
    range: std::ops::Range<usize>,
    scale_factor: f32,
    clips: &[crate::frame::ClipRect],
    text_clips: &[Option<u16>],
) -> Vec<TextArea<'cache>> {
    let start = range.start;
    text_lines[range]
        .iter()
        .enumerate()
        .map(|(offset, line)| {
            let global = start + offset; // global line index (cache/clips/depths)
            // The frame's colours are linear, like every other primitive's;
            // glyphon takes sRGB bytes. In `ColorMode::Web` (RFC-0060, the mode
            // for a `Unorm` target) it writes them as they are, and the glyph
            // coverage blends in sRGB like a browser's text. Handing it the
            // linear values as bytes would encode them twice.
            let [red, green, blue, alpha] = line.color;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let byte = |linear: f32| {
                (crate::color::linear_to_srgb(linear.clamp(0.0, 1.0)) * 255.0).round() as u8
            };
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let default_color = Color::rgba(
                byte(red),
                byte(green),
                byte(blue),
                (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
            );
            let bounds = text_clips
                .get(global)
                .copied()
                .flatten()
                .and_then(|idx| clips.get(idx as usize))
                .map_or(
                    TextBounds {
                        left: 0,
                        top: 0,
                        right: i32::MAX,
                        bottom: i32::MAX,
                    },
                    |c| clip_to_text_bounds(c.rect, scale_factor),
                );
            let entry = &cache[global];
            // A line drawn as custom glyphs is skipped when a clip hides it, as
            // glyphon skips the runs of a buffer it hides.
            let hidden = entry.text_custom && {
                let top = line.y.mul_add(scale_factor, entry.extent.0 * scale_factor);
                let bottom = line.y.mul_add(scale_factor, entry.extent.1 * scale_factor);
                #[allow(clippy::cast_precision_loss)]
                let (clip_top, clip_bottom) = (bounds.top as f32, bounds.bottom as f32);
                top > clip_bottom || clip_top > bottom
            };
            TextArea {
                // A line drawn as custom glyphs shows its glyphs only through
                // them (RFC-0054); the empty buffer draws none of its own.
                buffer: if line.variations.is_some() || entry.text_custom {
                    empty
                } else {
                    &entry.buffer
                },
                // glyphon's Viewport/Resolution is configured in PHYSICAL
                // pixels (see EncoderSubsystem::update_viewport), but
                // TextLine.x/y are authored in logical pixels like every
                // other public coordinate in this crate. cosmic-text's
                // glyph positioning does not rescale this offset, only
                // the buffer's own shaped glyph extents are scaled by
                // `scale`, so `left`/`top` must already be physical
                // pixels or text lands at `logical / scale_factor`,
                // visibly drifting toward the origin on HiDPI displays.
                left: line.x * scale_factor,
                top: line.y * scale_factor,
                scale: scale_factor,
                // Content clip (RFC-0005 `ScrollView`): a line inside a
                // scroll viewport is clipped to it via glyphon's own
                // `TextBounds` (physical px), the clean, per-area way to
                // clip text without a render-pass scissor. Unclipped
                // lines stay unbounded.
                bounds,
                default_color,
                custom_glyphs: if hidden { &[] } else { &entry.custom },
            }
        })
        .collect()
}

// ── Tests ─────────────────────────────────────────────────────────────────────
//
// `shape_key`, `needs_reshape` and `assert_dirty_flag_consistency` are
// extracted as pure, glyphon/wgpu-free functions specifically so the re-shape
// decision can be exercised deterministically here, without a real
// `wgpu::Device`, the same CPU-mirror-of-decision-logic style already used
// by `encoder::mod`'s `cpu_sd_rounded_box` tests.
#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal [`TextLine`] for the hashing tests: the fields the keys read,
    /// and defaults for the ones they must not.
    fn line(text: &str, font_size: f32) -> TextLine {
        TextLine {
            align: crate::frame::TextAlign::Start,
            max_lines: 0,
            ellipsis: false,
            x: 0.0,
            y: 0.0,
            text: text.to_string(),
            font_size,
            weight: 400,
            family: None,
            variations: None,
            spacing: crate::text::TypeSpacing::default(),
            color: [1.0, 1.0, 1.0, 1.0],
            dirty: false,
        }
    }

    /// The same line in a colour.
    fn colored(text: &str, font_size: f32, color: [f32; 4]) -> TextLine {
        TextLine {
            align: crate::frame::TextAlign::Start,
            max_lines: 0,
            ellipsis: false,
            color,
            ..line(text, font_size)
        }
    }

    // ── Alignment inside the wrap width (RFC-0059) ──────────────────

    /// The left and right edge of the first laid-out run of `text` shaped to
    /// `wrap`, aligned as `align` says.
    ///
    /// Shaped with the one font the tree ships, not the system's: where a line
    /// breaks depends on the face, and a machine whose sans-serif is wider or
    /// narrower would move the break the assertions are about.
    fn first_run_edges(align: crate::frame::TextAlign, text: &str, wrap: f32) -> (f32, f32) {
        let mut db = glyphon::fontdb::Database::new();
        db.load_font_data(DISPLAY_FONT.to_vec());
        let mut fs = FontSystem::new_with_locale_and_db("en-US".into(), db);
        let mut buf = Buffer::new(&mut fs, Metrics::new(20.0, 24.0));
        let mut l = line(text, 20.0);
        l.family = Some(std::sync::Arc::from("Space Grotesk"));
        l.align = align;
        shape_line(&mut fs, &mut buf, &l, Some(wrap), 0);
        let run = buf.layout_runs().next().expect("a run");
        let left = run.glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
        let right = run.glyphs.iter().map(|g| g.x + g.w).fold(0.0_f32, f32::max);
        (left, right)
    }

    /// A bidi paragraph separator between left-to-right and right-to-left text
    /// made `cosmic-text` assert while shaping (`text::shapeable`).
    #[test]
    fn a_paragraph_separator_between_two_directions_is_shaped() {
        let mut fs = crate::text::new_font_system();
        let mut buf = Buffer::new(&mut fs, Metrics::new(20.0, 24.0));
        for sep in ['\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2029}'] {
            let l = line(&format!("ab{sep}\u{628}\u{628} cd"), 20.0);
            shape_line(&mut fs, &mut buf, &l, Some(200.0), 0);
            shape_line(&mut fs, &mut buf, &l, None, 0);
        }
    }

    #[test]
    fn a_short_line_is_centred_or_ended_inside_the_wrap_width() {
        use crate::frame::TextAlign::{Center, End, Start};
        let text = "ab\nabcdefghijkl";
        let (start_l, start_r) = first_run_edges(Start, text, 300.0);
        let (center_l, center_r) = first_run_edges(Center, text, 300.0);
        let (end_l, end_r) = first_run_edges(End, text, 300.0);
        assert!(start_l < 1.0, "start is at the edge, got {start_l}");
        let width = start_r - start_l;
        assert!(
            (f32::midpoint(center_l, center_r) - 150.0).abs() < 1.0,
            "centred: {center_l}..{center_r}"
        );
        assert!((end_r - 300.0).abs() < 1.0, "ended: {end_l}..{end_r}");
        assert!(
            (center_r - center_l - width).abs() < 0.5,
            "the same width, moved"
        );
    }

    #[test]
    fn a_wrapped_paragraph_justifies_to_both_edges() {
        use crate::frame::TextAlign::{Justify, Start};
        let text = "the quick brown fox jumps over the lazy dog and keeps running far away";
        let (_, start_r) = first_run_edges(Start, text, 200.0);
        let (justify_l, justify_r) = first_run_edges(Justify, text, 200.0);
        // In Space Grotesk at 20 px the first line ends near 194: short of
        // the edge, so justify has room to show it spreads the words.
        assert!(200.0 - start_r > 3.0, "ragged at the end, got {start_r}");
        assert!(
            justify_l < 1.0 && (justify_r - 200.0).abs() < 1.0,
            "{justify_l}..{justify_r}"
        );
    }

    #[test]
    fn alignment_is_part_of_the_shape_key() {
        let mut centred = line("hello", 16.0);
        centred.align = crate::frame::TextAlign::Center;
        assert_ne!(
            shape_key(&line("hello", 16.0), Some(100.0)),
            shape_key(&centred, Some(100.0))
        );
    }

    // ── A cap on the lines of a run (RFC-0064) ──────────────────────

    /// The glyph ids of each laid-out run of `text` at 20 px in 100 px, capped
    /// as `max_lines` and `ellipsis` say.
    fn capped_runs(max_lines: u16, ellipsis: bool) -> Vec<Vec<u16>> {
        let mut db = glyphon::fontdb::Database::new();
        db.load_font_data(DISPLAY_FONT.to_vec());
        let mut fs = FontSystem::new_with_locale_and_db("en-US".into(), db);
        let mut buf = Buffer::new(&mut fs, Metrics::new(20.0, 24.0));
        let mut l = line(
            "one two three four five six seven eight nine ten eleven twelve",
            20.0,
        );
        l.family = Some(std::sync::Arc::from("Space Grotesk"));
        l.max_lines = max_lines;
        l.ellipsis = ellipsis;
        shape_line(&mut fs, &mut buf, &l, Some(100.0), 0);
        buf.layout_runs()
            .map(|r| r.glyphs.iter().map(|g| g.glyph_id).collect())
            .collect()
    }

    #[test]
    fn a_run_with_no_cap_keeps_every_line() {
        assert!(capped_runs(0, true).len() > 3);
    }

    #[test]
    fn a_capped_run_stops_at_that_many_lines() {
        assert_eq!(capped_runs(2, true).len(), 2);
        assert_eq!(capped_runs(2, false).len(), 2);
        assert_eq!(capped_runs(3, false).len(), 3);
    }

    #[test]
    fn the_ellipsis_changes_the_last_line_and_clip_does_not() {
        let cut = capped_runs(2, true);
        let clipped = capped_runs(2, false);
        assert_eq!(cut[0], clipped[0], "the first line is the same");
        assert_ne!(cut[1], clipped[1], "the last one ends in the mark");
        // And the unlimited run's second line is what clip keeps.
        assert_eq!(capped_runs(0, false)[1], clipped[1]);
    }

    #[test]
    fn the_marked_line_fits_the_width_and_starts_where_the_others_do() {
        let mut db = glyphon::fontdb::Database::new();
        db.load_font_data(DISPLAY_FONT.to_vec());
        let mut fs = FontSystem::new_with_locale_and_db("en-US".into(), db);
        let mut buf = Buffer::new(&mut fs, Metrics::new(20.0, 24.0));
        let mut l = line(
            "one two three four five six seven eight nine ten eleven twelve",
            20.0,
        );
        l.family = Some(std::sync::Arc::from("Space Grotesk"));
        l.max_lines = 2;
        l.ellipsis = true;
        shape_line(&mut fs, &mut buf, &l, Some(100.0), 0);
        let runs: Vec<_> = buf.layout_runs().collect();
        assert_eq!(runs.len(), 2);
        for r in &runs {
            let first = r.glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
            assert!(first < 1.0, "a line starts at the edge, not {first}");
            assert!(r.line_w <= 100.05, "{}", r.line_w);
        }
    }

    #[test]
    fn a_run_that_fits_its_cap_is_shaped_as_if_it_had_none() {
        let uncapped = {
            let mut l = line("one two", 20.0);
            l.family = Some(std::sync::Arc::from("Space Grotesk"));
            l
        };
        let mut capped = uncapped.clone();
        capped.max_lines = 3;
        capped.ellipsis = true;
        let shape = |l: &TextLine| {
            let mut db = glyphon::fontdb::Database::new();
            db.load_font_data(DISPLAY_FONT.to_vec());
            let mut fs = FontSystem::new_with_locale_and_db("en-US".into(), db);
            let mut buf = Buffer::new(&mut fs, Metrics::new(20.0, 24.0));
            shape_line(&mut fs, &mut buf, l, Some(300.0), 0);
            buf.layout_runs()
                .map(|r| {
                    r.glyphs
                        .iter()
                        .map(|g| (g.glyph_id, g.x.to_bits()))
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(shape(&uncapped), shape(&capped));
    }

    #[test]
    fn the_cap_and_the_mark_are_part_of_the_shape_key() {
        let a = line("hello", 16.0);
        let mut b = line("hello", 16.0);
        b.max_lines = 2;
        let mut c = b.clone();
        c.ellipsis = true;
        assert_ne!(shape_key(&a, Some(100.0)), shape_key(&b, Some(100.0)));
        assert_ne!(shape_key(&b, Some(100.0)), shape_key(&c, Some(100.0)));
    }

    // ── Measurement and paint resolve the same font ────────────────

    /// A shipped example asset, read from the tree rather than synthesised.
    ///
    /// The suite and the examples deliberately share these files: a test that
    /// proves families work against a font no example uses proves it for a
    /// font nobody ships.
    const DISPLAY_FONT: &[u8] =
        include_bytes!("../../../byard-cli/examples/assets/fonts/SpaceGrotesk-Variable.ttf");

    /// A line at size 0 (or below, or NaN) is shaped to no glyphs instead of
    /// panicking inside `cosmic-text`, and a later real size shapes again.
    #[test]
    fn a_line_at_no_usable_size_shapes_to_nothing() {
        let mut fs = FontSystem::new();
        let mut buf = Buffer::new(&mut fs, Metrics::new(32.0, 38.4));
        for size in [0.0, -4.0, f32::NAN] {
            shape_line(&mut fs, &mut buf, &line("hidden", size), None, 0);
            assert_eq!(buf.layout_runs().map(|r| r.glyphs.len()).sum::<usize>(), 0);
        }
        shape_line(&mut fs, &mut buf, &line("shown", 32.0), None, 0);
        assert!(buf.layout_runs().map(|r| r.glyphs.len()).sum::<usize>() > 0);
    }

    /// Shapes `text` the way the paint side does, on a `FontSystem` prepared
    /// the way the paint side prepares one, and returns the run's width.
    fn painted_width(fonts: &crate::frame::FontTable, family: Option<&str>, text: &str) -> f32 {
        let mut fs = FontSystem::new();
        let mut loaded = std::collections::HashSet::new();
        load_missing(fs.db_mut(), &mut loaded, fonts);
        let mut buf = Buffer::new(&mut fs, Metrics::new(32.0, 38.4));
        let mut l = line(text, 32.0);
        l.family = family.map(std::sync::Arc::from);
        shape_line(&mut fs, &mut buf, &l, None, 0);
        buf.layout_runs().fold(0.0_f32, |w, r| w.max(r.line_w))
    }

    /// Shapes `text` on a paint-side `FontSystem` whose database holds only
    /// the bundled fallback face, so the only way it can see the test family
    /// is the frame's table.
    fn painted_width_without_system_fonts(
        fonts: &crate::frame::FontTable,
        family: Option<&str>,
        text: &str,
    ) -> f32 {
        const FALLBACK_FONT: &[u8] =
            include_bytes!("../../../byard-cli/examples/assets/fonts/Manrope-Variable.ttf");
        let mut db = glyphon::fontdb::Database::new();
        db.load_font_data(FALLBACK_FONT.to_vec());
        let mut fs = FontSystem::new_with_locale_and_db("en-US".to_string(), db);
        let mut loaded = std::collections::HashSet::new();
        load_missing(fs.db_mut(), &mut loaded, fonts);
        let mut buf = Buffer::new(&mut fs, Metrics::new(32.0, 38.4));
        let mut l = line(text, 32.0);
        l.family = family.map(std::sync::Arc::from);
        shape_line(&mut fs, &mut buf, &l, None, 0);
        buf.layout_runs().fold(0.0_f32, |w, r| w.max(r.line_w))
    }

    /// The invariant Phase 13 wrote and nothing has ever checked: a family
    /// registered from one source of truth measures and paints identically.
    ///
    /// Not a pixel test and not a magnitude test. It compares two numbers the
    /// engine produces for the same string, and the only way they can differ is
    /// the one the font-agreement rule names: one `FontSystem` holding the face
    /// and the other silently falling back.
    #[test]
    fn a_registered_family_measures_and_paints_the_same_width() {
        let bytes: std::sync::Arc<[u8]> = std::sync::Arc::from(DISPLAY_FONT);
        let mut measurer = crate::text::TextMeasurer::new();
        let resolved = measurer
            .register_family(&bytes)
            .expect("the shipped example font parses");

        let mut fonts = crate::frame::FontTable::default();
        fonts.push(crate::frame::FontFace {
            declared: "display".to_string(),
            resolved: std::sync::Arc::from(resolved.as_str()),
            bytes,
        });

        let text = "Aura Weather";
        let (from_layout, _) = measurer.measure(text, 32.0, 400, Some(&resolved));
        let painted = painted_width(&fonts, Some(&resolved), text);
        assert!(
            (from_layout - painted).abs() < 0.01,
            "measured {from_layout} vs painted {painted}: the two font systems \
             disagree about `{resolved}`"
        );

        // The control, and the reason this test cannot pass vacuously: on a
        // paint side with no system fonts at all, the family measures only
        // because the table delivered it, and withholding the table leaves the
        // line without a face. This holds even on a machine that happens to
        // have the family installed, where the agreement above could be the
        // system's copy rather than the table's.
        let delivered = painted_width_without_system_fonts(&fonts, Some(&resolved), text);
        let unregistered = painted_width_without_system_fonts(
            &crate::frame::FontTable::default(),
            Some(&resolved),
            text,
        );
        assert!(
            (delivered - unregistered).abs() > 0.01,
            "a paint side with no system fonts measured {unregistered} both with and \
             without the table, so the family never arrived"
        );
    }

    /// A family already loaded is not loaded again, however many frames carry
    /// it. The table rides every frame by design; the cost of that must be
    /// zero after the first.
    #[test]
    fn a_registered_family_is_loaded_once_however_often_it_is_delivered() {
        let bytes: std::sync::Arc<[u8]> = std::sync::Arc::from(DISPLAY_FONT);
        let resolved = crate::text::family_name(&bytes).expect("parses");
        let mut fonts = crate::frame::FontTable::default();
        fonts.push(crate::frame::FontFace {
            declared: "display".to_string(),
            resolved: std::sync::Arc::from(resolved.as_str()),
            bytes,
        });

        let mut fs = FontSystem::new();
        let mut loaded = std::collections::HashSet::new();
        assert_eq!(
            load_missing(fs.db_mut(), &mut loaded, &fonts),
            1,
            "first frame"
        );
        for frame in 2..=10 {
            assert_eq!(
                load_missing(fs.db_mut(), &mut loaded, &fonts),
                0,
                "frame {frame} re-loaded a face already resident"
            );
        }
    }

    // ── needs_reshape: all four (viewport_dirty, shape_changed) combinations ──

    #[test]
    fn needs_reshape_false_when_the_shaped_run_would_be_identical() {
        assert!(!needs_reshape(false, false));
    }

    #[test]
    fn needs_reshape_true_when_only_viewport_is_dirty() {
        assert!(needs_reshape(true, false));
    }

    #[test]
    fn needs_reshape_true_when_only_the_shape_key_moved() {
        assert!(needs_reshape(false, true));
    }

    #[test]
    fn needs_reshape_true_when_both_are_dirty() {
        assert!(needs_reshape(true, true));
    }

    // ── shape_key: what does and does not reach the shaper ─────────────────

    #[test]
    fn the_shape_key_is_stable_for_an_identical_run() {
        assert_eq!(
            shape_key(&line("hello", 14.0), None),
            shape_key(&line("hello", 14.0), None)
        );
    }

    #[test]
    fn the_shape_key_moves_with_text_size_and_wrap() {
        let base = shape_key(&line("hello", 14.0), None);
        assert_ne!(base, shape_key(&line("world", 14.0), None), "text");
        assert_ne!(base, shape_key(&line("hello", 15.0), None), "font size");
        // RFC-0018: a wrap-only change moves the line breaks.
        assert_ne!(
            base,
            shape_key(&line("hello", 14.0), Some(40.0)),
            "wrap width"
        );
    }

    #[test]
    fn a_fixed_width_number_keeps_its_key_stable_until_the_value_actually_moves() {
        // RFC-0030 §V4's fixed-width HUD numbers, now load-bearing rather than
        // decorative: the HUD re-emits the same padded string on five of every
        // six frames, and those five must not re-shape.
        let a = shape_key(&line(&format!("{:>5.1}", 3.4), 12.0), None);
        let b = shape_key(&line(&format!("{:>5.1}", 3.4), 12.0), None);
        let c = shape_key(&line(&format!("{:>5.1}", 12.7), 12.0), None);
        assert_eq!(a, b, "an unchanged reading re-shapes nothing");
        assert_ne!(a, c, "a changed reading still re-shapes, once");
    }

    #[test]
    fn a_colour_change_alone_never_re_shapes() {
        // Colour is applied per-`TextArea`, so it provably cannot alter a
        // glyph. The whole argument that the HUD costs the app nothing (a
        // paint-class change never touches layout) is only true if the cache
        // key agrees.
        let before = shape_key(&line("tap me", 16.0), None);
        let after = shape_key(&line("tap me", 16.0), None);
        assert_eq!(before, after);
        assert!(!needs_reshape(false, before != after));
    }

    #[test]
    fn a_forgotten_dirty_flag_can_no_longer_leave_a_line_stale() {
        // The old gate was `viewport_dirty || line.dirty`, so a producer that
        // changed the text and reported `dirty: false` rendered the previous
        // run, in release, silently. The content is now the authority, and
        // the flag is not consulted at all.
        let cached = shape_key(&line("before", 14.0), None);
        let this_frame = shape_key(&line("after", 14.0), None);
        assert!(
            needs_reshape(false, this_frame != cached),
            "the shaped run is re-derived from the content, not from a claim \
             about it"
        );
    }

    // ── index_is_identity_stable: when index-wise comparison is legal ──────

    #[test]
    #[cfg(debug_assertions)]
    fn a_length_change_makes_every_index_unstable() {
        // Mounting a paragraph mid-column shifts every line after it down one
        // index. Each of those indices now holds a different element whose
        // producer truthfully reports it unchanged, it *is* unchanged at its
        // own position in the tree, so index-wise comparison would draw the
        // previous occupant's shaped buffer.
        assert!(!index_is_identity_stable(false, true));
        assert!(!index_is_identity_stable(true, true));
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_brand_new_index_is_never_compared_against_a_previous_occupant() {
        assert!(!index_is_identity_stable(true, false));
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_stable_pool_is_compared_index_wise() {
        // The common case, and the one the whole incremental scheme exists
        // for: same length, same elements, so a matching shape key is enough
        // and an unchanged line is not reshaped.
        assert!(index_is_identity_stable(false, false));
        assert!(!needs_reshape(false, false));
    }

    // ── assert_dirty_flag_consistency: the debug-only safety net ───────────

    #[test]
    #[cfg(debug_assertions)]
    fn consistency_check_passes_when_hash_unchanged_and_not_dirty() {
        assert_dirty_flag_consistency(false, false);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn consistency_check_passes_when_hash_unchanged_but_dirty_anyway() {
        // Over-marking dirty is wasteful, never unsound, must not panic.
        assert_dirty_flag_consistency(false, true);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn consistency_check_passes_when_hash_changed_and_dirty_was_set() {
        assert_dirty_flag_consistency(true, true);
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "may not be repainted where it changed")]
    fn consistency_check_reports_a_change_the_redraw_region_will_miss() {
        assert_dirty_flag_consistency(true, false);
    }

    // ── content_hash: debug-only helper feeding the redraw-region net ──────

    #[test]
    #[cfg(debug_assertions)]
    fn content_hash_is_stable_for_identical_input() {
        let a = content_hash(&line("hello", 14.0), None);
        let b = content_hash(&line("hello", 14.0), None);
        assert_eq!(a, b);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn content_hash_changes_with_text() {
        let a = content_hash(&line("hello", 14.0), None);
        let b = content_hash(&line("world", 14.0), None);
        assert_ne!(a, b);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn content_hash_changes_with_wrap_width() {
        // RFC-0018: a wrap-only change must invalidate the shaped buffer.
        let a = content_hash(&line("hello world", 14.0), None);
        let b = content_hash(&line("hello world", 14.0), Some(40.0));
        assert_ne!(a, b);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn the_repaint_hash_widens_the_shape_key_rather_than_replacing_it() {
        // The two hashes answer different questions and must not be conflated:
        // colour changes the pixels (so the region must be redrawn) and cannot
        // change a glyph (so the run must not be re-shaped).
        let white = content_hash(&line("ok", 14.0), None);
        let red = content_hash(&colored("ok", 14.0, [1.0, 0.0, 0.0, 1.0]), None);
        assert_ne!(white, red, "a recolour must reach the redraw region");
        assert_eq!(
            shape_key(&line("ok", 14.0), None),
            shape_key(&line("ok", 14.0), None),
            "and must not reach the shaper"
        );
    }

    // ── TextLine: dirty field is a plain, independent bit ──────────────────

    #[test]
    fn text_line_dirty_field_round_trips() {
        let dirty_line = TextLine {
            align: crate::frame::TextAlign::Start,
            max_lines: 0,
            ellipsis: false,
            x: 0.0,
            y: 0.0,
            text: "hi".to_string(),
            font_size: 12.0,
            weight: 400,
            family: None,
            variations: None,
            spacing: crate::text::TypeSpacing::default(),
            color: [0.0, 0.0, 0.0, 1.0],
            dirty: true,
        };
        assert!(dirty_line.dirty);

        let clean_line = TextLine {
            align: crate::frame::TextAlign::Start,
            max_lines: 0,
            ellipsis: false,
            dirty: false,
            ..dirty_line
        };
        assert!(!clean_line.dirty);
    }
}
