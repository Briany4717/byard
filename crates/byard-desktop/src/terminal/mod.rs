//! `TerminalView`: a view that runs a program in a terminal and draws its screen,
//! as `vim` or `htop` need (RFC-0095).

use std::sync::Arc;

use alacritty_terminal::event::WindowSize;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::Side;
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::TermMode;
use byard_core::access::{AccessRole, AccessValue, NativeAccessible};
use byard_core::bridge::HostValue;
use byard_core::platform::{CursorIcon, EventKind, InputPayload, KeyModifiers, PointerButton};
use byard_core::render::{
    AttachCtx, ClipShape, Event, EventCtx, Handled, Layout, NativeView, RenderCtx, monospace_family,
};
use byard_core::task::Handle;
use byard_core::{SharedClipboard, Wake};
use byard_project::desktop::DesktopConfig;
use byard_project::extension::Setup;

#[cfg(unix)]
use crate::processes::allow::Programs;

mod colors;
mod keys;
#[cfg(unix)]
mod pty;
mod screen;
mod session;
mod shapes;
#[cfg(all(test, unix))]
mod tests;

use colors::Palette;
use keys::Pointer;
use screen::{Face, Picture};
use session::{Begin, Live, Program};

/// What a terminal may run, which the app's views find as they mount.
pub(crate) struct Allowed {
    #[cfg(unix)]
    programs: Programs,
    /// Where a directory that says no place of its own is taken from.
    #[cfg(unix)]
    project: std::path::PathBuf,
}

/// Has the app of `setup` run its terminals, and no more programs in them than
/// its manifest lets `Processes` start.
pub(crate) fn bring(config: &DesktopConfig, setup: &mut Setup<'_>) {
    byard_core::render::registry::register::<TerminalView>();
    #[cfg(not(unix))]
    let _ = config;
    setup.share(Arc::new(Allowed {
        #[cfg(unix)]
        programs: Programs::new(&config.programs, setup.project),
        #[cfg(unix)]
        project: setup.project.into(),
    }));
}

/// The size of a screen, in cells and in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Size {
    columns: u16,
    lines: u16,
    cell: (f32, f32),
}

impl Size {
    /// As many cells of `cell` as there is room for. Two columns is the least a
    /// wide letter needs.
    fn of(layout: Layout, cell: (f32, f32)) -> Self {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let count = |room: f32, one: f32, least: u16| ((room / one) as u16).max(least);
        Self {
            columns: count(layout.width(), cell.0, 2),
            lines: count(layout.height(), cell.1, 1),
            cell,
        }
    }

    #[cfg(unix)]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn width(self) -> u16 {
        (f32::from(self.columns) * self.cell.0) as u16
    }

    #[cfg(unix)]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn height(self) -> u16 {
        (f32::from(self.lines) * self.cell.1) as u16
    }

    /// The cell at `local`, from the corner of the view, and on which side of
    /// it that is.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn cell_at(self, local: (f32, f32)) -> ((usize, usize), Side) {
        let across = (local.0 / self.cell.0).max(0.0);
        let down = (local.1 / self.cell.1).max(0.0);
        let side = if across.fract() < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        let column = (across as usize).min(usize::from(self.columns) - 1);
        let line = (down as usize).min(usize::from(self.lines) - 1);
        ((column, line), side)
    }
}

impl From<Size> for WindowSize {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn from(size: Size) -> Self {
        Self {
            num_lines: size.lines,
            num_cols: size.columns,
            cell_width: size.cell.0 as u16,
            cell_height: size.cell.1 as u16,
        }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        self.lines.into()
    }

    fn columns(&self) -> usize {
        self.columns.into()
    }
}

