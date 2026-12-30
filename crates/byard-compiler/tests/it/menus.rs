//! Menus (RFC-0071 §3): the description a program's `MenuBar` and
//! `ContextMenu` build, the shortcuts a `MenuItem` binds, the commands a
//! platform sends back, and the reactive updates while a menu is open.

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;
use byard_core::menu::{MenuChange, MenuCommand, MenuEntry, MenuItemId, MenuRole};
use byard_core::{EventKind, InputEvent, InputPayload, KeyModifiers, SurfaceId};

/// A program running headlessly in one window, with the menus it built.
struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    frame: RenderFrame,
    t: u64,
}

impl App {
    fn start(source: &str) -> Self {
        Self::start_with(source, false)
    }

    fn start_with(source: &str, native: bool) -> Self {
        let parsed = parse(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let checked: Vec<_> = byard_compiler::infer::check_views(&parsed.views)
            .errors
            .into_iter()
            .filter(|d| !d.is_warning())
            .collect();
        assert!(checked.is_empty(), "the type checker: {checked:?}");
        let mut interp = Interpreter::new();
        interp.set_native_menus(native);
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

    fn texts(&self) -> Vec<String> {
        self.frame.texts().iter().map(|t| t.text.clone()).collect()
    }

    /// The accessibility tree of the next frame, as text.
    fn access_text(&mut self) -> String {
        let mut frame = RenderFrame::new();
        frame.set_access_wanted(true);
        self.interp.render(&self.tree, &mut frame, 400.0, 600.0);
        frame
            .access()
            .map(byard_core::access::AccessTree::to_text)
            .unwrap_or_default()
    }

    /// A primary click at `pos`, down and up.
    fn click(&mut self, pos: (f32, f32)) {
        self.t += 10;
        let down = InputEvent {
            surface: SurfaceId::MAIN,
            kind: EventKind::PointerDown,
            pos,
            delta: (0.0, 0.0),
            payload: None,
            time_ms: self.t,
            mods: KeyModifiers::default(),
            ..InputEvent::default()
        };
        let mut up = down.clone();
        up.kind = EventKind::PointerUp;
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
            ..InputEvent::default()
        };
        let mut up = down.clone();
        up.kind = EventKind::KeyUp;
        self.send(&[down, up]);
    }

    /// A secondary press at `pos`, as a host sends it.
    fn right_click(&mut self, pos: (f32, f32)) {
        self.t += 10;
        let down = InputEvent {
            surface: SurfaceId::MAIN,
            kind: EventKind::PointerDown,
            pos,
            delta: (0.0, 0.0),
            payload: Some(InputPayload::Bool(true)),
            time_ms: self.t,
            mods: KeyModifiers::default(),
            ..InputEvent::default()
        };
        let mut up = down.clone();
        up.kind = EventKind::PointerUp;
        up.payload = None;
        self.send(&[down, up]);
    }

    fn command(&mut self, command: MenuCommand) {
        self.t += 10;
        self.send(&[InputEvent {
            surface: SurfaceId::MAIN,
            kind: EventKind::MenuCommand,
            pos: (0.0, 0.0),
            delta: (0.0, 0.0),
            payload: Some(InputPayload::Menu(command)),
            time_ms: self.t,
            mods: KeyModifiers::default(),
            ..InputEvent::default()
        }]);
    }

    fn changes(&mut self) -> Vec<MenuChange> {
        self.interp.take_menu_changes()
    }

    fn bar(&self) -> &byard_core::MenuBarDesc {
        self.interp
            .menu_bar(SurfaceId::MAIN)
            .expect("a menu bar was built")
    }

    /// The item with this label, wherever it is.
    fn item(&self, label: &str) -> &byard_core::MenuItemDesc {
        fn find<'a>(entries: &'a [MenuEntry], label: &str) -> Option<&'a byard_core::MenuItemDesc> {
            for entry in entries {
                match entry {
                    MenuEntry::Item(item) if item.label == label => return Some(item),
                    MenuEntry::Submenu(menu) => {
                        if let Some(found) = find(&menu.entries, label) {
                            return Some(found);
                        }
                    }
                    MenuEntry::Item(_) | MenuEntry::Separator => {}
                }
            }
            None
        }
        self.bar()
            .menus
            .iter()
            .find_map(|m| find(&m.entries, label))
            .unwrap_or_else(|| panic!("no item labelled {label}: {:?}", self.bar()))
    }
}

