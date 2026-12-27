//! The accessibility tree (RFC-0042), built headlessly from `byld`.
//!
//! No window, no assistive technology and no D-Bus: a frame is asked for its
//! tree the way the platform would ask for one, and the tree is read and acted
//! on as an assistive technology would. The platform half, mapping the tree
//! onto AccessKit, is tested in `byard-platform`; the headless dump of a whole
//! project is tested in `byard-cli`.

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::access::{
    AccessAction, AccessActions, AccessFlags, AccessId, AccessNode, AccessRequest, AccessRole,
    AccessTree, AccessValue,
};
use byard_core::frame::RenderFrame;

const W: f32 = 400.0;
const H: f32 = 600.0;

/// A running view, rendered with or without a tree.
struct Run {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
}

impl Run {
    /// Lowers `src`'s first view and renders it once with a tree.
    fn start(src: &str) -> Self {
        let mut run = Self::lowered(src);
        run.render(true);
        run
    }

    /// Lowers `src`'s first view and renders nothing yet.
    fn lowered(src: &str) -> Self {
        Self::from_file(&parse(src))
    }

    fn from_file(parsed: &byard_compiler::parser::ParsedFile) -> Self {
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(&parsed.views[0], &known);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        interp.tick();
        Self {
            interp,
            tree,
            frame: RenderFrame::new(),
        }
    }

    /// One frame, asking for a tree or not.
    fn render(&mut self, wanted: bool) {
        self.interp.tick();
        self.frame.clear();
        self.frame.set_access_wanted(wanted);
        self.interp.render(&self.tree, &mut self.frame, W, H);
    }

    fn access(&self) -> &AccessTree {
        self.frame
            .access()
            .expect("the frame asked for a tree and got one")
    }

    /// The first node with this role.
    fn role(&self, role: AccessRole) -> &AccessNode {
        self.access()
            .nodes
            .iter()
            .find(|n| n.role == role)
            .unwrap_or_else(|| panic!("no {role:?} in\n{}", self.access().to_text()))
    }

    /// The node named `name`.
    fn named(&self, name: &str) -> &AccessNode {
        self.access()
            .nodes
            .iter()
            .find(|n| n.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("nothing named {name:?} in\n{}", self.access().to_text()))
    }

    /// Does what an assistive technology asked, then draws the next frame.
    fn ask(&mut self, target: AccessId, action: AccessAction) {
        let events = AccessRequest { target, action }.to_events(self.access(), 100);
        assert!(!events.is_empty(), "the request produced nothing to do");
        self.interp.dispatch_events(&events);
        self.render(true);
    }

    fn var(&self, name: &str) -> Value {
        let sig = self
            .interp
            .var_signal(&Symbol::intern(name))
            .unwrap_or_else(|| panic!("no var {name}"));
        self.interp.peek(sig)
    }
}

// ── The role table (§2) ─────────────────────────────────────────────────

const CONTROLS: &str = r#"
View Main() {
    var wifi = true
    var agree = false
    var plan = "pro"
    var volume = 0.5
    var q = "hello"
    Column #[p: 10, gap: 8] {
        Button("Save") #[width: 80, height: 32] => wifi = !wifi
        TextField #[bind: q, placeholder: "Search", width: 200, height: 32]
        Toggle #[bind: wifi, width: 52, height: 32]
        Checkbox #[bind: agree, width: 24, height: 24]
        RadioButton #[bind: plan, value: "pro", width: 24, height: 24]
        Slider #[bind: volume, min: 0, max: 1, step: 0.25, width: 200, height: 24]
        Text("Some text")
        Image("none.png") #[width: 20, height: 20]
        VectorIcon("none.svg") #[size: 20]
    }
}
"#;

#[test]
fn every_control_has_the_role_the_table_gives_it() {
    let run = Run::start(CONTROLS);
    let roles: Vec<AccessRole> = run.access().nodes.iter().map(|n| n.role).collect();
    assert_eq!(
        roles,
        [
            AccessRole::Button,
            AccessRole::TextInput,
            AccessRole::Switch,
            AccessRole::CheckBox,
            AccessRole::RadioButton,
            AccessRole::Slider,
            AccessRole::Label,
            AccessRole::Image,
            AccessRole::Image,
        ],
        "{}",
        run.access().to_text()
    );
}

#[test]
fn layout_containers_are_flattened_into_the_nearest_ancestor_with_a_role() {
    let run = Run::start(
        r#"View Main() {
            var n = 0
            Column {
                Row {
                    Box { Column { Button("Deep") #[width: 60, height: 30] => n = n + 1 } }
                }
                ScrollView #[width: 200, height: 100] {
                    Row { Column { Text("Inside") } }
                }
            }
        }"#,
    );
    let tree = run.access();
    // Seven containers deep and still a button with no parent; the label
    // inside the scroll view hangs off the scroll view, not off the rows.
    let button = run.named("Deep");
    assert_eq!(button.parent, None);
    let scroll = run.role(AccessRole::ScrollView);
    let label = run.named("Inside");
    assert_eq!(label.parent, Some(scroll.id));
    assert_eq!(tree.nodes.len(), 3, "{}", tree.to_text());
    // Parents come before their children.
    let at = |id| tree.nodes.iter().position(|n| n.id == id).unwrap();
    assert!(at(scroll.id) < at(label.id));
}

