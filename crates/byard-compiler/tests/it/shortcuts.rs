//! `shortcut` members (RFC-0071 §1-2): app-level commands that work wherever
//! focus is, in every window, resolved after the focused element had its key.

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;
use byard_core::{EventKind, InputEvent, InputPayload, KeyChord, KeyModifiers, SurfaceId};

/// A program running headlessly: load it, press keys, read what it draws.
struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
    t: u64,
}

impl App {
    fn start(source: &str) -> Self {
        let parsed = parse(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        // Warnings (a duplicate chord, a shadowed editing key) do not stop a
        // program from running; errors do.
        let checked: Vec<_> = byard_compiler::infer::check_views(&parsed.views)
            .errors
            .into_iter()
            .filter(|d| !d.is_warning())
            .collect();
        assert!(checked.is_empty(), "the type checker: {checked:?}");
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let root = byard_compiler::parser::ast::root_view(&parsed.views).unwrap();
        let tree = interp.lower_view(root, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
            t: 0,
        };
        app.send(&[]);
        app
    }

    fn send(&mut self, events: &[InputEvent]) {
        self.interp.dispatch_events(events);
        self.interp.tick();
        self.frame.clear();
        self.interp
            .render(&self.tree, &mut self.frame, 400.0, 600.0);
    }

    fn key(&mut self, chord: &str) {
        let (mods, name) = KeyModifiers::parse_chord(chord).unwrap();
        self.t += 10;
        let down = InputEvent {
            surface: SurfaceId::MAIN,
            kind: EventKind::KeyDown,
            pos: (0.0, 0.0),
            delta: (0.0, 0.0),
            payload: Some(InputPayload::Key(name)),
            time_ms: self.t,
            mods,
            ..Default::default()
        };
        let mut up = down.clone();
        up.kind = EventKind::KeyUp;
        self.send(&[down, up]);
    }

    fn var(&self, name: &str) -> Value {
        let sig = self
            .interp
            .var_signal(&Symbol::intern(name))
            .expect("a declared var");
        self.interp.peek(sig)
    }

    fn set(&mut self, name: &str, value: Value) {
        let sig = self
            .interp
            .var_signal(&Symbol::intern(name))
            .expect("a declared var");
        self.interp.write_var(sig, value);
        self.send(&[]);
    }

    fn texts(&self) -> Vec<String> {
        self.frame.texts().iter().map(|t| t.text.clone()).collect()
    }
}

/// A chord's modifiers on this platform, `mod` as the CLI parses it.
fn platform_mod() -> KeyModifiers {
    KeyModifiers {
        meta: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        ..KeyModifiers::default()
    }
}

#[test]
fn a_shortcut_fires_while_its_view_is_mounted_and_not_after() {
    let mut app = App::start(
        "View Main() {\n    var shown = false\n    var hits = 0\n    \
         when shown { shortcut \"mod+t\" => hits = hits + 1 }\n    Text(\"{hits}\")\n}\n",
    );
    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Int(0), "not mounted yet");

    app.set("shown", Value::Bool(true));
    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Int(1), "mounted, it fires");

    app.set("shown", Value::Bool(false));
    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Int(1), "unmounted, it stops");
}

#[test]
fn mod_is_the_platform_key_and_an_explicit_one_is_exact() {
    let mut app = App::start(
        "View Main() {\n    var hits = 0\n    shortcut \"mod+t\" => hits = hits + 1\n}\n",
    );
    // The other platform's modifier is not `mod`.
    app.t += 10;
    let mut other = InputEvent {
        surface: SurfaceId::MAIN,
        kind: EventKind::KeyDown,
        pos: (0.0, 0.0),
        delta: (0.0, 0.0),
        payload: Some(InputPayload::Key("t".to_string())),
        time_ms: app.t,
        mods: KeyModifiers {
            ctrl: cfg!(target_os = "macos"),
            meta: !cfg!(target_os = "macos"),
            ..KeyModifiers::default()
        },
        ..Default::default()
    };
    let mut up = other.clone();
    up.kind = EventKind::KeyUp;
    other.time_ms = app.t;
    app.send(&[other, up]);
    assert_eq!(app.var("hits"), Value::Int(0), "the wrong modifier");

    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Int(1));
    assert_eq!(platform_mod(), {
        KeyModifiers::parse_chord("mod+t").unwrap().0
    });
}