/// A program in a terminal, as large as its box.
///
/// ```byld
/// TerminalView #[grow: 1, command: ["vim", path], exited(code) => open = false]
/// ```
///
/// It runs what `[desktop.processes] allow` lets, for as long as the element is
/// there, and the person's shell when `command` is left out.
#[byard_macro::native_view(name = "TerminalView")]
#[allow(clippy::struct_excessive_bools)]
pub struct TerminalView {
    /// The program and its words.
    #[prop]
    command: Vec<String>,
    /// The directory it starts in: without it, the person's own.
    #[prop]
    cwd: String,
    /// How tall its letters are.
    #[prop]
    size: f32,
    /// The family they are of, one whose letters are all as wide: without it,
    /// the one the system writes code in.
    #[prop]
    font: String,
    /// How many lines that went by can be gone back to.
    #[prop]
    scrollback: usize,
    /// The colour of text that has none of its own.
    #[prop]
    color: u32,
    /// The colour behind it. What is behind the element shows through without
    /// it.
    #[prop]
    background: u32,
    /// The colour of the cursor.
    #[prop]
    cursor: u32,
    /// The colour over what is selected.
    #[prop]
    selection: u32,
    #[prop]
    black: u32,
    #[prop]
    red: u32,
    #[prop]
    green: u32,
    #[prop]
    yellow: u32,
    #[prop]
    blue: u32,
    #[prop]
    magenta: u32,
    #[prop]
    cyan: u32,
    #[prop]
    white: u32,
    #[prop]
    bright_black: u32,
    #[prop]
    bright_red: u32,
    #[prop]
    bright_green: u32,
    #[prop]
    bright_yellow: u32,
    #[prop]
    bright_blue: u32,
    #[prop]
    bright_magenta: u32,
    #[prop]
    bright_cyan: u32,
    #[prop]
    bright_white: u32,
    /// Whether it takes the keyboard.
    #[prop]
    focusable: bool,
    /// The program said what the title of its window is.
    #[event]
    #[expect(dead_code, reason = "declares the event for the catalog")]
    title: (),
    /// The program ended, with this exit code: 127 for one that is not there
    /// and 126 for one that is not allowed, as a shell has them.
    #[event]
    #[expect(dead_code, reason = "declares the event for the catalog")]
    exited: (),
    /// The program rang the bell.
    #[event]
    #[expect(dead_code, reason = "declares the event for the catalog")]
    bell: (),

    allowed: Option<Arc<Allowed>>,
    pool: Option<Handle>,
    wake: Option<Wake>,
    clipboard: SharedClipboard,
    live: Option<Live>,
    /// What `live` was started with.
    running: Arc<Program>,
    face: Option<Face>,
    /// What `face` was made for.
    wanted: (String, u32),
    shown: Size,
    palette: Palette,
    picture: Picture,
    focused: bool,
    /// Whether the whole screen has to be looked at again.
    stale: bool,
    /// The button that is held over it, and whether the press was the
    /// program's.
    held: Option<(PointerButton, bool)>,
    /// What is left of a wheel that has not moved a whole line.
    wheel: f32,
    /// What an input method is writing.
    composing: String,
}

impl Default for TerminalView {
    fn default() -> Self {
        let palette = Palette::default();
        let [
            black,
            red,
            green,
            yellow,
            blue,
            magenta,
            cyan,
            white,
            bright_black,
            bright_red,
            bright_green,
            bright_yellow,
            bright_blue,
            bright_magenta,
            bright_cyan,
            bright_white,
        ] = palette.named;
        Self {
            command: Vec::new(),
            cwd: String::new(),
            size: 14.0,
            font: String::new(),
            scrollback: 1000,
            color: palette.text,
            background: palette.background,
            cursor: palette.cursor,
            selection: 0x50_8a_b4_f8,
            black,
            red,
            green,
            yellow,
            blue,
            magenta,
            cyan,
            white,
            bright_black,
            bright_red,
            bright_green,
            bright_yellow,
            bright_blue,
            bright_magenta,
            bright_cyan,
            bright_white,
            focusable: true,
            title: (),
            exited: (),
            bell: (),
            allowed: None,
            pool: None,
            wake: None,
            clipboard: SharedClipboard::default(),
            live: None,
            running: Arc::default(),
            face: None,
            wanted: (String::new(), 0),
            shown: Size::default(),
            palette,
            picture: Picture::default(),
            focused: false,
            stale: true,
            held: None,
            wheel: 0.0,
            composing: String::new(),
        }
    }
}