const BAR: &str = r#"
View Main() {
    var can_close = false
    var pinned = true
    var title = "File"
    MenuBar {
        Menu(title) {
            MenuItem("New Tab") #[shortcut: "mod+t"] => { }
            MenuItem("Close Tab") #[shortcut: "mod+w", enabled: can_close] => { }
            Separator
            Menu("Zoom") {
                MenuItem("Zoom In") #[shortcut: "mod+="] => { }
            }
        }
        Menu("View") {
            MenuItem("Pin") #[checked: pinned] => { pinned = !pinned }
        }
    }
}
"#;

#[test]
fn a_menu_bar_is_a_title_per_menu_and_an_entry_per_item() {
    let app = App::start(BAR);
    let bar = app.bar();
    assert_eq!(bar.menus.len(), 2);
    assert_eq!(bar.menus[0].title, "File");
    assert_eq!(bar.menus[1].title, "View");
    assert_eq!(app.item("New Tab").shortcut.as_ref().unwrap().label(), {
        let chord = byard_core::KeyChord::parse("mod+t").unwrap();
        chord.label()
    });
    assert!(app.item("New Tab").enabled);
    assert!(
        !app.item("Close Tab").enabled,
        "enabled: can_close is false"
    );
    assert_eq!(app.item("Pin").checked, Some(true));
    let separators = app
        .bar()
        .menus
        .iter()
        .flat_map(|m| &m.entries)
        .filter(|e| matches!(e, MenuEntry::Separator))
        .count();
    assert_eq!(separators, 1);
}

#[test]
fn a_menu_item_updates_reactively_and_the_change_is_sent() {
    let mut app = App::start(BAR);
    app.changes();
    app.set("can_close", Value::Bool(true));
    assert!(app.item("Close Tab").enabled);
    let sent = app.changes();
    assert!(
        sent.iter().any(|c| matches!(c, MenuChange::SetMenuBar { bar: Some(bar), .. } if bar.menus[0].entries.iter().any(|e| matches!(e, MenuEntry::Item(i) if i.label == "Close Tab" && i.enabled)))),
        "{sent:?}"
    );

    app.set("pinned", Value::Bool(false));
    assert_eq!(app.item("Pin").checked, Some(false));

    app.set("title", Value::Str("Document".to_string()));
    assert_eq!(app.bar().menus[0].title, "Document");

    // An unchanged bar sends nothing.
    app.changes();
    app.send(&[]);
    assert_eq!(app.changes(), Vec::new());
}

#[test]
fn a_menu_items_shortcut_fires_with_the_menu_closed() {
    let mut app = App::start(
        r#"
View Main() {
    var hits = 0
    MenuBar {
        Menu("File") {
            MenuItem("Hit") #[shortcut: "mod+t"] => { hits = hits + 1 }
        }
    }
}
"#,
    );
    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Int(1));
    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Int(2));
}

#[test]
fn a_menu_items_shortcut_stops_when_its_menu_unmounts() {
    let mut app = App::start(
        r#"
View Main() {
    var shown = true
    var hits = 0
    when shown {
        MenuBar {
            Menu("File") {
                MenuItem("Hit") #[shortcut: "mod+t"] => { hits = hits + 1 }
            }
        }
    }
}
"#,
    );
    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Int(1));
    app.set("shown", Value::Bool(false));
    app.key("mod+t");
    assert_eq!(app.var("hits"), Value::Int(1), "unmounted, it stops");
}

#[test]
fn a_menu_command_runs_the_items_action_by_id() {
    let mut app = App::start(
        r#"
View Main() {
    var hits = 0
    MenuBar {
        Menu("File") {
            MenuItem("Hit") => { hits = hits + 1 }
        }
    }
}
"#,
    );
    let id = app.item("Hit").id;
    app.command(MenuCommand::Activate(id));
    assert_eq!(app.var("hits"), Value::Int(1));
    // An id nobody owns runs nothing.
    app.command(MenuCommand::Activate(MenuItemId(u32::MAX)));
    assert_eq!(app.var("hits"), Value::Int(1));
}