#[test]
fn a_held_chord_fires_once_unless_it_repeats() {
    let mut app = App::start(
        "View Main() {\n    var once = 0\n    var again = 0\n    \
         shortcut \"mod+1\" => once = once + 1\n    \
         shortcut \"mod+2\" #[repeat: true] => again = again + 1\n}\n",
    );
    // Three presses of the same held key, no key up between them.
    for _ in 0..3 {
        app.t += 10;
        let down = InputEvent {
            surface: SurfaceId::MAIN,
            kind: EventKind::KeyDown,
            pos: (0.0, 0.0),
            delta: (0.0, 0.0),
            payload: Some(InputPayload::Key("1".to_string())),
            time_ms: app.t,
            mods: KeyModifiers::parse_chord("mod+1").unwrap().0,
            ..Default::default()
        };
        app.send(&[down]);
    }
    assert_eq!(app.var("once"), Value::Int(1), "one press, one fire");
    // The modifier is often let go before the key: that key up still frees
    // the chord, or the next press would be swallowed forever.
    app.t += 10;
    app.send(&[InputEvent {
        surface: SurfaceId::MAIN,
        kind: EventKind::KeyUp,
        pos: (0.0, 0.0),
        delta: (0.0, 0.0),
        payload: Some(InputPayload::Key("1".to_string())),
        time_ms: app.t,
        mods: KeyModifiers::default(),
        ..Default::default()
    }]);
    app.key("mod+1");
    assert_eq!(app.var("once"), Value::Int(2));

    for _ in 0..3 {
        app.t += 10;
        let down = InputEvent {
            surface: SurfaceId::MAIN,
            kind: EventKind::KeyDown,
            pos: (0.0, 0.0),
            delta: (0.0, 0.0),
            payload: Some(InputPayload::Key("2".to_string())),
            time_ms: app.t,
            mods: KeyModifiers::parse_chord("mod+2").unwrap().0,
            ..Default::default()
        };
        app.send(&[down]);
    }
    assert_eq!(app.var("again"), Value::Int(3), "repeat fires each time");
}

#[test]
fn ctrl_tab_reaches_a_shortcut_instead_of_moving_focus() {
    let mut app = App::start(
        "View Main() {\n    var hits = 0\n    var back = 0\n    \
         shortcut \"ctrl+Tab\" => hits = hits + 1\n    \
         shortcut \"ctrl+shift+Tab\" => back = back + 1\n    \
         Column {\n        Button(\"One\") => hits = hits\n        \
         Button(\"Two\") => hits = hits\n    }\n}\n",
    );
    app.key("Tab");
    assert_eq!(
        app.var("hits"),
        Value::Int(0),
        "plain Tab still moves focus"
    );
    app.key("ctrl+Tab");
    app.key("ctrl+Tab");
    app.key("ctrl+shift+Tab");
    assert_eq!(app.var("hits"), Value::Int(2));
    assert_eq!(app.var("back"), Value::Int(1));
}

#[test]
fn the_innermost_mounted_shortcut_wins() {
    let mut app = App::start(
        "View Main() {\n    var hits = \"\"\n    var shown = true\n    \
         shortcut \"mod+t\" => hits = \"outer\"\n    \
         when shown { shortcut \"mod+t\" => hits = \"inner\" }\n}\n",
    );
    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Str("inner".to_string()));

    // With the inner branch gone, the outer one is the innermost left.
    app.set("shown", Value::Bool(false));
    app.set("hits", Value::Str(String::new()));
    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Str("outer".to_string()));
}

