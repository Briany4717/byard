//! Versioned, hash-validated disk store for `wgpu::PipelineCache` blobs
//! (RFC-0076 Phase 1).

use std::io;
use std::path::PathBuf;

use sha2::{Digest as _, Sha256};

use crate::{paths, shm};

const MAGIC: [u8; 4] = *b"BYPC";
const VERSION: u32 = 1;
const HEADER_LEN: usize = 4 + 4 + 32 + 4 + 32;

/// Identifying key for a `wgpu::PipelineCache` blob.
///
/// Any change to the Byard version, graphics backend, GPU vendor/device ID, or
/// driver string produces a distinct SHA-256 digest so stale driver blobs are
/// never handed to `wgpu::Device::create_pipeline_cache`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineCacheKey {
    /// Crate version of `byard-core`.
    pub byard_version: String,
    /// `wgpu::Backend` debug/display string (e.g. `"Metal"`, `"Vulkan"`).
    pub backend: String,
    /// PCI/adapter vendor ID.
    pub vendor_id: u32,
    /// PCI/adapter device ID.
    pub device_id: u32,
    /// Driver name reported by `wgpu::AdapterInfo`.
    pub driver: String,
    /// Driver version/info string reported by `wgpu::AdapterInfo`.
    pub driver_info: String,
}

impl PipelineCacheKey {
    /// Computes the canonical 32-byte SHA-256 digest of this key.
    #[must_use]
    pub fn digest(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        for field in [
            self.byard_version.as_bytes(),
            self.backend.as_bytes(),
            self.driver.as_bytes(),
            self.driver_info.as_bytes(),
        ] {
            let len = u32::try_from(field.len()).unwrap_or(u32::MAX);
            h.update(len.to_le_bytes());
            h.update(field);
        }
        h.update(self.vendor_id.to_le_bytes());
        h.update(self.device_id.to_le_bytes());
        h.finalize().into()
    }

    /// Returns the lowercase hexadecimal filename stem for this key.
    #[must_use]
    pub fn hex_id(&self) -> String {
        let digest = self.digest();
        let mut out = String::with_capacity(digest.len() * 2);
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{byte:02x}");
        }
        out
    }
}

/// Disk store for validated `wgpu::PipelineCache` blobs.
#[derive(Debug, Clone)]
pub struct PipelineCacheStore {
    dir: PathBuf,
}

impl PipelineCacheStore {
    /// Opens the default per-user pipeline cache directory, if one can be
    /// resolved.
    #[must_use]
    pub fn default_store() -> Option<Self> {
        paths::cache_dir().map(|d| Self {
            dir: d.join("pipelines"),
        })
    }

    /// Opens a store rooted at `dir`.
    #[must_use]
    pub fn in_dir(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Returns the directory where cache files are stored.
    #[must_use]
    pub fn dir(&self) -> &PathBuf {
        &self.dir
    }

    fn path_for(&self, key: &PipelineCacheKey) -> PathBuf {
        self.dir.join(format!("{}.bypc", key.hex_id()))
    }

    /// Loads and validates cached pipeline bytes for `key`.
    ///
    /// Returns `None` if the file is missing, truncated, or fails magic,
    /// version, key-digest, or payload SHA-256 verification.
    #[must_use]
    pub fn load(&self, key: &PipelineCacheKey) -> Option<Vec<u8>> {
        use std::io::Read as _;
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let mut file = options.open(self.path_for(key)).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() > 256 * 1024 * 1024 {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            if meta.uid() != paths::current_euid() || meta.mode() & 0o077 != 0 {
                return None;
            }
        }
        let mut bytes = vec![0; usize::try_from(meta.len()).ok()?];
        file.read_exact(&mut bytes).ok()?;
        decode_envelope(&bytes, key)?;
        bytes.drain(..HEADER_LEN);
        Some(bytes)
    }

    /// Atomically writes `payload` under `key` with its envelope and SHA-256
    /// checksum.
    pub fn save(&self, key: &PipelineCacheKey, payload: &[u8]) -> io::Result<()> {
        let encoded = encode_envelope(key, payload)?;
        shm::write_atomic(&self.path_for(key), &encoded)
    }
}

fn encode_envelope(key: &PipelineCacheKey, payload: &[u8]) -> io::Result<Vec<u8>> {
    let payload_len = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "pipeline cache too large"))?;
    let key_digest = key.digest();
    let payload_hash: [u8; 32] = Sha256::digest(payload).into();

    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&key_digest);
    out.extend_from_slice(&payload_len.to_le_bytes());
    out.extend_from_slice(&payload_hash);
    out.extend_from_slice(payload);
    Ok(out)
}

fn decode_envelope<'a>(bytes: &'a [u8], key: &PipelineCacheKey) -> Option<&'a [u8]> {
    if bytes.len() < HEADER_LEN {
        return None;
    }
    if bytes[0..4] != MAGIC {
        return None;
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    if version != VERSION {
        return None;
    }
    if bytes[8..40] != key.digest() {
        return None;
    }
    let payload_len = u32::from_le_bytes(bytes[40..44].try_into().ok()?) as usize;
    if bytes.len() - HEADER_LEN != payload_len {
        return None;
    }
    let payload = &bytes[HEADER_LEN..];
    let actual_hash: [u8; 32] = Sha256::digest(payload).into();
    if bytes[44..76] != actual_hash {
        return None;
    }
    Some(payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_key() -> PipelineCacheKey {
        PipelineCacheKey {
            byard_version: "0.2.0-beta.1".to_string(),
            backend: "Metal".to_string(),
            vendor_id: 0x106B,
            device_id: 1,
            driver: "Apple".to_string(),
            driver_info: "15.0".to_string(),
        }
    }

    #[test]
    fn round_trip_and_validation() {
        let dir = std::env::temp_dir().join(format!("byard-pc-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = PipelineCacheStore::in_dir(dir.clone());
        let key = sample_key();
        let payload = b"compiled-shader-blob-v1";

        store.save(&key, payload).expect("save pipeline cache");
        assert_eq!(store.load(&key).as_deref(), Some(payload.as_slice()));

        // Key mismatch must miss.
        let mut other = key.clone();
        other.driver_info = "15.1".to_string();
        assert_eq!(store.load(&other), None);

        // Corrupted payload must miss.
        let path = store.path_for(&key);
        let mut raw = std::fs::read(&path).expect("read raw");
        let last = raw.len() - 1;
        raw[last] ^= 0xFF;
        std::fs::write(&path, &raw).expect("write corrupted");
        assert_eq!(store.load(&key), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