#[test]
fn a_disabled_item_does_not_run_from_its_command() {
    let mut app = App::start(
        r#"
View Main() {
    var on = false
    var hits = 0
    MenuBar {
        Menu("File") {
            MenuItem("Hit") #[enabled: on] => { hits = hits + 1 }
        }
    }
}
"#,
    );
    let id = app.item("Hit").id;
    app.command(MenuCommand::Activate(id));
    assert_eq!(app.var("hits"), Value::Int(0));
    app.set("on", Value::Bool(true));
    app.command(MenuCommand::Activate(id));
    assert_eq!(app.var("hits"), Value::Int(1));
}

#[test]
fn an_edit_command_reaches_the_focused_text_field() {
    let mut app = App::start(
        r#"
View Main() {
    var q: Str = "hello"
    Column #[width: 300, height: 100] {
        TextField #[bind: q, autofocus: true, width: 200, height: 40]
    }
}
"#,
    );
    app.command(MenuCommand::Edit(byard_core::EditCommand::SelectAll));
    app.t += 10;
    app.send(&[InputEvent {
        surface: SurfaceId::MAIN,
        kind: EventKind::TextInput,
        pos: (0.0, 0.0),
        delta: (0.0, 0.0),
        payload: Some(InputPayload::Key("!".to_string())),
        time_ms: app.t,
        mods: KeyModifiers::default(),
        ..InputEvent::default()
    }]);
    assert_eq!(
        app.var("q"),
        Value::Str("!".to_string()),
        "the selection was replaced"
    );
}

#[test]
fn a_role_is_read_from_the_item() {
    let app = App::start(
        r#"
View Main() {
    MenuBar {
        Menu("Edit") {
            MenuItem("Copy") #[role: copy] => { }
        }
    }
}
"#,
    );
    assert_eq!(app.item("Copy").role, Some(MenuRole::Copy));
}

#[test]
fn a_secondary_press_opens_the_context_menu_at_the_pointer() {
    let mut app = App::start_with(
        r#"
View Main() {
    Column #[width: 200, height: 100] {
        ContextMenu {
            MenuItem("Duplicate") => { }
            MenuItem("Pin") #[checked: true] => { }
            Separator
            Menu("More") {
                MenuItem("Close") => { }
            }
        }
    }
}
"#,
        true,
    );
    app.changes();
    app.right_click((20.0, 30.0));
    let sent = app.changes();
    let open = sent
        .iter()
        .find_map(|c| match c {
            MenuChange::OpenContextMenu { surface, pos, menu } => Some((*surface, *pos, menu)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no context menu opened: {sent:?}"));
    assert_eq!(open.0, SurfaceId::MAIN);
    assert_eq!(open.1, (20.0, 30.0), "at the pointer");
    assert_eq!(open.2.entries.len(), 4);
    assert_eq!(app.interp.context_menu_surface(), Some(SurfaceId::MAIN));
}

#[test]
fn an_open_context_menu_is_updated_when_its_items_change() {
    let mut app = App::start_with(
        r#"
View Main() {
    var pinned = false
    Column #[width: 200, height: 100] {
        ContextMenu {
            MenuItem("Pin") #[checked: pinned] => { pinned = !pinned }
        }
    }
}
"#,
        true,
    );
    app.right_click((10.0, 10.0));
    app.changes();
    app.set("pinned", Value::Bool(true));
    let sent = app.changes();
    assert!(
        sent.iter().any(|c| matches!(c, MenuChange::UpdateContextMenu { menu, .. }
            if menu.entries.iter().any(|e| matches!(e, MenuEntry::Item(i) if i.checked == Some(true))))),
        "{sent:?}"
    );
}

#[test]
fn choosing_an_item_closes_the_open_context_menu() {
    let mut app = App::start_with(
        r#"
View Main() {
    var hits = 0
    Column #[width: 200, height: 100] {
        ContextMenu {
            MenuItem("Run") => { hits = hits + 1 }
        }
    }
}
"#,
        true,
    );
    app.right_click((10.0, 10.0));
    let id = app
        .changes()
        .into_iter()
        .find_map(|c| match c {
            MenuChange::OpenContextMenu { menu, .. } => match &menu.entries[0] {
                MenuEntry::Item(i) => Some(i.id),
                _ => None,
            },
            _ => None,
        })
        .expect("an item id");
    app.command(MenuCommand::Activate(id));
    assert_eq!(app.var("hits"), Value::Int(1));
    assert_eq!(app.interp.context_menu_surface(), None);
    assert!(
        app.changes()
            .iter()
            .any(|c| matches!(c, MenuChange::CloseContextMenu { .. }))
    );
}

