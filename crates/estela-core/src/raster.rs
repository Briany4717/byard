//! A board as a picture, drawn here and not by a graphics card, so it is the same on
//! any computer and with no window.

use std::sync::Arc;

use kurbo::{Affine, Point, Rect};

use crate::doc::{Board, Document};
use crate::eval::{Evaluator, Piece, along, goes_along, ring_count, rings};
use crate::geom::{self, Region, Winding};
use crate::icon::Drawn;
use crate::paint::{Paint, Ramp, Rgba};

/// The longest side a picture may have.
pub const MOST: u32 = 16_384;

/// Some pixels: red, green, blue and alpha of each, not multiplied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    /// How wide it is.
    pub width: u32,
    /// How high it is.
    pub height: u32,
    /// Its bytes, row after row.
    pub rgba: Vec<u8>,
}

/// Where a picture is drawn before it is one.
struct Canvas {
    width: usize,
    height: usize,
    /// Colour multiplied by alpha, and alpha, each from 0 to 1.
    pixels: Vec<[f32; 4]>,
    /// How much of each pixel's left side the edges cross, to be added along the row.
    covered: Vec<f32>,
    to: Affine,
}

/// What a region is painted with.
enum Ink<'a> {
    Flat(Rgba),
    Ramp(&'a Ramp),
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "pixels of a picture of at most 16384 a side"
)]
impl Canvas {
    fn new(width: u32, height: u32, to: Affine) -> Self {
        let (width, height) = (width as usize, height as usize);
        Self {
            width,
            height,
            pixels: vec![[0.0; 4]; width * height],
            covered: vec![0.0; (width + 1) * height],
            to,
        }
    }

    /// Adds what the edge from `a` to `b` covers. The regions have no overlaps and go
    /// round their holes the other way, so the sum along a row is how much of each
    /// pixel is inside.
    fn edge(&mut self, a: Point, b: Point) {
        if (a.y - b.y).abs() < 1e-12 {
            return;
        }
        let (sign, top, low) = if a.y < b.y { (1.0, a, b) } else { (-1.0, b, a) };
        let slope = (low.x - top.x) / (low.y - top.y);
        let from = top.y.max(0.0);
        let to = low.y.min(self.height as f64);
        if from >= to {
            return;
        }
        let right = self.width as f64;
        let mut row = from.floor();
        while row < to {
            let (y0, y1) = (from.max(row), to.min(row + 1.0));
            let high = y1 - y0;
            let x0 = top.x + (y0 - top.y) * slope;
            let x1 = top.x + (y1 - top.y) * slope;
            let (left, far) = (x0.min(x1), x0.max(x1));
            let line = row as usize * (self.width + 1);
            row += 1.0;
            if high <= 0.0 {
                continue;
            }
            if left >= right {
                continue;
            }
            let (left, far) = (left.clamp(0.0, right), far.clamp(0.0, right));
            let mut col = left.floor().min(right - 1.0);
            let wide = far - left;
            // Shares of the edge's height per column it goes through.
            let mut given = 0.0;
            loop {
                let end = (col + 1.0).min(far);
                let begin = left.max(col);
                let share = if wide < 1e-9 {
                    1.0 - given
                } else {
                    (end - begin).max(0.0) / wide
                };
                let part = high * share * sign;
                // Right of the edge all of the pixel is covered, and in its own
                // column what is right of its middle.
                let inside = (col + 1.0 - f64::midpoint(begin, end)).clamp(0.0, 1.0);
                let i = line + col as usize;
                self.covered[i] += (part * inside) as f32;
                self.covered[i + 1] += (part * (1.0 - inside)) as f32;
                given += share;
                col += 1.0;
                if col >= far || col >= right || given >= 1.0 - 1e-9 {
                    break;
                }
            }
        }
    }

