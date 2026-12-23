//! Text that comes from outside, one line at a time and never too much of it.

use tokio::io::{AsyncRead, AsyncReadExt as _};

/// The longest a line is given (RFC-0083 §5). What is over is cut, and the
/// line ends with `…` to say so.
const LINE: usize = 64 * 1024;

/// The lines `R` writes.
pub(crate) struct Lines<R> {
    from: R,
    /// What was read, and how much of it has been given.
    read: Vec<u8>,
    given: usize,
    /// The line that is not whole yet, with at most [`LINE`] bytes and one.
    line: Vec<u8>,
    ended: bool,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    pub const fn new(from: R) -> Self {
        Self {
            from,
            read: Vec::new(),
            given: 0,
            line: Vec::new(),
            ended: false,
        }
    }

    /// The next line, without its end. The last one may have none. Nothing is
    /// lost when the future is dropped before it is done.
    pub async fn next(&mut self) -> Option<String> {
        loop {
            let rest = self.read.get(self.given..).unwrap_or_default();
            if let Some(end) = rest.iter().position(|&b| b == b'\n') {
                let (line, _) = rest.split_at(end);
                keep(&mut self.line, line);
                self.given += end + 1;
                return Some(self.take());
            }
            keep(&mut self.line, rest);
            self.read.clear();
            self.given = 0;
            if self.ended {
                return (!self.line.is_empty()).then(|| self.take());
            }
            self.read.reserve(8 * 1024);
            // An error is an end: whoever wrote is gone.
            self.ended = !matches!(self.from.read_buf(&mut self.read).await, Ok(1..));
        }
    }

    fn take(&mut self) -> String {
        let mut line = std::mem::take(&mut self.line);
        if line.len() > LINE {
            line.truncate(LINE);
            return cut(line, LINE);
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        text(line)
    }
}

/// Adds `more` to `line`, up to one byte over what a line may have.
fn keep(line: &mut Vec<u8>, more: &[u8]) {
    let room = (LINE + 1).saturating_sub(line.len());
    line.extend_from_slice(more.get(..room).unwrap_or(more));
}

/// `bytes` as text, with a mark for each that is none.
pub(crate) fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Cuts `text` to at most `limit` bytes, between two characters.
pub(crate) fn truncate(text: &mut String, limit: usize) {
    if limit < text.len() {
        let end = (0..=limit).rev().find(|&end| text.is_char_boundary(end));
        text.truncate(end.unwrap_or(0));
    }
}

/// The text of `bytes`, which had more, cut to `limit` bytes with the `…` that
/// says so.
fn cut(bytes: Vec<u8>, limit: usize) -> String {
    const MORE: &str = "…";
    let mut text = text(bytes);
    truncate(&mut text, limit - MORE.len());
    text.push_str(MORE);
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn all(from: &[u8]) -> Vec<String> {
        let mut lines = Lines::new(from);
        let mut all = Vec::new();
        while let Some(line) = lines.next().await {
            all.push(line);
        }
        all
    }

    #[tokio::test]
    async fn lines_are_split_and_the_last_needs_no_end() {
        assert_eq!(
            all(b"one\r\n\ntwo\nthree").await,
            ["one", "", "two", "three"]
        );
        assert_eq!(all(b"one\n").await, ["one"]);
        assert_eq!(all(b"").await, [""; 0]);
        assert_eq!(all(b"a\xffb\n").await, ["a\u{fffd}b"]);
    }

    #[tokio::test]
    async fn a_line_that_is_too_long_is_cut_and_the_next_is_whole() {
        let long = [&b"\xc3\xa9".repeat(LINE), b"\nnext\n".as_slice()].concat();
        let lines = all(&long).await;
        assert_eq!(lines.len(), 2);
        assert!(lines[0].len() <= LINE, "{}", lines[0].len());
        assert!(lines[0].ends_with("é…"));
        assert_eq!(lines[1], "next");
        let whole = [&b"a".repeat(LINE), b"\n".as_slice()].concat();
        assert_eq!(all(&whole).await, ["a".repeat(LINE)]);
    }
}