#[test]
fn an_element_with_a_tap_handler_is_a_button_whatever_it_is_called() {
    let run = Run::start(
        r#"View Main() {
            var n = 0
            Box #[a11y_label: "Close", width: 32, height: 32, tap => n = n + 1] {
                VectorIcon("x.svg") #[size: 16, a11y_hidden: true]
            }
        }"#,
    );
    let close = run.named("Close");
    assert_eq!(close.role, AccessRole::Button);
    assert!(close.actions.contains(AccessActions::PRESS));
    assert_eq!(run.access().nodes.len(), 1, "the icon is decoration");
}

#[test]
fn a_native_view_is_a_group_unless_it_declares_otherwise() {
    let view = std::sync::Arc::new(byard_compiler::resolve::NativeViewDecl {
        name: "A11yProbeView".into(),
        platform: false,
        props: vec![],
        events: vec![],
        commands: vec![],
    });
    let mut run = Run::from_file(&byard_compiler::parser::parse_with_views(
        r#"View Main() { Column { A11yProbeView #[a11y_label: "Chart", width: 50, height: 40] } }"#,
        byard_compiler::edition::Edition::BASELINE,
        &[view],
    ));
    run.render(true);
    let group = run.named("Chart");
    assert_eq!(group.role, AccessRole::Group);
    assert_eq!(
        byard_core::render::registry::access_role("A11yProbeView"),
        None
    );
}

#[test]
fn a_nav_host_is_a_tab_list_of_its_live_screens() {
    let run = Run::start(
        r#"View Main() {
            var tab = "home"
            NavHost(active: tab) #[width: 300, height: 200] {
                tab "home" { Text("Welcome") }
                tab "inbox" { Text("Mail") }
            }
        }"#,
    );
    let list = run.role(AccessRole::TabList);
    let tab = run.role(AccessRole::Tab);
    assert_eq!(tab.name.as_deref(), Some("home"));
    assert_eq!(tab.parent, Some(list.id));
    assert!(tab.flags.contains(AccessFlags::SELECTED));
    assert_eq!(run.named("Welcome").parent, Some(tab.id));
}

#[test]
fn a_modal_overlay_is_a_dialog_and_a_plain_one_is_not() {
    let run = Run::start(
        r#"View Main() {
            Column {
                Button("Behind") #[width: 80, height: 30] => 0
                Overlay #[modal: true, a11y_label: "Confirm"] {
                    Button("OK") #[width: 80, height: 30] => 0
                }
            }
        }"#,
    );
    let dialog = run.role(AccessRole::Dialog);
    assert_eq!(dialog.name.as_deref(), Some("Confirm"));
    assert!(dialog.flags.contains(AccessFlags::MODAL));
    assert_eq!(run.named("OK").parent, Some(dialog.id));
    assert_eq!(run.named("Behind").parent, None);

    let run = Run::start(
        r#"View Main() {
            Column {
                Overlay #[modal: false] { Button("Menu item") #[width: 80, height: 30] => 0 }
            }
        }"#,
    );
    assert!(
        run.access()
            .nodes
            .iter()
            .all(|n| n.role != AccessRole::Dialog),
        "{}",
        run.access().to_text()
    );
    assert_eq!(run.named("Menu item").parent, None);
}

// ── Names (§3) ──────────────────────────────────────────────────────────

#[test]
fn a_label_you_wrote_beats_every_other_source_of_a_name() {
    let run = Run::start(
        r#"View Main() {
            var q = ""
            Column {
                Button("Visible text") #[a11y_label: "Spoken text", width: 90, height: 30] => 0
                TextField #[bind: q, placeholder: "Placeholder", a11y_label: "Search the shop", width: 200, height: 30]
            }
        }"#,
    );
    assert_eq!(
        run.role(AccessRole::Button).name.as_deref(),
        Some("Spoken text")
    );
    let field = run.role(AccessRole::TextInput);
    assert_eq!(field.name.as_deref(), Some("Search the shop"));
    // The placeholder is not lost; it describes the field instead.
    assert_eq!(field.description.as_deref(), Some("Placeholder"));
}

#[test]
fn a_text_field_without_a_label_is_named_by_its_placeholder() {
    let run = Run::start(
        r#"View Main() {
            var q = "typed"
            TextField #[bind: q, placeholder: "Search", width: 200, height: 30]
        }"#,
    );
    let field = run.role(AccessRole::TextInput);
    assert_eq!(field.name.as_deref(), Some("Search"));
    assert_eq!(field.description, None, "it would only say the name twice");
    assert_eq!(field.value, Some(AccessValue::Text("typed".into())));
}

