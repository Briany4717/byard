//! The buffers decoded images are written into, kept for the next image of
//! the same size (RFC-0074 §3).
//!
//! A buffer leaves the pool as the owner of a [`Bytes`] and comes back when
//! the last clone of that `Bytes` is dropped, typically after the pixels were
//! written to a texture. Buffers are kept by size class: powers of two from
//! 64 KiB, and the exact size above 16 MiB. A buffer that comes back to a pool
//! already holding its budget is freed.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use bytes::Bytes;

/// The smallest size class.
const MIN_CLASS: usize = 64 * 1024;

/// Above this a buffer is kept at its exact size, not rounded up.
const MAX_POW2_CLASS: usize = 16 * 1024 * 1024;

/// What the pool keeps by default (RFC-0074 §3).
pub const DEFAULT_POOL_BYTES: usize = 8 * 1024 * 1024;

/// The capacity a request for `len` bytes is served with.
fn class_of(len: usize) -> usize {
    if len > MAX_POW2_CLASS {
        len
    } else {
        len.max(MIN_CLASS).next_power_of_two()
    }
}

#[derive(Debug, Default)]
struct Inner {
    /// Idle buffers by capacity.
    idle: BTreeMap<usize, Vec<Vec<u8>>>,
    /// The capacity of every idle buffer, summed.
    idle_bytes: usize,
    /// The capacity of every buffer out of the pool now, summed.
    lent_bytes: usize,
    /// The most `lent_bytes` has been since the last trim.
    lent_peak: usize,
    /// What `idle_bytes` may reach.
    budget: usize,
}

impl Inner {
    fn take_idle(&mut self, class: usize) -> Option<Vec<u8>> {
        let list = self.idle.get_mut(&class)?;
        let buf = list.pop()?;
        if list.is_empty() {
            self.idle.remove(&class);
        }
        self.idle_bytes -= buf.capacity();
        Some(buf)
    }

    /// Frees idle buffers, largest first, until at most `keep` bytes are idle.
    fn shrink_to(&mut self, keep: usize) {
        while self.idle_bytes > keep {
            let Some(mut entry) = self.idle.last_entry() else {
                break;
            };
            let list = entry.get_mut();
            let freed = list.pop().map_or(0, |b| b.capacity());
            if list.is_empty() {
                entry.remove();
            }
            self.idle_bytes -= freed;
        }
    }
}

/// A pool of image buffers. Cheap to clone: every clone is the same pool.
#[derive(Debug, Clone)]
pub struct BufferPool {
    inner: Arc<Mutex<Inner>>,
}

impl Default for BufferPool {
    fn default() -> Self {
        Self::new(DEFAULT_POOL_BYTES)
    }
}

