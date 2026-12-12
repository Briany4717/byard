//! Platform-neutral descriptions of menus and menu commands (RFC-0071 §3).
//!
//! The logic thread builds a [`MenuBarDesc`] or [`ContextMenuDesc`] from the
//! program's reactive tree and sends [`MenuChange`]s across the [`Relay`] to the
//! main thread, just as it sends [`SurfaceChange`]s for windows and popups. The
//! platform host renders native menus on macOS (`NSMenu`) and Windows
//! (`HMENU`), and Byard draws them on Linux and in headless shots.
//!
//! Nothing here touches any OS crate; `byard-core` stays free of `AppKit`,
//! `Win32`, and Wayland types.
//!
//! [`Relay`]: crate::relay::Relay
//! [`SurfaceChange`]: crate::surface::SurfaceChange

use crate::platform::KeyChord;
use crate::surface::SurfaceId;

/// Identifies one [`MenuItemDesc`] in a menu bar or context menu.
///
/// IDs start at `1` so `0` is never a valid item ID (Win32's `TrackPopupMenuEx`
/// uses `0` to report cancellation).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MenuItemId(pub u32);

/// Identifies one [`MenuDesc`] in a menu bar or context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MenuId(pub u32);

/// Standard platform roles a `MenuItem` can take (RFC-0071 §3).
///
/// An item with a role is placed and wired according to the platform's own
/// conventions (for example, `Preferences` moves into the macOS Application
/// menu as Settings with `Cmd+,`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuRole {
    /// About the application.
    About,
    /// Quit the application.
    Quit,
    /// Hide the application (macOS).
    Hide,
    /// Hide other applications (macOS).
    HideOthers,
    /// Show all hidden applications (macOS).
    ShowAll,
    /// Application settings / preferences.
    Preferences,
    /// Undo the last edit.
    Undo,
    /// Redo the last undone edit.
    Redo,
    /// Cut the selection to the clipboard.
    Cut,
    /// Copy the selection to the clipboard.
    Copy,
    /// Paste from the clipboard.
    Paste,
    /// Select everything in the focused target.
    SelectAll,
    /// Minimize the key window.
    Minimize,
    /// Zoom / maximize the key window.
    Zoom,
    /// Toggle fullscreen on the key window.
    Fullscreen,
    /// Close the key window.
    CloseWindow,
}

impl MenuRole {
    /// Every keyword `role:` accepts on a `MenuItem`.
    pub const KEYWORDS: [&'static str; 16] = [
        "about",
        "quit",
        "hide",
        "hide_others",
        "show_all",
        "preferences",
        "undo",
        "redo",
        "cut",
        "copy",
        "paste",
        "select_all",
        "minimize",
        "zoom",
        "fullscreen",
        "close_window",
    ];

    /// Parses a `role:` keyword into a [`MenuRole`].
    #[must_use]
    pub fn from_keyword(word: &str) -> Option<Self> {
        Some(match word {
            "about" => Self::About,
            "quit" => Self::Quit,
            "hide" => Self::Hide,
            "hide_others" => Self::HideOthers,
            "show_all" => Self::ShowAll,
            "preferences" => Self::Preferences,
            "undo" => Self::Undo,
            "redo" => Self::Redo,
            "cut" => Self::Cut,
            "copy" => Self::Copy,
            "paste" => Self::Paste,
            "select_all" => Self::SelectAll,
            "minimize" => Self::Minimize,
            "zoom" => Self::Zoom,
            "fullscreen" => Self::Fullscreen,
            "close_window" => Self::CloseWindow,
            _ => return None,
        })
    }

