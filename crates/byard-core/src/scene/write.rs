//! From a frame to bytes.

use std::sync::Arc;

use super::bytes::Out;
use super::{
    BACKDROP, BOXES, CANVAS, CLIP, DECORATED, DRAWING, END, FACE, FILL, GROUP, GROUP_END, ICON,
    LAYER, LIT, MAKE, NO_CLIP, PICTURE, RELEASE, RELEASE_VIEW, RIPPLE, SOLID, TEXT, TEXTURE,
    VECTOR, WRITE,
};
use crate::encoder::SolidBoxPipeline;
use crate::encoder::texture_quad::TextureQuadPipeline;
use crate::frame::{
    CanvasShape, DecoratedBox, FillMesh, FontTable, ImageFit, LayerMark, RenderFrame, TextAlign,
    TextLine,
};
use crate::light::Light;
use crate::render::{ClipShape, OwnedTextureSource, PipelineKey, TextureDesc};

#[derive(Clone, Copy, Debug)]
enum Pool {
    Solid,
    Decorated,
    Picture,
    Text,
    Vector,
    Canvas,
    Ripple,
    Backdrop,
    Native,
    Fill,
}

/// Writes the frames of one program for one reader.
///
/// What a reader keeps, as a face or the picture of an icon, is written once,
/// in the first message with something that needs it. So every message has to
/// arrive, and a new reader needs a new writer.
#[derive(Debug, Default)]
pub struct Writer {
    out: Out,
    /// What is drawn, in order. Kept for its room.
    order: Vec<(f32, Pool, u32)>,
    /// The faces the reader has, the first of this table.
    faces: (Arc<FontTable>, usize),
    /// The icons the reader has, by the number each was made with.
    icons: Vec<u64>,
    /// How long the part that is told once was, in the last message.
    told: usize,
    /// The textures the reader has, by view and key, and what each was made as.
    textures: Vec<([u64; 2], TextureDesc)>,
    /// What a frame had that there is no way to write, and how many of those
    /// were said.
    missed: (Vec<&'static str>, usize),
}

impl Writer {
    /// A writer whose reader knows nothing yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Writes `frame` as a message, which is good until the next one.
    ///
    /// Each frame that is written has to be one that came after the last, and
    /// the textures of one that was skipped have to be in the next, as
    /// [`Relay`](crate::relay::Relay) sees to.
    pub fn write(&mut self, frame: &RenderFrame) -> &[u8] {
        self.out.0.clear();
        self.tell_faces(frame.shared_fonts());
        self.tell_icons(frame);
        self.tell_textures(frame);
        self.told = self.out.0.len();
        self.out.u8(DRAWING);
        self.out.pod(&frame.ground());
        self.clips(frame);
        self.draw(frame);
        &self.out.0
    }

    /// Whether the message that was written only has a drawing, and so can be
    /// left unsent when it says what the one before did.
    #[must_use]
    pub const fn is_only_a_drawing(&self) -> bool {
        self.told == 0
    }

    /// What was left out of the frames so far: a platform view, or a view whose
    /// shader is its own. Each is said once.
    pub fn take_missed(&mut self) -> &[&'static str] {
        let (all, said) = &mut self.missed;
        let from = std::mem::replace(said, all.len());
        &all[from..]
    }

    fn miss(&mut self, what: &'static str) {
        if !self.missed.0.contains(&what) {
            self.missed.0.push(what);
        }
    }

    fn tell_faces(&mut self, table: &Arc<FontTable>) {
        if !Arc::ptr_eq(&self.faces.0, table) {
            // Another table begins anew: the reader leaves out what it has.
            self.faces = (Arc::clone(table), 0);
        }
        for face in &table.faces()[self.faces.1..] {
            self.out.u8(FACE);
            self.out.blob(face.declared.as_bytes());
            self.out.blob(face.resolved.as_bytes());
            self.out.blob(&face.bytes);
        }
        self.faces.1 = table.faces().len();
    }

    fn tell_icons(&mut self, frame: &RenderFrame) {
        // An icon is in every frame until somebody says that it arrived.
        let uploads = frame.atlas_uploads();
        self.icons
            .retain(|id| uploads.iter().any(|up| up.id == *id));
        for up in uploads {
            if self.icons.contains(&up.id) {
                continue;
            }
            self.icons.push(up.id);
            self.out.u8(ICON);
            self.out.pod(&[up.layer, up.x, up.y, up.width, up.height]);
            self.out.blob(&up.bytes);
        }
    }

