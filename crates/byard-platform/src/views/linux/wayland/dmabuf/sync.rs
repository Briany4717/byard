//! DRM syncobj timelines for already rendered buffers. A separate timeline
//! per commit lets the compositor finish reads in any order.
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;

use std::sync::{Mutex, PoisonError};
use std::thread::JoinHandle;

use super::{Completion, Events, WlSurface};
use smithay_client_toolkit::reexports::calloop::{
    EventLoop, Interest, Mode, PostAction, channel, generic::Generic,
};
use wayland_client::{QueueHandle, delegate_noop, globals::GlobalList};
use wayland_protocols::wp::linux_drm_syncobj::v1::client::{
    wp_linux_drm_syncobj_manager_v1::WpLinuxDrmSyncobjManagerV1 as Manager,
    wp_linux_drm_syncobj_surface_v1::WpLinuxDrmSyncobjSurfaceV1 as Surface,
    wp_linux_drm_syncobj_timeline_v1::WpLinuxDrmSyncobjTimelineV1 as Timeline,
};

delegate_noop!(Events: ignore Manager);
delegate_noop!(Events: ignore Surface);
delegate_noop!(Events: ignore Timeline);

pub(super) struct Sync {
    device: File,
    manager: Manager,
    surface: Surface,
    watches: Mutex<Option<channel::Sender<(OwnedFd, Completion)>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Sync {
    pub(super) fn new(
        globals: &GlobalList,
        queue: &QueueHandle<Events>,
        surface: &WlSurface,
        node: &Path,
    ) -> Option<Self> {
        let device = File::options().read(true).write(true).open(node).ok()?;
        // Probe kernel support for DRM syncobj timelines + eventfd before
        // advertising explicit sync on this surface.
        let _ = timeline(&device).ok()?;
        let manager: Manager = globals.bind(queue, 1..=1, ()).ok()?;
        let (watches, receiver) = channel::channel();
        let thread = std::thread::Builder::new()
            .name("byard-release".into())
            .spawn(move || watch(receiver))
            .ok()?;
        let surface = manager.get_surface(surface, queue, ());
        Some(Self {
            device,
            manager,
            surface,
            watches: Mutex::new(Some(watches)),
            thread: Mutex::new(Some(thread)),
        })
    }

    pub(super) fn arm(
        &self,
        queue: &QueueHandle<Events>,
        completion: Completion,
    ) -> io::Result<()> {
        let (fd, release) = timeline(&self.device)?;
        let sender = self
            .watches
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or_else(|| io::Error::other("release loop stopped"))?;
        sender
            .send((release, completion))
            .map_err(|_| io::Error::other("release loop stopped"))?;
        let timeline = self.manager.import_timeline(fd.as_fd(), queue, ());
        self.surface.set_acquire_point(&timeline, 0, 1);
        self.surface.set_release_point(&timeline, 0, 2);
        timeline.destroy();
        Ok(())
    }

    pub(super) fn destroy(&self) {
        drop(
            self.watches
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
        if let Some(thread) = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = thread.join();
        }
        self.surface.destroy();
        self.manager.destroy();
    }
}

fn watch(receiver: channel::Channel<(OwnedFd, Completion)>) {
    let Ok(mut events) = EventLoop::<bool>::try_new() else {
        return;
    };
    let handle = events.handle();
    let Ok(token) = events
        .handle()
        .insert_source(receiver, move |event, (), stopped| {
            let channel::Event::Msg((fd, completion)) = event else {
                *stopped = true;
                return;
            };
            let source = Generic::new(fd, Interest::READ, Mode::Level);
            if handle
                .insert_source(source, move |_, _, _| {
                    completion.callbacks.released(completion.id);
                    Ok(PostAction::Remove)
                })
                .is_err()
            {
                *stopped = true;
            }
        })
    else {
        return;
    };
    let mut stopped = false;
    while !stopped && events.dispatch(None, &mut stopped).is_ok() {}
    events.handle().remove(token);
}

// Linux drm.h ABI for DRM_IOCTL_SYNCOBJ_{HANDLE_TO_FD,EVENTFD,TIMELINE_SIGNAL}.
#[repr(C)]
struct Export {
    handle: u32,
    flags: u32,
    fd: i32,
    pad: u32,
    point: u64,
}
#[repr(C)]
struct Notify {
    handle: u32,
    flags: u32,
    point: u64,
    fd: i32,
    pad: u32,
}
#[repr(C)]
struct Signal {
    handles: u64,
    points: u64,
    count: u32,
    flags: u32,
}

fn timeline(device: &File) -> io::Result<(OwnedFd, OwnedFd)> {
    let fd = device.as_raw_fd();
    macro_rules! request {
        ($number:expr,$ty:ty,$data:expr) => {{
            // SAFETY: each command and its repr(C) argument below match drm.h.
            // Pointers in Signal borrow locals through the synchronous ioctl.
            if unsafe {
                libc::ioctl(
                    fd,
                    libc::_IOWR::<$ty>(u32::from(b'd'), $number),
                    &raw mut $data,
                )
            } < 0
            {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }};
    }
    let mut create = [0u32; 2];
    request!(0xbf, [u32; 2], create)?;
    let handle = create[0];
    let result = (|| {
        // WPE waits before render_buffer, so the acquire point is ready.
        let point = 1u64;
        let mut signal = Signal {
            handles: (&raw const handle) as u64,
            points: (&raw const point) as u64,
            count: 1,
            flags: 0,
        };
        request!(0xcd, Signal, signal)?;
        // SAFETY: on success eventfd returns a new owned descriptor.
        let raw = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let event = unsafe { OwnedFd::from_raw_fd(raw) };
        let mut notify = Notify {
            handle,
            flags: 0,
            point: 2,
            fd: raw,
            pad: 0,
        };
        request!(0xcf, Notify, notify)?;
        let mut export = Export {
            handle,
            flags: 0,
            fd: -1,
            pad: 0,
            point: 0,
        };
        request!(0xc1, Export, export)?;
        // SAFETY: HANDLE_TO_FD transfers a fresh file descriptor on success.
        Ok((unsafe { OwnedFd::from_raw_fd(export.fd) }, event))
    })();
    let mut destroy = [handle, 0];
    let _ = request!(0xc0, [u32; 2], destroy);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_core::render::SubsurfaceCallbacks;
    use std::sync::Arc;
    use std::time::Duration;

    struct ReleaseRecorder(crossbeam_channel::Sender<u64>);
    impl SubsurfaceCallbacks for ReleaseRecorder {
        fn rendered(&self, _: u64) {}
        fn released(&self, id: u64) {
            let _ = self.0.send(id);
        }
    }

    #[test]
    fn syncobj_timeline_signal_fires_release_callback() {
        let Some((adapter, _turn)) = byard_test_gpu::adapter() else {
            return;
        };
        let Ok((device, _queue)) =
            pollster::block_on(byard_core::engine::request_device_with_external_textures(
                adapter,
                &wgpu::DeviceDescriptor {
                    required_limits: byard_core::engine::device_limits(adapter),
                    ..Default::default()
                },
            ))
        else {
            return;
        };
        let support =
            byard_core::render::ExternalSupport::from_adapter_and_device(adapter, &device);
        let Some(gpu) = support.dma_buf_support else {
            return;
        };
        let Ok(drm) = File::options()
            .read(true)
            .write(true)
            .open(&gpu.render_node)
        else {
            return;
        };
        let Ok((syncobj_fd, event_fd)) = timeline(&drm) else {
            return;
        };
        let (watches, receiver) = channel::channel();
        let thread = std::thread::Builder::new()
            .name("byard-release-test".into())
            .spawn(move || watch(receiver))
            .expect("spawn release watcher");
        let (tx, rx) = crossbeam_channel::unbounded();
        watches
            .send((
                event_fd,
                Completion {
                    callbacks: Arc::new(ReleaseRecorder(tx)),
                    id: 42,
                },
            ))
            .expect("send watch");

        let drm_fd = drm.as_raw_fd();
        let mut import = Export {
            handle: 0,
            flags: 0,
            fd: syncobj_fd.as_raw_fd(),
            pad: 0,
            point: 0,
        };
        let rc = unsafe {
            libc::ioctl(
                drm_fd,
                libc::_IOWR::<Export>(u32::from(b'd'), 0xc2),
                &raw mut import,
            )
        };
        assert_eq!(rc, 0, "DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE failed");
        let handle = import.handle;
        let point = 2u64;
        let mut signal = Signal {
            handles: (&raw const handle) as u64,
            points: (&raw const point) as u64,
            count: 1,
            flags: 0,
        };
        let rc = unsafe {
            libc::ioctl(
                drm_fd,
                libc::_IOWR::<Signal>(u32::from(b'd'), 0xcd),
                &raw mut signal,
            )
        };
        assert_eq!(rc, 0, "DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL failed");
        let mut destroy = [handle, 0];
        let _ = unsafe {
            libc::ioctl(
                drm_fd,
                libc::_IOWR::<[u32; 2]>(u32::from(b'd'), 0xc0),
                &raw mut destroy,
            )
        };

        assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(42));
        drop(watches);
        thread.join().expect("join release watcher");
    }
}
