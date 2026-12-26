//! Native menus (RFC-0071 §3).
//!
//! The logic thread builds a [`MenuBarDesc`] or a [`ContextMenuDesc`] and sends
//! [`MenuChange`]s through the relay; this module applies them on the main
//! thread. On macOS that is `NSMenu` and `NSMenuItem`, with the App, Edit and
//! Window menus every macOS app is expected to have installed by default. On
//! Linux the interpreter draws the menu in the window instead, so there is
//! nothing to apply, and Windows is handled by its own backend.
//!
//! A menu item the user chooses comes back as a [`MenuCommand`], queued here by
//! the `AppKit` action and drained by the event loop into the program as an input
//! event, so an item's action runs on the logic thread in the next tick.

use byard_core::SurfaceId;
use byard_core::menu::{MenuChange, MenuCommand};

/// The menu state of the host: what each surface asked for and which surface
/// is the key window.
pub(crate) struct Menus {
    #[cfg(target_os = "macos")]
    mac: macos::State,
}

impl Menus {
    /// A host with no menu installed yet.
    pub(crate) fn new() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            mac: macos::State::default(),
        }
    }

    /// A window was made for `surface`: remember where its menu hangs.
    #[allow(clippy::unused_self)]
    pub(crate) fn attach(&mut self, surface: SurfaceId, window: &winit::window::Window) {
        #[cfg(target_os = "macos")]
        self.mac.attach(surface, window);
        #[cfg(target_os = "windows")]
        win32::attach(surface, window);
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let _ = (surface, window);
    }

    /// A window is gone.
    #[allow(clippy::unused_self)]
    pub(crate) fn detach(&mut self, surface: SurfaceId) {
        #[cfg(target_os = "macos")]
        self.mac.detach(surface);
        #[cfg(target_os = "windows")]
        win32::detach(surface);
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let _ = surface;
    }

    /// `surface` became (`true`) or stopped being the key window: on macOS the
    /// app's menu bar follows it.
    #[allow(clippy::unused_self)]
    pub(crate) fn focused(&mut self, surface: SurfaceId, focused: bool) {
        #[cfg(target_os = "macos")]
        self.mac.focused(surface, focused);
        #[cfg(not(target_os = "macos"))]
        let _ = (surface, focused);
    }

    /// Applies the changes the logic thread queued, in order.
    #[allow(clippy::unused_self)]
    pub(crate) fn apply(&mut self, changes: Vec<MenuChange>) {
        #[cfg(target_os = "macos")]
        self.mac.apply(changes);
        #[cfg(target_os = "windows")]
        win32::apply(changes);
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        drop(changes);
    }

    /// Whether the platform's Quit was chosen since the last call. The event
    /// loop asks each window to close, as its close button would.
    pub(crate) fn take_quit() -> bool {
        #[cfg(target_os = "macos")]
        {
            macos::take_quit()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// The commands the platform's menus raised since the last call: what the
    /// event loop hands to the program.
    pub(crate) fn take_commands() -> Vec<(SurfaceId, MenuCommand)> {
        #[cfg(target_os = "macos")]
        {
            macos::take_commands()
        }
        #[cfg(target_os = "windows")]
        {
            win32::take_commands()
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Vec::new()
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    #![allow(unsafe_code)]

    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use byard_core::menu::{
        ContextMenuDesc, EditCommand, MenuBarDesc, MenuChange, MenuCommand, MenuDesc, MenuEntry,
        MenuItemDesc, MenuItemId, MenuRole,
    };
    use byard_core::{KeyChord, SurfaceId};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, Sel};
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSEventModifierFlags, NSMenu, NSMenuItem,
        NSView,
    };
    use objc2_foundation::NSString;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    /// Commands raised by menu items. `AppKit` calls the action synchronously,
    /// outside any method of ours, so they wait here for the event loop.
    static COMMANDS: Mutex<Vec<(SurfaceId, MenuCommand)>> = Mutex::new(Vec::new());

    /// The winit views, by pointer: the first responder is one of them when
    /// Byard (not a platform view) has the keyboard.
    static WINIT_VIEWS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

    /// The edit commands, numbered for an item's tag.
    const EDITS: [EditCommand; 6] = [
        EditCommand::Undo,
        EditCommand::Redo,
        EditCommand::Cut,
        EditCommand::Copy,
        EditCommand::Paste,
        EditCommand::SelectAll,
    ];

    /// Whether Quit was chosen since the event loop last asked.
    static QUIT: AtomicBool = AtomicBool::new(false);

    /// Where an edit command starts in a tag; ids below it are item ids.
    const EDIT_TAG: i64 = 0x8000_0000;

    /// The tag of Quit.
    const QUIT_TAG: i64 = 0xFFFF_FFFF;

    /// The selector a role's standard `AppKit` menu item sends, if it has one:
    /// the App and Window menus are the platform's own.
    fn role_selector(role: MenuRole) -> Option<Sel> {
        Some(match role {
            MenuRole::About => sel!(orderFrontStandardAboutPanel:),
            MenuRole::Hide => sel!(hide:),
            MenuRole::HideOthers => sel!(hideOtherApplications:),
            MenuRole::ShowAll => sel!(unhideAllApplications:),
            MenuRole::Minimize => sel!(performMiniaturize:),
            MenuRole::Zoom => sel!(performZoom:),
            MenuRole::Fullscreen => sel!(toggleFullScreen:),
            MenuRole::CloseWindow => sel!(performClose:),
            // Preferences and the Edit roles go through the program, so the
            // item's action runs or the focused field edits. So does Quit,
            // since `terminate:` ends the process with no window asked.
            MenuRole::Quit
            | MenuRole::Preferences
            | MenuRole::Undo
            | MenuRole::Redo
            | MenuRole::Cut
            | MenuRole::Copy
            | MenuRole::Paste
            | MenuRole::SelectAll => return None,
        })
    }

    /// The selector a standard Edit command forwards to a platform view.
    fn edit_selector(edit: EditCommand) -> Sel {
        match edit {
            EditCommand::Undo => sel!(undo:),
            EditCommand::Redo => sel!(redo:),
            EditCommand::Cut => sel!(cut:),
            EditCommand::Copy => sel!(copy:),
            EditCommand::Paste => sel!(paste:),
            EditCommand::SelectAll => sel!(selectAll:),
        }
    }

    fn edit_index(edit: EditCommand) -> i64 {
        EDITS
            .iter()
            .position(|e| *e == edit)
            .map_or(0, |i| i64::try_from(i).unwrap_or(0))
    }

    fn edit_at(index: i64) -> Option<EditCommand> {
        usize::try_from(index)
            .ok()
            .and_then(|i| EDITS.get(i).copied())
    }

    /// The tag an item carries: its surface, then the item id or an edit.
    fn tag(surface: SurfaceId, low: i64) -> isize {
        isize::try_from((i64::from(surface.index()) << 32) | low).unwrap_or(0)
    }

    fn untag(tag: isize) -> (SurfaceId, i64) {
        let tag = tag as i64;
        (
            SurfaceId::new(u32::try_from(tag >> 32).unwrap_or(0)),
            tag & 0xFFFF_FFFF,
        )
    }

    fn queue(surface: SurfaceId, command: MenuCommand) {
        if let Ok(mut queue) = COMMANDS.lock() {
            queue.push((surface, command));
        }
    }

    /// Whether Quit was chosen since the last call.
    pub(super) fn take_quit() -> bool {
        QUIT.swap(false, Ordering::Relaxed)
    }

    /// The commands raised so far, taken.
    pub(super) fn take_commands() -> Vec<(SurfaceId, MenuCommand)> {
        COMMANDS
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }

    // The object the Byard menu items target. It has no state: the item's tag
    // says what it means, so one object serves every menu of every window.
    define_class!(
        // SAFETY: NSObject has no subclassing requirements, and the class
        // holds no ivars.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "ByardMenuTarget"]
        struct ByardMenuTarget;

        impl ByardMenuTarget {
            #[unsafe(method(byardMenuAction:))]
            fn activate(&self, sender: &NSMenuItem) {
                let (surface, low) = untag(sender.tag());
                if low == QUIT_TAG {
                    QUIT.store(true, Ordering::Relaxed);
                } else if low >= EDIT_TAG {
                    if let Some(edit) = edit_at(low - EDIT_TAG) {
                        // A platform view that has the keyboard gets the
                        // standard selector; Byard's own field gets the event.
                        if !forward_to_view(edit) {
                            queue(surface, MenuCommand::Edit(edit));
                        }
                    }
                } else {
                    queue(
                        surface,
                        MenuCommand::Activate(MenuItemId(u32::try_from(low).unwrap_or(0))),
                    );
                }
            }
        }
    );

    /// Sends an Edit command to the first responder when it is not Byard's
    /// view (a platform view under the menu, RFC-0069). Returns whether it was
    /// sent.
    fn forward_to_view(edit: EditCommand) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let app = NSApplication::sharedApplication(mtm);
        let Some(window) = app.keyWindow() else {
            return false;
        };
        let Some(responder) = window.firstResponder() else {
            return false;
        };
        let pointer = Retained::as_ptr(&responder).cast::<AnyObject>() as usize;
        // The window itself is the responder when nothing in it is: that is
        // Byard's, not a platform view's.
        if std::ptr::eq(
            pointer as *const AnyObject,
            Retained::as_ptr(&window).cast::<AnyObject>(),
        ) {
            return false;
        }
        if WINIT_VIEWS
            .lock()
            .is_ok_and(|views| views.contains(&pointer))
        {
            return false;
        }
        unsafe { app.sendAction_to_from(edit_selector(edit), Some(&responder), None) }
    }

    /// The state of the macOS menu bar: what each surface wrote, which one is
    /// key, and the one object every item targets.
    #[derive(Default)]
    pub(crate) struct State {
        bars: HashMap<SurfaceId, Option<MenuBarDesc>>,
        views: HashMap<SurfaceId, usize>,
        key: Option<SurfaceId>,
        target: RefCell<Option<Retained<ByardMenuTarget>>>,
    }

    fn app_name() -> String {
        std::env::args()
            .next()
            .and_then(|arg| {
                std::path::Path::new(&arg)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "Byard".to_string())
    }

    fn ns_view(window: &winit::window::Window) -> Option<usize> {
        let handle = window.window_handle().ok()?;
        match handle.as_raw() {
            RawWindowHandle::AppKit(view) => Some(view.ns_view.as_ptr() as usize),
            _ => None,
        }
    }

    impl State {
        pub(crate) fn attach(&mut self, surface: SurfaceId, window: &winit::window::Window) {
            if let Some(view) = ns_view(window) {
                self.views.insert(surface, view);
                if let Ok(mut views) = WINIT_VIEWS.lock() {
                    views.push(view);
                }
            }
            if self.key.is_none() {
                self.key = Some(surface);
                self.install();
            }
        }

        pub(crate) fn detach(&mut self, surface: SurfaceId) {
            if let Some(view) = self.views.remove(&surface) {
                if let Ok(mut views) = WINIT_VIEWS.lock() {
                    views.retain(|v| *v != view);
                }
            }
            self.bars.remove(&surface);
            if self.key == Some(surface) {
                self.key = None;
            }
        }

        pub(crate) fn focused(&mut self, surface: SurfaceId, focused: bool) {
            if focused {
                if self.key != Some(surface) {
                    self.key = Some(surface);
                    self.install();
                }
            } else if self.key == Some(surface) {
                self.key = None;
            }
        }

        pub(crate) fn apply(&mut self, changes: Vec<MenuChange>) {
            let mut touched = false;
            for change in changes {
                match change {
                    MenuChange::SetMenuBar { surface, bar } => {
                        self.bars.insert(surface, bar);
                        touched = true;
                    }
                    MenuChange::OpenContextMenu { surface, pos, menu } => {
                        self.open_context(surface, pos, &menu);
                    }
                    // A context menu lives while it is tracked; there is no
                    // second copy to update on macOS, and nothing to close from
                    // here.
                    MenuChange::UpdateContextMenu { .. } | MenuChange::CloseContextMenu { .. } => {}
                }
            }
            if touched {
                self.install();
            }
        }

        fn target(&self, mtm: MainThreadMarker) -> Retained<ByardMenuTarget> {
            let mut slot = self.target.borrow_mut();
            if let Some(target) = slot.as_ref() {
                return target.clone();
            }
            let target: Retained<ByardMenuTarget> =
                unsafe { msg_send![ByardMenuTarget::alloc(mtm), init] };
            *slot = Some(target.clone());
            target
        }

        /// Installs the bar of the key surface (or the standard one) on the
        /// application.
        fn install(&mut self) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let surface = self.key.unwrap_or(SurfaceId::MAIN);
            let written = self.bars.get(&surface).cloned().flatten();
            let app = NSApplication::sharedApplication(mtm);
            if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
                app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
            }
            let target = self.target(mtm);
            let bar = effective_bar(written.as_ref());
            let main = NSMenu::new(mtm);
            main.setAutoenablesItems(false);
            for menu in &bar.menus {
                let submenu = build_menu(menu, surface, mtm, &target);
                let title = NSString::from_str(&menu.title);
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &title,
                        None,
                        &NSString::from_str(""),
                    )
                };
                item.setSubmenu(Some(&submenu));
                main.addItem(&item);
            }
            app.setMainMenu(Some(&main));
        }

        /// Shows the menu of a secondary press at `pos` in the surface's view.
        fn open_context(&mut self, surface: SurfaceId, pos: (f32, f32), menu: &ContextMenuDesc) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            if !menu.enabled || menu.entries.is_empty() {
                return;
            }
            let Some(&view) = self.views.get(&surface) else {
                return;
            };
            let target = self.target(mtm);
            let desc = MenuDesc {
                id: byard_core::menu::MenuId(0),
                title: String::new(),
                enabled: true,
                entries: menu.entries.clone(),
            };
            let nsmenu = build_menu(&desc, surface, mtm, &target);
            // The view is not flipped: its y grows upward, the program's down.
            let view: &NSView = unsafe { &*(view as *const NSView) };
            let bounds = view.bounds();
            let point = objc2_foundation::NSPoint {
                x: f64::from(pos.0),
                y: bounds.size.height - f64::from(pos.1),
            };
            nsmenu.popUpMenuPositioningItem_atLocation_inView(None, point, Some(view));
        }
    }

    /// The bar the app shows: what the program wrote, with the standard App,
    /// Edit and Window menus where it has none of its own.
    fn effective_bar(written: Option<&MenuBarDesc>) -> MenuBarDesc {
        let Some(written) = written else {
            return byard_core::menu::default_macos_menu_bar(&app_name(), false);
        };
        let has = |f: &dyn Fn(&MenuItemDesc) -> bool| {
            written
                .menus
                .iter()
                .flat_map(|m| &m.entries)
                .any(|e| matches!(e, MenuEntry::Item(i) if f(i)))
        };
        let has_app = has(&|i| i.role.is_some_and(MenuRole::is_macos_app_role));
        let has_prefs = has(&|i| i.role == Some(MenuRole::Preferences));
        let has_edit = has(&|i| i.role.and_then(MenuRole::edit_command).is_some());
        let has_window = has(&|i| {
            matches!(
                i.role,
                Some(
                    MenuRole::Minimize
                        | MenuRole::Zoom
                        | MenuRole::Fullscreen
                        | MenuRole::CloseWindow
                )
            )
        });
        let standard = byard_core::menu::default_macos_menu_bar(&app_name(), has_prefs);
        let mut menus = Vec::new();
        if !has_app {
            menus.push(standard.menus[0].clone());
        }
        menus.extend(written.menus.iter().cloned());
        if !has_edit {
            menus.push(standard.menus[1].clone());
        }
        if !has_window {
            menus.push(standard.menus[2].clone());
        }
        MenuBarDesc { menus }
    }

    /// The `NSMenu` of one menu description, with every item wired.
    fn build_menu(
        desc: &MenuDesc,
        surface: SurfaceId,
        mtm: MainThreadMarker,
        target: &ByardMenuTarget,
    ) -> Retained<NSMenu> {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(&desc.title));
        menu.setAutoenablesItems(false);
        for entry in &desc.entries {
            match entry {
                MenuEntry::Separator => {
                    let item = NSMenuItem::separatorItem(mtm);
                    menu.addItem(&item);
                }
                MenuEntry::Submenu(sub) => {
                    let submenu = build_menu(sub, surface, mtm, target);
                    let item = unsafe {
                        NSMenuItem::initWithTitle_action_keyEquivalent(
                            NSMenuItem::alloc(mtm),
                            &NSString::from_str(&sub.title),
                            None,
                            &NSString::from_str(""),
                        )
                    };
                    item.setSubmenu(Some(&submenu));
                    item.setEnabled(sub.enabled);
                    menu.addItem(&item);
                }
                MenuEntry::Item(item) => {
                    let (action, key, mods) = item_action(item);
                    let nsitem = unsafe {
                        NSMenuItem::initWithTitle_action_keyEquivalent(
                            NSMenuItem::alloc(mtm),
                            &NSString::from_str(&item.label),
                            Some(action),
                            &NSString::from_str(&key),
                        )
                    };
                    nsitem.setKeyEquivalentModifierMask(mods);
                    nsitem.setEnabled(item.enabled);
                    if let Some(checked) = item.checked {
                        nsitem.setState(isize::from(checked));
                    }
                    let low = match item.role.and_then(MenuRole::edit_command) {
                        Some(edit) => EDIT_TAG + edit_index(edit),
                        None if item.role == Some(MenuRole::Quit) => QUIT_TAG,
                        None => i64::from(item.id.0),
                    };
                    nsitem.setTag(tag(surface, low));
                    // Items whose selector the platform owns (About, Hide,
                    // the Window commands) go up the responder chain; the
                    // ones that mean something to the program target us.
                    if item.role.and_then(role_selector).is_none() {
                        unsafe { nsitem.setTarget(Some(target)) };
                    }
                    menu.addItem(&nsitem);
                }
            }
        }
        menu
    }

    /// The action, key equivalent and modifiers of one item.
    fn item_action(item: &MenuItemDesc) -> (Sel, String, NSEventModifierFlags) {
        let action = item
            .role
            .and_then(role_selector)
            .unwrap_or_else(|| sel!(byardMenuAction:));
        let (key, mods) = item.shortcut.as_ref().map_or_else(
            || (String::new(), NSEventModifierFlags::empty()),
            key_equivalent,
        );
        (action, key, mods)
    }

    /// How a chord is written on an `NSMenuItem`: a one-character key and the
    /// `AppKit` modifier mask. A named key (an arrow, `Escape`) has no single
    /// character and is left to the program's shortcut table.
    pub(super) fn key_equivalent(chord: &KeyChord) -> (String, NSEventModifierFlags) {
        let key = if chord.key.chars().count() == 1 {
            chord.key.to_lowercase()
        } else {
            String::new()
        };
        let mut mods = NSEventModifierFlags::empty();
        if chord.mods.shift {
            mods |= NSEventModifierFlags::Shift;
        }
        if chord.mods.ctrl {
            mods |= NSEventModifierFlags::Control;
        }
        if chord.mods.alt {
            mods |= NSEventModifierFlags::Option;
        }
        if chord.mods.meta {
            mods |= NSEventModifierFlags::Command;
        }
        (key, mods)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use byard_core::menu::MenuItemDesc;

        #[test]
        fn a_tag_carries_the_surface_and_the_command() {
            let surface = SurfaceId::new(7);
            assert_eq!(untag(tag(surface, 42)), (surface, 42));
            assert_eq!(
                untag(tag(surface, EDIT_TAG + edit_index(EditCommand::Paste))),
                (surface, EDIT_TAG + 4)
            );
            assert_eq!(edit_at(4), Some(EditCommand::Paste));
            assert_eq!(edit_at(99), None);
        }

        #[test]
        fn a_chord_becomes_a_key_equivalent_and_a_named_key_has_none() {
            let (key, mods) = key_equivalent(&KeyChord::parse("cmd+shift+t").expect("a chord"));
            assert_eq!(key, "t");
            assert!(mods.contains(NSEventModifierFlags::Command));
            assert!(mods.contains(NSEventModifierFlags::Shift));
            assert!(!mods.contains(NSEventModifierFlags::Option));

            // An arrow is no single character: the program's shortcut table
            // still binds it, the menu simply shows no key equivalent.
            let (key, mods) = key_equivalent(&KeyChord::parse("mod+Left").expect("a chord"));
            assert_eq!(key, "");
            assert!(mods.contains(NSEventModifierFlags::Command));
        }

        #[test]
        fn a_program_bar_keeps_the_standard_menus_it_lacks() {
            let written = MenuBarDesc {
                menus: vec![
                    MenuDesc::new(byard_core::menu::MenuId(1), "File")
                        .with(MenuEntry::Item(MenuItemDesc::new(MenuItemId(1), "Open"))),
                ],
            };
            let bar = effective_bar(Some(&written));
            let titles: Vec<&str> = bar.menus.iter().map(|m| m.title.as_str()).collect();
            assert_eq!(titles[1], "File");
            assert!(titles.contains(&"Edit"));
            assert!(titles.contains(&"Window"));
            // The App menu is first, as macOS expects.
            assert_eq!(titles[0], app_name());
        }

        #[test]
        fn about_and_hide_are_the_platforms_own_items_and_quit_asks_the_windows() {
            assert_eq!(role_selector(MenuRole::Quit), None);
            QUIT.store(true, Ordering::Relaxed);
            assert!(take_quit());
            assert!(!take_quit(), "it is asked once");
            assert_eq!(
                role_selector(MenuRole::About),
                Some(sel!(orderFrontStandardAboutPanel:))
            );
            assert_eq!(role_selector(MenuRole::Copy), None);
            assert_eq!(role_selector(MenuRole::Preferences), None);
        }
    }
}

