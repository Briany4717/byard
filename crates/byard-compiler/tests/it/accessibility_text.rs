//! RFC-0042: a text field's text, caret and selection in the accessibility
//! tree, and moving them from there.

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::access::{
    AccessAction, AccessActions, AccessFlags, AccessNode, AccessRequest, AccessRole,
    AccessSelection, AccessText, AccessTextPoint, AccessTree,
};
use byard_core::frame::RenderFrame;
use byard_core::{EventKind, InputEvent, InputPayload, KeyModifiers, SurfaceId};

struct Run {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
}

impl Run {
    fn field(value: &str, attrs: &str) -> Self {
        let attrs = if attrs.contains("width") {
            attrs.to_string()
        } else {
            format!(", width: 200{attrs}")
        };
        let src = format!(
            "View Main() {{\n    var text = \"{value}\"\n    TextField #[value: text{attrs}]\n}}"
        );
        let parsed = parse(&src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views);
        let tree = interp.lower_view(&parsed.views[0], &["Main"]);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut run = Self {
            interp,
            tree,
            frame: RenderFrame::new(),
        };
        run.render();
        run
    }

    fn render(&mut self) {
        self.interp.tick();
        self.frame.clear();
        self.frame.set_access_wanted(true);
        self.interp
            .render(&self.tree, &mut self.frame, 400.0, 600.0);
    }

    fn access(&self) -> &AccessTree {
        self.frame.access().expect("a tree")
    }

    fn node(&self) -> &AccessNode {
        self.access()
            .nodes
            .iter()
            .find(|n| n.role == AccessRole::TextInput)
            .expect("the field")
    }

    fn text(&self) -> &AccessText {
        self.node().text.as_ref().expect("its text")
    }

    /// The selection as byte offsets into the value, as the tree tells it.
    fn selection(&self) -> Option<(usize, usize)> {
        let text = self.text();
        let s = text.selection?;
        Some((text.offset(s.anchor)?, text.offset(s.focus)?))
    }

    fn select(&mut self, anchor: (usize, usize), focus: (usize, usize)) {
        let point = |(run, character)| AccessTextPoint { run, character };
        let events = AccessRequest {
            target: self.node().id,
            action: AccessAction::SetSelection(AccessSelection {
                anchor: point(anchor),
                focus: point(focus),
            }),
        }
        .to_events(self.access(), 100);
        assert!(!events.is_empty(), "the request produced nothing to do");
        self.interp.dispatch_events(&events);
        self.render();
    }

    fn send(&mut self, kind: EventKind, payload: InputPayload) {
        self.interp.dispatch_events(&[InputEvent {
            surface: SurfaceId::MAIN,
            kind,
            pos: (0.0, 0.0),
            delta: (0.0, 0.0),
            payload: Some(payload),
            time_ms: 5000,
            mods: KeyModifiers::default(),
            ..byard_core::InputEvent::default()
        }]);
        self.render();
    }

    fn value(&self) -> String {
        let sig = self.interp.var_signal(&Symbol::intern("text")).unwrap();
        match self.interp.peek(sig) {
            Value::Str(s) => s,
            other => panic!("{other:?}"),
        }
    }
}

fn joined(text: &AccessText) -> String {
    text.runs.iter().map(|r| r.text.as_str()).collect()
}

#[test]
fn a_field_that_never_had_a_caret_has_text_to_read_and_none_selected() {
    let run = Run::field("one two", "");
    let text = run.text();
    assert_eq!(text.runs.len(), 1);
    assert_eq!(text.runs[0].text, "one two");
    assert_eq!(text.runs[0].characters, [1; 7]);
    assert_eq!(text.runs[0].words, [0, 4]);
    assert_eq!(text.selection, None);
    assert!(run.node().actions.contains(AccessActions::SET_SELECTION));
    assert!(!run.access().to_text().contains("caret"));
}

