//! A copy in memory of what a window shows.
//!
//! Nothing is read back from the GPU unless it is asked for, and then it is read from
//! the target the window keeps, after the frame was drawn: what a person sees, with
//! nothing drawn twice for it.

use std::sync::{Arc, Mutex, PoisonError};

/// The pixels of a window, for as long as the call that gets them.
#[derive(Debug, Clone, Copy)]
pub struct Captured<'a> {
    /// Its width and height, in physical pixels.
    pub size: (u32, u32),
    /// Its rows from the top, four bytes to a pixel and [`stride`](Self::stride) bytes
    /// to a row, as encoded sRGB.
    pub pixels: &'a [u8],
    /// The bytes from the start of a row to the start of the next, which can be more
    /// than the row has.
    pub stride: usize,
    /// Whether the first byte of a pixel is its blue and not its red.
    pub blue_first: bool,
}

type Take = Box<dyn FnOnce(Captured<'_>) + Send>;

/// Which frame a copy of a window is taken of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureWhen {
    /// The one that asks, also when it is the same as the one before.
    Now,
    /// The next in which something is drawn again, for who has the last picture and
    /// needs no other until there is something new in it.
    Changed,
}

/// Who asked for a copy. It is called once, whichever frame draws it.
#[derive(Clone)]
pub struct CaptureRequest {
    when: CaptureWhen,
    take: Arc<Mutex<Option<Take>>>,
}

impl CaptureRequest {
    pub(super) fn new(when: CaptureWhen, take: impl FnOnce(Captured<'_>) + Send + 'static) -> Self {
        let take: Take = Box::new(take);
        Self {
            when,
            take: Arc::new(Mutex::new(Some(take))),
        }
    }

    /// Gives it what it asked for.
    fn give(&self, captured: Captured<'_>) {
        let take = self
            .take
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(take) = take {
            take(captured);
        }
    }
}

impl std::fmt::Debug for CaptureRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CaptureRequest")
    }
}

/// The copies a frame is to leave in memory.
#[derive(Default)]
pub(crate) struct Captures {
    /// The one that the frame leaves, which all that asked share.
    copied: Option<Copied>,
}

struct Copied {
    buffer: wgpu::Buffer,
    stride: u32,
    size: (u32, u32),
    blue_first: bool,
    asked: Vec<CaptureRequest>,
}

impl Captures {
    /// Copies `texture` for those of `waiting` that wait for this frame, which was
    /// drawn or is as the one before.
    pub(crate) fn copy(
        &mut self,
        waiting: &mut Vec<CaptureRequest>,
        drawn: bool,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
    ) {
        let (asked, later): (Vec<_>, Vec<_>) = std::mem::take(waiting)
            .into_iter()
            .partition(|request| drawn || request.when == CaptureWhen::Now);
        *waiting = later;
        if asked.is_empty() {
            return;
        }
        let (w, h) = (texture.width(), texture.height());
        let stride = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ByardCore - Capture"),
            size: u64::from(stride) * u64::from(h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.copied = Some(Copied {
            buffer,
            stride,
            size: (w, h),
            blue_first: matches!(
                texture.format().remove_srgb_suffix(),
                wgpu::TextureFormat::Bgra8Unorm
            ),
            asked,
        });
    }

    /// Has the copy read when the GPU is done with it, and says whether there is one to
    /// wait for.
    pub(crate) fn read(&mut self) -> bool {
        let Some(copied) = self.copied.take() else {
            return false;
        };
        let Copied {
            buffer,
            stride,
            size,
            blue_first,
            asked,
        } = copied;
        let all = buffer.clone();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |read| {
                // A device that was lost has nothing to show, and who asked hears nothing:
                // the request goes away with this.
                if read.is_err() {
                    return;
                }
                let pixels = all.slice(..).get_mapped_range();
                for request in &asked {
                    request.give(Captured {
                        size,
                        pixels: &pixels,
                        stride: stride as usize,
                        blue_first,
                    });
                }
            });
        true
    }
}