#[byard_macro::commands]
impl NativeView for TerminalView {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        self.allowed = cx.shared::<Allowed>();
        if let Some(pool) = cx.pool() {
            self.pool = Some(Handle::clone(pool));
        }
        self.wake = Some(cx.wake());
        self.clipboard = cx.clipboard();
    }

    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        if self.face.is_none() || self.wanted.1 != self.size.to_bits() || self.wanted.0 != self.font
        {
            self.measure(cx);
        }
        let Some(cell) = self.face.as_ref().map(|face| face.cell) else {
            return;
        };
        self.recolor();
        self.run(Size::of(layout, cell));
        self.news(cx);
        if let (Some(live), Some(face)) = (&self.live, &mut self.face) {
            let focused = cx.focused();
            let turned = focused != self.focused;
            self.focused = focused;
            if live.session.take_fresh() || turned || self.stale {
                let mut term = live.session.screen.lock();
                let all = (self.stale || turned, focused);
                let told = turned && term.mode().contains(TermMode::FOCUS_IN_OUT);
                let (palette, over) = (&self.palette, self.selection);
                self.picture.look(&mut term, face, palette, over, all, cx);
                drop(term);
                self.stale = false;
                if told {
                    let says: &[u8] = if focused { b"\x1b[I" } else { b"\x1b[O" };
                    live.write(says.to_vec());
                }
            }
        }
        // One that has less room than its least size is cut at its box.
        cx.clip(ClipShape::Rect(layout.rect), |cx| self.draw(layout, cx));
    }

    fn on_event(&mut self, event: &Event, _: Layout, cx: &mut EventCtx) -> Handled {
        match event.kind {
            EventKind::KeyDown => self.on_key(event),
            EventKind::KeyUp if event.modifiers.meta => Handled::No,
            // A scroll comes as a wheel too.
            EventKind::KeyUp | EventKind::Scroll => Handled::Yes,
            EventKind::TextInput => {
                // A chord wrote what it means already.
                let alt = event.modifiers.alt && !byard_core::keyboard::is_mac();
                if !event.modifiers.makes_chord()
                    && !alt
                    && let Some(InputPayload::Key(text)) = &event.payload
                {
                    self.type_in(text.as_bytes().to_vec());
                }
                Handled::Yes
            }
            EventKind::Composition => {
                if let Some(InputPayload::Preedit { text, .. }) = &event.payload {
                    self.composing = String::from(text.as_str());
                }
                Handled::Yes
            }
            EventKind::CompositionCommit => {
                self.composing.clear();
                if let Some(InputPayload::Key(text)) = &event.payload {
                    self.type_in(text.as_bytes().to_vec());
                }
                Handled::Yes
            }
            EventKind::CompositionEnd => {
                self.composing.clear();
                Handled::Yes
            }
            EventKind::PointerDown
            | EventKind::PointerUp
            | EventKind::PointerMove
            | EventKind::Wheel => self.on_pointer(event, cx),
            _ => Handled::No,
        }
    }

    fn accessibility(&self, _: Layout) -> Option<NativeAccessible> {
        let text = self.live.as_ref().map(|live| live.session.text());
        let screen = NativeAccessible::new(AccessRole::TextInput);
        Some(screen.with_value(AccessValue::Text(text.unwrap_or_default())))
    }

    /// Types `text` to the program, as if it were written on the keyboard.
    #[command]
    fn send(&mut self, text: String) {
        self.type_in(text.into_bytes());
    }

    /// Puts what is selected on the clipboard, and says whether there was any.
    #[command]
    fn copy(&mut self) -> bool {
        let live = self.live.as_ref();
        let text = live.and_then(|live| live.session.screen.lock().selection_to_string());
        let Some(text) = text.filter(|text| !text.is_empty()) else {
            return false;
        };
        self.clipboard.borrow_mut().write_text(&text);
        true
    }

    /// Types what is on the clipboard.
    #[command]
    fn paste(&mut self) {
        let text = self.clipboard.borrow_mut().read_text();
        if let (Some(text), Some(live)) = (text, &self.live) {
            let mode = *live.session.screen.lock().mode();
            self.type_in(keys::paste(&text, mode));
        }
    }

    /// Runs the program again from the beginning.
    #[command]
    fn restart(&mut self) {
        self.live = None;
        if let Some(wake) = &self.wake {
            wake.view();
        }
    }
}

impl TerminalView {
    fn draw(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let Some(face) = &self.face else {
            return;
        };
        let [x, y, ..] = layout.rect;
        let corner = [x.round(), y.round()];
        self.picture.draw(corner, face, &self.palette, cx);
        if self.focused
            && let Some(caret) = self.picture.caret(face)
        {
            cx.set_ime_area(caret);
            if !self.composing.is_empty() {
                let at = [corner[0] + caret[0], corner[1] + caret[1]];
                Picture::compose(&self.composing, at, face, &self.palette, cx);
            }
        }
    }

    /// Finds the letters again, and how large a cell is.
    fn measure(&mut self, cx: &RenderCtx<'_>) {
        let family = if self.font.is_empty() {
            monospace_family()
        } else {
            Some(Arc::from(self.font.as_str()))
        };
        // Smaller than this nobody reads, and a cell of nothing divides by it.
        let size = self.size.clamp(4.0, 200.0);
        self.face = Some(Face::new(family, size, cx));
        self.wanted = (String::from(self.font.as_str()), self.size.to_bits());
        self.stale = true;
    }

