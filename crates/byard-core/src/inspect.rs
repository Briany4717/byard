//! What a running app records about its own frames for a tool that inspects
//! it (RFC-0077 §2, §3).
//!
//! The interpreter fills a [`FrameRecord`] in its paint walk when the frame it
//! paints asks for one ([`RenderFrame::inspect_wanted`]), and hands it to the
//! inspect server through an [`InspectChannel`]. Nothing here depends on the
//! compiler or on the server: the compiler writes these types, the server
//! reads them, and the engine only carries the flag and the channel.
//!
//! # What it costs
//!
//! While no tool watches, the channel's flag is off, the relay stamps `false`
//! on every frame with one relaxed load, and nothing is recorded or allocated.
//! While a tool watches, a frame that painted fills one record whose buffers
//! are reused: three records circulate between the logic thread and the
//! server, so a steady frame allocates nothing.
//!
//! [`RenderFrame::inspect_wanted`]: crate::frame::RenderFrame::inspect_wanted

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crossbeam_channel::{Receiver, Sender, TrySendError};

pub mod service;
pub mod state;
pub mod telemetry;

pub use service::{Answer, ElementDetail, Highlight, LayoutDetail, Request, StyleEntry, Tier};
pub use state::{
    Binding, BindingKind, CallEvent, CallPhase, InstanceState, LIST_PAGE, Page, PageRequest, Shown,
    TEXT_PAGE, VarWrite,
};
pub use telemetry::{
    FaultEvent, FrameInput, FrameTimes, PressureEvent, Reading, ReloadEvent, TelemetryMeter,
    TelemetryTap,
};

/// A name for an element that survives a reload and a `when` remount: a hash
/// of its structural path (RFC-0077 §2, "Keys").
///
/// Two elements of one frame can share a key only when the program draws the
/// same structural place twice; a reader that needs them apart tells them by
/// their order in the record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ElementKey(pub u64);

/// The file index a span carries when the program has no file table (a
/// program parsed from one string, as tests do).
pub const NO_FILE: u32 = u32::MAX;

/// Where something is written: an index into [`Dictionary::files`] and a byte
/// range of that file.
///
/// Bytes, not lines: a line and a column depend on an encoding, and a reader
/// that wants them computes them from the file it has (RFC-0077 §2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FileSpan {
    /// The index of the file in [`Dictionary::files`], or [`NO_FILE`].
    pub file: u32,
    /// The first byte, in the file's own offsets.
    pub start: u32,
    /// One past the last byte, in the file's own offsets.
    pub end: u32,
}

/// A range of [`FrameRecord::text`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TextRef {
    /// The first byte.
    pub start: u32,
    /// How many bytes. Zero for an element with no text.
    pub len: u32,
}

/// Which row of a `for` an element is the root of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct RecordedRow {
    /// Where the `for` is written.
    pub of: FileSpan,
    /// The row's position among the rows the `for` draws, from 0: the slot a
    /// row is lowered into, which a windowed list reuses as it scrolls.
    pub slot: u32,
}

/// The `parent` of an element at the root of the record.
pub const ROOT: u32 = u32::MAX;

/// One drawn element of a frame, in paint order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RecordedElement {
    /// Its structural name, which a reload does not change.
    pub key: ElementKey,
    /// Its identity for as long as its node lives. Changes on a reload.
    pub uid: u32,
    /// The `uid` of the element that encloses it, or [`ROOT`].
    pub parent: u32,
    /// The view instance it was written in: an index into
    /// [`Dictionary::instances`] plus one, `0` outside any user view.
    pub inst: u32,
    /// What it is (`Column`, `Text`, a native view's name): an index into
    /// [`Dictionary::names`].
    pub kind: u16,
    /// Where it is written.
    pub span: FileSpan,
    /// Where it was drawn, in logical pixels of the window: `[x, y, width,
    /// height]` after its ancestors' and its own transforms.
    pub rect: [f32; 4],
    /// The text it shows, for a `Text`; empty otherwise.
    pub text: TextRef,
    /// The `for` row it is the root of, if it is one.
    pub row: Option<RecordedRow>,
}

