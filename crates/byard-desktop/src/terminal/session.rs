//! What a program in a terminal shares with the view that shows it, and the
//! task that attends to it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Osc52, Term};
use alacritty_terminal::vte::ansi::Processor;
use byard_core::Wake;
use byard_core::task::Handle;
#[cfg(unix)]
use tokio::sync::mpsc;

use super::colors::Palette;
#[cfg(unix)]
use super::pty;
use super::{Allowed, Size};
use crate::ServiceError;

/// What a program in a terminal shares with the view that shows it.
pub(super) struct Session {
    pub screen: FairMutex<Term<Listener>>,
    told: Arc<Mutex<Told>>,
    /// Whether the screen changed since the view last looked.
    fresh: AtomicBool,
}

/// What the program told the terminal besides what to draw.
#[derive(Default)]
pub(super) struct Told {
    /// What it is answered, which goes back to it at once.
    replies: Vec<u8>,
    /// The title it gave its window.
    pub title: Option<String>,
    /// What it put on the clipboard.
    pub copied: Option<String>,
    pub rang: bool,
    /// How it ended.
    pub ended: Option<i64>,
    /// The colours it may ask for, and the size in pixels.
    pub palette: Palette,
    pub size: Size,
}

/// What hears of it, which is while the screen is locked.
pub(super) struct Listener(Arc<Mutex<Told>>);

fn locked(told: &Mutex<Told>) -> MutexGuard<'_, Told> {
    told.lock().unwrap_or_else(PoisonError::into_inner)
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let mut told = locked(&self.0);
        let told = &mut *told;
        match event {
            Event::PtyWrite(text) => told.replies.extend_from_slice(text.as_bytes()),
            Event::Title(title) => told.title = Some(title),
            Event::ResetTitle => told.title = Some(String::new()),
            Event::ClipboardStore(_, text) => told.copied = Some(text),
            Event::ColorRequest(index, answer) => {
                let answer = answer(told.palette.rgb(index));
                told.replies.extend_from_slice(answer.as_bytes());
            }
            Event::TextAreaSizeRequest(answer) => {
                let answer = answer(WindowSize::from(told.size));
                told.replies.extend_from_slice(answer.as_bytes());
            }
            Event::Bell => told.rang = true,
            // What a program may not have: what somebody copied elsewhere.
            _ => {}
        }
    }
}

/// What a view has the task do.
#[cfg(unix)]
pub(super) enum Order {
    Type(Vec<u8>),
    Size(Size),
}

/// A program that runs, for the view. It ends when this is dropped.
pub(super) struct Live {
    pub session: Arc<Session>,
    #[cfg(unix)]
    orders: mpsc::UnboundedSender<Order>,
}

/// A program, as an element says it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Program {
    /// Its words, or none for the person's shell.
    pub command: Vec<String>,
    /// Where it starts, or nothing for the person's own directory.
    pub cwd: String,
}

/// What to run, and how the screen is as it begins.
#[cfg_attr(not(unix), derive(Clone, Copy))]
pub(super) struct Begin {
    #[cfg(unix)]
    pub program: Arc<Program>,
    pub scrollback: usize,
    pub size: Size,
    pub palette: Palette,
}

impl Live {
    /// Starts what `begin` says on the pool. What goes wrong is written on the
    /// screen, as a shell would.
    pub fn start(begin: Begin, allowed: &Arc<Allowed>, pool: &Handle, wake: Wake) -> Self {
        let told = Arc::new(Mutex::new(Told {
            palette: begin.palette,
            size: begin.size,
            ..Told::default()
        }));
        let config = Config {
            scrolling_history: begin.scrollback,
            osc52: Osc52::OnlyCopy,
            ..Config::default()
        };
        let listener = Listener(Arc::clone(&told));
        let session = Arc::new(Session {
            screen: FairMutex::new(Term::new(config, &begin.size, listener)),
            told,
            fresh: AtomicBool::new(true),
        });
        let attended = Attended {
            session: Arc::clone(&session),
            wake,
        };
        #[cfg(unix)]
        {
            let (orders, listen) = mpsc::unbounded_channel();
            pool.spawn(attended.attend(begin, Arc::clone(allowed), listen));
            Self { session, orders }
        }
        #[cfg(not(unix))]
        {
            let _ = (allowed, pool);
            attended.fail(&ServiceError::Unsupported {
                what: String::from("a `TerminalView` runs its program on Linux and macOS"),
            });
            Self { session }
        }
    }

