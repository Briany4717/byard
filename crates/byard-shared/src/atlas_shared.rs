//! Zero-copy shared glyph and MSDF icon atlases with side-channel mitigation
//! (RFC-0076 Phase 2).
//!
//! To prevent cross-application typing/language side-channels, only standard
//! ASCII printable (`U+0020..=U+007E`) and Latin-1 Supplement
//! (`U+00A0..=U+00FF`) codepoints are admitted into the shared glyph atlas.
//! Rare scripts, CJK, emoji, private-use ligatures, and app-embedded fonts
//! stay strictly inside each process's private memory.

use std::io;
use std::ops::RangeInclusive;
use std::path::Path;

use bytemuck::{Pod, Zeroable};
use sha2::{Digest as _, Sha256};

use crate::shm::{self, ReadOnlySegment};
use crate::theme_snapshot::fnv1a_64;

const GLYPH_MAGIC: [u8; 4] = *b"BYGA";
const ICON_MAGIC: [u8; 4] = *b"BYIA";
const VERSION: u32 = 1;

/// Standard Unicode blocks permitted in the shared glyph atlas.
pub const STANDARD_UNICODE_RANGES: &[RangeInclusive<u32>] = &[0x0020..=0x007E, 0x00A0..=0x00FF];

/// Returns `true` if `ch` is in a standard range permitted in the shared glyph
/// atlas.
#[must_use]
pub fn is_shareable_codepoint(ch: char) -> bool {
    let cp = u32::from(ch);
    STANDARD_UNICODE_RANGES.iter().any(|r| r.contains(&cp))
}

/// Binary header for a `BYGA` shared glyph atlas.
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct SharedGlyphAtlasHeader {
    /// Magic bytes `b"BYGA"`.
    pub magic: [u8; 4],
    /// Format version (`1`).
    pub version: u32,
    /// Monotonic generation counter.
    pub generation: u64,
    /// Atlas texture width in texels.
    pub width: u32,
    /// Atlas texture height in texels.
    pub height: u32,
    /// Number of [`SharedGlyphEntry`] records immediately after the header.
    pub entry_count: u32,
    /// Byte offset of the alpha8 pixel buffer.
    pub pixel_offset: u32,
    /// Byte length of the alpha8 pixel buffer (`width * height`).
    pub pixel_len: u32,
    /// Explicit alignment padding.
    pub pad: u32,
    /// SHA-256 digest over all bytes following the header.
    pub checksum: [u8; 32],
}

/// One rasterized glyph entry in the shared glyph atlas.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
#[repr(C)]
pub struct SharedGlyphEntry {
    /// `fnv1a_64` of the canonical font family/postscript key.
    pub font_hash: u64,
    /// Unicode scalar value (guaranteed to satisfy [`is_shareable_codepoint`]).
    pub codepoint: u32,
    /// Quantized font size in 1/256 px units.
    pub size_q8: u16,
    /// Explicit alignment padding.
    pub pad: u16,
    /// Atlas X coordinate in texels.
    pub x: u16,
    /// Atlas Y coordinate in texels.
    pub y: u16,
    /// Glyph bitmap width in texels.
    pub w: u16,
    /// Glyph bitmap height in texels.
    pub h: u16,
    /// Horizontal bearing left in pixels.
    pub left: i16,
    /// Vertical bearing top in pixels.
    pub top: i16,
    /// Horizontal advance in 1/256 px units.
    pub advance_q8: u16,
    /// Explicit alignment padding.
    pub pad2: u16,
}

/// Builder for a `BYGA` shared glyph atlas.
#[derive(Debug, Clone)]
pub struct SharedGlyphAtlasBuilder {
    generation: u64,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    entries: Vec<SharedGlyphEntry>,
}

impl SharedGlyphAtlasBuilder {
    /// Creates an empty alpha8 glyph atlas of `width` by `height` texels.
    #[must_use]
    pub fn new(generation: u64, width: u32, height: u32) -> Self {
        let len = (width as usize).saturating_mul(height as usize);
        Self {
            generation,
            width,
            height,
            pixels: vec![0u8; len],
            entries: Vec::new(),
        }
    }