const DRAWN: &str = r#"
View Main() {
    var hits = 0
    MenuBar {
        Menu("File") {
            MenuItem("Open") => { hits = hits + 1 }
            Separator
            MenuItem("Quit") => { }
        }
    }
    Text("body")
}
"#;

#[test]
fn a_drawn_menu_bar_is_a_row_of_titles_with_a_dropdown() {
    let mut app = App::start(DRAWN);
    assert!(
        app.texts().contains(&"File".to_string()),
        "{:?}",
        app.texts()
    );
    assert!(
        !app.texts().contains(&"Open".to_string()),
        "the menu is closed"
    );
    // The title sits in the 30 px bar, after its 6 px bar padding and 8 px
    // title padding.
    app.click((20.0, 15.0));
    assert!(
        app.texts().contains(&"Open".to_string()),
        "{:?}",
        app.texts()
    );
    // The dropdown starts under the bar: 4 px padding, then the first 28 px
    // item.
    app.click((30.0, 44.0));
    assert_eq!(app.var("hits"), Value::Int(1));
    assert!(
        !app.texts().contains(&"Open".to_string()),
        "choosing an item closes the menu: {:?}",
        app.texts()
    );
}

/// Each drawn menu keeps an undrawn model of its items. Paint used to skip it
/// without stepping past its layout leaf, so from the first menu on every
/// node was painted at the rect of the one before it: a second title came out
/// 0x0 and the text under the bar was drawn inside it.
#[test]
fn nodes_after_a_drawn_menu_keep_their_own_rects() {
    let mut app = App::start(
        r#"
View Main() {
    MenuBar {
        Menu("File") { MenuItem("New") }
        Menu("View") { MenuItem("Pin") }
        Menu("Help") { MenuItem("About") }
    }
    Text("body")
}
"#,
    );
    let text = app.access_text();
    let line = |needle: &str| {
        text.lines()
            .find(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("no {needle} in {text}"))
            .to_string()
    };
    for title in ["File", "View", "Help"] {
        let menu = line(&format!("Menu \"{title}\""));
        assert!(!menu.ends_with(" 0x0"), "{menu}\n{text}");
    }
    let body = line("\"body\"");
    assert!(
        body.contains("@ 0,30 "),
        "the text sits under the 30 px bar: {body}\n{text}"
    );
}

#[test]
fn switching_titles_replaces_the_open_dropdown() {
    let mut app = App::start(
        r#"
View Main() {
    MenuBar {
        Menu("File") { MenuItem("New") }
        Menu("View") { MenuItem("Pin") }
    }
}
"#,
    );
    app.click((20.0, 15.0));
    assert!(app.texts().iter().any(|s| s == "New"));
    app.click((65.0, 15.0));
    assert!(app.texts().iter().any(|s| s == "Pin"));
    assert!(!app.texts().iter().any(|s| s == "New"));
}

/// Rows a `ScrollView` leaves out are stepped over by their layout size, and
/// a row with a context menu is no bigger for the menu's undrawn model.
#[test]
fn culled_rows_with_context_menus_keep_what_follows_in_place() {
    let mut app = App::start(
        r#"
View Main() {
    Column {
        ScrollView #[height: 100] {
            for i in [1, 2, 3, 4, 5, 6, 7, 8] key i {
                Row #[height: 40] {
                    Text("row {i}")
                    ContextMenu { MenuItem("Copy") }
                }
            }
        }
        Text("after")
    }
}
"#,
    );
    let text = app.access_text();
    let after = text
        .lines()
        .find(|l| l.contains("\"after\""))
        .unwrap_or_else(|| panic!("no after in {text}"));
    assert!(after.contains("@ 0,100 "), "{after}\n{text}");
}

#[test]
fn a_native_host_lays_no_menu_out() {
    let app = App::start_with(DRAWN, true);
    assert!(
        !app.texts().iter().any(|t| t == "File"),
        "the host draws the menu, not the window: {:?}",
        app.texts()
    );
    assert!(app.texts().iter().any(|t| t == "body"), "{:?}", app.texts());
    assert_eq!(app.bar().menus.len(), 1, "but the description is built");
}