    fn paint(&mut self, region: &Region, ink: &Ink<'_>, much: f64) {
        if much <= 0.0 {
            return;
        }
        let mut box_ = Rect::new(f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for ring in region.shapes().iter().flatten() {
            let mut last = ring[ring.len() - 1];
            for &p in ring {
                let (a, b) = (
                    self.to * Point::new(last[0], last[1]),
                    self.to * Point::new(p[0], p[1]),
                );
                box_ = box_.union_pt(b);
                self.edge(a, b);
                last = p;
            }
        }
        if box_.x0 > box_.x1 {
            return;
        }
        let rows = box_.y0.max(0.0) as usize..(box_.y1.ceil().max(0.0) as usize).min(self.height);
        let start = box_.x0.max(0.0) as usize;
        let back = self.to.inverse();
        for y in rows {
            let line = y * (self.width + 1);
            let mut sum = 0.0_f32;
            for x in start..self.width {
                sum += std::mem::take(&mut self.covered[line + x]);
                let cover = sum.abs().min(1.0);
                if cover < 1.0 / 1024.0 {
                    continue;
                }
                let color = match ink {
                    Ink::Flat(c) => *c,
                    Ink::Ramp(ramp) => {
                        ramp.color(back * Point::new(x as f64 + 0.5, y as f64 + 0.5))
                    }
                };
                let alpha = cover * much as f32 * f32::from(color.a) / 255.0;
                let pixel = &mut self.pixels[y * self.width + x];
                for (i, c) in [color.r, color.g, color.b].into_iter().enumerate() {
                    pixel[i] = f32::from(c) / 255.0 * alpha + pixel[i] * (1.0 - alpha);
                }
                pixel[3] = alpha + pixel[3] * (1.0 - alpha);
            }
            self.covered[line + self.width] = 0.0;
        }
    }

    /// Puts so `much` of `over` on it, which is as large.
    fn put(&mut self, over: &Self, much: f64) {
        for (under, over) in self.pixels.iter_mut().zip(&over.pixels) {
            let left = 1.0 - over[3] * much as f32;
            for (u, o) in under.iter_mut().zip(over) {
                *u = o * much as f32 + *u * left;
            }
        }
    }

    fn done(self) -> Picture {
        let byte = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
        let rgba = self
            .pixels
            .iter()
            .flat_map(|[r, g, b, a]| {
                let k = if *a > 0.0 { 1.0 / a } else { 0.0 };
                [byte(r * k), byte(g * k), byte(b * k), byte(*a)]
            })
            .collect();
        Picture {
            width: self.width as u32,
            height: self.height as u32,
            rgba,
        }
    }
}

/// How a picture is made.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    /// How many pixels a unit of the board is.
    pub scale: f64,
    /// Whether its colours are the ones on a dark ground.
    pub dark: bool,
    /// Whether what is behind the board is in it.
    pub ground: bool,
}

/// How many pixels a side of `long` units has at `scale`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "held between 1 and 16384"
)]
fn side(long: f64, scale: f64) -> u32 {
    (long * scale).round().clamp(1.0, f64::from(MOST)) as u32
}

/// `board` as a picture.
#[must_use]
pub fn draw(
    document: &Document,
    board: &Board,
    evaluator: &mut Evaluator,
    options: Options,
) -> Picture {
    let (width, height) = (
        side(board.width, options.scale),
        side(board.height, options.scale),
    );
    let mut canvas = Canvas::new(width, height, Affine::scale(options.scale));
    let color = |ink: &crate::paint::Ink| document.color(ink, options.dark);
    let tolerance = Evaluator::tolerance(board).min(0.1 / options.scale.max(1e-6));
    if options.ground && board.ground.is_some() {
        let whole = Rect::new(0.0, 0.0, board.width, board.height);
        let piece = Piece::new(
            0,
            kurbo::Shape::to_path(&whole, 0.1),
            board.ground.duplicate(),
        );
        paint_piece(&mut canvas, &piece, tolerance, &color);
    }
    for pieces in evaluator.board(board) {
        for piece in pieces.iter() {
            paint_piece(&mut canvas, piece, tolerance, &color);
        }
    }
    canvas.done()
}

/// Paints `piece`. One that is seen through and is painted in more than one go is
/// painted whole first, so what is under its line does not come through.
fn paint_piece(
    canvas: &mut Canvas,
    piece: &Piece,
    tolerance: f64,
    color: &impl Fn(&crate::paint::Ink) -> Rgba,
) {
    let line = piece.stroke.as_ref().filter(|s| s.width > 0.0);
    let goes = usize::from(piece.fill.is_some())
        + line.map_or(0, |s| if goes_along(&s.paint) { 2 } else { 1 })
        + usize::from(piece.glow > 0.0);
    if piece.opacity > 0.999 || goes < 2 {
        paint_whole(canvas, piece, piece.opacity, tolerance, color);
    } else if piece.opacity > 0.0 {
        let mut own = Canvas {
            pixels: vec![[0.0; 4]; canvas.pixels.len()],
            covered: vec![0.0; canvas.covered.len()],
            ..*canvas
        };
        paint_whole(&mut own, piece, 1.0, tolerance, color);
        canvas.put(&own, piece.opacity);
    }
}

