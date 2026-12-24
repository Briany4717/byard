//! Image decoding, in one place, on threads of its own, into buffers it
//! reuses (RFC-0074).
//!
//! ```no_run
//! # async fn tile(body: bytes::Bytes) -> Result<(), byard_core::imaging::DecodeError> {
//! let image = byard_core::imaging::decode(body).await?;
//! assert_eq!(image.pixels.len(), 4 * image.width as usize * image.height as usize);
//! # Ok(())
//! # }
//! ```
//!
//! `decode` runs on the `byard-decode` threads, never on the caller's runtime,
//! and its pixels are 8-bit sRGB RGBA in a pooled buffer: handing them on
//! (`HostValue::Bytes`, `write_layer`) shares them, and the buffer returns to
//! the pool when the last clone is dropped.
//!
//! In a page this module is `imaging/page.rs`: there the browser decodes.

mod decode;
mod decoder;
mod pool;

use std::future::Future;
use std::path::PathBuf;

use bytes::Bytes;

pub use decode::{DecodeError, DecodedImage, MAX_BYTES, MAX_SIDE, decode_into};
pub use decoder::{Decoder, QUEUE, THREAD_NAME, thread_count};
pub use pool::{BufferPool, DEFAULT_POOL_BYTES};

/// Decodes `encoded` (PNG or JPEG) on the decode threads.
///
/// The bytes are taken now; the returned future only waits. Dropping it
/// before the decode started skips the decode.
///
/// # Errors
///
/// [`DecodeError`]: too large, a format not built in, or not a valid image.
pub fn decode(
    encoded: impl Into<Bytes>,
) -> impl Future<Output = Result<DecodedImage, DecodeError>> + Send + 'static {
    let encoded = encoded.into();
    let decoder = decoder::global();
    async move {
        match decoder {
            Some(d) => d.decode(encoded).await,
            // No thread could be started: decode here rather than not at all.
            None => decode_into(&encoded, &BufferPool::default()),
        }
    }
}

/// Reads the image file at `path` on the caller's runtime, then decodes it
/// on the decode threads.
///
/// # Errors
///
/// [`DecodeError::Corrupt`] naming the file when it cannot be read, else as
/// [`decode`].
pub fn decode_file(
    path: impl Into<PathBuf>,
) -> impl Future<Output = Result<DecodedImage, DecodeError>> + Send + 'static {
    let path = path.into();
    async move {
        let encoded = read_file(path).await?;
        decode(encoded).await
    }
}

/// Reads `path` on the runtime's blocking pool, or on this thread when there
/// is no runtime to hand it to.
pub(crate) async fn read_file(path: PathBuf) -> Result<Vec<u8>, DecodeError> {
    let named = |e: std::io::Error| DecodeError::Corrupt(format!("{}: {e}", path.display()));
    match tokio::runtime::Handle::try_current() {
        Ok(rt) => {
            let p = path.clone();
            rt.spawn_blocking(move || std::fs::read(p))
                .await
                .map_err(|e| DecodeError::Corrupt(e.to_string()))?
                .map_err(named)
        }
        Err(_) => std::fs::read(&path).map_err(named),
    }
}

/// The pixels of an image on their way to a texture.
pub(crate) type Pixels = Bytes;

/// What an `Image` draws: the file `src`, read on the runtime this is polled
/// on and decoded on the decode threads, or why it cannot be drawn.
pub(crate) async fn load(src: String) -> Result<DecodedImage, String> {
    if source::custom(&src) {
        return picture(src).await.1;
    }
    let read = tokio::task::spawn_blocking(move || std::fs::read(src)).await;
    let encoded = read
        .map_err(|e| e.to_string())?
        .map_err(|e| not_found(&e))?;
    decode(encoded).await.map_err(|e| e.to_string())
}

/// [`load`] on the calling thread, for an encoder with no runtime to hand the
/// work to.
pub(crate) fn load_blocking(src: &str) -> Result<DecodedImage, String> {
    let encoded = std::fs::read(src).map_err(|e| not_found(&e))?;
    decode_blocking(&encoded).map_err(|e| e.to_string())
}

/// What a file that could not be read is reported as, with where it was
/// looked for.
fn not_found(err: &std::io::Error) -> String {
    let cwd = std::env::current_dir().map_or_else(|_| "?".to_string(), |p| p.display().to_string());
    format!("searched relative to {cwd}: {err}")
}

/// What a texture an image is written to has to allow.
pub(crate) const TEXTURE_USAGE: wgpu::TextureUsages =
    wgpu::TextureUsages::TEXTURE_BINDING.union(wgpu::TextureUsages::COPY_DST);

/// Writes RGBA8 `pixels` to the whole of `texture`.
pub(crate) fn write(queue: &wgpu::Queue, texture: &wgpu::Texture, pixels: &Pixels) {
    queue.write_texture(
        texture.as_image_copy(),
        pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * texture.width()),
            rows_per_image: Some(texture.height()),
        },
        texture.size(),
    );
}

/// Decodes `encoded` on the calling thread, into the shared pool. For a
/// caller that is itself off the render path and has no runtime to wait on.
///
/// # Errors
///
/// As [`decode`].
pub fn decode_blocking(encoded: &[u8]) -> Result<DecodedImage, DecodeError> {
    match decoder::global() {
        Some(d) => decode_into(encoded, d.pool()),
        None => decode_into(encoded, &BufferPool::default()),
    }
}

/// The bytes the shared pool holds in idle buffers.
#[must_use]
pub fn pool_idle_bytes() -> usize {
    decoder::global().map_or(0, |d| d.pool().idle_bytes())
}

/// Moderate memory pressure: frees pooled buffers beyond what was lately in
/// use at once (RFC-0072 §4).
pub fn trim_pool_to_recent() {
    if let Some(d) = decoder::global() {
        d.pool().trim_to_recent();
    }
}

/// Critical memory pressure: frees every idle pooled buffer (RFC-0072 §4).
pub fn trim_pool() {
    if let Some(d) = decoder::global() {
        d.pool().trim_all();
    }
}

pub mod source;

pub(crate) async fn picture(key: String) -> (String, Result<DecodedImage, String>) {
    let Some(decoder) = decoder::global() else {
        return (key, Err(DecodeError::Unsupported.to_string()));
    };
    let key = std::sync::Arc::new(key);
    let result = decoder
        .submit(decoder::Input::Picture(std::sync::Arc::clone(&key)))
        .await;
    // The worker releases its reference before sending the reply.
    let Ok(key) = std::sync::Arc::try_unwrap(key) else {
        unreachable!("the decoder has returned the key")
    };
    (key, result.map_err(|e| e.to_string()))
}
