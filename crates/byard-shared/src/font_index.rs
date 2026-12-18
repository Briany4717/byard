//! Binary system font index cache (RFC-0076 Phase 1).
//!
//! Stores scanned `fontdb::FaceInfo` metadata alongside parent directory
//! `(mtime, entry_count)` fingerprints so subsequent launches skip scanning
//! system font directories and re-parsing OpenType tables.

use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use sha2::{Digest as _, Sha256};

use crate::{paths, shm};

const MAGIC: [u8; 4] = *b"BYFI";
const VERSION: u32 = 2;
const HEADER_LEN: usize = 4 + 4 + 32;

/// Directory freshness fingerprint `(path, mtime, entry_count)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirFingerprint {
    /// Directory path on disk.
    pub path: PathBuf,
    /// Modification timestamp seconds since Unix epoch.
    pub mtime_secs: u64,
    /// Modification timestamp sub-second nanoseconds.
    pub mtime_nanos: u32,
    /// Number of immediate entries in the directory.
    pub entry_count: u32,
    /// Digest of entry names and file metadata, including in-place replacements.
    pub digest: [u8; 32],
}

impl DirFingerprint {
    /// Captures the current modification time and entry count of `path`.
    #[must_use]
    pub fn capture(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(path).ok()? {
            let entry = entry.ok()?;
            let metadata = entry.metadata().ok()?;
            let mut record = entry.file_name().to_str()?.as_bytes().to_vec();
            record.push(0);
            record.push(u8::from(metadata.is_dir()));
            if !metadata.is_dir() {
                let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
                record.extend_from_slice(&metadata.len().to_le_bytes());
                record.extend_from_slice(&modified.as_secs().to_le_bytes());
                record.extend_from_slice(&modified.subsec_nanos().to_le_bytes());
            }
            entries.push(record);
        }
        entries.sort_unstable();
        let mut hash = Sha256::new();
        for entry in &entries {
            hash.update((entry.len() as u64).to_le_bytes());
            hash.update(entry);
        }
        let digest = hash.finalize().into();
        let count = entries.len();
        let entry_count = u32::try_from(count).unwrap_or(u32::MAX);
        Some(Self {
            path: path.to_path_buf(),
            mtime_secs: modified.as_secs(),
            mtime_nanos: modified.subsec_nanos(),
            entry_count,
            digest,
        })
    }

    /// Returns `true` if `path` still has the same mtime and entry count.
    #[must_use]
    pub fn matches_disk(&self) -> bool {
        Self::capture(&self.path).is_some_and(|now| now == *self)
    }
}

/// Font style tag matching `fontdb::Style`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FontStyleTag {
    /// Upright normal face.
    Normal = 0,
    /// True italic face.
    Italic = 1,
    /// Slanted oblique face.
    Oblique = 2,
}

impl FontStyleTag {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Normal),
            1 => Some(Self::Italic),
            2 => Some(Self::Oblique),
            _ => None,
        }
    }
}

/// Cached metadata for one font face backed by a file on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedFace {
    /// Font file path on disk.
    pub path: PathBuf,
    /// Face index inside a collection (`.ttc`/`.otc`), `0` for single fonts.
    pub face_index: u32,
    /// OpenType `PostScript` name.
    pub post_script_name: String,
    /// Family names and OpenType Windows language IDs.
    pub families: Vec<(String, u16)>,
    /// Normal, italic, or oblique.
    pub style: FontStyleTag,
    /// CSS/OpenType weight (`100..=900`).
    pub weight: u16,
    /// OpenType width/stretch class (`1..=9`).
    pub stretch: u16,
    /// Whether the face is monospaced.
    pub monospaced: bool,
}

/// Cached system font database index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontIndex {
    /// System locale string (e.g. `"en-US"`).
    pub locale: String,
    /// Resolved serif, sans-serif, cursive, fantasy and monospace families.
    pub generic_families: [String; 5],
    /// Parent directory fingerprints checked for staleness.
    pub dirs: Vec<DirFingerprint>,
    /// All indexed file-backed font faces.
    pub faces: Vec<IndexedFace>,
}

impl FontIndex {
    /// Returns the default cache file path, if the user cache directory is
    /// available.
    #[must_use]
    pub fn default_path() -> Option<PathBuf> {
        paths::cache_dir().map(|d| d.join("font-index-v2.byfi"))
    }

    /// Returns `true` if every recorded font directory still matches disk.
    #[must_use]
    pub fn is_fresh(&self) -> bool {
        !self.dirs.is_empty() && self.dirs.iter().all(DirFingerprint::matches_disk)
    }

    /// Loads and verifies the default cache file.
    #[must_use]
    pub fn load_default() -> Option<Self> {
        Self::load_from(&Self::default_path()?)
    }