    fn tell_textures(&mut self, frame: &RenderFrame) {
        for request in frame.native_textures() {
            match &request.source {
                OwnedTextureSource::Texture { view, key, desc } => {
                    // A view asks for its textures in each frame.
                    let there = [view.raw(), key.raw()];
                    if self.textures.contains(&(there, *desc)) {
                        continue;
                    }
                    self.textures.retain(|(known, _)| *known != there);
                    self.textures.push((there, *desc));
                    self.out.u8(MAKE);
                    self.out.pod(&[view.raw(), key.raw()]);
                    self.out.pod(&[desc.size.0, desc.size.1]);
                    self.out.u8(desc.format as u8);
                }
                OwnedTextureSource::Write {
                    view,
                    key,
                    rect,
                    pixels,
                } => {
                    self.out.u8(WRITE);
                    self.out.pod(&[view.raw(), key.raw()]);
                    self.out.pod(&[rect.0, rect.1, rect.2, rect.3]);
                    self.out.blob(pixels);
                }
                OwnedTextureSource::Release { view, key } => {
                    let there = [view.raw(), key.raw()];
                    self.textures.retain(|(known, _)| *known != there);
                    self.out.u8(RELEASE);
                    self.out.pod(&[view.raw(), key.raw()]);
                }
                OwnedTextureSource::ReleaseView { view } => {
                    self.textures.retain(|([known, _], _)| *known != view.raw());
                    self.out.u8(RELEASE_VIEW);
                    self.out.pod(&view.raw());
                }
                OwnedTextureSource::Touch { .. } => {}
                _ => self.miss("a texture of the graphics card"),
            }
        }
    }

    fn clips(&mut self, frame: &RenderFrame) {
        let out = &mut self.out;
        out.count(frame.clip_masks().len());
        for mask in frame.clip_masks() {
            out.rect(mask.bounds);
            write_mesh(&mask.mesh, out);
        }
        out.count(frame.clips().len());
        for clip in frame.clips() {
            out.rect(clip.rect);
            out.pod(&clip.radii);
            out.pod(&clip.mask.map_or(0, |mask| mask + 1));
            match &clip.outer {
                Some(outer) => {
                    out.u8(1);
                    out.rect(outer.rect);
                    out.pod(&outer.radii);
                }
                None => out.u8(0),
            }
        }
    }

    fn draw(&mut self, frame: &RenderFrame) {
        let mut order = std::mem::take(&mut self.order);
        in_order(frame, &mut order);
        let mut at = LayerMark::default();
        let mut groups = frame.groups().iter().peekable();
        let mut layers = frame.layer_marks().iter().peekable();
        let mut open: Option<LayerMark> = None;
        let mut clip_now = None;
        for &(_, pool, index) in &order {
            if open == Some(at) {
                self.out.u8(GROUP_END);
                open = None;
            }
            while layers.next_if(|mark| **mark == at).is_some() {
                self.out.u8(LAYER);
            }
            if let Some(group) = groups.next_if(|group| group.start == at) {
                self.out.u8(GROUP);
                let [x, y] = group.pivot;
                self.out.pod(&[group.opacity, group.rotate, x, y]);
                open = Some(group.end);
            }
            let index = index as usize;
            let clip = clip_of(frame, pool, index);
            if clip != clip_now {
                clip_now = clip;
                match clip {
                    Some(clip) => {
                        self.out.u8(CLIP);
                        self.out.pod(&clip);
                    }
                    None => self.out.u8(NO_CLIP),
                }
            }
            self.primitive(frame, pool, index);
            *passed(&mut at, pool) += 1;
        }
        if open.is_some() {
            self.out.u8(GROUP_END);
        }
        self.out.u8(END);
        self.order = order;
        if frame.has_placements() || frame.has_promoted() {
            self.miss("a platform view");
        }
    }

