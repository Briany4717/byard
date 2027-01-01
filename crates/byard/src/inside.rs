//! An app in a panel of another (RFC-0097): it has no window and no graphics
//! card. What it draws goes to the program around it, through its standard
//! input, and what happens over it comes from there.
//!
//! One thread more than the program's own does it, this one. It sleeps until
//! one side or the other has something.

use std::io::Write as _;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use byard_core::frame::RenderFrame;
use byard_core::platform::{CursorIcon, EventKind, InputPayload};
use byard_core::scene::talk::{ToGuest, ToHost, length};
use byard_core::scene::{VERSION, Writer};
use byard_core::{Clipboard, InputEvent, PlatformHost as _, SurfaceChange, SurfaceId};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::{RecvFlags, recv};

use crate::ByardError;
use crate::app::{App, Host};

/// How long a paste waits for what is on the clipboard.
const PATIENCE: Duration = Duration::from_millis(500);

/// How long the program has to end once nobody shows it.
const LAST_WORDS: Duration = Duration::from_secs(2);

/// How much later a frame that looks as the last one counts as drawn: with
/// nobody to draw it, one that moves would go round as fast as it can.
const BEAT: Duration = Duration::from_millis(8);

/// The project it was started with, when it is not its own.
pub(crate) fn project() -> Option<PathBuf> {
    std::env::args_os().nth(2).map(PathBuf::from)
}

fn failed(what: impl std::fmt::Display) -> ByardError {
    ByardError::Platform(format!("the program around it: {what}"))
}

/// The end that leads to the program around it, which the thread that draws and
/// the one that copies both write to.
#[derive(Clone)]
struct Way(Arc<Mutex<UnixStream>>);

impl Way {
    fn say(&self, bytes: &[u8]) -> std::io::Result<()> {
        let mut stream = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        stream.write_all(bytes)
    }

    fn tell(&self, said: &ToHost) -> std::io::Result<()> {
        let mut bytes = Vec::new();
        said.write(&mut bytes);
        self.say(&bytes)
    }
}

/// The clipboard of the program around it.
struct Lent {
    way: Way,
    pasted: Receiver<Option<String>>,
}

impl Clipboard for Lent {
    fn read_text(&mut self) -> Option<String> {
        // One that came too late is not for this paste.
        while self.pasted.try_recv().is_ok() {}
        self.way.tell(&ToHost::Paste).ok()?;
        self.pasted.recv_timeout(PATIENCE).ok()?
    }

    fn write_text(&mut self, text: &str) {
        // With nobody there, nobody pastes it.
        let _ = self.way.tell(&ToHost::Copy(String::from(text)));
    }
}

/// Runs `host` until the program around it lets go, or its window is closed.
pub(crate) fn serve(mut host: Host) -> Result<(), ByardError> {
    let stream = std::io::stdin().as_fd().try_clone_to_owned();
    let stream = UnixStream::from(stream.map_err(failed)?);
    let way = Way(Arc::new(Mutex::new(stream.try_clone().map_err(failed)?)));
    way.tell(&ToHost::Hello(VERSION)).map_err(failed)?;

    let (copied, pasted) = channel();
    host.lend_clipboard(Box::new(Lent {
        way: Way(Arc::clone(&way.0)),
        pasted,
    }));
    // Rung when there is a frame.
    let (bell, rung) = UnixStream::pair().map_err(failed)?;
    bell.set_nonblocking(true).map_err(failed)?;
    rung.set_nonblocking(true).map_err(failed)?;

    let mut guest = Inside {
        host,
        way,
        copied,
        stream,
        heard: Vec::new(),
        writer: Writer::new(),
        out: Vec::new(),
        surface: None,
        size: None,
        started: false,
        shown: true,
        may_send: true,
        drawn: None,
        state: None,
        title: String::new(),
    };
    let done = guest.attend(&bell, &rung);
    // One that hangs is not waited for.
    std::thread::spawn(|| {
        std::thread::sleep(LAST_WORDS);
        std::process::exit(1);
    });
    guest.host.on_exit();
    done
}