    /// Types `bytes` to the program.
    pub fn write(&self, bytes: Vec<u8>) {
        // One that ended reads nothing.
        #[cfg(unix)]
        let _ = self.orders.send(Order::Type(bytes));
        #[cfg(not(unix))]
        let _ = (self, bytes);
    }

    /// Gives the program another `size`.
    pub fn resize(&self, size: Size) {
        self.session.screen.lock().resize(size);
        self.session.told().size = size;
        #[cfg(unix)]
        let _ = self.orders.send(Order::Size(size));
    }
}

#[cfg(unix)]
impl Told {
    /// Takes what the program is answered.
    pub fn answers(&mut self) -> std::vec::Drain<'_, u8> {
        self.replies.drain(..)
    }
}

impl Session {
    pub fn told(&self) -> MutexGuard<'_, Told> {
        locked(&self.told)
    }

    /// The text on the screen, for who has it read.
    pub fn text(&self) -> String {
        use alacritty_terminal::grid::Dimensions as _;
        use alacritty_terminal::index::Point;

        let term = self.screen.lock();
        let first = Point::new(Line(0), Column(0));
        let last = Point::new(term.bottommost_line(), term.last_column());
        term.bounds_to_string(first, last)
    }

    /// Whether the screen changed since this was last asked.
    pub fn take_fresh(&self) -> bool {
        self.fresh.swap(false, Ordering::Acquire)
    }
}

/// The half of a session that is a task.
pub(super) struct Attended {
    pub session: Arc<Session>,
    wake: Wake,
}

impl Attended {
    #[cfg(unix)]
    async fn attend(
        self,
        begin: Begin,
        allowed: Arc<Allowed>,
        mut orders: mpsc::UnboundedReceiver<Order>,
    ) {
        match pty::run(&begin, &allowed) {
            Ok(running) => {
                let mut parser = Processor::new();
                let ended = running.follow(&self, &mut parser, &mut orders).await;
                self.session.told().ended = ended;
                self.tell();
            }
            Err(error) => self.fail(&error),
        }
    }

    fn fail(&self, error: &ServiceError) {
        let code = if matches!(error, ServiceError::Denied { .. }) {
            126
        } else {
            127
        };
        let mut parser: Processor = Processor::new();
        parser.advance(
            &mut *self.session.screen.lock(),
            format!("\x1b[31m{error}\x1b[0m").as_bytes(),
        );
        self.session.told().ended = Some(code);
        self.tell();
    }

    /// Has the view look.
    pub fn tell(&self) {
        self.session.fresh.store(true, Ordering::Release);
        self.wake.view();
    }
}

#[cfg(all(test, not(unix)))]
#[tokio::test]
async fn unsupported_terminal_reports_exit_without_a_child() {
    use byard_core::relay::{WakeHub, WakeSlot};

    let hub = Arc::new(WakeHub::standalone());
    let slot = Arc::new(WakeSlot::new());
    let begin = Begin {
        size: Size {
            columns: 120,
            lines: 8,
            cell: (8.0, 16.0),
        },
        scrollback: 0,
        palette: Palette::default(),
    };
    let live = Live::start(
        begin,
        &Arc::new(Allowed {}),
        &Handle::current(),
        hub.wake_for(&slot),
    );
    assert_eq!(live.session.told().ended, Some(127));
    assert!(live.session.text().contains("TerminalView"));
}