    /// Attempts to insert a glyph into the shared atlas.
    ///
    /// Returns `false` (and performs no insertion) if `ch` fails
    /// [`is_shareable_codepoint`] or if the rectangle overflows the atlas.
    #[allow(clippy::too_many_arguments)]
    pub fn insert(
        &mut self,
        font_key: &str,
        ch: char,
        size_q8: u16,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        left: i16,
        top: i16,
        advance_q8: u16,
        glyph_alpha: &[u8],
    ) -> bool {
        if !is_shareable_codepoint(ch) {
            return false;
        }
        let expected_len = usize::from(w) * usize::from(h);
        if glyph_alpha.len() != expected_len {
            return false;
        }
        let max_x = u32::from(x) + u32::from(w);
        let max_y = u32::from(y) + u32::from(h);
        if max_x > self.width || max_y > self.height {
            return false;
        }
        for row in 0..usize::from(h) {
            let dst_y = usize::from(y) + row;
            let dst_start = dst_y * (self.width as usize) + usize::from(x);
            let src_start = row * usize::from(w);
            self.pixels[dst_start..dst_start + usize::from(w)]
                .copy_from_slice(&glyph_alpha[src_start..src_start + usize::from(w)]);
        }
        self.entries.push(SharedGlyphEntry {
            font_hash: fnv1a_64(font_key),
            codepoint: u32::from(ch),
            size_q8,
            pad: 0,
            x,
            y,
            w,
            h,
            left,
            top,
            advance_q8,
            pad2: 0,
        });
        true
    }

    /// Serializes the glyph atlas into a checksummed, 8-byte aligned buffer.
    #[must_use]
    pub fn build(&self) -> Vec<u8> {
        let mut sorted = self.entries.clone();
        sorted.sort_by_key(|e| (e.font_hash, e.codepoint, e.size_q8));

        let header_size = std::mem::size_of::<SharedGlyphAtlasHeader>();
        let mut buf = vec![0u8; header_size];
        buf.extend_from_slice(bytemuck::cast_slice(&sorted));
        while buf.len() % 8 != 0 {
            buf.push(0);
        }
        let pixel_offset = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        buf.extend_from_slice(&self.pixels);

        let mut header = SharedGlyphAtlasHeader {
            magic: GLYPH_MAGIC,
            version: VERSION,
            generation: self.generation,
            width: self.width,
            height: self.height,
            entry_count: u32::try_from(sorted.len()).unwrap_or(u32::MAX),
            pixel_offset,
            pixel_len: u32::try_from(self.pixels.len()).unwrap_or(u32::MAX),
            pad: 0,
            checksum: [0; 32],
        };
        header.checksum = Sha256::new()
            .chain_update(bytemuck::bytes_of(&header))
            .chain_update(&buf[header_size..])
            .finalize()
            .into();
        buf[..header_size].copy_from_slice(bytemuck::bytes_of(&header));
        buf
    }

    /// Atomically writes the glyph atlas to `path`.
    pub fn write_to(&self, path: &Path) -> io::Result<()> {
        shm::write_atomic(path, &self.build())
    }
}

enum AtlasBacking {
    Mmap(ReadOnlySegment),
    Owned(Vec<u8>),
}

impl AtlasBacking {
    fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Mmap(s) => s.as_bytes(),
            Self::Owned(v) => v.as_slice(),
        }
    }
}

/// Validated, zero-copy read-only view over a `BYGA` shared glyph atlas.
pub struct MappedGlyphAtlas {
    backing: AtlasBacking,
    header: SharedGlyphAtlasHeader,
}

impl std::fmt::Debug for MappedGlyphAtlas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MappedGlyphAtlas")
            .field("generation", &self.header.generation)
            .field("width", &self.header.width)
            .field("height", &self.header.height)
            .field("entries", &self.header.entry_count)
            .finish_non_exhaustive()
    }
}

impl MappedGlyphAtlas {
    /// Opens and memory-maps a `BYGA` glyph atlas read-only.
    pub fn open(path: &Path) -> io::Result<Self> {
        let seg = ReadOnlySegment::open(path)?;
        Self::from_backing(AtlasBacking::Mmap(seg))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid glyph atlas"))
    }

