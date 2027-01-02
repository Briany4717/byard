//! From bytes to a frame.

use std::sync::{Arc, Mutex, PoisonError};

use rustc_hash::FxHashMap;

use super::bytes::{In, sane};
use super::{
    BACKDROP, BOXES, CANVAS, CLIP, DECORATED, DRAWING, END, FACE, FILL, GROUP, GROUP_END, ICON,
    LAYER, LIT, MAKE, NO_CLIP, PICTURE, RELEASE, RELEASE_VIEW, RIPPLE, Refused, SOLID, TEXT,
    TEXTURE, VECTOR, WRITE,
};
use crate::encoder::texture_quad::TextureQuadInstance;
use crate::encoder::vector_msdf::{ATLAS_LAYERS, ATLAS_SIZE, GUEST_ROWS};
use crate::frame::{
    AtlasUpload, BLUR_MAX_RADIUS, BackdropInstance, BoxInstance, CanvasFill, CanvasShape, ClipMask,
    DecoratedBox, FillMesh, FontFace, FontTable, ImageFit, MAX_FUSED_ELEMENTS, Rect, RenderFrame,
    RippleInstance, ShapeRecord, TextAlign, TextLine, TextureSampler, Transform, VectorInstance,
};
use crate::light::{Light, LightLook};
use crate::render::{
    ClipShape, NativeViewId, OwnedTextureSource, TextureDesc, TextureFormat, TextureKey,
};
use crate::text::TypeSpacing;

type Read<T> = Result<T, Refused>;

/// The most one program draws in a frame: the depth buffer tells 65,536 apart,
/// and the program around it needs some of them.
const MAX_PRIMITIVES: usize = 48_000;

/// The textures its views may keep at once.
const MAX_TEXTURES: usize = 256;

/// The edge of an icon's picture.
const CELL: u32 = 32;

/// The edge of the atlas.
#[allow(clippy::cast_precision_loss)]
const SIZE: f32 = ATLAS_SIZE as f32;

/// Where the icons of guests are kept: one square of the atlas each, whichever
/// of them shows it.
static CELLS: Mutex<Cells> = Mutex::new(Cells(Vec::new()));

/// What is in each square, and how many use it.
#[derive(Debug)]
struct Cells(Vec<Option<(Arc<[u8]>, usize)>>);

impl Cells {
    /// A square with `picture` in it, and whether it has yet to be put there.
    /// `None` when none is left.
    fn hold(&mut self, picture: &[u8]) -> Option<(u32, bool)> {
        let held = self.0.iter_mut().enumerate().find_map(|(at, cell)| {
            let (there, users) = cell.as_mut()?;
            (**there == *picture).then(|| {
                *users += 1;
                at
            })
        });
        if let Some(at) = held {
            return Some((u32::try_from(at).ok()?, false));
        }
        let free = self.0.iter().position(Option::is_none);
        let at = match free {
            Some(at) => at,
            None if self.0.len() < (GUEST_ROWS * (ATLAS_SIZE / CELL)) as usize => {
                self.0.push(None);
                self.0.len() - 1
            }
            None => return None,
        };
        self.0[at] = Some((picture.into(), 1));
        Some((u32::try_from(at).ok()?, true))
    }

    fn leave(&mut self, at: u32) {
        if let Some(cell) = self.0.get_mut(at as usize)
            && let Some((_, users)) = cell
        {
            *users -= 1;
            if *users == 0 {
                *cell = None;
            }
        }
    }

    /// Where the square is, in the last rows of the atlas.
    fn place(at: u32) -> (u32, u32) {
        let row = ATLAS_SIZE / CELL;
        let first = row - GUEST_ROWS;
        (at % row * CELL, (first + at / row) * CELL)
    }
}

fn cells() -> std::sync::MutexGuard<'static, Cells> {
    CELLS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A texture that a view of the guest keeps.
#[derive(Debug)]
struct Kept {
    /// The view and the key it has there.
    there: [u64; 2],
    /// The key it has here.
    here: TextureKey,
    desc: TextureDesc,
}