#[test]
fn a_drawn_context_menu_opens_at_the_pointer() {
    let mut app = App::start(
        r#"
View Main() {
    var hits = 0
    Column #[width: 200, height: 100] {
        ContextMenu {
            MenuItem("Run") => { hits = hits + 1 }
        }
    }
}
"#,
    );
    app.right_click((20.0, 30.0));
    assert!(
        app.texts().contains(&"Run".to_string()),
        "{:?}",
        app.texts()
    );
    // The menu is at the press: 4 px padding, the item's 28 px.
    app.click((30.0, 44.0));
    assert_eq!(app.var("hits"), Value::Int(1));
}

#[test]
fn a_drawn_context_menu_is_painted_in_the_themes_colours() {
    // The menu asked the theme for roles it spells in camelCase; a role it
    // could not find used to come back black, so the open menu was a black
    // box with black labels. Two reference elements carry the base light
    // scheme's `surfaceContainer` and `onSurface` written by hand.
    let mut app = App::start(
        r#"
View Main() {
    Column #[width: 200, height: 100] {
        Row #[width: 10, height: 10, bg: 0xF1ECF4] { }
        Text("reference") #[color: 0x1C1B1F]
        ContextMenu {
            MenuItem("Run") => { }
        }
    }
}
"#,
    );
    let reference_bg = app.frame.instances()[0].color;
    app.right_click((20.0, 60.0));
    let menu = app
        .frame
        .instances()
        .iter()
        .find(|i| i.radii.iter().all(|r| (r - 8.0).abs() < f32::EPSILON))
        .expect("the open menu's background");
    assert_eq!(menu.color, reference_bg, "the menu is surfaceContainer");
    let color_of = |text: &str| {
        app.frame
            .texts()
            .iter()
            .find(|t| t.text == text)
            .map(|t| t.color)
            .expect(text)
    };
    assert_eq!(
        color_of("Run"),
        color_of("reference"),
        "a label is onSurface"
    );
}

#[test]
fn a_submenu_in_an_open_menu_is_its_title_then_its_items_indented() {
    // The submenu was one box 26 px high holding its title and its items: the
    // title came out centred and the items spilled out of the menu, which is
    // measured to its content.
    let mut app = App::start(
        r#"
View Main() {
    Column #[width: 300, height: 400] {
        ContextMenu {
            MenuItem("Duplicate") => { }
            Menu("More") {
                MenuItem("One") => { }
                MenuItem("Two") => { }
            }
        }
    }
}
"#,
    );
    app.right_click((20.0, 20.0));
    let at = |text: &str| {
        app.frame
            .texts()
            .iter()
            .find(|t| t.text == text)
            .map(|t| (t.x, t.y))
            .expect(text)
    };
    let (duplicate, more, one, two) = (at("Duplicate"), at("More"), at("One"), at("Two"));
    assert!(
        (more.0 - duplicate.0).abs() < 0.5,
        "the title lines up with the items beside it: {more:?} {duplicate:?}"
    );
    assert!(
        one.0 > more.0 + 8.0,
        "its items are indented: {one:?} {more:?}"
    );
    assert!(more.1 < one.1 && one.1 < two.1, "{more:?} {one:?} {two:?}");
    let menu = app
        .frame
        .instances()
        .iter()
        .find(|i| i.radii.iter().all(|r| (r - 8.0).abs() < f32::EPSILON))
        .expect("the open menu's background");
    let bottom = menu.rect[1] + menu.rect[3];
    assert!(
        two.1 + 16.0 <= bottom,
        "the last item is inside the menu: {two:?}, menu ends at {bottom}"
    );
}

#[test]
fn a_drawn_item_is_greyed_out_when_disabled_and_marked_when_checked() {
    // The guide says `enabled:` greys the item out and `checked:` shows a
    // check mark; the drawn menu did neither, and both follow their
    // expressions while the menu is open.
    let mut app = App::start(
        r#"
View Main() {
    var tabs = 1
    var pinned = false
    Column #[width: 300, height: 400] {
        ContextMenu {
            MenuItem("Close Tab") #[enabled: tabs > 1] => { }
            MenuItem("Pin") #[checked: pinned] => { }
        }
    }
}
"#,
    );
    app.right_click((20.0, 20.0));
    let opacity_of = |app: &App, text: &str| {
        let index = app
            .frame
            .texts()
            .iter()
            .position(|t| t.text == text)
            .expect(text);
        app.frame.composite_opacity(|m| m.text, index)
    };
    assert!(
        opacity_of(&app, "Close Tab") < 0.5,
        "a disabled item is greyed out"
    );
    assert!((opacity_of(&app, "Pin") - 1.0).abs() < f32::EPSILON);
    assert!(
        !app.texts().contains(&"\u{2713}".to_string()),
        "{:?}",
        app.texts()
    );

    app.set("tabs", Value::Int(2));
    app.set("pinned", Value::Bool(true));
    assert!((opacity_of(&app, "Close Tab") - 1.0).abs() < f32::EPSILON);
    assert!(
        app.texts().contains(&"\u{2713}".to_string()),
        "{:?}",
        app.texts()
    );
}