    /// Validates an in-memory `BYGA` buffer.
    #[must_use]
    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        Self::from_backing(AtlasBacking::Owned(bytes))
    }

    fn from_backing(backing: AtlasBacking) -> Option<Self> {
        let bytes = backing.as_bytes();
        let header_size = std::mem::size_of::<SharedGlyphAtlasHeader>();
        if bytes.len() < header_size {
            return None;
        }
        let header: SharedGlyphAtlasHeader =
            *bytemuck::try_from_bytes(&bytes[..header_size]).ok()?;
        if header.magic != GLYPH_MAGIC || header.version != VERSION {
            return None;
        }
        let mut unsigned = header;
        unsigned.checksum = [0; 32];
        let actual: [u8; 32] = Sha256::new()
            .chain_update(bytemuck::bytes_of(&unsigned))
            .chain_update(&bytes[header_size..])
            .finalize()
            .into();
        if header.checksum != actual {
            return None;
        }
        let entries_len =
            (header.entry_count as usize).checked_mul(std::mem::size_of::<SharedGlyphEntry>())?;
        let entries_end = header_size.checked_add(entries_len)?;
        let entries_slice = bytes.get(header_size..entries_end)?;
        let entries = bytemuck::try_cast_slice::<u8, SharedGlyphEntry>(entries_slice).ok()?;
        if !entries.iter().all(|e| {
            char::from_u32(e.codepoint).is_some_and(is_shareable_codepoint)
                && u32::from(e.x) + u32::from(e.w) <= header.width
                && u32::from(e.y) + u32::from(e.h) <= header.height
        }) {
            return None;
        }
        let px_start = header.pixel_offset as usize;
        let px_end = px_start.checked_add(header.pixel_len as usize)?;
        let expected_px = (header.width as usize).checked_mul(header.height as usize)?;
        if px_start < entries_end
            || header.pixel_len as usize != expected_px
            || bytes.get(px_start..px_end).is_none()
        {
            return None;
        }
        Some(Self { backing, header })
    }

    /// Atlas generation counter.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.header.generation
    }

    /// Atlas dimensions `(width, height)` in texels.
    #[must_use]
    pub fn dimensions(&self) -> (u32, u32) {
        (self.header.width, self.header.height)
    }

    /// Sorted glyph entries slice.
    #[must_use]
    pub fn entries(&self) -> &[SharedGlyphEntry] {
        let header_size = std::mem::size_of::<SharedGlyphAtlasHeader>();
        let entries_len =
            (self.header.entry_count as usize) * std::mem::size_of::<SharedGlyphEntry>();
        bytemuck::try_cast_slice::<u8, SharedGlyphEntry>(
            &self.backing.as_bytes()[header_size..header_size + entries_len],
        )
        .unwrap_or(&[])
    }

    /// Alpha8 pixel buffer (`width * height` bytes).
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        let start = self.header.pixel_offset as usize;
        let end = start + self.header.pixel_len as usize;
        &self.backing.as_bytes()[start..end]
    }

    /// Zero-copy `O(log N)` glyph lookup.
    #[must_use]
    pub fn lookup(&self, font_key: &str, ch: char, size_q8: u16) -> Option<&SharedGlyphEntry> {
        if !is_shareable_codepoint(ch) {
            return None;
        }
        let target = (fnv1a_64(font_key), u32::from(ch), size_q8);
        let entries = self.entries();
        let idx = entries
            .binary_search_by_key(&target, |e| (e.font_hash, e.codepoint, e.size_q8))
            .ok()?;
        entries.get(idx)
    }
}

/// Binary header for a `BYIA` shared MSDF icon atlas.
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct SharedIconAtlasHeader {
    /// Magic bytes `b"BYIA"`.
    pub magic: [u8; 4],
    /// Format version (`1`).
    pub version: u32,
    /// Monotonic generation counter.
    pub generation: u64,
    /// Atlas width in texels.
    pub width: u32,
    /// Atlas height in texels.
    pub height: u32,
    /// MSDF distance range in 1/256 texel units.
    pub px_range_q8: u32,
    /// Number of [`SharedIconEntry`] records immediately after the header.
    pub entry_count: u32,
    /// Byte offset of RGBA8 MSDF pixel data.
    pub pixel_offset: u32,
    /// Byte length of RGBA8 MSDF pixel data (`width * height * 4`).
    pub pixel_len: u32,
    /// Byte offset of UTF-8 icon name table.
    pub strings_off: u32,
    /// Byte length of UTF-8 icon name table.
    pub strings_len: u32,
    /// SHA-256 digest over all bytes following the header.
    pub checksum: [u8; 32],
}

