//! The program that debugs another, and what goes to it and comes from it: the
//! Debug Adapter Protocol, which is JSON after its length.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use serde_json::{Value, json};

use crate::words::{self, Language};

/// How long the program may take to end by itself.
const TO_END: Duration = Duration::from_millis(1500);
/// How many of the last lines it writes as errors are kept.
const KEPT_LINES: usize = 12;
/// The largest message that is read.
const LARGEST: usize = 64 << 20;

type Answer = Box<dyn FnOnce(Result<Value, String>) + Send>;

/// What the program says without being asked.
pub(super) enum Told {
    /// The event of a name, with what it has.
    Event(String, Value),
    /// It ended, having said this as its last words.
    Ended(String),
}

/// The program, running.
pub(super) struct Wire {
    out: Sender<Value>,
    next: AtomicI64,
    waiting: Mutex<HashMap<i64, Answer>>,
    child: Mutex<Option<Child>>,
    said: Mutex<VecDeque<String>>,
    lang: Language,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Wire {
    /// Starts `command`. `hears` is called on the thread that reads it.
    pub(super) fn start(
        lang: Language,
        mut command: Command,
        mut hears: impl FnMut(Told) + Send + 'static,
    ) -> std::io::Result<Arc<Self>> {
        crate::programs::with_its_own(&mut command);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let streams = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let (out, to_write) = unbounded();
        let wire = Arc::new(Self {
            out,
            next: AtomicI64::new(1),
            waiting: Mutex::default(),
            child: Mutex::new(Some(child)),
            said: Mutex::default(),
            lang,
        });
        let (Some(stdin), Some(stdout), Some(stderr)) = streams else {
            return Err(std::io::Error::other(words::tr(lang, "it has no streams")));
        };
        let thread = |of: &str| std::thread::Builder::new().name(format!("debugger {of}"));
        thread("writer").spawn(move || write(stdin, &to_write))?;
        let weak = Arc::downgrade(&wire);
        let errors = thread("errors").spawn(move || keep(stderr, &weak))?;
        let weak = Arc::downgrade(&wire);
        thread("reader").spawn(move || {
            let mut stdout = BufReader::new(stdout);
            while let Some(message) = read(&mut stdout) {
                let Some(wire) = weak.upgrade() else {
                    return;
                };
                if let Some(told) = wire.take(message) {
                    hears(told);
                }
            }
            let _ = errors.join();
            if let Some(wire) = weak.upgrade() {
                hears(Told::Ended(wire.gone()));
            }
        })?;
        Ok(wire)
    }

    /// Asks it `command`. `answer` is called on the thread that reads it, which
    /// it must not hold.
    pub(super) fn ask(
        &self,
        command: &str,
        arguments: &Value,
        answer: impl FnOnce(Result<Value, String>) + Send + 'static,
    ) {
        let seq = self.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.waiting).insert(seq, Box::new(answer));
        let _ = self.out.send(json!({
            "seq": seq,
            "type": "request",
            "command": command,
            "arguments": arguments,
        }));
    }