/// The message hook of a Win32 menu (see [`win32::msg_hook`]).
#[cfg(target_os = "windows")]
pub(crate) fn msg_hook(msg: *const core::ffi::c_void) -> bool {
    win32::msg_hook(msg)
}

#[cfg(target_os = "windows")]
mod win32 {
    #![allow(unsafe_code)]

    use std::sync::Mutex;

    use byard_core::SurfaceId;
    use byard_core::menu::{
        ContextMenuDesc, EditCommand, MenuBarDesc, MenuChange, MenuCommand, MenuDesc, MenuEntry,
        MenuItemId, MenuRole,
    };
    use windows::Win32::Foundation::{HWND, POINT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateMenu, CreatePopupMenu, DestroyMenu, GetMenu, HMENU, MF_CHECKED,
        MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG, SetMenu, TPM_LEFTALIGN, TPM_RIGHTBUTTON,
        TPM_TOPALIGN, TrackPopupMenuEx, WM_COMMAND,
    };
    use windows::core::PCWSTR;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    /// Commands raised by Win32 menu items, waiting for the event loop.
    static COMMANDS: Mutex<Vec<(SurfaceId, MenuCommand)>> = Mutex::new(Vec::new());

    /// The window handle and scale of each surface.
    static WINDOWS: Mutex<Vec<(isize, SurfaceId, f32)>> = Mutex::new(Vec::new());

