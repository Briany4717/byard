//! What the server has to send one client, bounded so a client that stops
//! reading costs a fixed amount of memory and nothing else (RFC-0077 §1, "A
//! client that stops reading").
//!
//! The hub appends lines; the connection's writer takes everything queued in
//! one batch and writes it. Both run on the server's one thread, so the state
//! is a `RefCell` that is never borrowed across an `await`.

use std::cell::RefCell;

use tokio::sync::Notify;

#[derive(Debug, Default)]
struct State {
    /// Lines waiting for the writer.
    queued: Vec<u8>,
    /// Bytes the writer took and has not finished writing.
    in_flight: usize,
    /// No more lines will be queued; the writer stops once `queued` is out.
    closing: bool,
}

/// One client's outgoing bytes.
#[derive(Debug)]
pub(crate) struct Outbox {
    limit: usize,
    state: RefCell<State>,
    /// Wakes the writer: lines were queued, or the outbox is closing.
    ready: Notify,
    /// Wakes the reader: the outbox is closing, so the connection ends.
    closed: Notify,
}

impl Outbox {
    /// An empty outbox that holds at most `limit` bytes.
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            state: RefCell::default(),
            ready: Notify::new(),
            closed: Notify::new(),
        }
    }

    /// Queues `bytes` (whole lines) if they fit under the limit with what is
    /// queued and being written. Returns whether they were queued.
    ///
    /// An empty outbox takes them whatever their size, so a message longer
    /// than the limit (a large tree under a small limit) is still sent once
    /// the client has read everything before it, rather than never.
    pub(crate) fn try_push(&self, bytes: &[u8]) -> bool {
        let mut state = self.state.borrow_mut();
        if state.closing {
            return false;
        }
        let held = state.queued.len() + state.in_flight;
        if held > 0 && held + bytes.len() > self.limit {
            return false;
        }
        state.queued.extend_from_slice(bytes);
        drop(state);
        self.ready.notify_one();
        true
    }

    /// Whether nothing is queued or being written.
    pub(crate) fn is_empty(&self) -> bool {
        let state = self.state.borrow();
        state.queued.is_empty() && state.in_flight == 0
    }

    /// Stops queueing: the writer sends what is queued and stops, and the
    /// reader stops reading.
    pub(crate) fn close(&self) {
        self.state.borrow_mut().closing = true;
        self.ready.notify_one();
        self.closed.notify_waiters();
    }

    /// Whether [`close`](Self::close) was called.
    pub(crate) fn is_closing(&self) -> bool {
        self.state.borrow().closing
    }

    /// Resolves once the outbox is closing.
    pub(crate) async fn closed(&self) {
        loop {
            let notified = self.closed.notified();
            if self.is_closing() {
                return;
            }
            notified.await;
        }
    }

    /// Waits for lines and moves all of them into `batch` (emptied first,
    /// and kept for its capacity). Returns `false` once the outbox is
    /// closing and nothing is left.
    pub(crate) async fn next_batch(&self, batch: &mut Vec<u8>) -> bool {
        loop {
            {
                let mut state = self.state.borrow_mut();
                if !state.queued.is_empty() {
                    batch.clear();
                    std::mem::swap(batch, &mut state.queued);
                    state.in_flight = batch.len();
                    return true;
                }
                if state.closing {
                    return false;
                }
            }
            self.ready.notified().await;
        }
    }

    /// The batch taken by [`next_batch`](Self::next_batch) was written.
    pub(crate) fn written(&self) {
        self.state.borrow_mut().in_flight = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_over_the_limit_are_refused_whole() {
        let outbox = Outbox::new(10);
        assert!(outbox.try_push(b"12345\n"));
        assert!(!outbox.try_push(b"12345\n"), "would pass the limit");
        assert!(outbox.try_push(b"123\n"));
        assert!(!outbox.is_empty());
    }

    #[test]
    fn an_empty_outbox_takes_a_message_longer_than_its_limit() {
        let outbox = Outbox::new(4);
        assert!(outbox.try_push(b"a long line\n"));
        assert!(!outbox.try_push(b"x\n"));
    }

    #[tokio::test]
    async fn the_writer_takes_everything_queued_and_what_it_holds_counts() {
        let outbox = Outbox::new(10);
        assert!(outbox.try_push(b"abc\n"));
        assert!(outbox.try_push(b"de\n"));
        let mut batch = Vec::new();
        assert!(outbox.next_batch(&mut batch).await);
        assert_eq!(batch, b"abc\nde\n");
        assert!(!outbox.try_push(b"12345\n"), "the batch in flight counts");
        outbox.written();
        assert!(outbox.is_empty());
        assert!(outbox.try_push(b"12345\n"));
    }

    #[tokio::test]
    async fn closing_lets_the_writer_finish_and_stop() {
        let outbox = Outbox::new(10);
        assert!(outbox.try_push(b"bye\n"));
        outbox.close();
        assert!(!outbox.try_push(b"late\n"));
        let mut batch = Vec::new();
        assert!(outbox.next_batch(&mut batch).await);
        assert_eq!(batch, b"bye\n");
        outbox.written();
        assert!(!outbox.next_batch(&mut batch).await);
        outbox.closed().await;
    }
}