struct Inside {
    host: Host,
    way: Way,
    /// Where what is on the clipboard is waited for.
    copied: Sender<Option<String>>,
    stream: UnixStream,
    /// What came of a message that has not come whole.
    heard: Vec<u8>,
    writer: Writer,
    /// The last message with a drawing.
    out: Vec<u8>,
    /// The window that is shown: the first that the program opens, or the one
    /// it has without saying so.
    surface: Option<SurfaceId>,
    /// How large it is: logical pixels, and how many one of them has.
    size: Option<(f32, f32, f32)>,
    started: bool,
    shown: bool,
    /// Whether the last drawing was taken.
    may_send: bool,
    /// A frame that was not worth sending, and when it counts as drawn.
    drawn: Option<(Instant, u64)>,
    /// How the pointer looks, and where what is typed goes, as it was told.
    state: Option<ToHost>,
    title: String,
}

impl Inside {
    /// Goes on until nobody shows it or it closes its window.
    fn attend(&mut self, bell: &UnixStream, rung: &UnixStream) -> Result<(), ByardError> {
        loop {
            let wait = self.drawn.map(|(when, _)| {
                let left = when.saturating_duration_since(Instant::now());
                Timespec {
                    tv_sec: 0,
                    tv_nsec: i64::from(left.subsec_nanos()),
                }
            });
            let mut fds = [
                PollFd::new(&self.stream, PollFlags::IN),
                PollFd::new(rung, PollFlags::IN),
            ];
            match poll(&mut fds, wait.as_ref()) {
                Ok(_) | Err(Errno::INTR) => {}
                Err(e) => return Err(failed(e)),
            }
            let [spoken, drew] = fds.map(|fd| !fd.revents().is_empty());
            if drew {
                let mut rings = [0; 64];
                let _ = recv(rung, &mut rings, RecvFlags::DONTWAIT);
            }
            if spoken && !self.listen(bell)? {
                return Ok(());
            }
            if let Some((when, version)) = self.drawn
                && Instant::now() >= when
            {
                self.drawn = None;
                self.mark(version);
            }
            if !self.follow_windows() {
                return Ok(());
            }
            if self.send().is_err() {
                // It is gone, which is how it says that it is over.
                return Ok(());
            }
        }
    }

    /// Takes what the program around it says. `false` when it says no more.
    fn listen(&mut self, bell: &UnixStream) -> Result<bool, ByardError> {
        loop {
            let mut some = [0; 4096];
            match recv(&self.stream, &mut some, RecvFlags::DONTWAIT) {
                Ok((0, _)) | Err(Errno::CONNRESET) => return Ok(false),
                Ok((count, _)) => self.heard.extend_from_slice(&some[..count]),
                Err(Errno::AGAIN) => break,
                Err(Errno::INTR) => {}
                Err(e) => return Err(failed(e)),
            }
        }
        let heard = std::mem::take(&mut self.heard);
        let mut rest = heard.as_slice();
        while let Some((head, after)) = rest.split_first_chunk() {
            let length = length(*head).map_err(failed)?;
            let Some((message, after)) = after.split_at_checked(length) else {
                break;
            };
            rest = after;
            self.take(ToGuest::read(message).map_err(failed)?, bell)?;
        }
        self.heard.extend_from_slice(rest);
        Ok(true)
    }

    fn take(&mut self, said: ToGuest, bell: &UnixStream) -> Result<(), ByardError> {
        match said {
            ToGuest::Size(width, height, scale) => {
                self.size = Some((width, height, scale));
                if !self.started {
                    self.started = true;
                    self.start(bell)?;
                }
                self.resize();
            }
            ToGuest::Input(mut event) => {
                if let Some(surface) = self.surface {
                    event.surface = surface;
                    self.host.push_event(event);
                }
            }
            ToGuest::Shown(shown) => {
                self.shown = shown;
                if let Some(surface) = self.surface {
                    self.host.push_event(InputEvent {
                        surface,
                        kind: EventKind::SurfaceVisibility,
                        payload: Some(InputPayload::Bool(shown)),
                        ..InputEvent::default()
                    });
                }
                if !shown {
                    // What nobody looks at keeps its state and not its room.
                    self.out = Vec::new();
                    byard_core::telemetry::trim_os_heap();
                }
            }
            ToGuest::Look { dark, still } => {
                self.host.on_system_scheme(dark);
                self.host.on_reduced_motion(still);
            }
            ToGuest::Taken => self.may_send = true,
            ToGuest::Lost([view, key]) => self.host.lose_texture(view, key),
            ToGuest::Pasted(text) => {
                // A paste that gave up is not listening.
                let _ = self.copied.send(text);
            }
        }
        Ok(())
    }