    /// [`ask`](Self::ask)s it and waits for the answer, `most` at the most.
    pub(super) fn ask_now(
        &self,
        command: &str,
        arguments: &Value,
        most: Duration,
    ) -> Option<Value> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.ask(command, arguments, move |answer| {
            let _ = tx.send(answer);
        });
        rx.recv_timeout(most).ok()?.ok()
    }

    fn take(&self, mut message: Value) -> Option<Told> {
        match message["type"].as_str()? {
            "response" => {
                let answer = lock(&self.waiting).remove(&message["request_seq"].as_i64()?)?;
                answer(if message["success"] == true {
                    Ok(message["body"].take())
                } else {
                    Err(why_not(self.lang, &message))
                });
                None
            }
            "event" => {
                let name = message["event"].as_str()?.to_owned();
                Some(Told::Event(name, message["body"].take()))
            }
            // It asks for a terminal, which Iris has none of: it goes on
            // without one.
            "request" => {
                let _ = self.out.send(json!({
                    "seq": self.next.fetch_add(1, Ordering::Relaxed),
                    "type": "response",
                    "request_seq": message["seq"],
                    "command": message["command"],
                    "success": false,
                    "message": "not in Iris",
                }));
                None
            }
            _ => None,
        }
    }

    /// It ended: nobody gets an answer. Gives its last words.
    fn gone(&self) -> String {
        if let Some(mut child) = lock(&self.child).take() {
            let _ = child.wait();
        }
        let waiting = std::mem::take(&mut *lock(&self.waiting));
        for answer in waiting.into_values() {
            answer(Err(words::tr(self.lang, "the debugger ended").to_owned()));
        }
        lock(&self.said).make_contiguous().join("\n")
    }

    /// Has it end with the program it debugs, and ends it when it does not.
    pub(super) fn end(self: &Arc<Self>) {
        self.ask("disconnect", &json!({ "terminateDebuggee": true }), |_| {});
        let wire = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("debugger end".to_owned())
            .spawn(move || {
                let until = Instant::now() + TO_END;
                while Instant::now() < until && lock(&wire.child).is_some() {
                    std::thread::sleep(Duration::from_millis(20));
                }
                wire.kill();
            });
    }

    fn kill(&self) {
        if let Some(child) = lock(&self.child).as_mut() {
            crate::programs::end(child);
        }
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.kill();
    }
}

/// What a request that failed says of it.
fn why_not(lang: Language, message: &Value) -> String {
    let error = &message["body"]["error"];
    let format = error["format"].as_str().filter(|f| !f.is_empty());
    let mut said = format
        .or_else(|| message["message"].as_str())
        .unwrap_or_else(|| words::tr(lang, "it cannot be done"))
        .to_owned();
    // Its text has places for what is beside it.
    for (name, value) in error["variables"].as_object().into_iter().flatten() {
        let value = value.as_str().unwrap_or_default();
        said = said.replace(&format!("{{{name}}}"), value);
    }
    said
}

fn write(stdin: ChildStdin, messages: &Receiver<Value>) {
    let mut stdin = BufWriter::new(stdin);
    while let Ok(message) = messages.recv() {
        let body = message.to_string();
        let done = write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len());
        if done.and_then(|()| stdin.flush()).is_err() {
            return;
        }
    }
}

/// The next message, or `None` when there are no more.
pub(super) fn read(from: &mut impl BufRead) -> Option<Value> {
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if from.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            if let Some(length) = length.take().filter(|n| *n <= LARGEST) {
                let mut body = vec![0; length];
                from.read_exact(&mut body).ok()?;
                // One that is not JSON is not the end of the others.
                return Some(serde_json::from_slice(&body).unwrap_or_default());
            }
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().ok();
            }
        }
    }
}

/// Keeps the last lines of what it writes as its errors.
fn keep(stderr: impl Read, wire: &Weak<Wire>) {
    let mut stderr = BufReader::new(stderr);
    let mut line = Vec::new();
    while (&mut stderr)
        .take(4096)
        .read_until(b'\n', &mut line)
        .is_ok_and(|n| n > 0)
    {
        let Some(wire) = wire.upgrade() else {
            return;
        };
        let text = String::from_utf8_lossy(&line);
        let text = text.trim();
        if !text.is_empty() {
            let mut said = lock(&wire.said);
            if said.len() == KEPT_LINES {
                said.pop_front();
            }
            said.push_back(text.to_owned());
        }
        line.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_read_one_after_another() {
        let text = "Content-Length: 7\r\n\r\n{\"a\":1}content-length:2\r\nOther: x\r\n\r\n{}\
                    Content-Length: 3\r\n\r\nnot";
        let mut from = std::io::Cursor::new(text);
        assert_eq!(read(&mut from), Some(json!({ "a": 1 })));
        assert_eq!(read(&mut from), Some(json!({})));
        assert_eq!(read(&mut from), Some(Value::Null));
        assert_eq!(read(&mut from), None);
    }

    #[test]
    fn a_failure_says_why() {
        let error = json!({ "format": "no {what} here", "variables": { "what": "file" } });
        let message = json!({ "message": "short", "body": { "error": error } });
        assert_eq!(why_not(Language::En, &message), "no file here");
        assert_eq!(
            why_not(Language::En, &json!({ "message": "short" })),
            "short"
        );
    }
}
