//! The device going away: a driver reset, a GPU unplugged, a browser that
//! took it back.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use crate::relay::FrameWaker;

/// Whether the device is lost, and who wants to know. `wgpu` says so from
/// whichever thread it noticed on.
#[derive(Default)]
pub(super) struct DeviceLoss {
    lost: AtomicBool,
    waker: OnceLock<FrameWaker>,
}

impl DeviceLoss {
    /// Listens to `device`.
    pub(super) fn of(device: &wgpu::Device) -> Arc<Self> {
        let loss = Arc::new(Self::default());
        let told = Arc::clone(&loss);
        device.set_device_lost_callback(move |_reason, _message| told.happened());
        // A browser logs what it has to say about WebGPU, and stops nothing.
        if device.adapter_info().backend != wgpu::Backend::BrowserWebGpu {
            let told = Arc::clone(&loss);
            device.on_uncaptured_error(Arc::new(move |error| {
                assert!(told.explains(&error), "wgpu error: {error}");
            }));
        }
        loss
    }

    /// Whether `error` is only how the loss was noticed. A device that goes in
    /// the middle of a frame has no memory to give, and `wgpu` says that as an
    /// error of its own besides losing the device. A browser that took WebGL2
    /// back answers so to everything, before it says that it did.
    fn explains(&self, error: &wgpu::Error) -> bool {
        if !matches!(error, wgpu::Error::OutOfMemory { .. }) {
            return false;
        }
        if cfg!(target_family = "wasm") && !self.is_lost() {
            self.happened();
        }
        self.is_lost()
    }

    pub(super) fn happened(&self) {
        self.lost.store(true, Ordering::Release);
        if let Some(waker) = self.waker.get() {
            waker();
        }
    }

    pub(super) fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    /// Calls `waker` when it happens. The first one installed stays.
    pub(super) fn tell(&self, waker: FrameWaker) {
        let _ = self.waker.set(waker);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    fn no_memory() -> wgpu::Error {
        wgpu::Error::OutOfMemory {
            source: Box::new(std::fmt::Error),
        }
    }

    #[test]
    fn a_device_that_is_lost_has_no_memory_and_that_is_no_error_of_its_own() {
        let loss = DeviceLoss::default();
        assert!(!loss.explains(&no_memory()));
        loss.happened();
        assert!(loss.explains(&no_memory()));
    }

    #[test]
    fn a_mistake_is_one_with_the_device_lost_too() {
        let loss = DeviceLoss::default();
        loss.happened();
        assert!(!loss.explains(&wgpu::Error::Validation {
            source: Box::new(std::fmt::Error),
            description: String::new(),
        }));
    }

    #[test]
    fn a_lost_device_wakes_whoever_draws_with_it() {
        let loss = DeviceLoss::default();
        let woken = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&woken);
        loss.tell(Arc::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
        }));
        assert!(!loss.is_lost());
        assert_eq!(woken.load(Ordering::Relaxed), 0);
        loss.happened();
        assert!(loss.is_lost());
        assert_eq!(woken.load(Ordering::Relaxed), 1);
    }
}
