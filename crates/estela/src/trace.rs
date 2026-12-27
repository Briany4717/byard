//! Helpers for trace pictures laid under a board: path resolution, image decoding,
//! fitting, downsampling, and straight-sRGB-RGBA opacity baking.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use estela_core::doc::Document;
use image::imageops::FilterType;
use image::{ImageReader, RgbaImage};

/// File extensions supported for trace pictures.
pub const EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

/// Whether `path` has a supported trace picture extension (case-insensitive).
#[must_use]
pub fn is_trace_image(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    EXTENSIONS
        .iter()
        .any(|allowed| ext.eq_ignore_ascii_case(allowed))
}

/// Converts `image` to a portable slash-separated path relative to `doc_file`'s parent
/// directory when `doc_file` is `Some`. Falls back to `image` as-is when there is no
/// document file or when the paths do not share a root/prefix.
#[must_use]
pub fn relative_path(image: &Path, doc_file: Option<&Path>) -> String {
    let Some(base) = doc_file.and_then(Path::parent) else {
        return image.display().to_string();
    };
    if let Ok(stripped) = image.strip_prefix(base) {
        return slash_path(stripped);
    }
    let rel = diff_paths(image, base);
    rel.map_or_else(|| image.display().to_string(), |p| slash_path(&p))
}

fn slash_path(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            Component::CurDir => Some(String::from(".")),
            Component::ParentDir => Some(String::from("..")),
            Component::RootDir | Component::Prefix(_) => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn diff_paths(path: &Path, base: &Path) -> Option<PathBuf> {
    if path.is_absolute() != base.is_absolute() {
        return None;
    }
    let mut ita = path.components();
    let mut itb = base.components();
    let mut comps: Vec<Component<'_>> = Vec::new();
    loop {
        match (ita.next(), itb.next()) {
            (None, None) => break,
            (Some(a), None) => {
                comps.push(a);
                comps.extend(ita);
                break;
            }
            (None, Some(b)) => {
                if !matches!(b, Component::CurDir) {
                    comps.push(Component::ParentDir);
                }
                for _ in itb {
                    comps.push(Component::ParentDir);
                }
                break;
            }
            (Some(a), Some(b)) if comps.is_empty() && a == b => {}
            (Some(a), Some(b)) => {
                if matches!(a, Component::Prefix(_) | Component::RootDir)
                    || matches!(b, Component::Prefix(_) | Component::RootDir)
                {
                    return None;
                }
                if !matches!(b, Component::CurDir) {
                    comps.push(Component::ParentDir);
                }
                for _ in itb {
                    comps.push(Component::ParentDir);
                }
                comps.push(a);
                comps.extend(ita);
                break;
            }
        }
    }
    Some(comps.into_iter().collect())
}

/// Resolves a stored `trace.path` against the open document file's parent directory.
#[must_use]
pub fn resolve_path(stored: &str, doc_file: Option<&Path>) -> PathBuf {
    let path = Path::new(stored);
    if path.is_absolute() {
        return crate::studio::path_copy(path);
    }
    if let Some(base) = doc_file.and_then(Path::parent) {
        return base.join(path);
    }
    crate::studio::path_copy(path)
}

/// Places a picture of natural size `(natural_w, natural_h)` centered on a board of
/// size `(board_w, board_h)`, preserving aspect ratio and shrinking only if it is
/// larger than the board.
#[must_use]
pub fn fit_to_board(
    natural_w: f64,
    natural_h: f64,
    board_w: f64,
    board_h: f64,
) -> (f64, f64, f64, f64) {
    let nw = natural_w.max(1.0);
    let nh = natural_h.max(1.0);
    let bw = board_w.max(1.0);
    let bh = board_h.max(1.0);
    let scale = (bw / nw).min(bh / nh).min(1.0);
    let w = nw * scale;
    let h = nh * scale;
    let x = (bw - w) / 2.0;
    let y = (bh - h) / 2.0;
    (x, y, w, h)
}

/// Computes the GPU texture size to upload for a trace image: never upscales above the
/// natural pixel size and never exceeds the sheet's visible pixel size or the trace's
/// projected size on screen.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped positive pixel dimensions"
)]
pub fn texture_size(
    natural: (u32, u32),
    trace_screen_w: f64,
    trace_screen_h: f64,
    sheet_w: f64,
    sheet_h: f64,
) -> (u32, u32) {
    let nat_w = natural.0.max(1);
    let nat_h = natural.1.max(1);
    let max_sheet_w = sheet_w.ceil().max(1.0) as u32;
    let max_sheet_h = sheet_h.ceil().max(1.0) as u32;
    let target_w = trace_screen_w.ceil().max(1.0) as u32;
    let target_h = trace_screen_h.ceil().max(1.0) as u32;
    let tex_w = target_w.min(max_sheet_w).min(nat_w).max(1);
    let tex_h = target_h.min(max_sheet_h).min(nat_h).max(1);
    (tex_w, tex_h)
}

