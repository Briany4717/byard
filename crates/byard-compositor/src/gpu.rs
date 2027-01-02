//! Pictures a program made on the GPU, drawn without copying them.
//!
//! A program has a few buffers and goes round them. Each is imported once and
//! drawn from then on, and the program hears that one is free when the GPU has
//! read it for the last time.

use std::os::fd::AsFd;
use std::sync::{Arc, Mutex, PoisonError};

use byard::render::{
    DmaBufPlane, ExternalChain, ExternalFd, ExternalSource, ExternalSync, ImportError,
    PersistentTexture, RenderCtx, TextureFormat, drm_fourcc,
};
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::{Buffer as _, Fourcc};
use smithay::backend::renderer::utils::Buffer;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::backend::ObjectId;

use crate::scene::{Request, Scene};

/// The most buffers a program goes round before they are taken as new ones. The
/// engine looks at no more than these.
const MOST: usize = 8;

/// The buffers in use, by their place in the chain. Letting go of one tells its
/// program.
type Held = Arc<Mutex<[Option<Buffer>; MOST]>>;

/// The buffers of one surface.
pub(crate) struct Chain {
    slots: ExternalChain,
    /// Which buffer has each place.
    places: Vec<ObjectId>,
    held: Held,
    size: (u32, u32),
    /// The one drawn last.
    last: Option<ObjectId>,
    drawn: u64,
}

impl Chain {
    fn new(size: (u32, u32), scene: &Arc<Scene>) -> Self {
        let held = Held::default();
        let free = Arc::clone(&held);
        let scene = Arc::clone(scene);
        let slots = ExternalChain::retained(
            MOST,
            |_| {},
            move |place| {
                let freed = free
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get_mut(place)
                    .and_then(Option::take);
                if freed.is_some() {
                    drop(freed);
                    scene.send(Request::Flush);
                }
            },
        );
        Self {
            slots,
            places: Vec::with_capacity(MOST),
            held,
            size,
            last: None,
            drawn: 0,
        }
    }

    /// The texture of `buffer`, in the chain that `kept` has or in a new one when
    /// that one has no place for it.
    pub(crate) fn texture(
        kept: &mut Option<Self>,
        buffer: &Buffer,
        dmabuf: &Dmabuf,
        scene: &Arc<Scene>,
        cx: &mut RenderCtx<'_>,
    ) -> Result<Option<PersistentTexture>, ImportError> {
        let id = buffer.id();
        let size = pixels(dmabuf);
        let fits = |chain: &Self| {
            chain.size == size
                && !chain.slots.is_lost()
                && (chain.places.contains(&id) || chain.places.len() < MOST)
        };
        if !kept.as_ref().is_some_and(fits)
            && let Some(old) = kept.take()
        {
            old.release(cx);
        }
        let chain = kept.get_or_insert_with(|| Self::new(size, scene));
        if chain.last.as_ref() != Some(&id) {
            let place = if let Some(place) = chain.places.iter().position(|p| *p == id) {
                place
            } else {
                let (source, format) = source(dmabuf)?;
                let place = chain.places.len();
                cx.import_chain_slot(&chain.slots, place, source, format)?;
                chain.places.push(ObjectId::clone(&id));
                place
            };
            chain.held.lock().unwrap_or_else(PoisonError::into_inner)[place] =
                Some(Buffer::clone(buffer));
            chain.drawn += 1;
            // The server shows a commit only once its picture is finished, so
            // there is nothing to wait for here.
            chain
                .slots
                .submit_sync_quiet(place, chain.drawn, ExternalSync::None);
            chain.last = Some(id);
        }
        Ok(cx.external(&chain.slots))
    }

    /// Gives back every buffer, once the GPU is done with them.
    pub(crate) fn release(self, cx: &mut RenderCtx<'_>) {
        cx.drop_texture(self.slots.draw_key());
    }
}

fn pixels(dmabuf: &Dmabuf) -> (u32, u32) {
    (dmabuf.width(), dmabuf.height())
}

/// The formats a program may use, of those the engine takes: eight bits each of
/// red, green and blue, with or without alpha.
pub(crate) fn format(fourcc: Fourcc) -> Option<(TextureFormat, bool)> {
    match fourcc {
        Fourcc::Argb8888 => Some((TextureFormat::Bgra8Srgb, true)),
        Fourcc::Xrgb8888 => Some((TextureFormat::Bgra8Srgb, false)),
        Fourcc::Abgr8888 => Some((TextureFormat::Rgba8Srgb, true)),
        Fourcc::Xbgr8888 => Some((TextureFormat::Rgba8Srgb, false)),
        _ => None,
    }
}

/// What the engine imports of a buffer.
fn source(dmabuf: &Dmabuf) -> Result<(ExternalSource, TextureFormat), ImportError> {
    let wrong = |reason: String| ImportError::InvalidDescriptor { reason };
    let described = dmabuf.format();
    let (texture, _) = format(described.code)
        .ok_or_else(|| wrong(format!("the format {} is not one of ours", described.code)))?;
    let planes = dmabuf
        .handles()
        .zip(dmabuf.offsets())
        .zip(dmabuf.strides())
        .map(|((fd, offset), stride)| {
            Ok(DmaBufPlane {
                fd: ExternalFd::new(
                    fd.as_fd()
                        .try_clone_to_owned()
                        .map_err(|e| wrong(format!("its descriptor was not copied: {e}")))?,
                ),
                offset,
                stride,
            })
        })
        .collect::<Result<_, ImportError>>()?;
    Ok((
        ExternalSource::DmaBuf {
            planes,
            fourcc: described.code as u32,
            modifier: described.modifier.into(),
            size: pixels(dmabuf),
            sync: ExternalSync::None,
        },
        texture,
    ))
}

/// Whether the engine's number for a format is one that programs are offered.
pub(crate) fn is_offered(fourcc: u32) -> bool {
    [
        drm_fourcc::ARGB8888,
        drm_fourcc::XRGB8888,
        drm_fourcc::ABGR8888,
        drm_fourcc::XBGR8888,
    ]
    .contains(&fourcc)
}

#[cfg(test)]
mod tests {
    use super::{format, is_offered};
    use smithay::backend::allocator::Fourcc;

    #[test]
    fn what_is_offered_is_what_is_taken() {
        for code in [
            Fourcc::Argb8888,
            Fourcc::Xrgb8888,
            Fourcc::Abgr8888,
            Fourcc::Xbgr8888,
        ] {
            assert!(format(code).is_some());
            assert!(is_offered(code as u32), "{code}");
        }
        assert!(format(Fourcc::Nv12).is_none());
        assert!(!is_offered(Fourcc::Nv12 as u32));
    }
}
