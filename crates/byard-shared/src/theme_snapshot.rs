//! Zero-copy `mmap`-able Material 3 Expressive theme snapshot (RFC-0076).
//!
//! All tables are stored as `#[repr(C)]` `bytemuck::Pod` structs sorted by
//! `(fnv1a_64(name), name)` so clients can look up color, shape, spring,
//! duration, and typography tokens in `O(log N)` directly out of a read-only
//! memory mapping with zero heap allocations.

use std::io;
use std::path::Path;

use bytemuck::{Pod, Zeroable};
use sha2::{Digest as _, Sha256};

use crate::shm::{self, ReadOnlySegment};

const MAGIC: [u8; 4] = *b"BYTH";
const VERSION: u32 = 1;

/// Computes the stable 64-bit FNV-1a hash used to sort and binary-search
/// token tables.
#[must_use]
pub const fn fnv1a_64(s: &str) -> u64 {
    let bytes = s.as_bytes();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
        i += 1;
    }
    hash
}

/// Binary header at byte offset `0` of a `BYTH` snapshot.
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct ThemeSnapshotHeader {
    /// Magic bytes `b"BYTH"`.
    pub magic: [u8; 4],
    /// Format version (`1`).
    pub version: u32,
    /// `1` if dark mode is active, `0` for light mode.
    pub dark_mode: u8,
    /// Explicit padding.
    pub pad: [u8; 3],
    /// Active Material 3 seed/accent color in ARGB32 (`0xAARRGGBB`).
    pub accent_argb: u32,
    /// Monotonic generation counter incremented on each theme update.
    pub generation: u64,
    /// Light color table byte offset and entry count.
    pub light_off: u32,
    /// Number of entries in the light color table.
    pub light_len: u32,
    /// Dark color table byte offset.
    pub dark_off: u32,
    /// Number of entries in the dark color table.
    pub dark_len: u32,
    /// Shape token table byte offset.
    pub shape_off: u32,
    /// Number of entries in the shape table.
    pub shape_len: u32,
    /// Spring token table byte offset.
    pub spring_off: u32,
    /// Number of entries in the spring table.
    pub spring_len: u32,
    /// Duration token table byte offset.
    pub duration_off: u32,
    /// Number of entries in the duration table.
    pub duration_len: u32,
    /// Typography token table byte offset.
    pub typo_off: u32,
    /// Number of entries in the typography table.
    pub typo_len: u32,
    /// UTF-8 string table byte offset.
    pub strings_off: u32,
    /// UTF-8 string table byte length.
    pub strings_len: u32,
    /// SHA-256 digest over all bytes following the header (`HEADER_SIZE..`).
    pub checksum: [u8; 32],
}

/// Serialized color token record.
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct ColorEntry {
    /// `fnv1a_64` of the token name.
    pub key_hash: u64,
    /// Linear/sRGB RGBA components in `0.0..=1.0`.
    pub rgba: [f32; 4],
    /// Byte offset into the string table.
    pub name_off: u32,
    /// Byte length of the token name.
    pub name_len: u32,
}

/// Serialized shape token record.
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct ShapeEntry {
    /// `fnv1a_64` of the token name.
    pub key_hash: u64,
    /// Corner radii `[top_left, top_right, bottom_right, bottom_left]`.
    pub radii: [f32; 4],
    /// `1` if uniform across all four corners, `0` if per-corner.
    pub uniform: u32,
    /// Byte offset into the string table.
    pub name_off: u32,
    /// Byte length of the token name.
    pub name_len: u32,
    /// Explicit alignment padding.
    pub pad: u32,
}

/// Serialized spring token record.
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct SpringEntry {
    /// `fnv1a_64` of the token name.
    pub key_hash: u64,
    /// Spring stiffness.
    pub stiffness: f32,
    /// Material damping ratio.
    pub damping_ratio: f32,
    /// Byte offset into the string table.
    pub name_off: u32,
    /// Byte length of the token name.
    pub name_len: u32,
}

/// Serialized duration token record.
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct DurationEntry {
    /// `fnv1a_64` of the token name.
    pub key_hash: u64,
    /// Duration in milliseconds.
    pub ms: u32,
    /// Byte offset into the string table.
    pub name_off: u32,
    /// Byte length of the token name.
    pub name_len: u32,
    /// Explicit alignment padding.
    pub pad: u32,
}

