//! Where menu elements may be written (RFC-0071 §3).
//!
//! A `MenuBar` is a surface-level element: the top of the entry view in a
//! single-window program, or the content of a `Window` in one with several.
//! A `Menu` belongs inside a `MenuBar`, another `Menu` (a submenu) or a
//! `ContextMenu`, and a `MenuItem` (or a `Separator`) belongs inside a `Menu`
//! or a `ContextMenu`. None of that is something the lowering can see, since
//! `when`, `for` and a view call may carry a menu anywhere, so the checker
//! walks the program and says where one is out of place:
//! [`MisplacedMenuBar`], [`DuplicateMenuBar`], [`MenuOutsideMenuBar`] and
//! [`MenuItemOutsideMenu`].
//!
//! [`MisplacedMenuBar`]: CompileError::MisplacedMenuBar
//! [`DuplicateMenuBar`]: CompileError::DuplicateMenuBar
//! [`MenuOutsideMenuBar`]: CompileError::MenuOutsideMenuBar
//! [`MenuItemOutsideMenu`]: CompileError::MenuItemOutsideMenu

use std::collections::{HashMap, HashSet};

use crate::diagnostics::{CompileError, Span};
use crate::parser::ast::{Member, ViewDecl, root_view};
use crate::symbol::Symbol;

/// The element that is a menu bar.
pub const MENU_BAR: &str = "MenuBar";

/// The element that is one menu, a top-level one or a submenu.
pub const MENU: &str = "Menu";

/// The element that is one clickable item of a menu.
pub const MENU_ITEM: &str = "MenuItem";

/// The element that is a divider between groups of items.
pub const SEPARATOR: &str = "Separator";

/// The element that is the menu a secondary press opens.
pub const CONTEXT_MENU: &str = "ContextMenu";

/// The menu elements, which are drawn by the platform (or by Byard on Linux)
/// rather than laid out as ordinary content.
#[must_use]
pub fn is_menu_element(name: &str) -> bool {
    matches!(name, MENU_BAR | MENU | MENU_ITEM | SEPARATOR | CONTEXT_MENU)
}

/// Where a menu element is being read.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Place {
    /// Not inside any menu: only a `MenuBar` or a `ContextMenu` may start.
    Outside,
    /// Inside a `MenuBar`: a `Menu` goes here.
    Bar,
    /// Inside a `Menu` or a `ContextMenu`: items, separators and submenus.
    Menu,
}

/// Checks the menu structure of every view in `views`.
pub fn check_menus(views: &[ViewDecl], errors: &mut Vec<CompileError>) {
    let Some(entry) = root_view(views) else {
        return;
    };
    let by_name: HashMap<&Symbol, &ViewDecl> = views.iter().map(|v| (&v.name, v)).collect();
    let multi = crate::surfaces::surface_shape(views).is_multi();
    let mut walk = Walk {
        by_name,
        errors,
        stack: Vec::new(),
        clean: HashSet::new(),
        bars: HashMap::new(),
        next_region: 1,
    };
    // Region 0 is the implicit window of a single-window program. A program
    // with windows has none: every surface is a `Window` and starts its own.
    let region = if multi { None } else { Some(0) };
    walk.members(&entry.body, Place::Outside, region, !multi);
    walk.next_region = 1;
}

/// Whether anything in `members` carries an `anchor_to` attribute, looking
/// through `when`, `for`, `match` and nested elements.
fn has_anchor(members: &[Member]) -> bool {
    members.iter().any(|member| match member {
        Member::Element(el) => {
            el.attrs.iter().any(|a| a.name.as_str() == "anchor_to") || has_anchor(&el.children)
        }
        Member::When { then, els, .. } => {
            has_anchor(then) || els.as_deref().is_some_and(has_anchor)
        }
        Member::For { body, .. } | Member::Route { body, .. } => has_anchor(body),
        Member::Match { arms, .. } => arms.iter().any(|arm| has_anchor(&arm.body)),
        _ => false,
    })
}

struct Walk<'a, 'e> {
    by_name: HashMap<&'a Symbol, &'a ViewDecl>,
    errors: &'e mut Vec<CompileError>,
    /// The views being expanded, so a recursive view is read once.
    stack: Vec<Symbol>,
    /// `(view, place, has_region, surface)` keys whose subtree produced no
    /// errors, menu bars or windows, so repeat calls need not re-walk it.
    clean: HashSet<(Symbol, Place, bool, bool)>,
    /// The first `MenuBar` of each surface region.
    bars: HashMap<u32, Span>,
    next_region: u32,
}

