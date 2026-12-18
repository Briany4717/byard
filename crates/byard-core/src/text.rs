//! Glyph-accurate text measurement for layout.
//!
//! [`TextMeasurer`] shapes a string with the same `glyphon`/`cosmic-text`
//! engine the renderer uses (`encoder::text_glyph`), so the intrinsic size a
//! `Text`/`Button` reports to Taffy matches what is actually drawn, which is
//! what lets text be aligned and justified correctly within its box (rather
//! than estimated from a character count). The owning `FontSystem` is created
//! once (it loads the system fonts) and reused for every measurement.

use glyphon::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping};
use rustc_hash::{FxHashMap, FxHasher};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// How many shaped measurements a [`TextMeasurer`] keeps.
///
/// A string that changes every frame (a timer, a counter, a download's
/// progress, streamed text, the coordinates of a drag) is a new key every
/// frame, so without a ceiling the cache grows for as long as the app runs and
/// every one of those strings stays alive in it. At the ceiling the half that
/// was used least recently is dropped in one pass, which is rare (once per
/// ~2,000 new strings) and leaves everything a screen is showing in place.
const MAX_MEASURE_CACHE_ENTRIES: usize = 4096;

/// How long a string may be, in bytes, and stay shaped in the scratch buffer
/// after it is measured.
const SCRATCH_RETAINS_UP_TO: usize = 4096;

type Dimensions = (f32, f32);

/// One cached measurement, with the inputs it answers for.
///
/// Everything that changes a shaped size is in here, and the cache is looked up
/// by a 64-bit hash of it: the string, its size and wrap width as bit patterns,
/// its weight, and its family. Leaving a member out is the whole failure mode,
/// because a key that omits one input hands the second caller the first one's
/// answer, silently, for a string that was never measured. The inputs are kept
/// next to the answer, and compared on every hit, so a collision of two
/// different keys in the 64-bit hash costs a re-shaping and never a wrong size.
struct CachedMeasure {
    text: Box<str>,
    font_size_bits: u32,
    wrap_width_bits: u32,
    weight: u16,
    family: Option<Box<str>>,
    measured: (f32, f32),
    /// Word-only layout at zero width, computed from the same shaped glyphs.
    minimum: Option<(f32, f32)>,
    /// [`TextMeasurer::access_clock`] when this was last asked for.
    last_access: u64,
}

impl CachedMeasure {
    /// Whether this entry answers for exactly these inputs.
    #[inline]
    fn matches(&self, key: &MeasureKey<'_>) -> bool {
        self.font_size_bits == key.font_size_bits
            && self.wrap_width_bits == key.wrap_width_bits
            && self.weight == key.weight
            && self.family.as_deref() == key.family
            && &*self.text == key.text
    }
}

/// The inputs of one measurement, borrowed: looking one up builds no `String`
/// and no `Arc`, so a cache hit allocates nothing.
#[derive(Clone, Copy)]
struct MeasureKey<'a> {
    text: &'a str,
    font_size_bits: u32,
    wrap_width_bits: u32,
    weight: u16,
    family: Option<&'a str>,
}

impl<'a> MeasureKey<'a> {
    fn natural(text: &'a str, font_size: f32, weight: u16, family: Option<&'a str>) -> Self {
        Self {
            text,
            font_size_bits: font_size.to_bits(),
            wrap_width_bits: u32::MAX,
            weight,
            family,
        }
    }

    fn hash64(&self) -> u64 {
        let mut hasher = FxHasher::default();
        self.text.hash(&mut hasher);
        self.font_size_bits.hash(&mut hasher);
        self.wrap_width_bits.hash(&mut hasher);
        self.weight.hash(&mut hasher);
        self.family.hash(&mut hasher);
        hasher.finish()
    }
}

/// Measures shaped text sizes, reusing one [`FontSystem`] and one scratch
/// [`Buffer`].
///
/// Shaping a string through `cosmic-text` (`Shaping::Advanced`) is expensive,
/// several hundred microseconds for a short label. Because layout re-measures
/// every `Text`/`Button` on **every** render tick (and most strings are
/// unchanged frame to frame), results are memoised in a
/// `(text, font_size, wrap_width, weight, family)` cache
/// so a steady-state tick re-shapes nothing, and a hit allocates nothing. This
/// is the single biggest factor in per-tick cost on a continuously-redrawing
/// logic thread.
pub struct TextMeasurer {
    font_system: FontSystem,
    fallback: SystemFallback,
    /// The one `cosmic-text` buffer every shaping goes through. A miss used to
    /// build a fresh buffer and drop it; setting its metrics, size and text
    /// again leaves nothing of the last string in it (see
    /// `a_reused_buffer_measures_like_a_fresh_one`).
    scratch: Buffer,
    /// 64-bit hash of the [`MeasureKey`] → its entry. The wrap width is part of
    /// the key because it changes the line breaks and thus the measured size
    /// (RFC-0018); the family is, because two faces set the same string to
    /// different widths and a key without it hands the second caller the first
    /// one's answer (RFC-0034 §Engine side). At most
    /// [`MAX_MEASURE_CACHE_ENTRIES`].
    cache: FxHashMap<u64, CachedMeasure>,
    /// Counts every lookup; an entry remembers the count of its last one, which
    /// is how the half used least recently is told from the rest.
    access_clock: u64,
}

impl Default for TextMeasurer {
    fn default() -> Self {
        Self::new()
    }
}

/// A text-measurement sink the layout atlas calls back into during layout so a
/// `Text` leaf can size itself to the width its parent offers (RFC-0005 default
/// wrap): given a candidate `max_width`, it returns the shaped `(width, height)`.
/// Decouples the atlas from the concrete shaper (`TextMeasurer`) and keeps
/// measurement cached and single-sourced.
pub trait TextSizer {
    /// Size at the narrowest line breaks the shaper allows between words.
    /// Sizers without separate word wrapping use their narrowest measurement.
    fn min_content(
        &mut self,
        text: &str,
        font_size: f32,
        weight: u16,
        family: Option<&str>,
    ) -> (f32, f32) {
        self.measure(text, font_size, Some(0.0), weight, family)
    }

    /// Shaped `(width, height)` of `text` at `font_size`, `weight` and
    /// `family`, wrapped to `max_width` logical px when `Some` (`None` =
    /// natural single line).
    ///
    /// Weight and family are part of the question, not paint details: a bold
    /// run is wider than a regular one at the same size, and two faces set the
    /// same string to different widths, so layout that measured without them
    /// would size every heading to the wrong box.
    fn measure(
        &mut self,
        text: &str,
        font_size: f32,
        max_width: Option<f32>,
        weight: u16,
        family: Option<&str>,
    ) -> (f32, f32);
}

// Like the natural width (u32::MAX), this is outside the finite widths.
const MIN_CONTENT: u32 = u32::MAX - 1;

impl TextSizer for TextMeasurer {
    fn min_content(
        &mut self,
        text: &str,
        font_size: f32,
        weight: u16,
        family: Option<&str>,
    ) -> (f32, f32) {
        if let Some(minimum) = self
            .natural(text, font_size, weight, family)
            .and_then(|entry| entry.minimum)
        {
            return minimum;
        }
        let key = MeasureKey {
            text,
            font_size_bits: font_size.to_bits(),
            wrap_width_bits: MIN_CONTENT,
            weight,
            family,
        };
        self.measure_keyed(key.hash64(), &key, font_size, Some(0.0), false)
    }

    fn measure(
        &mut self,
        text: &str,
        font_size: f32,
        max_width: Option<f32>,
        weight: u16,
        family: Option<&str>,
    ) -> (f32, f32) {
        // Width only changes where lines break. A box that fits the widest
        // natural line already has its exact answer, even for hard breaks.
        if let Some(width) = max_width
            && let Some(size) = self
                .natural(text, font_size, weight, family)
                .map(|entry| entry.measured)
            && width >= size.0
        {
            return size;
        }
        self.measure_wrapped(text, font_size, max_width, weight, family)
    }
}

impl TextMeasurer {
    /// Creates a measurer with a fresh font system (loads system fonts once).
    #[must_use]
    pub fn new() -> Self {
        let mut font_system = new_font_system();
        let scratch = Buffer::new(&mut font_system, Metrics::new(16.0, 19.2));
        Self {
            font_system,
            fallback: SystemFallback::default(),
            scratch,
            cache: FxHashMap::default(),
            access_clock: 0,
        }
    }

    /// Returns the shaped `(width, height)` of `text` at `font_size` logical
    /// pixels, using a `1.2×` line height. Width is the widest laid-out line;
    /// height is `lines × line_height`. Empty text still reports one line's
    /// height so an empty label keeps its baseline.
    #[must_use]
    pub fn measure(
        &mut self,
        text: &str,
        font_size: f32,
        weight: u16,
        family: Option<&str>,
    ) -> (f32, f32) {
        self.measure_wrapped(text, font_size, None, weight, family)
    }

    fn natural(
        &mut self,
        text: &str,
        font_size: f32,
        weight: u16,
        family: Option<&str>,
    ) -> Option<&CachedMeasure> {
        let key = MeasureKey::natural(text, font_size, weight, family);
        let entry = self
            .cache
            .get_mut(&key.hash64())
            .filter(|e| e.matches(&key))?;
        self.access_clock = self.access_clock.wrapping_add(1);
        entry.last_access = self.access_clock;
        Some(entry)
    }

    /// Natural size of a wrapping leaf. Save its minimum size while the
    /// glyphs are still available for the layout engine's intrinsic query.
    #[must_use]
    pub fn measure_intrinsic(
        &mut self,
        text: &str,
        font_size: f32,
        weight: u16,
        family: Option<&str>,
    ) -> (f32, f32) {
        let key = MeasureKey::natural(text, font_size, weight, family);
        self.measure_keyed(key.hash64(), &key, font_size, None, true)
    }

