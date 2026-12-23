//! What is kept of what a program writes.

use tokio::io::{AsyncRead, AsyncReadExt as _};

use super::Output;
use crate::lines::{text, truncate};

/// The most `run` gives: the 16 MiB a message to a view can have, less what is
/// around the two texts.
const OUTPUT: usize = 16 * 1024 * 1024 - 1024;

/// How much of it is the error's, when both are long.
const ERROR: usize = 1024 * 1024;

/// How much of its standard error a program that ended badly is told by.
const TAIL: usize = 4 * 1024;

/// The start of what is read, up to [`OUTPUT`].
#[derive(Default)]
pub(super) struct Kept {
    bytes: Vec<u8>,
    more: bool,
}

impl Kept {
    /// Reads `from` to its end, so the program is not held back by what is not
    /// kept.
    pub async fn read(&mut self, mut from: impl AsyncRead + Unpin) {
        let mut chunk = Vec::with_capacity(16 * 1024);
        // An error is an end: whoever wrote is gone.
        while let Ok(1..) = from.read_buf(&mut chunk).await {
            let room = OUTPUT - self.bytes.len();
            self.more |= chunk.len() > room;
            self.bytes
                .extend_from_slice(chunk.get(..room).unwrap_or(&chunk));
            chunk.clear();
        }
    }
}

/// The two texts of a program that ended, within what a view can be given.
pub(super) fn whole(code: i64, stdout: Kept, stderr: Kept) -> Output {
    let mut truncated = stdout.more || stderr.more;
    let (mut stdout, mut stderr) = (text(stdout.bytes), text(stderr.bytes));
    if stdout.len() + stderr.len() > OUTPUT {
        truncated = true;
        let error = stderr
            .len()
            .min(ERROR.max(OUTPUT.saturating_sub(stdout.len())));
        truncate(&mut stderr, error);
        truncate(&mut stdout, OUTPUT - stderr.len());
    }
    Output {
        code,
        stdout,
        stderr,
        truncated,
    }
}

/// The end of what is read, up to [`TAIL`].
#[derive(Default)]
pub(super) struct Tail(Vec<u8>);

impl Tail {
    pub async fn read(&mut self, mut from: impl AsyncRead + Unpin) {
        while let Ok(1..) = from.read_buf(&mut self.0).await {
            let over = self.0.len().saturating_sub(TAIL);
            self.0.drain(..over);
        }
    }

    pub fn text(self) -> String {
        String::from(text(self.0).trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(bytes: Vec<u8>) -> Kept {
        Kept { bytes, more: false }
    }

    #[test]
    fn both_texts_fit_a_message_whatever_was_in_them() {
        // Each of these bytes is three as the mark that stands for it.
        for (out, err) in [(OUTPUT, 0), (OUTPUT, OUTPUT), (10, OUTPUT), (OUTPUT / 3, 9)] {
            let output = whole(0, kept(vec![0xff; out]), kept(vec![0xff; err]));
            let total = output.stdout.len() + output.stderr.len();
            assert!(total <= OUTPUT, "{total}");
            assert_eq!(output.truncated, (out + err) * 3 > OUTPUT);
            assert!(total + 3 * 4 > OUTPUT || !output.truncated, "{total}");
        }
    }

    #[tokio::test]
    async fn the_tail_is_the_last_of_it() {
        let mut tail = Tail::default();
        tail.read(["a".repeat(TAIL), "b".repeat(TAIL)].concat().as_bytes())
            .await;
        assert_eq!(tail.text(), "b".repeat(TAIL));
    }
}
