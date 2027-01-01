//! Pictures made on the GPU, and when they are finished.

use std::os::unix::fs::MetadataExt as _;

use byard::render::DmaBufSupport;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::{Buffer as _, Format, Fourcc, Modifier};
use smithay::backend::drm::DrmDeviceFd;
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::wayland_server::{Client, DisplayHandle};
use smithay::utils::DeviceFd;
use smithay::wayland::dmabuf::{
    DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier,
};
use smithay::wayland::drm_syncobj::{DrmSyncobjHandler, DrmSyncobjState, supports_syncobj_eventfd};

use super::State;
use crate::gpu;
use crate::waits::Waits;

/// The protocols programs give pictures on the GPU with.
pub(super) struct GpuBuffers {
    dmabuf: DmabufState,
    global: Option<DmabufGlobal>,
    syncobj: Option<DrmSyncobjState>,
}

impl GpuBuffers {
    /// None are offered until the app says what its GPU takes.
    pub(super) fn new() -> Self {
        Self {
            dmabuf: DmabufState::new(),
            global: None,
            syncobj: None,
        }
    }
}

impl State {
    /// Offers programs the kinds of buffer the GPU of the app imports.
    ///
    /// Until now they had shared memory alone, which is also what is left where
    /// the app draws without a GPU.
    pub(super) fn take_gpu_buffers(&mut self, support: &DmaBufSupport) {
        // For trying the way without it on a machine that has it.
        if self.gpu.global.is_some() || std::env::var_os("BYARD_COMPOSITOR_SHM").is_some() {
            return;
        }
        let formats: Vec<Format> = support
            .formats
            .iter()
            .filter(|(code, _)| gpu::is_offered(*code))
            .filter_map(|(code, modifier)| {
                Some(Format {
                    code: Fourcc::try_from(*code).ok()?,
                    modifier: Modifier::from(*modifier),
                })
            })
            .collect();
        let node = match std::fs::metadata(&support.render_node) {
            Ok(node) => node.rdev(),
            Err(why) => {
                eprintln!(
                    "byard: programs will copy their pictures, because {} was not read: {why}",
                    support.render_node.display()
                );
                return;
            }
        };
        match DmabufFeedbackBuilder::new(node, formats).build() {
            Ok(feedback) => {
                self.gpu.global = Some(
                    self.gpu
                        .dmabuf
                        .create_global_with_default_feedback::<Self>(&self.display, &feedback),
                );
            }
            Err(why) => {
                eprintln!("byard: programs will copy their pictures: {why}");
                return;
            }
        }
        // The clock that says when a picture is finished. Without it that is
        // asked of the buffer, which NVIDIA's driver does not answer.
        let opened = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&support.render_node);
        if let Ok(node) = opened {
            let device = DrmDeviceFd::new(DeviceFd::from(std::os::fd::OwnedFd::from(node)));
            if supports_syncobj_eventfd(&device) {
                self.gpu.syncobj = Some(DrmSyncobjState::new::<Self>(&self.display, device));
            }
        }
    }
}

impl Waits for State {
    fn events(&self) -> &LoopHandle<'static, Self> {
        &self.handle
    }

    fn finished(&mut self, client: &Client) {
        let display = DisplayHandle::clone(&self.display);
        if let Some(of) = client.get_data::<super::Client>() {
            of.compositor.blocker_cleared(self, &display);
        }
    }
}

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.gpu.dmabuf
    }

    fn dmabuf_imported(&mut self, _: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        // The formats were asked of the device before they were offered. What
        // imports it is the thread that draws, later.
        if gpu::format(dmabuf.format().code).is_some() {
            let _ = notifier.successful::<Self>();
        } else {
            notifier.failed();
        }
    }
}

impl DrmSyncobjHandler for State {
    fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState> {
        self.gpu.syncobj.as_mut()
    }
}