#[test]
fn an_enabled_shortcut_is_read_on_every_press() {
    let mut app = App::start(
        "View Main() {\n    var on = false\n    var hits = 0\n    \
         shortcut \"mod+t\" #[enabled: on] => hits = hits + 1\n}\n",
    );
    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Int(0), "disabled");
    app.set("on", Value::Bool(true));
    app.key("mod+t");
    assert_eq!(
        app.var("hits"),
        Value::Int(1),
        "enabled, read at press time"
    );
}

#[test]
fn only_a_single_line_yields_vertical_arrows_to_enabled_shortcuts() {
    for lines in [1, 3] {
        let mut app = App::start(&format!(
            r#"View Main() {{
            var hits = 0
            var text = "hello"
            var enabledNow = false
            shortcut "Down" #[enabled: enabledNow] => hits = hits + 1
            shortcut "Up" => hits = hits + 1
            TextField #[bind: text, autofocus: true, lines: {lines}]
        }}"#
        ));
        app.key("Down");
        assert_eq!(app.var("hits"), Value::Int(0));
        app.set("enabledNow", Value::Bool(true));
        app.key("Down");
        app.key("Up");
        let expected = Value::Int(if lines == 1 { 2 } else { 0 });
        assert_eq!(app.var("hits"), expected);
        app.send(&[InputEvent {
            kind: EventKind::Composition,
            payload: Some(InputPayload::Preedit {
                text: "x".into(),
                cursor: None,
            }),
            ..InputEvent::default()
        }]);
        app.key("Down");
        assert_eq!(app.var("hits"), expected);
    }
}

#[test]
fn a_focused_text_field_keeps_its_editing_keys() {
    let mut app = App::start(
        "View Main() {\n    var hits = 0\n    var text = \"hello\"\n    \
         shortcut \"mod+a\" => hits = hits + 1\n    \
         shortcut \"mod+t\" => hits = hits + 1\n    \
         shortcut \"Left\" => hits = hits + 1\n    \
         TextField #[bind: text, autofocus: true]\n    \
         Button(\"after\") #[width: 40, height: 20] => {}\n}\n",
    );
    // The field has focus: mod+a selects all, Left moves the caret, mod+t is
    // not an editing key and reaches the shortcut.
    app.key("mod+a");
    assert_eq!(app.var("hits"), Value::Int(0), "select all is the field's");
    app.key("Left");
    assert_eq!(app.var("hits"), Value::Int(0), "the arrows are the field's");
    app.key("mod+t");
    assert_eq!(
        app.var("hits"),
        Value::Int(1),
        "a chord it does not edit fires"
    );

    // Away from the field, the same chords are the shortcuts'.
    app.key("Tab");
    app.key("mod+a");
    assert_eq!(app.var("hits"), Value::Int(2));
}

#[test]
fn a_focused_key_down_handler_shadows_the_shortcut() {
    let mut app = App::start(
        "View Main() {\n    var hits = 0\n    var seen = \"\"\n    \
         shortcut \"mod+t\" => hits = hits + 1\n    \
         Button(\"go\") #[width: 40, height: 20, autofocus: true, key_down => seen = \"mine\"]\n}\n",
    );
    // The focused button claims every key it is sent, so the shortcut is
    // shadowed.
    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Int(0));
    assert_eq!(app.var("seen"), Value::Str("mine".to_string()));
}

/// A program of windows, run headlessly one tick at a time (RFC-0068 §5).
struct Windows {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frames: Vec<(SurfaceId, RenderFrame)>,
    t: u64,
}