    /// Like [`measure`](Self::measure), but bounds shaping to `max_width` logical
    /// pixels when `Some`, so the text wraps onto multiple lines and the returned
    /// height reflects the wrapped line count (RFC-0018 text wrap). `None` is the
    /// natural single-line measurement.
    #[must_use]
    pub fn measure_wrapped(
        &mut self,
        text: &str,
        font_size: f32,
        max_width: Option<f32>,
        weight: u16,
        family: Option<&str>,
    ) -> (f32, f32) {
        // Weight and family are part of the key, not afterthoughts: a bold run
        // is wider than a regular one at the same size, and two faces set the
        // same string to different widths, so a key without them would hand
        // the second caller the first one's width and lay the text out to a
        // measurement of a different face.
        let key = MeasureKey {
            text,
            font_size_bits: font_size.to_bits(),
            wrap_width_bits: max_width.map_or(u32::MAX, f32::to_bits),
            weight,
            family,
        };
        self.measure_keyed(key.hash64(), &key, font_size, max_width, false)
    }

    /// [`measure_wrapped`](Self::measure_wrapped) with the key's hash given, so
    /// a test can make two different keys collide.
    fn measure_keyed(
        &mut self,
        hash: u64,
        key: &MeasureKey<'_>,
        font_size: f32,
        max_width: Option<f32>,
        intrinsic: bool,
    ) -> (f32, f32) {
        self.access_clock = self.access_clock.wrapping_add(1);
        let now = self.access_clock;

        if let Some(entry) = self.cache.get_mut(&hash)
            && entry.matches(key)
        {
            entry.last_access = now;
            return entry.measured;
        }

        let (measured, minimum) = self.measure_miss(key, font_size, max_width, intrinsic);
        // A different key in this slot is replaced, not grown: the cache holds
        // one entry per hash, so a collision is a re-shape for the loser.
        if self.cache.len() >= MAX_MEASURE_CACHE_ENTRIES && !self.cache.contains_key(&hash) {
            self.evict_least_recently_used_half();
        }
        self.cache.insert(
            hash,
            CachedMeasure {
                text: Box::from(key.text),
                font_size_bits: key.font_size_bits,
                wrap_width_bits: key.wrap_width_bits,
                weight: key.weight,
                family: key.family.map(Box::from),
                measured,
                minimum,
                last_access: now,
            },
        );
        measured
    }

    fn measure_miss(
        &mut self,
        key: &MeasureKey<'_>,
        font_size: f32,
        max_width: Option<f32>,
        intrinsic: bool,
    ) -> (Dimensions, Option<Dimensions>) {
        if intrinsic && let Some((natural, minimum)) = self.word_sizes(key, font_size) {
            return (natural, Some(minimum));
        }
        // Size and wrap setters eagerly lay out existing lines. The next
        // set_text replaces them all, so drop them before changing either.
        self.scratch.lines.clear();
        // At zero width the usual glyph fallback splits every word.
        // Only the intrinsic query needs word breaks without that fallback.
        if key.wrap_width_bits == MIN_CONTENT {
            self.scratch
                .set_wrap(&mut self.font_system, glyphon::Wrap::Word);
        }
        let measured = self.shape(key.text, font_size, max_width, key.weight, key.family);
        let minimum =
            (intrinsic && is_drawable_size(font_size) && key.text.len() <= SCRATCH_RETAINS_UP_TO)
                .then(|| self.minimum_from_scratch(font_size, key.family));
        if key.wrap_width_bits == MIN_CONTENT {
            self.scratch.lines.clear();
            self.scratch
                .set_wrap(&mut self.font_system, glyphon::Wrap::WordOrGlyph);
        }

        (measured, minimum)
    }

    /// cosmic-text shapes each word and each separating space independently.
    /// Reuse those measurements for simple labels. Only accept single-space
    /// boundaries and words with no possible internal line break. Anything
    /// requiring bidi resolution or more complex breaks uses the full line.
    fn word_sizes(&mut self, key: &MeasureKey<'_>, size: f32) -> Option<(Dimensions, Dimensions)> {
        if !is_drawable_size(size) || key.text.len() > 256 || !key.text.contains(' ') {
            return None;
        }
        let words = key.text.split(' ');
        if !words.clone().all(|word| {
            let stem = word
                .strip_suffix([',', ':', '.', ';', '!', '?'])
                .unwrap_or(word);
            !stem.is_empty() && stem.bytes().all(|c| c.is_ascii_alphanumeric())
        }) {
            return None;
        }
        let mut width = 0.0;
        let mut widest = 0.0_f32;
        let mut lines = 0_u16;
        let (space, height) = self.measure(" ", size, key.weight, key.family);
        for word in words {
            let (advance, _) = self.measure(word, size, key.weight, key.family);
            if advance <= 0.0 {
                return None;
            }
            if lines > 0 {
                width += space;
            }
            width += advance;
            widest = widest.max(advance);
            lines += 1;
        }
        Some(((width, height), (widest, f32::from(lines) * height)))
    }

    /// Drops the half of the cache that was asked for least recently.
    ///
    /// The cut is the median access time, not the middle of the oldest and the
    /// newest: one entry untouched since the start would otherwise drag the
    /// middle down to where nothing is older, and every following miss would
    /// walk the whole cache to free a single slot.
    fn evict_least_recently_used_half(&mut self) {
        if self.cache.is_empty() {
            return;
        }
        let mut accessed: Vec<u64> = self.cache.values().map(|e| e.last_access).collect();
        let half = accessed.len() / 2;
        let (_, &mut median, _) = accessed.select_nth_unstable(half);
        // Every access time is unique (the clock moves on every lookup), so
        // this keeps exactly the newer half.
        self.cache.retain(|_, entry| entry.last_access > median);
    }

    /// Trims the measurement cache under memory pressure (RFC-0072 §4):
    /// drops the least recently used half on `moderate`, or clears all cached
    /// measurements on `critical`, and shrinks the backing map capacity.
    pub fn trim_pressure(&mut self, level: crate::MemoryPressure) {
        match level {
            crate::MemoryPressure::Moderate => {
                self.evict_least_recently_used_half();
            }
            crate::MemoryPressure::Critical => {
                self.cache.clear();
                self.scratch = Buffer::new_empty(Metrics::new(16.0, 20.0));
                self.fallback = SystemFallback::default();
                reset_font_system_caches(&mut self.font_system);
            }
        }
        self.cache.shrink_to_fit();
    }

    /// How many measurements are currently cached (for diagnostics and tests).
    #[must_use]
    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }

    /// Registers a font family's bytes with this measurer's `FontSystem` and
    /// returns the family name the face carries (RFC-0034 §Reference).
    ///
    /// The returned name, not the name the manifest declared, is what shaping
    /// must be given: `cosmic-text` matches `Family::Name` against the face's
    /// own family record. The caller carries it to the paint side so both
    /// `FontSystem`s resolve the identical string (the
    /// font-agreement rule on [`crate::frame::FontTable`]).
    ///
    /// Returns `None` if the bytes are not a font this build can parse; the
    /// caller turns that into a diagnostic naming the file.
    pub fn register_family(&mut self, bytes: &Arc<[u8]>) -> Option<String> {
        register_into(self.font_system.db_mut(), bytes)
    }

    /// The visual lines `text` is laid out in when wrapped to `width` logical
    /// pixels (RFC-0064): the byte range of each, in order. A hard break (`\n`)
    /// ends a line and is in none of the ranges; a soft break leaves the next
    /// line starting where the last ended. Together the ranges cover every
    /// byte but the breaks, and an empty line is an empty range, the one after
    /// a final `\n` included.
    ///
    /// Shaped exactly as [`measure_wrapped`](Self::measure_wrapped) and the
    /// paint pass shape a run, so the lines are the ones that are drawn. Not
    /// memoised: the caller keeps what it asked for against its value.
    #[must_use]
    pub fn wrap_lines(
        &mut self,
        text: &str,
        font_size: f32,
        width: f32,
        weight: u16,
        family: Option<&str>,
    ) -> Vec<(usize, usize)> {
        // Where each hard line starts and ends.
        let mut logical: Vec<(usize, usize)> = Vec::new();
        let mut at = 0;
        for piece in text.split('\n') {
            logical.push((at, at + piece.len()));
            at += piece.len() + 1;
        }
        if !is_drawable_size(font_size) {
            return logical;
        }
        let fonts = self.fallback.for_family(&mut self.font_system, family);
        self.scratch.set_metrics_and_size(
            fonts,
            Metrics::new(font_size, font_size * 1.2),
            Some(width),
            None,
        );
        self.scratch.set_text(
            fonts,
            &shapeable(text),
            &Attrs::new()
                .family(family_of(family))
                .weight(glyphon::Weight(weight)),
            Shaping::Advanced,
            None,
        );
        self.scratch.shape_until_scroll(fonts, false);
        // The end of each visual line, per hard line, from its last glyph.
        let mut ends: Vec<Vec<usize>> = vec![Vec::new(); logical.len()];
        for run in self.scratch.layout_runs() {
            let Some(hard) = ends.get_mut(run.line_i) else {
                continue;
            };
            let base = logical[run.line_i].0;
            if let Some(last) = run.glyphs.iter().map(|g| g.end).max() {
                hard.push(base + last);
            }
        }
        if text.len() > SCRATCH_RETAINS_UP_TO {
            self.scratch
                .set_text(fonts, "", &Attrs::new(), Shaping::Basic, None);
        }
        let mut out = Vec::with_capacity(logical.len());
        for ((start, end), cuts) in logical.into_iter().zip(ends) {
            let mut from = start;
            // Every visual line but the last ends where its last glyph does;
            // the last runs to the end of the hard line, so a trailing space
            // the shaper left off the glyphs is in it.
            if let Some((_, soft)) = cuts.split_last() {
                for &cut in soft {
                    let cut = cut.clamp(from, end);
                    out.push((from, cut));
                    from = cut;
                }
            }
            out.push((from, end));
        }
        out
    }

    fn minimum_from_scratch(&mut self, size: f32, family: Option<&str>) -> (f32, f32) {
        let fonts = self.fallback.for_family(&mut self.font_system, family);
        let tab = self.scratch.tab_width();
        let hinting = self.scratch.hinting();
        let ellipsize = self.scratch.ellipsize();
        let mut width = 0.0_f32;
        let mut count = 0_u32;
        for line in &mut self.scratch.lines {
            line.reset_layout();
            for run in line.layout(
                fonts,
                size,
                Some(0.0),
                glyphon::Wrap::Word,
                ellipsize,
                None,
                tab,
                hinting,
            ) {
                width = width.max(run.w);
                count += 1;
            }
        }
        #[allow(clippy::cast_precision_loss)]
        let height = count.max(1) as f32 * (size * 1.2);
        (width, height)
    }

    /// Shapes `text` through `cosmic-text` and returns its `(width, height)`,
    /// optionally bounded to `max_width` so it wraps.
    fn shape(
        &mut self,
        text: &str,
        font_size: f32,
        max_width: Option<f32>,
        weight: u16,
        family: Option<&str>,
    ) -> (f32, f32) {
        if !is_drawable_size(font_size) {
            return (0.0, 0.0);
        }
        let line_height = font_size * 1.2;
        // `None` measures the natural single line; `Some(w)` wraps to `w`.
        let fonts = self.fallback.for_family(&mut self.font_system, family);
        self.scratch.set_metrics_and_size(
            fonts,
            Metrics::new(font_size, line_height),
            max_width,
            None,
        );
        self.scratch.set_text(
            fonts,
            &shapeable(text),
            &Attrs::new()
                .family(family_of(family))
                .weight(glyphon::Weight(weight)),
            Shaping::Advanced,
            None,
        );
        self.scratch.shape_until_scroll(fonts, false);

        let (width, lines) = self
            .scratch
            .layout_runs()
            .fold((0.0_f32, 0u32), |(w, n), run| (w.max(run.line_w), n + 1));
        if text.len() > SCRATCH_RETAINS_UP_TO {
            // The buffer keeps the shaped lines of the last string. Keeping a
            // page of text alive for the sake of the next label is the wrong
            // way round, so a long one is cleared out again.
            self.scratch
                .set_text(fonts, "", &Attrs::new(), Shaping::Basic, None);
        }
        #[allow(clippy::cast_precision_loss)]
        let height = lines.max(1) as f32 * line_height;
        (width, height)
    }
}