#[test]
fn a_reader_selects_and_what_is_typed_replaces_it() {
    let mut run = Run::field("hello", "");
    run.select((0, 1), (0, 4));
    assert!(run.node().flags.contains(AccessFlags::FOCUSED));
    assert_eq!(run.selection(), Some((1, 4)));
    assert_eq!(run.interp.focused_selection(), Some((1, 4)));
    let dump = run.access().to_text();
    assert!(dump.contains("= \"hello\" selection 1..4"), "{dump}");
    run.send(EventKind::TextInput, InputPayload::Str("EY".into()));
    assert_eq!(run.value(), "hEYo");
    assert_eq!(run.selection(), Some((3, 3)));
}

#[test]
fn the_keys_move_the_caret_the_reader_put() {
    let mut run = Run::field("hello", "");
    run.select((0, 2), (0, 2));
    assert!(run.access().to_text().contains(" caret 2"));
    run.send(EventKind::KeyDown, InputPayload::Key("ArrowRight".into()));
    assert_eq!(run.selection(), Some((3, 3)));
    // Backwards: the end that stays comes after the caret.
    run.select((0, 5), (0, 0));
    assert!(run.access().to_text().contains(" selection 5..0"));
}

#[test]
fn a_character_is_what_the_caret_steps_over() {
    let mut run = Run::field("a👍🏽e\u{301}", "");
    assert_eq!(run.text().runs[0].characters, [1, 8, 3]);
    run.select((0, 1), (0, 2));
    assert_eq!(run.selection(), Some((1, 9)));
}

#[test]
fn a_field_of_several_lines_is_told_in_the_lines_it_draws() {
    let mut run = Run::field(
        "one two three four five six\\nseven",
        ", width: 90, lines: 6",
    );
    let value = run.value();
    let text = run.text();
    assert_eq!(joined(text), value);
    assert!(text.runs.len() > 2, "{:?}", text.runs);
    assert!(text.runs.iter().all(|r| !r.continues));
    let broken = text
        .runs
        .iter()
        .position(|r| r.text.ends_with('\n'))
        .expect("the written break ends a line");
    assert_eq!(text.runs[broken + 1].text, "seven");
    run.select((broken + 1, 0), (broken + 1, 5));
    assert_eq!(run.selection(), Some((value.len() - 5, value.len())));
}

#[test]
fn a_long_line_goes_on_from_run_to_run() {
    let mut run = Run::field(&"ab ".repeat(200), "");
    let text = run.text();
    let lengths: Vec<usize> = text.runs.iter().map(|r| r.characters.len()).collect();
    assert_eq!(lengths, [255, 255, 90]);
    let continues: Vec<bool> = text.runs.iter().map(|r| r.continues).collect();
    assert_eq!(continues, [true, true, false]);
    run.select((2, 0), (2, 90));
    assert_eq!(run.selection(), Some((510, 600)));
}

#[test]
fn a_value_written_from_elsewhere_leaves_the_caret_at_its_end() {
    let mut run = Run::field("hello", "");
    run.select((0, 1), (0, 1));
    let sig = run.interp.var_signal(&Symbol::intern("text")).unwrap();
    run.interp.write_var(sig, Value::Str("hi".into()));
    run.render();
    assert_eq!(run.selection(), Some((2, 2)));
}

#[test]
fn a_place_the_text_does_not_have_asks_for_nothing() {
    let run = Run::field("hi", "");
    let events = AccessRequest {
        target: run.node().id,
        action: AccessAction::SetSelection(AccessSelection {
            anchor: AccessTextPoint {
                run: 0,
                character: 3,
            },
            focus: AccessTextPoint {
                run: 1,
                character: 0,
            },
        }),
    }
    .to_events(run.access(), 0);
    assert_eq!(events, Vec::<InputEvent>::new());
    // A disabled field is read and not moved in.
    let run = Run::field("hi", ", disabled: true");
    assert!(!run.node().actions.contains(AccessActions::SET_SELECTION));
    assert_eq!(joined(run.text()), "hi");
}
