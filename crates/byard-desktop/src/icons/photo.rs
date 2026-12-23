//! A picture in a file that another program names: read whole, and drawn in its
//! own shape.
use byard_core::imaging::{self, DecodedImage};
use std::path::Path;

/// The largest file there is a picture in.
const LIMIT: u64 = 32 * 1024 * 1024;

/// The longest side a drawn one has.
const LONGEST: u32 = 4096;

/// What `Image` draws the file at `path` by, or nothing when it is not a file
/// with a picture. A file that is written again later has another source, so
/// the picture drawn is the one that was there. Blocks.
#[cfg(all(feature = "notifications", target_os = "linux"))]
pub(crate) fn source(path: &Path) -> Option<String> {
    use std::io::Read as _;
    use std::time::UNIX_EPOCH;

    let path = path.canonicalize().ok()?;
    let mut file = crate::paths::open::file(&path).ok()??;
    let about = file.metadata().ok()?;
    if about.len() > LIMIT {
        return None;
    }
    let mut start = [0; 64];
    let read = file.read(&mut start).ok()?;
    if !is_picture(&start[..read]) {
        return None;
    }
    // The same file is the same picture, however many programs name it.
    let written = about.modified().ok()?.duration_since(UNIX_EPOCH);
    let nanos = written.map_or(0, |time| time.as_nanos() % u128::from(u64::MAX));
    let stamp = u64::try_from(nanos).unwrap_or_default() ^ about.len().rotate_right(24);
    Some(super::file(&path, stamp))
}

/// Whether a file that starts with `start` may be one `photo` draws.
#[cfg(all(feature = "notifications", target_os = "linux"))]
fn is_picture(start: &[u8]) -> bool {
    start.starts_with(b"\x89PNG\r\n\x1a\n") || start.starts_with(b"\xff\xd8\xff") || is_svg(start)
}

/// Whether a file that starts with `start` is written as an SVG is.
fn is_svg(start: &[u8]) -> bool {
    let start = start.strip_prefix(b"\xef\xbb\xbf").unwrap_or(start);
    let start = start.trim_ascii_start();
    [&b"<svg"[..], b"<?xml", b"<!--", b"<!DOCTYPE svg"]
        .iter()
        .any(|tag| start.starts_with(tag))
}

/// The picture in the file at `path`, no larger than it is and no smaller than
/// `side` on its short side.
pub(super) fn photo(path: &Path, side: u32) -> Option<DecodedImage> {
    let data = crate::xdg::read(path, LIMIT)?;
    if is_svg(&data) {
        return Some(DecodedImage {
            width: side,
            height: side,
            pixels: super::svg(&data, side)?.into(),
        });
    }
    let whole = imaging::decode_blocking(&data).ok()?;
    let (width, height) = fitted(whole.width, whole.height, side);
    if (width, height) == (whole.width, whole.height) {
        return Some(whole);
    }
    let raw = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(
        whole.width,
        whole.height,
        whole.pixels,
    )?;
    let small = image::imageops::resize(&raw, width, height, image::imageops::FilterType::Triangle);
    Some(DecodedImage {
        width,
        height,
        pixels: small.into_raw().into(),
    })
}

/// The size a picture of `width` by `height` is drawn at.
fn fitted(width: u32, height: u32, side: u32) -> (u32, u32) {
    let (short, long) = (width.min(height).max(1), width.max(height).max(1));
    // As a fraction, which keeps to whole numbers.
    let (mut part, mut of) = (side.min(short), short);
    if u64::from(long) * u64::from(part) > u64::from(LONGEST) * u64::from(of) {
        (part, of) = (LONGEST, long);
    }
    let scaled = |side: u32| {
        let scaled = u64::from(side) * u64::from(part) / u64::from(of);
        u32::try_from(scaled).unwrap_or(LONGEST).max(1)
    };
    (scaled(width), scaled(height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::tests::Scratch;

    #[test]
    fn a_picture_keeps_its_shape_and_is_never_made_larger() {
        for (size, side, drawn) in [
            ((1920, 1080), 40, (71, 40)),
            ((100, 400), 50, (50, 200)),
            ((32, 32), 48, (32, 32)),
            ((16_000, 40), 40, (4096, 10)),
            ((9_000, 9_000), 1024, (1024, 1024)),
            ((1, 16_384), 1, (1, 4096)),
        ] {
            assert_eq!(fitted(size.0, size.1, side), drawn, "{size:?} at {side}");
        }
    }

    #[test]
    fn a_photo_is_drawn_from_its_file() {
        let scratch = Scratch::new("photo");
        let path = scratch.0.join("wide.jpg");
        image::RgbImage::from_pixel(200, 100, image::Rgb([200, 10, 10]))
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
        // Its name says one thing and its bytes another, as happens.
        let drawn = photo(&path, 50).unwrap();
        assert_eq!((drawn.width, drawn.height), (100, 50));
        assert_eq!(drawn.pixels.len(), 100 * 50 * 4);
        assert!(photo(&scratch.file("no.png", "text"), 50).is_none());
        assert!(photo(&scratch.0.join("nowhere.png"), 50).is_none());
    }

    #[cfg(all(feature = "notifications", target_os = "linux"))]
    #[test]
    fn only_a_plain_file_with_a_picture_has_a_source() {
        let scratch = Scratch::new("photo-source");
        let svg = scratch.file("a.svg", "\n<svg xmlns=\"http://www.w3.org/2000/svg\"/>");
        let first = source(&svg).unwrap();
        let again = source(&scratch.link("b.png", &svg)).unwrap();
        assert_eq!(again, first, "one texture for the same file");
        scratch.file("a.svg", "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>");
        assert_ne!(source(&svg).unwrap(), first, "it was written again");

        assert_eq!(source(&scratch.file("c.png", "")), None);
        assert_eq!(source(&scratch.file("d.png", "GIF89a")), None);
        assert_eq!(source(&scratch.0), None);
        assert_eq!(source(&scratch.0.join("e.png")), None);
        assert_eq!(source(Path::new("/dev/zero")), None);
        // One that nobody writes to would be waited for.
        let pipe = scratch.0.join("pipe");
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            &pipe,
            rustix::fs::Mode::from_raw_mode(0o600),
        )
        .unwrap();
        assert_eq!(source(&pipe), None);
    }
}
