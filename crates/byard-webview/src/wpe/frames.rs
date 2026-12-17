//! The WPE side of the buffer chain. `GObject` references stay on this thread.

use byard_core::render::{PlatformSubsurface, SubsurfaceCallbacks, SubsurfaceCommit};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::os::fd::BorrowedFd;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Once};

use byard::render::{
    DmaBufPlane, ExternalChain, ExternalFd, ExternalSource, ExternalSync, PlatformTexture,
    TextureFormat, Wake,
};

use super::ffi::{Api, Object, Ptr, api};
use super::{Request, Worker};

pub(super) const VIEW_DATA: &std::ffi::CStr = c"byard-view-data";
const MAX_BUFFERS: usize = 8;

#[derive(Clone, Copy)]
pub(super) enum FrameEvent {
    Rendered,
    Released,
    TextureReleased,
    SurfaceReleased,
}

struct Slot {
    object: Object,
    busy: bool,
    rendered: bool,
    source: ExternalSource,
}

struct Buffers {
    surface: Option<PlatformSubsurface>,
    slots: Vec<Slot>,
    id: u64,
}

impl Drop for Buffers {
    fn drop(&mut self) {
        if let Some(surface) = &self.surface {
            for index in 0..self.slots.len() {
                surface.drop_buffer(buffer_id(self.id, index));
            }
        }
    }
}

fn buffer_id(generation: u64, index: usize) -> u64 {
    generation * 8 + index as u64
}

struct Callbacks {
    worker: Worker,
    page: u64,
}
impl Callbacks {
    fn send(&self, id: u64, event: FrameEvent) {
        self.worker
            .send(Request::Frame(self.page, id / 8, (id % 8) as usize, event));
    }
}
impl SubsurfaceCallbacks for Callbacks {
    fn rendered(&self, id: u64) {
        self.send(id, FrameEvent::Rendered);
    }
    fn released(&self, id: u64) {
        self.send(id, FrameEvent::SurfaceReleased);
    }
}

pub(super) struct Frames {
    surface: Option<PlatformSubsurface>,
    page: u64,
    worker: Worker,
    texture: PlatformTexture,
    wake: Wake,
    current: RefCell<Option<Buffers>>,
    retired: RefCell<HashMap<u64, Buffers>>,
    replace: Cell<bool>,
    dropped_while_hidden: Cell<bool>,
    warned: Once,
}

impl Frames {
    pub fn new(
        page: u64,
        worker: Worker,
        texture: PlatformTexture,
        wake: Wake,
        surface: Option<PlatformSubsurface>,
    ) -> Self {
        if let Some(surface) = &surface {
            surface.set_callbacks(Arc::new(Callbacks {
                worker: worker.clone(),
                page,
            }));
        }
        Self {
            surface,
            page,
            worker,
            texture,
            wake,
            current: RefCell::default(),
            retired: RefCell::default(),
            replace: Cell::new(false),
            dropped_while_hidden: Cell::new(false),
            warned: Once::new(),
        }
    }

    fn new_buffers(&self) -> Buffers {
        static NEXT_CHAIN: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_CHAIN.fetch_add(1, Ordering::Relaxed);
        let worker = self.worker.clone();
        let wake = self.wake.clone();
        let page = self.page;
        let factory = Arc::new(move || {
            let rendered = worker.clone();
            let released = worker.clone();
            let chain = ExternalChain::retained(
                MAX_BUFFERS,
                move |slot| rendered.send(Request::Frame(page, id, slot, FrameEvent::Rendered)),
                move |slot| {
                    released.send(Request::Frame(page, id, slot, FrameEvent::TextureReleased));
                },
            );
            chain.set_wake(wake.clone());
            chain
        });
        let free = self.worker.clone();
        self.texture.begin_generation(id, factory());
        self.texture.set_coordination_hooks(
            factory,
            Arc::new(move |generation, slot| {
                free.send(Request::Frame(page, generation, slot, FrameEvent::Released));
            }),
        );
        Buffers {
            surface: self.surface.clone(),
            slots: Vec::new(),
            id,
        }
    }

    fn configuration(&self, buffers: &[Ptr]) {
        let current = self.current.borrow();
        if current.as_ref().is_some_and(|set| {
            set.slots
                .iter()
                .any(|slot| !buffers.contains(&slot.object.ptr()))
        }) {
            self.replace.set(true);
        }
    }