#[test]
fn a_menu_bar_that_unmounts_clears_the_host_bar() {
    let mut app = App::start(
        r#"
View Main() {
    var shown = true
    when shown {
        MenuBar { Menu("File") { MenuItem("New") } }
    }
}
"#,
    );
    app.changes();
    app.set("shown", Value::Bool(false));
    assert!(
        app.changes()
            .iter()
            .any(|c| matches!(c, MenuChange::SetMenuBar { bar: None, .. })),
        "the host is told the bar is gone"
    );
}

#[test]
fn a_drawn_menu_is_in_the_accessibility_tree() {
    let mut app = App::start(DRAWN);
    let text = app.access_text();
    assert!(text.contains("MenuBar"), "{text}");
    assert!(text.contains("Menu \"File\""), "{text}");
    // An item is in the tree once its menu is open.
    app.click((20.0, 15.0));
    let text = app.access_text();
    assert!(text.contains("MenuItem"), "{text}");
}

#[test]
fn menu_key_and_shift_f10_open_the_focused_elements_context_menu() {
    let mut app = App::start(
        r#"
View Main() {
    var hits = 0
    Column #[p: 10] {
        Button("Target") #[width: 100, height: 30] => {}
        ContextMenu {
            MenuItem("Copy") => { hits = hits + 1 }
        }
    }
}
"#,
    );
    let send_raw_key = |app: &mut App, key: &str, mods: KeyModifiers| {
        app.t += 10;
        let down = InputEvent {
            surface: SurfaceId::MAIN,
            kind: EventKind::KeyDown,
            pos: (0.0, 0.0),
            delta: (0.0, 0.0),
            payload: Some(InputPayload::Key(key.to_string())),
            time_ms: app.t,
            mods,
            ..InputEvent::default()
        };
        let mut up = down.clone();
        up.kind = EventKind::KeyUp;
        app.send(&[down, up]);
    };

    // Focus the button via Tab, then press ContextMenu key.
    app.key("Tab");
    send_raw_key(&mut app, "ContextMenu", KeyModifiers::default());
    assert!(
        app.texts().contains(&"Copy".to_string()),
        "ContextMenu key should open the menu: {:?}",
        app.texts()
    );
    app.key("Escape");
    assert!(
        !app.texts().contains(&"Copy".to_string()),
        "Escape should close it"
    );
    // Shift+F10 opens it too.
    send_raw_key(
        &mut app,
        "F10",
        KeyModifiers {
            shift: true,
            ..KeyModifiers::default()
        },
    );
    assert!(
        app.texts().contains(&"Copy".to_string()),
        "Shift+F10 should open the menu: {:?}",
        app.texts()
    );
}