impl Windows {
    fn start(src: &str) -> Self {
        let parsed = parse(src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        // Warnings (a duplicate chord, a shadowed editing key) do not stop a
        // program from running; errors do.
        let checked: Vec<_> = byard_compiler::infer::check_views(&parsed.views)
            .errors
            .into_iter()
            .filter(|d| !d.is_warning())
            .collect();
        assert!(checked.is_empty(), "the type checker: {checked:?}");
        let mut interp = Interpreter::new();
        interp.enable_surfaces();
        interp.load_views(&parsed.views);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let root = byard_compiler::parser::ast::root_view(&parsed.views).unwrap();
        let tree = interp.lower_view(root, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut w = Self {
            interp,
            tree,
            frames: Vec::new(),
            t: 0,
        };
        w.settle();
        w
    }

    fn step(&mut self, events: &[InputEvent]) {
        self.t += 16;
        self.interp.set_now_ms(u32::try_from(self.t).unwrap());
        self.interp.dispatch_events(events);
        self.interp.tick();
        let mut out = Vec::new();
        self.interp.render_surfaces(
            &self.tree,
            &mut || {
                let mut frame = RenderFrame::new();
                frame.request_full_redraw();
                frame
            },
            &mut out,
        );
        for (id, frame) in out {
            match self.frames.iter_mut().find(|(i, _)| *i == id) {
                Some(slot) => slot.1 = frame,
                None => self.frames.push((id, frame)),
            }
        }
    }

    fn settle(&mut self) {
        for _ in 0..3 {
            self.step(&[]);
        }
    }

    fn surface(&self, title: &str) -> SurfaceId {
        self.interp
            .surface_ids()
            .into_iter()
            .find(|id| self.interp.surface_spec(*id).unwrap().title == title)
            .unwrap_or_else(|| panic!("no window titled {title:?}"))
    }

    fn texts(&self, title: &str) -> Vec<String> {
        let id = self.surface(title);
        let (_, frame) = self.frames.iter().find(|(i, _)| *i == id).unwrap();
        frame.texts().iter().map(|t| t.text.clone()).collect()
    }

    /// Presses `chord` in the window titled `title`.
    fn key(&mut self, title: &str, chord: &str) {
        let (mods, name) = KeyModifiers::parse_chord(chord).unwrap();
        let surface = self.surface(title);
        self.t += 10;
        let down = InputEvent {
            surface,
            kind: EventKind::KeyDown,
            pos: (0.0, 0.0),
            delta: (0.0, 0.0),
            payload: Some(InputPayload::Key(name)),
            time_ms: self.t,
            mods,
            ..Default::default()
        };
        let mut up = down.clone();
        up.kind = EventKind::KeyUp;
        self.step(&[down, up]);
        self.settle();
    }
}

#[test]
fn a_shortcut_is_active_in_every_window_of_the_program() {
    let mut w = Windows::start(
        "store Hits { n: Int = 0 }\n\
         View Left() {\n    inject Hits as hits\n    \
         shortcut \"mod+t\" => hits.n = hits.n + 1\n    Text(\"left {hits.n}\")\n}\n\
         View Right() {\n    inject Hits as hits\n    Text(\"right {hits.n}\")\n}\n\
         View Main() {\n    Window #[title: \"L\", width: 200, height: 100] { Left() }\n    \
         Window #[title: \"R\", width: 200, height: 100] { Right() }\n}\n",
    );
    // The shortcut is declared in the left window's view only, and a key in
    // the right window still runs it: one program, one table.
    w.key("R", "mod+t");
    assert!(
        w.texts("L").contains(&"left 1".to_string()),
        "{:?}",
        w.texts("L")
    );
    assert!(
        w.texts("R").contains(&"right 1".to_string()),
        "{:?}",
        w.texts("R")
    );
}

/// Everything `byard check` would say about a program, as its diagnostics.
fn check(source: &str) -> Vec<byard_compiler::CompileError> {
    let parsed = parse(source);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    byard_compiler::infer::check_views(&parsed.views).errors
}

#[test]
fn an_unknown_chord_part_is_an_error_with_a_suggestion() {
    let errors = check("View Main() { shortcut \"mod+Escap\" => {} }");
    assert!(
        errors.iter().any(|e| matches!(
            e,
            byard_compiler::CompileError::UnknownShortcutKey { hint: Some(_), .. }
        )),
        "{errors:?}"
    );
}

#[test]
fn a_reserved_chord_is_refused() {
    let errors = check("View Main() { shortcut \"cmd+tab\" => {} }");
    assert!(
        errors
            .iter()
            .any(|e| matches!(e, byard_compiler::CompileError::ReservedShortcut { .. })),
        "{errors:?}"
    );
}

#[test]
fn two_shortcuts_with_one_chord_in_a_view_warn() {
    let errors = check("View Main() { shortcut \"mod+t\" => {} \n shortcut \"mod+t\" => {} }");
    let duplicate = errors
        .iter()
        .find(|e| matches!(e, byard_compiler::CompileError::DuplicateShortcut { .. }))
        .expect("a duplicate warning");
    assert!(duplicate.is_warning(), "it still runs: the innermost wins");
}

#[test]
fn a_focused_control_keeps_only_the_keys_it_uses() {
    let mut app = App::start(
        "View Main() {\n    var checked = false\n    var hits = 0\n    \
         shortcut \"mod+t\" => hits = hits + 1\n    \
         Checkbox #[bind: checked, autofocus: true]\n}\n",
    );
    // Space is the checkbox's, mod+t is not, so the shortcut fires under it.
    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Int(1));
    app.key("Space");
    assert_eq!(app.var("checked"), Value::Bool(true));
    assert_eq!(
        app.var("hits"),
        Value::Int(1),
        "Space did not run the shortcut"
    );
}

#[test]
fn a_menu_can_read_the_mounted_chords() {
    let app = App::start(
        "View Main() {\n    shortcut \"mod+t\" => {}\n    shortcut \"mod+shift+w\" => {}\n}\n",
    );
    let chords = app.interp.active_shortcuts();
    let expected = if cfg!(target_os = "macos") {
        // "Cmd+T" < "Shift+Cmd+W"
        [
            KeyChord::parse("mod+t").expect("a chord"),
            KeyChord::parse("mod+shift+w").expect("a chord"),
        ]
    } else {
        // "Ctrl+Shift+W" < "Ctrl+T"
        [
            KeyChord::parse("mod+shift+w").expect("a chord"),
            KeyChord::parse("mod+t").expect("a chord"),
        ]
    };
    assert_eq!(chords, expected);
    // And nothing for a program that declares none.
    let plain = App::start("View Main() { Text(\"plain\") }\n");
    assert_eq!(plain.interp.active_shortcuts(), Vec::<KeyChord>::new());
}

#[test]
fn nothing_is_built_when_no_shortcut_is_declared() {
    let app = App::start("View Main() { Text(\"plain\") }\n");
    assert!(
        !app.interp.has_shortcut_table(),
        "a program with no shortcut pays nothing"
    );
    assert_eq!(app.texts(), ["plain"]);
}

#[test]
fn a_shortcut_goes_by_the_keys_a_person_chose() {
    let mut app = App::start(
        "View Main() {\n    var keys = \"mod+j\"\n    var hits = 0\n    var shown = true\n    \
         when shown { shortcut \"mod+t\" #[keys: keys] => hits++ }\n    Text(\"{hits}\")\n}\n",
    );
    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Int(0), "it is not its own any more");
    app.key("mod+j");
    assert_eq!(app.var("hits"), Value::Int(1));

    app.set("keys", Value::Str("alt+j".to_string()));
    app.key("mod+j");
    app.key("alt+j");
    assert_eq!(app.var("hits"), Value::Int(2), "it follows them");

    app.set("keys", Value::Str(String::new()));
    app.key("alt+j");
    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Int(2), "with none it has no keys");

    app.set("keys", Value::Str("mod+nothing".to_string()));
    app.key("mod+t");
    assert_eq!(
        app.var("hits"),
        Value::Int(3),
        "one nobody can press is none"
    );

    app.set("shown", Value::Bool(false));
    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Int(3));
    assert!(!app.interp.has_shortcut_table(), "and it goes away whole");
}

#[test]
fn the_keys_of_a_shortcut_are_a_text() {
    let parsed = parse("View Main() { shortcut \"mod+t\" #[keys: 3] => print(\"\") Text(\"\") }");
    let errors = byard_compiler::infer::check_views(&parsed.views).errors;
    let mismatch = |e: &byard_compiler::diagnostics::CompileError| {
        format!("{e:?}").starts_with("TypeMismatch")
    };
    assert!(errors.iter().any(mismatch), "{errors:?}");
}