    /// Takes the colours the element says.
    fn recolor(&mut self) {
        let palette = Palette {
            named: [
                self.black,
                self.red,
                self.green,
                self.yellow,
                self.blue,
                self.magenta,
                self.cyan,
                self.white,
                self.bright_black,
                self.bright_red,
                self.bright_green,
                self.bright_yellow,
                self.bright_blue,
                self.bright_magenta,
                self.bright_cyan,
                self.bright_white,
            ],
            text: self.color,
            background: self.background,
            cursor: self.cursor,
        };
        if palette != self.palette {
            self.palette = palette;
            self.stale = true;
            if let Some(live) = &self.live {
                live.session.told().palette = palette;
            }
        }
    }

    /// Has the program the element says run, on a screen of `size`.
    fn run(&mut self, size: Size) {
        let same = self.running.command == self.command && self.running.cwd == self.cwd;
        if let Some(live) = self.live.as_ref().filter(|_| same) {
            if size != self.shown {
                live.resize(size);
                self.shown = size;
                self.stale = true;
            }
            return;
        }
        self.live = None;
        let (Some(allowed), Some(pool), Some(wake)) = (&self.allowed, &self.pool, &self.wake)
        else {
            return;
        };
        self.running = Arc::new(Program {
            command: self
                .command
                .iter()
                .map(|w| String::from(w.as_str()))
                .collect(),
            cwd: String::from(self.cwd.as_str()),
        });
        let begin = Begin {
            #[cfg(unix)]
            program: Arc::clone(&self.running),
            scrollback: self.scrollback,
            size,
            palette: self.palette,
        };
        self.live = Some(Live::start(begin, allowed, pool, Wake::clone(wake)));
        self.shown = size;
        self.stale = true;
    }

    /// Passes on what the program told.
    fn news(&mut self, cx: &mut RenderCtx<'_>) {
        let Some(live) = &self.live else {
            return;
        };
        let (title, copied, rang, ended) = {
            let mut told = live.session.told();
            let rang = std::mem::take(&mut told.rang);
            (
                told.title.take(),
                told.copied.take(),
                rang,
                told.ended.take(),
            )
        };
        if let Some(title) = title {
            cx.raise("title", HostValue::Str(title));
        }
        // A program puts text on the clipboard of who is using it, and not of
        // who is somewhere else.
        if let Some(text) = copied.filter(|_| self.focused) {
            self.clipboard.borrow_mut().write_text(&text);
        }
        if rang {
            cx.raise("bell", HostValue::Unit);
        }
        if let Some(code) = ended {
            cx.raise("exited", HostValue::Int(code));
        }
    }

    /// Types `bytes`, with the last of the screen in sight again.
    fn type_in(&mut self, bytes: Vec<u8>) {
        let Some(live) = &self.live else {
            return;
        };
        {
            let mut term = live.session.screen.lock();
            term.selection = None;
            term.scroll_display(Scroll::Bottom);
        }
        self.stale = true;
        live.write(bytes);
    }

    fn on_key(&mut self, event: &Event) -> Handled {
        let Some(InputPayload::Key(name)) = &event.payload else {
            return Handled::No;
        };
        let with = event.modifiers;
        let mac = byard_core::keyboard::is_mac();
        let clip = if mac {
            with.meta
        } else {
            with.ctrl && with.shift && !with.alt
        };
        match name.as_str() {
            "c" | "C" if clip => {
                self.copy();
                return Handled::Yes;
            }
            "v" | "V" if clip => {
                self.paste();
                return Handled::Yes;
            }
            "Insert" if with.shift => {
                self.paste();
                return Handled::Yes;
            }
            _ => {}
        }
        // The desktop's own keys.
        if with.meta {
            return Handled::No;
        }
        let Some(live) = &self.live else {
            return Handled::No;
        };
        let mode = *live.session.screen.lock().mode();
        let only_shift = with.shift && !with.ctrl && !with.alt;
        if only_shift && !mode.contains(TermMode::ALT_SCREEN) {
            let scroll = match name.as_str() {
                "PageUp" => Some(Scroll::PageUp),
                "PageDown" => Some(Scroll::PageDown),
                "Home" => Some(Scroll::Top),
                "End" => Some(Scroll::Bottom),
                _ => None,
            };
            if let Some(scroll) = scroll {
                self.scroll(scroll);
                return Handled::Yes;
            }
        }
        if let Some(bytes) = keys::key(name, with, mode) {
            self.type_in(bytes);
        }
        // A letter comes again as the text it types, and is nobody else's.
        Handled::Yes
    }

