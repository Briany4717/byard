//! RFC-0077 §2, §3: the source map beside each frame. With inspection
//! enabled, a frame that asks for it is recorded: every drawn element with
//! its structural key, its kind, where it is written, its view instance and
//! where it was drawn. Nothing of this is in the tree itself.

use std::sync::Arc;

use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::interp::reload::apply_program;
use byard_compiler::parser::parse;
use byard_core::frame::RenderFrame;
use byard_core::inspect::{ElementKey, FrameRecord, InspectChannel, NO_FILE, ROOT};

struct Inspected {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    channel: Arc<InspectChannel>,
    views: Vec<byard_compiler::parser::ast::ViewDecl>,
}

impl Inspected {
    fn start(source: &str) -> Self {
        let program = parse(source);
        assert!(program.errors.is_empty(), "{:?}", program.errors);
        let channel = Arc::new(InspectChannel::detached());
        let mut interp = Interpreter::new();
        interp.enable_inspect(Arc::clone(&channel));
        interp.load_views(&program.views);
        let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
        let root = byard_compiler::parser::ast::root_view(&program.views).unwrap();
        let tree = interp.lower_view(root, &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        Self {
            interp,
            tree,
            channel,
            views: program.views,
        }
    }

    /// Draws one frame, asking for its record when `wanted`.
    fn draw(&mut self, wanted: bool) {
        self.interp.tick();
        let mut frame = RenderFrame::new();
        frame.set_inspect_wanted(wanted);
        self.interp.render(&self.tree, &mut frame, 400.0, 300.0);
    }

    fn record(&mut self) -> FrameRecord {
        self.draw(true);
        self.channel
            .take()
            .expect("a frame that asked was recorded")
    }

    fn reload(&mut self, source: &str) {
        let program = parse(source);
        assert!(program.errors.is_empty(), "{:?}", program.errors);
        if let Some(tree) = apply_program(&mut self.interp, &self.views, &program.views) {
            self.tree = tree;
        }
        self.views = program.views;
    }
}

/// The kind of `element`, by name.
fn kind<'a>(record: &'a FrameRecord, element: &byard_core::inspect::RecordedElement) -> &'a str {
    let dictionary = record.dictionary.as_ref().expect("a filled record");
    dictionary.name(element.kind).expect("a known kind")
}

/// The key of the `Text` showing `text`.
fn key_of(record: &FrameRecord, text: &str) -> ElementKey {
    record
        .elements
        .iter()
        .find(|e| record.text_of(e) == text)
        .unwrap_or_else(|| panic!("no text {text:?} in {:?}", texts(record)))
        .key
}

fn texts(record: &FrameRecord) -> Vec<&str> {
    record
        .elements
        .iter()
        .map(|e| record.text_of(e))
        .filter(|t| !t.is_empty())
        .collect()
}

const COLUMN: &str = "View Main() {
    Column #[p: 10] {
        Text(\"one\")
        Text(\"two\")
    }
}";

#[test]
fn every_drawn_element_is_recorded_with_its_kind_span_and_rect() {
    let mut app = Inspected::start(COLUMN);
    let record = app.record();
    let kinds: Vec<&str> = record.elements.iter().map(|e| kind(&record, e)).collect();
    assert_eq!(kinds, ["Column", "Text", "Text"]);
    assert_eq!(texts(&record), ["one", "two"]);

    let column = &record.elements[0];
    assert_eq!(column.parent, ROOT);
    for text in &record.elements[1..] {
        assert_eq!(text.parent, column.uid, "a text is inside its column");
    }
    // A program parsed from one string has no file table: the span is the
    // program's own byte range.
    let one = &record.elements[1];
    assert_eq!(one.span.file, NO_FILE);
    let written = &COLUMN[one.span.start as usize..one.span.end as usize];
    assert!(written.starts_with("Text(\"one\")"), "{written:?}");
    // The padding puts the first text 10 in from the column's corner.
    assert!(
        (one.rect[0] - column.rect[0] - 10.0).abs() < 0.5,
        "{:?}",
        one.rect
    );
    assert!(one.rect[2] > 0.0 && one.rect[3] > 0.0, "{:?}", one.rect);
    let two = &record.elements[2];
    assert!(
        two.rect[1] > one.rect[1],
        "the second text is below the first"
    );
}

#[test]
fn a_frame_that_does_not_ask_is_not_recorded() {
    let mut app = Inspected::start(COLUMN);
    app.draw(false);
    assert_eq!(app.channel.published(), 0);
    assert!(app.channel.take().is_none());
    assert_eq!(
        app.interp.inspect_record_capacity(),
        0,
        "nothing was held for it"
    );
    app.draw(true);
    assert_eq!(app.channel.published(), 1);
}