/// `text` as `cosmic-text` can shape it.
///
/// `cosmic-text` cuts a string into lines at `\n` and `\r` only, then hands
/// each line to `unicode-bidi`, which also ends a paragraph at the other
/// characters of bidi class B: `U+001C` to `U+001E`, `U+0085` and `U+2029`.
/// A line holding one of those with left-to-right text on one side and
/// right-to-left on the other has two paragraphs of different directions,
/// and `cosmic-text` asserts that a line has one. The fuzzer found it with a
/// `Text` of control characters and Arabic letters, which panicked `byard
/// check` and the paint path alike.
///
/// Each one is swapped for a blank of the same length in bytes (a space, a
/// no-break space, an en space), so every byte offset into the text, a
/// caret's, a selection's or a hit's, stays where it was. Text without them,
/// all of it in practice, is not copied.
#[must_use]
pub fn shapeable(text: &str) -> std::borrow::Cow<'_, str> {
    let splits = |c: char| matches!(c, '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2029}');
    if !text.contains(splits) {
        return std::borrow::Cow::Borrowed(text);
    }
    text.chars()
        .map(|c| match c {
            '\u{1c}'..='\u{1e}' => ' ',
            '\u{85}' => '\u{a0}',
            '\u{2029}' => '\u{2002}',
            c => c,
        })
        .collect::<String>()
        .into()
}

/// Whether text can be laid out at `font_size`: a finite size above zero.
///
/// `cosmic-text` asserts on a zero line height, so `Text("x") #[size: 0]`, or
/// a size bound to a `var` or springing through 0, used to panic the measure
/// and the paint path alike, `byard check` included. Text at any other size
/// takes no room and draws nothing, the way a zero-size box does; both paths
/// ask this one function, so they cannot disagree about which sizes those are.
#[must_use]
pub fn is_drawable_size(font_size: f32) -> bool {
    font_size.is_finite() && font_size > 0.0
}

/// The `cosmic-text` family selector for an optional resolved family name.
///
/// One function rather than two call sites, because the measurement and the
/// paint path must make this choice identically or the font-agreement rule is
/// violated by construction. `None` is the system sans-serif, which is the
/// documented fallback when nothing declares a family.
#[must_use]
pub fn family_of(family: Option<&str>) -> Family<'_> {
    family.map_or(Family::SansSerif, Family::Name)
}

/// The family name a font file carries, without registering it anywhere
/// (RFC-0034).
///
/// Used by the manifest loader to answer two questions in one place: are these
/// bytes a font this build can parse, and what will both `FontSystem`s call
/// it? `None` means unparsable, which the caller reports as a diagnostic
/// naming the file rather than letting it surface later as text in the
/// wrong face.
#[must_use]
pub fn family_name(bytes: &Arc<[u8]>) -> Option<String> {
    register_into(&mut glyphon::fontdb::Database::new(), bytes)
}

/// Loads `bytes` into `db` and returns the face's own family name.
///
/// Shared by the measurement `FontSystem` here and the paint one in
/// `encoder::text_glyph`, so a family cannot be loaded into one of them by a
/// slightly different route than the other (the font-agreement rule).
///
/// # The weight axis has to be declared, not just supported
///
/// A variable font arrives as **one** face whose recorded weight is its
/// default instance, 300 for Space Grotesk. `cosmic-text` picks a family by
/// filtering candidates down to those whose recorded weight is *exactly* the
/// weight asked for (`font_weight_diff == 0`) before it looks at family names
/// at all, so `#[font: display, weight: bold]` finds no candidate, silently
/// falls back to the system font, and the family looks like it does nothing.
/// That is the failure this project has already paid for twice under other
/// names, and it is invisible: the text still renders.
///
/// So every weight the axis actually covers is registered as its own face
/// record, all sharing this one blob. `Font::new` then sets the `wght` axis to
/// the weight it was asked for, which is the whole point of a variable font.
/// A static font declares nothing extra and keeps exactly the one weight it
/// really has, so asking a Regular file for bold still misses rather than
/// lying about it.
#[must_use]
pub fn register_into(db: &mut glyphon::fontdb::Database, bytes: &Arc<[u8]>) -> Option<String> {
    let ids = db.load_font_source(glyphon::fontdb::Source::Binary(Arc::new(bytes.clone())));
    // A collection can carry several faces; they share a family, so the first
    // one names the family for all of them.
    let id = *ids.first()?;
    let family = db
        .face(id)?
        .families
        .first()
        .map(|(name, _)| name.clone())?;
    declare_axis_weights(db, id);
    Some(family)
}

/// Registers every weight face `id`'s `wght` axis covers as its own face
/// record, all sharing the one blob (see [`register_into`] for why). A static
/// face declares nothing.
fn declare_axis_weights(db: &mut glyphon::fontdb::Database, id: glyphon::fontdb::ID) {
    let Some(info) = db.face(id).cloned() else {
        return;
    };
    let weights = db.with_face_data(id, axis_weights_of).unwrap_or_default();
    for weight in weights {
        if weight == info.weight {
            continue; // the face already stands at this weight
        }
        db.push_face_info(glyphon::fontdb::FaceInfo {
            // `push_face_info` assigns the real id; this one is a placeholder
            // it overwrites.
            id,
            weight,
            ..info.clone()
        });
    }
}

/// Which of `candidates` an icon font draws as one ligature glyph (RFC-0054),
/// each with the glyph id it shapes to.
///
/// An icon font's glyphs are named by ligatures (`favorite` is a heart), so
/// shaping is the one honest way to ask whether a string is a name in it: a
/// name shapes to a single glyph, any other string to its letters. Used by
/// `byard bundle` to tell the icon names among a program's string literals,
/// and again on the font it writes to prove none was lost. Candidates shorter
/// than two characters cannot be ligatures and are skipped.
///
/// The font is loaded alone into a database of its own, so the system's fonts
/// are neither scanned nor consulted.
#[must_use]
pub fn ligatures(font: &Arc<[u8]>, candidates: &[String]) -> Vec<(String, u16)> {
    use glyphon::{Attrs, Buffer, Metrics, Shaping};
    let mut db = glyphon::fontdb::Database::new();
    let Some(family) = register_into(&mut db, font) else {
        return Vec::new();
    };
    let mut fs = FontSystem::new_with_locale_and_db("en-US".to_string(), db);
    let mut buffer = Buffer::new(&mut fs, Metrics::new(16.0, 19.0));
    let attrs = Attrs::new().family(Family::Name(&family));
    let mut out = Vec::new();
    for c in candidates {
        if c.chars().count() < 2 || c.contains(char::is_whitespace) {
            continue;
        }
        buffer.set_text(&mut fs, c, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut fs, false);
        if let Some(run) = buffer.layout_runs().next() {
            if let [glyph] = run.glyphs {
                out.push((c.clone(), glyph.glyph_id));
            }
        }
    }
    out
}

