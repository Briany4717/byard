//! Turns what the socket gives into messages.

use crate::error::Malformed;
use crate::message::{Head, Limits, Message, PREFIX, Sizes};

/// How much is asked of the socket at least, and what is kept between
/// messages.
const ROOM: usize = 4096;

/// The most that is made ready at once for bytes that have only been
/// announced.
const LEAP: usize = 1 << 16;

/// What became of a message.
#[derive(Debug)]
pub(crate) enum Taken {
    /// It is here, all of it.
    Whole(Message),
    /// Nobody wanted it, so its body was never kept.
    Unwanted(Message),
    /// It was wanted, and is larger than this side reads.
    TooLarge(Message),
}

/// The bytes that came and are not messages yet.
pub(crate) struct Incoming {
    bytes: Vec<u8>,
    /// Where what has not been read starts and ends in `bytes`.
    start: usize,
    end: usize,
    /// How many of the bytes to come belong to a message that is not kept.
    skip: usize,
    /// The header of the message whose body is coming.
    head: Option<Head>,
    limits: Limits,
}

impl Incoming {
    pub(crate) fn new(limits: Limits) -> Self {
        Self {
            bytes: Vec::new(),
            start: 0,
            end: 0,
            skip: 0,
            head: None,
            limits,
        }
    }

    /// Where the socket may put what it has next.
    pub(crate) fn room(&mut self) -> &mut [u8] {
        if self.start > 0 {
            self.bytes.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
        if self.end == 0 && self.bytes.len() > LEAP {
            // A large message has gone through: its room is not kept.
            self.bytes = Vec::new();
        }
        // Grows as bytes come and never by what a message says of itself, so
        // announcing 16 MiB and sending none costs nobody 16 MiB.
        let ready = self.end + self.end.clamp(ROOM, LEAP);
        if self.bytes.len() < ready {
            self.bytes.resize(ready, 0);
        }
        &mut self.bytes[self.end..]
    }

    /// Says that the socket put `count` bytes in the [`room`](Self::room).
    pub(crate) fn filled(&mut self, count: usize) {
        self.end += count;
    }

    /// The next message among the bytes that came, or `None` until more do.
    /// `wants` says, from its header, whether anybody here will read it.
    pub(crate) fn take(
        &mut self,
        wants: impl Fn(&Message) -> bool,
    ) -> Result<Option<Taken>, Malformed> {
        loop {
            let skipped = self.skip.min(self.end - self.start);
            self.skip -= skipped;
            self.start += skipped;
            let came = &self.bytes[self.start..self.end];

            let Some(head) = self.head.take() else {
                let Some(prefix) = came.get(..PREFIX) else {
                    return Ok(None);
                };
                let sizes = Sizes::read(prefix)?;
                if sizes.header > self.limits.header {
                    // What it is cannot be known without reading it.
                    self.skip = sizes.header + sizes.body;
                    continue;
                }
                let Some(header) = came.get(..sizes.header) else {
                    return Ok(None);
                };
                let head = Head::read(header)?;
                self.start += sizes.header;
                if !wants(&head.message) {
                    self.skip = head.body;
                    return Ok(Some(Taken::Unwanted(head.message)));
                }
                if head.body > self.limits.body {
                    self.skip = head.body;
                    return Ok(Some(Taken::TooLarge(head.message)));
                }
                self.head = Some(head);
                continue;
            };

            let length = head.body;
            let Some(body) = came.get(..length) else {
                self.head = Some(head);
                return Ok(None);
            };
            self.start += length;
            return head.with_body(body, self.limits.values).map(Some);
        }
    }
}