#[test]
fn without_enable_inspect_lowering_keeps_no_table_and_frames_record_nothing() {
    let program = parse(COLUMN);
    let mut interp = Interpreter::new();
    interp.load_views(&program.views);
    let tree = interp.lower_view(&program.views[0], &["Main"]);
    assert!(!interp.inspect_enabled());
    assert_eq!(interp.inspect_table_len(), 0);
    interp.tick();
    let mut frame = RenderFrame::new();
    frame.set_inspect_wanted(true);
    interp.render(&tree, &mut frame, 400.0, 300.0);
    assert_eq!(interp.inspect_record_capacity(), 0);
}

#[test]
fn keys_survive_a_reload_that_changes_what_an_element_says() {
    let mut app = Inspected::start(COLUMN);
    let before = app.record();
    let keys: Vec<ElementKey> = before.elements.iter().map(|e| e.key).collect();
    let uids: Vec<u32> = before.elements.iter().map(|e| e.uid).collect();
    app.channel.give_back(before);

    app.reload(
        "View Main() {
    // A comment and a let above the column do not move it.
    let greeting = \"hello\"
    Column #[p: 10] {
        Text(\"one, edited\")
        Text(\"two\")
    }
}",
    );
    let after = app.record();
    assert_eq!(texts(&after), ["one, edited", "two"]);
    let after_keys: Vec<ElementKey> = after.elements.iter().map(|e| e.key).collect();
    assert_eq!(after_keys, keys, "the same places, the same keys");
    let after_uids: Vec<u32> = after.elements.iter().map(|e| e.uid).collect();
    assert_ne!(after_uids, uids, "the nodes themselves are new");
}