#[test]
fn a_control_is_named_by_the_text_inside_it_and_that_text_is_not_repeated() {
    let run = Run::start(
        r#"View Main() {
            Column {
                Button("Save") #[width: 80, height: 30] => 0
                Box #[width: 120, height: 40, tap => 0] {
                    Row { Text("Mark") Text("as read") }
                }
            }
        }"#,
    );
    assert_eq!(run.access().nodes.len(), 2, "{}", run.access().to_text());
    assert_eq!(run.access().nodes[0].name.as_deref(), Some("Save"));
    assert_eq!(
        run.access().nodes[1].name.as_deref(),
        Some("Mark as read"),
        "the Text children, joined with a space"
    );
}

#[test]
fn a_switch_checkbox_or_radio_is_named_by_the_label_beside_it_in_its_row() {
    let run = Run::start(
        r#"View Main() {
            var a = true
            var b = false
            var c = "x"
            Column {
                Row { Toggle #[bind: a, width: 52, height: 30] Text("Wi-Fi") }
                Row { Checkbox #[bind: b, width: 24, height: 24] Text("Remember me") }
                Row { RadioButton #[bind: c, value: "x", width: 24, height: 24] Text("Express") }
                Row { Toggle #[bind: a, width: 52, height: 30] }
                Text("Stray")
            }
        }"#,
    );
    let names: Vec<(AccessRole, Option<&str>)> = run
        .access()
        .nodes
        .iter()
        .filter(|n| n.role != AccessRole::Label)
        .map(|n| (n.role, n.name.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            (AccessRole::Switch, Some("Wi-Fi")),
            (AccessRole::CheckBox, Some("Remember me")),
            (AccessRole::RadioButton, Some("Express")),
            // The row has no text of its own, and a label in another row is
            // not its label.
            (AccessRole::Switch, None),
        ]
    );
    assert!(
        run.access().to_text().contains("Switch (unnamed)"),
        "{}",
        run.access().to_text()
    );
}

/// The text that names a switch, checkbox or radio button is part of its name
/// and not a node of its own, as the text inside a button is: left in, a
/// reader would say "Wi-Fi" twice.
#[test]
fn a_label_that_names_a_control_is_not_read_twice() {
    let run = Run::start(
        r#"View Main() {
            var a = true
            var c = "x"
            Column {
                Row { Toggle #[bind: a, width: 52, height: 30] Text("Wi-Fi") Text("second") }
                Row { RadioButton #[bind: c, value: "x", width: 24, height: 24] Text("Express") }
                Row { Toggle #[bind: a, width: 52, height: 30] }
                Text("Wi-Fi")
            }
        }"#,
    );
    let summary: Vec<(AccessRole, &str)> = run
        .access()
        .nodes
        .iter()
        .map(|n| (n.role, n.name.as_deref().unwrap_or("-")))
        .collect();
    assert_eq!(
        summary,
        [
            (AccessRole::Switch, "Wi-Fi"),
            // Only the label that named the control is taken in; a second
            // `Text` beside it is still a label of its own.
            (AccessRole::Label, "second"),
            (AccessRole::RadioButton, "Express"),
            (AccessRole::Switch, "-"),
            // A `Text` that is not beside a control stays what it was, even
            // with the same words.
            (AccessRole::Label, "Wi-Fi"),
        ],
        "{}",
        run.access().to_text()
    );
    // Every node's parent is still a node of the tree: removing the label
    // left nothing pointing at it.
    let tree = run.access();
    assert!(
        tree.nodes
            .iter()
            .all(|n| n.parent.is_none_or(|p| tree.node(p).is_some()))
    );
}

#[test]
fn a_label_is_reactive() {
    let mut run = Run::start(
        r#"View Main() {
            var count = 3
            Column {
                Button("Inbox") #[a11y_label: "{count} unread", width: 80, height: 30] => count = count + 1
            }
        }"#,
    );
    assert_eq!(
        run.role(AccessRole::Button).name.as_deref(),
        Some("3 unread")
    );
    let id = run.role(AccessRole::Button).id;
    run.ask(id, AccessAction::Press);
    assert_eq!(
        run.role(AccessRole::Button).name.as_deref(),
        Some("4 unread")
    );
}

#[test]
fn a_hidden_element_takes_its_subtree_out_of_the_tree() {
    let run = Run::start(
        r#"View Main() {
            Column {
                Image("hero.png") #[width: 100, height: 50, a11y_hidden: true]
                Row #[a11y_hidden: true] {
                    Button("Gone") #[width: 80, height: 30] => 0
                    Text("Also gone")
                }
                Text("Kept")
            }
        }"#,
    );
    let names: Vec<_> = run
        .access()
        .nodes
        .iter()
        .map(|n| n.name.as_deref().unwrap_or("?"))
        .collect();
    assert_eq!(names, ["Kept"], "{}", run.access().to_text());
}

fn names(run: &Run) -> Vec<&str> {
    run.access()
        .nodes
        .iter()
        .filter_map(|n| n.name.as_deref())
        .collect()
}

#[test]
fn an_overlay_written_in_a_hidden_element_is_not_in_the_tree() {
    let mut run = Run::start(
        r#"View Main() {
            var secret = true
            Column {
                Column #[a11y_hidden: secret] {
                    for word in ["Delete"] {
                        Overlay #[modal: true, a11y_label: "Confirm"] {
                            Button(word) #[width: 80, height: 30] => 0
                            Overlay #[modal: false] { Text("Nested") }
                        }
                    }
                }
                Overlay #[modal: false] { Text("Kept") }
            }
        }"#,
    );
    assert_eq!(names(&run), ["Kept"], "{}", run.access().to_text());

    // It comes back with the element.
    let secret = run.interp.var_signal(&Symbol::intern("secret")).unwrap();
    run.interp.write_var(secret, Value::Bool(false));
    run.render(true);
    assert_eq!(run.named("Delete").role, AccessRole::Button);
    assert_eq!(run.named("Confirm").role, AccessRole::Dialog);
    run.named("Nested");
}