/// A program of another process, as the one around it sees it: its last
/// drawing, and what it was told once.
#[derive(Debug, Default)]
pub struct Guest {
    drawing: Vec<u8>,
    faces: Vec<FontFace>,
    /// The faces of the frame around it and its own, and which table that was.
    together: Option<(Arc<FontTable>, Arc<FontTable>)>,
    /// Where each of its icons is, by where it has it.
    icons: FxHashMap<[u32; 3], u32>,
    textures: Vec<Kept>,
    /// The next key for one of them.
    next_key: u64,
    /// What the next frame has to do before it draws.
    uploads: Vec<AtlasUpload>,
    /// The number of the next of them.
    next_upload: u64,
    requests: Vec<OwnedTextureSource>,
}

impl Drop for Guest {
    fn drop(&mut self) {
        let mut cells = cells();
        for at in self.icons.values() {
            cells.leave(*at);
        }
    }
}

impl Guest {
    /// A program that has drawn nothing yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether there is something to show.
    #[must_use]
    pub fn has_drawn(&self) -> bool {
        !self.drawing.is_empty()
    }

    /// Takes a message of its [`Writer`](super::Writer).
    ///
    /// # Errors
    ///
    /// Something in it is not what a writer writes. What came after that was
    /// not taken, so the program is not to be listened to any more.
    pub fn take(&mut self, mut message: Vec<u8>) -> Read<()> {
        let mut r = In(&message);
        loop {
            match r.u8()? {
                DRAWING => break,
                FACE => {
                    let (declared, resolved, bytes) = (r.text()?, r.text()?, r.blob()?);
                    if self.faces.iter().all(|face| *face.bytes != *bytes) {
                        self.together = None;
                        self.faces.push(FontFace {
                            declared: declared.to_owned(),
                            resolved: resolved.into(),
                            bytes: bytes.into(),
                        });
                    }
                }
                ICON => self.take_icon(&mut r)?,
                MAKE => {
                    let there = r.pod()?;
                    let size: [u32; 2] = r.pod()?;
                    let format = match r.u8()? {
                        0 => TextureFormat::Rgba8Srgb,
                        1 => TextureFormat::Rgba8Unorm,
                        2 => TextureFormat::Bgra8Srgb,
                        3 => TextureFormat::Bgra8Unorm,
                        _ => return Err(Refused("an unknown kind of texture")),
                    };
                    self.make(there, TextureDesc::new((size[0], size[1]), format))?;
                }
                WRITE => {
                    let there = r.pod()?;
                    let [x, y, width, height]: [u32; 4] = r.pod()?;
                    let pixels = r.blob()?;
                    let kept = self.kept(there)?;
                    let (across, down) = kept.desc.size;
                    let inside = |at: u32, side: u32, all: u32| {
                        at.checked_add(side).is_some_and(|end| end <= all)
                    };
                    let bytes = u64::from(width) * u64::from(height) * 4;
                    if !inside(x, width, across)
                        || !inside(y, height, down)
                        || pixels.len() as u64 != bytes
                    {
                        return Err(Refused("pixels that are not in the texture"));
                    }
                    let (view, key) = (NativeViewId::new(0), kept.here);
                    self.requests.push(OwnedTextureSource::Write {
                        view,
                        key,
                        rect: (x, y, width, height),
                        pixels: Arc::new(pixels.to_vec()),
                    });
                }
                RELEASE => {
                    let there: [u64; 2] = r.pod()?;
                    self.release(|kept| kept.there == there);
                }
                RELEASE_VIEW => {
                    let view: u64 = r.pod()?;
                    self.release(|kept| kept.there[0] == view);
                }
                _ => return Err(Refused("an unknown message")),
            }
        }
        let told = message.len() - r.0.len();
        message.drain(..told);
        self.drawing = message;
        Ok(())
    }