#[test]
fn every_structural_place_has_a_key_of_its_own() {
    let mut app = Inspected::start(
        "View Main() {
    var on: Bool = true
    Column {
        Text(\"a\")
        Text(\"a\")
        when on { Text(\"then\") } else { Text(\"else\") }
        Row { Text(\"a\") }
    }
}",
    );
    let record = app.record();
    let mut keys: Vec<ElementKey> = record.elements.iter().map(|e| e.key).collect();
    let n = keys.len();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), n, "no two drawn places share a key");
}

#[test]
fn a_when_branch_is_part_of_the_key() {
    let source = "View Main() {
    var on: Bool = true
    Column {
        when on { Text(\"x\") } else { Text(\"x\") }
    }
}";
    let mut app = Inspected::start(source);
    let then = key_of(&app.record(), "x");
    let on = app
        .interp
        .var_signal(&byard_compiler::Symbol::intern("on"))
        .unwrap();
    app.interp
        .write_var(on, byard_compiler::interp::env::Value::Bool(false));
    let other = key_of(&app.record(), "x");
    assert_ne!(
        then, other,
        "the same text in the other branch is another place"
    );
}

#[test]
fn a_keyed_row_is_named_by_its_key_and_a_plain_row_by_its_position() {
    let keyed = "View Main() {
    var items = [\"a\", \"b\", \"c\"]
    Column {
        for s in items key s { Text(\"{s}\") }
    }
}";
    let mut app = Inspected::start(keyed);
    let before = app.record();
    let b = key_of(&before, "b");
    let a = key_of(&before, "a");
    assert_ne!(a, b);
    app.channel.give_back(before);
    let items = app
        .interp
        .var_signal(&byard_compiler::Symbol::intern("items"))
        .unwrap();
    let list = |xs: &[&str]| {
        byard_compiler::interp::env::Value::List(
            xs.iter()
                .map(|s| byard_compiler::interp::env::Value::Str((*s).to_string()))
                .collect(),
        )
    };
    app.interp.write_var(items, list(&["z", "a", "b", "c"]));
    let after = app.record();
    assert_eq!(texts(&after), ["z", "a", "b", "c"]);
    assert_eq!(
        key_of(&after, "a"),
        a,
        "a keyed row keeps its key as it moves"
    );
    assert_eq!(key_of(&after, "b"), b);

    let plain = keyed.replace(" key s", "");
    let mut app = Inspected::start(&plain);
    let before = app.record();
    let first = key_of(&before, "a");
    app.channel.give_back(before);
    let items = app
        .interp
        .var_signal(&byard_compiler::Symbol::intern("items"))
        .unwrap();
    app.interp.write_var(items, list(&["z", "a", "b", "c"]));
    let after = app.record();
    assert_eq!(
        key_of(&after, "z"),
        first,
        "a plain row is its position: the first row is the first row"
    );
}

#[test]
fn an_element_of_a_view_names_its_instance_and_the_call() {
    let source = "View Main() {
    Column {
        Card(\"left\")
        Card(\"right\")
    }
}

View Card(title: Str) {
    Text(\"{title}\")
}";
    let mut app = Inspected::start(source);
    let record = app.record();
    let dictionary = Arc::clone(record.dictionary.as_ref().unwrap());
    let left = record
        .elements
        .iter()
        .find(|e| record.text_of(e) == "left")
        .unwrap();
    let right = record
        .elements
        .iter()
        .find(|e| record.text_of(e) == "right")
        .unwrap();
    assert_ne!(left.key, right.key, "two calls of one view are two places");
    assert_ne!(left.inst, right.inst);
    for (element, call) in [(left, "Card(\"left\")"), (right, "Card(\"right\")")] {
        let instance = dictionary
            .instance(element.inst)
            .expect("inside an instance");
        assert_eq!(dictionary.name(instance.view), Some("Card"));
        assert_eq!(instance.parent, 0, "called from the root view");
        let written = &source[instance.call.start as usize..instance.call.end as usize];
        assert!(written.starts_with(call), "{written:?}");
        // The element is written inside the view, not at the call.
        let at = &source[element.span.start as usize..element.span.end as usize];
        assert!(at.starts_with("Text(\"{title}\")"), "{at:?}");
    }
}

#[test]
fn a_button_label_is_recorded_inside_its_button() {
    let mut app = Inspected::start("View Main() {\n    Button(\"Save\") {}\n}");
    let record = app.record();
    let button = record
        .elements
        .iter()
        .find(|e| kind(&record, e) == "Button")
        .expect("the button");
    let label = record
        .elements
        .iter()
        .find(|e| record.text_of(e) == "Save")
        .expect("its label");
    assert_eq!(label.parent, button.uid);
    assert_ne!(label.key, button.key);
}

#[test]
fn a_steady_frame_shares_the_dictionary_of_the_frame_before() {
    let mut app = Inspected::start(COLUMN);
    let first = app.record();
    let dictionary = Arc::clone(first.dictionary.as_ref().unwrap());
    app.channel.give_back(first);
    let second = app.record();
    assert!(Arc::ptr_eq(
        &dictionary,
        second.dictionary.as_ref().unwrap()
    ));
}

/// The outline a tool asks for is the frame's last layer: drawn into the
/// window's frame, or promoted to a child surface of its own when a platform
/// view could cover it (RFC-0069 §6), and gone once the tool asks for none.
#[test]
fn a_highlight_is_the_last_layer_and_is_promoted_over_a_platform_view() {
    use byard_core::inspect::{Highlight, Request};
    let mut app = Inspected::start(
        "View Main() {
    Column #[p: 10] {
        Text(\"Stock\")
    }
}",
    );
    let uid = app.record().elements[1].uid;
    app.channel.request(Request::Highlight(Highlight {
        uids: vec![uid],
        layout: false,
    }));
    let draw = |app: &mut Inspected, placed: bool| {
        app.interp.tick();
        let mut frame = RenderFrame::new();
        frame.set_inspect_wanted(true);
        if placed {
            frame.push_placement(byard_core::render::Placement::new(
                byard_core::render::PlatformViewId::new(1),
                byard_core::frame::Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 400.0,
                    height: 300.0,
                },
            ));
        }
        app.interp.render(&app.tree, &mut frame, 400.0, 300.0);
        frame
    };
    let outlined = |frame: &RenderFrame| {
        frame
            .decorated()
            .iter()
            .any(|d| (d.border_width - 2.0).abs() < f32::EPSILON)
    };
    let frame = draw(&mut app, false);
    assert!(
        app.interp.needs_another_frame(),
        "an outline asks for its frame"
    );
    assert!(outlined(&frame), "drawn into the window's frame");
    assert!(!frame.has_promoted());
    let frame = draw(&mut app, true);
    assert!(!outlined(&frame), "not under the platform view");
    let promoted = &frame.promoted()[0];
    assert!(outlined(&promoted.frame), "but on a surface above it");
    app.channel
        .request(Request::Highlight(Highlight::default()));
    let frame = draw(&mut app, true);
    assert!(!outlined(&frame) && !frame.has_promoted(), "and gone");
}

/// The top elements of each `for` row name the row they are the root of, by
/// the `for`'s span and the row's slot; what is inside them does not.
#[test]
fn the_roots_of_a_for_row_name_their_row() {
    let source = "View Main() {
    Column {
        for n in [\"a\", \"b\"] {
            Row {
                Text(n)
            }
        }
    }
}";
    let mut app = Inspected::start(source);
    let record = app.record();
    let rows: Vec<_> = record
        .elements
        .iter()
        .filter(|e| kind(&record, e) == "Row")
        .map(|e| e.row.expect("a row root"))
        .collect();
    assert_eq!(rows.iter().map(|r| r.slot).collect::<Vec<_>>(), [0, 1]);
    let of = rows[0].of;
    assert!(
        source[of.start as usize..].starts_with("for n in"),
        "{of:?}"
    );
    assert_eq!(rows[1].of, of);
    assert!(
        record
            .elements
            .iter()
            .filter(|e| kind(&record, e) != "Row")
            .all(|e| e.row.is_none())
    );
    assert_eq!(record.viewport, [400.0, 300.0]);
}