/// One user view instance (RFC-0007 §2, RFC-0077 §2 "View instances").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct RecordedInstance {
    /// The instance that called it, `0` for a call from the root view.
    pub parent: u32,
    /// The view's name: an index into [`Dictionary::names`].
    pub view: u16,
    /// Where the call is written.
    pub call: FileSpan,
}

/// Which side of a project a source file belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SourceOrigin {
    /// The project being run. Its spans can be edited.
    Project,
    /// A package it depends on, by name. Shown, never edited.
    Package(String),
}

/// One `.byd` file of the program.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SourceFile {
    /// Its display path, as the resolver names it (`src/parts.byd`).
    pub path: String,
    /// Whether it is the project's or a package's.
    pub origin: SourceOrigin,
}

/// What a record's indices refer to: the program's files, the names of its
/// element kinds and views, and its view instances.
///
/// It changes when the program is lowered again or a lowering meets a name or
/// an instance for the first time, which is not on a steady frame: a record
/// carries it as an `Arc`, and a frame that changes nothing shares the one the
/// frame before it had.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dictionary {
    /// Counts up every time the interpreter makes a new dictionary.
    pub generation: u64,
    /// The source files, by index.
    pub files: Vec<SourceFile>,
    /// Element kinds and view names, by index.
    pub names: Vec<String>,
    /// The view instances: instance `n` is at index `n - 1`.
    pub instances: Vec<RecordedInstance>,
}

impl Dictionary {
    /// The instance `inst` (`0` is none).
    #[must_use]
    pub fn instance(&self, inst: u32) -> Option<&RecordedInstance> {
        let index = usize::try_from(inst.checked_sub(1)?).ok()?;
        self.instances.get(index)
    }

    /// The name at `index`.
    #[must_use]
    pub fn name(&self, index: u16) -> Option<&str> {
        self.names.get(usize::from(index)).map(String::as_str)
    }
}

/// Every drawn element of one frame (RFC-0077 §3).
///
/// Its buffers are kept between frames: [`clear`](Self::clear) empties them
/// and keeps their capacity, so a record filled every frame allocates only
/// until it has reached the size of the largest screen.
#[derive(Clone, Debug, Default)]
pub struct FrameRecord {
    /// The interpreter's frame counter for the frame this was recorded in.
    pub frame: u64,
    /// The size of the window the frame was laid out for, `[width, height]`
    /// in logical pixels.
    pub viewport: [f32; 2],
    /// The drawn elements, in paint order: a parent before its children.
    pub elements: Vec<RecordedElement>,
    /// The text of every element, back to back.
    pub text: String,
    /// What the indices of the elements refer to. `None` only on a record
    /// that was never filled.
    pub dictionary: Option<Arc<Dictionary>>,
}

impl FrameRecord {
    /// Empties the record, keeping its buffers.
    pub fn clear(&mut self) {
        self.frame = 0;
        self.viewport = [0.0; 2];
        self.elements.clear();
        self.text.clear();
        self.dictionary = None;
    }

    /// The text of `element`.
    #[must_use]
    pub fn text_of(&self, element: &RecordedElement) -> &str {
        let start = element.text.start as usize;
        let end = start + element.text.len as usize;
        self.text.get(start..end).unwrap_or("")
    }

    /// How many bytes its buffers hold, for the budget tests.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.elements.capacity() * std::mem::size_of::<RecordedElement>() + self.text.capacity()
    }
}

/// A callback the channel calls from the thread that caused it.
pub type ChannelWaker = Arc<dyn Fn() + Send + Sync>;

