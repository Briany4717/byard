//! An app's icon as macOS draws one.
//!
//! An icon file is one square picture, and on Windows and Linux it is shown as
//! it is. macOS has a shape of its own that every app shares: a rounded square
//! that takes 824 of the 1024 points across, with nothing around it. Since
//! macOS 26 a picture of any other shape is put, smaller, on a grey plate of
//! that shape. So a picture that fills its square is cut to the shape here, and
//! one that does not (an icon that already has the margin, a mark on nothing)
//! is left to the system.

use image::imageops::{FilterType, resize};
use image::{Rgba, RgbaImage};

/// The points across that the shape takes, of the 1024 an icon has.
const SHAPE: f32 = 824.0 / 1024.0;

/// How far from a corner its curve starts, as a share of the shape's side: a
/// radius of 185.4 points of 824, which macOS draws over 1.528 times as much.
const CORNER: f32 = 185.4 * 1.528 / 824.0;

/// The exponent of the superellipse that crosses the corner's diagonal where
/// a circle of that radius does.
const CURVE: f32 = 3.26;

/// An app's icon for macOS, at any size.
pub struct MacIcon {
    picture: RgbaImage,
    /// Whether the picture fills its square, so it is cut to the shape.
    fills: bool,
}

impl MacIcon {
    /// The icon `picture` is, a square one.
    #[must_use]
    pub fn new(mut picture: RgbaImage) -> Self {
        let fills = reaches_every_side(&picture);
        if fills {
            fill_corners(&mut picture);
        }
        Self { picture, fills }
    }

    /// The icon `size` pixels square.
    #[must_use]
    pub fn at(&self, size: u32) -> RgbaImage {
        if !self.fills {
            return resize(&self.picture, size, size, FilterType::Lanczos3);
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "an icon is a few thousand pixels square at most"
        )]
        // As many pixels to each side of it, so it stays in the middle.
        let margin = ((size as f32 * (1.0 - SHAPE)) * 0.5).round() as u32;
        let across = (size - 2 * margin).max(1);
        let mut shape = resize(&self.picture, across, across, FilterType::Lanczos3);
        for (x, y, pixel) in shape.enumerate_pixels_mut() {
            pixel[3] = covered(pixel[3], x, y, across);
        }
        let mut icon = RgbaImage::new(size, size);
        image::imageops::replace(&mut icon, &shape, i64::from(margin), i64::from(margin));
        icon
    }
}

/// Whether the picture is opaque at the middle of its four sides, as one drawn
/// to fill its square is, whatever its corners are.
fn reaches_every_side(picture: &RgbaImage) -> bool {
    let (w, h) = picture.dimensions();
    if w == 0 || h == 0 {
        return false;
    }
    // A pixel or so in, where a curve that touches the side is not blended.
    let (dx, dy) = (w / 64, h / 64);
    [
        (dx, h / 2),
        (w - 1 - dx, h / 2),
        (w / 2, dy),
        (w / 2, h - 1 - dy),
    ]
    .iter()
    .all(|&(x, y)| picture.get_pixel(x, y)[3] == u8::MAX)
}

/// Carries the picture out to its corners: what is not opaque is laid over the
/// first opaque pixel on the way to the middle.
fn fill_corners(picture: &mut RgbaImage) {
    let (w, h) = picture.dimensions();
    for y in 0..h {
        for x in 0..w {
            let pixel = *picture.get_pixel(x, y);
            if pixel[3] == u8::MAX {
                continue;
            }
            if let Some(ground) = opaque_inwards(picture, x, y) {
                picture.put_pixel(x, y, over(pixel, ground));
            }
        }
    }
}

/// The first opaque pixel from `(x, y)` to the middle of the picture.
fn opaque_inwards(picture: &RgbaImage, x: u32, y: u32) -> Option<Rgba<u8>> {
    let (w, h) = picture.dimensions();
    let (across, down) = (w / 2, h / 2);
    let steps = x.abs_diff(across).max(y.abs_diff(down));
    let toward = |from: u32, to: u32, step: u32| {
        let moved = u64::from(from.abs_diff(to)) * u64::from(step) / u64::from(steps.max(1));
        let moved = u32::try_from(moved).unwrap_or(u32::MAX);
        if from < to {
            from + moved
        } else {
            from - moved
        }
    };
    (1..=steps)
        .map(|step| *picture.get_pixel(toward(x, across, step), toward(y, down, step)))
        .find(|pixel| pixel[3] == u8::MAX)
}