/// A `FontSystem` with the system's fonts, prepared the way every Byard
/// `FontSystem` must be: the measuring one here and the painting one in
/// `encoder::text_glyph` both come from this, so they cannot disagree about
/// which face a weight selects.
///
/// # The system face at every weight
///
/// The platform's UI face is usually one variable font (SF on macOS) recorded
/// at a single weight, and `cosmic-text` only considers faces recorded at
/// exactly the weight asked for. Left alone, `weight: medium` in the system
/// face came out in whatever other face was recorded at 500 (SF Compact
/// Rounded, with its spaces from Apple Color Emoji) and `weight: bold` in
/// Menlo. So the face the default sans-serif family resolves to has its axis
/// weights declared exactly as a project's own variable fonts do.
///
/// # Scanned once
///
/// Reading the system's font files is most of what building a `FontSystem`
/// costs (tens of milliseconds on a desktop, every time). The scan, and the
/// weight declaration above, happen once per process in `system_fonts`;
/// each `FontSystem` starts from a copy of that database, which is a list of
/// face records and costs microseconds. Faces registered afterwards (a
/// project's own fonts) go into that copy only.
#[must_use]
pub fn new_font_system() -> FontSystem {
    let (locale, db) = system_fonts();
    FontSystem::new_with_locale_and_db(locale.clone(), db.clone())
}

/// Even with a pinned sans family, cosmic-text searches every loaded face
/// for missing glyphs. Shape unnamed runs against the original database.
/// Both databases start as clones of the same scan and registration only
/// appends faces, so the painter can rasterize those IDs in the full one.
#[derive(Default)]
pub(crate) struct SystemFallback(Option<Box<FontSystem>>);

impl SystemFallback {
    /// Only mixed projects need a second shaping cache.
    pub(crate) fn for_family<'a>(
        &'a mut self,
        all: &'a mut FontSystem,
        family: Option<&str>,
    ) -> &'a mut FontSystem {
        if family.is_some() || all.db().len() == system_fonts().1.len() {
            return all;
        }
        self.0.get_or_insert_with(|| Box::new(new_font_system()))
    }
}

/// Drops `font_system`'s internal font, match and codepoint caches while
/// preserving its locale and registered font database.
pub fn reset_font_system_caches(font_system: &mut FontSystem) {
    let placeholder =
        FontSystem::new_with_locale_and_db(String::new(), glyphon::fontdb::Database::new());
    let (locale, db) = std::mem::replace(font_system, placeholder).into_locale_and_db();
    *font_system = FontSystem::new_with_locale_and_db(locale, db);
}

/// The system's fonts and locale, scanned and prepared once per process, or
/// reconstructed from the validated binary `FontIndex` cache (RFC-0076 Phase 1).
fn system_fonts() -> &'static (String, glyphon::fontdb::Database) {
    static FONTS: std::sync::OnceLock<(String, glyphon::fontdb::Database)> =
        std::sync::OnceLock::new();
    FONTS.get_or_init(|| {
        let locale = sys_locale::get_locale().unwrap_or_else(|| "en-US".to_string());
        if std::env::var_os("BYARD_DISABLE_FONT_CACHE").is_none()
            && let Some(index) = byard_shared::font_index::FontIndex::load_default()
            && index.locale == locale
            && !index.dirs.is_empty()
            && font_directories(&index.faces) == index.dirs
            && !index.faces.is_empty()
            && let Some(db) = reconstruct_font_db(&index)
        {
            return (index.locale, db);
        }

        let (locale, db) = prepare_system_fonts(FontSystem::new()).into_locale_and_db();
        if std::env::var_os("BYARD_DISABLE_FONT_CACHE").is_none() {
            let Some(index) = capture_font_index(&locale, &db) else {
                return (locale, db);
            };
            if !index.faces.is_empty() {
                let _ = index.save_default();
            }
        }
        (locale, db)
    })
}

/// Snapshot the directories searched by fontdb, including directories which
/// currently contain no faces. Existing face parents also cover custom locations.
fn font_directories(
    faces: &[byard_shared::font_index::IndexedFace],
) -> Vec<byard_shared::font_index::DirFingerprint> {
    use byard_shared::font_index::DirFingerprint;
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    let mut roots = Vec::<PathBuf>::new();
    #[cfg(target_os = "macos")]
    {
        roots.extend(
            [
                "/Library/Fonts",
                "/System/Library/Fonts",
                "/Network/Library/Fonts",
            ]
            .map(PathBuf::from),
        );
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(home).join("Library/Fonts"));
        }
        if let Ok(assets) = std::fs::read_dir("/System/Library/AssetsV2") {
            roots.extend(
                assets
                    .filter_map(Result::ok)
                    .filter(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with("com_apple_MobileAsset_Font")
                    })
                    .map(|entry| entry.path()),
            );
        }
    }
    #[cfg(target_os = "windows")]
    {
        roots.push(
            std::env::var_os("SYSTEMROOT")
                .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
                .join("Fonts"),
        );
        if let Some(home) = std::env::var_os("USERPROFILE") {
            let home = PathBuf::from(home);
            roots.push(home.join("AppData/Local/Microsoft/Windows/Fonts"));
            roots.push(home.join("AppData/Roaming/Microsoft/Windows/Fonts"));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        roots.extend(
            ["/usr/share/fonts", "/usr/local/share/fonts", "/etc/fonts"].map(PathBuf::from),
        );
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            roots.push(home.join(".fonts"));
            roots.push(home.join(".local/share/fonts"));
            roots.push(home.join(".config/fontconfig"));
        }
        if let Some(path) = std::env::var_os("XDG_DATA_HOME") {
            roots.push(PathBuf::from(path).join("fonts"));
        }
        if let Some(path) = std::env::var_os("XDG_CONFIG_HOME") {
            roots.push(PathBuf::from(path).join("fontconfig"));
        }
        if let Some(path) = std::env::var_os("FONTCONFIG_FILE")
            && let Some(parent) = std::path::Path::new(&path).parent()
        {
            roots.push(parent.to_path_buf());
        }
        if let Some(path) = std::env::var_os("FONTCONFIG_PATH") {
            roots.extend(std::env::split_paths(&path));
        }
    }
    let mut pending = roots;
    let mut seen = BTreeSet::new();
    while let Some(path) = pending.pop() {
        if !path.is_dir() || !seen.insert(path.clone()) {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&path) {
            for entry in entries.filter_map(Result::ok) {
                // Do not follow directory symlinks into cycles.
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    pending.push(entry.path());
                }
            }
        }
    }
    for face in faces {
        if let Some(parent) = face.path.parent() {
            seen.insert(parent.to_path_buf());
        }
    }
    seen.iter()
        .filter_map(|path| DirFingerprint::capture(path))
        .collect()
}

// OpenType Windows IDs in ttf-parser 0.25 Language discriminant order.
// Name::language performs the inverse conversion. The decoder checks the
// round trip so an incompatible parser change cannot silently alter a face.
#[rustfmt::skip]
const LANGUAGE_IDS: [u16; 206] = [
    0x0000, 0x0436, 0x041C, 0x0484, 0x045E, 0x1401, 0x3C01, 0x0C01, 0x0801, 0x2C01, 0x3401, 0x3001,
    0x1001, 0x1801, 0x2001, 0x4001, 0x0401, 0x2801, 0x1C01, 0x3801, 0x2401, 0x042B, 0x044D, 0x082C,
    0x042C, 0x046D, 0x042D, 0x0423, 0x0845, 0x0445, 0x201A, 0x141A, 0x047E, 0x0402, 0x0403, 0x0C04,
    0x1404, 0x0804, 0x1004, 0x0404, 0x0483, 0x041A, 0x101A, 0x0405, 0x0406, 0x048C, 0x0465, 0x0813,
    0x0413, 0x0C09, 0x2809, 0x1009, 0x2409, 0x4009, 0x1809, 0x2009, 0x4409, 0x1409, 0x3409, 0x4809,
    0x1C09, 0x2C09, 0x0809, 0x0409, 0x3009, 0x0425, 0x0438, 0x0464, 0x040B, 0x080C, 0x0C0C, 0x040C,
    0x140c, 0x180C, 0x100C, 0x0462, 0x0456, 0x0437, 0x0C07, 0x0407, 0x1407, 0x1007, 0x0807, 0x0408,
    0x046F, 0x0447, 0x0468, 0x040D, 0x0439, 0x040E, 0x040F, 0x0470, 0x0421, 0x045D, 0x085D, 0x083C,
    0x0434, 0x0435, 0x0410, 0x0810, 0x0411, 0x044B, 0x043F, 0x0453, 0x0486, 0x0487, 0x0441, 0x0457,
    0x0412, 0x0440, 0x0454, 0x0426, 0x0427, 0x082E, 0x046E, 0x042F, 0x083E, 0x043E, 0x044C, 0x043A,
    0x0481, 0x047A, 0x044E, 0x047C, 0x0450, 0x0850, 0x0461, 0x0414, 0x0814, 0x0482, 0x0448, 0x0463,
    0x0415, 0x0416, 0x0816, 0x0446, 0x046B, 0x086B, 0x0C6B, 0x0418, 0x0417, 0x0419, 0x243B, 0x103B,
    0x143B, 0x0C3B, 0x043B, 0x083B, 0x203B, 0x183B, 0x1C3B, 0x044F, 0x1C1A, 0x0C1A, 0x181A, 0x081A,
    0x046C, 0x0432, 0x045B, 0x041B, 0x0424, 0x2C0A, 0x400A, 0x340A, 0x240A, 0x140A, 0x1C0A, 0x300A,
    0x440A, 0x100A, 0x480A, 0x080A, 0x4C0A, 0x180A, 0x3C0A, 0x280A, 0x500A, 0x0C0A, 0x040A, 0x540A,
    0x380A, 0x200A, 0x081D, 0x041D, 0x045A, 0x0428, 0x085F, 0x0449, 0x0444, 0x044A, 0x041E, 0x0451,
    0x041F, 0x0442, 0x0480, 0x0422, 0x042E, 0x0420, 0x0843, 0x0443, 0x042A, 0x0452, 0x0488, 0x0485,
    0x0478, 0x046A,
];