    fn take_icon(&mut self, r: &mut In<'_>) -> Read<()> {
        let [layer, x, y, width, height]: [u32; 5] = r.pod()?;
        let picture = r.blob()?;
        let size = u64::from(width) * u64::from(height) * 4;
        if width > CELL || height > CELL || size == 0 || picture.len() as u64 != size {
            return Err(Refused("an icon that is not one"));
        }
        let mut cells = cells();
        let held = cells.hold(picture);
        if let Some(old) = self.icons.remove(&[layer, x, y]) {
            cells.leave(old);
        }
        // With no room for another it is the one thing that does not show.
        if let Some((at, new)) = held {
            self.icons.insert([layer, x, y], at);
            if new {
                let (x, y) = Cells::place(at);
                self.uploads.push(AtlasUpload {
                    layer: ATLAS_LAYERS - 1,
                    x,
                    y,
                    width,
                    height,
                    bytes: picture.to_vec(),
                    id: AtlasUpload::GUEST | self.next_upload,
                });
                self.next_upload += 1;
            }
        }
        Ok(())
    }

    fn make(&mut self, there: [u64; 2], desc: TextureDesc) -> Read<()> {
        let side = 1..=crate::render::FrameSize::MAX_SIDE;
        if !side.contains(&desc.size.0) || !side.contains(&desc.size.1) {
            return Err(Refused("a texture of no size"));
        }
        if let Some(kept) = self.textures.iter_mut().find(|kept| kept.there == there) {
            kept.desc = desc;
            return Ok(());
        }
        if self.textures.len() == MAX_TEXTURES {
            return Err(Refused("too many textures"));
        }
        self.textures.push(Kept {
            there,
            here: TextureKey::new(self.next_key),
            desc,
        });
        self.next_key += 1;
        Ok(())
    }

    fn kept(&self, there: [u64; 2]) -> Read<&Kept> {
        self.textures
            .iter()
            .find(|kept| kept.there == there)
            .ok_or(Refused("a texture that was not made"))
    }

    fn release(&mut self, which: impl Fn(&Kept) -> bool) {
        let requests = &mut self.requests;
        self.textures.retain(|kept| {
            if which(kept) {
                requests.push(OwnedTextureSource::Release {
                    view: NativeViewId::new(0),
                    key: kept.here,
                });
                return false;
            }
            true
        });
    }

    /// Which texture of the guest the one that is `key` here is, to tell it that
    /// it was lost: its view and its key there.
    #[must_use]
    pub fn lost(&self, key: TextureKey) -> Option<[u64; 2]> {
        let kept = self.textures.iter().find(|kept| kept.here == key)?;
        Some(kept.there)
    }

    /// Draws it in `room` of `frame`, and nothing of it outside. Its textures
    /// are those of `view`.
    ///
    /// # Errors
    ///
    /// Something in the drawing is not what a writer writes. What came before
    /// that was drawn.
    pub fn draw(&mut self, view: NativeViewId, room: Rect, frame: &mut RenderFrame) -> Read<()> {
        for upload in self.uploads.drain(..) {
            frame.push_atlas_upload(upload);
        }
        // Asked for in each frame, so that none is let go of.
        for kept in &self.textures {
            frame.request_texture(OwnedTextureSource::Texture {
                view,
                key: kept.here,
                desc: kept.desc,
            });
        }
        for request in self.requests.drain(..) {
            frame.request_texture(request.of_view(view));
        }
        if self.drawing.is_empty() {
            return Ok(());
        }
        if !self.faces.is_empty() {
            let around = frame.shared_fonts();
            let known = self.together.as_ref();
            if known.is_none_or(|(table, _)| !Arc::ptr_eq(table, around)) {
                let mut both = FontTable::default();
                for face in around.faces().iter().chain(&self.faces) {
                    both.push(FontFace::clone(face));
                }
                self.together = Some((Arc::clone(around), Arc::new(both)));
            }
            if let Some((_, both)) = &self.together {
                frame.set_fonts(Arc::clone(both));
            }
        }
        // Under this clip is all it draws, whatever it asks for.
        frame.begin_clip(room);
        let mut drawing = Drawing {
            guest: self,
            view,
            by: (room.x, room.y),
            frame,
            fade: 1.0,
            inside: 0,
            grouped: false,
        };
        let drawn = drawing.read(room);
        drawing.leave_clips();
        if drawing.grouped {
            drawing.frame.end_group();
        }
        frame.end_clip();
        drawn
    }
}