    fn rendered_buffer(&self, api: &'static Api, buffer: Ptr) -> Result<(), &'static str> {
        let mut current = self.current.borrow_mut();
        if self.replace.replace(false)
            && let Some(old) = current.take()
            && old.slots.iter().any(|slot| slot.busy)
        {
            self.retired.borrow_mut().insert(old.id, old);
        }
        let set = current.get_or_insert_with(|| self.new_buffers());
        let (index, import) = if let Some(index) = set
            .slots
            .iter()
            .position(|slot| slot.object.ptr() == buffer)
        {
            (index, None)
        } else {
            if set.slots.len() == MAX_BUFFERS {
                return Err("WPE supplied too many buffers in one chain");
            }
            // SAFETY: WPE lends a live WPEBuffer for this call.
            let source =
                unsafe { dmabuf(api, buffer) }.ok_or("WPE did not supply an importable DMA-BUF")?;
            let object =
                unsafe { Object::retain(api, buffer) }.ok_or("WPE supplied a null buffer")?;
            let index = set.slots.len();
            set.slots.push(Slot {
                object,
                busy: false,
                rendered: false,
                source: source.clone(),
            });
            let format = match source.default_format() {
                TextureFormat::Rgba8Unorm => TextureFormat::Rgba8Srgb,
                _ => TextureFormat::Bgra8Srgb,
            };
            (index, Some((source, format)))
        };
        let id = buffer_id(set.id, index);
        if let Some((source, format)) = import {
            self.texture
                .register_slot(set.id, index, id, source, format);
        }
        let slot = &mut set.slots[index];
        slot.busy = true;
        slot.rendered = false;
        if let Some(surface) = &self.surface {
            match surface.commit_buffer(set.id, index, id, &slot.source) {
                Ok(SubsurfaceCommit::Committed) => {
                    self.texture
                        .record_subsurface_commit(set.id, index, ExternalSync::None);
                    if self.texture.mark_subsurface_frame() {
                        self.wake.frame();
                    }
                    return Ok(());
                }
                Ok(SubsurfaceCommit::Deferred) => {
                    return Ok(());
                }
                Ok(SubsurfaceCommit::UseTexture) => {}
                Err(error) => {
                    self.warned
                        .call_once(|| eprintln!("byard: WebView: {error}"));
                    self.texture.set_subsurface_caps(false, false);
                }
            }
        }
        self.texture
            .submit_texture(set.id, index, ExternalSync::None);
        Ok(())
    }

    pub fn complete(&self, api: &'static Api, view: Ptr, id: u64, index: usize, event: FrameEvent) {
        let event = match event {
            FrameEvent::TextureReleased if !self.texture.release_texture(id, index) => return,
            FrameEvent::SurfaceReleased if !self.texture.release_subsurface(id, index) => return,
            FrameEvent::Rendered => {
                self.texture.mark_subsurface_rendered(id, index);
                FrameEvent::Rendered
            }
            _ => FrameEvent::Released,
        };
        let object = {
            let mut current = self.current.borrow_mut();
            let mut retired = self.retired.borrow_mut();
            let Some(set) = current
                .as_mut()
                .filter(|set| set.id == id)
                .or_else(|| retired.get_mut(&id))
            else {
                return;
            };
            let Some(slot) = set.slots.get_mut(index).filter(|slot| slot.busy) else {
                return;
            };
            if matches!(event, FrameEvent::Released) {
                slot.busy = false;
            } else if slot.rendered {
                return;
            } else {
                slot.rendered = true;
            }
            // SAFETY: the slot owns a reference; keep it alive across signal dispatch.
            let object = unsafe { Object::retain(api, slot.object.ptr()) };
            if set.slots.iter().all(|slot| !slot.busy) {
                retired.remove(&id);
            }
            object
        };
        if let Some(object) = object {
            // SAFETY: view and buffer are live on their owning WPE thread.
            unsafe {
                match event {
                    FrameEvent::Rendered => (api.wpe_view_buffer_rendered)(view, object.ptr()),
                    _ => (api.wpe_view_buffer_released)(view, object.ptr()),
                }
            }
        }
    }

    pub fn allow_frames(&self) {
        self.dropped_while_hidden.set(false);
    }

    pub fn drop_last_frame(&self) {
        self.dropped_while_hidden.set(true);
        if let Some(old) = self.current.borrow_mut().take()
            && old.slots.iter().any(|slot| slot.busy)
        {
            self.retired.borrow_mut().insert(old.id, old);
        }
        self.texture.clear();
        if let Some(surface) = &self.surface {
            surface.clear();
        }
        self.wake.frame();
    }

    pub fn worker(&self) -> Worker {
        self.worker.clone()
    }
}

pub(super) unsafe extern "C" fn buffers_changed(view: Ptr, buffers: *mut Ptr, count: libc::c_uint) {
    let Ok(api) = api() else { return };
    // SAFETY: WPE passes this view and array for the duration of the callback.
    unsafe {
        let data = (api.g_object_get_data)(view, VIEW_DATA.as_ptr()).cast::<Frames>();
        if let Some(frames) = data.as_ref() {
            let buffers = if count == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(buffers, count as usize)
            };
            frames.configuration(buffers);
        }
    }
}