    /// Starts the program, now that it is known how large it is.
    fn start(&mut self, bell: &UnixStream) -> Result<(), ByardError> {
        let bell = bell.try_clone().map_err(failed)?;
        let (width, height, _) = self.size.unwrap_or_default();
        let waker = Arc::new(move || {
            // One that is full is rung already.
            let _ = (&bell).write(&[1]);
        });
        self.host.start_inside(waker, (width, height))?;
        if !self.host.is_multi_surface() {
            self.surface = Some(SurfaceId::MAIN);
        }
        Ok(())
    }

    fn resize(&mut self) {
        if let (Some((width, height, scale)), Some(surface)) = (self.size, self.surface) {
            self.host.resize_inside(surface, (width, height), scale);
        }
    }

    /// Takes the windows the program opens and closes. `false` when the one
    /// that is shown is no more.
    fn follow_windows(&mut self) -> bool {
        for change in self.host.take_surface_changes() {
            match change {
                SurfaceChange::Create { id, spec } => {
                    if self.surface.is_none() && spec.popup.is_none() {
                        self.surface = Some(id);
                        self.name(&spec);
                        self.resize();
                    } else {
                        byard_core::tell!("in a panel only the first window is shown");
                    }
                }
                SurfaceChange::Configure { id, spec } if self.surface == Some(id) => {
                    self.name(&spec);
                }
                SurfaceChange::Destroy { id } if self.surface == Some(id) => return false,
                _ => {}
            }
        }
        true
    }

    fn name(&mut self, spec: &byard_core::SurfaceSpec) {
        if spec.title != self.title {
            self.title = String::from(spec.title.as_str());
            // Who is gone is noticed as a drawing is sent.
            let _ = self
                .way
                .tell(&ToHost::Title(String::from(spec.title.as_str())));
        }
    }

    fn mark(&self, version: u64) {
        if let Some(surface) = self.surface {
            self.host.mark_drawn(surface, version);
        }
    }

    /// Sends the last frame, when the one before was taken and this one is
    /// another.
    fn send(&mut self) -> std::io::Result<()> {
        if !self.may_send || !self.shown || self.drawn.is_some() {
            return Ok(());
        }
        let Some(frame) = self.surface.and_then(|id| self.host.undrawn(id)) else {
            return Ok(());
        };
        self.say_state(&frame)?;
        let drawing = self.writer.write(&frame);
        let same = ToHost::is_scene(&self.out, drawing);
        if !same {
            self.out.clear();
            ToHost::write_scene(drawing, &mut self.out);
        }
        for left in self.writer.take_missed() {
            eprintln!("byard: in a panel of another program, {left} is not shown");
        }
        self.host.icons_taken(&frame);
        if same && self.writer.is_only_a_drawing() {
            self.drawn = Some((Instant::now() + BEAT, frame.version()));
            return Ok(());
        }
        self.may_send = false;
        self.way.say(&self.out)?;
        self.mark(frame.version());
        Ok(())
    }

    fn say_state(&mut self, frame: &RenderFrame) -> std::io::Result<()> {
        let typing = frame.text_input().map(|state| (state.caret, state.secret));
        let cursor = frame.pointer_cursor();
        let state = ToHost::State { cursor, typing };
        let nothing = cursor == CursorIcon::Default && typing.is_none();
        if self.state.as_ref() == Some(&state) || nothing && self.state.is_none() {
            return Ok(());
        }
        self.way.tell(&state)?;
        self.state = Some(state);
        Ok(())
    }
}

impl App {
    /// The same app, for the project at `entry`: what an app has of its own, its
    /// controllers and its name, is not for another's.
    pub(crate) fn guest(mut self, entry: PathBuf) -> Self {
        let named = byard_project::manifest::Manifest::discover(Some(&entry));
        let name = named.map_or_else(|_| String::from("guest"), |manifest| manifest.name);
        self.entry = entry;
        self.provided = Vec::new();
        self.size = None;
        self.app_id(name.as_str()).title(name)
    }
}
