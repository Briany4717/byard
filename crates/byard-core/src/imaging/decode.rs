//! One decode: header, limits, a pooled buffer, and RGBA8 in place
//! (RFC-0074 §2, §4).

use std::io::Cursor;

use ::image::{ColorType, ImageDecoder, ImageReader};
use bytes::Bytes;

use super::pool::BufferPool;

/// The widest or tallest image decoded: the largest texture `wgpu`
/// guarantees (RFC-0074 §4).
pub const MAX_SIDE: u32 = 16_384;

/// The most bytes an image may take decoded, in its own format or as RGBA8.
pub const MAX_BYTES: u64 = 256 * 1024 * 1024;

/// A decoded image: 8-bit sRGB RGBA, rows tightly packed.
#[derive(Debug, Clone)]
pub struct DecodedImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `4 * width * height` bytes. Shared, not copied, when cloned; the
    /// buffer goes back to the decode pool when the last clone is dropped.
    pub pixels: Bytes,
}

/// Why an image was not decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// Wider or taller than [`MAX_SIDE`], or larger than [`MAX_BYTES`]
    /// decoded. Known from the header, before anything is allocated.
    TooLarge {
        /// The width the header claims.
        width: u32,
        /// The height the header claims.
        height: u32,
    },
    /// A format or a pixel layout this build does not decode.
    Unsupported,
    /// The bytes are not a valid image of their format.
    Corrupt(String),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge { width, height } => write!(
                f,
                "the image is {width}x{height}, past the {MAX_SIDE} px or {} MiB limit",
                MAX_BYTES / (1024 * 1024)
            ),
            Self::Unsupported => f.write_str("the image's format is not supported"),
            Self::Corrupt(why) => write!(f, "the image is corrupt: {why}"),
        }
    }
}

impl std::error::Error for DecodeError {}

fn corrupt(e: impl std::fmt::Display) -> DecodeError {
    DecodeError::Corrupt(e.to_string())
}

/// Decodes `encoded` (PNG or JPEG) to RGBA8 in a buffer from `pool`, on the
/// calling thread.
///
/// # Errors
///
/// [`DecodeError::TooLarge`] past the limits, [`DecodeError::Unsupported`]
/// for a format or layout not built in, [`DecodeError::Corrupt`] otherwise.
pub fn decode_into(encoded: &[u8], pool: &BufferPool) -> Result<DecodedImage, DecodeError> {
    let reader = ImageReader::new(Cursor::new(encoded))
        .with_guessed_format()
        .map_err(corrupt)?;
    if reader.format().is_none() {
        return Err(DecodeError::Unsupported);
    }
    let decoder = reader.into_decoder().map_err(|e| match e {
        ::image::ImageError::Unsupported(_) => DecodeError::Unsupported,
        e => corrupt(e),
    })?;
    let (width, height) = decoder.dimensions();
    let color = decoder.color_type();
    let native = decoder.total_bytes();
    let rgba = u64::from(width) * u64::from(height) * 4;
    if width > MAX_SIDE || height > MAX_SIDE || native.max(rgba) > MAX_BYTES {
        return Err(DecodeError::TooLarge { width, height });
    }
    if !matches!(
        color,
        ColorType::L8
            | ColorType::La8
            | ColorType::Rgb8
            | ColorType::Rgba8
            | ColorType::L16
            | ColorType::La16
            | ColorType::Rgb16
            | ColorType::Rgba16
    ) {
        return Err(DecodeError::Unsupported);
    }
    // Both fit `usize`: they are at most `MAX_BYTES`.
    let (Ok(native), Ok(rgba)) = (usize::try_from(native), usize::try_from(rgba)) else {
        return Err(DecodeError::TooLarge { width, height });
    };
    let mut buf = pool.take(native.max(rgba));
    if let Err(e) = decoder.read_image(&mut buf[..native]) {
        pool.give(buf);
        return Err(corrupt(e));
    }
    to_rgba8(&mut buf, color, rgba / 4);
    Ok(DecodedImage {
        width,
        height,
        pixels: pool.share(buf, rgba),
    })
}

/// The high byte of a native-endian 16-bit sample, rounded as `image`
/// rounds it.
fn narrow(b: &[u8]) -> u8 {
    let v = u32::from(u16::from_ne_bytes([b[0], b[1]]));
    // At most 255: (65535 + 128) / 257.
    u8::try_from((v + 128) / 257).unwrap_or(u8::MAX)
}

