//! What a screen shows: a buffer of the app as it is, or a copy where the screen does
//! not take it.

use std::sync::Arc;

use smithay::backend::allocator::dmabuf::{Dmabuf, WeakDmabuf};
use smithay::backend::allocator::dumb::{DumbAllocator, DumbBuffer};
use smithay::backend::allocator::gbm::GbmDevice;
use smithay::backend::allocator::{Allocator as _, Buffer as _, Fourcc, Modifier};
use smithay::backend::drm::DrmDeviceFd;
use smithay::backend::drm::dumb::{DumbFramebuffer, framebuffer_from_dumb_buffer};
use smithay::backend::drm::gbm::{GbmFramebuffer, framebuffer_from_dmabuf};
use smithay::backend::renderer::utils::Buffer;
use smithay::reexports::drm::control::{Device as _, framebuffer};
use smithay::utils::{Physical, Point};
use smithay::wayland::shm::with_buffer_contents;

/// Something a screen can show. It is not given back until the screen shows another.
#[derive(Clone)]
pub(super) struct Picture {
    frame: Frame,
    size: (u32, u32),
}

#[derive(Clone)]
enum Frame {
    /// A buffer of the app, which hears that it is free when this is dropped.
    Given(Arc<GbmFramebuffer>, #[allow(dead_code)] Buffer),
    Copied(Arc<Copy>),
}

struct Copy {
    frame: DumbFramebuffer,
    buffer: DumbBuffer,
    size: (u32, u32),
}

impl Picture {
    pub(super) fn frame(&self) -> framebuffer::Handle {
        match &self.frame {
            Frame::Given(frame, _) => *AsRef::<framebuffer::Handle>::as_ref(&**frame),
            Frame::Copied(copy) => *copy.frame.as_ref(),
        }
    }

    pub(super) fn size(&self) -> (u32, u32) {
        self.size
    }
}

/// Makes pictures of what the app gives for one screen.
pub(super) struct Maker {
    card: DrmDeviceFd,
    gbm: GbmDevice<DrmDeviceFd>,
    /// The buffers of the app that the card knows already.
    known: Vec<(WeakDmabuf, Arc<GbmFramebuffer>)>,
    /// The copies that were made, which are used in turn.
    copies: Vec<Arc<Copy>>,
}

/// The most copies that there are: one that is seen, one that comes next, and one to
/// write in.
const COPIES: usize = 3;

impl Maker {
    pub(super) fn new(card: DrmDeviceFd, gbm: GbmDevice<DrmDeviceFd>) -> Self {
        Self {
            card,
            gbm,
            known: Vec::new(),
            copies: Vec::new(),
        }
    }

    /// Whether the card shows a buffer as it is.
    pub(super) fn takes(&mut self, dmabuf: &Dmabuf) -> bool {
        self.known(dmabuf).is_ok()
    }

    fn known(&mut self, dmabuf: &Dmabuf) -> Result<Arc<GbmFramebuffer>, String> {
        self.known.retain(|(known, _)| !known.is_gone());
        let this = dmabuf.weak();
        if let Some((_, frame)) = self.known.iter().find(|(known, _)| *known == this) {
            return Ok(Arc::clone(frame));
        }
        let implicit = dmabuf.format().modifier == Modifier::Invalid;
        let frame = framebuffer_from_dmabuf(&self.card, &self.gbm, dmabuf, true, implicit)
            .map(Arc::new)
            .map_err(|why| why.to_string())?;
        self.known.push((this, Arc::clone(&frame)));
        Ok(frame)
    }

    /// The card the pictures are for.
    pub(super) fn card(&self) -> &DrmDeviceFd {
        &self.card
    }

    /// The picture of a buffer on the GPU, which is finished.
    pub(super) fn given(&mut self, buffer: &Buffer, dmabuf: &Dmabuf) -> Result<Picture, String> {
        let frame = self.known(dmabuf)?;
        let size = dmabuf.size();
        Ok(Picture {
            frame: Frame::Given(frame, Buffer::clone(buffer)),
            size: (size.w.unsigned_abs(), size.h.unsigned_abs()),
        })
    }

    /// The picture of a buffer in memory, which is copied, with the pointer in it where
    /// the screen has no other way to show one.
    pub(super) fn copied(
        &mut self,
        buffer: &Buffer,
        arrow: Option<(&Arrow, Point<i32, Physical>)>,
    ) -> Result<Picture, String> {
        let read = with_buffer_contents(buffer, |start, len, data| {
            let (w, h) = (data.width.unsigned_abs(), data.height.unsigned_abs());
            let mut copy = self.spare((w, h))?;
            let (offset, stride) = (data.offset.unsigned_abs(), data.stride.unsigned_abs());
            let end = u64::from(offset) + u64::from(stride) * u64::from(h);
            if end > u64::try_from(len).unwrap_or_default() {
                return Err("it is larger than its memory".to_string());
            }
            copy.write(&self.card, |line, into| {
                let from = offset as usize + line * stride as usize;
                let wide = into.len().min(stride as usize);
                // SAFETY: the line is inside of the memory, which was seen above, and
                // that memory is there while this runs.
                #[allow(unsafe_code)]
                unsafe {
                    std::ptr::copy_nonoverlapping(start.add(from), into.as_mut_ptr(), wide);
                }
                if let Some((arrow, at)) = arrow {
                    arrow.over(line, into, at);
                }
            })?;
            let copy = Arc::new(copy);
            self.copies.push(Arc::clone(&copy));
            Ok(Picture {
                size: copy.size,
                frame: Frame::Copied(copy),
            })
        });
        read.map_err(|why| why.to_string())?
    }