#[test]
fn an_overlay_stays_hidden_when_its_hidden_element_is_scrolled_out_of_sight() {
    let run = Run::start(
        r#"View Main() {
            ScrollView #[width: 200, height: 100] {
                Column {
                    Row #[height: 400] {}
                    Column #[a11y_hidden: true] {
                        Overlay #[modal: false] { Text("Gone") }
                    }
                }
            }
        }"#,
    );
    assert!(!names(&run).contains(&"Gone"), "{}", run.access().to_text());
}

#[test]
fn a_hidden_navigation_container_hides_its_screens_and_their_overlays() {
    for src in [
        r#"View Main() {
            var tab = "home"
            Column {
                NavHost(active: tab) #[width: 300, height: 200, a11y_hidden: true] {
                    tab "home" { Text("Welcome") Overlay #[modal: false] { Text("Tip") } }
                }
                Text("Kept")
            }
        }"#,
        r#"View Main() {
            var path = "/"
            Column {
                NavStack(path: path) #[width: 300, height: 200, a11y_hidden: true] {
                    route "/" { Text("Welcome") Overlay #[modal: false] { Text("Tip") } }
                }
                Text("Kept")
            }
        }"#,
    ] {
        let run = Run::start(src);
        assert_eq!(names(&run), ["Kept"], "{}", run.access().to_text());
    }
}

/// The names under each radio group, with the group's own name.
fn radio_groups(run: &Run) -> Vec<(Option<String>, Vec<String>)> {
    let tree = run.access();
    tree.nodes
        .iter()
        .filter(|n| n.role == AccessRole::RadioGroup)
        .map(|g| {
            let inside = tree
                .nodes
                .iter()
                .filter(|n| n.role == AccessRole::RadioButton)
                .filter(|n| {
                    let mut up = n.parent;
                    while let Some(id) = up {
                        if id == g.id {
                            return true;
                        }
                        up = tree.node(id).and_then(|p| p.parent);
                    }
                    false
                })
                .map(|n| n.name.clone().unwrap_or_default())
                .collect();
            (g.name.clone(), inside)
        })
        .collect()
}

fn owned(groups: &[(Option<&str>, &[&str])]) -> Vec<(Option<String>, Vec<String>)> {
    groups
        .iter()
        .map(|(name, inside)| {
            (
                name.map(String::from),
                inside.iter().map(|s| (*s).to_string()).collect(),
            )
        })
        .collect()
}

#[test]
fn radio_buttons_bound_to_one_var_are_one_group() {
    let run = Run::start(
        r#"View Main() {
            var plan = "free"
            var size = "s"
            Column {
                Column {
                    for p in ["free", "pro"] {
                        Row { RadioButton #[bind: plan, value: p, width: 24, height: 24] Text(p) }
                    }
                }
                Text("Between")
                Row {
                    RadioButton #[bind: size, value: "s", width: 24, height: 24, a11y_label: "Small"]
                    RadioButton #[bind: size, value: "l", width: 24, height: 24, a11y_label: "Large"]
                }
            }
        }"#,
    );
    assert_eq!(
        radio_groups(&run),
        owned(&[(None, &["free", "pro"]), (None, &["Small", "Large"]),]),
        "{}",
        run.access().to_text()
    );
    assert_eq!(run.named("Between").parent, None);
    // Parents precede their children, which the dump relies on.
    let text = run.access().to_text();
    let mut lines = text.lines().skip_while(|l| !l.starts_with("RadioGroup"));
    lines.next();
    assert!(
        lines.next().is_some_and(|l| l.starts_with("  RadioButton")),
        "{text}"
    );
}

#[test]
fn a_radio_group_goes_inside_what_holds_it_and_a_written_one_is_left_alone() {
    let run = Run::start(
        r#"View Main() {
            var a = "x"
            var b = "x"
            Column {
                Box #[a11y_role: list, a11y_label: "Options", width: 200, height: 100] {
                    RadioButton #[bind: a, value: "x", width: 24, height: 24, a11y_label: "One"]
                    RadioButton #[bind: a, value: "y", width: 24, height: 24, a11y_label: "Two"]
                }
                Column #[a11y_role: radio_group, a11y_label: "Written"] {
                    RadioButton #[bind: b, value: "x", width: 24, height: 24, a11y_label: "Three"]
                }
            }
        }"#,
    );
    assert_eq!(
        radio_groups(&run),
        owned(&[(None, &["One", "Two"]), (Some("Written"), &["Three"])]),
        "{}",
        run.access().to_text()
    );
    let inner = run.role(AccessRole::RadioGroup);
    assert_eq!(inner.parent, Some(run.named("Options").id));
}