    /// The keyword spelling of this role.
    #[must_use]
    pub const fn as_keyword(self) -> &'static str {
        match self {
            Self::About => "about",
            Self::Quit => "quit",
            Self::Hide => "hide",
            Self::HideOthers => "hide_others",
            Self::ShowAll => "show_all",
            Self::Preferences => "preferences",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::Cut => "cut",
            Self::Copy => "copy",
            Self::Paste => "paste",
            Self::SelectAll => "select_all",
            Self::Minimize => "minimize",
            Self::Zoom => "zoom",
            Self::Fullscreen => "fullscreen",
            Self::CloseWindow => "close_window",
        }
    }

    /// The [`EditCommand`] this role corresponds to, if it is an editing
    /// command.
    #[must_use]
    pub const fn edit_command(self) -> Option<EditCommand> {
        match self {
            Self::Undo => Some(EditCommand::Undo),
            Self::Redo => Some(EditCommand::Redo),
            Self::Cut => Some(EditCommand::Cut),
            Self::Copy => Some(EditCommand::Copy),
            Self::Paste => Some(EditCommand::Paste),
            Self::SelectAll => Some(EditCommand::SelectAll),
            _ => None,
        }
    }

    /// Whether this role belongs in the macOS Application menu.
    #[must_use]
    pub const fn is_macos_app_role(self) -> bool {
        matches!(
            self,
            Self::About
                | Self::Preferences
                | Self::Hide
                | Self::HideOthers
                | Self::ShowAll
                | Self::Quit
        )
    }
}

/// Standard Edit menu commands routed to the focus owner (focused `TextField`
/// or foreign responder, RFC-0071 §3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EditCommand {
    /// Undo the last edit.
    Undo,
    /// Redo the last undone edit.
    Redo,
    /// Cut the selection.
    Cut,
    /// Copy the selection.
    Copy,
    /// Paste from the clipboard.
    Paste,
    /// Select all content.
    SelectAll,
}

impl EditCommand {
    /// The editing key a focused text field applies for this command, and the
    /// modifiers it arrives with: the shortcut key, no Shift.
    ///
    /// One function, so the menu item, its chord and the field's own key table
    /// cannot disagree about what "Copy" means.
    #[must_use]
    pub fn key(self) -> (&'static str, crate::KeyModifiers) {
        let key = match self {
            Self::Undo => "z",
            Self::Redo => "y",
            Self::Cut => "x",
            Self::Copy => "c",
            Self::Paste => "v",
            Self::SelectAll => "a",
        };
        (key, crate::KeyModifiers::default_shortcut())
    }
}

/// One entry inside a [`MenuDesc`] or [`ContextMenuDesc`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuEntry {
    /// A clickable item.
    Item(MenuItemDesc),
    /// A nested submenu.
    Submenu(MenuDesc),
    /// A visual divider between groups of items.
    Separator,
}

/// A single item inside a menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItemDesc {
    /// Stable identifier within the program while mounted.
    pub id: MenuItemId,
    /// Display label.
    pub label: String,
    /// Bound shortcut chord shown alongside the label, if any.
    pub shortcut: Option<KeyChord>,
    /// Whether the item can be activated.
    pub enabled: bool,
    /// `Some(true)` / `Some(false)` when checkable, `None` when not.
    pub checked: Option<bool>,
    /// Optional platform role.
    pub role: Option<MenuRole>,
    /// Optional icon asset path or name.
    pub icon: Option<String>,
}

impl MenuItemDesc {
    /// An enabled, unchecked item with no shortcut, role or icon.
    #[must_use]
    pub fn new(id: MenuItemId, label: impl Into<String>) -> Self {
        Self {
            id,
            label: label.into(),
            shortcut: None,
            enabled: true,
            checked: None,
            role: None,
            icon: None,
        }
    }

    /// The same item with a role.
    #[must_use]
    pub fn with_role(mut self, role: MenuRole) -> Self {
        self.role = Some(role);
        self
    }

    /// The same item showing `chord` beside its label.
    #[must_use]
    pub fn with_shortcut(mut self, chord: KeyChord) -> Self {
        self.shortcut = Some(chord);
        self
    }
}

/// One menu (either a top-level menu in a [`MenuBarDesc`] or a submenu).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuDesc {
    /// Stable identifier for diffing across reactive updates.
    pub id: MenuId,
    /// Title shown in the menu bar or parent menu.
    pub title: String,
    /// Whether the menu can be opened.
    pub enabled: bool,
    /// Items, submenus, and separators in declaration order.
    pub entries: Vec<MenuEntry>,
}

impl MenuDesc {
    /// An enabled menu with no entries.
    #[must_use]
    pub fn new(id: MenuId, title: impl Into<String>) -> Self {
        Self {
            id,
            title: title.into(),
            enabled: true,
            entries: Vec::new(),
        }
    }