/// Decodes a PNG, JPEG, or WebP picture from disk into straight sRGB RGBA pixels.
///
/// # Errors
/// When the file is missing, unreadable, or not a valid supported picture.
pub fn decode(path: &Path) -> Result<RgbaImage, String> {
    let reader = ImageReader::open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!("Trace picture not found: {}", path.display())
        } else {
            format!("Could not open trace picture {}: {e}", path.display())
        }
    })?;
    let image = reader
        .decode()
        .map_err(|e| format!("Could not read trace picture {}: {e}", path.display()))?;
    Ok(image.into_rgba8())
}

/// Resizes `src` to `(tex_w, tex_h)` if needed and bakes `opacity` (0..=1) into the
/// straight sRGB RGBA alpha channel.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped byte alpha value"
)]
pub fn resize_with_opacity(src: &RgbaImage, tex_w: u32, tex_h: u32, opacity: f64) -> Vec<u8> {
    let mut raw = if src.width() == tex_w && src.height() == tex_h {
        Vec::from(src.as_raw().as_slice())
    } else {
        image::imageops::resize(src, tex_w, tex_h, FilterType::Triangle).into_raw()
    };
    let factor = opacity.clamp(0.0, 1.0);
    if (factor - 1.0).abs() > 1e-6 {
        for alpha in raw.iter_mut().skip(3).step_by(4) {
            let scaled = (f64::from(*alpha) * factor).round().clamp(0.0, 255.0);
            *alpha = scaled as u8;
        }
    }
    raw
}

/// Returns whether any board in `document` has an absolute `trace.path`.
#[must_use]
pub fn has_absolute_path(document: &Document) -> bool {
    document.boards.iter().any(|b| {
        b.trace
            .as_ref()
            .is_some_and(|t| Path::new(&t.path).is_absolute())
    })
}

/// Converts any absolute `trace.path` in `document` to be relative to `saved_file`'s
/// parent directory. Returns `true` if any board was modified.
pub fn relativize_document(document: &mut Document, saved_file: &Path) -> bool {
    let mut changed = false;
    for board in &mut document.boards {
        let next = board.trace.as_ref().and_then(|trace| {
            let p = Path::new(&trace.path);
            if !p.is_absolute() {
                return None;
            }
            let rel = relative_path(p, Some(saved_file));
            (rel != trace.path).then_some(rel)
        });
        if let Some(rel) = next {
            if let Some(trace) = &mut Arc::make_mut(board).trace {
                trace.path = rel;
                changed = true;
            }
        }
    }
    changed
}

/// Per-view cache for the decoded trace picture and its uploaded GPU texture key.
#[derive(Default)]
pub struct TraceCache {
    /// Resolved path currently decoded (or attempted).
    pub decoded_path: Option<PathBuf>,
    /// Decoded straight sRGB RGBA pixels, cached so pan/zoom/opacity never re-decode.
    pub decoded: Option<RgbaImage>,
    /// Last decode error for [`Self::decoded_path`], to avoid re-reading every frame.
    pub error: Option<String>,
    /// Currently uploaded texture parameters.
    pub uploaded: Option<UploadedTrace>,
    /// Whether `TRACE_TEXTURE` currently lives on the GPU.
    pub has_gpu_texture: bool,
}

/// Parameters of the pixels last written to `TRACE_TEXTURE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadedTrace {
    /// Resolved file path.
    pub path: PathBuf,
    /// Texture width in pixels.
    pub tex_w: u32,
    /// Texture height in pixels.
    pub tex_h: u32,
    /// `trace.opacity.to_bits()`.
    pub opacity_bits: u64,
}

impl TraceCache {
    /// Clears the decoded cache (e.g. when the trace file changes).
    pub fn clear_decoded(&mut self) {
        self.decoded_path = None;
        self.decoded = None;
        self.error = None;
    }

    /// Marks the GPU texture as needing re-upload on the next render without dropping
    /// the decoded CPU image.
    pub fn invalidate_gpu(&mut self) {
        self.uploaded = None;
        self.has_gpu_texture = false;
    }
}