impl BufferPool {
    /// A pool that keeps at most `budget` bytes of idle buffers.
    #[must_use]
    pub fn new(budget: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                budget,
                ..Inner::default()
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A panic while the lock was held left the bookkeeping as it was
        // between two whole operations, which is still consistent.
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A buffer of `len` bytes, reused when one of its size class is idle.
    /// Its contents are unspecified: whoever takes it writes all of it.
    #[must_use]
    pub fn take(&self, len: usize) -> Vec<u8> {
        let class = class_of(len);
        let reused = {
            let mut inner = self.lock();
            let buf = inner.take_idle(class);
            inner.lent_bytes += class;
            inner.lent_peak = inner.lent_peak.max(inner.lent_bytes);
            buf
        };
        let mut buf = reused.unwrap_or_else(|| Vec::with_capacity(class));
        // Zeroed only when the buffer is new or shorter than asked; a reused
        // one is overwritten by the decode, so filling it again would be a
        // pass over the whole image for nothing.
        buf.resize(len, 0);
        buf
    }

    /// Gives back a buffer that was taken and not handed out after all.
    pub fn give(&self, buf: Vec<u8>) {
        self.put_back(buf);
    }

    fn put_back(&self, mut buf: Vec<u8>) {
        let class = buf.capacity();
        let mut inner = self.lock();
        inner.lent_bytes = inner.lent_bytes.saturating_sub(class_of(class));
        if inner.idle_bytes + class > inner.budget {
            return;
        }
        buf.clear();
        inner.idle_bytes += class;
        inner.idle.entry(class).or_default().push(buf);
    }

    /// The first `len` bytes of `buf` as a [`Bytes`] that gives `buf` back to
    /// this pool when its last clone is dropped. Nothing is copied.
    #[must_use]
    pub fn share(&self, buf: Vec<u8>, len: usize) -> Bytes {
        Bytes::from_owner(Pooled {
            buf,
            len,
            pool: Arc::downgrade(&self.inner),
        })
    }

    /// The bytes held by idle buffers.
    #[must_use]
    pub fn idle_bytes(&self) -> usize {
        self.lock().idle_bytes
    }

    /// Moderate memory pressure (RFC-0072 §4): frees idle buffers beyond what
    /// was out of the pool at once since the last trim, which is what the app
    /// has lately needed.
    pub fn trim_to_recent(&self) {
        let mut inner = self.lock();
        let keep = inner.lent_peak.saturating_sub(inner.lent_bytes);
        inner.shrink_to(keep);
        inner.lent_peak = inner.lent_bytes;
    }

    /// Critical memory pressure (RFC-0072 §4): frees every idle buffer.
    pub fn trim_all(&self) {
        let mut inner = self.lock();
        inner.shrink_to(0);
        inner.lent_peak = inner.lent_bytes;
    }
}

/// The owner behind a pooled [`Bytes`].
struct Pooled {
    buf: Vec<u8>,
    len: usize,
    pool: Weak<Mutex<Inner>>,
}

impl AsRef<[u8]> for Pooled {
    fn as_ref(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl Drop for Pooled {
    fn drop(&mut self) {
        if let Some(inner) = self.pool.upgrade() {
            BufferPool { inner }.put_back(std::mem::take(&mut self.buf));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_bytes_gives_its_buffer_back() {
        let pool = BufferPool::default();
        let buf = pool.take(100_000);
        let ptr = buf.as_ptr();
        let bytes = pool.share(buf, 100_000);
        assert_eq!(bytes.len(), 100_000);
        assert_eq!(bytes.as_ptr(), ptr, "shared, not copied");
        assert_eq!(pool.idle_bytes(), 0);
        drop(bytes);
        assert_eq!(pool.idle_bytes(), 128 * 1024);
        let again = pool.take(90_000);
        assert_eq!(again.as_ptr(), ptr, "the same size class is reused");
    }

    #[test]
    fn a_clone_keeps_the_buffer_out_until_the_last_one_drops() {
        let pool = BufferPool::default();
        let buf = pool.take(70_000);
        let bytes = pool.share(buf, 70_000);
        let other = bytes.clone();
        drop(bytes);
        assert_eq!(pool.idle_bytes(), 0);
        drop(other);
        assert_eq!(pool.idle_bytes(), 128 * 1024);
    }

    #[test]
    fn a_full_pool_frees_what_comes_back() {
        let pool = BufferPool::new(128 * 1024);
        let a = pool.share(pool.take(100_000), 100_000);
        let b = pool.share(pool.take(100_000), 100_000);
        drop(a);
        drop(b);
        assert_eq!(pool.idle_bytes(), 128 * 1024, "the second did not fit");
    }

    #[test]
    fn critical_pressure_frees_everything_idle() {
        let pool = BufferPool::default();
        let kept = pool.share(pool.take(300_000), 300_000);
        drop(pool.share(pool.take(100_000), 100_000));
        assert!(pool.idle_bytes() > 0);
        pool.trim_all();
        assert_eq!(pool.idle_bytes(), 0);
        drop(kept);
        assert_eq!(
            pool.idle_bytes(),
            512 * 1024,
            "a buffer still out comes back later"
        );
    }

    #[test]
    fn moderate_pressure_keeps_what_was_recently_needed_at_once() {
        let pool = BufferPool::new(4 * 1024 * 1024);
        // Two images out at once, then a third alone later: the pool
        // needs two buffers' worth idle, not three.
        let a = pool.share(pool.take(200_000), 200_000);
        let b = pool.share(pool.take(200_000), 200_000);
        drop(a);
        drop(b);
        let c = pool.share(pool.take(500_000), 500_000);
        drop(c);
        assert_eq!(pool.idle_bytes(), 256 * 1024 * 2 + 512 * 1024);
        pool.trim_to_recent();
        assert!(pool.idle_bytes() <= 512 * 1024, "{}", pool.idle_bytes());
    }

    #[test]
    fn a_dropped_pool_lets_its_buffers_be_freed() {
        let pool = BufferPool::default();
        let bytes = pool.share(pool.take(70_000), 70_000);
        drop(pool);
        drop(bytes);
    }

    #[test]
    fn large_buffers_keep_their_exact_size() {
        assert_eq!(class_of(20 * 1024 * 1024 + 3), 20 * 1024 * 1024 + 3);
        assert_eq!(class_of(1), MIN_CLASS);
        assert_eq!(class_of(MIN_CLASS + 1), 2 * MIN_CLASS);
    }
}
