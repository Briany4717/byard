//! Desktop sources for Image.
use byard_core::imaging::{self, DecodeError, DecodedImage, source::PictureSource};
use resvg::{tiny_skia, usvg};
use std::hash::{BuildHasher, RandomState};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

pub(crate) mod header;
pub(crate) mod photo;
mod picture;
mod theme;
pub use picture::{Channels, Picture};
#[cfg(test)]
mod tests;

static THEME: Mutex<Option<(u64, Arc<theme::Theme>)>> = Mutex::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Discard theme lookups including misses. The next frame uses fresh texture
/// keys and the next request reads the current theme on an image worker.
pub fn clear_icons() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

// Only a service can mint a source for a path outside the icon directories.
// Another stamp is another texture, for a file that is written over.
pub(crate) fn file(path: &Path, stamp: u64) -> String {
    static KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    let key = KEY.hash_one((path, stamp));
    format!("icon:file:{key:016x}:{stamp:x}:{}", path.display())
}

pub(crate) fn register() {
    imaging::source::register(&DesktopPictures);
}

struct DesktopPictures;
impl PictureSource for DesktopPictures {
    fn handles(&self, uri: &str) -> bool {
        uri.starts_with("icon:") || uri.starts_with("picture:")
    }

    fn key(&self, uri: &str, side: f32, scale: f32) -> String {
        if uri.starts_with("picture:") {
            return uri.into();
        }
        let pixels = (side * scale).ceil().clamp(1., 1024.);
        let scale = scale.round().max(1.);
        let generation = GENERATION.load(Ordering::Relaxed);
        format!("{generation}:{pixels}:{scale}:{uri}")
    }

    fn load(&self, key: &str) -> Result<DecodedImage, DecodeError> {
        if key.starts_with("picture:") {
            return picture::lookup(key).ok_or(DecodeError::Unsupported);
        }
        load(key).ok_or(DecodeError::Unsupported)
    }
}

fn load(key: &str) -> Option<DecodedImage> {
    let mut key = key.splitn(4, ':');
    let generation = key.next()?.parse::<u64>().ok()?;
    let side = key.next()?.parse::<u32>().ok()?;
    let scale = key.next()?.parse::<u32>().ok()?;
    let uri = key.next()?;
    let name = uri.strip_prefix("icon:")?;
    if let Some(rest) = name.strip_prefix("file:") {
        let mut parts = rest.splitn(3, ':').skip(1);
        let stamp = u64::from_str_radix(parts.next()?, 16).ok()?;
        let path = PathBuf::from(parts.next()?);
        if !path.is_absolute() || file(&path, stamp) != uri || !(1..=1024).contains(&side) {
            return None;
        }
        return photo::photo(&path, side);
    }
    let (name, tint) = match name.rsplit_once('#') {
        Some((name, hex)) if name.ends_with("-symbolic") => {
            (name, Some(u32::from_str_radix(hex, 16).ok()?))
        }
        _ => (name, None),
    };
    let path = {
        let mut cache = THEME.lock().ok()?;
        if cache.as_ref().is_none_or(|(epoch, _)| *epoch != generation) {
            let theme = Arc::new(theme::Theme::system());
            #[cfg(all(feature = "apps", target_os = "linux"))]
            changes::index(&theme);
            *cache = Some((generation, theme));
        }
        cache.as_ref()?.1.lookup(name, side, scale)?
    };
    raster(&path, side, tint)
}

fn raster(path: &Path, side: u32, tint: Option<u32>) -> Option<DecodedImage> {
    if !(1..=1024).contains(&side) {
        return None;
    }
    let data = crate::xdg::read(path, 4 * 1024 * 1024)?;
    let mut pixels = match path.extension()?.to_str()? {
        "png" => {
            let reader = image::ImageReader::with_format(
                std::io::Cursor::new(&data),
                image::ImageFormat::Png,
            );
            let (w, h) = reader.into_dimensions().ok()?;
            if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) {
                return None;
            }
            let decoded = imaging::decode_blocking(&data).ok()?;
            if w == side && h == side && tint.is_none() {
                return Some(decoded);
            }
            let raw = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(w, h, decoded.pixels)?;
            let longest = w.max(h);
            let fit = |n: u32| ((n * side + longest / 2) / longest).max(1);
            let (width, height) = (fit(w), fit(h));
            let scaled =
                image::imageops::resize(&raw, width, height, image::imageops::FilterType::Triangle);
            if width == height {
                scaled.into_raw()
            } else {
                let mut canvas = image::RgbaImage::new(side, side);
                image::imageops::replace(
                    &mut canvas,
                    &scaled,
                    i64::from((side - width) / 2),
                    i64::from((side - height) / 2),
                );
                canvas.into_raw()
            }
        }
        "svg" => svg(&data, side)?,
        _ => return None,
    };
    if let Some(color) = tint {
        for p in pixels.chunks_exact_mut(4) {
            p[..3].copy_from_slice(&color.to_be_bytes()[1..]);
        }
    }
    Some(DecodedImage {
        width: side,
        height: side,
        pixels: pixels.into(),
    })
}

fn svg(bytes: &[u8], side: u32) -> Option<Vec<u8>> {
    let doc = usvg::roxmltree::Document::parse(std::str::from_utf8(bytes).ok()?).ok()?;
    for node in doc.descendants().filter(usvg::roxmltree::Node::is_element) {
        if matches!(
            node.tag_name().name(),
            "text" | "script" | "image" | "foreignObject" | "feImage"
        ) || node
            .attributes()
            .any(|a| a.name() == "href" && !a.value().starts_with('#'))
        {
            return None;
        }
    }
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_xmltree(&doc, &options).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(side, side)?;
    let bounds = tree.size();
    let side = f32::from(u16::try_from(side).ok()?);
    let scale = side / bounds.width().max(bounds.height());
    let transform = tiny_skia::Transform::from_scale(scale, scale).post_translate(
        (side - bounds.width() * scale) / 2.,
        (side - bounds.height() * scale) / 2.,
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    let mut pixels = pixmap.take();
    for p in pixels.chunks_exact_mut(4) {
        let color =
            tiny_skia::PremultipliedColorU8::from_rgba(p[0], p[1], p[2], p[3])?.demultiply();
        p.copy_from_slice(&[color.red(), color.green(), color.blue(), color.alpha()]);
    }
    Some(pixels)
}

#[cfg(all(feature = "apps", target_os = "linux"))]
pub(crate) mod changes;
