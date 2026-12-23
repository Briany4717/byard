//! Optional image sources for a host. Only the key is computed during paint.
use super::{DecodeError, DecodedImage};
use std::borrow::Cow;
use std::sync::OnceLock;

/// Resolves sources outside the project's assets.
pub trait PictureSource: Sync {
    /// Whether this source owns the given URI. Must never wait or do I/O.
    fn handles(&self, uri: &str) -> bool;
    /// Texture identity, including any size or theme that affects the pixels.
    /// Called on the render thread. Must never wait or do I/O.
    fn key(&self, uri: &str, side: f32, scale: f32) -> String;
    /// Decode on the image pool.
    ///
    /// # Errors
    /// A missing source, invalid header or unsupported format.
    fn load(&self, key: &str) -> Result<DecodedImage, DecodeError>;
}

static SOURCE: OnceLock<&'static dyn PictureSource> = OnceLock::new();

/// Install a host's picture source once, shared by all its surfaces.
pub fn register(source: &'static dyn PictureSource) {
    let _ = SOURCE.set(source);
}

/// Whether to leave this URI outside the project's asset path.
#[must_use]
pub fn handles(uri: &str) -> bool {
    SOURCE.get().is_some_and(|s| s.handles(uri))
}

const PREFIX: &str = "\0picture:";
pub(crate) fn key(src: &str, rect: [f32; 4], scale: f32) -> Cow<'_, str> {
    if let Some(source) = SOURCE.get()
        && source.handles(src)
    {
        let key = source.key(src, rect[2].min(rect[3]), scale);
        return Cow::Owned(format!("{PREFIX}{key}"));
    }
    Cow::Borrowed(src)
}

pub(crate) fn custom(key: &str) -> bool {
    key.starts_with(PREFIX)
}

pub(crate) fn load(key: &str) -> Result<DecodedImage, DecodeError> {
    let source = SOURCE.get().ok_or(DecodeError::Unsupported)?;
    let image = source.load(key.strip_prefix(PREFIX).ok_or(DecodeError::Unsupported)?)?;
    let (w, h) = (image.width, image.height);
    if w == 0
        || h == 0
        || w > super::MAX_SIDE
        || h > super::MAX_SIDE
        || u64::from(w) * u64::from(h) * 4 > super::MAX_BYTES
        || image.pixels.len() as u64 != u64::from(w) * u64::from(h) * 4
    {
        return Err(DecodeError::Corrupt("invalid picture dimensions".into()));
    }
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Probe;
    impl PictureSource for Probe {
        fn handles(&self, uri: &str) -> bool {
            uri.starts_with("probe:")
        }
        fn key(&self, uri: &str, side: f32, scale: f32) -> String {
            format!("{uri}:{}", side * scale)
        }
        fn load(&self, key: &str) -> Result<DecodedImage, DecodeError> {
            assert_eq!(
                std::thread::current().name(),
                Some(crate::imaging::THREAD_NAME)
            );
            Ok(DecodedImage {
                width: 1,
                height: 1,
                pixels: if key == "probe:ok:48" {
                    vec![0; 4].into()
                } else {
                    vec![0; 3].into()
                },
            })
        }
    }

    #[test]
    fn custom_sources_use_the_decode_threads_and_must_return_whole_pixels() {
        register(&Probe);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        for uri in ["probe:ok", "probe:short"] {
            let src = key(uri, [0., 0., 24., 24.], 2.).into_owned();
            let (returned, result) = runtime.block_on(crate::imaging::picture(src));
            assert_eq!(returned, format!("{PREFIX}{uri}:48"));
            assert_eq!(result.is_ok(), uri == "probe:ok");
        }
        assert!(matches!(key("photo.png", [0.; 4], 1.), Cow::Borrowed(_)));
    }
}
