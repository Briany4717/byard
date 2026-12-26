# Menus

A desktop app has a menu bar and a right-click menu, and Byard draws both from
the same five elements: `MenuBar`, `Menu`, `MenuItem`, `Separator` and
`ContextMenu`.

## A menu bar

```byld
View Main() {
    var tabs = 1
    var pinned = false
    MenuBar {
        Menu("File") {
            MenuItem("New Tab") #[shortcut: "mod+t"] => { tabs += 1 }
            MenuItem("Close Tab") #[shortcut: "mod+w", enabled: tabs > 1] => { tabs -= 1 }
        }
        Menu("View") {
            MenuItem("Pin") #[checked: pinned] => { pinned = !pinned }
            Menu("Zoom") {
                MenuItem("Zoom In") #[shortcut: "mod+="] => { }
            }
        }
    }
    Text("{tabs} tab(s)")
}
```

`MenuBar` is the bar of a window: at the top of a single-window program, or
inside a `Window` when the program has several. A `Menu` is a title in the bar
or a submenu in another menu, and a `MenuItem` is one entry. `Separator` draws a
divider between groups.

Every attribute is reactive, including the label: `enabled: tabs > 1` grays the
item out as the count changes, `checked: pinned` shows a check mark, and an open
menu follows them. A `MenuItem` with a `shortcut` binds that chord exactly as a
`shortcut` member does, so it fires whether or not the menu is open, and the
chord the menu shows is the one it bound.

A `role:` makes an item the platform's own:

```byld
View Main() {
    MenuBar {
        Menu("Edit") {
            MenuItem("Copy") #[role: copy] => { }
            MenuItem("Paste") #[role: paste] => { }
        }
    }
    Text("edit")
}
```

The roles are `about`, `quit`, `hide`, `hide_others`, `show_all`,
`preferences`, `undo`, `redo`, `cut`, `copy`, `paste`, `select_all`,
`minimize`, `zoom`, `fullscreen` and `close_window`.

## A context menu

```byld
View Main() {
    var pinned = false
    Row #[width: 240, height: 60, p: 12, radius: 8] {
        Text("A tab")
        ContextMenu {
            MenuItem("Duplicate") => { }
            MenuItem("Pin") #[checked: pinned] => { pinned = !pinned }
            Separator
            MenuItem("Close") => { }
        }
    }
}
```

A `ContextMenu` is written inside the element it belongs to. A right click
(Ctrl-click on macOS, a long press on a touch screen) on that element opens it
at the pointer. Its entries are the same `MenuItem`s, `Menu`s and `Separator`s a
menu bar holds.

## Where the menus are drawn

On macOS and Windows the menus are the platform's: an `NSMenu` or a Win32 menu,
which the platform draws and a screen reader can read. On Linux there is no
common global menu, so Byard draws the bar at the top of the window and each
menu as a popup under its title, with `menu_bar`, `menu` and `menu_item` roles
in the accessibility tree. `byard shot` draws them the same way on every
platform, so a layout check is the same everywhere.

On macOS an app that writes no `MenuBar` still has the standard App menu
(About, Hide, Hide Others, Show All, Quit), Edit menu (Undo, Redo, Cut, Copy,
Paste, Select All, routed to the focused text field or platform view) and Window
menu (Minimize, Zoom, Full Screen, Close).

Quit (`Cmd+Q`) asks every window to close, as its button does, so each runs its
`close =>`: a window that asks whether to save stays until it is answered, and the
program ends when none is left. Quitting from the Dock, or as the computer turns
off, ends the program without asking.

## What the checker says

- A `MenuItem` or `Separator` outside a `Menu` or `ContextMenu` is
  `MenuItemOutsideMenu`.
- A `Menu` outside a `MenuBar`, a menu or a `ContextMenu` is
  `MenuOutsideMenuBar`.
- A `MenuBar` that is not at the surface level is `MisplacedMenuBar`, and two in
  one surface are `DuplicateMenuBar`.
- `popup: true` on an `Overlay` whose content anchors to nothing is
  `PopupNeedsAnchor`.

## Popup overlays

An anchored `Overlay` can leave the window when the platform supports it:

```byld
View Main() {
    Column #[width: 200, height: 40] as field { Text("field") }
    Overlay #[popup: true] {
        Column #[anchor_to: field, anchor_edge: below, width: 200] {
            Text("suggestion")
        }
    }
}
```

`popup: true` makes the overlay a surface of its own when the program has
surfaces to make it of (a `Window` or a `Panel`), placed against the anchor:
an `xdg_popup` of the window on Wayland (every program runs on Byard's shell
backend in a Wayland session, so a menu can extend outside the window), an
override-redirect window on X11 (created hidden and shown when its first
frame is drawn, so it never opens black), and an owned popup window on Windows
and macOS. In the one implicit window of a single-window program it is drawn
inside, as before. Without `popup: true` an overlay is always drawn inside its
window.