/// Serialized typography token record.
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct TypoEntry {
    /// `fnv1a_64` of the token name.
    pub key_hash: u64,
    /// Font size in logical pixels.
    pub size: f32,
    /// Letter tracking in logical pixels.
    pub tracking: f32,
    /// Line height in logical pixels.
    pub line_height: f32,
    /// Numeric OpenType weight (`100..=900`).
    pub weight: u16,
    /// `1` if a family name is present, `0` for system font.
    pub has_family: u16,
    /// Byte offset of family name in the string table.
    pub family_off: u32,
    /// Byte length of family name in the string table.
    pub family_len: u32,
    /// Byte offset of token name in the string table.
    pub name_off: u32,
    /// Byte length of token name in the string table.
    pub name_len: u32,
}

/// Builder for creating a `BYTH` theme snapshot.
#[derive(Debug, Clone, Default)]
pub struct ThemeSnapshotBuilder {
    /// Active dark mode flag.
    pub dark_mode: bool,
    /// Active Material 3 seed/accent ARGB32 color.
    pub accent_argb: u32,
    /// Snapshot generation counter.
    pub generation: u64,
    colors_light: Vec<(String, [f32; 4])>,
    colors_dark: Vec<(String, [f32; 4])>,
    shapes: Vec<(String, [f32; 4], bool)>,
    springs: Vec<(String, f32, f32)>,
    durations: Vec<(String, u32)>,
    typos: Vec<(String, Option<String>, f32, u16, f32, f32)>,
}

impl ThemeSnapshotBuilder {
    /// Creates a new builder with the given generation, scheme, and accent.
    #[must_use]
    pub fn new(generation: u64, dark_mode: bool, accent_argb: u32) -> Self {
        Self {
            dark_mode,
            accent_argb,
            generation,
            ..Self::default()
        }
    }

    /// Adds a light-scheme color token.
    pub fn push_light_color(&mut self, name: impl Into<String>, rgba: [f32; 4]) {
        self.colors_light.push((name.into(), rgba));
    }

    /// Adds a dark-scheme color token.
    pub fn push_dark_color(&mut self, name: impl Into<String>, rgba: [f32; 4]) {
        self.colors_dark.push((name.into(), rgba));
    }

    /// Adds a shape token.
    pub fn push_shape(&mut self, name: impl Into<String>, radii: [f32; 4], uniform: bool) {
        self.shapes.push((name.into(), radii, uniform));
    }

    /// Adds a spring token.
    pub fn push_spring(&mut self, name: impl Into<String>, stiffness: f32, damping_ratio: f32) {
        self.springs.push((name.into(), stiffness, damping_ratio));
    }

    /// Adds a duration token.
    pub fn push_duration(&mut self, name: impl Into<String>, ms: u32) {
        self.durations.push((name.into(), ms));
    }

    /// Adds a typography token.
    pub fn push_typo(
        &mut self,
        name: impl Into<String>,
        family: Option<String>,
        size: f32,
        weight: u16,
        tracking: f32,
        line_height: f32,
    ) {
        self.typos
            .push((name.into(), family, size, weight, tracking, line_height));
    }

