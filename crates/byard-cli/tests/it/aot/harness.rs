//! What every test of native Byld needs: a project on disk, `rustc`, and a
//! program running in the interpreter, used the way a window uses it.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use byard_compiler::diagnostics::CompileError;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::interp::events::EventKind as Handled;
use byard_compiler::interp::intrinsics::Rect;
use byard_compiler::interp::theme::Theme;
use byard_compiler::parser::ast::root_view;
use byard_compiler::resolve::ResolvedProgram;
use byard_core::frame::RenderFrame;
use byard_core::platform::{
    EventKind, GesturePhase, InputEvent, InputPayload, KeyModifiers, PointerButton, SwipeDirection,
};

/// A project of one file in a directory of its own, removed when dropped.
pub(super) struct Project(pub(super) PathBuf);

impl Project {
    pub(super) fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("byard-aot-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    pub(super) fn emit(&self, edition: &str, source: &str) -> Output {
        fs::write(
            self.0.join("byard.toml"),
            format!(
                "[project]\nname = \"counter\"\nentry = \"main.byd\"\nedition = \"{edition}\"\n"
            ),
        )
        .unwrap();
        fs::write(self.0.join("main.byd"), source).unwrap();
        Command::new(env!("CARGO_BIN_EXE_byard-cli"))
            .args(["build", "--emit-rust"])
            .arg(&self.0)
            .output()
            .unwrap()
    }

    /// Builds `module` with `host` and gives back the program.
    pub(super) fn build(&self, module: &[u8], host: &str) -> PathBuf {
        fs::write(self.0.join("native.rs"), module).unwrap();
        let main = self.0.join("main.rs");
        fs::write(&main, host).unwrap();
        let exe = self
            .0
            .join(format!("checked{}", std::env::consts::EXE_SUFFIX));
        if let Err(errors) = rustc(&main, &exe) {
            panic!("{errors}");
        }
        exe
    }

    /// Builds `module` with `host` and runs it, for a host that does the
    /// checking itself.
    pub(super) fn run(&self, module: &[u8], host: &str) {
        finished(&self.build(module, host), &[] as &[&str]);
    }

    /// What `module` prints with `host`, which is told the edition. The Byld it
    /// was made from is gone by then: a module needs none of it.
    pub(super) fn printed(&self, module: &[u8], host: &str, edition: &str) -> String {
        fs::remove_file(self.0.join("main.byd")).unwrap();
        fs::remove_file(self.0.join("byard.toml")).unwrap();
        finished(&self.build(module, host), &[edition])
    }

    /// The program as the last [`emit`](Self::emit) left it.
    pub(super) fn program(&self) -> ResolvedProgram {
        let manifest = byard_project::manifest::Manifest::discover(Some(&self.0)).unwrap();
        byard_project::deps::resolve_project(&manifest).unwrap().0
    }

    /// The program running in the interpreter.
    pub(super) fn interpreted(&self) -> Session {
        Session::open(&self.program())
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Compiles the crate at `main` with every warning an error.
pub(super) fn rustc(main: &Path, exe: &Path) -> Result<(), String> {
    let built = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(["--edition=2024", "-Dwarnings", "-Cdebuginfo=0"])
        .arg(main)
        .arg("-o")
        .arg(exe)
        .output()
        .map_err(|e| format!("rustc did not start: {e}"))?;
    if built.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&built.stderr).into_owned())
    }
}

/// What a program printed, once it ended well.
pub(super) fn finished(exe: &Path, args: &[impl AsRef<OsStr>]) -> String {
    let ran = Command::new(exe).args(args).output().unwrap();
    let stderr = String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success(), "{stderr}");
    String::from_utf8(ran.stdout).unwrap()
}

/// How wide the interpreter's window is, and how tall: tall enough for a long
/// page to lay out without squeezing what is on it.
pub(super) const WINDOW: (f32, f32) = (800.0, 8000.0);

/// A program running in the interpreter. Its input goes through the events a
/// window sends, so hit-testing, focus and editing are the interpreter's own.
pub(super) struct Session {
    pub(super) interp: Interpreter,
    pub(super) size: (f32, f32),
    pub(super) tree: Vec<RenderNode>,
    app_ms: u64,
    /// The time of the last input. Each comes well after the one before, so
    /// two presses are never a double press.
    input_ms: u64,
    /// All it was sent since this was last taken.
    pub(super) sent: Vec<InputEvent>,
}

impl Session {
    /// Lowers the program, with its timers on the app clock. Nothing is drawn
    /// until [`frame`](Self::frame).
    pub(super) fn open(program: &ResolvedProgram) -> Self {
        Self::open_with(program, Theme::byard_base())
    }

    /// [`open`](Self::open) with the project's own theme.
    pub(super) fn open_with(program: &ResolvedProgram, theme: Theme) -> Self {
        Self::open_at(program, theme, None)
    }