#[test]
fn two_groups_that_share_their_rows_each_take_their_own_buttons() {
    let run = Run::start(
        r#"View Main() {
            var a = "x"
            var b = "x"
            Column {
                for v in ["x", "y"] {
                    Box #[a11y_role: list_item, a11y_label: "row {v}", width: 200, height: 40] {
                        RadioButton #[bind: a, value: v, width: 24, height: 24, a11y_label: "a{v}"]
                        RadioButton #[bind: b, value: v, width: 24, height: 24, a11y_label: "b{v}"]
                    }
                }
            }
        }"#,
    );
    assert_eq!(
        radio_groups(&run),
        owned(&[(None, &["ax", "ay"]), (None, &["bx", "by"])]),
        "{}",
        run.access().to_text()
    );
}

#[test]
fn the_attributes_are_checked_like_any_other() {
    let parsed = parse(
        r#"View Main() { Column { Button("x") #[a11y_hidden: "yes", a11y_label: 4] => 0 } }"#,
    );
    let mut interp = Interpreter::new();
    interp.load_views(&parsed.views);
    let _ = interp.lower_view(&parsed.views[0], &["Main"]);
    let errors: Vec<String> = interp
        .errors()
        .iter()
        .map(byard_compiler::CompileError::headline)
        .collect();
    assert_eq!(errors.len(), 2, "{errors:?}");
    // And every element takes them: the ones that build their own prop table
    // by hand included.
    let ok = parse(
        r#"View Main() { Column {
            Text("t") #[a11y_label: "x", a11y_hidden: true]
            VectorIcon("i.svg") #[a11y_label: "x"]
            Canvas #[width: 10, height: 10, a11y_label: "chart"] { circle(cx: 5, cy: 5, r: 2) }
            Overlay #[a11y_label: "dialog"] { Text("t") }
            Spacer
        } }"#,
    );
    let mut interp = Interpreter::new();
    interp.load_views(&ok.views);
    let _ = interp.lower_view(&ok.views[0], &["Main"]);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
}

// ── Value and state (§1, §2) ────────────────────────────────────────────

#[test]
fn every_value_control_reports_its_value_and_state() {
    let run = Run::start(CONTROLS);
    assert_eq!(
        run.role(AccessRole::Switch).value,
        Some(AccessValue::Toggled(true))
    );
    assert!(
        !run.role(AccessRole::CheckBox)
            .flags
            .contains(AccessFlags::CHECKED)
    );
    assert!(
        run.role(AccessRole::RadioButton)
            .flags
            .contains(AccessFlags::CHECKED)
    );
    assert_eq!(
        run.role(AccessRole::Slider).value,
        Some(AccessValue::Number {
            value: 0.5,
            min: 0.0,
            max: 1.0,
            step: Some(0.25),
        })
    );
    assert_eq!(
        run.role(AccessRole::TextInput).value,
        Some(AccessValue::Text("hello".into()))
    );
}

#[test]
fn a_checkbox_can_be_mixed_and_a_disabled_control_says_so_and_cannot_be_pressed() {
    let run = Run::start(
        r#"View Main() {
            var on = true
            Column {
                Checkbox #[indeterminate: true, width: 24, height: 24]
                Button("Nope") #[disabled: true, width: 80, height: 30] => on = false
            }
        }"#,
    );
    let mixed = run.role(AccessRole::CheckBox);
    assert!(mixed.flags.contains(AccessFlags::MIXED));
    assert!(
        mixed.actions.is_empty(),
        "a sample with no `bind:` does nothing"
    );
    let button = run.named("Nope");
    assert!(button.flags.contains(AccessFlags::DISABLED));
    assert!(!button.actions.contains(AccessActions::PRESS));
}

#[test]
fn a_scroll_view_reports_its_position_and_how_far_it_can_go() {
    let run = Run::start(
        r"View Main() {
            var y = 30
            ScrollView #[width: 200, height: 100, offset: (0, y)] {
                Column {
                    Box #[width: 100, height: 400] {}
                }
            }
        }",
    );
    let scroll = run.role(AccessRole::ScrollView);
    assert_eq!(
        scroll.value,
        Some(AccessValue::Scroll {
            x: 0.0,
            y: 30.0,
            max_x: 0.0,
            max_y: 300.0
        })
    );
}

#[test]
fn bounds_are_where_the_control_is_drawn_after_scroll_and_transform() {
    let run = Run::start(
        r#"View Main() {
            var y = 20
            Column {
                ScrollView #[width: 200, height: 100, offset: (0, y)] {
                    Column {
                        Box #[width: 100, height: 40, tap => 0] { Text("one") }
                        Box #[width: 100, height: 40, tap => 0] { Text("two") }
                        Box #[width: 100, height: 100]
                    }
                }
                Box #[width: 60, height: 60, translate: (10, 5), scale: 2, origin: (0, 0), tap => 0] {
                    Text("zoomed")
                }
            }
        }"#,
    );
    let one = run.named("one").bounds;
    let two = run.named("two").bounds;
    assert_eq!(
        (one.x, one.y, one.width, one.height),
        (0.0, -20.0, 100.0, 40.0)
    );
    assert_eq!((two.x, two.y), (0.0, 20.0), "scrolled by 20");
    let zoomed = run.named("zoomed").bounds;
    // 100 below the top (the scroll view), moved by the translate and doubled
    // by the scale.
    assert_eq!((zoomed.x, zoomed.y), (10.0, 105.0));
    assert_eq!((zoomed.width, zoomed.height), (120.0, 120.0));
}

