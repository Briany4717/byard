//! The app's window on an X11 display, driven through XTEST.

use std::time::{Duration, Instant};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xproto::{
    AtomEnum, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ConfigureWindowAux, ConnectionExt as _,
    InputFocus, KEY_PRESS_EVENT, KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT, MapState, StackMode,
    Window as XWindow,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

use crate::{Error, START};

/// How long the app is given to take each input event before the next, so
/// a press and its release land on two frames as a person's would.
const BETWEEN: Duration = Duration::from_millis(30);

/// A top-level window of a process, on the display `DISPLAY` names.
pub struct Window {
    conn: RustConnection,
    root: XWindow,
    id: XWindow,
}

fn display<E: std::fmt::Display>(e: E) -> Error {
    Error::Display(e.to_string())
}

impl Window {
    /// The viewable window of the process `pid`, once there is one.
    ///
    /// # Errors
    ///
    /// When the display cannot be opened or lacks XTEST, or no window of
    /// `pid` is viewable within [`START`].
    pub fn of_process(pid: u32) -> Result<Self, Error> {
        let (conn, screen) = x11rb::connect(None).map_err(display)?;
        if conn
            .extension_information(x11rb::protocol::xtest::X11_EXTENSION_NAME)
            .map_err(display)?
            .is_none()
        {
            return Err(Error::Display("the display has no XTEST extension".into()));
        }
        let root = conn
            .setup()
            .roots
            .get(screen)
            .map(|s| s.root)
            .ok_or_else(|| Error::Display(format!("no screen {screen}")))?;
        let pid_atom = conn
            .intern_atom(false, b"_NET_WM_PID")
            .map_err(display)?
            .reply()
            .map_err(display)?
            .atom;
        let start = Instant::now();
        loop {
            if let Some(window) = find(&conn, root, pid_atom, pid)? {
                return Ok(Self {
                    conn,
                    root,
                    id: window,
                });
            }
            if start.elapsed() > START {
                return Err(Error::TimedOut("the app's window"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Where the window's top left corner is on the screen.
    fn origin(&self) -> Result<(i16, i16), Error> {
        let at = self
            .conn
            .translate_coordinates(self.id, self.root, 0, 0)
            .map_err(display)?
            .reply()
            .map_err(display)?;
        Ok((at.dst_x, at.dst_y))
    }

    /// Sends one fake input event and waits [`BETWEEN`].
    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<(), Error> {
        self.conn
            .xtest_fake_input(kind, detail, 0, self.root, x, y, 0)
            .map_err(display)?;
        // A round trip, so the server has taken the event before the wait.
        self.conn
            .get_input_focus()
            .map_err(display)?
            .reply()
            .map_err(display)?;
        std::thread::sleep(BETWEEN);
        Ok(())
    }

    /// Puts the window above every other, so a press lands on it even when
    /// another test's window shares the screen.
    fn raise(&self) -> Result<(), Error> {
        self.conn
            .configure_window(
                self.id,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            )
            .map_err(display)?;
        Ok(())
    }

    /// Raises the window, moves the pointer to `(x, y)`, in the window's
    /// pixels, and presses and releases the left button there.
    ///
    /// # Errors
    ///
    /// When the display connection fails.
    pub fn press(&self, x: f32, y: f32) -> Result<(), Error> {
        self.raise()?;
        let (ox, oy) = self.origin()?;
        let at = |origin: i16, v: f32| {
            // A window's pixels fit in an i16, as X11's coordinates do.
            #[allow(
                clippy::cast_possible_truncation,
                reason = "X11 coordinates are 16-bit, and a point in a window is one"
            )]
            let v = v.round() as i16;
            origin.saturating_add(v)
        };
        let (x, y) = (at(ox, x), at(oy, y));
        self.fake(MOTION_NOTIFY_EVENT, 0, x, y)?;
        self.fake(BUTTON_PRESS_EVENT, 1, x, y)?;
        self.fake(BUTTON_RELEASE_EVENT, 1, x, y)
    }

    /// Gives the window the keyboard and types `text`, a key at a time.
    /// Only characters typed without a modifier on the display's keyboard
    /// map: lower-case letters, digits, space and most punctuation of a US
    /// layout.
    ///
    /// # Errors
    ///
    /// When a character has no such key, or the display connection fails.
    pub fn type_text(&self, text: &str) -> Result<(), Error> {
        let keys = self.keycodes(text)?;
        self.focus()?;
        for key in keys {
            self.fake(KEY_PRESS_EVENT, key, 0, 0)?;
            self.fake(KEY_RELEASE_EVENT, key, 0, 0)?;
        }
        Ok(())
    }

    /// Gives the window the keyboard, if it does not have it. The first key
    /// follows at once, as a person's can: the app must not type it twice.
    fn focus(&self) -> Result<(), Error> {
        let focused = self
            .conn
            .get_input_focus()
            .map_err(display)?
            .reply()
            .map_err(display)?
            .focus;
        if focused != self.id {
            self.raise()?;
            self.conn
                .set_input_focus(InputFocus::POINTER_ROOT, self.id, x11rb::CURRENT_TIME)
                .map_err(display)?;
            self.conn.flush().map_err(display)?;
        }
        Ok(())
    }

    /// The key that types each character of `text` with no modifier.
    fn keycodes(&self, text: &str) -> Result<Vec<u8>, Error> {
        let setup = self.conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let map = self
            .conn
            .get_keyboard_mapping(min, max - min + 1)
            .map_err(display)?
            .reply()
            .map_err(display)?;
        let per = usize::from(map.keysyms_per_keycode);
        text.chars()
            .map(|c| {
                // A printable Latin-1 character is its own keysym.
                let sym = u32::from(c);
                map.keysyms
                    .chunks(per.max(1))
                    .position(|syms| syms.first() == Some(&sym))
                    .and_then(|at| u8::try_from(at).ok())
                    .and_then(|at| min.checked_add(at))
                    .ok_or(Error::NoKey(c))
            })
            .collect()
    }
}

/// The first viewable child of `root` whose `_NET_WM_PID` is `pid`.
fn find(
    conn: &RustConnection,
    root: XWindow,
    pid_atom: u32,
    pid: u32,
) -> Result<Option<XWindow>, Error> {
    let tree = conn
        .query_tree(root)
        .map_err(display)?
        .reply()
        .map_err(display)?;
    for window in tree.children {
        let owner = conn
            .get_property(false, window, pid_atom, AtomEnum::CARDINAL, 0, 1)
            .map_err(display)?
            .reply()
            .map_err(display)?;
        if owner.value32().and_then(|mut v| v.next()) != Some(pid) {
            continue;
        }
        let attributes = conn
            .get_window_attributes(window)
            .map_err(display)?
            .reply()
            .map_err(display)?;
        if attributes.map_state == MapState::VIEWABLE {
            return Ok(Some(window));
        }
    }
    Ok(None)
}