    fn primitive(&mut self, frame: &RenderFrame, pool: Pool, index: usize) {
        let out = &mut self.out;
        match pool {
            Pool::Solid => {
                out.u8(SOLID);
                out.pod(&frame.instances()[index]);
            }
            Pool::Decorated => write_decorated(frame, &frame.decorated()[index], out),
            Pool::Picture => {
                let picture = &frame.textures()[index];
                out.u8(PICTURE);
                out.pod(&[picture.rect, picture.radii]);
                out.pod(&[picture.smooth, picture.opacity]);
                out.u8(match picture.fit {
                    ImageFit::Fill => 0,
                    ImageFit::Contain => 1,
                    ImageFit::Cover => 2,
                    ImageFit::None => 3,
                });
                out.blob(picture.src.as_bytes());
            }
            Pool::Text => write_text(&frame.texts()[index], frame.text_wraps()[index], out),
            Pool::Vector => {
                out.u8(VECTOR);
                out.pod(&frame.vector_instances()[index]);
            }
            Pool::Canvas => write_canvas(frame, &frame.canvas_shapes()[index], out),
            Pool::Ripple => {
                out.u8(RIPPLE);
                out.pod(&frame.ripples()[index]);
            }
            Pool::Backdrop => {
                let b = &frame.backdrops()[index];
                out.u8(BACKDROP);
                out.pod(&[b.rect, b.radii, b.tint]);
                out.pod(&[b.blur, b.refract, b.saturation, b.opacity, b.smooth]);
                out.pod(&b.quality);
                out.pod(&b.transform);
            }
            Pool::Native => self.batch(frame, index),
            Pool::Fill => {
                let fill = &frame.fills()[index];
                out.u8(FILL);
                out.pod(&fill.color);
                out.gradient(fill.gradient.as_ref());
                out.pod(&fill.transform);
                out.pod(&fill.opacity);
                write_mesh(&fill.mesh, out);
            }
        }
    }