#[test]
fn a_context_menu_in_a_window_opens_as_a_popup_surface() {
    let src = r#"
View Main() {
    Window #[title: "app", width: 400, height: 300] {
        Column #[width: 200, height: 100] {
            ContextMenu {
                MenuItem("Inspect") => {}
            }
        }
    }
}
"#;
    let parsed = parse(src);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let mut interp = Interpreter::new();
    interp.enable_surfaces();
    interp.set_default_namespace("test-app");
    interp.set_default_window_title("test-app");
    interp.set_native_menus(false);
    interp.load_views(&parsed.views);
    let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
    let root = byard_compiler::parser::ast::root_view(&parsed.views).unwrap();
    let tree = interp.lower_view(root, &known);
    assert!(interp.errors().is_empty(), "{:?}", interp.errors());
    let mut out = Vec::new();
    interp.tick();
    interp.render_surfaces(&tree, &mut RenderFrame::new, &mut out);
    let _ = interp.take_surface_changes();

    let win = interp.surface_ids()[0];
    interp.dispatch_events(&[
        InputEvent {
            surface: win,
            kind: EventKind::PointerMove,
            pos: (45.0, 60.0),
            delta: (0.0, 0.0),
            payload: None,
            mods: KeyModifiers::default(),
            time_ms: 1,
            ..InputEvent::default()
        },
        InputEvent {
            surface: win,
            kind: EventKind::PointerDown,
            pos: (45.0, 60.0),
            delta: (0.0, 0.0),
            payload: Some(InputPayload::Bool(true)),
            mods: KeyModifiers::default(),
            time_ms: 2,
            ..InputEvent::default()
        },
        InputEvent {
            surface: win,
            kind: EventKind::PointerUp,
            pos: (45.0, 60.0),
            delta: (0.0, 0.0),
            payload: None,
            mods: KeyModifiers::default(),
            time_ms: 3,
            ..InputEvent::default()
        },
    ]);
    interp.tick();
    out.clear();
    interp.render_surfaces(&tree, &mut RenderFrame::new, &mut out);
    let changes = interp.take_surface_changes();
    let popup_id = changes
        .iter()
        .find_map(|c| match c {
            byard_core::SurfaceChange::Create { id, spec }
                if spec.kind == byard_core::SurfaceKind::Popup =>
            {
                let p = spec.popup.expect("popup spec");
                assert_eq!(p.parent, win);
                assert_eq!(p.anchor_rect, byard_core::surface::Rect::new(45, 60, 1, 0));
                assert!(p.grab);
                Some(*id)
            }
            _ => None,
        })
        .expect("context menu in a Window should open a Popup surface");

    // PopupDone from the compositor closes the context menu popup.
    interp.dispatch_events(&[InputEvent {
        surface: popup_id,
        kind: EventKind::PopupDone,
        pos: (0.0, 0.0),
        delta: (0.0, 0.0),
        payload: None,
        mods: KeyModifiers::default(),
        time_ms: 4,
        ..InputEvent::default()
    }]);
    interp.tick();
    out.clear();
    interp.render_surfaces(&tree, &mut RenderFrame::new, &mut out);
    let changes = interp.take_surface_changes();
    assert!(
        changes
            .iter()
            .any(|c| matches!(c, byard_core::SurfaceChange::Destroy { id } if *id == popup_id)),
        "PopupDone should destroy the context menu popup: {changes:?}"
    );
}

#[test]
fn a_drawn_menu_item_updates_reactively_while_open() {
    let mut app = App::start(
        r#"
View Main() {
    var name = "Save"
    var can_save = true
    var hits = 0
    MenuBar {
        Menu("File") {
            MenuItem(name) #[enabled: can_save] => { hits = hits + 1 }
        }
    }
}
"#,
    );
    app.click((20.0, 15.0));
    assert!(
        app.texts().contains(&"Save".to_string()),
        "{:?}",
        app.texts()
    );
    // Mutate label and enabled while the drawn dropdown is open.
    app.set("name", Value::Str("Save All".into()));
    app.set("can_save", Value::Bool(false));
    assert!(
        app.texts().contains(&"Save All".to_string()),
        "label should update while open: {:?}",
        app.texts()
    );
    // Disabled item does not fire when clicked.
    app.click((30.0, 44.0));
    assert_eq!(app.var("hits"), Value::Int(0));
}

#[test]
fn a_menu_items_shortcut_is_checked_at_compile_time() {
    let unknown = byard_compiler::infer::check_views(
        &parse(
            r#"
View Main() {
    MenuBar {
        Menu("File") {
            MenuItem("New") #[shortcut: "mod+notakey"] => {}
        }
    }
}
"#,
        )
        .views,
    )
    .errors;
    assert!(
        unknown
            .iter()
            .any(|e| matches!(e, byard_compiler::CompileError::UnknownShortcutKey { .. })),
        "{unknown:?}"
    );
    let reserved = byard_compiler::infer::check_views(
        &parse(
            r#"
View Main() {
    MenuBar {
        Menu("File") {
            MenuItem("Switch") #[shortcut: "cmd+tab"] => {}
        }
    }
}
"#,
        )
        .views,
    )
    .errors;
    assert!(
        reserved
            .iter()
            .any(|e| matches!(e, byard_compiler::CompileError::ReservedShortcut { .. })),
        "{reserved:?}"
    );
}