// ── The cost (§Cost) ────────────────────────────────────────────────────

#[test]
fn a_frame_that_did_not_ask_builds_no_tree_and_allocates_none() {
    let mut run = Run::lowered(CONTROLS);
    let before = byard_core::access::builds();
    for _ in 0..3 {
        run.render(false);
        assert!(run.frame.access().is_none());
    }
    assert_eq!(
        byard_core::access::builds(),
        before,
        "a frame that never asked for a tree must not start one"
    );
    // Nothing was allocated for one, on the frame or in the interpreter.
    assert_eq!(run.frame.access_capacity(), 0);
    assert_eq!(run.interp.access_scratch_capacity(), 0);

    // The same assertions, to show they are able to fail: one frame that does
    // ask builds a tree and leaves storage behind.
    run.render(true);
    assert!(byard_core::access::builds() > before);
    assert!(run.frame.access_capacity() > 0);
    assert!(run.interp.access_scratch_capacity() > 0);

    // And a frame that stops asking stops building, whatever came before.
    let after = byard_core::access::builds();
    run.render(false);
    run.render(false);
    assert_eq!(byard_core::access::builds(), after);
    assert!(run.frame.access().is_none());
}

#[test]
fn an_idle_app_says_the_same_thing_every_frame() {
    let mut run = Run::start(CONTROLS);
    let first = run.access().content_hash();
    for _ in 0..3 {
        run.render(true);
        assert_eq!(run.access().content_hash(), first);
    }
}

// ── Actions (§5) ────────────────────────────────────────────────────────

#[test]
fn pressing_a_button_node_runs_its_handler() {
    let mut run = Run::start(CONTROLS);
    assert_eq!(run.var("wifi"), Value::Bool(true));
    let id = run.named("Save").id;
    run.ask(id, AccessAction::Press);
    assert_eq!(run.var("wifi"), Value::Bool(false), "the handler ran");
    // The same press works on a switch, a checkbox and a radio button: every
    // control already handles a tap.
    let id = run.role(AccessRole::CheckBox).id;
    run.ask(id, AccessAction::Press);
    assert_eq!(run.var("agree"), Value::Bool(true));
}

#[test]
fn setting_a_slider_node_writes_its_var() {
    let mut run = Run::start(CONTROLS);
    let id = run.role(AccessRole::Slider).id;
    run.ask(id, AccessAction::SetNumber(0.3));
    assert_eq!(
        run.var("volume"),
        Value::Float(0.3),
        "exactly, not as an f32"
    );
    run.ask(id, AccessAction::SetNumber(0.5));
    run.ask(id, AccessAction::Increment);
    assert_eq!(run.var("volume"), Value::Float(0.75));
    run.ask(id, AccessAction::Increment);
    assert_eq!(run.var("volume"), Value::Float(1.0), "stops at the end");
    run.ask(id, AccessAction::Decrement);
    assert_eq!(run.var("volume"), Value::Float(0.75));
    assert_eq!(
        run.role(AccessRole::Slider).value,
        Some(AccessValue::Number {
            value: 0.75,
            min: 0.0,
            max: 1.0,
            step: Some(0.25)
        })
    );
}

#[test]
fn setting_a_text_field_node_writes_its_var() {
    let mut run = Run::start(CONTROLS);
    let id = run.role(AccessRole::TextInput).id;
    run.ask(id, AccessAction::SetText("shoes".into()));
    assert_eq!(run.var("q"), Value::Str("shoes".into()));
    assert_eq!(
        run.role(AccessRole::TextInput).value,
        Some(AccessValue::Text("shoes".into()))
    );
}

#[test]
fn focusing_a_node_moves_the_routers_focus_there() {
    let mut run = Run::start(CONTROLS);
    assert_eq!(run.access().focus, None);
    let field = run.role(AccessRole::TextInput).id;
    let checkbox = run.role(AccessRole::CheckBox).id;
    assert!(
        run.access()
            .node(field)
            .unwrap()
            .flags
            .contains(AccessFlags::FOCUSABLE)
    );

    run.ask(checkbox, AccessAction::Focus);
    assert_eq!(run.access().focus, Some(checkbox));
    assert!(
        run.access()
            .node(checkbox)
            .unwrap()
            .flags
            .contains(AccessFlags::FOCUSED)
    );

    run.ask(field, AccessAction::Focus);
    assert_eq!(run.access().focus, Some(field));
    assert!(
        !run.access()
            .node(checkbox)
            .unwrap()
            .flags
            .contains(AccessFlags::FOCUSED)
    );
}