    /// Where an edit command starts in a command id; ids below it are items.
    const EDIT_TAG: i64 = 0x8000_0000;

    const EDITS: [EditCommand; 6] = [
        EditCommand::Undo,
        EditCommand::Redo,
        EditCommand::Cut,
        EditCommand::Copy,
        EditCommand::Paste,
        EditCommand::SelectAll,
    ];

    fn edit_index(edit: EditCommand) -> i64 {
        EDITS
            .iter()
            .position(|e| *e == edit)
            .map_or(0, |i| i64::try_from(i).unwrap_or(0))
    }

    fn edit_at(index: i64) -> Option<EditCommand> {
        usize::try_from(index)
            .ok()
            .and_then(|i| EDITS.get(i).copied())
    }

    pub(crate) fn attach(surface: SurfaceId, window: &winit::window::Window) {
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(h) = handle.as_raw() else {
            return;
        };
        #[allow(clippy::cast_possible_truncation)]
        let scale = window.scale_factor() as f32;
        if let Ok(mut windows) = WINDOWS.lock() {
            windows.retain(|(_, s, _)| *s != surface);
            windows.push((h.hwnd.get(), surface, scale));
        }
    }

    pub(crate) fn detach(surface: SurfaceId) {
        if let Ok(mut windows) = WINDOWS.lock() {
            windows.retain(|(_, s, _)| *s != surface);
        }
    }

