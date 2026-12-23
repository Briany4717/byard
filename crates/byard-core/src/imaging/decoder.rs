//! The decode threads (RFC-0074 §1).
//!
//! A few threads of their own, so a decode never holds an IO worker and only
//! these threads' allocator arenas ever see an image-sized block. Work comes
//! through a queue of [`QUEUE`] entries: a caller past that waits for a slot
//! instead of buffering, and a caller that stops waiting (its future was
//! dropped) has its request skipped if it has not started.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};

use bytes::Bytes;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};

use super::decode::{DecodeError, DecodedImage, decode_into};
use super::pool::BufferPool;

/// How many requests may be queued or running at once.
pub const QUEUE: usize = 64;

/// The name of every decode thread.
pub const THREAD_NAME: &str = "byard-decode";

pub(super) enum Input {
    Encoded(Bytes),
    Picture(Arc<String>),
}

struct Request {
    encoded: Input,
    reply: oneshot::Sender<Result<DecodedImage, DecodeError>>,
    /// Holds the request's queue slot until it is answered or skipped.
    _slot: OwnedSemaphorePermit,
}

/// The requests waiting for a decode thread. A plain locked deque: the
/// semaphore already bounds it to [`QUEUE`], and a channel type would be one
/// more generic instantiation in every binary for nothing.
#[derive(Default)]
struct Queue {
    state: Mutex<QueueState>,
    ready: Condvar,
}

#[derive(Default)]
struct QueueState {
    waiting: VecDeque<Request>,
    closed: bool,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, QueueState> {
        // Only whole pushes and pops happen under the lock.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues `req`, or hands it back if the decoder has stopped.
    fn push(&self, req: Request) -> Result<(), Request> {
        let mut state = self.lock();
        if state.closed {
            return Err(req);
        }
        state.waiting.push_back(req);
        drop(state);
        self.ready.notify_one();
        Ok(())
    }

    /// The next request, waiting for one; `None` once closed and drained.
    fn pop(&self) -> Option<Request> {
        let mut state = self.lock();
        loop {
            if let Some(req) = state.waiting.pop_front() {
                return Some(req);
            }
            if state.closed {
                return None;
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn close(&self) {
        self.lock().closed = true;
        self.ready.notify_all();
    }
}

/// The decode threads, the queue in front of them and the pool they decode
/// into. Dropping it lets the threads finish what is queued and exit.
pub struct Decoder {
    queue: Arc<Queue>,
    slots: Arc<Semaphore>,
    pool: BufferPool,
}

/// How many decode threads a machine of `cores` gets: one per four cores,
/// at least one and at most two.
#[must_use]
pub fn thread_count(cores: usize) -> usize {
    (cores / 4).clamp(1, 2)
}

impl Decoder {
    /// Starts `threads` decode threads over `pool`.
    ///
    /// # Errors
    ///
    /// The OS's error when no thread could be started.
    pub fn start(threads: usize, pool: BufferPool) -> std::io::Result<Self> {
        let queue = Arc::new(Queue::default());
        let mut started = 0;
        let mut last_err = None;
        for _ in 0..threads.max(1) {
            let queue = Arc::clone(&queue);
            let pool = pool.clone();
            match std::thread::Builder::new()
                .name(THREAD_NAME.to_string())
                .spawn(move || serve(&queue, &pool))
            {
                Ok(_) => started += 1,
                Err(e) => last_err = Some(e),
            }
        }
        if started == 0 {
            return Err(last_err.unwrap_or_else(|| std::io::Error::other("no decode thread")));
        }
        Ok(Self {
            queue,
            slots: Arc::new(Semaphore::new(QUEUE)),
            pool,
        })
    }

    /// The pool this decoder decodes into.
    #[must_use]
    pub fn pool(&self) -> &BufferPool {
        &self.pool
    }

    /// Decodes `encoded` on the decode threads.
    pub fn decode(
        &self,
        encoded: Bytes,
    ) -> impl Future<Output = Result<DecodedImage, DecodeError>> + Send + 'static {
        self.submit(Input::Encoded(encoded))
    }

    pub(super) fn submit(
        &self,
        encoded: Input,
    ) -> impl Future<Output = Result<DecodedImage, DecodeError>> + Send + 'static {
        let slots = Arc::clone(&self.slots);
        let queue = Arc::clone(&self.queue);
        async move {
            let gone = || DecodeError::Corrupt("the decode threads have stopped".to_string());
            let slot = slots.acquire_owned().await.map_err(|_| gone())?;
            let (reply, answer) = oneshot::channel();
            queue
                .push(Request {
                    encoded,
                    reply,
                    _slot: slot,
                })
                .map_err(|_| gone())?;
            answer.await.map_err(|_| gone())?
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.queue.close();
    }
}

/// One decode thread: answers requests until the queue is closed and empty.
fn serve(queue: &Queue, pool: &BufferPool) {
    while let Some(req) = queue.pop() {
        // Nobody waits for it any more: the view unmounted, or a newer
        // request replaced it.
        if req.reply.is_closed() {
            continue;
        }
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &req.encoded {
                Input::Encoded(data) => decode_into(data, pool),
                Input::Picture(key) => super::source::load(key),
            }))
            .unwrap_or_else(|_| Err(DecodeError::Corrupt("the decoder panicked".to_string())));
        #[cfg(test)]
        if let Ok(img) = &result {
            tests::note_thread(img.width);
        }
        // The waiter may have gone while this ran; the pixels then go back
        // to the pool as the result is dropped.
        drop(req.encoded);
        let _ = req.reply.send(result);
    }
}

static DECODER: OnceLock<Option<Decoder>> = OnceLock::new();

/// The process's decoder, started on first use. `None` if no thread could
/// be started.
pub(crate) fn global() -> Option<&'static Decoder> {
    DECODER
        .get_or_init(|| {
            let cores = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
            Decoder::start(thread_count(cores), BufferPool::default()).ok()
        })
        .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Bytes {
        let mut out = std::io::Cursor::new(Vec::new());
        ::image::DynamicImage::new_rgba8(w, h)
            .write_to(&mut out, ::image::ImageFormat::Png)
            .expect("encode");
        Bytes::from(out.into_inner())
    }