    /// What a native view drew: boxes, or a picture it keeps. What it draws
    /// with a shader of its own stays behind.
    fn batch(&mut self, frame: &RenderFrame, index: usize) {
        let batch = &frame.native_batches()[index];
        if batch.pipeline == PipelineKey::of::<SolidBoxPipeline>() {
            self.out.u8(BOXES);
        } else if batch.pipeline == PipelineKey::of::<TextureQuadPipeline>()
            && let Some(texture) = batch.texture
        {
            self.out.u8(TEXTURE);
            self.out.pod(&[texture.view.raw(), texture.key.raw()]);
        } else {
            if batch.count > 0 {
                self.miss("a view with a shader of its own");
            }
            return;
        }
        match batch.clip {
            None => self.out.u8(0),
            Some(ClipShape::Rect(rect)) => {
                self.out.u8(1);
                self.out.pod(&rect);
            }
            Some(ClipShape::RoundedRect { rect, radii }) => {
                self.out.u8(2);
                self.out.pod(&[rect, radii]);
            }
        }
        self.out.blob(&batch.bytes);
    }
}

/// Lists what `frame` draws from the back to the front.
fn in_order(frame: &RenderFrame, order: &mut Vec<(f32, Pool, u32)>) {
    order.clear();
    let mut add = |pool: Pool, depths: &mut dyn Iterator<Item = f32>| {
        order.extend(
            (0_u32..)
                .zip(depths)
                .map(|(index, depth)| (depth, pool, index)),
        );
    };
    add(Pool::Solid, &mut frame.solid_depths().iter().copied());
    add(
        Pool::Decorated,
        &mut frame.decorated_depths().iter().copied(),
    );
    add(Pool::Picture, &mut frame.texture_depths().iter().copied());
    add(Pool::Text, &mut frame.text_depths().iter().copied());
    add(
        Pool::Vector,
        &mut frame.vector_instances().iter().map(|v| v.depth),
    );
    add(Pool::Canvas, &mut frame.canvas_depths().iter().copied());
    add(Pool::Ripple, &mut frame.ripples().iter().map(|r| r.depth));
    add(
        Pool::Backdrop,
        &mut frame.backdrops().iter().map(|b| b.depth),
    );
    add(
        Pool::Native,
        &mut frame.native_batches().iter().map(|b| b.depth),
    );
    add(Pool::Fill, &mut frame.fill_depths().iter().copied());
    // The farthest was pushed first.
    order.sort_by(|a, b| b.0.total_cmp(&a.0));
}

fn clip_of(frame: &RenderFrame, pool: Pool, index: usize) -> Option<u16> {
    let clips = match pool {
        Pool::Solid => frame.solid_clips(),
        Pool::Decorated => frame.decorated_clips(),
        Pool::Picture => frame.texture_clips(),
        Pool::Text => frame.text_clips(),
        Pool::Vector => frame.vector_clips(),
        Pool::Canvas => frame.canvas_clips(),
        Pool::Ripple => frame.ripple_clips(),
        Pool::Backdrop => frame.backdrop_clips(),
        Pool::Fill => frame.fill_clips(),
        // Each says its own.
        Pool::Native => return None,
    };
    clips.get(index).copied().flatten()
}

fn passed(at: &mut LayerMark, pool: Pool) -> &mut u32 {
    match pool {
        Pool::Solid => &mut at.solid,
        Pool::Decorated => &mut at.decorated,
        Pool::Picture => &mut at.texture,
        Pool::Text => &mut at.text,
        Pool::Vector => &mut at.vector,
        Pool::Canvas => &mut at.canvas,
        Pool::Ripple => &mut at.ripple,
        Pool::Backdrop => &mut at.backdrop,
        Pool::Native => &mut at.native,
        Pool::Fill => &mut at.fill,
    }
}

fn write_mesh(mesh: &FillMesh, out: &mut Out) {
    out.pod(&[mesh.bounds, mesh.ramp]);
    out.pod(&mesh.line);
    out.blob(bytemuck::cast_slice(&mesh.vertices));
    out.blob(bytemuck::cast_slice(&mesh.indices));
}

fn write_decorated(frame: &RenderFrame, d: &DecoratedBox, out: &mut Out) {
    if let Some(light) = d.light.and_then(|l| frame.lights().get(l.index as usize)) {
        out.u8(LIT);
        out.pod(&d.base);
        out.pod(&d.opacity);
        write_light(light, out);
        return;
    }
    out.u8(DECORATED);
    out.pod(&d.base);
    out.pod(&[d.border_color, d.shadow_color]);
    out.pod(&[
        d.border_width,
        d.shadow_dx,
        d.shadow_dy,
        d.shadow_blur,
        d.shadow_spread,
        d.opacity,
        d.border_gap[0],
        d.border_gap[1],
    ]);
    out.gradient(d.gradient.as_ref());
}

fn write_light(l: &Light, out: &mut Out) {
    out.u8(l.look as u8);
    out.u8(u8::from(l.dark));
    out.pod(&[l.color, l.halo, l.hot]);
    out.pod(&l.hand_colors);
    out.pod(&[l.at, l.reach, l.hand, l.press]);
    out.pod(&[l.edge, l.rest, l.heat, l.ring, l.run, l.press_alpha]);
}

fn write_text(t: &TextLine, wrap: Option<f32>, out: &mut Out) {
    out.u8(TEXT);
    out.pod(&[
        t.x,
        t.y,
        t.font_size,
        t.spacing.line,
        t.spacing.tracking,
        wrap.unwrap_or(-1.0),
    ]);
    out.pod(&t.color);
    out.pod(&[t.weight, t.max_lines]);
    out.u8(match t.align {
        TextAlign::Start => 0,
        TextAlign::Center => 1,
        TextAlign::End => 2,
        TextAlign::Justify => 3,
    });
    out.u8(u8::from(t.ellipsis));
    out.blob(t.family.as_deref().unwrap_or_default().as_bytes());
    let axes = t.variations.as_deref().unwrap_or_default();
    out.count(axes.len());
    for (tag, value) in axes {
        out.pod(tag);
        out.pod(value);
    }
    out.blob(t.text.as_bytes());
}

fn write_canvas(frame: &RenderFrame, s: &CanvasShape, out: &mut Out) {
    out.u8(CANVAS);
    out.pod(&[s.kind, s.cap, s.group_mode]);
    out.pod(&s.params);
    out.pod(&[s.stroke_color, s.fill_color]);
    out.pod(&[
        s.halo,
        s.stroke_width,
        s.dash[0],
        s.dash[1],
        s.dash_offset,
        s.opacity,
        s.group_param,
    ]);
    out.gradient(s.stroke_gradient.as_ref());
    out.gradient(s.fill_gradient.as_ref());
    out.pod(&s.transform);
    let first = s.group_first as usize;
    let members = first..first + s.group_count as usize;
    let members = frame.shape_records().get(members).unwrap_or_default();
    out.blob(bytemuck::cast_slice(members));
}