    /// Serializes the snapshot into a checksummed, 8-byte aligned byte buffer.
    #[allow(clippy::too_many_lines)]
    #[must_use]
    pub fn build(&self) -> Vec<u8> {
        let mut strings = Vec::<u8>::new();

        let mut light_entries: Vec<ColorEntry> = self
            .colors_light
            .iter()
            .map(|(name, rgba)| {
                let (name_off, name_len) = intern_str(&mut strings, name);
                ColorEntry {
                    key_hash: fnv1a_64(name),
                    rgba: *rgba,
                    name_off,
                    name_len,
                }
            })
            .collect();
        sort_entries(&mut light_entries, &strings, |e| {
            (e.key_hash, e.name_off, e.name_len)
        });

        let mut dark_entries: Vec<ColorEntry> = self
            .colors_dark
            .iter()
            .map(|(name, rgba)| {
                let (name_off, name_len) = intern_str(&mut strings, name);
                ColorEntry {
                    key_hash: fnv1a_64(name),
                    rgba: *rgba,
                    name_off,
                    name_len,
                }
            })
            .collect();
        sort_entries(&mut dark_entries, &strings, |e| {
            (e.key_hash, e.name_off, e.name_len)
        });

        let mut shape_entries: Vec<ShapeEntry> = self
            .shapes
            .iter()
            .map(|(name, radii, uniform)| {
                let (name_off, name_len) = intern_str(&mut strings, name);
                ShapeEntry {
                    key_hash: fnv1a_64(name),
                    radii: *radii,
                    uniform: u32::from(*uniform),
                    name_off,
                    name_len,
                    pad: 0,
                }
            })
            .collect();
        sort_entries(&mut shape_entries, &strings, |e| {
            (e.key_hash, e.name_off, e.name_len)
        });

        let mut spring_entries: Vec<SpringEntry> = self
            .springs
            .iter()
            .map(|(name, stiffness, damping_ratio)| {
                let (name_off, name_len) = intern_str(&mut strings, name);
                SpringEntry {
                    key_hash: fnv1a_64(name),
                    stiffness: *stiffness,
                    damping_ratio: *damping_ratio,
                    name_off,
                    name_len,
                }
            })
            .collect();
        sort_entries(&mut spring_entries, &strings, |e| {
            (e.key_hash, e.name_off, e.name_len)
        });

        let mut duration_entries: Vec<DurationEntry> = self
            .durations
            .iter()
            .map(|(name, ms)| {
                let (name_off, name_len) = intern_str(&mut strings, name);
                DurationEntry {
                    key_hash: fnv1a_64(name),
                    ms: *ms,
                    name_off,
                    name_len,
                    pad: 0,
                }
            })
            .collect();
        sort_entries(&mut duration_entries, &strings, |e| {
            (e.key_hash, e.name_off, e.name_len)
        });

        let mut typo_entries: Vec<TypoEntry> = self
            .typos
            .iter()
            .map(|(name, family, size, weight, tracking, line_height)| {
                let (name_off, name_len) = intern_str(&mut strings, name);
                let (has_family, family_off, family_len) = match family.as_deref() {
                    Some(fam) => {
                        let (o, l) = intern_str(&mut strings, fam);
                        (1u16, o, l)
                    }
                    None => (0u16, 0, 0),
                };
                TypoEntry {
                    key_hash: fnv1a_64(name),
                    size: *size,
                    tracking: *tracking,
                    line_height: *line_height,
                    weight: *weight,
                    has_family,
                    family_off,
                    family_len,
                    name_off,
                    name_len,
                }
            })
            .collect();
        sort_entries(&mut typo_entries, &strings, |e| {
            (e.key_hash, e.name_off, e.name_len)
        });

        let header_size = std::mem::size_of::<ThemeSnapshotHeader>();
        let mut buf = vec![0u8; header_size];

        let light_off = append_aligned(&mut buf, bytemuck::cast_slice(&light_entries));
        let dark_off = append_aligned(&mut buf, bytemuck::cast_slice(&dark_entries));
        let shape_off = append_aligned(&mut buf, bytemuck::cast_slice(&shape_entries));
        let spring_off = append_aligned(&mut buf, bytemuck::cast_slice(&spring_entries));
        let duration_off = append_aligned(&mut buf, bytemuck::cast_slice(&duration_entries));
        let typo_off = append_aligned(&mut buf, bytemuck::cast_slice(&typo_entries));
        let strings_off = append_aligned(&mut buf, &strings);

        let mut header = ThemeSnapshotHeader {
            magic: MAGIC,
            version: VERSION,
            dark_mode: u8::from(self.dark_mode),
            pad: [0; 3],
            accent_argb: self.accent_argb,
            generation: self.generation,
            light_off,
            light_len: u32::try_from(light_entries.len()).unwrap_or(u32::MAX),
            dark_off,
            dark_len: u32::try_from(dark_entries.len()).unwrap_or(u32::MAX),
            shape_off,
            shape_len: u32::try_from(shape_entries.len()).unwrap_or(u32::MAX),
            spring_off,
            spring_len: u32::try_from(spring_entries.len()).unwrap_or(u32::MAX),
            duration_off,
            duration_len: u32::try_from(duration_entries.len()).unwrap_or(u32::MAX),
            typo_off,
            typo_len: u32::try_from(typo_entries.len()).unwrap_or(u32::MAX),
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

    /// Atomically writes the serialized snapshot to `path`.
    pub fn write_to(&self, path: &Path) -> io::Result<()> {
        shm::write_atomic(path, &self.build())
    }
}

fn intern_str(strings: &mut Vec<u8>, s: &str) -> (u32, u32) {
    let off = u32::try_from(strings.len()).unwrap_or(u32::MAX);
    let bytes = s.as_bytes();
    let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    strings.extend_from_slice(&bytes[..len as usize]);
    (off, len)
}

fn append_aligned(buf: &mut Vec<u8>, bytes: &[u8]) -> u32 {
    while buf.len() % 8 != 0 {
        buf.push(0);
    }
    let off = u32::try_from(buf.len()).unwrap_or(u32::MAX);
    buf.extend_from_slice(bytes);
    off
}

fn sort_entries<T>(entries: &mut [T], strings: &[u8], key: impl Fn(&T) -> (u64, u32, u32)) {
    entries.sort_by(|a, b| {
        let (ha, oa, la) = key(a);
        let (hb, ob, lb) = key(b);
        ha.cmp(&hb).then_with(|| {
            let sa = strings
                .get(oa as usize..(oa as usize).saturating_add(la as usize))
                .unwrap_or(&[]);
            let sb = strings
                .get(ob as usize..(ob as usize).saturating_add(lb as usize))
                .unwrap_or(&[]);
            sa.cmp(sb)
        })
    });
}

enum Backing {
    Mmap(ReadOnlySegment),
    Owned(Vec<u8>),
}

impl Backing {
    fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Mmap(seg) => seg.as_bytes(),
            Self::Owned(vec) => vec.as_slice(),
        }
    }
}