#[test]
fn a_request_for_something_that_cannot_be_focused_changes_nothing() {
    let mut run = Run::start(CONTROLS);
    let field = run.role(AccessRole::TextInput).id;
    run.ask(field, AccessAction::Focus);
    // A label offers no focus action, so there is nothing to send; and an id
    // the router never registered is refused by the router itself.
    let label = run.role(AccessRole::Label).id;
    assert_eq!(
        AccessRequest {
            target: label,
            action: AccessAction::Focus
        }
        .to_events(run.access(), 0)
        .len(),
        0
    );
    let forged = byard_core::InputEvent {
        surface: byard_core::SurfaceId::MAIN,
        kind: byard_core::EventKind::AccessFocus,
        pos: (0.0, 0.0),
        delta: (0.0, 0.0),
        payload: Some(byard_core::InputPayload::Element(label.0)),
        time_ms: 0,
        mods: byard_core::KeyModifiers::default(),
        ..byard_core::InputEvent::default()
    };
    run.interp.dispatch_events(&[forged]);
    run.render(true);
    assert_eq!(run.access().focus, Some(field));
}

#[test]
fn scrolling_a_node_into_view_scrolls_its_scroll_view() {
    let mut run = Run::start(
        r#"View Main() {
            var y = 0
            ScrollView #[width: 200, height: 100, offset: (0, y)] {
                Column {
                    Box #[width: 100, height: 40, tap => 0] { Text("a") }
                    Box #[width: 100, height: 40, tap => 0] { Text("b") }
                    Box #[width: 100, height: 40, tap => 0] { Text("c") }
                }
            }
        }"#,
    );
    let c = run.named("c");
    assert!(c.actions.contains(AccessActions::SCROLL_INTO_VIEW));
    assert!(
        !run.role(AccessRole::ScrollView)
            .actions
            .contains(AccessActions::SCROLL_INTO_VIEW)
    );
    // Row c runs from 80 to 120 in a view 100 tall.
    let id = c.id;
    run.ask(id, AccessAction::ScrollIntoView);
    assert_eq!(run.var("y"), Value::Int(20));
    assert_eq!(run.named("c").bounds.y, 60.0);
}

#[test]
fn a_multiline_field_says_so_and_a_single_line_one_does_not() {
    let multi = |attrs: &str| {
        let run = Run::start(&format!(
            r#"View Main() {{
                var q = ""
                TextField #[bind: q, placeholder: "Notes", width: 200{attrs}]
            }}"#
        ));
        // The dump shows the flag, which is how a person reads it.
        run.access().to_text().contains("multiline")
    };
    assert!(multi(", lines: 3"));
    assert!(multi(", min_lines: 2, max_lines: 5"));
    assert!(!multi(""));
    assert!(!multi(", lines: 1"));
}

// ── Native and platform views (RFC-0069 §8) ────────────────────────────

/// What the described view was told, and how often it was asked.
static DESCRIBED_ACTIONS: std::sync::Mutex<Vec<AccessAction>> = std::sync::Mutex::new(Vec::new());
static DESCRIBED_ASKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A native view with bars: two children of its own, each where it draws.
#[derive(Default)]
struct Described;

impl byard_core::render::NativeProps for Described {}

impl byard_core::render::NativeView for Described {
    fn render(
        &mut self,
        _layout: byard_core::render::Layout,
        _cx: &mut byard_core::render::RenderCtx<'_>,
    ) {
    }

    fn accessibility(
        &self,
        layout: byard_core::render::Layout,
    ) -> Option<byard_core::access::NativeAccessible> {
        use byard_core::access::{AccessRole, NativeAccessible};
        DESCRIBED_ASKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let [x, y, w, h] = layout.rect;
        Some(
            NativeAccessible::new(AccessRole::Image)
                .with_label("bars from the view")
                .with_child(
                    byard_core::frame::Rect::new(x, y, w / 2.0, h),
                    NativeAccessible::new(AccessRole::Image).with_label("first"),
                )
                .with_child(
                    byard_core::frame::Rect::new(x + w / 2.0, y, w / 2.0, h),
                    NativeAccessible::new(AccessRole::Image).with_label("second"),
                ),
        )
    }

    fn on_access_action(&mut self, action: AccessAction) {
        DESCRIBED_ACTIONS.lock().unwrap().push(action);
    }
}

impl byard_core::render::NativeViewMeta for Described {
    const INFO: byard_core::render::NativeViewInfo = byard_core::render::NativeViewInfo {
        name: "DescribedProbe",
        props: &[],
        events: &[],
        commands: &[],
    };

    fn create() -> Box<dyn byard_core::render::NativeView> {
        Box::new(Self)
    }
}