/// One MSDF icon cell in the shared icon atlas.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
#[repr(C)]
pub struct SharedIconEntry {
    /// `fnv1a_64` of the icon name.
    pub name_hash: u64,
    /// Cell X coordinate in texels.
    pub x: u16,
    /// Cell Y coordinate in texels.
    pub y: u16,
    /// Cell width in texels.
    pub w: u16,
    /// Cell height in texels.
    pub h: u16,
    /// Byte offset of icon name in string table.
    pub name_off: u32,
    /// Byte length of icon name in string table.
    pub name_len: u32,
}

/// Builder for a `BYIA` shared MSDF icon atlas.
#[derive(Debug, Clone)]
pub struct SharedIconAtlasBuilder {
    generation: u64,
    width: u32,
    height: u32,
    px_range_q8: u32,
    pixels: Vec<u8>,
    entries: Vec<(String, u16, u16, u16, u16)>,
}

impl SharedIconAtlasBuilder {
    /// Creates an empty RGBA8 MSDF icon atlas.
    #[must_use]
    pub fn new(generation: u64, width: u32, height: u32, px_range_q8: u32) -> Self {
        let len = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        Self {
            generation,
            width,
            height,
            px_range_q8,
            pixels: vec![0u8; len],
            entries: Vec::new(),
        }
    }

    /// Inserts an RGBA8 MSDF icon cell into the atlas.
    pub fn insert(
        &mut self,
        name: impl Into<String>,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        rgba: &[u8],
    ) -> bool {
        let expected_len = usize::from(w) * usize::from(h) * 4;
        if rgba.len() != expected_len {
            return false;
        }
        let max_x = u32::from(x) + u32::from(w);
        let max_y = u32::from(y) + u32::from(h);
        if max_x > self.width || max_y > self.height {
            return false;
        }
        let row_bytes = usize::from(w) * 4;
        for row in 0..usize::from(h) {
            let dst_y = usize::from(y) + row;
            let dst_start = (dst_y * (self.width as usize) + usize::from(x)) * 4;
            let src_start = row * row_bytes;
            self.pixels[dst_start..dst_start + row_bytes]
                .copy_from_slice(&rgba[src_start..src_start + row_bytes]);
        }
        self.entries.push((name.into(), x, y, w, h));
        true
    }

    /// Serializes the icon atlas into a checksummed, 8-byte aligned buffer.
    #[must_use]
    pub fn build(&self) -> Vec<u8> {
        let mut strings = Vec::new();
        let mut records: Vec<SharedIconEntry> = self
            .entries
            .iter()
            .map(|(name, x, y, w, h)| {
                let off = u32::try_from(strings.len()).unwrap_or(u32::MAX);
                let bytes = name.as_bytes();
                let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
                strings.extend_from_slice(&bytes[..len as usize]);
                SharedIconEntry {
                    name_hash: fnv1a_64(name),
                    x: *x,
                    y: *y,
                    w: *w,
                    h: *h,
                    name_off: off,
                    name_len: len,
                }
            })
            .collect();

        records.sort_by(|a, b| {
            a.name_hash.cmp(&b.name_hash).then_with(|| {
                let sa = &strings[a.name_off as usize..(a.name_off + a.name_len) as usize];
                let sb = &strings[b.name_off as usize..(b.name_off + b.name_len) as usize];
                sa.cmp(sb)
            })
        });

        let header_size = std::mem::size_of::<SharedIconAtlasHeader>();
        let mut buf = vec![0u8; header_size];
        buf.extend_from_slice(bytemuck::cast_slice(&records));
        while buf.len() % 8 != 0 {
            buf.push(0);
        }
        let pixel_offset = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        buf.extend_from_slice(&self.pixels);
        let strings_off = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        buf.extend_from_slice(&strings);

        let mut header = SharedIconAtlasHeader {
            magic: ICON_MAGIC,
            version: VERSION,
            generation: self.generation,
            width: self.width,
            height: self.height,
            px_range_q8: self.px_range_q8,
            entry_count: u32::try_from(records.len()).unwrap_or(u32::MAX),
            pixel_offset,
            pixel_len: u32::try_from(self.pixels.len()).unwrap_or(u32::MAX),
            strings_off,
            strings_len: u32::try_from(strings.len()).unwrap_or(u32::MAX),
            checksum: [0; 32],
        };
        header.checksum = Sha256::new()
            .chain_update(bytemuck::bytes_of(&header))
            .chain_update(&buf[header_size..])
            .finalize()
            .into();
        buf[..header_size].copy_from_slice(bytemuck::bytes_of(&header));
        buf
    }