pub(super) unsafe extern "C" fn render_buffer(
    view: Ptr,
    buffer: Ptr,
    _damage: *const std::ffi::c_void,
    _count: libc::c_uint,
    _error: *mut Ptr,
) -> libc::c_int {
    let Ok(api) = api() else { return 0 };
    // SAFETY: WPE passes a live view and buffer for this call.
    let Some(frames) = (unsafe {
        (api.g_object_get_data)(view, VIEW_DATA.as_ptr())
            .cast::<Frames>()
            .as_ref()
    }) else {
        // A related view can produce a frame before the shell mounts it
        // or after it unmounts. Return the unused buffer to its producer.
        unsafe {
            (api.wpe_view_buffer_rendered)(view, buffer);
            (api.wpe_view_buffer_released)(view, buffer);
        }
        return 1;
    };
    if frames.dropped_while_hidden.get() {
        // Ignore in-flight buffers produced before `set_visible(false)` took
        // effect once a hidden view has dropped its frame.
        unsafe {
            (api.wpe_view_buffer_rendered)(view, buffer);
            (api.wpe_view_buffer_released)(view, buffer);
        }
        return 1;
    }
    match frames.rendered_buffer(api, buffer) {
        Ok(()) => 1,
        Err(error) => {
            frames
                .warned
                .call_once(|| eprintln!("byard: WebView: {error}"));
            // The producer can reclaim an unused frame immediately.
            unsafe { (api.wpe_view_buffer_released)(view, buffer) };
            0
        }
    }
}

unsafe fn dmabuf(api: &Api, buffer: Ptr) -> Option<ExternalSource> {
    // SAFETY: after the type check the DMA-BUF getters apply. Each duplicated
    // descriptor belongs to Byard and may cross threads independently of WPE.
    unsafe {
        if (api.g_type_check_instance_is_a)(buffer, (api.wpe_buffer_dma_buf_get_type)()) == 0 {
            return None;
        }
        let count = (api.wpe_buffer_dma_buf_get_n_planes)(buffer);
        if !(1..=4).contains(&count) {
            return None;
        }
        let planes = (0..count)
            .map(|plane| {
                let fd = (api.wpe_buffer_dma_buf_get_fd)(buffer, plane);
                if fd < 0 {
                    return None;
                }
                Some(DmaBufPlane {
                    fd: ExternalFd::new(BorrowedFd::borrow_raw(fd).try_clone_to_owned().ok()?),
                    offset: (api.wpe_buffer_dma_buf_get_offset)(buffer, plane),
                    stride: (api.wpe_buffer_dma_buf_get_stride)(buffer, plane),
                })
            })
            .collect::<Option<_>>()?;
        Some(ExternalSource::DmaBuf {
            planes,
            fourcc: (api.wpe_buffer_dma_buf_get_format)(buffer),
            modifier: (api.wpe_buffer_dma_buf_get_modifier)(buffer),
            size: (
                u32::try_from((api.wpe_buffer_get_width)(buffer)).ok()?,
                u32::try_from((api.wpe_buffer_get_height)(buffer)).ok()?,
            ),
            sync: ExternalSync::None,
        })
    }
}