/// `top` laid over the opaque `ground`.
fn over(top: Rgba<u8>, ground: Rgba<u8>) -> Rgba<u8> {
    let alpha = u16::from(top[3]);
    let mix = |i: usize| {
        let sum = u16::from(top[i]) * alpha + u16::from(ground[i]) * (255 - alpha);
        u8::try_from((sum + 127) / 255).unwrap_or(u8::MAX)
    };
    Rgba([mix(0), mix(1), mix(2), u8::MAX])
}

/// What is left of `alpha` at pixel `(x, y)` of a shape `side` pixels square,
/// by how much of the pixel is inside it.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "a share of a pixel's 255"
)]
fn covered(alpha: u8, x: u32, y: u32, side: u32) -> u8 {
    const ACROSS: u16 = 4;
    let corner = side as f32 * CORNER;
    // How far into a corner a coordinate is: 0 where its curve starts, 1 at
    // the side.
    let into = |at: f32| {
        let from_side = at.min(side as f32 - at);
        ((corner - from_side) / corner).max(0.0)
    };
    if into(x as f32 + 0.5) == 0.0 || into(y as f32 + 0.5) == 0.0 {
        return alpha;
    }
    let part = |i: u16| (f32::from(i) + 0.5) / f32::from(ACROSS);
    let inside = (0..ACROSS * ACROSS)
        .filter(|i| {
            let dx = into(x as f32 + part(i % ACROSS));
            let dy = into(y as f32 + part(i / ACROSS));
            dx.powf(CURVE) + dy.powf(CURVE) <= 1.0
        })
        .count();
    (f32::from(alpha) * inside as f32 / f32::from(ACROSS * ACROSS)).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    const INK: Rgba<u8> = Rgba([10, 200, 90, 255]);
    const NOTHING: Rgba<u8> = Rgba([0; 4]);

    /// A disc that touches the four sides of its square.
    fn disc(size: u32) -> RgbaImage {
        let half = f64::from(size) / 2.0;
        RgbaImage::from_fn(size, size, |x, y| {
            let (dx, dy) = (f64::from(x) + 0.5 - half, f64::from(y) + 0.5 - half);
            if dx.hypot(dy) <= half { INK } else { NOTHING }
        })
    }

    #[test]
    fn a_picture_that_fills_its_square_gets_the_shape_and_the_margin() {
        for picture in [disc(256), RgbaImage::from_pixel(256, 256, INK)] {
            let icon = MacIcon::new(picture).at(256);
            assert_eq!(icon.dimensions(), (256, 256));
            // 100 of 1024 points around it, which is 25 pixels of 256.
            for (at, inside) in [
                ((24, 128), false),
                ((25, 128), true),
                ((128, 230), true),
                ((128, 231), false),
                // Its corners are cut, and what was not drawn of them is in
                // the picture's own colour.
                ((27, 27), false),
                ((45, 45), true),
            ] {
                let pixel = *icon.get_pixel(at.0, at.1);
                assert_eq!(
                    pixel,
                    if inside {
                        INK
                    } else {
                        Rgba([pixel[0], pixel[1], pixel[2], 0])
                    },
                    "{at:?}"
                );
            }
        }
    }

    #[test]
    fn a_picture_with_a_margin_is_left_as_it_is() {
        let mut picture = RgbaImage::new(64, 64);
        for (x, y) in (20..44).flat_map(|x| (20..44).map(move |y| (x, y))) {
            picture.put_pixel(x, y, INK);
        }
        let icon = MacIcon::new(picture).at(64);
        assert_eq!(*icon.get_pixel(20, 20), INK);
        assert_eq!(*icon.get_pixel(43, 43), INK);
        assert_eq!(icon.get_pixel(18, 32)[3], 0);
        assert_eq!(icon.get_pixel(2, 2)[3], 0);
    }

    #[test]
    fn it_has_every_size_an_icon_file_asks_for() {
        let icon = MacIcon::new(disc(128));
        for size in [16, 32, 64, 128] {
            let at = icon.at(size);
            assert_eq!(at.dimensions(), (size, size));
            assert_eq!(at.get_pixel(size / 2, size / 2)[3], u8::MAX);
            assert_eq!(at.get_pixel(0, 0)[3], 0);
        }
    }
}