fn paint_whole(
    canvas: &mut Canvas,
    piece: &Piece,
    opacity: f64,
    tolerance: f64,
    color: &impl Fn(&crate::paint::Ink) -> Rgba,
) {
    let clip = piece
        .clip
        .as_ref()
        .map(|c| Region::of(c, Winding::NonZero, tolerance));
    let seen = |region: Region| match &clip {
        Some(clip) => region.within(clip),
        None => region,
    };
    if piece.glow > 0.0 {
        let whole = piece.region(tolerance);
        let paint = if piece.fill.is_some() {
            Some(&piece.fill)
        } else {
            piece.stroke.as_ref().map(|s| &s.paint)
        };
        if let Some(ink) = paint.and_then(Paint::first) {
            let pixels = canvas.to.as_coeffs()[0];
            for (wide, much) in rings(piece.glow, ring_count(piece.glow * pixels)) {
                let ring = seen(whole.offset(wide / 2.0));
                canvas.paint(&ring, &Ink::Flat(color(ink)), opacity * much);
            }
        }
    }
    let mut fill = |region: Region, paint: &Paint, area: Option<Rect>| match paint {
        Paint::None => {}
        Paint::Flat(ink) => canvas.paint(&region, &Ink::Flat(color(ink)), opacity),
        Paint::Gradient(g) => {
            let area = area.unwrap_or(Rect::ZERO);
            let ramp = Ramp::new(g, area, piece.turned, color);
            canvas.paint(&region, &Ink::Ramp(&ramp), opacity);
        }
    };
    if piece.fill.is_some() {
        let region = seen(Region::of(&piece.path, piece.winding, tolerance));
        fill(region, &piece.fill, piece.bounds());
    }
    let Some(stroke) = piece.stroke.as_ref().filter(|s| s.width > 0.0) else {
        return;
    };
    if goes_along(&stroke.paint) {
        if let Paint::Gradient(g) = &stroke.paint {
            let ramp = Ramp::new(g, Rect::ZERO, 0.0, color);
            // Each part has the ends the line has, and the next covers its end.
            let dash = stroke.dash.map(|d| (d, stroke.offset));
            for (path, t) in along(&piece.path, dash, 96, tolerance) {
                let line = Region::stroked(&path, stroke.width, stroke.cap, stroke.join, tolerance);
                canvas.paint(&seen(line), &Ink::Flat(ramp.at(t)), opacity);
            }
        }
        return;
    }
    let region = seen(piece.line_region(stroke, tolerance));
    fill(region, &stroke.paint, piece.reach());
}

/// An icon as a picture of `size` pixels a side, its lines in one colour and its drop
/// in another.
#[must_use]
pub fn draw_icon(icon: &Drawn, grid: f64, size: u32, ink: Rgba, drop: Rgba) -> Picture {
    let size = size.clamp(1, MOST);
    let mut canvas = Canvas::new(size, size, Affine::scale(f64::from(size) / grid));
    if ink == drop {
        canvas.paint(&icon.whole(), &Ink::Flat(ink), 1.0);
    } else {
        canvas.paint(&icon.ink, &Ink::Flat(ink), 1.0);
        canvas.paint(&icon.drop, &Ink::Flat(drop), 1.0);
    }
    canvas.done()
}

/// `picture` as a PNG.
///
/// # Errors
/// When it can't be written, which for a picture made here is never.
pub fn png(picture: &Picture) -> Result<Vec<u8>, String> {
    pngs(std::slice::from_ref(picture), 0)
}