    fn scroll(&mut self, scroll: Scroll) {
        if let Some(live) = &self.live {
            live.session.screen.lock().scroll_display(scroll);
            self.stale = true;
        }
    }

    fn on_pointer(&mut self, event: &Event, cx: &mut EventCtx) -> Handled {
        let Some(live) = &self.live else {
            return Handled::No;
        };
        let mode = *live.session.screen.lock().mode();
        // With Shift the pointer selects, whoever follows it.
        let followed = screen::follows_pointer(mode) && !event.modifiers.shift;
        cx.set_cursor(if followed {
            CursorIcon::Default
        } else {
            CursorIcon::Text
        });
        let (cell, side) = self.shown.cell_at(event.local);
        match event.kind {
            EventKind::PointerDown => {
                let button = event.button.unwrap_or(PointerButton::Left);
                self.held = Some((button, followed));
                if followed {
                    self.point(Pointer::Press(button), cell, event.modifiers, mode);
                } else if button == PointerButton::Left {
                    self.select(event, cell, side);
                } else {
                    self.held = None;
                    return Handled::No;
                }
            }
            EventKind::PointerUp => match self.held.take() {
                Some((button, true)) => {
                    self.point(Pointer::Release(button), cell, event.modifiers, mode);
                }
                Some(_) => self.let_go(),
                None => return Handled::No,
            },
            EventKind::PointerMove => match self.held {
                Some((_, false)) if event.button.is_none() => {
                    // Let go outside of it.
                    self.held = None;
                }
                Some((_, false)) => self.select_to(cell, side),
                held => {
                    let button = held.map(|(button, _)| button);
                    self.point(Pointer::Move(button), cell, event.modifiers, mode);
                }
            },
            _ => self.on_wheel(event, cell, mode, followed),
        }
        Handled::Yes
    }

    /// Tells the program what the pointer does, if it asked.
    fn point(&self, what: Pointer, cell: (usize, usize), with: KeyModifiers, mode: TermMode) {
        if let (Some(bytes), Some(live)) = (keys::pointer(what, cell, with, mode), &self.live) {
            live.write(bytes);
        }
    }

    fn select(&mut self, event: &Event, cell: (usize, usize), side: Side) {
        let Some(live) = &self.live else {
            return;
        };
        let what = match event.clicks {
            0 | 1 if event.modifiers.alt => SelectionType::Block,
            0 | 1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        let mut term = live.session.screen.lock();
        let at = screen::point(&term, cell);
        term.selection = Some(Selection::new(what, at, side));
        drop(term);
        self.stale = true;
    }

    fn select_to(&mut self, cell: (usize, usize), side: Side) {
        let Some(live) = &self.live else {
            return;
        };
        let mut term = live.session.screen.lock();
        let at = screen::point(&term, cell);
        if let Some(selection) = &mut term.selection {
            selection.update(at, side);
        }
        drop(term);
        self.stale = true;
    }

    /// Ends a selection: one of nothing, which a press leaves, is none.
    fn let_go(&mut self) {
        if let Some(live) = &self.live {
            let mut term = live.session.screen.lock();
            if term.selection.as_ref().is_some_and(Selection::is_empty) {
                term.selection = None;
            }
            drop(term);
            self.stale = true;
        }
    }

    fn on_wheel(&mut self, event: &Event, cell: (usize, usize), mode: TermMode, followed: bool) {
        // Three lines a notch, as everywhere.
        self.wheel += if event.precise {
            event.delta.1 / self.shown.cell.1
        } else {
            event.delta.1 * 3.0
        };
        #[allow(clippy::cast_possible_truncation)]
        let lines = self.wheel.trunc() as i32;
        #[allow(clippy::cast_precision_loss)]
        {
            self.wheel -= lines as f32;
        }
        if lines == 0 {
            return;
        }
        let count = lines.unsigned_abs() as usize;
        if followed {
            let what = if lines > 0 {
                Pointer::WheelUp
            } else {
                Pointer::WheelDown
            };
            // A program counts notches and not lines.
            let count = if event.precise {
                count
            } else {
                count.div_ceil(3)
            };
            for _ in 0..count {
                self.point(what, cell, event.modifiers, mode);
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let arrow = if lines > 0 { "ArrowUp" } else { "ArrowDown" };
            let none = KeyModifiers::default();
            if let (Some(bytes), Some(live)) = (keys::key(arrow, none, mode), &self.live) {
                live.write(bytes.repeat(count));
            }
        } else {
            self.scroll(Scroll::Delta(lines));
        }
    }
}