/// How the logic thread, the render thread and the inspect server share the
/// records (RFC-0077 §3, "Handing it over").
///
/// - The server turns recording on and off ([`set_active`](Self::set_active)).
///   The relay reads that flag once per frame.
/// - The logic thread hands each filled record over
///   ([`publish`](Self::publish)) and takes back an empty one in the same
///   call, never waiting: the slot keeps only the latest record, and one the
///   server has not taken yet comes back as the empty one.
/// - The render thread says when a frame reached the screen
///   ([`note_presented`](Self::note_presented)), which is what paces the
///   server's messages to at most one per presented frame.
/// - The server takes the latest record ([`take`](Self::take)) and gives the
///   ones it is done with back ([`give_back`](Self::give_back)).
pub struct InspectChannel {
    active: AtomicBool,
    presented: AtomicU64,
    published: AtomicU64,
    filled_tx: Sender<FrameRecord>,
    filled_rx: Receiver<FrameRecord>,
    spare_tx: Sender<FrameRecord>,
    spare_rx: Receiver<FrameRecord>,
    /// Requests from the server, and whether any wait: the flag is what the
    /// logic thread reads every frame, one relaxed load.
    requests_tx: Sender<Request>,
    requests_rx: Receiver<Request>,
    requested: AtomicBool,
    /// Answers to the server.
    answers_tx: Sender<Answer>,
    answers_rx: Receiver<Answer>,
    /// Wakes the logic thread when recording turns on or off, or a request
    /// arrives.
    wake_logic: ChannelWaker,
    /// Wakes the server when a record or a presented frame arrives.
    wake_server: arc_swap::ArcSwapOption<ChannelWaker>,
    /// Whether a tool watches telemetry, and the trace a tool started.
    telemetry: TelemetryTap,
}

impl std::fmt::Debug for InspectChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InspectChannel")
            .field("active", &self.is_active())
            .field("presented", &self.presented())
            .field("published", &self.published())
            .finish_non_exhaustive()
    }
}

/// How many requests may wait for the logic thread. A client asks for a
/// few things at a time; one that floods is refused at the server.
const REQUESTS: usize = 256;

/// How many answers may wait for the server before the oldest is dropped.
const ANSWERS: usize = 4096;

/// How many records may wait to be reused. Three circulate in the steady
/// state (one being filled, one in the slot, one being read), so this only
/// bounds what a burst could leave behind.
const SPARE_RECORDS: usize = 4;

impl InspectChannel {
    /// A channel whose [`set_active`](Self::set_active) calls `wake_logic`
    /// when the flag changes, so the logic thread records (or stops) on its
    /// next frame rather than at the end of an idle park.
    #[must_use]
    pub fn new(wake_logic: ChannelWaker) -> Self {
        let (filled_tx, filled_rx) = crossbeam_channel::bounded(1);
        let (spare_tx, spare_rx) = crossbeam_channel::bounded(SPARE_RECORDS);
        // Bounded by who sends, since a bounded channel takes the memory of all
        // it may hold at once, and most programs are never looked at.
        let (requests_tx, requests_rx) = crossbeam_channel::unbounded();
        let (answers_tx, answers_rx) = crossbeam_channel::unbounded();
        Self {
            active: AtomicBool::new(false),
            presented: AtomicU64::new(0),
            published: AtomicU64::new(0),
            filled_tx,
            filled_rx,
            spare_tx,
            spare_rx,
            requests_tx,
            requests_rx,
            requested: AtomicBool::new(false),
            answers_tx,
            answers_rx,
            wake_logic,
            wake_server: arc_swap::ArcSwapOption::empty(),
            telemetry: TelemetryTap::default(),
        }
    }

    /// A channel with no logic thread to wake, for a headless run that drives
    /// the interpreter itself.
    #[must_use]
    pub fn detached() -> Self {
        Self::new(Arc::new(|| {}))
    }

    /// Whether frames should be recorded. One relaxed load.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    /// Turns recording on or off, and wakes the logic thread if that changed.
    pub fn set_active(&self, active: bool) {
        if self.active.swap(active, Ordering::Relaxed) != active {
            (self.wake_logic)();
        }
    }

    /// Installs what wakes the server, replacing any earlier one.
    pub fn set_server_waker(&self, waker: ChannelWaker) {
        self.wake_server.store(Some(Arc::new(waker)));
    }