fn capture_font_index(
    locale: &str,
    db: &glyphon::fontdb::Database,
) -> Option<byard_shared::font_index::FontIndex> {
    use byard_shared::font_index::{FontIndex, FontStyleTag, IndexedFace};

    let mut faces = Vec::new();
    for face in db.faces() {
        let path = match &face.source {
            glyphon::fontdb::Source::File(p) | glyphon::fontdb::Source::SharedFile(p, _) => {
                p.clone()
            }
            glyphon::fontdb::Source::Binary(_) => return None,
        };
        let style = match face.style {
            glyphon::fontdb::Style::Normal => FontStyleTag::Normal,
            glyphon::fontdb::Style::Italic => FontStyleTag::Italic,
            glyphon::fontdb::Style::Oblique => FontStyleTag::Oblique,
        };
        let families = face
            .families
            .iter()
            .map(|(name, lang)| Some((name.clone(), *LANGUAGE_IDS.get(*lang as usize)?)))
            .collect::<Option<_>>()?;
        faces.push(IndexedFace {
            path,
            face_index: face.index,
            post_script_name: face.post_script_name.clone(),
            families,
            style,
            weight: face.weight.0,
            stretch: face.stretch.to_number(),
            monospaced: face.monospaced,
        });
    }

    let dirs = font_directories(&faces);
    let generic_families = [
        glyphon::fontdb::Family::Serif,
        glyphon::fontdb::Family::SansSerif,
        glyphon::fontdb::Family::Cursive,
        glyphon::fontdb::Family::Fantasy,
        glyphon::fontdb::Family::Monospace,
    ]
    .map(|family| db.family_name(&family).to_string());

    Some(FontIndex {
        locale: locale.to_string(),
        generic_families,
        dirs,
        faces,
    })
}

fn reconstruct_font_db(
    index: &byard_shared::font_index::FontIndex,
) -> Option<glyphon::fontdb::Database> {
    use byard_shared::font_index::FontStyleTag;

    let mut db = glyphon::fontdb::Database::new();
    for face in &index.faces {
        let style = match face.style {
            FontStyleTag::Normal => glyphon::fontdb::Style::Normal,
            FontStyleTag::Italic => glyphon::fontdb::Style::Italic,
            FontStyleTag::Oblique => glyphon::fontdb::Style::Oblique,
        };
        let stretch = match face.stretch {
            1 => glyphon::fontdb::Stretch::UltraCondensed,
            2 => glyphon::fontdb::Stretch::ExtraCondensed,
            3 => glyphon::fontdb::Stretch::Condensed,
            4 => glyphon::fontdb::Stretch::SemiCondensed,
            6 => glyphon::fontdb::Stretch::SemiExpanded,
            7 => glyphon::fontdb::Stretch::Expanded,
            8 => glyphon::fontdb::Stretch::ExtraExpanded,
            9 => glyphon::fontdb::Stretch::UltraExpanded,
            _ => glyphon::fontdb::Stretch::Normal,
        };
        let families = face
            .families
            .iter()
            .map(|(name, id)| {
                let lang = ttf_parser::name::Name {
                    platform_id: ttf_parser::PlatformId::Windows,
                    encoding_id: 1,
                    language_id: *id,
                    name_id: 0,
                    name: &[],
                }
                .language();
                if LANGUAGE_IDS.get(lang as usize) != Some(id) {
                    return None;
                }
                Some((name.clone(), lang))
            })
            .collect::<Option<Vec<_>>>()?;
        db.push_face_info(glyphon::fontdb::FaceInfo {
            id: glyphon::fontdb::ID::dummy(),
            source: glyphon::fontdb::Source::File(face.path.clone()),
            index: face.face_index,
            families,
            post_script_name: face.post_script_name.clone(),
            style,
            weight: glyphon::fontdb::Weight(face.weight),
            stretch,
            monospaced: face.monospaced,
        });
    }
    let [serif, sans, cursive, fantasy, mono] = &index.generic_families;
    db.set_serif_family(serif.clone());
    db.set_sans_serif_family(sans.clone());
    db.set_cursive_family(cursive.clone());
    db.set_fantasy_family(fantasy.clone());
    db.set_monospace_family(mono.clone());
    Some(db)
}

/// Pins the system sans-serif family and declares its axis weights.
fn prepare_system_fonts(mut fs: FontSystem) -> FontSystem {
    let mut probe = Buffer::new(&mut fs, Metrics::new(16.0, 20.0));
    probe.set_text(
        &mut fs,
        "a",
        &Attrs::new().family(Family::SansSerif),
        Shaping::Advanced,
        None,
    );
    probe.shape_until_scroll(&mut fs, false);
    let face = probe
        .layout_runs()
        .next()
        .and_then(|run| run.glyphs.first().map(|g| g.font_id));
    if let Some(id) = face {
        // The configured sans may be missing. Keep the face the system
        // actually chose before a project font can satisfy that name.
        if let Some((family, _)) = fs.db().face(id).and_then(|face| face.families.first())
            && family != fs.db().family_name(&Family::SansSerif)
        {
            let family = family.clone();
            fs.db_mut().set_sans_serif_family(family);
        }
        declare_axis_weights(fs.db_mut(), id);
    }
    fs
}

/// The first face's axis weights, for the tests of a single-face file.
#[cfg(test)]
fn axis_weights(bytes: &[u8]) -> Vec<glyphon::fontdb::Weight> {
    axis_weights_of(bytes, 0)
}