#[test]
fn a_native_view_describes_itself_and_hears_the_actions_on_its_nodes() {
    use byard_core::access::AccessForeign;
    use byard_core::render::registry::register;

    register::<Described>();
    let mut run = Run::start(
        r#"View Main() { Column { DescribedProbe #[a11y_label: "Chart", width: 100, height: 60] } }"#,
    );
    let chart = run.named("Chart");
    assert_eq!(
        chart.role,
        AccessRole::Image,
        "the view's role, where the element declared none"
    );
    assert!(matches!(chart.foreign, Some(AccessForeign::Native(_))));
    let chart_id = chart.id;
    let text = run.access().to_text();
    assert!(text.contains("first") && text.contains("second"), "{text}");
    let first = run.named("first");
    assert_eq!(first.parent, Some(chart_id), "{text}");
    assert!(
        first.id.0 >= 1 << 30,
        "a view's child gets an id no element uses: {}",
        first.id.0
    );
    assert_eq!(first.bounds.width, 50.0);
    assert_eq!(first.bounds.height, 60.0);
    let first_id = first.id;

    run.ask(first_id, AccessAction::Press);
    assert_eq!(
        *DESCRIBED_ACTIONS.lock().unwrap(),
        [AccessAction::Press],
        "the view hears the action of the node it described"
    );
}

#[test]
fn a_view_describes_nothing_to_a_frame_that_asked_for_no_tree() {
    use byard_core::render::registry::register;

    register::<Described>();
    let mut run = Run::lowered(
        r#"View Main() { Column { DescribedProbe #[a11y_label: "Chart", width: 100, height: 60] } }"#,
    );
    let before = DESCRIBED_ASKS.load(std::sync::atomic::Ordering::Relaxed);
    run.render(false);
    assert_eq!(
        DESCRIBED_ASKS.load(std::sync::atomic::Ordering::Relaxed),
        before,
        "no tree is built, so the view is never asked"
    );
    assert_eq!(run.interp.access_scratch_capacity(), 0);
    run.render(true);
    assert!(DESCRIBED_ASKS.load(std::sync::atomic::Ordering::Relaxed) > before);
}

#[test]
fn a_platform_view_is_a_group_in_the_tree_and_focus_moves_into_and_out_of_it() {
    use byard_core::access::AccessForeign;
    use byard_core::platform::{EventKind, InputEvent, InputPayload};
    use byard_core::relay::InputSender;
    use byard_core::render::PlatformViewChange;
    use byard_core::render::{
        Host, NativeProps, PlatformView, PlatformViewError, PlatformViewInfo, PlatformViewMeta,
    };
    struct Probe;
    impl NativeProps for Probe {}
    impl PlatformView for Probe {
        fn create(&mut self, _: &mut Host<'_>) -> Result<(), PlatformViewError> {
            Ok(())
        }
    }
    impl PlatformViewMeta for Probe {
        const INFO: PlatformViewInfo = PlatformViewInfo {
            name: "A11yPlatformProbe",
            props: &[],
            events: &[],
            commands: &[],
        };
        fn create() -> Box<dyn PlatformView> {
            Box::new(Self)
        }
    }
    byard_core::render::platform::register::<Probe>();
    let mut run = Run::lowered(
        r#"View Main() {
            Column {
                A11yPlatformProbe #[a11y_label: "page", width: 200, height: 100]
                Button("After") #[width: 80, height: 30] => 0
            }
        }"#,
    );
    run.render(true);
    let page = run.named("page");
    assert_eq!(page.role, AccessRole::Group);
    assert!(page.flags.contains(AccessFlags::FOCUSABLE));
    assert_eq!(page.actions, AccessActions::FOCUS);
    let view = match page.foreign {
        Some(AccessForeign::Platform(view)) => view,
        other => panic!("platform view expected, got {other:?}"),
    };
    let page_id = page.id;
    let after = run.named("After").id;
    assert!(
        run.access()
            .to_text()
            .contains("platform view Group \"page\""),
        "{}",
        run.access().to_text()
    );

    let changes = byard_core::relay::PlatformChangeSender::new();
    let (input, _input_rx) = crossbeam_channel::unbounded();
    run.interp
        .set_platform_channels(changes.clone(), InputSender::new(input));
    // The OS view is asked for on the first frame drawn with a channel to ask
    // through, so that frame comes before any focus can reach it.
    run.render(true);
    assert!(
        matches!(changes.drain().as_slice(), [PlatformViewChange::Create { view: v, .. }] if *v == view)
    );

    // A reader focuses the platform view: Byard's focus follows, and the OS
    // view is told to take it.
    run.ask(page_id, AccessAction::Focus);
    assert_eq!(run.interp.router.focused(), Some(page_id.0));
    assert!(
        matches!(changes.drain().as_slice(), [PlatformViewChange::Focus { view: v, .. }] if *v == view)
    );

    // The OS view lets Tab go: focus leaves it for the next stop, and it is
    // told to let go.
    run.interp.dispatch_events(&[InputEvent {
        kind: EventKind::PlatformFocus,
        payload: Some(InputPayload::PlatformFocus {
            view,
            change: byard_core::PlatformFocusChange::LeftForward,
        }),
        ..InputEvent::default()
    }]);
    // The OS view hears it at the next frame, as it heard the focus.
    run.render(true);
    assert_eq!(run.interp.router.focused(), Some(after.0));
    assert!(
        matches!(changes.drain().as_slice(), [PlatformViewChange::Blur { view: v }] if *v == view)
    );
}