    pub(super) fn open_at(
        program: &ResolvedProgram,
        theme: Theme,
        preview: Option<&byard_compiler::preview::Preview>,
    ) -> Self {
        let mut interp = Interpreter::new();
        interp.use_virtual_timers();
        interp.set_caret_blink(false);
        interp.set_theme(theme);
        interp.set_now_ms(0);
        interp.record_layout(true);
        interp.load_views(&program.views);
        let mut controllers: Vec<_> = program
            .views
            .iter()
            .filter_map(|v| program.source_map.controllers_at(v.span))
            .flat_map(|table| table.keys().map(String::as_str))
            .chain(
                byard_core::cap::interfaces()
                    .iter()
                    .map(|api| api.name.as_ref()),
            )
            .collect();
        controllers.sort_unstable();
        controllers.dedup();
        interp.declare_controllers(&controllers);
        let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
        let root = if let Some(preview) = preview {
            interp.use_preview(preview);
            &preview.root
        } else {
            root_view(&program.views).unwrap_or_else(|| panic!("the program has no view"))
        };
        let tree = interp.lower_view(root, &known);
        Self {
            interp,
            size: WINDOW,
            tree,
            app_ms: 0,
            input_ms: 0,
            sent: Vec::new(),
        }
    }

    /// Fails unless the program ran with no diagnostic.
    pub(super) fn assert_no_errors(&self) {
        let errors = self.interp.errors();
        assert!(errors.is_empty(), "{errors:?}");
    }

    /// Fails unless all the program was told is that a path matches no route.
    pub(super) fn assert_only_unmatched_routes(&self) {
        let errors = self.interp.errors();
        assert!(
            errors
                .iter()
                .all(|e| matches!(e, CompileError::UnmatchedRoute { .. })),
            "{errors:?}"
        );
    }

    /// Runs one tick and draws it.
    pub(super) fn frame(&mut self) -> RenderFrame {
        self.interp.tick();
        let mut frame = RenderFrame::new();
        frame.set_access_wanted(true);
        self.interp
            .render(&self.tree, &mut frame, self.size.0, self.size.1);
        frame
    }

    /// Every text of the next frame, a line each.
    pub(super) fn labels(&mut self) -> String {
        let mut out = String::new();
        for text in self.frame().texts() {
            out.push_str(&text.text);
            out.push('\n');
        }
        out
    }

    /// Where the elements that handle `kind` are, from the top down.
    pub(super) fn places(&self, kind: Handled) -> Vec<Rect> {
        let mut rects: Vec<Rect> = self
            .interp
            .router
            .handler_rects()
            .into_iter()
            .filter(|(_, k, _)| *k == kind)
            .map(|(_, _, rect)| rect)
            .collect();
        rects.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
        rects
    }

    /// Where element `elem` handles `kind`, if it is anywhere.
    pub(super) fn place_of(&self, elem: u32, kind: Handled) -> Option<Rect> {
        self.interp
            .router
            .handler_rects()
            .into_iter()
            .find(|(e, k, rect)| *e == elem && *k == kind && rect.w > 0.0 && rect.h > 0.0)
            .map(|(_, _, rect)| rect)
    }

    /// Sends the program what a window would.
    fn dispatch<const N: usize>(&mut self, events: [InputEvent; N]) {
        self.interp.dispatch_events(&events);
        self.sent.extend(events);
    }

    /// What the pointer does at a point, `after` the last input.
    fn pointer(&mut self, kind: EventKind, pos: (f32, f32), after: u64) -> InputEvent {
        self.input_ms += after;
        InputEvent {
            kind,
            pos,
            time_ms: self.input_ms,
            button: (kind != EventKind::PointerMove).then_some(PointerButton::Left),
            ..InputEvent::default()
        }
    }

    /// Presses and lets go at a point.
    fn press_at(&mut self, pos: (f32, f32)) {
        let down = self.pointer(EventKind::PointerDown, pos, 1000);
        let up = self.pointer(EventKind::PointerUp, pos, 8);
        self.dispatch([down, up]);
    }

    /// Presses a point some `times`, each right after the one before.
    pub(super) fn press_times(&mut self, pos: (f32, f32), times: usize) {
        self.press_at(pos);
        for _ in 1..times {
            let down = self.pointer(EventKind::PointerDown, pos, 100);
            let up = self.pointer(EventKind::PointerUp, pos, 8);
            self.dispatch([down, up]);
        }
    }

    /// Moves the pointer to a point.
    pub(super) fn hover(&mut self, pos: (f32, f32)) {
        let moved = self.pointer(EventKind::PointerMove, pos, 20);
        self.dispatch([moved]);
    }