/// The CSS-axis weights face `index`'s `wght` axis covers, in 100 steps.
///
/// Empty for a static font, which is what keeps a Regular file from claiming
/// to be a Bold one. Clamped to the axis's own range, so a face that stops at
/// 700 does not advertise 800.
fn axis_weights_of(bytes: &[u8], index: u32) -> Vec<glyphon::fontdb::Weight> {
    let Ok(face) = ttf_parser::Face::parse(bytes, index) else {
        return Vec::new();
    };
    let Some(axis) = face
        .variation_axes()
        .into_iter()
        .find(|a| a.tag == ttf_parser::Tag::from_bytes(b"wght"))
    else {
        return Vec::new();
    };
    (1..=9_u16)
        .map(|step| step * 100)
        .filter(|w| {
            let w = f32::from(*w);
            w >= axis.min_value && w <= axis.max_value
        })
        .map(glyphon::fontdb::Weight)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── what cosmic-text is given (`shapeable`) ──────────────────────

    #[test]
    fn a_paragraph_separator_is_swapped_for_a_blank_of_its_length() {
        for sep in ['\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2029}'] {
            let text = format!("ab{sep}\u{628}d");
            let shaped = shapeable(&text);
            assert_eq!(shaped.len(), text.len(), "{sep:?} keeps every byte offset");
            assert!(!shaped.contains(sep), "{sep:?} is gone");
            assert!(shaped.starts_with("ab") && shaped.ends_with("\u{628}d"));
        }
        assert!(matches!(
            shapeable("plain\ntext"),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    #[test]
    fn text_with_a_paragraph_separator_between_two_directions_measures() {
        let mut m = TextMeasurer::new();
        for sep in ['\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2029}'] {
            let text = format!("\u{1b}\u{1}{sep}\u{628}\u{628}\u{628}{sep}x)");
            let _ = m.measure(&text, 16.0, 400, None);
            let _ = m.measure_wrapped(&text, 16.0, Some(40.0), 400, None);
            let _ = m.wrap_lines(&text, 16.0, 40.0, 400, None);
        }
    }

    // ── the visual lines of a wrapped text (RFC-0064) ────────────────

    #[test]
    fn hard_breaks_end_lines_and_an_empty_line_is_an_empty_range() {
        let mut m = TextMeasurer::new();
        assert_eq!(m.wrap_lines("", 16.0, 300.0, 400, None), [(0, 0)]);
        assert_eq!(
            m.wrap_lines("a\n\nb", 16.0, 300.0, 400, None),
            [(0, 1), (2, 2), (3, 4)]
        );
        assert_eq!(
            m.wrap_lines("a\n", 16.0, 300.0, 400, None),
            [(0, 1), (2, 2)],
            "the line after a final break is there to put the caret on"
        );
    }

    #[test]
    fn a_long_line_wraps_into_lines_that_cover_it() {
        let mut m = TextMeasurer::new();
        let text = "the quick brown fox jumps over the lazy dog and keeps going";
        let lines = m.wrap_lines(text, 16.0, 100.0, 400, None);
        assert!(lines.len() > 2, "{lines:?}");
        assert_eq!(lines[0].0, 0);
        assert_eq!(lines.last().unwrap().1, text.len());
        for pair in lines.windows(2) {
            assert_eq!(pair[0].1, pair[1].0, "no gap, no overlap: {lines:?}");
        }
        // The same count the measurer's height says.
        let (_, h) = m.measure_wrapped(text, 16.0, Some(100.0), 400, None);
        assert!(
            (h - f32::from(u16::try_from(lines.len()).unwrap()) * 19.2).abs() < 0.5,
            "{h} for {lines:?}"
        );
    }

    #[test]
    fn a_text_ending_in_a_break_is_as_tall_as_its_lines() {
        let mut m = TextMeasurer::new();
        let (_, one) = m.measure_wrapped("a", 16.0, Some(100.0), 400, None);
        let (_, two) = m.measure_wrapped("a\n", 16.0, Some(100.0), 400, None);
        assert!((two - 2.0 * one).abs() < 0.5, "{one} {two}");
    }

    /// A size of zero, below zero or not a number takes no room, where it used
    /// to panic inside `cosmic-text` ("line height cannot be 0").
    #[test]
    fn text_at_no_usable_size_measures_as_nothing() {
        let mut m = TextMeasurer::new();
        for size in [0.0, -0.0, -12.0, f32::NAN, f32::INFINITY] {
            assert_eq!(m.measure("x", size, 400, None), (0.0, 0.0), "size {size}");
            assert_eq!(
                m.measure_wrapped("x y z", size, Some(10.0), 400, None),
                (0.0, 0.0),
                "size {size}, wrapped"
            );
        }
        let (w, h) = m.measure("x", 16.0, 400, None);
        assert!(w > 0.0 && h > 0.0, "a real size still measures: {w} {h}");
    }

    /// The two shipped example faces, read from the tree so the suite and the
    /// examples are proving the same files work.
    const DISPLAY: &[u8] =
        include_bytes!("../../byard-cli/examples/assets/fonts/SpaceGrotesk-Variable.ttf");
    const BODY: &[u8] =
        include_bytes!("../../byard-cli/examples/assets/fonts/Manrope-Variable.ttf");

    /// A variable font must answer to every weight on its axis, not only to
    /// its default instance.
    ///
    /// This is the shape of a defect that renders perfectly: `cosmic-text`
    /// discards candidate faces whose recorded weight differs from the one
    /// asked for *before* it compares family names, so a display face whose
    /// default instance is 300 is simply not there at `weight: bold`, and the
    /// text appears in the system font with nothing to say it went wrong.
    #[test]
    fn a_variable_family_answers_at_every_weight_on_its_axis() {
        let mut m = TextMeasurer::new();
        let family = m
            .register_family(&Arc::from(DISPLAY))
            .expect("the shipped display face parses");
        // The fallback the family is being distinguished from. Measured with
        // no family at all, which is the exact thing a failed match produces.
        let (fallback, _) = m.measure("Handgloves", 40.0, 700, None);
        let (bold, _) = m.measure("Handgloves", 40.0, 700, Some(&family));
        assert!(
            (bold - fallback).abs() > 0.01,
            "`{family}` at weight 700 measured {bold}, the same as no family at \
             all: the axis weight never matched and the face was skipped"
        );
    }

    /// A static font keeps the one weight it has. Declaring nine would make a
    /// Regular file answer to `bold` and quietly draw regular, which is a
    /// worse failure than not matching at all.
    #[test]
    fn a_font_with_no_weight_axis_declares_no_extra_weights() {
        // A file that is not a font at all stands in for "no `fvar`": the
        // question `axis_weights` answers is whether the bytes declare an
        // axis, and bytes that declare nothing must yield nothing.
        assert!(
            axis_weights(b"not a font at all").is_empty(),
            "{:?}",
            axis_weights(b"not a font at all")
        );
    }

    /// The axis is reported from the font, not assumed. Both shipped faces
    /// cover the four keyword weights the language exposes.
    #[test]
    fn the_declared_weights_come_from_the_font_and_cover_the_keywords() {
        for bytes in [DISPLAY, BODY] {
            let weights: Vec<u16> = axis_weights(bytes).into_iter().map(|w| w.0).collect();
            for kw in [300_u16, 400, 500, 700] {
                assert!(
                    weights.contains(&kw),
                    "a shipped variable face must cover {kw}, got {weights:?}"
                );
            }
            assert!(
                !weights.contains(&100),
                "no shipped face reaches 100, so none may claim it: {weights:?}"
            );
        }
    }

    /// Two different families measure differently. Difference, not
    /// magnitude: which one is wider is a fact about two typefaces, not about
    /// the engine.
    #[test]
    fn two_registered_families_measure_differently() {
        let mut m = TextMeasurer::new();
        let display = m.register_family(&Arc::from(DISPLAY)).expect("display");
        let body = m.register_family(&Arc::from(BODY)).expect("body");
        assert_ne!(display, body, "two files, two family names");
        let a = m.measure("Aura Weather", 28.0, 400, Some(&display));
        let b = m.measure("Aura Weather", 28.0, 400, Some(&body));
        assert_ne!(a, b, "`{display}` and `{body}` set the same string alike");
    }

    /// The family is part of the cache key. Two strings alike but for their
    /// family must not collide.
    #[test]
    fn the_family_is_part_of_the_measurement_cache_key() {
        let mut m = TextMeasurer::new();
        let display = m.register_family(&Arc::from(DISPLAY)).expect("display");
        let body = m.register_family(&Arc::from(BODY)).expect("body");
        let a = m.measure("collide?", 20.0, 400, Some(&display));
        assert_eq!(m.cache.len(), 1);
        let b = m.measure("collide?", 20.0, 400, Some(&body));
        assert_eq!(m.cache.len(), 2, "the second family got its own entry");
        assert_ne!(a, b, "and its own answer, not the first one's");
    }

    /// Bytes that are not a font resolve to no family, which is what lets the
    /// manifest turn the file into a diagnostic instead of a square box.
    #[test]
    fn bytes_that_are_not_a_font_resolve_to_nothing() {
        assert!(family_name(&Arc::from(&b"this is not a font"[..])).is_none());
    }

    #[test]
    fn wider_text_measures_wider() {
        let mut m = TextMeasurer::new();
        let (w_short, h) = m.measure("i", 16.0, 400, None);
        let (w_long, _) = m.measure("wwwwwwwwww", 16.0, 400, None);
        assert!(
            w_long > w_short,
            "more glyphs ⇒ wider: {w_short} vs {w_long}"
        );
        assert!(w_short > 0.0 && h > 0.0);
    }

    #[test]
    fn wrapping_to_a_width_makes_text_taller_and_narrower() {
        // RFC-0018: bounding the shaping width wraps a long line onto several,
        // so it measures taller and no wider than the bound.
        let mut m = TextMeasurer::new();
        let long = "the quick brown fox jumps over the lazy dog again and again";
        let (nat_w, nat_h) = m.measure(long, 16.0, 400, None);
        let (wrap_w, wrap_h) = m.measure_wrapped(long, 16.0, Some(120.0), 400, None);
        assert!(wrap_h > nat_h, "wrapped text is taller: {nat_h} → {wrap_h}");
        assert!(
            wrap_w <= 120.5 && wrap_w < nat_w,
            "wrapped width is bounded and narrower: nat {nat_w}, wrapped {wrap_w}"
        );
    }

    #[test]
    fn larger_font_is_taller() {
        let mut m = TextMeasurer::new();
        let (_, h_small) = m.measure("Ag", 12.0, 400, None);
        let (_, h_big) = m.measure("Ag", 48.0, 400, None);
        assert!(h_big > h_small);
    }

    #[test]
    fn intrinsic_and_fitting_widths_match_independent_layouts() {
        let mut m = TextMeasurer::new();
        let mut reference = TextMeasurer::new();
        for text in [
            "",
            "one",
            "two words",
            "panel 42: 0 of 8, 1 late",
            "office ffi 123!",
            "two words ",
            "a  b\nc\n",
            "a\tb",
            "مرحبا بالعالم",
            "שלום hello",
            "日本語 🙂",
            "a\u{301} ffi",
        ] {
            for weight in [400, 700] {
                let size = 15.5;
                let natural = m.measure_intrinsic(text, size, weight, None);
                let count = m.cache_len();
                assert_eq!(natural, reference.measure(text, size, weight, None));
                assert_eq!(
                    m.min_content(text, size, weight, None),
                    reference.min_content(text, size, weight, None),
                    "{text:?}"
                );
                for width in [natural.0, natural.0 + 100.0, natural.0 * 0.5] {
                    let measured =
                        TextSizer::measure(&mut m, text, size, Some(width), weight, None);
                    assert_eq!(
                        measured,
                        reference.measure_wrapped(text, size, Some(width), weight, None),
                        "{text:?} at {width}"
                    );
                    if width >= natural.0 {
                        assert_eq!(m.cache_len(), count);
                    }
                }
            }
        }
    }

    #[test]
    fn repeated_measures_are_cached() {
        // Re-measuring an unchanged (text, size), which layout does on every
        // render tick, must hit the cache and return an identical result, so a
        // steady-state tick re-shapes nothing (the per-tick perf fix).
        let mut m = TextMeasurer::new();
        let first = m.measure("the counter is 0", 16.0, 400, None);
        assert_eq!(m.cache.len(), 1, "the result was memoised");
        let second = m.measure("the counter is 0", 16.0, 400, None);
        assert_eq!(first, second, "cache returns the same measurement");
        assert_eq!(m.cache.len(), 1, "no second shaping was performed");
        // A distinct size is a distinct key.
        let _ = m.measure("the counter is 0", 20.0, 400, None);
        assert_eq!(m.cache.len(), 2);
    }

    #[test]
    fn empty_text_keeps_one_line_height() {
        let mut m = TextMeasurer::new();
        let (w, h) = m.measure("", 16.0, 400, None);
        assert!(w.abs() < 1e-6, "empty text has zero width, got {w}");
        assert!(h > 0.0);
    }

    const ICONS: &[u8] = include_bytes!("../../byard-cli/examples/assets/fonts/ByardIcons.ttf");

    /// How many glyphs `text` shapes to in the icon font.
    fn icon_glyphs(fs: &mut FontSystem, family: &str, text: &str) -> usize {
        use glyphon::{Attrs, Buffer, Metrics, Shaping};
        let mut b = Buffer::new(fs, Metrics::new(48.0, 58.0));
        b.set_text(
            fs,
            text,
            &Attrs::new().family(Family::Name(family)),
            Shaping::Advanced,
            None,
        );
        b.shape_until_scroll(fs, false);
        b.layout_runs().next().expect("one run").glyphs.len()
    }

    /// An icon's name is a ligature: eight letters shape to one glyph the
    /// width of an em, and a misspelling is eight letters.
    #[test]
    fn an_icon_name_shapes_to_one_ligature_glyph() {
        let mut fs = new_font_system();
        let family = register_into(fs.db_mut(), &Arc::from(ICONS)).expect("the icon font parses");
        assert_eq!(icon_glyphs(&mut fs, &family, "favorite"), 1);
        assert_eq!(
            icon_glyphs(&mut fs, &family, "favoritx"),
            8,
            "a misspelt name is its letters"
        );
        let mut m = TextMeasurer::new();
        let family = m.register_family(&Arc::from(ICONS)).expect("registers");
        let (w, _) = m.measure("favorite", 48.0, 400, Some(&family));
        assert!((w - 48.0).abs() < 0.5, "an icon is an em wide, got {w}");
    }

    #[test]
    fn ligatures_tells_icon_names_from_words() {
        let font: Arc<[u8]> = Arc::from(ICONS);
        let candidates: Vec<String> = ["favorite", "home", "hello", "Home", "star", "x", "a b"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        assert_eq!(
            ligatures(&font, &candidates)
                .into_iter()
                .map(|(n, _)| n)
                .collect::<Vec<_>>(),
            vec!["favorite", "home", "star"]
        );
    }

    /// A glyph rasterizes to the same image whatever was rasterized before it.
    ///
    /// `swash` keeps one buffer of variation coordinates for every scaler its
    /// context builds, never clears it, and `cosmic-text` sets only `wght`, so
    /// a variable font scaled away from its default weight leaves its
    /// coordinates behind and the next variable font drawn through the same
    /// `SwashCache` picks them up on every other axis (dfrg/swash#149; the
    /// crate on crates.io still has it, and a `[patch]` does not reach a
    /// published `byard`). On macOS that turned the system font wider after any
    /// declared font was drawn bold, and `glyphon` then re-uploaded the wider
    /// images into slots sized for the narrow ones when its atlas grew, which
    /// is what cut every line of text into overlapping slivers.
    ///
    /// So a line with a glyph from a font that has axes is drawn by
    /// `VariationGlyphs`, never by the `SwashCache`. This draws a line the way
    /// the pipeline does, deciding with the pipeline's own question, and checks
    /// an icon-font glyph is the same before and after a bold Manrope one. With
    /// the routing off both go through the cache and the second picks up the
    /// first's weight as its `FILL`.
    #[test]
    fn a_glyph_rasterizes_the_same_after_another_variable_font() {
        use crate::encoder::variation_glyphs::VariationGlyphs;
        use glyphon::cosmic_text::SubpixelBin;
        use glyphon::{Attrs, Buffer, Metrics, RasterizeCustomGlyphRequest, Shaping, SwashCache};

        struct Drawer {
            fs: FontSystem,
            glyphs: VariationGlyphs,
            cache: SwashCache,
        }
        impl Drawer {
            /// The pixels of the first glyph of `text`, at scale 2.
            fn draw(&mut self, family: &str, text: &str, weight: u16) -> Vec<u8> {
                let scale = 2.0;
                let mut b = Buffer::new(&mut self.fs, Metrics::new(32.0, 38.0));
                b.set_text(
                    &mut self.fs,
                    text,
                    &Attrs::new()
                        .family(Family::Name(family))
                        .weight(glyphon::Weight(weight)),
                    Shaping::Advanced,
                    None,
                );
                b.shape_until_scroll(&mut self.fs, false);
                if self.glyphs.is_variable_line(&mut self.fs, &b) {
                    let mut out = Vec::new();
                    self.glyphs.build_text(
                        &mut self.fs,
                        &b,
                        (0.0, 0.0),
                        scale,
                        0,
                        &mut out,
                        &mut Vec::new(),
                    );
                    let g = out[0];
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    self.glyphs
                        .rasterize(RasterizeCustomGlyphRequest {
                            id: g.id,
                            width: (g.width * scale).round() as u16,
                            height: (g.height * scale).round() as u16,
                            x_bin: SubpixelBin::new(g.left * scale).1,
                            y_bin: SubpixelBin::new(g.top * scale).1,
                            scale,
                        })
                        .expect("the glyph rasterizes")
                        .data
                } else {
                    let glyph = b.layout_runs().next().expect("one run").glyphs[0].clone();
                    let key = glyph.physical((0.0, 0.0), scale).cache_key;
                    self.cache
                        .get_image_uncached(&mut self.fs, key)
                        .expect("the glyph rasterizes")
                        .data
                }
            }
        }

        let mut fs = new_font_system();
        let icons = register_into(fs.db_mut(), &Arc::from(ICONS)).expect("the icon font parses");
        let body = register_into(fs.db_mut(), &Arc::from(BODY)).expect("Manrope parses");
        let mut d = Drawer {
            fs,
            glyphs: crate::encoder::variation_glyphs::VariationGlyphs::default(),
            cache: SwashCache::new(),
        };
        let before = d.draw(&icons, "favorite", 400);
        let bold = d.draw(&body, "a", 800);
        let after = d.draw(&icons, "favorite", 400);
        assert!(bold.iter().any(|&v| v > 0), "the bold glyph drew something");
        assert!(
            before == after,
            "the icon glyph changed after a bold variable glyph"
        );
    }

    /// Text in the system face stays in the system face at every weight.
    ///
    /// On macOS the system face is one variable font recorded at 400, and
    /// `cosmic-text` drops candidates whose recorded weight differs from the
    /// one asked for, so `weight: medium` came out in SF Compact Rounded with
    /// its spaces taken from Apple Color Emoji (a visible gap between every
    /// word) and `weight: bold` in Menlo. Registering the system face's axis
    /// weights, as a declared variable font's are, keeps it in its own family.
    ///
    /// Only meaningful where the system face is variable; elsewhere it says so
    /// and returns.
    /// Every `FontSystem` starts from the same scanned database, and a face
    /// registered into one stays in that one: two apps' measuring and
    /// painting systems, or two tests in one process, never see each other's
    /// fonts.
    #[test]
    fn font_systems_share_the_scan_but_not_what_is_registered_later() {
        let mut first = new_font_system();
        let second = new_font_system();
        assert_eq!(
            first.db().len(),
            second.db().len(),
            "both start from the one scan"
        );

        let before = first.db().len();
        first.db_mut().load_font_data(DISPLAY.to_vec());
        assert!(first.db().len() > before, "the registration landed");
        assert_eq!(
            second.db().len(),
            before,
            "and only in the system it was registered into"
        );
        assert_eq!(
            new_font_system().db().len(),
            before,
            "nor in the cached scan a later system starts from"
        );
    }

    #[test]
    fn package_font_leaves_the_default_face_alone() {
        let mut db = glyphon::fontdb::Database::new();
        let body = register_into(&mut db, &Arc::from(BODY)).unwrap();
        // The configured sans is absent until the package registers it.
        db.set_sans_serif_family("Space Grotesk");
        let mut fs = prepare_system_fonts(FontSystem::new_with_locale_and_db("en-US".into(), db));
        let display = register_into(fs.db_mut(), &Arc::from(DISPLAY)).unwrap();
        for (text, family, expected) in [
            ("Default 0123 Rag", None, &body),
            ("Quoted 0123 Rag", Some(display.as_str()), &display),
        ] {
            let mut buffer = Buffer::new(&mut fs, Metrics::new(34.0, 41.0));
            buffer.set_text(
                &mut fs,
                text,
                &Attrs::new().family(family_of(family)),
                Shaping::Advanced,
                None,
            );
            buffer.shape_until_scroll(&mut fs, false);
            for glyph in buffer.layout_runs().next().unwrap().glyphs {
                assert_eq!(
                    &fs.db().face(glyph.font_id).unwrap().families[0].0,
                    expected
                );
            }
        }
    }

    #[test]
    fn the_system_face_answers_to_every_weight() {
        use glyphon::{Attrs, Buffer, Metrics, Shaping};

        fn families(fs: &mut FontSystem, weight: u16) -> Vec<String> {
            let mut b = Buffer::new(fs, Metrics::new(14.0, 17.0));
            b.set_text(
                fs,
                "Icon buttons",
                &Attrs::new()
                    .family(Family::SansSerif)
                    .weight(glyphon::Weight(weight)),
                Shaping::Advanced,
                None,
            );
            b.shape_until_scroll(fs, false);
            let ids: Vec<_> = b
                .layout_runs()
                .flat_map(|r| r.glyphs.iter().map(|g| g.font_id).collect::<Vec<_>>())
                .collect();
            ids.iter()
                .map(|id| {
                    fs.db()
                        .face(*id)
                        .map(|f| f.families[0].0.clone())
                        .unwrap_or_default()
                })
                .collect()
        }

        let mut fs = new_font_system();
        let regular = families(&mut fs, 400);
        let family = regular[0].clone();
        let id = fs
            .db()
            .faces()
            .find(|f| f.families[0].0 == family)
            .map(|f| f.id)
            .expect("the face");
        let variable = fs
            .db()
            .with_face_data(id, |data, index| axis_weights_of(data, index).len() > 1)
            .unwrap_or(false);
        if !variable {
            eprintln!("the system face `{family}` is not variable; skipping");
            return;
        }
        for weight in [500, 700] {
            let got = families(&mut fs, weight);
            assert!(
                got.iter().all(|f| *f == family),
                "weight {weight} left `{family}`: {got:?}"
            );
        }
    }

    /// What a measurement was before the scratch buffer: a new buffer for the
    /// one string, dropped afterwards. The reference the reused one is held to.
    fn measured_with_a_fresh_buffer(
        fs: &mut FontSystem,
        text: &str,
        font_size: f32,
        max_width: Option<f32>,
        weight: u16,
        family: Option<&str>,
    ) -> (f32, f32) {
        if !is_drawable_size(font_size) {
            return (0.0, 0.0);
        }
        let line_height = font_size * 1.2;
        let mut buffer = Buffer::new(fs, Metrics::new(font_size, line_height));
        buffer.set_size(fs, max_width, None);
        buffer.set_text(
            fs,
            text,
            &Attrs::new()
                .family(family_of(family))
                .weight(glyphon::Weight(weight)),
            Shaping::Advanced,
            None,
        );
        buffer.shape_until_scroll(fs, false);
        let (width, lines) = buffer
            .layout_runs()
            .fold((0.0_f32, 0u32), |(w, n), run| (w.max(run.line_w), n + 1));
        #[allow(clippy::cast_precision_loss)]
        let height = lines.max(1) as f32 * line_height;
        (width, height)
    }

    /// Text, size, wrap width, weight and family.
    type Case<'a> = (&'a str, f32, Option<f32>, u16, Option<&'a str>);

    /// The buffer every shaping goes through is reused, so nothing of the
    /// string before may leak into the one after: not its size, its wrap, its
    /// line breaks, its face. Each answer is compared, to the bit, with a
    /// buffer built for that string alone, in an order that moves a wrap on and
    /// off, a size up and down, a face on and off and a long text before a
    /// short one.
    #[test]
    fn a_reused_buffer_measures_like_a_fresh_one() {
        let mut m = TextMeasurer::new();
        let mut reference = new_font_system();
        let display = m.register_family(&Arc::from(DISPLAY)).expect("display");
        let body = m.register_family(&Arc::from(BODY)).expect("body");
        assert_eq!(
            register_into(reference.db_mut(), &Arc::from(DISPLAY)),
            Some(display.clone())
        );
        assert_eq!(
            register_into(reference.db_mut(), &Arc::from(BODY)),
            Some(body.clone())
        );

        let fox = "the quick brown fox jumps over the lazy dog again and again";
        let page = "a long line of text that goes on. ".repeat(300);
        assert!(page.len() > SCRATCH_RETAINS_UP_TO);
        let cases: Vec<Case<'_>> = vec![
            (fox, 16.0, None, 400, None),
            (fox, 16.0, Some(120.0), 400, None),
            ("i", 16.0, None, 400, None),
            (fox, 16.0, Some(60.0), 700, None),
            ("", 16.0, None, 400, None),
            ("two\nlines\nand a third", 14.0, None, 400, None),
            ("two\nlines\nand a third", 14.0, Some(30.0), 400, None),
            ("Aura Weather", 28.0, None, 400, Some(display.as_str())),
            ("Aura Weather", 28.0, None, 400, Some(body.as_str())),
            ("Aura Weather", 28.0, None, 400, None),
            (fox, 48.0, Some(300.0), 300, Some(body.as_str())),
            ("x", 0.0, None, 400, None),
            ("שלום עולם hello", 18.0, None, 400, None),
            ("日本語のテキスト 🙂", 18.0, Some(80.0), 400, None),
            (&page, 12.0, Some(400.0), 400, None),
            ("short after long", 12.0, None, 400, None),
            (fox, 16.0, None, 400, None),
            (fox, 16.0, Some(120.0), 400, None),
        ];
        // Twice over, in opposite orders, so every case also follows every
        // other. The cache is emptied between rounds: it is the shaping that is
        // under test, not the lookup.
        for round in 0..2 {
            m.cache.clear();
            let order: Vec<_> = if round == 0 {
                cases.iter().collect()
            } else {
                cases.iter().rev().collect()
            };
            for &&(text, size, wrap, weight, family) in &order {
                let got = m.measure_wrapped(text, size, wrap, weight, family);
                let want =
                    measured_with_a_fresh_buffer(&mut reference, text, size, wrap, weight, family);
                assert_eq!(
                    (got.0.to_bits(), got.1.to_bits()),
                    (want.0.to_bits(), want.1.to_bits()),
                    "{:?} at {size}, wrap {wrap:?}, weight {weight}, family {family:?}: \
                     reused {got:?}, fresh {want:?}",
                    &text[..text.len().min(24)],
                );
            }
        }
    }

    /// Two different keys that hash alike must not share an answer. A 64-bit
    /// hash makes that vanishingly rare, so the test forces it: both keys are
    /// filed under one hash, and each is asked for again after the other.
    #[test]
    fn keys_that_collide_never_hand_over_each_others_size() {
        let mut m = TextMeasurer::new();
        let narrow = MeasureKey {
            text: "iii",
            font_size_bits: 16.0_f32.to_bits(),
            wrap_width_bits: u32::MAX,
            weight: 400,
            family: None,
        };
        let wide = MeasureKey {
            text: "WWW",
            ..narrow
        };
        let bold_narrow = MeasureKey {
            weight: 700,
            ..narrow
        };
        let truth = |k: &MeasureKey<'_>| {
            let mut other = TextMeasurer::new();
            other.measure(k.text, 16.0, k.weight, k.family)
        };
        let (n, w, b) = (truth(&narrow), truth(&wide), truth(&bold_narrow));
        assert_ne!(n, w, "the two strings are not the same size to begin with");

        let hash = 0xdead_beef_u64;
        for round in 0..3 {
            assert_eq!(
                m.measure_keyed(hash, &narrow, 16.0, None, false),
                n,
                "round {round}"
            );
            assert_eq!(
                m.measure_keyed(hash, &wide, 16.0, None, false),
                w,
                "round {round}"
            );
            assert_eq!(
                m.measure_keyed(hash, &bold_narrow, 16.0, None, false),
                b,
                "round {round}"
            );
            assert_eq!(
                m.cache.len(),
                1,
                "one slot per hash: the collision replaces"
            );
        }
    }

    /// Ten thousand distinct strings (a clock, a counter, a stream) leave the
    /// cache under its ceiling the whole way, and a label the screen keeps
    /// showing is still cached at the end: it was never the one dropped.
    #[test]
    fn measurement_cache_is_bounded_and_keeps_what_is_in_use() {
        let mut m = TextMeasurer::new();
        let hot = m.measure("hot label", 16.0, 400, None);
        for i in 0..10_000 {
            // The screen asks for its label every frame, as layout does.
            if i % 64 == 0 {
                assert_eq!(m.measure("hot label", 16.0, 400, None), hot);
            }
            let _ = m.measure(&format!("tick-{i}"), 16.0, 400, None);
            assert!(
                m.cache.len() <= MAX_MEASURE_CACHE_ENTRIES,
                "cache exceeded its ceiling of {MAX_MEASURE_CACHE_ENTRIES}: {}",
                m.cache.len()
            );
        }
        assert!(
            m.cache.len() > MAX_MEASURE_CACHE_ENTRIES / 2,
            "eviction drops half, not everything: {}",
            m.cache.len()
        );
        let key = MeasureKey {
            text: "hot label",
            font_size_bits: 16.0_f32.to_bits(),
            wrap_width_bits: u32::MAX,
            weight: 400,
            family: None,
        };
        assert!(
            m.cache.get(&key.hash64()).is_some_and(|e| e.matches(&key)),
            "the label in use survived 10,000 other strings"
        );
    }

    /// One entry nobody has asked for since the start must not decide how much
    /// an eviction frees: a full cache of recent entries plus one ancient one
    /// still loses half, so the next miss is not another walk of the cache to
    /// free a single slot.
    #[test]
    fn an_old_entry_does_not_stop_an_eviction_freeing_half() {
        let mut m = TextMeasurer::new();
        let _ = m.measure("the first and never again", 16.0, 400, None);
        // Push the clock far from the ancient entry's access time.
        m.access_clock += 1_000_000;
        for i in 1..MAX_MEASURE_CACHE_ENTRIES {
            let _ = m.measure(&format!("n{i}"), 12.0, 400, None);
        }
        assert_eq!(m.cache.len(), MAX_MEASURE_CACHE_ENTRIES);
        let _ = m.measure("one more", 12.0, 400, None);
        assert!(
            m.cache.len() <= MAX_MEASURE_CACHE_ENTRIES / 2 + 1,
            "an eviction frees half: {} left",
            m.cache.len()
        );
    }

    #[test]
    fn pressure_trim_halves_on_moderate_and_clears_on_critical_even_when_empty() {
        let mut m = TextMeasurer::new();
        m.trim_pressure(crate::MemoryPressure::Moderate);
        m.trim_pressure(crate::MemoryPressure::Critical);
        assert_eq!(m.cache_len(), 0);

        for i in 0..20 {
            let _ = m.measure(&format!("item-{i}"), 14.0, 400, None);
        }
        assert_eq!(m.cache_len(), 20);
        m.trim_pressure(crate::MemoryPressure::Moderate);
        assert!(m.cache_len() <= 10, "moderate halves: {}", m.cache_len());
        m.trim_pressure(crate::MemoryPressure::Critical);
        assert_eq!(m.cache_len(), 0, "critical clears cache");
    }

    #[test]
    fn font_index_capture_and_reconstruct_preserves_faces_and_sans_family() {
        let mut db = glyphon::fontdb::Database::new();
        db.push_face_info(glyphon::fontdb::FaceInfo {
            id: glyphon::fontdb::ID::dummy(),
            source: glyphon::fontdb::Source::File(std::path::PathBuf::from("/tmp/demo.ttf")),
            index: 0,
            families: vec![(
                "Demo Sans".to_string(),
                glyphon::fontdb::Language::English_UnitedStates,
            )],
            post_script_name: "DemoSans-Regular".to_string(),
            style: glyphon::fontdb::Style::Normal,
            weight: glyphon::fontdb::Weight(500),
            stretch: glyphon::fontdb::Stretch::SemiExpanded,
            monospaced: false,
        });
        db.set_sans_serif_family("Demo Sans");

        let index = capture_font_index("en-US", &db).unwrap();
        assert_eq!(index.locale, "en-US");
        assert_eq!(index.generic_families[1], "Demo Sans");
        assert_eq!(index.faces.len(), 1);

        let rebuilt = reconstruct_font_db(&index).expect("rebuild");
        assert_eq!(rebuilt.len(), 1);
        assert_eq!(rebuilt.family_name(&Family::SansSerif), "Demo Sans");
        let face = rebuilt.faces().next().expect("rebuilt face");
        assert_eq!(face.weight.0, 500);
        assert_eq!(face.stretch, glyphon::fontdb::Stretch::SemiExpanded);
    }
}