    /// The same menu with `entry` appended.
    #[must_use]
    pub fn with(mut self, entry: MenuEntry) -> Self {
        self.entries.push(entry);
        self
    }
}

/// A window's menu bar description.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuBarDesc {
    /// Top-level menus in declaration order.
    pub menus: Vec<MenuDesc>,
}

impl MenuBarDesc {
    /// Whether there is no menu at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.menus.is_empty()
    }
}

/// A context menu description.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContextMenuDesc {
    /// Whether the context menu is enabled.
    pub enabled: bool,
    /// Items, submenus, and separators in declaration order.
    pub entries: Vec<MenuEntry>,
}

impl ContextMenuDesc {
    /// Whether there is nothing to show.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A menu update queued from the logic thread to the main thread through
/// [`Relay`](crate::relay::Relay).
#[derive(Clone, Debug, PartialEq)]
pub enum MenuChange {
    /// Installs, updates, or clears (`None`) the menu bar for `surface`.
    SetMenuBar {
        /// The window surface this menu bar belongs to.
        surface: SurfaceId,
        /// The new menu bar description, or `None` to remove it.
        bar: Option<MenuBarDesc>,
    },
    /// Opens a native context menu on `surface` at logical coordinates `pos`.
    OpenContextMenu {
        /// The surface the menu is opened on.
        surface: SurfaceId,
        /// Logical coordinates in `surface` where the menu should anchor.
        pos: (f32, f32),
        /// The menu contents.
        menu: ContextMenuDesc,
    },
    /// Updates an open native context menu in place (reactive label, `enabled`,
    /// `checked`, `shortcut`).
    UpdateContextMenu {
        /// The surface whose open context menu changed.
        surface: SurfaceId,
        /// The updated menu contents.
        menu: ContextMenuDesc,
    },
    /// Closes any open native context menu on `surface`.
    CloseContextMenu {
        /// The surface whose context menu should close.
        surface: SurfaceId,
    },
}

impl MenuChange {
    /// The surface this change is about.
    #[must_use]
    pub const fn surface(&self) -> SurfaceId {
        match self {
            Self::SetMenuBar { surface, .. }
            | Self::OpenContextMenu { surface, .. }
            | Self::UpdateContextMenu { surface, .. }
            | Self::CloseContextMenu { surface } => *surface,
        }
    }
}

/// What a platform menu sends back when one of its items is chosen
/// (RFC-0071 §3).
///
/// It arrives on the logic thread as an [`InputEvent`](crate::InputEvent) with
/// [`EventKind::MenuCommand`](crate::EventKind::MenuCommand) and
/// [`InputPayload::Menu`](crate::InputPayload::Menu), and runs in the next
/// tick, so a menu item's action is an ordinary action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuCommand {
    /// A `MenuItem` was chosen, by its id.
    Activate(MenuItemId),
    /// A standard Edit command was chosen: routed to the focused `TextField`
    /// or platform view.
    Edit(EditCommand),
}