impl<'a> Walk<'a, '_> {
    fn members(&mut self, members: &'a [Member], place: Place, region: Option<u32>, surface: bool) {
        for member in members {
            match member {
                Member::Element(el) => {
                    // A call of one of the program's own views is content, not
                    // a menu element, even if it is named `MenuItem`.
                    if let Some(view) = self.view(el) {
                        self.enter_view(view, place, region, surface);
                        continue;
                    }
                    let name = el.name.as_str();
                    let mut child_place = place;
                    let mut child_region = region;
                    let mut child_surface = false;
                    if name == "Overlay" {
                        self.check_popup(el);
                    }
                    match name {
                        MENU_BAR => {
                            if !surface {
                                self.errors
                                    .push(CompileError::MisplacedMenuBar { span: el.span });
                            } else if let Some(region) = region {
                                match self.bars.get(&region) {
                                    Some(first) => {
                                        self.errors.push(CompileError::DuplicateMenuBar {
                                            span: el.span,
                                            first: *first,
                                        });
                                    }
                                    None => {
                                        self.bars.insert(region, el.span);
                                    }
                                }
                            }
                            child_place = Place::Bar;
                        }
                        MENU => {
                            if place == Place::Outside {
                                self.errors
                                    .push(CompileError::MenuOutsideMenuBar { span: el.span });
                            }
                            child_place = Place::Menu;
                        }
                        MENU_ITEM | SEPARATOR => {
                            if place != Place::Menu {
                                self.errors.push(CompileError::MenuItemOutsideMenu {
                                    span: el.span,
                                    element: name.to_string(),
                                });
                            }
                        }
                        CONTEXT_MENU => child_place = Place::Menu,
                        "Window" => {
                            // A window is a surface of its own, and a menu bar
                            // in it belongs to it.
                            child_surface = true;
                            child_region = Some(self.next_region);
                            self.next_region += 1;
                            child_place = Place::Outside;
                        }
                        _ => {}
                    }
                    self.members(&el.children, child_place, child_region, child_surface);
                    for slot in el.slot_members() {
                        self.members(slot, child_place, child_region, child_surface);
                    }
                    if let Some(view) = self.view(el) {
                        // A call is where it is written: at the surface level
                        // it keeps that level inside the view it calls.
                        self.enter_view(view, child_place, child_region, surface);
                    }
                }
                Member::When { then, els, .. } => {
                    self.members(then, place, region, surface);
                    if let Some(els) = els {
                        self.members(els, place, region, surface);
                    }
                }
                Member::For { body, .. } | Member::Route { body, .. } => {
                    self.members(body, place, region, surface);
                }
                Member::Match { arms, .. } => {
                    for arm in arms {
                        self.members(&arm.body, place, region, surface);
                    }
                }
                _ => {}
            }
        }
    }

    /// `PopupNeedsAnchor`: `popup: true` on an `Overlay` whose content never
    /// says what it is placed against (RFC-0071 §4).
    fn check_popup(&mut self, el: &crate::parser::ast::ElementNode) {
        let Some(attr) = el.attrs.iter().find(|a| {
            a.name.as_str() == "popup"
                && matches!(a.kind, crate::parser::ast::AttrKind::Prop { .. })
        }) else {
            return;
        };
        let crate::parser::ast::AttrKind::Prop { value } = &attr.kind else {
            return;
        };
        if matches!(value, crate::parser::ast::Expr::Ident(w, _) if w.as_str() == "false") {
            return;
        }
        if !has_anchor(&el.children) {
            self.errors
                .push(CompileError::PopupNeedsAnchor { span: attr.span });
        }
    }

    /// The view an element calls, when it is one of the program's views.
    fn view(&self, el: &crate::parser::ast::ElementNode) -> Option<&'a ViewDecl> {
        if crate::interp::intrinsics::lookup_shared(el.name.as_str()).is_some() {
            return None;
        }
        self.by_name.get(&el.name).copied()
    }

    fn enter_view(&mut self, view: &'a ViewDecl, place: Place, region: Option<u32>, surface: bool) {
        let key = (view.name.clone(), place, region.is_some(), surface);
        if self.clean.contains(&key) || self.stack.contains(&view.name) {
            return;
        }
        let bars_len = self.bars.len();
        let next_region = self.next_region;
        let errors_len = self.errors.len();
        self.stack.push(view.name.clone());
        self.members(&view.body, place, region, surface);
        self.stack.pop();
        if self.bars.len() == bars_len
            && self.next_region == next_region
            && self.errors.len() == errors_len
        {
            self.clean.insert(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    fn errors(src: &str) -> Vec<CompileError> {
        let parsed = parse(src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut errors = Vec::new();
        check_menus(&parsed.views, &mut errors);
        errors
    }

    fn names(src: &str) -> Vec<&'static str> {
        errors(src).iter().map(CompileError::kind).collect()
    }

    #[test]
    fn a_menu_bar_at_the_top_of_a_single_window_program_is_fine() {
        let src = r#"
View Main() {
    MenuBar {
        Menu("File") {
            MenuItem("New")
            Separator
            Menu("Recent") { MenuItem("a.byd") }
        }
    }
    Text("body")
}
"#;
        assert_eq!(errors(src), Vec::new());
    }

    #[test]
    fn a_menu_bar_inside_an_element_is_misplaced() {
        assert_eq!(
            names("View Main() {\n    Column { MenuBar { Menu(\"File\") {} } }\n}\n"),
            ["MisplacedMenuBar"]
        );
    }

    #[test]
    fn a_second_menu_bar_in_one_surface_is_a_duplicate() {
        let errors = errors("View Main() {\n    MenuBar {}\n    MenuBar {}\n}\n");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].kind(), "DuplicateMenuBar");
        assert!(matches!(errors[0], CompileError::DuplicateMenuBar { .. }));
    }

    #[test]
    fn a_menu_bar_inside_a_window_is_at_its_surface_level() {
        let src = r#"
View Main() {
    Window #[title: "A"] {
        MenuBar { Menu("File") { MenuItem("New") } }
    }
    Window #[title: "B"] {
        MenuBar { Menu("Edit") { MenuItem("Undo") } }
    }
}
"#;
        assert_eq!(errors(src), Vec::new());
    }

    #[test]
    fn the_menu_bar_of_one_window_is_not_the_other_windows() {
        let src = r#"
View Main() {
    Window #[title: "A"] {
        MenuBar { Menu("File") { MenuItem("New") } }
        MenuBar { Menu("Edit") { MenuItem("Undo") } }
    }
    Window #[title: "B"] {
        MenuBar { Menu("View") { MenuItem("Zoom") } }
    }
}
"#;
        assert_eq!(names(src), ["DuplicateMenuBar"]);
    }

    #[test]
    fn a_menu_item_outside_a_menu_is_an_error() {
        assert_eq!(
            names("View Main() {\n    MenuItem(\"Loose\")\n}\n"),
            ["MenuItemOutsideMenu"]
        );
        assert_eq!(
            names("View Main() {\n    MenuBar { MenuItem(\"Loose\") }\n}\n"),
            ["MenuItemOutsideMenu"]
        );
        assert_eq!(
            names("View Main() {\n    Separator\n}\n"),
            ["MenuItemOutsideMenu"]
        );
    }

    #[test]
    fn a_context_menu_is_a_menu_and_may_hold_items() {
        assert_eq!(
            errors(
                "View Main() {\n    Row { Text(\"x\") ContextMenu { MenuItem(\"Copy\") } }\n}\n"
            ),
            Vec::new()
        );
        assert_eq!(
            names("View Main() {\n    ContextMenu { MenuItem(\"Copy\") }\n}\n"),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn a_menu_without_a_menu_bar_is_told() {
        assert_eq!(
            names("View Main() {\n    Menu(\"File\") { MenuItem(\"New\") }\n}\n"),
            ["MenuOutsideMenuBar"]
        );
    }

    #[test]
    fn a_popup_overlay_without_an_anchor_is_told() {
        assert_eq!(
            names("View Main() {\n    Overlay #[popup: true] { Column { Text(\"x\") } }\n}\n"),
            ["PopupNeedsAnchor"]
        );
        assert_eq!(
            errors(
                "View Main() {\n    Column as c { Overlay #[popup: true] \
                 { Column #[anchor_to: c] { Text(\"x\") } } }\n}\n"
            ),
            Vec::new()
        );
        // Not a popup: no anchor needed.
        assert_eq!(
            errors("View Main() {\n    Overlay { Column { Text(\"x\") } }\n}\n"),
            Vec::new()
        );
    }

    #[test]
    fn a_menu_reached_through_when_for_and_a_view_call_keeps_its_place() {
        let src = r#"
View Main() {
    when true {
        for _ in [1] { FileMenu() }
    }
}
View FileMenu() {
    MenuBar {
        Menu("File") {
            when true { MenuItem("New") }
            for x in [1] { MenuItem("Row") }
        }
    }
}
"#;
        assert!(errors(src).is_empty(), "{:?}", errors(src));
    }
}