/// Rewrites the `pixels` pixels at the front of `buf`, laid out as `color`,
/// as RGBA8 in place. A layout narrower than RGBA8 is widened from the last
/// pixel to the first, one wider is narrowed from the first to the last, so
/// a pixel is never overwritten before it is read.
fn to_rgba8(buf: &mut [u8], color: ColorType, pixels: usize) {
    match color {
        ColorType::L8 => {
            for i in (0..pixels).rev() {
                let l = buf[i];
                buf[4 * i..4 * i + 4].copy_from_slice(&[l, l, l, 255]);
            }
        }
        ColorType::La8 => {
            for i in (0..pixels).rev() {
                let (l, a) = (buf[2 * i], buf[2 * i + 1]);
                buf[4 * i..4 * i + 4].copy_from_slice(&[l, l, l, a]);
            }
        }
        ColorType::Rgb8 => {
            for i in (0..pixels).rev() {
                let (r, g, b) = (buf[3 * i], buf[3 * i + 1], buf[3 * i + 2]);
                buf[4 * i..4 * i + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
        ColorType::L16 => {
            for i in (0..pixels).rev() {
                let l = narrow(&buf[2 * i..]);
                buf[4 * i..4 * i + 4].copy_from_slice(&[l, l, l, 255]);
            }
        }
        ColorType::La16 => {
            for i in 0..pixels {
                let (l, a) = (narrow(&buf[4 * i..]), narrow(&buf[4 * i + 2..]));
                buf[4 * i..4 * i + 4].copy_from_slice(&[l, l, l, a]);
            }
        }
        ColorType::Rgb16 => {
            for i in 0..pixels {
                let s = 6 * i;
                let px = [
                    narrow(&buf[s..]),
                    narrow(&buf[s + 2..]),
                    narrow(&buf[s + 4..]),
                    255,
                ];
                buf[4 * i..4 * i + 4].copy_from_slice(&px);
            }
        }
        ColorType::Rgba16 => {
            for i in 0..pixels {
                let s = 8 * i;
                let px = [
                    narrow(&buf[s..]),
                    narrow(&buf[s + 2..]),
                    narrow(&buf[s + 4..]),
                    narrow(&buf[s + 6..]),
                ];
                buf[4 * i..4 * i + 4].copy_from_slice(&px);
            }
        }
        // RGBA8 already, and every other layout was refused before.
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::image::{DynamicImage, ImageFormat};

    /// A small image with every channel varying, so a swapped or shifted
    /// byte shows.
    fn sample(w: u32, h: u32) -> ::image::Rgba32FImage {
        ::image::ImageBuffer::from_fn(w, h, |x, y| {
            let f = |n: u32| f32::from(u8::try_from(n % 97).unwrap_or(0)) / 96.0;
            ::image::Rgba([f(x * 7 + y), f(x + y * 13), f(x * y + 3), f(x + 2 * y + 50)])
        })
    }

    fn encode(img: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, format).expect("encode");
        out.into_inner()
    }

    fn check_against_image(img: &DynamicImage, format: ImageFormat) {
        let encoded = encode(img, format);
        let pool = BufferPool::default();
        let got = decode_into(&encoded, &pool).expect("decode");
        let want = ::image::load_from_memory(&encoded)
            .expect("reference")
            .into_rgba8();
        assert_eq!((got.width, got.height), want.dimensions());
        assert_eq!(
            &got.pixels[..],
            want.as_raw().as_slice(),
            "{:?}",
            img.color()
        );
    }

    #[test]
    fn every_png_layout_decodes_to_the_pixels_image_gives() {
        let base = DynamicImage::ImageRgba32F(sample(37, 23));
        for img in [
            DynamicImage::ImageLuma8(base.to_luma8()),
            DynamicImage::ImageLumaA8(base.to_luma_alpha8()),
            DynamicImage::ImageRgb8(base.to_rgb8()),
            DynamicImage::ImageRgba8(base.to_rgba8()),
            DynamicImage::ImageLuma16(base.to_luma16()),
            DynamicImage::ImageLumaA16(base.to_luma_alpha16()),
            DynamicImage::ImageRgb16(base.to_rgb16()),
            DynamicImage::ImageRgba16(base.to_rgba16()),
        ] {
            check_against_image(&img, ImageFormat::Png);
        }
    }

    #[test]
    fn a_jpeg_decodes_to_the_pixels_image_gives() {
        let base = DynamicImage::ImageRgba32F(sample(40, 30));
        check_against_image(&DynamicImage::ImageRgb8(base.to_rgb8()), ImageFormat::Jpeg);
    }

    #[test]
    fn a_header_past_the_limits_is_refused_before_allocating() {
        // A valid PNG of 1x1, its IHDR rewritten to claim 20000x20000.
        let mut png = encode(&DynamicImage::new_rgba8(1, 1), ImageFormat::Png);
        let ihdr = png.windows(4).position(|w| w == b"IHDR").expect("an IHDR");
        png[ihdr + 4..ihdr + 8].copy_from_slice(&20_000u32.to_be_bytes());
        png[ihdr + 8..ihdr + 12].copy_from_slice(&20_000u32.to_be_bytes());
        let crc = crc32(&png[ihdr..ihdr + 17]);
        png[ihdr + 17..ihdr + 21].copy_from_slice(&crc.to_be_bytes());
        let pool = BufferPool::new(0);
        let err = decode_into(&png, &pool).expect_err("refused");
        assert_eq!(
            err,
            DecodeError::TooLarge {
                width: 20_000,
                height: 20_000
            }
        );
        assert_eq!(pool.idle_bytes(), 0);
    }

    #[test]
    fn garbage_is_not_an_image() {
        let pool = BufferPool::default();
        assert_eq!(
            decode_into(b"not an image at all", &pool).expect_err("refused"),
            DecodeError::Unsupported
        );
        let mut png = encode(&DynamicImage::new_rgba8(8, 8), ImageFormat::Png);
        let len = png.len();
        png.truncate(len / 2);
        assert!(matches!(
            decode_into(&png, &pool),
            Err(DecodeError::Corrupt(_))
        ));
    }

    #[test]
    fn the_buffer_of_a_failed_decode_goes_back_to_the_pool() {
        let pool = BufferPool::default();
        let mut png = encode(
            &DynamicImage::ImageRgba32F(sample(200, 200))
                .to_rgba8()
                .into(),
            ImageFormat::Png,
        );
        let len = png.len();
        png.truncate(len - 40);
        assert!(decode_into(&png, &pool).is_err());
        assert!(pool.idle_bytes() > 0);
    }

    /// PNG's CRC-32, for the rewritten header.
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
}