struct Clip {
    rect: Rect,
    radii: [f32; 4],
    mask: Option<usize>,
    outer: Option<(Rect, [f32; 4])>,
}

/// A drawing as it is read.
struct Drawing<'a> {
    guest: &'a Guest,
    view: NativeViewId,
    /// From its corner to the corner of the frame.
    by: (f32, f32),
    frame: &'a mut RenderFrame,
    /// The opacity of a group that the frame could not open, which has one of
    /// its own open already.
    fade: f32,
    /// How many clips are open.
    inside: u32,
    /// Whether a group is.
    grouped: bool,
}

impl Drawing<'_> {
    fn moved(&self, mut transform: Transform) -> Transform {
        transform.translate[0] += self.by.0;
        transform.translate[1] += self.by.1;
        transform
    }

    fn place(&self, rect: Rect) -> Rect {
        Rect::new(
            rect.x + self.by.0,
            rect.y + self.by.1,
            rect.width,
            rect.height,
        )
    }

    fn box_of(&self, r: &mut In<'_>) -> Read<BoxInstance> {
        let mut instance: BoxInstance = r.numbers()?;
        instance.transform = self.moved(instance.transform);
        Ok(instance)
    }

    fn leave_clips(&mut self) {
        for _ in 0..std::mem::take(&mut self.inside) {
            self.frame.end_clip();
        }
    }

    #[allow(clippy::too_many_lines, reason = "one arm for each kind of primitive")]
    fn read(&mut self, room: Rect) -> Read<()> {
        let guest = self.guest;
        let mut r = In(&guest.drawing);
        let ground: [f32; 4] = r.numbers()?;
        if ground[3] > 0.0 {
            self.frame.push_instance(BoxInstance {
                rect: [room.x, room.y, room.width, room.height],
                color: ground,
                ..BoxInstance::default()
            });
        }
        let (masks, clips) = self.clips(&mut r)?;
        let mut drawn = 0;
        loop {
            let what = r.u8()?;
            if what >= SOLID {
                drawn += 1;
                if drawn > MAX_PRIMITIVES {
                    return Err(Refused("more than there is room for"));
                }
            }
            match what {
                END => break,
                NO_CLIP => self.leave_clips(),
                CLIP => {
                    self.leave_clips();
                    let index: u16 = r.pod()?;
                    let clip = clips.get(usize::from(index));
                    let clip = clip.ok_or(Refused("a clip that is not there"))?;
                    self.enter(clip, &masks)?;
                }
                GROUP => {
                    let [opacity, rotate, x, y]: [f32; 4] = r.numbers()?;
                    let pivot = [x + self.by.0, y + self.by.1];
                    if self.frame.begin_group_rotated(opacity, rotate, pivot) {
                        self.grouped = true;
                    } else {
                        self.fade = opacity;
                    }
                }
                GROUP_END => {
                    self.fade = 1.0;
                    if std::mem::take(&mut self.grouped) {
                        self.frame.end_group();
                    }
                }
                LAYER => self.frame.begin_layer(),
                SOLID => {
                    let mut instance = self.box_of(&mut r)?;
                    instance.color[3] *= self.fade;
                    self.frame.push_instance(instance);
                }
                DECORATED => self.decorated(&mut r)?,
                LIT => {
                    let base = self.box_of(&mut r)?;
                    let opacity: f32 = r.numbers()?;
                    let light = read_light(&mut r)?;
                    self.frame.push_light(base, opacity * self.fade, light);
                }
                TEXT => self.text(&mut r)?,
                VECTOR => self.icon(&mut r)?,
                CANVAS => self.canvas(&mut r)?,
                RIPPLE => {
                    let mut ripple: RippleInstance = r.numbers()?;
                    ripple.t_translate[0] += self.by.0;
                    ripple.t_translate[1] += self.by.1;
                    ripple.color[3] *= self.fade;
                    self.frame.push_ripple(ripple);
                }
                BACKDROP => self.backdrop(&mut r)?,
                FILL => {
                    let color = r.numbers()?;
                    let gradient = r.gradient()?;
                    let transform = self.moved(r.numbers()?);
                    let opacity: f32 = r.numbers()?;
                    self.frame.push_fill(CanvasFill {
                        mesh: Arc::new(read_mesh(&mut r)?),
                        color,
                        gradient,
                        transform,
                        opacity: opacity * self.fade,
                        dirty: true,
                    });
                }
                PICTURE => self.picture(&mut r)?,
                BOXES => {
                    let clip = self.shape(&mut r)?;
                    let mut boxes: Vec<BoxInstance> = r.many()?;
                    sane(bytemuck::cast_slice(&boxes))?;
                    for instance in &mut boxes {
                        instance.transform = self.moved(instance.transform);
                        instance.color[3] *= self.fade;
                    }
                    self.frame.push_native_boxes(clip, &boxes);
                }
                TEXTURE => {
                    let key = self.guest.kept(r.pod()?)?.here;
                    let clip = self.shape(&mut r)?;
                    let mut quads: Vec<TextureQuadInstance> = r.many()?;
                    sane(bytemuck::cast_slice(&quads))?;
                    for quad in &mut quads {
                        quad.rect[0] += self.by.0;
                        quad.rect[1] += self.by.1;
                    }
                    self.frame.push_native_quads(clip, (self.view, key), &quads);
                }
                _ => return Err(Refused("an unknown primitive")),
            }
        }
        if r.0.is_empty() {
            Ok(())
        } else {
            Err(Refused("more after the end"))
        }
    }

    fn clips(&self, r: &mut In<'_>) -> Read<(Vec<ClipMask>, Vec<Clip>)> {
        let mut masks = Vec::new();
        for _ in 0..r.count(60)? {
            let bounds = self.place(r.rect()?);
            let mut mesh = read_mesh(r)?;
            for vertex in &mut mesh.vertices {
                vertex.pos[0] += self.by.0;
                vertex.pos[1] += self.by.1;
            }
            for area in [&mut mesh.bounds, &mut mesh.ramp] {
                area[0] += self.by.0;
                area[1] += self.by.1;
            }
            let mesh = Arc::new(mesh);
            masks.push(ClipMask { mesh, bounds });
        }
        let mut clips = Vec::new();
        for _ in 0..r.count(37)? {
            let (rect, radii) = (self.place(r.rect()?), r.numbers()?);
            let mask: u32 = r.pod()?;
            let outer = match r.u8()? {
                0 => None,
                _ => Some((self.place(r.rect()?), r.numbers()?)),
            };
            clips.push(Clip {
                rect,
                radii,
                mask: mask.checked_sub(1).map(|mask| mask as usize),
                outer,
            });
        }
        Ok((masks, clips))
    }

    fn enter(&mut self, clip: &Clip, masks: &[ClipMask]) -> Read<()> {
        if let Some(mask) = clip.mask {
            let mask = masks.get(mask).ok_or(Refused("a mask that is not there"))?;
            self.frame.begin_clip_path(ClipMask {
                mesh: Arc::clone(&mask.mesh),
                bounds: mask.bounds,
            });
            self.inside += 1;
        }
        if let Some((rect, radii)) = clip.outer {
            self.frame.begin_clip_rounded(rect, radii);
            self.inside += 1;
        }
        self.frame.begin_clip_rounded(clip.rect, clip.radii);
        self.inside += 1;
        Ok(())
    }

    /// The clip a view drew under, which cannot be wider than the room.
    fn shape(&self, r: &mut In<'_>) -> Read<Option<ClipShape>> {
        let place = |rect: [f32; 4]| [rect[0] + self.by.0, rect[1] + self.by.1, rect[2], rect[3]];
        let own = match r.u8()? {
            0 => None,
            1 => Some(ClipShape::Rect(place(r.numbers()?))),
            2 => {
                let [rect, radii] = r.numbers()?;
                Some(ClipShape::RoundedRect {
                    rect: place(rect),
                    radii,
                })
            }
            _ => return Err(Refused("an unknown clip")),
        };
        let around = self.frame.current_clip_shape();
        Ok(match (own, around) {
            (Some(own), Some(around)) => Some(own.intersect(around)),
            (own, around) => own.or(around),
        })
    }

    fn decorated(&mut self, r: &mut In<'_>) -> Read<()> {
        let base = self.box_of(r)?;
        let [border_color, shadow_color] = r.numbers()?;
        let [border_width, right, down, blur, spread, opacity, from, to]: [f32; 8] = r.numbers()?;
        let gradient = r.gradient()?;
        self.frame.push_decorated(DecoratedBox {
            base,
            border_width,
            border_color,
            shadow_dx: right,
            shadow_dy: down,
            shadow_blur: blur,
            shadow_spread: spread,
            shadow_color,
            opacity: opacity * self.fade,
            gradient,
            border_gap: [from, to],
            light: None,
            dirty: true,
        });
        Ok(())
    }

    fn picture(&mut self, r: &mut In<'_>) -> Read<()> {
        let [mut rect, radii]: [[f32; 4]; 2] = r.numbers()?;
        rect[0] += self.by.0;
        rect[1] += self.by.1;
        let [smooth, opacity]: [f32; 2] = r.numbers()?;
        let fit = match r.u8()? {
            0 => ImageFit::Fill,
            1 => ImageFit::Contain,
            2 => ImageFit::Cover,
            3 => ImageFit::None,
            _ => return Err(Refused("an unknown fit")),
        };
        self.frame.push_texture(TextureSampler {
            rect,
            src: r.text()?.to_owned(),
            fit,
            radii,
            smooth,
            opacity: opacity * self.fade,
            dirty: true,
        });
        Ok(())
    }

    fn icon(&mut self, r: &mut In<'_>) -> Read<()> {
        let mut icon: VectorInstance = r.pod()?;
        sane(&icon.atlas_uv_rect)?;
        sane(&icon.screen_rect)?;
        sane(&icon.color)?;
        sane(&[icon.px_range])?;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let cell = |uv: f32| (uv * SIZE + 0.5).max(0.0) as u32 / CELL * CELL;
        let [left, top, right, bottom] = icon.atlas_uv_rect;
        let there = [cell(left), cell(top)];
        let Some(here) = self
            .guest
            .icons
            .get(&[icon.atlas_layer, there[0], there[1]])
        else {
            // Its picture is on its way, or there was no room for it.
            return Ok(());
        };
        let here = Cells::place(*here);
        #[allow(clippy::cast_precision_loss)]
        let moved = |uv: f32, from: u32, to: u32| {
            uv.clamp(from as f32 / SIZE, (from + CELL) as f32 / SIZE)
                + (to as f32 - from as f32) / SIZE
        };
        icon.atlas_uv_rect = [
            moved(left, there[0], here.0),
            moved(top, there[1], here.1),
            moved(right, there[0], here.0),
            moved(bottom, there[1], here.1),
        ];
        icon.atlas_layer = ATLAS_LAYERS - 1;
        icon.screen_rect[0] += self.by.0;
        icon.screen_rect[1] += self.by.1;
        icon.color[3] *= self.fade;
        self.frame.push_vector(icon);
        Ok(())
    }

    fn backdrop(&mut self, r: &mut In<'_>) -> Read<()> {
        let [rect, radii, tint] = r.numbers()?;
        let [blur, refract, saturation, opacity, smooth]: [f32; 5] = r.numbers()?;
        let quality = r.pod()?;
        if quality > 2 {
            return Err(Refused("an unknown blur"));
        }
        let transform = self.moved(r.numbers()?);
        self.frame.push_backdrop(BackdropInstance {
            rect,
            radii,
            blur: blur.clamp(0.0, BLUR_MAX_RADIUS),
            refract,
            tint,
            saturation,
            quality,
            opacity: opacity * self.fade,
            transform,
            depth: 0.0,
            smooth,
        });
        Ok(())
    }

    fn text(&mut self, r: &mut In<'_>) -> Read<()> {
        let [x, y, font_size, line, tracking, wrap]: [f32; 6] = r.numbers()?;
        let mut color: [f32; 4] = r.numbers()?;
        color[3] *= self.fade;
        let [weight, max_lines]: [u16; 2] = r.pod()?;
        let align = match r.u8()? {
            0 => TextAlign::Start,
            1 => TextAlign::Center,
            2 => TextAlign::End,
            3 => TextAlign::Justify,
            _ => return Err(Refused("an unknown alignment")),
        };
        let ellipsis = r.u8()? != 0;
        let family = r.text()?;
        let mut axes: Vec<([u8; 4], f32)> = Vec::new();
        for _ in 0..r.count(8)? {
            axes.push((r.pod()?, r.numbers()?));
        }
        let text = self.frame.copy_text(r.text()?);
        let line = TextLine {
            x: x + self.by.0,
            y: y + self.by.1,
            text,
            font_size: font_size.clamp(0.0, 2048.0),
            weight,
            family: (!family.is_empty()).then(|| family.into()),
            variations: (!axes.is_empty()).then(|| axes.into()),
            spacing: TypeSpacing { line, tracking },
            color,
            align,
            max_lines,
            ellipsis,
            dirty: true,
        };
        let wrap = (wrap >= 0.0).then_some(wrap);
        self.frame.push_text_wrapped(line, wrap);
        Ok(())
    }

    fn canvas(&mut self, r: &mut In<'_>) -> Read<()> {
        let [kind, cap, group_mode]: [u32; 3] = r.pod()?;
        if kind > 5 || cap > 2 || group_mode > 3 {
            return Err(Refused("an unknown shape"));
        }
        let params = r.numbers()?;
        let [stroke_color, fill_color] = r.numbers()?;
        let [
            halo,
            stroke_width,
            on,
            off,
            dash_offset,
            opacity,
            group_param,
        ]: [f32; 7] = r.numbers()?;
        let stroke_gradient = r.gradient()?;
        let fill_gradient = r.gradient()?;
        let transform = self.moved(r.numbers()?);
        let members: Vec<ShapeRecord> = r.many()?;
        if members.len() > MAX_FUSED_ELEMENTS {
            return Err(Refused("a group of too many shapes"));
        }
        sane(bytemuck::cast_slice(&members))?;
        let shape = CanvasShape {
            kind,
            params,
            stroke_color,
            stroke_gradient,
            fill_gradient,
            halo,
            fill_color,
            stroke_width,
            cap,
            dash: [on, off],
            dash_offset,
            opacity: opacity * self.fade,
            transform,
            group_mode,
            group_param,
            dirty: true,
            ..CanvasShape::default()
        };
        if group_mode == 0 {
            self.frame.push_canvas_shape(shape);
        } else {
            self.frame.push_shapes(shape, &members);
        }
        Ok(())
    }
}