    /// Removes the server's waker.
    pub fn clear_server_waker(&self) {
        self.wake_server.store(None);
    }

    fn wake_server(&self) {
        if let Some(waker) = self.wake_server.load().as_ref() {
            (waker)();
        }
    }

    /// Hands `record` to the server and returns an empty record to fill next.
    ///
    /// Never blocks. If the server has not taken the previous record, that
    /// one is taken back (the latest record wins) and returned emptied;
    /// otherwise a record the server gave back is returned, or a new one
    /// while there are not yet enough in circulation.
    pub fn publish(&self, record: FrameRecord) -> FrameRecord {
        // The logic thread is the only sender, so once a record it left
        // unread is taken back the slot has room.
        let unread = self.filled_rx.try_recv().ok();
        let leftover = match self.filled_tx.try_send(record) {
            Ok(()) => None,
            Err(TrySendError::Full(r) | TrySendError::Disconnected(r)) => Some(r),
        };
        if leftover.is_none() {
            self.published.fetch_add(1, Ordering::Relaxed);
            self.wake_server();
        }
        let mut next = leftover
            .or(unread)
            .or_else(|| self.spare_rx.try_recv().ok())
            .unwrap_or_default();
        next.clear();
        next
    }

    /// The latest record, if one arrived since the last call.
    #[must_use]
    pub fn take(&self) -> Option<FrameRecord> {
        self.filled_rx.try_recv().ok()
    }

    /// Gives a record the server is done with back for reuse.
    pub fn give_back(&self, mut record: FrameRecord) {
        record.clear();
        let _ = self.spare_tx.try_send(record);
    }

    /// How many records have been published.
    #[must_use]
    pub fn published(&self) -> u64 {
        self.published.load(Ordering::Relaxed)
    }

    /// Called by the render thread when a frame of the main surface reached
    /// the screen. Counts and wakes the server only while recording is on:
    /// otherwise it is the one relaxed load of [`is_active`](Self::is_active).
    pub fn note_presented(&self) {
        if self.is_active() {
            self.presented.fetch_add(1, Ordering::Release);
            self.wake_server();
        }
    }

    /// Hands `request` to the logic thread and wakes it. Returns `false` when
    /// too many requests already wait, and the request was not taken.
    pub fn request(&self, request: Request) -> bool {
        if self.requests_tx.len() >= REQUESTS || self.requests_tx.send(request).is_err() {
            return false;
        }
        self.requested.store(true, Ordering::Release);
        (self.wake_logic)();
        true
    }

    /// Whether a request waits: the one relaxed load the logic thread pays a
    /// frame for requests, before it takes them.
    #[must_use]
    pub fn has_requests(&self) -> bool {
        self.requested.load(Ordering::Relaxed)
    }

    /// Takes every request that waits, in the order they came, into `into`.
    pub fn take_requests(&self, into: &mut Vec<Request>) {
        self.requested.store(false, Ordering::Release);
        into.extend(self.requests_rx.try_iter());
    }

    /// Hands `answer` to the server and wakes it. When too many wait, the
    /// oldest is dropped to make room: a server that stopped reading loses
    /// what is stale, never the app's time.
    pub fn answer(&self, answer: Answer) {
        if self.answers_tx.len() >= ANSWERS {
            let _ = self.answers_rx.try_recv();
        }
        let _ = self.answers_tx.send(answer);
        self.wake_server();
    }

    /// The next answer that waits.
    #[must_use]
    pub fn take_answer(&self) -> Option<Answer> {
        self.answers_rx.try_recv().ok()
    }

    /// Whether a tool watches telemetry, and the trace a tool started
    /// (RFC-0077 §6).
    #[must_use]
    pub const fn telemetry(&self) -> &TelemetryTap {
        &self.telemetry
    }

