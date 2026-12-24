//! The device going away: a driver reset, a GPU unplugged, a browser that
//! took it back.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::relay::FrameWaker;

/// Whether the device is lost, and who wants to know. `wgpu` says so from
/// whichever thread it noticed on.
#[derive(Default)]
pub(super) struct DeviceLoss {
    lost: AtomicBool,
    waker: OnceLock<FrameWaker>,
}

impl DeviceLoss {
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
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    use super::*;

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