/// The App, Edit and Window menus every macOS app has, even one that declares
/// no `MenuBar` (RFC-0071 §3).
///
/// `app_name` titles the application menu and names About, Hide and Quit;
/// `has_preferences` decides whether the Settings item (`Cmd+,`) is there,
/// which is exactly when the program has a `preferences` item of its own.
///
/// The items carry roles, so the platform wires each to its standard
/// selector. The Edit roles are the ones a `TextField` or platform view
/// receives through [`MenuCommand::Edit`], and the chords shown are the ones
/// macOS itself uses.
#[must_use]
pub fn default_macos_menu_bar(app_name: &str, has_preferences: bool) -> MenuBarDesc {
    let mut next_menu = 0u32;
    let mut next_item = 0u32;
    let mut menu = |title: &str| {
        next_menu += 1;
        MenuDesc::new(MenuId(next_menu), title)
    };
    let mut item = |label: &str, role: MenuRole, shortcut: Option<&str>| {
        next_item += 1;
        let mut desc = MenuItemDesc::new(MenuItemId(next_item), label).with_role(role);
        if let Some(chord) = shortcut.and_then(|c| KeyChord::parse(c).ok()) {
            desc = desc.with_shortcut(chord);
        }
        MenuEntry::Item(desc)
    };

    let mut app = menu(app_name);
    app.entries
        .push(item(&format!("About {app_name}"), MenuRole::About, None));
    if has_preferences {
        app.entries
            .push(item("Settings…", MenuRole::Preferences, Some("cmd+,")));
    }
    app.entries.push(MenuEntry::Separator);
    app.entries.push(item(
        &format!("Hide {app_name}"),
        MenuRole::Hide,
        Some("cmd+h"),
    ));
    app.entries
        .push(item("Hide Others", MenuRole::HideOthers, Some("cmd+alt+h")));
    app.entries.push(item("Show All", MenuRole::ShowAll, None));
    app.entries.push(MenuEntry::Separator);
    app.entries.push(item(
        &format!("Quit {app_name}"),
        MenuRole::Quit,
        Some("cmd+q"),
    ));

    let mut edit = menu("Edit");
    edit.entries
        .push(item("Undo", MenuRole::Undo, Some("cmd+z")));
    edit.entries
        .push(item("Redo", MenuRole::Redo, Some("cmd+shift+z")));
    edit.entries.push(MenuEntry::Separator);
    edit.entries.push(item("Cut", MenuRole::Cut, Some("cmd+x")));
    edit.entries
        .push(item("Copy", MenuRole::Copy, Some("cmd+c")));
    edit.entries
        .push(item("Paste", MenuRole::Paste, Some("cmd+v")));
    edit.entries
        .push(item("Select All", MenuRole::SelectAll, Some("cmd+a")));

    let mut window = menu("Window");
    window
        .entries
        .push(item("Minimize", MenuRole::Minimize, Some("cmd+m")));
    window.entries.push(item("Zoom", MenuRole::Zoom, None));
    window.entries.push(MenuEntry::Separator);
    window.entries.push(item(
        "Enter Full Screen",
        MenuRole::Fullscreen,
        Some("ctrl+cmd+f"),
    ));
    window.entries.push(MenuEntry::Separator);
    window
        .entries
        .push(item("Close Window", MenuRole::CloseWindow, Some("cmd+w")));

    MenuBarDesc {
        menus: vec![app, edit, window],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_roles_round_trip_through_keywords() {
        for kw in MenuRole::KEYWORDS {
            let role = MenuRole::from_keyword(kw).expect("known role keyword");
            assert_eq!(role.as_keyword(), kw);
        }
        assert_eq!(MenuRole::from_keyword("unknown"), None);
    }

    #[test]
    fn edit_roles_map_to_edit_commands() {
        assert_eq!(MenuRole::Undo.edit_command(), Some(EditCommand::Undo));
        assert_eq!(MenuRole::Redo.edit_command(), Some(EditCommand::Redo));
        assert_eq!(MenuRole::Cut.edit_command(), Some(EditCommand::Cut));
        assert_eq!(MenuRole::Copy.edit_command(), Some(EditCommand::Copy));
        assert_eq!(MenuRole::Paste.edit_command(), Some(EditCommand::Paste));
        assert_eq!(
            MenuRole::SelectAll.edit_command(),
            Some(EditCommand::SelectAll)
        );
        assert_eq!(MenuRole::Quit.edit_command(), None);
        assert!(MenuRole::Quit.is_macos_app_role());
        assert!(MenuRole::Preferences.is_macos_app_role());
        assert!(!MenuRole::Copy.is_macos_app_role());
    }

    #[test]
    fn every_edit_command_has_a_distinct_editing_key() {
        let all = [
            EditCommand::Undo,
            EditCommand::Redo,
            EditCommand::Cut,
            EditCommand::Copy,
            EditCommand::Paste,
            EditCommand::SelectAll,
        ];
        let mut keys: Vec<&str> = all.iter().map(|c| c.key().0).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), all.len());
        for command in all {
            let (_, mods) = command.key();
            assert!(mods.mod_held(), "{command:?} is a shortcut key");
        }
    }

    #[test]
    fn the_default_macos_menu_has_the_standard_three_menus() {
        let bar = default_macos_menu_bar("Byard Browser", false);
        let titles: Vec<&str> = bar.menus.iter().map(|m| m.title.as_str()).collect();
        assert_eq!(titles, ["Byard Browser", "Edit", "Window"]);

        let app_roles: Vec<MenuRole> = bar.menus[0]
            .entries
            .iter()
            .filter_map(|e| match e {
                MenuEntry::Item(i) => i.role,
                _ => None,
            })
            .collect();
        assert_eq!(
            app_roles,
            [
                MenuRole::About,
                MenuRole::Hide,
                MenuRole::HideOthers,
                MenuRole::ShowAll,
                MenuRole::Quit
            ]
        );
        assert!(
            !bar.menus[0]
                .entries
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(i) if i.role == Some(MenuRole::Preferences))),
            "no Settings without a preferences item"
        );

        let edit_roles: Vec<MenuRole> = bar.menus[1]
            .entries
            .iter()
            .filter_map(|e| match e {
                MenuEntry::Item(i) => i.role,
                _ => None,
            })
            .collect();
        assert_eq!(
            edit_roles,
            [
                MenuRole::Undo,
                MenuRole::Redo,
                MenuRole::Cut,
                MenuRole::Copy,
                MenuRole::Paste,
                MenuRole::SelectAll
            ]
        );
        // The chord shown is the one the role means.
        let copy = bar.menus[1]
            .entries
            .iter()
            .find_map(|e| match e {
                MenuEntry::Item(i) if i.role == Some(MenuRole::Copy) => Some(i),
                _ => None,
            })
            .expect("a Copy item");
        assert_eq!(
            copy.shortcut,
            Some(KeyChord::parse("cmd+c").expect("a chord"))
        );
        assert!(
            bar.menus[2]
                .entries
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(i) if i.role == Some(MenuRole::Zoom)))
        );
    }

    #[test]
    fn a_preferences_item_adds_settings_to_the_app_menu() {
        let bar = default_macos_menu_bar("App", true);
        let settings = bar.menus[0].entries.iter().find_map(|e| match e {
            MenuEntry::Item(i) if i.role == Some(MenuRole::Preferences) => Some(i),
            _ => None,
        });
        let settings = settings.expect("Settings when the app has preferences");
        assert_eq!(settings.label, "Settings…");
        assert_eq!(
            settings.shortcut,
            Some(KeyChord::parse("cmd+,").expect("a chord"))
        );
    }

    #[test]
    fn menu_ids_are_unique_within_the_default_bar() {
        fn walk(menu: &MenuDesc, menus: &mut Vec<MenuId>, items: &mut Vec<MenuItemId>) {
            menus.push(menu.id);
            for entry in &menu.entries {
                match entry {
                    MenuEntry::Item(i) => items.push(i.id),
                    MenuEntry::Submenu(s) => walk(s, menus, items),
                    MenuEntry::Separator => {}
                }
            }
        }
        let bar = default_macos_menu_bar("App", true);
        let mut menus: Vec<MenuId> = Vec::new();
        let mut items: Vec<MenuItemId> = Vec::new();
        for menu in &bar.menus {
            walk(menu, &mut menus, &mut items);
        }
        let menu_count = menus.len();
        let item_count = items.len();
        menus.sort_unstable();
        menus.dedup();
        items.sort_unstable();
        items.dedup();
        assert_eq!(menus.len(), menu_count);
        assert_eq!(items.len(), item_count);
    }

    #[test]
    fn a_change_names_its_surface() {
        let surface = SurfaceId::new(3);
        let changes = [
            MenuChange::SetMenuBar { surface, bar: None },
            MenuChange::OpenContextMenu {
                surface,
                pos: (1.0, 2.0),
                menu: ContextMenuDesc::default(),
            },
            MenuChange::UpdateContextMenu {
                surface,
                menu: ContextMenuDesc::default(),
            },
            MenuChange::CloseContextMenu { surface },
        ];
        for change in changes {
            assert_eq!(change.surface(), surface);
        }
    }

    #[test]
    fn an_item_is_enabled_and_plain_until_told_otherwise() {
        let item = MenuItemDesc::new(MenuItemId(1), "Copy");
        assert!(item.enabled);
        assert_eq!(item.checked, None);
        assert_eq!(item.role, None);
        assert_eq!(item.shortcut, None);
    }
}