    /// How many frames were presented while recording was on.
    #[must_use]
    pub fn presented(&self) -> u64 {
        self.presented.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn filled(frame: u64) -> FrameRecord {
        let mut r = FrameRecord {
            frame,
            ..FrameRecord::default()
        };
        r.elements.push(RecordedElement {
            key: ElementKey(frame),
            uid: 1,
            parent: ROOT,
            inst: 0,
            kind: 0,
            span: FileSpan::default(),
            rect: [0.0; 4],
            text: TextRef::default(),
            row: None,
        });
        r
    }

    #[test]
    fn turning_recording_on_or_off_wakes_the_logic_thread_once() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        let channel = InspectChannel::new(Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        }));
        channel.set_active(true);
        channel.set_active(true);
        channel.set_active(false);
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn the_latest_record_wins_and_the_unread_one_comes_back_empty() {
        let channel = InspectChannel::detached();
        let spare = channel.publish(filled(1));
        assert_eq!(spare.elements.len(), 0);
        let back = channel.publish(filled(2));
        assert_eq!(back.elements.len(), 0, "the unread record comes back empty");
        assert!(back.elements.capacity() > 0, "and keeps its buffer");
        assert_eq!(channel.take().map(|r| r.frame), Some(2));
        assert!(channel.take().is_none());
        assert_eq!(channel.published(), 2);
    }

    #[test]
    fn records_given_back_are_reused() {
        let channel = InspectChannel::detached();
        let _ = channel.publish(filled(1));
        let taken = channel.take().expect("a record");
        channel.give_back(taken);
        let next = channel.publish(filled(2));
        assert!(
            next.elements.capacity() > 0,
            "a given-back record is reused"
        );
    }

    #[test]
    fn presented_frames_are_counted_only_while_recording() {
        let channel = InspectChannel::detached();
        channel.note_presented();
        assert_eq!(channel.presented(), 0);
        channel.set_active(true);
        channel.note_presented();
        assert_eq!(channel.presented(), 1);
    }

    #[test]
    fn the_server_is_woken_by_a_record_and_by_a_present() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        let channel = InspectChannel::detached();
        channel.set_server_waker(Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        }));
        let _ = channel.publish(filled(1));
        channel.set_active(true);
        channel.note_presented();
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
        channel.clear_server_waker();
        let _ = channel.publish(filled(2));
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_request_wakes_the_logic_thread_and_an_answer_the_server() {
        let logic = Arc::new(AtomicUsize::new(0));
        let server = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&logic);
        let channel = InspectChannel::new(Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        }));
        let counter = Arc::clone(&server);
        channel.set_server_waker(Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        }));
        assert!(!channel.has_requests());
        assert!(channel.request(Request::Pick(true)));
        assert!(channel.request(Request::Watch(vec![4])));
        assert!(channel.has_requests());
        let mut taken = Vec::new();
        channel.take_requests(&mut taken);
        assert_eq!(taken, [Request::Pick(true), Request::Watch(vec![4])]);
        assert!(!channel.has_requests());
        assert_eq!(logic.load(Ordering::Relaxed), 2);
        channel.answer(Answer::PickEnded);
        assert_eq!(server.load(Ordering::Relaxed), 1);
        assert_eq!(channel.take_answer(), Some(Answer::PickEnded));
        assert_eq!(channel.take_answer(), None);
    }

    #[test]
    fn a_full_answer_queue_drops_its_oldest() {
        let channel = InspectChannel::detached();
        for i in 0..=ANSWERS {
            #[allow(clippy::cast_precision_loss)]
            channel.answer(Answer::Pointer {
                x: i as f32,
                y: 0.0,
                press: false,
            });
        }
        assert_eq!(
            channel.take_answer(),
            Some(Answer::Pointer {
                x: 1.0,
                y: 0.0,
                press: false
            })
        );
    }

    #[test]
    fn a_dictionary_names_its_instances_from_one() {
        let dict = Dictionary {
            names: vec!["Tile".to_string()],
            instances: vec![RecordedInstance {
                parent: 0,
                view: 0,
                call: FileSpan::default(),
            }],
            ..Dictionary::default()
        };
        assert!(dict.instance(0).is_none());
        assert_eq!(dict.instance(1).map(|i| i.view), Some(0));
        assert_eq!(dict.name(0), Some("Tile"));
    }
}