/// `frames`, each shown for `ms`, as one PNG that moves and starts again.
///
/// # Errors
/// When there are none, or they are not all of one size.
pub fn pngs(frames: &[Picture], ms: u16) -> Result<Vec<u8>, String> {
    let first = frames.first().ok_or("there is nothing to write")?;
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, first.width, first.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    if frames.len() > 1 {
        let count = u32::try_from(frames.len()).map_err(|e| e.to_string())?;
        encoder.set_animated(count, 0).map_err(|e| e.to_string())?;
        encoder
            .set_frame_delay(ms, 1000)
            .map_err(|e| e.to_string())?;
    }
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    for frame in frames {
        if (frame.width, frame.height) != (first.width, first.height) {
            return Err("the pictures are not of one size".into());
        }
        writer
            .write_image_data(&frame.rgba)
            .map_err(|e| e.to_string())?;
    }
    writer.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

/// The motion of `board` as pictures, `fps` a second.
#[must_use]
pub fn frames(
    document: &Document,
    board: &Arc<Board>,
    evaluator: &mut Evaluator,
    options: Options,
    fps: f64,
) -> Vec<Picture> {
    let whole = board.motion.length(board);
    let step = 1000.0 / fps.max(1.0);
    let mut out = Vec::new();
    let mut ms = 0.0;
    // Ten minutes of it would be a film.
    while ms < whole && out.len() < 1200 {
        let now = crate::motion::at(board, ms);
        out.push(draw(document, &now, evaluator, options));
        ms += step;
    }
    out
}

/// The box round all of `pieces` with their lines and their light.
#[must_use]
pub fn reach(pieces: &[Arc<Vec<Piece>>]) -> Option<Rect> {
    pieces
        .iter()
        .flat_map(|p| p.iter())
        .map(|p| p.reach().map(|r| r.inflate(p.glow, p.glow)))
        .fold(None, geom::joined)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{Body, Node};
    use crate::paint::{Gradient, Ink as Color};
    use crate::shape::Shape;

    fn board(nodes: Vec<Node>) -> (Document, Board) {
        let mut board = Board::new(1, "A", 20.0, 10.0);
        board.nodes = nodes.into_iter().map(Arc::new).collect();
        (Document::default(), board)
    }

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64, fill: Paint) -> Node {
        Node {
            fill,
            ..Node::new(
                1,
                "Box",
                Body::Shape(Shape::Rect {
                    rect: Rect::new(x0, y0, x1, y1),
                    radii: [0.0; 4],
                    smooth: 0.0,
                }),
            )
        }
    }

    const PLAIN: Options = Options {
        scale: 1.0,
        dark: false,
        ground: true,
    };

    fn pixel(p: &Picture, x: usize, y: usize) -> [u8; 4] {
        let i = (y * p.width as usize + x) * 4;
        [p.rgba[i], p.rgba[i + 1], p.rgba[i + 2], p.rgba[i + 3]]
    }

    #[test]
    fn a_pixel_has_as_much_as_is_covered_of_it() {
        let red = Paint::Flat(Color::Own(Rgba::rgb(255, 0, 0)));
        let (document, board) = board(vec![rect(2.0, 2.0, 5.5, 8.25, red)]);
        let p = draw(
            &document,
            &board,
            &mut Evaluator::new(Arc::default()),
            PLAIN,
        );
        assert_eq!((p.width, p.height), (20, 10));
        assert_eq!(pixel(&p, 3, 4), [255, 0, 0, 255]);
        assert_eq!(pixel(&p, 5, 4), [255, 0, 0, 128]);
        assert_eq!(pixel(&p, 3, 8), [255, 0, 0, 64]);
        assert_eq!(pixel(&p, 1, 4)[3], 0);
        assert_eq!(pixel(&p, 6, 4)[3], 0);
    }

    #[test]
    fn a_ramp_goes_over_its_shape_and_half_a_colour_lets_the_ground_through() {
        let mut ramp = Gradient::between(Color::Own(Rgba::BLACK), Color::Own(Rgba::WHITE));
        ramp.angle = 0.0;
        let half = Paint::Flat(Color::Own(Rgba::rgb(0, 0, 0).faded(0.5)));
        let (document, mut board) = board(vec![
            rect(0.0, 0.0, 20.0, 5.0, Paint::Gradient(ramp)),
            rect(0.0, 5.0, 20.0, 10.0, half),
        ]);
        board.ground = Paint::Flat(Color::Own(Rgba::WHITE));
        let p = draw(
            &document,
            &board,
            &mut Evaluator::new(Arc::default()),
            PLAIN,
        );
        assert!(pixel(&p, 0, 2)[0] < 20 && pixel(&p, 19, 2)[0] > 235);
        let gray = pixel(&p, 10, 7);
        assert!(gray[0].abs_diff(127) <= 1 && gray[3] == 255, "{gray:?}");
    }

    #[test]
    fn a_picture_is_a_png_and_several_move() {
        let red = Paint::Flat(Color::Own(Rgba::rgb(255, 0, 0)));
        let (document, board) = board(vec![rect(2.0, 2.0, 5.0, 8.0, red)]);
        let p = draw(
            &document,
            &board,
            &mut Evaluator::new(Arc::default()),
            PLAIN,
        );
        let bytes = png(&p).unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(&bytes))
            .read_info()
            .unwrap();
        let mut back = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut back).unwrap();
        assert_eq!(back, p.rgba);
        let other = Picture {
            width: p.width,
            height: p.height,
            rgba: Vec::from(p.rgba.as_slice()),
        };
        let moving = pngs(&[other, p], 40).unwrap();
        assert!(moving.windows(4).any(|w| w == b"acTL"));
    }
}