    fn window_of(surface: SurfaceId) -> Option<(isize, f32)> {
        WINDOWS
            .lock()
            .ok()?
            .iter()
            .find(|(_, s, _)| *s == surface)
            .map(|(h, _, scale)| (*h, *scale))
    }

    fn surface_of(hwnd: isize) -> Option<SurfaceId> {
        WINDOWS
            .lock()
            .ok()?
            .iter()
            .find(|(h, _, _)| *h == hwnd)
            .map(|(_, s, _)| *s)
    }

    pub(crate) fn take_commands() -> Vec<(SurfaceId, MenuCommand)> {
        COMMANDS
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }

    fn queue(surface: SurfaceId, command: MenuCommand) {
        if let Ok(mut queue) = COMMANDS.lock() {
            queue.push((surface, command));
        }
    }

    /// The message hook: a `WM_COMMAND` from a menu of ours becomes a command.
    /// Returns whether winit's own dispatch is disabled, which it never is.
    pub(crate) fn msg_hook(msg: *const core::ffi::c_void) -> bool {
        let msg = unsafe { &*msg.cast::<MSG>() };
        if msg.message != WM_COMMAND {
            return false;
        }
        let Ok(id) = i64::try_from(msg.wParam.0 & 0xFFFF) else {
            return false;
        };
        let Some(surface) = surface_of(msg.hwnd.0 as isize) else {
            return false;
        };
        let command = if id >= EDIT_TAG {
            edit_at(id - EDIT_TAG).map(MenuCommand::Edit)
        } else {
            u32::try_from(id)
                .ok()
                .map(|id| MenuCommand::Activate(MenuItemId(id)))
        };
        if let Some(command) = command {
            queue(surface, command);
        }
        false
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn append(
        menu: HMENU,
        flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS,
        id: usize,
        text: &str,
    ) {
        let text = wide(text);
        unsafe {
            let _ = AppendMenuW(menu, flags, id, PCWSTR::from_raw(text.as_ptr()));
        }
    }

    /// One menu description as a Win32 menu. `top` makes a menu bar's menu
    /// (`CreateMenu`), anything else a popup (`CreatePopupMenu`).
    fn build_menu(desc: &MenuDesc, surface: SurfaceId, top: bool) -> HMENU {
        let menu =
            unsafe { if top { CreateMenu() } else { CreatePopupMenu() } }.unwrap_or_default();
        for entry in &desc.entries {
            match entry {
                MenuEntry::Separator => append(menu, MF_SEPARATOR, 0, ""),
                MenuEntry::Submenu(sub) => {
                    let child = build_menu(sub, surface, false);
                    let title = wide(&sub.title);
                    unsafe {
                        let _ = AppendMenuW(
                            menu,
                            MF_POPUP,
                            child.0 as usize,
                            PCWSTR::from_raw(title.as_ptr()),
                        );
                    }
                }
                MenuEntry::Item(item) => {
                    let mut flags = MF_STRING;
                    if !item.enabled {
                        flags |= MF_GRAYED;
                    }
                    if item.checked == Some(true) {
                        flags |= MF_CHECKED;
                    }
                    let mut label = item.label.clone();
                    if let Some(chord) = &item.shortcut {
                        label.push('\t');
                        label.push_str(&chord.label());
                    }
                    let low = match item.role.and_then(MenuRole::edit_command) {
                        Some(edit) => EDIT_TAG + edit_index(edit),
                        None => i64::from(item.id.0),
                    };
                    let _ = surface;
                    if let Ok(id) = usize::try_from(low) {
                        append(menu, flags, id, &label);
                    }
                }
            }
        }
        menu
    }

    fn install(surface: SurfaceId, bar: Option<&MenuBarDesc>) {
        let Some((hwnd, _)) = window_of(surface) else {
            return;
        };
        let hwnd = HWND(hwnd as *mut core::ffi::c_void);
        let old = unsafe { GetMenu(hwnd) };
        let old = (!old.is_invalid()).then_some(old);
        let Some(bar) = bar else {
            unsafe {
                let _ = SetMenu(hwnd, None);
                if let Some(old) = old {
                    let _ = DestroyMenu(old);
                }
            }
            return;
        };
        let menu = unsafe { CreateMenu() }.unwrap_or_default();
        for desc in &bar.menus {
            let sub = build_menu(desc, surface, false);
            let title = wide(&desc.title);
            unsafe {
                let _ = AppendMenuW(
                    menu,
                    MF_POPUP,
                    sub.0 as usize,
                    PCWSTR::from_raw(title.as_ptr()),
                );
            }
        }
        unsafe {
            let _ = SetMenu(hwnd, Some(menu));
            if let Some(old) = old {
                let _ = DestroyMenu(old);
            }
        }
    }

    fn open_context(surface: SurfaceId, pos: (f32, f32), menu: &ContextMenuDesc) {
        let Some((hwnd, scale)) = window_of(surface) else {
            return;
        };
        if !menu.enabled || menu.entries.is_empty() {
            return;
        }
        let desc = MenuDesc {
            id: byard_core::menu::MenuId(0),
            title: String::new(),
            enabled: true,
            entries: menu.entries.clone(),
        };
        let hmenu = build_menu(&desc, surface, false);
        let hwnd = HWND(hwnd as *mut core::ffi::c_void);
        #[allow(clippy::cast_possible_truncation)]
        let mut point = POINT {
            x: (pos.0 * scale) as i32,
            y: (pos.1 * scale) as i32,
        };
        unsafe {
            let _ = ClientToScreen(hwnd, &raw mut point);
            let _ = TrackPopupMenuEx(
                hmenu,
                (TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON).0,
                point.x,
                point.y,
                hwnd,
                None,
            );
            let _ = DestroyMenu(hmenu);
        }
    }

    pub(crate) fn apply(changes: Vec<MenuChange>) {
        for change in changes {
            match change {
                MenuChange::SetMenuBar { surface, bar } => install(surface, bar.as_ref()),
                MenuChange::OpenContextMenu { surface, pos, menu } => {
                    open_context(surface, pos, &menu);
                }
                MenuChange::UpdateContextMenu { .. } | MenuChange::CloseContextMenu { .. } => {}
            }
        }
    }
}