    /// Turns a wheel by `lines` over a point.
    pub(super) fn wheel(&mut self, pos: (f32, f32), lines: (f32, f32)) {
        let turned = InputEvent {
            delta: lines,
            payload: Some(InputPayload::Wheel {
                phase: GesturePhase::Changed,
                precise: false,
            }),
            button: None,
            ..self.pointer(EventKind::Wheel, pos, 20)
        };
        self.dispatch([turned]);
    }

    pub(super) fn gesture(
        &mut self,
        pos: (f32, f32),
        kind: EventKind,
        payload: InputPayload,
        delta: (f32, f32),
    ) {
        let event = InputEvent {
            payload: Some(payload),
            delta,
            button: None,
            ..self.pointer(kind, pos, 20)
        };
        self.dispatch([event]);
    }

    /// Goes back with two fingers over a point, by as much as `progress`.
    pub(super) fn swipe(&mut self, pos: (f32, f32), phase: GesturePhase, progress: f64) {
        let went = InputEvent {
            payload: Some(InputPayload::Swipe {
                direction: SwipeDirection::Right,
                phase,
                progress,
            }),
            button: None,
            ..self.pointer(EventKind::Swipe, pos, 20)
        };
        self.dispatch([went]);
    }

    /// Presses a point and does not let go.
    pub(super) fn hold(&mut self, pos: (f32, f32)) {
        let down = self.pointer(EventKind::PointerDown, pos, 1000);
        self.dispatch([down]);
    }

    /// Lets go at a point.
    pub(super) fn release(&mut self, pos: (f32, f32)) {
        let up = self.pointer(EventKind::PointerUp, pos, 100);
        self.dispatch([up]);
    }

    pub(super) fn key_up(&mut self, key: &str) {
        self.send(EventKind::KeyUp, key, KeyModifiers::default());
    }

    /// Presses the middle of `rect`.
    pub(super) fn press(&mut self, rect: Rect) {
        self.press_at((rect.x + rect.w / 2.0, rect.y + rect.h / 2.0));
    }

    /// Presses a slider part of the way along, and says how far along the
    /// press was, which the width of a pixel may round.
    pub(super) fn slide(&mut self, rect: Rect, ratio: f32) -> f64 {
        let x = rect.x + rect.w * ratio;
        self.press_at((x, rect.y + rect.h / 2.0));
        ((f64::from(x) - f64::from(rect.x)) / f64::from(rect.w)).clamp(0.0, 1.0)
    }

    /// Sends the focused element one event with a payload.
    fn send(&mut self, kind: EventKind, payload: &str, mods: KeyModifiers) {
        self.input_ms += 20;
        self.dispatch([InputEvent {
            kind,
            mods,
            payload: Some(InputPayload::Key(payload.to_owned())),
            time_ms: self.input_ms,
            ..InputEvent::default()
        }]);
    }

    /// Gives the window the keyboard, or takes it away.
    pub(super) fn focus_window(&mut self, focused: bool) {
        self.dispatch([InputEvent {
            kind: EventKind::WindowFocus,
            payload: Some(InputPayload::Bool(focused)),
            time_ms: self.input_ms,
            ..InputEvent::default()
        }]);
    }

    pub(super) fn key(&mut self, key: &str) {
        self.send(EventKind::KeyDown, key, KeyModifiers::default());
    }

    /// Focuses the field at `rect` and types at its end, in one edit.
    pub(super) fn append(&mut self, rect: Rect, text: &str) {
        self.press(rect);
        self.key("End");
        self.send(EventKind::TextInput, text, KeyModifiers::default());
    }

    /// Focuses the field at `rect` and deletes all it holds, in one edit.
    pub(super) fn clear(&mut self, rect: Rect) {
        self.press(rect);
        let mac = byard_core::edit::Keymap::here().mac;
        let all = KeyModifiers {
            meta: mac,
            ctrl: !mac,
            ..KeyModifiers::default()
        };
        self.send(EventKind::KeyDown, "a", all);
        self.key("Backspace");
    }

    /// Replaces what the field at `rect` holds.
    pub(super) fn retype(&mut self, rect: Rect, text: &str) {
        self.clear(rect);
        if !text.is_empty() {
            self.send(EventKind::TextInput, text, KeyModifiers::default());
        }
    }

    /// Focuses the field at `rect` and submits it.
    pub(super) fn submit(&mut self, rect: Rect) {
        self.press(rect);
        self.key("Enter");
    }

    /// The app clock, in milliseconds.
    pub(super) fn now_ms(&self) -> u64 {
        self.app_ms
    }

    /// Moves the app clock to `ms`, which fires the timers due by then.
    pub(super) fn advance(&mut self, ms: u64) {
        self.app_ms = ms;
        self.interp.set_now_ms(u32::try_from(ms).unwrap());
    }
}