    /// A copy that nobody shows, to be written again, or a new one.
    fn spare(&mut self, size: (u32, u32)) -> Result<Copy, String> {
        self.copies.retain(|copy| copy.size == size);
        let free = self
            .copies
            .iter()
            .position(|copy| Arc::strong_count(copy) == 1);
        if let Some(copy) = free.and_then(|place| Arc::into_inner(self.copies.remove(place))) {
            return Ok(copy);
        }
        if self.copies.len() >= COPIES {
            return Err("the screen gives none of them back".to_string());
        }
        Copy::new(&self.card, size, Fourcc::Xrgb8888)
    }
}

/// What the pointer looks like, in the order and with the alpha that Wayland has.
pub(super) struct Arrow {
    pixels: Vec<u8>,
    size: (usize, usize),
}

impl Arrow {
    pub(super) fn new(buffer: &Buffer) -> Option<Self> {
        with_buffer_contents(buffer, |start, len, data| {
            let (w, h) = (
                data.width.unsigned_abs() as usize,
                data.height.unsigned_abs() as usize,
            );
            let offset = data.offset.unsigned_abs() as usize;
            let stride = data.stride.unsigned_abs() as usize;
            if h == 0 || stride < w * 4 || offset + stride * (h - 1) + w * 4 > len {
                return None;
            }
            let mut pixels = vec![0; w * h * 4];
            for (line, into) in pixels.chunks_exact_mut((w * 4).max(1)).enumerate() {
                // SAFETY: the line is inside of the memory, which was seen above, and
                // that memory is there while this runs.
                #[allow(unsafe_code)]
                unsafe {
                    let from = start.add(offset + line * stride);
                    std::ptr::copy_nonoverlapping(from, into.as_mut_ptr(), into.len());
                }
            }
            Some(Self {
                pixels,
                size: (w, h),
            })
        })
        .ok()
        .flatten()
    }

    fn line(&self, line: usize) -> &[u8] {
        let wide = self.size.0 * 4;
        self.pixels
            .get(line * wide..(line + 1) * wide)
            .unwrap_or(&[])
    }

    /// A picture of it as large as the plane of the pointer wants it.
    pub(super) fn picture(&self, card: &DrmDeviceFd, size: (u32, u32)) -> Result<Picture, String> {
        let mut copy = Copy::new(card, size, Fourcc::Argb8888)?;
        copy.write(card, |line, into| {
            let from = self.line(line);
            let wide = from.len().min(into.len());
            into[..wide].copy_from_slice(&from[..wide]);
            into[wide..].fill(0);
        })?;
        Ok(Picture {
            size,
            frame: Frame::Copied(Arc::new(copy)),
        })
    }

    /// Draws the part of it that a line of the screen has.
    fn over(&self, line: usize, into: &mut [u8], at: Point<i32, Physical>) {
        let Some(own) = i64::try_from(line)
            .ok()
            .and_then(|line| usize::try_from(line - i64::from(at.y)).ok())
        else {
            return;
        };
        let (skip, left) = (
            usize::try_from(-at.x).unwrap_or(0),
            usize::try_from(at.x).unwrap_or(0),
        );
        let from = self.line(own).chunks_exact(4).skip(skip);
        for (under, over) in into.chunks_exact_mut(4).skip(left).zip(from) {
            let through = 255 - u16::from(over[3]);
            for (under, over) in under.iter_mut().zip(over) {
                let sum = u16::from(*over) + (u16::from(*under) * through + 127) / 255;
                *under = u8::try_from(sum).unwrap_or(u8::MAX);
            }
        }
    }
}

impl Copy {
    fn new(card: &DrmDeviceFd, size: (u32, u32), format: Fourcc) -> Result<Self, String> {
        let buffer = DumbAllocator::new(DrmDeviceFd::clone(card))
            .create_buffer(size.0, size.1, format, &[Modifier::Linear])
            .map_err(|why| why.to_string())?;
        let opaque = format == Fourcc::Xrgb8888;
        let frame =
            framebuffer_from_dumb_buffer(card, &buffer, opaque).map_err(|why| why.to_string())?;
        Ok(Self {
            frame,
            buffer,
            size,
        })
    }

    /// Has `line` write each line of it.
    fn write(
        &mut self,
        card: &DrmDeviceFd,
        mut line: impl FnMut(usize, &mut [u8]),
    ) -> Result<(), String> {
        let mut handle = *self.buffer.handle();
        let pitch = smithay::reexports::drm::buffer::Buffer::pitch(&handle) as usize;
        let wide = self.size.0 as usize * 4;
        let mut map = card
            .map_dumb_buffer(&mut handle)
            .map_err(|why| why.to_string())?;
        for (place, row) in map.chunks_mut(pitch).take(self.size.1 as usize).enumerate() {
            line(place, &mut row[..wide]);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Arrow;

    #[test]
    fn a_pointer_is_drawn_over_what_is_under_it() {
        // Two pixels beside each other: one that covers and one that covers half.
        let arrow = Arrow {
            pixels: vec![10, 20, 30, 255, 50, 50, 50, 128],
            size: (2, 1),
        };
        let mut line = [100_u8; 16];
        arrow.over(3, &mut line, (1, 3).into());
        assert_eq!(line[..4], [100; 4], "before it");
        assert_eq!(line[4..8], [10, 20, 30, 255]);
        assert_eq!(line[8..11], [100; 3], "half of each");
        assert_eq!(line[12..], [100; 4], "after it");

        let mut line = [100_u8; 8];
        arrow.over(2, &mut line, (0, 3).into());
        assert_eq!(line, [100; 8], "it begins below");
        arrow.over(0, &mut line, (-1, 0).into());
        assert_eq!(line[..3], [100; 3], "its second pixel, at the edge");
        assert_eq!(line[4..], [100; 4]);
    }
}
