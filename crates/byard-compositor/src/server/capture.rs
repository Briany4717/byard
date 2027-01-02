//! Pictures of a screen for the programs that ask, by `wlr-screencopy`: a screenshot, a
//! recorder, or the portal that shares the screen in a call.
//!
//! The app draws the screen, so it is the one that gives its picture, in the next frame.
//! It is written into the memory of the program as it comes from the GPU, and nothing
//! else is kept.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

use byard::render::{CaptureWhen, Captured};
use smithay::output::Output;
use smithay::reexports::wayland_protocols_wlr::screencopy::v1::server::zwlr_screencopy_frame_v1::{
    self, Flags, ZwlrScreencopyFrameV1,
};
use smithay::reexports::wayland_protocols_wlr::screencopy::v1::server::zwlr_screencopy_manager_v1::{
    self, ZwlrScreencopyManagerV1,
};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_shm::Format;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource as _,
};
use smithay::utils::{Clock, Monotonic, Physical, Rectangle};
use smithay::wayland::shm::{with_buffer_contents, with_buffer_contents_mut};

use super::State;
use crate::scene::Request;

/// The screens that a program has a picture of already, by the manager it asks with. The
/// first does not wait for something new, or a screen that is still would have none.
type Seen = Arc<Mutex<HashSet<String>>>;

/// What a program asked for a picture of.
pub(super) struct Asked {
    /// The screen, or none when it is gone.
    screen: Option<String>,
    /// The part of it, in its pixels.
    part: Rectangle<i32, Physical>,
    /// It was given, or is on its way: each is for one picture.
    used: Mutex<bool>,
    seen: Seen,
}

/// Lets programs ask for pictures of the screens.
pub(super) fn offer(display: &DisplayHandle) {
    display.create_global::<State, ZwlrScreencopyManagerV1, ()>(3, ());
}

impl GlobalDispatch<ZwlrScreencopyManagerV1, ()> for State {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        manager: New<ZwlrScreencopyManagerV1>,
        (): &(),
        data: &mut DataInit<'_, Self>,
    ) {
        data.init(manager, Seen::default());
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, Seen> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        seen: &Seen,
        _: &DisplayHandle,
        data: &mut DataInit<'_, Self>,
    ) {
        use zwlr_screencopy_manager_v1::Request as Is;
        // The pointer a program draws is in the picture, asked for or not, because it is
        // drawn with the rest. The one of the session outside is not.
        let (frame, output, part) = match request {
            Is::CaptureOutput { frame, output, .. } => (frame, output, None),
            Is::CaptureOutputRegion {
                frame,
                output,
                x,
                y,
                width,
                height,
                ..
            } => (frame, output, Some([x, y, width, height])),
            _ => return,
        };
        let (screen, part) = picture_of(&output, part).unzip();
        let asked = Asked {
            screen,
            part: part.unwrap_or_default(),
            used: Mutex::default(),
            seen: Arc::clone(seen),
        };
        let (there, size) = (asked.screen.is_some(), asked.part.size);
        let frame = data.init(frame, asked);
        if !there {
            frame.failed();
            return;
        }
        let (w, h) = (size.w.unsigned_abs(), size.h.unsigned_abs());
        frame.buffer(Format::Xrgb8888, w, h, w * 4);
        if frame.version() >= 3 {
            frame.buffer_done();
        }
    }
}

/// The screen an output is, and the pixels of it that a part in logical ones has, or all
/// of them.
fn picture_of(
    output: &WlOutput,
    part: Option<[i32; 4]>,
) -> Option<(String, Rectangle<i32, Physical>)> {
    let output = Output::from_resource(output)?;
    let whole = Rectangle::from_size(output.current_mode()?.size);
    let scale = output.current_scale().fractional_scale();
    let part = match part {
        Some([x, y, w, h]) => Rectangle::new((x, y).into(), (w.max(0), h.max(0)).into())
            .to_f64()
            .to_physical(scale)
            .to_i32_round()
            .intersection(whole)?,
        None => whole,
    };
    (part.size.w > 0 && part.size.h > 0).then(|| (output.name(), part))
}