    /// Atomically writes the icon atlas to `path`.
    pub fn write_to(&self, path: &Path) -> io::Result<()> {
        shm::write_atomic(path, &self.build())
    }
}

/// Validated, zero-copy read-only view over a `BYIA` shared MSDF icon atlas.
pub struct MappedIconAtlas {
    backing: AtlasBacking,
    header: SharedIconAtlasHeader,
}

impl std::fmt::Debug for MappedIconAtlas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MappedIconAtlas")
            .field("generation", &self.header.generation)
            .field("width", &self.header.width)
            .field("height", &self.header.height)
            .field("entries", &self.header.entry_count)
            .finish_non_exhaustive()
    }
}

impl MappedIconAtlas {
    /// Opens and memory-maps a `BYIA` icon atlas read-only.
    pub fn open(path: &Path) -> io::Result<Self> {
        let seg = ReadOnlySegment::open(path)?;
        Self::from_backing(AtlasBacking::Mmap(seg))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid icon atlas"))
    }

    /// Validates an in-memory `BYIA` buffer.
    #[must_use]
    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        Self::from_backing(AtlasBacking::Owned(bytes))
    }

    fn from_backing(backing: AtlasBacking) -> Option<Self> {
        let bytes = backing.as_bytes();
        let header_size = std::mem::size_of::<SharedIconAtlasHeader>();
        if bytes.len() < header_size {
            return None;
        }
        let header: SharedIconAtlasHeader =
            *bytemuck::try_from_bytes(&bytes[..header_size]).ok()?;
        if header.magic != ICON_MAGIC || header.version != VERSION {
            return None;
        }
        let mut unsigned = header;
        unsigned.checksum = [0; 32];
        let actual: [u8; 32] = Sha256::new()
            .chain_update(bytemuck::bytes_of(&unsigned))
            .chain_update(&bytes[header_size..])
            .finalize()
            .into();
        if header.checksum != actual {
            return None;
        }
        let entries_len =
            (header.entry_count as usize).checked_mul(std::mem::size_of::<SharedIconEntry>())?;
        let entries_end = header_size.checked_add(entries_len)?;
        let entries_slice = bytes.get(header_size..entries_end)?;
        let entries = bytemuck::try_cast_slice::<u8, SharedIconEntry>(entries_slice).ok()?;

        let px_start = header.pixel_offset as usize;
        let px_end = px_start.checked_add(header.pixel_len as usize)?;
        let expected_px = (header.width as usize)
            .checked_mul(header.height as usize)?
            .checked_mul(4)?;
        if px_start < entries_end
            || header.pixel_len as usize != expected_px
            || bytes.get(px_start..px_end).is_none()
        {
            return None;
        }
        let str_start = header.strings_off as usize;
        let str_end = str_start.checked_add(header.strings_len as usize)?;
        let str_bytes = bytes.get(str_start..str_end)?;
        let names = std::str::from_utf8(str_bytes).ok()?;
        if str_start < px_end {
            return None;
        }
        for entry in entries {
            let start = entry.name_off as usize;
            let end = start.checked_add(entry.name_len as usize)?;
            if fnv1a_64(names.get(start..end)?) != entry.name_hash
                || u32::from(entry.x) + u32::from(entry.w) > header.width
                || u32::from(entry.y) + u32::from(entry.h) > header.height
            {
                return None;
            }
        }
        Some(Self { backing, header })
    }

    /// Atlas generation counter.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.header.generation
    }

    /// Atlas dimensions `(width, height)` in texels.
    #[must_use]
    pub fn dimensions(&self) -> (u32, u32) {
        (self.header.width, self.header.height)
    }

    /// Sorted icon entries slice.
    #[must_use]
    pub fn entries(&self) -> &[SharedIconEntry] {
        let header_size = std::mem::size_of::<SharedIconAtlasHeader>();
        let entries_len =
            (self.header.entry_count as usize) * std::mem::size_of::<SharedIconEntry>();
        bytemuck::try_cast_slice::<u8, SharedIconEntry>(
            &self.backing.as_bytes()[header_size..header_size + entries_len],
        )
        .unwrap_or(&[])
    }

    /// RGBA8 MSDF pixel buffer.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        let start = self.header.pixel_offset as usize;
        let end = start + self.header.pixel_len as usize;
        &self.backing.as_bytes()[start..end]
    }

    fn strings(&self) -> &str {
        let start = self.header.strings_off as usize;
        let end = start + self.header.strings_len as usize;
        let raw: &[u8] = self.backing.as_bytes();
        std::str::from_utf8(&raw[start..end]).unwrap_or("")
    }

    /// Zero-copy `O(log N)` icon lookup by name.
    #[must_use]
    pub fn lookup(&self, name: &str) -> Option<&SharedIconEntry> {
        let target_hash = fnv1a_64(name);
        let entries = self.entries();
        let strings = self.strings();
        let idx = entries
            .binary_search_by(|e| {
                e.name_hash.cmp(&target_hash).then_with(|| {
                    let s = strings
                        .get(e.name_off as usize..(e.name_off as usize) + (e.name_len as usize))
                        .unwrap_or("");
                    s.cmp(name)
                })
            })
            .ok()?;
        entries.get(idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_atlas_side_channel_filter_and_round_trip() {
        let mut builder = SharedGlyphAtlasBuilder::new(3, 16, 16);
        assert!(is_shareable_codepoint('A'));
        assert!(is_shareable_codepoint('ñ'));
        assert!(!is_shareable_codepoint('漢'));
        assert!(!is_shareable_codepoint('🔥'));
        assert!(!is_shareable_codepoint('\u{E000}'));

        assert!(!builder.insert(
            "System",
            '漢',
            16 << 8,
            0,
            0,
            2,
            2,
            0,
            2,
            10 << 8,
            &[1, 2, 3, 4]
        ));
        assert!(!builder.insert(
            "System",
            '🔥',
            16 << 8,
            0,
            0,
            2,
            2,
            0,
            2,
            10 << 8,
            &[1, 2, 3, 4]
        ));
        assert!(builder.insert(
            "System",
            'A',
            16 << 8,
            1,
            1,
            2,
            2,
            0,
            2,
            10 << 8,
            &[10, 20, 30, 40]
        ));

        let dir = std::env::temp_dir().join(format!("byard-ga-test-{}", std::process::id()));
        let path = dir.join("glyphs.byga");
        builder.write_to(&path).expect("write glyph atlas");

        let mapped = MappedGlyphAtlas::open(&path).expect("open glyph atlas");
        assert_eq!(mapped.generation(), 3);
        let entry = mapped.lookup("System", 'A', 16 << 8).expect("lookup 'A'");
        assert_eq!((entry.x, entry.y, entry.w, entry.h), (1, 1, 2, 2));
        assert_eq!(mapped.lookup("System", '漢', 16 << 8), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn icon_atlas_mmap_round_trip() {
        let mut builder = SharedIconAtlasBuilder::new(5, 8, 8, 4 << 8);
        let cell = vec![128u8; 2 * 2 * 4];
        assert!(builder.insert("home", 2, 3, 2, 2, &cell));

        let dir = std::env::temp_dir().join(format!("byard-ia-test-{}", std::process::id()));
        let path = dir.join("icons.byia");
        builder.write_to(&path).expect("write icon atlas");

        let mapped = MappedIconAtlas::open(&path).expect("open icon atlas");
        assert_eq!(mapped.generation(), 5);
        let entry = mapped.lookup("home").expect("lookup home");
        assert_eq!((entry.x, entry.y, entry.w, entry.h), (2, 3, 2, 2));
        assert_eq!(mapped.lookup("missing"), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