fn read_mesh(r: &mut In<'_>) -> Read<FillMesh> {
    let [bounds, ramp] = r.numbers()?;
    let line = r.numbers()?;
    let vertices: Vec<crate::encoder::canvas_fill::FillVertex> = r.many()?;
    let indices: Vec<u32> = r.many()?;
    for vertex in &vertices {
        sane(&vertex.pos)?;
    }
    if indices.iter().any(|at| *at as usize >= vertices.len()) {
        return Err(Refused("a triangle with a corner that is not there"));
    }
    Ok(FillMesh {
        vertices,
        indices,
        bounds,
        ramp,
        line,
    })
}

fn read_light(r: &mut In<'_>) -> Read<Light> {
    let look = match r.u8()? {
        0 => LightLook::Lit,
        1 => LightLook::Clear,
        2 => LightLook::Gathered,
        3 => LightLook::Aurora,
        _ => return Err(Refused("an unknown light")),
    };
    let dark = r.u8()? != 0;
    let [color, halo, hot] = r.numbers()?;
    let hand_colors = r.numbers()?;
    let [at, reach, hand, press] = r.numbers()?;
    let [edge, rest, heat, ring, run, press_alpha] = r.numbers()?;
    Ok(Light {
        look,
        color,
        halo,
        hot,
        edge,
        rest,
        at,
        reach,
        hand_colors,
        dark,
        hand,
        heat,
        ring,
        press,
        run,
        press_alpha,
    })
}
