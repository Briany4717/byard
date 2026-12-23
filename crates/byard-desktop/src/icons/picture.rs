//! Pixels from other programs. A service record owns a Picture for as long
//! as it advertises the source.
use byard_core::imaging::DecodedImage;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

const LIMIT: usize = 16 * 1024 * 1024;
static USED: AtomicUsize = AtomicUsize::new(0);
static PICTURES: LazyLock<Mutex<HashMap<Arc<str>, Weak<Data>>>> = LazyLock::new(Mutex::default);

/// Channel order of an incoming message, eight bits per channel.
#[derive(Clone, Copy, Debug)]
pub enum Channels {
    /// Red, green, blue, opaque.
    Rgb,
    /// Red, green, blue, alpha.
    Rgba,
    /// Alpha first, as sent by a tray item.
    Argb,
}

struct Pixels(Vec<u8>);
impl AsRef<[u8]> for Pixels {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}
impl Drop for Pixels {
    fn drop(&mut self) {
        USED.fetch_sub(self.0.len(), Ordering::Relaxed);
    }
}

struct Data {
    name: Arc<str>,
    image: DecodedImage,
}

/// A shared picture. Dropping the last reference releases its name.
#[derive(Clone)]
pub struct Picture(Arc<Data>);

impl Drop for Data {
    fn drop(&mut self) {
        if let Ok(mut all) = PICTURES.lock()
            && all.get(&self.name).is_some_and(|w| w.strong_count() == 0)
        {
            all.remove(&self.name);
        }
    }
}

impl Picture {
    /// Checks the row stride and message length before making pixels. Refuses
    /// dimensions outside 1..=1024 and anything past the shared 16 MiB limit.
    #[must_use]
    pub fn new(
        width: u32,
        height: u32,
        stride: usize,
        channels: Channels,
        data: &[u8],
    ) -> Option<Self> {
        let step = if matches!(channels, Channels::Rgb) {
            3
        } else {
            4
        };
        let row = super::header::row(width, height, stride, step, data.len())?;
        let mut hash = Sha256::new();
        hash.update(width.to_le_bytes());
        hash.update(height.to_le_bytes());
        hash.update([channels as u8]);
        for line in data.chunks(stride) {
            hash.update(&line[..row]);
        }
        let name: Arc<str> = format!("picture:{:x}", hash.finalize()).into();
        let mut all = PICTURES.lock().ok()?;
        if let Some(same) = all.get(&name).and_then(Weak::upgrade) {
            return Some(Self(same));
        }
        let size = width as usize * height as usize * 4;
        // Insertions are serialised by PICTURES. Drops can only lower the total.
        if USED.load(Ordering::Relaxed) + size > LIMIT {
            return None;
        }
        USED.fetch_add(size, Ordering::Relaxed);
        let mut pixels = Vec::with_capacity(size);
        for line in data.chunks(stride) {
            for pixel in line[..row].chunks_exact(step) {
                match channels {
                    Channels::Rgb => pixels.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]),
                    Channels::Rgba => pixels.extend_from_slice(pixel),
                    Channels::Argb => {
                        pixels.extend_from_slice(&[pixel[1], pixel[2], pixel[3], pixel[0]]);
                    }
                }
            }
        }
        let image = DecodedImage {
            width,
            height,
            pixels: bytes::Bytes::from_owner(Pixels(pixels)),
        };
        let inner = Arc::new(Data {
            name: Arc::clone(&name),
            image,
        });
        all.insert(name, Arc::downgrade(&inner));
        Some(Self(inner))
    }

    /// The source to give Image.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.0.name
    }
}

pub(super) fn lookup(name: &str) -> Option<DecodedImage> {
    let data = PICTURES.lock().ok()?.get(name)?.upgrade()?;
    let image = &data.image;
    Some(DecodedImage {
        width: image.width,
        height: image.height,
        pixels: image.pixels.slice(..),
    })
}