/// Validated, zero-copy read-only view over a `BYTH` theme snapshot.
pub struct MappedThemeSnapshot {
    backing: Backing,
    header: ThemeSnapshotHeader,
}

impl std::fmt::Debug for MappedThemeSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MappedThemeSnapshot")
            .field("generation", &self.header.generation)
            .field("dark_mode", &(self.header.dark_mode != 0))
            .field("accent_argb", &self.header.accent_argb)
            .finish_non_exhaustive()
    }
}

impl MappedThemeSnapshot {
    /// Opens and memory-maps `path` read-only, validating header, bounds, and
    /// SHA-256 checksum.
    pub fn open(path: &Path) -> io::Result<Self> {
        let seg = ReadOnlySegment::open(path)?;
        Self::from_backing(Backing::Mmap(seg))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid theme snapshot"))
    }

    /// Validates an in-memory snapshot buffer (useful for tests or sealed
    /// buffers).
    #[must_use]
    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        Self::from_backing(Backing::Owned(bytes))
    }

    fn from_backing(backing: Backing) -> Option<Self> {
        let bytes = backing.as_bytes();
        let header_size = std::mem::size_of::<ThemeSnapshotHeader>();
        if bytes.len() < header_size {
            return None;
        }
        let header: ThemeSnapshotHeader = *bytemuck::try_from_bytes(&bytes[..header_size]).ok()?;
        if header.magic != MAGIC || header.version != VERSION {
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
        // Validate every table slice and the UTF-8 string table up front.
        validate_table::<ColorEntry>(bytes, header.light_off, header.light_len)?;
        validate_table::<ColorEntry>(bytes, header.dark_off, header.dark_len)?;
        validate_table::<ShapeEntry>(bytes, header.shape_off, header.shape_len)?;
        validate_table::<SpringEntry>(bytes, header.spring_off, header.spring_len)?;
        validate_table::<DurationEntry>(bytes, header.duration_off, header.duration_len)?;
        validate_table::<TypoEntry>(bytes, header.typo_off, header.typo_len)?;
        let str_end = (header.strings_off as usize).checked_add(header.strings_len as usize)?;
        let str_bytes = bytes.get(header.strings_off as usize..str_end)?;
        std::str::from_utf8(str_bytes).ok()?;
        let snapshot = Self { backing, header };
        let names = snapshot.strings();
        macro_rules! validate_keys {
            ($entries:expr) => {{
                let mut previous = None;
                for entry in $entries {
                    let start = entry.name_off as usize;
                    let name = names.get(start..start.checked_add(entry.name_len as usize)?)?;
                    let key = (entry.key_hash, name);
                    if fnv1a_64(name) != entry.key_hash || previous.is_some_and(|prev| prev >= key)
                    {
                        return None;
                    }
                    previous = Some(key);
                }
            }};
        }
        validate_keys!(snapshot.light_colors());
        validate_keys!(snapshot.dark_colors());
        validate_keys!(snapshot.shapes());
        validate_keys!(snapshot.springs());
        validate_keys!(snapshot.durations());
        validate_keys!(snapshot.typos());
        for entry in snapshot.typos() {
            if entry.has_family != 0 {
                snapshot.string_at(entry.family_off, entry.family_len)?;
            }
        }
        Some(snapshot)
    }

    /// Snapshot generation counter.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.header.generation
    }

    /// Whether dark mode is active in this snapshot.
    #[must_use]
    pub fn dark_mode(&self) -> bool {
        self.header.dark_mode != 0
    }

    /// Active Material 3 seed/accent ARGB32 color.
    #[must_use]
    pub fn accent_argb(&self) -> u32 {
        self.header.accent_argb
    }

    /// Returns the UTF-8 string table slice.
    #[must_use]
    pub fn strings(&self) -> &str {
        let start = self.header.strings_off as usize;
        let end = start + self.header.strings_len as usize;
        let bytes = &self.backing.as_bytes()[start..end];
        std::str::from_utf8(bytes).unwrap_or("")
    }

    /// Reads a string slice by `(offset, len)` from the string table.
    #[must_use]
    pub fn string_at(&self, off: u32, len: u32) -> Option<&str> {
        let start = off as usize;
        let end = start.checked_add(len as usize)?;
        self.strings().get(start..end)
    }

    /// Returns all light color entries.
    #[must_use]
    pub fn light_colors(&self) -> &[ColorEntry] {
        table_slice(
            self.backing.as_bytes(),
            self.header.light_off,
            self.header.light_len,
        )
    }

    /// Returns all dark color entries.
    #[must_use]
    pub fn dark_colors(&self) -> &[ColorEntry] {
        table_slice(
            self.backing.as_bytes(),
            self.header.dark_off,
            self.header.dark_len,
        )
    }

    /// Returns all shape entries.
    #[must_use]
    pub fn shapes(&self) -> &[ShapeEntry] {
        table_slice(
            self.backing.as_bytes(),
            self.header.shape_off,
            self.header.shape_len,
        )
    }

    /// Returns all spring entries.
    #[must_use]
    pub fn springs(&self) -> &[SpringEntry] {
        table_slice(
            self.backing.as_bytes(),
            self.header.spring_off,
            self.header.spring_len,
        )
    }

    /// Returns all duration entries.
    #[must_use]
    pub fn durations(&self) -> &[DurationEntry] {
        table_slice(
            self.backing.as_bytes(),
            self.header.duration_off,
            self.header.duration_len,
        )
    }

    /// Returns all typography entries.
    #[must_use]
    pub fn typos(&self) -> &[TypoEntry] {
        table_slice(
            self.backing.as_bytes(),
            self.header.typo_off,
            self.header.typo_len,
        )
    }

    /// Zero-copy `O(log N)` color lookup for the requested scheme.
    #[must_use]
    pub fn color(&self, dark: bool, name: &str) -> Option<[f32; 4]> {
        let slice = if dark {
            self.dark_colors()
        } else {
            self.light_colors()
        };
        let entry = binary_search_entry(slice, self.strings(), name, |e| {
            (e.key_hash, e.name_off, e.name_len)
        })?;
        Some(entry.rgba)
    }

    /// Zero-copy `O(log N)` shape lookup: returns `(radii, uniform)`.
    #[must_use]
    pub fn shape(&self, name: &str) -> Option<([f32; 4], bool)> {
        let entry = binary_search_entry(self.shapes(), self.strings(), name, |e| {
            (e.key_hash, e.name_off, e.name_len)
        })?;
        Some((entry.radii, entry.uniform != 0))
    }

    /// Zero-copy `O(log N)` spring lookup: returns `(stiffness, damping_ratio)`.
    #[must_use]
    pub fn spring(&self, name: &str) -> Option<(f32, f32)> {
        let entry = binary_search_entry(self.springs(), self.strings(), name, |e| {
            (e.key_hash, e.name_off, e.name_len)
        })?;
        Some((entry.stiffness, entry.damping_ratio))
    }

    /// Zero-copy `O(log N)` duration lookup in milliseconds.
    #[must_use]
    pub fn duration(&self, name: &str) -> Option<u32> {
        let entry = binary_search_entry(self.durations(), self.strings(), name, |e| {
            (e.key_hash, e.name_off, e.name_len)
        })?;
        Some(entry.ms)
    }

    /// Zero-copy `O(log N)` typography lookup.
    #[must_use]
    pub fn typo(&self, name: &str) -> Option<(Option<&str>, f32, u16, f32, f32)> {
        let entry = binary_search_entry(self.typos(), self.strings(), name, |e| {
            (e.key_hash, e.name_off, e.name_len)
        })?;
        let family = if entry.has_family != 0 {
            self.string_at(entry.family_off, entry.family_len)
        } else {
            None
        };
        Some((
            family,
            entry.size,
            entry.weight,
            entry.tracking,
            entry.line_height,
        ))
    }
}

