//! DMA-BUF presentation on the window's own Wayland connection.
mod sync;
use std::collections::HashMap;
use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use byard_core::render::{
    CompositorDmaBufFeedback, ExternalSource, PlatformPresentation, PlatformTexture,
    SubsurfaceBackend, SubsurfaceCallbacks, SubsurfaceCommit,
};
use wayland_client::protocol::{
    wl_buffer::WlBuffer, wl_callback::WlCallback, wl_surface::WlSurface,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{Flags, ZwpLinuxBufferParamsV1 as Params},
    zwp_linux_dmabuf_feedback_v1::{Event, ZwpLinuxDmabufFeedbackV1 as Feedback},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1 as Dmabuf,
};

#[derive(Default)]
struct Events {
    table: Vec<u8>,
    formats: Vec<(u32, u64)>,
    stopped: bool,
    explicit: bool,
}

delegate_noop!(Events: ignore Dmabuf);
delegate_noop!(Events: ignore Params);

impl Dispatch<Feedback, ()> for Events {
    fn event(
        state: &mut Self,
        _: &Feedback,
        event: Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            Event::FormatTable { fd, size } => {
                // Each native-endian record is fourcc, four bytes of padding and modifier.
                let mut table = vec![0; size.min(16 * 65536) as usize];
                if File::from(fd).read_exact_at(&mut table, 0).is_ok() {
                    state.table = table;
                }
            }
            Event::TrancheFormats { indices } => {
                for pair in indices.chunks_exact(2) {
                    let offset = usize::from(u16::from_ne_bytes([pair[0], pair[1]])) * 16;
                    if let Some(record) = state.table.get(offset..offset + 16)
                        && let (Ok(code), Ok(modifier)) =
                            (record[..4].try_into(), record[8..].try_into())
                    {
                        let entry = (u32::from_ne_bytes(code), u64::from_ne_bytes(modifier));
                        if !state.formats.contains(&entry) {
                            state.formats.push(entry);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone)]
struct Completion {
    callbacks: Arc<dyn SubsurfaceCallbacks>,
    id: u64,
}
impl Dispatch<WlBuffer, Completion> for Events {
    fn event(
        state: &mut Self,
        _: &WlBuffer,
        _: <WlBuffer as Proxy>::Event,
        data: &Completion,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if !state.explicit {
            data.callbacks.released(data.id);
        }
    }
}
impl Dispatch<WlCallback, Option<Completion>> for Events {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        _: <WlCallback as Proxy>::Event,
        data: &Option<Completion>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some(data) = data {
            data.callbacks.rendered(data.id);
        } else {
            state.stopped = true;
        }
    }
}

#[derive(Default)]
struct State {
    active: bool,
    buffers: HashMap<u64, WlBuffer>,
    callbacks: Option<Arc<dyn SubsurfaceCallbacks>>,
    thread: Option<JoinHandle<()>>,
}

pub(super) struct Presenter {
    surface: WlSurface,
    conn: Connection,
    queue: QueueHandle<Events>,
    dmabuf: Dmabuf,
    sync: Option<sync::Sync>,
    feedback: CompositorDmaBufFeedback,
    supports_alpha: bool,
    texture: PlatformTexture,
    state: Mutex<State>,
}

impl Presenter {
    pub(super) fn new(
        conn: &Connection,
        surface: &WlSurface,
        texture: &PlatformTexture,
        supports_alpha: bool,
    ) -> Option<Arc<Self>> {
        let support = texture.support()?;
        let gpu = support.dma_buf_support.as_ref()?;
        let (globals, _events) =
            wayland_client::globals::registry_queue_init::<super::State>(conn).ok()?;
        let mut queue = conn.new_event_queue::<Events>();
        let handle = queue.handle();
        let dmabuf: Dmabuf = globals.bind(&handle, 4..=5, ()).ok()?;
        let feedback = dmabuf.get_surface_feedback(surface, &handle, ());
        let mut data = Events::default();
        queue.roundtrip(&mut data).ok()?;
        feedback.destroy();
        data.formats.retain(|pair| gpu.formats.contains(pair));
        if data.formats.is_empty() {
            dmabuf.destroy();
            return None;
        }
        let feedback = CompositorDmaBufFeedback {
            formats: std::mem::take(&mut data.formats),
        };
        let sync = sync::Sync::new(&globals, &handle, surface, &gpu.render_node);
        data.explicit = sync.is_some();
        let thread = std::thread::Builder::new()
            .name("byard-dmabuf".into())
            .spawn(
                move || {
                    while !data.stopped && queue.blocking_dispatch(&mut data).is_ok() {}
                },
            )
            .ok()?;
        Some(Arc::new(Self {
            surface: surface.clone(),
            conn: conn.clone(),
            queue: handle,
            dmabuf,
            sync,
            feedback,
            supports_alpha,
            texture: texture.clone(),
            state: Mutex::new(State {
                thread: Some(thread),
                ..State::default()
            }),
        }))
    }

    pub(super) fn stop(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.active = false;
        for (_, buffer) in state.buffers.drain() {
            buffer.destroy();
        }
        if let Some(sync) = &self.sync {
            sync.destroy();
        }
        self.dmabuf.destroy();
        if let Some(thread) = state.thread.take() {
            self.conn.display().sync(&self.queue, None);
            let _ = self.conn.flush();
            let _ = thread.join();
        }
    }

    pub(super) fn switch(&self, mode: PlatformPresentation) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let active = mode == PlatformPresentation::Subsurface;
        if active == state.active {
            return false;
        }
        state.active = active;
        if active {
            if let Some((generation, id, index, source)) = self.texture.take_subsurface_handoff() {
                let attached = self.attach(&mut state, id, &source).is_ok();
                self.texture
                    .complete_subsurface_handoff(generation, index, attached);
                if attached {
                    let _ = self.texture.mark_subsurface_frame();
                }
            }
        } else {
            self.surface.attach(None, 0, 0);
        }
        true
    }

    fn attach(&self, state: &mut State, id: u64, source: &ExternalSource) -> Result<(), String> {
        let callbacks = state.callbacks.clone().ok_or("missing buffer callbacks")?;
        let completion = Completion { callbacks, id };
        if let std::collections::hash_map::Entry::Vacant(entry) = state.buffers.entry(id) {
            let ExternalSource::DmaBuf {
                planes,
                fourcc,
                modifier,
                size,
                ..
            } = source
            else {
                return Err("missing DMA-BUF".into());
            };
            let params = self.dmabuf.create_params(&self.queue, ());
            for (index, plane) in planes.iter().enumerate() {
                let fd = plane.fd.try_clone_fd().map_err(|error| error.to_string())?;
                params.add(
                    fd.as_fd(),
                    u32::try_from(index).map_err(|_| "plane index")?,
                    plane.offset,
                    plane.stride,
                    u32::try_from(modifier >> 32).unwrap_or_default(),
                    u32::try_from(modifier & 0xffff_ffff).unwrap_or_default(),
                );
            }
            let buffer = params.create_immed(
                i32::try_from(size.0).map_err(|_| "width")?,
                i32::try_from(size.1).map_err(|_| "height")?,
                *fourcc,
                Flags::empty(),
                &self.queue,
                completion.clone(),
            );
            params.destroy();
            entry.insert(buffer);
        }
        if let Some(sync) = &self.sync {
            sync.arm(&self.queue, completion.clone())
                .map_err(|error| error.to_string())?;
        }
        self.surface.attach(state.buffers.get(&id), 0, 0);
        self.surface.damage(0, 0, i32::MAX, i32::MAX);
        self.surface.frame(&self.queue, Some(completion));
        Ok(())
    }
}

impl SubsurfaceBackend for Presenter {
    fn feedback(&self) -> &CompositorDmaBufFeedback {
        &self.feedback
    }
    fn supports_alpha(&self) -> bool {
        self.supports_alpha
    }
    fn set_callbacks(&self, callbacks: Arc<dyn SubsurfaceCallbacks>) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .callbacks = Some(callbacks);
    }
    fn commit_buffer(
        &self,
        generation: u64,
        slot: usize,
        buffer_id: u64,
        source: &ExternalSource,
    ) -> Result<SubsurfaceCommit, String> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if self.texture.presentation() != PlatformPresentation::Subsurface {
            return Ok(SubsurfaceCommit::UseTexture);
        }
        if !state.active {
            self.texture
                .stage_subsurface_handoff(generation, buffer_id, slot, source.clone());
            return Ok(SubsurfaceCommit::Deferred);
        }
        self.attach(&mut state, buffer_id, source)?;
        self.surface.commit();
        let _ = self.conn.flush();
        Ok(SubsurfaceCommit::Committed)
    }
    fn drop_buffer(&self, id: u64) {
        if let Some(buffer) = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .buffers
            .remove(&id)
        {
            buffer.destroy();
        }
    }
    fn clear(&self) {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.active {
            self.surface.attach(None, 0, 0);
            self.surface.commit();
            let _ = self.conn.flush();
        }
    }
    fn is_active(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active
    }
}