    /// Atomically writes this index to the default cache file.
    pub fn save_default(&self) -> io::Result<()> {
        let path = Self::default_path().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "no user cache directory available")
        })?;
        self.save_to(&path)
    }

    /// Loads and verifies an index from `path`.
    #[must_use]
    pub fn load_from(path: &Path) -> Option<Self> {
        let segment = shm::ReadOnlySegment::open(path).ok()?;
        Self::from_bytes(segment.as_bytes())
    }

    /// Atomically writes this index to `path`.
    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        let bytes = self.to_bytes();
        shm::write_atomic(path, &bytes)
    }

    /// Encodes this index into a checksummed binary buffer.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut body = Vec::new();
        write_str(&mut body, &self.locale);
        for family in &self.generic_families {
            write_str(&mut body, family);
        }

        let dir_count = u32::try_from(self.dirs.len()).unwrap_or(u32::MAX);
        body.extend_from_slice(&dir_count.to_le_bytes());
        for d in self.dirs.iter().take(dir_count as usize) {
            write_str(&mut body, &d.path.to_string_lossy());
            body.extend_from_slice(&d.mtime_secs.to_le_bytes());
            body.extend_from_slice(&d.mtime_nanos.to_le_bytes());
            body.extend_from_slice(&d.entry_count.to_le_bytes());
            body.extend_from_slice(&d.digest);
        }

        let face_count = u32::try_from(self.faces.len()).unwrap_or(u32::MAX);
        body.extend_from_slice(&face_count.to_le_bytes());
        for f in self.faces.iter().take(face_count as usize) {
            write_str(&mut body, &f.path.to_string_lossy());
            body.extend_from_slice(&f.face_index.to_le_bytes());
            write_str(&mut body, &f.post_script_name);
            let fam_count = u16::try_from(f.families.len()).unwrap_or(u16::MAX);
            body.extend_from_slice(&fam_count.to_le_bytes());
            for (fam, lang) in f.families.iter().take(fam_count as usize) {
                write_str(&mut body, fam);
                body.extend_from_slice(&lang.to_le_bytes());
            }
            body.push(f.style as u8);
            body.extend_from_slice(&f.weight.to_le_bytes());
            body.extend_from_slice(&f.stretch.to_le_bytes());
            body.push(u8::from(f.monospaced));
        }

        let checksum: [u8; 32] = Sha256::digest(&body).into();
        let mut out = Vec::with_capacity(HEADER_LEN + body.len());
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&checksum);
        out.extend_from_slice(&body);
        out
    }

    /// Decodes and validates an index from `bytes`.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < HEADER_LEN || bytes[0..4] != MAGIC {
            return None;
        }
        let version = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
        if version != VERSION {
            return None;
        }
        let body = &bytes[HEADER_LEN..];
        let actual: [u8; 32] = Sha256::digest(body).into();
        if bytes[8..40] != actual {
            return None;
        }

        let mut cur = Cursor::new(body);
        let locale = cur.read_str()?;
        let generic_families = [
            cur.read_str()?,
            cur.read_str()?,
            cur.read_str()?,
            cur.read_str()?,
            cur.read_str()?,
        ];

        let dir_count = cur.read_u32()? as usize;
        let mut dirs = Vec::with_capacity(dir_count.min(4096));
        for _ in 0..dir_count {
            let path = PathBuf::from(cur.read_str()?);
            let mtime_secs = cur.read_u64()?;
            let mtime_nanos = cur.read_u32()?;
            let entry_count = cur.read_u32()?;
            let digest = cur.take(32)?.try_into().ok()?;
            dirs.push(DirFingerprint {
                path,
                mtime_secs,
                mtime_nanos,
                entry_count,
                digest,
            });
        }

        let face_count = cur.read_u32()? as usize;
        let mut faces = Vec::with_capacity(face_count.min(65536));
        for _ in 0..face_count {
            let path = PathBuf::from(cur.read_str()?);
            let face_index = cur.read_u32()?;
            let post_script_name = cur.read_str()?;
            let fam_count = usize::from(cur.read_u16()?);
            let mut families = Vec::with_capacity(fam_count.min(128));
            for _ in 0..fam_count {
                let fam = cur.read_str()?;
                let lang = cur.read_u16()?;
                families.push((fam, lang));
            }
            let style = FontStyleTag::from_u8(cur.read_u8()?)?;
            let weight = cur.read_u16()?;
            let stretch = cur.read_u16()?;
            let monospaced = cur.read_u8()? != 0;
            faces.push(IndexedFace {
                path,
                face_index,
                post_script_name,
                families,
                style,
                weight,
                stretch,
                monospaced,
            });
        }

        if !cur.is_eof() {
            return None;
        }

        Some(Self {
            locale,
            generic_families,
            dirs,
            faces,
        })
    }
}

fn write_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&bytes[..len as usize]);
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn is_eof(&self) -> bool {
        self.pos == self.buf.len()
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let slice = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn read_u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn read_u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn read_u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn read_u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn read_str(&mut self) -> Option<String> {
        let len = self.read_u32()? as usize;
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes).ok().map(ToOwned::to_owned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_freshness() {
        let dir = std::env::temp_dir().join(format!("byard-fi-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp font dir");
        let font_file = dir.join("Demo.ttf");
        std::fs::write(&font_file, b"fake-ttf").expect("write font file");

        let fp = DirFingerprint::capture(&dir).expect("capture fingerprint");
        assert!(fp.matches_disk());

        let index = FontIndex {
            locale: "en-US".to_string(),
            generic_families: std::array::from_fn(|_| "Demo Sans".to_string()),
            dirs: vec![fp],
            faces: vec![IndexedFace {
                path: font_file,
                face_index: 0,
                post_script_name: "DemoSans-Regular".to_string(),
                families: vec![("Demo Sans".to_string(), 0x0409)],
                style: FontStyleTag::Normal,
                weight: 400,
                stretch: 5,
                monospaced: false,
            }],
        };

        let encoded = index.to_bytes();
        let decoded = FontIndex::from_bytes(&encoded).expect("decode index");
        assert_eq!(decoded, index);
        assert!(decoded.is_fresh());

        // Corrupting a byte must fail checksum verification.
        let mut bad = encoded.clone();
        let last = bad.len() - 1;
        bad[last] ^= 0x55;
        assert_eq!(FontIndex::from_bytes(&bad), None);

        // Adding a new file invalidates directory freshness.
        std::fs::write(dir.join("Second.ttf"), b"fake-ttf-2").expect("add second file");
        assert!(!decoded.is_fresh());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