    #[test]
    fn a_machine_gets_one_or_two_decode_threads() {
        assert_eq!(thread_count(1), 1);
        assert_eq!(thread_count(4), 1);
        assert_eq!(thread_count(8), 2);
        assert_eq!(thread_count(64), 2);
    }

    #[test]
    fn many_concurrent_decodes_all_succeed() {
        let decoder = Decoder::start(2, BufferPool::default()).expect("threads");
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .build()
            .expect("runtime");
        let image = png(64, 32);
        let results = rt.block_on(async {
            let tasks: Vec<_> = (0..200)
                .map(|_| tokio::spawn(decoder.decode(image.clone())))
                .collect();
            let mut out = Vec::new();
            for t in tasks {
                out.push(t.await.expect("joined"));
            }
            out
        });
        assert_eq!(
            results.len(),
            200,
            "more than the queue holds, paced not refused"
        );
        for r in results {
            let img = r.expect("decoded");
            assert_eq!(
                (img.width, img.height, img.pixels.len()),
                (64, 32, 64 * 32 * 4)
            );
        }
    }

    /// The thread each decode in this test binary ran on, with the decoded
    /// image's width, so a test reads only its own.
    static RAN_ON: std::sync::Mutex<Vec<(u32, Option<String>)>> = std::sync::Mutex::new(Vec::new());

    pub(super) fn note_thread(width: u32) {
        let name = std::thread::current().name().map(str::to_string);
        RAN_ON
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((width, name));
    }

    #[test]
    fn decoding_runs_on_the_decode_threads() {
        let decoder = Decoder::start(2, BufferPool::default()).expect("threads");
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .build()
            .expect("runtime");
        rt.block_on(async {
            for _ in 0..20 {
                decoder.decode(png(17, 3)).await.expect("decoded");
            }
        });
        let ran_on: Vec<_> = RAN_ON
            .lock()
            .expect("unpoisoned")
            .iter()
            .filter(|(w, _)| *w == 17)
            .map(|(_, n)| n.clone())
            .collect();
        assert_eq!(ran_on.len(), 20);
        assert!(
            ran_on.iter().all(|n| n.as_deref() == Some(THREAD_NAME)),
            "{ran_on:?}"
        );
    }

    #[test]
    fn a_request_whose_waiter_left_is_skipped() {
        let pool = BufferPool::default();
        let slots = Arc::new(Semaphore::new(2));
        let queue = Queue::default();
        let mut answers = Vec::new();
        for (side, waits) in [(300, false), (100, true)] {
            let (reply, answer) = oneshot::channel();
            if waits {
                answers.push(answer);
            }
            let queued = queue.push(Request {
                encoded: Input::Encoded(png(side, side)),
                reply,
                _slot: Arc::clone(&slots).try_acquire_owned().expect("a slot"),
            });
            assert!(queued.is_ok(), "queued");
        }
        queue.close();
        serve(&queue, &pool);
        assert_eq!(slots.available_permits(), 2, "both slots are free again");
        let waited = answers
            .pop()
            .expect("an answer")
            .blocking_recv()
            .expect("answered")
            .expect("decoded");
        assert_eq!(waited.width, 100);
        drop(waited);
        // 100x100 RGBA is a 64 KiB class buffer; the 300x300 one would have
        // left a 512 KiB one.
        assert_eq!(
            pool.idle_bytes(),
            64 * 1024,
            "the skipped request decoded nothing"
        );
    }
}
