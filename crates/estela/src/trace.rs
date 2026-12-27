//! The picture under a board that is traced: where its file is, how it is read and how
//! large it is.
//!
//! In a document that is open its path is a whole one, so it is found whatever file the
//! document is saved to. In a file it is from where that file is.

use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use estela_core::doc::{Board, Document};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader};
use kurbo::{Rect, Size};

/// How the files of the pictures it reads end.
pub const ENDINGS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

/// The most pixels a picture has along a side once it is read: as many as a large window
/// shows. It is read once, and never again for how near it is seen.
pub const MOST: u32 = 2048;

/// A picture that was read, four bytes for each pixel.
#[derive(Debug, PartialEq, Eq)]
pub struct Pixels {
    /// How many it has across and down.
    pub size: (u32, u32),
    /// Its colours in sRGB, and how much each covers.
    pub bytes: Vec<u8>,
}

/// Whether `path` ends as a picture that can be traced does.
#[must_use]
pub fn is_picture(path: &Path) -> bool {
    let ending = path.extension().and_then(|e| e.to_str());
    ending.is_some_and(|e| ENDINGS.iter().any(|known| e.eq_ignore_ascii_case(known)))
}

fn open(path: &Path) -> Result<(impl ImageDecoder, Orientation), String> {
    let wrong = |e: &dyn std::fmt::Display| format!("{} can't be read: {e}", path.display());
    let reader = ImageReader::open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!("The picture to trace is not there: {}", path.display())
        } else {
            wrong(&e)
        }
    })?;
    let reader = reader.with_guessed_format().map_err(|e| wrong(&e))?;
    let mut decoder = reader.into_decoder().map_err(|e| wrong(&e))?;
    // A camera writes a picture as it was held, and beside it which way is up.
    let way = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    Ok((decoder, way))
}

/// How large the picture at `path` is, from the start of its file.
///
/// # Errors
/// When it is not there or is no picture.
pub fn size(path: &Path) -> Result<Size, String> {
    let (decoder, way) = open(path)?;
    let (w, h) = decoder.dimensions();
    let (w, h) = match way {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (h, w),
        _ => (w, h),
    };
    Ok(Size::new(f64::from(w), f64::from(h)))
}

/// Reads the picture at `path`, made smaller when a side has more than [`MOST`].
///
/// # Errors
/// When it is not there or is no picture.
pub fn read(path: &Path) -> Result<Pixels, String> {
    let (decoder, way) = open(path)?;
    let mut picture = DynamicImage::from_decoder(decoder)
        .map_err(|e| format!("{} can't be read: {e}", path.display()))?;
    if picture.width().max(picture.height()) > MOST {
        picture = picture.thumbnail(MOST, MOST);
    }
    picture.apply_orientation(way);
    let picture = picture.into_rgba8();
    Ok(Pixels {
        size: picture.dimensions(),
        bytes: picture.into_raw(),
    })
}

/// Where a picture of `size` goes on a board of `on`: in its middle, whole, and no larger
/// than it is.
#[must_use]
pub fn fitted(size: Size, on: Size) -> Rect {
    let size = size.max(Size::new(1.0, 1.0));
    let scale = (on.width / size.width).min(on.height / size.height);
    let size = size * scale.min(1.0);
    let corner = (on - size).to_vec2() / 2.0;
    Rect::from_origin_size(corner.to_point(), size)
}

/// The part of `board` its picture is under, when it has one that shows.
#[must_use]
pub fn place(board: &Board) -> Option<Rect> {
    let trace = board.trace.as_ref()?;
    if trace.hidden || trace.opacity <= 0.0 {
        return None;
    }
    let whole = Rect::new(0.0, 0.0, board.width, board.height);
    let place = trace.rect().intersect(whole);
    (place.area() > 0.0).then_some(place)
}

/// `path` from the folder of `file`, with `/` between two on every system, or as it is
/// when there is no way from there to it.
#[must_use]
pub fn from_file<'a>(path: &'a str, file: &Path) -> Cow<'a, str> {
    let whole = Path::new(path);
    let way = file.parent().and_then(|folder| way(folder, whole));
    way.map_or(Cow::Borrowed(path), Cow::Owned)
}

fn way(from: &Path, to: &Path) -> Option<String> {
    if !(from.is_absolute() && to.is_absolute()) {
        return None;
    }
    let (mut a, mut b) = (from.components().peekable(), to.components().peekable());
    let mut shared = 0;
    while let (Some(x), Some(y)) = (a.peek(), b.peek()) {
        if x != y {
            break;
        }
        shared += usize::from(!matches!(x, Component::RootDir | Component::Prefix(_)));
        a.next();
        b.next();
    }
    // Another disk, or nothing in common but the root: it would not be found sooner by
    // going up all the way.
    if shared == 0 {
        return None;
    }
    let mut out = String::new();
    for _ in a {
        out.push_str("../");
    }
    for (n, part) in b.enumerate() {
        if n > 0 {
            out.push('/');
        }
        out.push_str(part.as_os_str().to_str()?);
    }
    Some(out)
}

/// Makes the path of each picture of `document`, which was read from `file`, a whole one.
pub fn resolve(document: &mut Document, file: &Path) {
    let Some(folder) = file.parent() else {
        return;
    };
    for board in &mut document.boards {
        if board.trace.is_none() {
            continue;
        }
        if let Some(trace) = &mut Arc::make_mut(board).trace {
            trace.path = tidy(&folder.join(&trace.path)).display().to_string();
        }
    }
}

/// `path` with no `.` and no `..` in it.
fn tidy(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}