impl Dispatch<ZwlrScreencopyFrameV1, Asked> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        frame: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        asked: &Asked,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        use zwlr_screencopy_frame_v1::{Error, Request as Is};
        let (buffer, changes) = match request {
            Is::Copy { buffer } => (buffer, false),
            Is::CopyWithDamage { buffer } => (buffer, true),
            _ => return,
        };
        let used = std::mem::replace(
            &mut *asked.used.lock().unwrap_or_else(PoisonError::into_inner),
            true,
        );
        let Some(screen) = asked.screen.as_ref().filter(|_| !used) else {
            frame.post_error(Error::AlreadyUsed, "this frame was copied already");
            return;
        };
        if !fits(&buffer, asked.part) {
            frame.post_error(Error::InvalidBuffer, "the buffer is not as it was told");
            return;
        }
        let part = asked.part;
        let given = Given {
            frame: ZwlrScreencopyFrameV1::clone(frame),
            buffer,
            part,
            changes,
            told: false,
            scene: Arc::clone(&state.scene),
        };
        let first = {
            let mut seen = asked.seen.lock().unwrap_or_else(PoisonError::into_inner);
            seen.insert(String::from(screen.as_str()))
        };
        let when = if changes && !first {
            CaptureWhen::Changed
        } else {
            CaptureWhen::Now
        };
        state
            .scene
            .capture(screen, when, move |captured| given.give(captured));
    }
}

/// Whether a buffer has the size and the kind that was asked of it.
fn fits(buffer: &WlBuffer, part: Rectangle<i32, Physical>) -> bool {
    with_buffer_contents(buffer, |_, len, data| {
        let end = i64::from(data.offset) + i64::from(data.stride) * i64::from(data.height);
        matches!(data.format, Format::Xrgb8888 | Format::Argb8888)
            && (data.width, data.height) == (part.size.w, part.size.h)
            && data.stride >= data.width.saturating_mul(4)
            && data.offset >= 0
            && usize::try_from(end).is_ok_and(|end| end <= len)
    })
    .unwrap_or(false)
}

/// Where a picture goes when the app has it. Its program hears that there is none when
/// this is let go before, as when the screen is unplugged.
struct Given {
    frame: ZwlrScreencopyFrameV1,
    buffer: WlBuffer,
    part: Rectangle<i32, Physical>,
    changes: bool,
    /// The program knows how it ended.
    told: bool,
    scene: Arc<crate::scene::Scene>,
}

impl Drop for Given {
    fn drop(&mut self) {
        if !self.told {
            self.frame.failed();
        }
        self.scene.send(Request::Flush);
    }
}

impl Given {
    fn give(mut self, captured: Captured<'_>) {
        // The screen can have another size since, and the program can have left.
        if !write(&self.buffer, self.part, captured) {
            return;
        }
        self.told = true;
        self.frame.flags(Flags::empty());
        if self.changes {
            let size = self.part.size;
            let (w, h) = (size.w.unsigned_abs(), size.h.unsigned_abs());
            self.frame.damage(0, 0, w, h);
        }
        let now: std::time::Duration = Clock::<Monotonic>::new().now().into();
        let seconds = now.as_secs();
        self.frame.ready(
            u32::try_from(seconds >> 32).unwrap_or_default(),
            u32::try_from(seconds & u64::from(u32::MAX)).unwrap_or_default(),
            now.subsec_nanos(),
        );
    }
}

/// Writes a part of a picture into the buffer of a program.
fn write(buffer: &WlBuffer, part: Rectangle<i32, Physical>, from: Captured<'_>) -> bool {
    let whole = [
        (part.loc.x, part.size.w, from.size.0),
        (part.loc.y, part.size.h, from.size.1),
    ];
    if whole
        .iter()
        .any(|(at, long, all)| u32::try_from(at + long).map_or(true, |end| end > *all))
    {
        return false;
    }
    let side = |pixels: i32| pixels.unsigned_abs() as usize;
    let (left, top, wide, high) = (
        side(part.loc.x),
        side(part.loc.y),
        side(part.size.w),
        side(part.size.h),
    );
    with_buffer_contents_mut(buffer, |start, len, data| {
        let (offset, stride) = (side(data.offset), side(data.stride));
        if offset + stride * high > len || stride < wide * 4 {
            return false;
        }
        for line in 0..high {
            let at = (top + line) * from.stride + left * 4;
            let Some(row) = from.pixels.get(at..at + wide * 4) else {
                return false;
            };
            // SAFETY: the line is inside of the memory, which was seen above, and that
            // memory is there while this runs.
            #[allow(unsafe_code)]
            let into = unsafe { start.add(offset + line * stride) };
            #[allow(unsafe_code)]
            // SAFETY: the same, and nobody here has a reference to that memory.
            unsafe {
                std::ptr::copy_nonoverlapping(row.as_ptr(), into, row.len());
            }
            if !from.blue_first {
                for pixel in 0..wide {
                    // SAFETY: four bytes for each pixel of the line that was written.
                    #[allow(unsafe_code)]
                    unsafe {
                        std::ptr::swap(into.add(pixel * 4), into.add(pixel * 4 + 2));
                    }
                }
            }
        }
        true
    })
    .unwrap_or(false)
}