fn validate_table<T: Pod>(bytes: &[u8], off: u32, count: u32) -> Option<()> {
    let byte_len = (count as usize).checked_mul(std::mem::size_of::<T>())?;
    let start = off as usize;
    let end = start.checked_add(byte_len)?;
    let slice = bytes.get(start..end)?;
    bytemuck::try_cast_slice::<u8, T>(slice).ok()?;
    Some(())
}

fn table_slice<T: Pod>(bytes: &[u8], off: u32, count: u32) -> &[T] {
    let byte_len = (count as usize) * std::mem::size_of::<T>();
    let start = off as usize;
    let end = start + byte_len;
    bytemuck::try_cast_slice::<u8, T>(&bytes[start..end]).unwrap_or(&[])
}

fn binary_search_entry<'a, T>(
    slice: &'a [T],
    strings: &str,
    name: &str,
    key: impl Fn(&T) -> (u64, u32, u32),
) -> Option<&'a T> {
    let target_hash = fnv1a_64(name);
    let idx = slice
        .binary_search_by(|entry| {
            let (h, off, len) = key(entry);
            h.cmp(&target_hash).then_with(|| {
                let s = strings
                    .get(off as usize..(off as usize).saturating_add(len as usize))
                    .unwrap_or("");
                s.cmp(name)
            })
        })
        .ok()?;
    slice.get(idx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_copy_mmap_round_trip_and_tamper_detection() {
        let mut b = ThemeSnapshotBuilder::new(7, true, 0xFF67_50A4);
        b.push_light_color("primary", [0.4, 0.31, 0.64, 1.0]);
        b.push_dark_color("primary", [0.81, 0.74, 1.0, 1.0]);
        b.push_shape("cornerLg", [16.0; 4], true);
        b.push_shape("ticket", [16.0, 16.0, 0.0, 16.0], false);
        b.push_spring("springSpatialDefault", 380.0, 0.8);
        b.push_duration("durationMedium1", 250);
        b.push_typo(
            "bodyLarge",
            Some("Roboto".to_string()),
            16.0,
            400,
            0.5,
            24.0,
        );

        let dir = std::env::temp_dir().join(format!("byard-th-test-{}", std::process::id()));
        let path = dir.join("theme.byth");
        b.write_to(&path).expect("write snapshot");

        let mapped = MappedThemeSnapshot::open(&path).expect("open mmap snapshot");
        assert_eq!(mapped.generation(), 7);
        assert!(mapped.dark_mode());
        assert_eq!(mapped.accent_argb(), 0xFF67_50A4);
        assert_eq!(mapped.color(false, "primary"), Some([0.4, 0.31, 0.64, 1.0]));
        assert_eq!(mapped.color(true, "primary"), Some([0.81, 0.74, 1.0, 1.0]));
        assert_eq!(mapped.shape("cornerLg"), Some(([16.0; 4], true)));
        assert_eq!(
            mapped.shape("ticket"),
            Some(([16.0, 16.0, 0.0, 16.0], false))
        );
        assert_eq!(mapped.spring("springSpatialDefault"), Some((380.0, 0.8)));
        assert_eq!(mapped.duration("durationMedium1"), Some(250));
        assert_eq!(
            mapped.typo("bodyLarge"),
            Some((Some("Roboto"), 16.0, 400, 0.5, 24.0))
        );

        // Tampering with a byte must fail checksum verification.
        let mut raw = std::fs::read(&path).expect("read raw");
        let last = raw.len() - 1;
        raw[last] ^= 0xFF;
        assert!(MappedThemeSnapshot::from_bytes(raw).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
