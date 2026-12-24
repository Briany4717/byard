# RFC-0071: Shortcuts, native menus, and overlays that leave the window

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-07
- **Last updated:** 2026-12-07
- **Depends on:** RFC-0003 (events), RFC-0042 (accessibility), RFC-0066 (overlays,
  focus scopes, menus as roles, `anchor_to`), RFC-0068 (surfaces, panel popups,
  section 7's deferred question), RFC-0069 (platform views, promoted overlays,
  focus with an OS view).
- **Issues:** #582, #587.

> **Placement:** `docs/rfcs/0071-shortcuts-menus-and-popups.md`

---

## Summary

Three things every desktop app has and a Byard app cannot:

1. **Shortcuts** that work wherever focus is: `shortcut "mod+t" => openTab()`.
2. **Native menus**: a `MenuBar` (the macOS menu bar, the Windows window menu) and a
   `ContextMenu`, drawn by the platform, with items whose label, `enabled`, `checked`
   and chord are reactive, and the standard App, Edit and Window menus on macOS by
   default.
3. **Popups for windows**: an anchored `Overlay` can opt into being its own platform
   surface (`popup: true`), so a dropdown or a suggestion list may extend past the
   window's edge. RFC-0068 section 7 left this for its own RFC; this is it.

## Motivation

- `key_down` goes to the focused element and its ancestors (RFC-0003). An app wires its
  shortcuts at the root and loses them when focus is in a text field, an overlay with a
  focus scope, a second window, or a platform view (RFC-0069).
- A macOS app with no menu bar has no Quit, no Hide and no Edit menu, so Cmd+Q does
  nothing and Cmd+C in a `TextField` works only because Byard's editing handles it,
  not because the system knows the app can copy. Windows and Linux users expect a menu
  bar in most document apps.
- A menu built from `Overlay` and `a11y_role: menu` (RFC-0066) is clipped to its window
  and cannot be drawn above a platform view except through promotion (RFC-0069
  section 6). A right-click menu near the bottom of a small window is cut off.

## Guide-level explanation

### Shortcuts

```
View Main() {
    var tabs: List<Str> = ["about:blank"]
    shortcut "mod+t" => { tabs = tabs.push("about:blank") }
    shortcut "mod+shift+]" => nextTab()
    shortcut "mod+l" #[enabled: !editing] => focusAddress()
    …
}
```

A `shortcut` is a member of a view, like `every`. It is active while the view is
mounted, in every window of the program. `mod` is Cmd on macOS and Ctrl elsewhere,
the same chord syntax `byard shot --key` takes today.

### A menu bar

```
MenuBar {
    Menu("File") {
        MenuItem("New Tab") #[shortcut: "mod+t"] => newTab()
        MenuItem("Close Tab") #[shortcut: "mod+w", enabled: tabs.len > 1] => closeTab()
        Separator
        MenuItem("Print…") #[shortcut: "mod+p"] => print()
    }
    Menu("View") {
        MenuItem("Show Bookmarks") #[checked: showBookmarks] => showBookmarks = !showBookmarks
        Menu("Zoom") {
            MenuItem("Zoom In") #[shortcut: "mod+="] => zoom += 0.1
            MenuItem("Zoom Out") #[shortcut: "mod+-"] => zoom -= 0.1
        }
    }
}
```

A `MenuBar` goes at the surface level (in a single-window program, in `Main`; in a
multi-surface program, inside a `Window`). On macOS the bar belongs to the app and
follows the key window. A `MenuItem` with a `shortcut` binds it, so the chord works
with the menu closed, and the menu shows the chord.

### A context menu

```
Row #[gap: 8] {
    Text(tab.title)
    ContextMenu {
        MenuItem("Duplicate") => duplicate(tab)
        MenuItem("Pin") #[checked: tab.pinned] => pin(tab)
        Separator
        MenuItem("Close") => close(tab)
    }
}
```

A `ContextMenu` is written inside the element it belongs to. A secondary click (right
click, Ctrl-click on macOS, a long press on a touch screen) or the Menu key on that
element opens it at the pointer. It is a native menu on macOS and Windows and an
`xdg_popup` on Wayland, so it can leave the window and is always above a platform view.

### A popup overlay

```
TextField #[bind: address] as field
when suggestions.len > 0 {
    Overlay #[popup: true] {
        Column #[anchor_to: field, anchor_edge: below, width: match(field)] {
            for s in suggestions key s { Button(s) => go(s) }
        }
    }
}
```

`popup: true` on an anchored `Overlay` makes it its own surface, positioned by the
platform relative to the anchor, and free to extend past the window.

## Reference-level explanation

### 1. Chords

A chord is the string form `byard shot --key` and `byard test` already parse
(`KeyModifiers::parse_chord` in `byard-core/src/platform.rs`): modifiers `mod`, `ctrl`,
`alt` (`option`), `shift`, `cmd` (`super`, `win`), joined by `+`, then one key name.
`mod` is `cmd` on macOS and `ctrl` elsewhere; writing `cmd` or `ctrl` explicitly binds
exactly that key on every platform. The key is a logical key (what the layout produces:
`]` on a US layout and `+` on a German one are what they say), except for named keys
(`Left`, `F5`, `Escape`, `Tab`). A chord literal is checked by `byard check`: an unknown
key or modifier is `UnknownKey` with the nearest suggestion, and a chord that the
platform reserves (`cmd+tab`, `alt+f4`, `ctrl+alt+delete`) is `ReservedShortcut`.

### 2. `shortcut`

```
shortcut := "shortcut" STRING ("#[" attrs "]")? "=>" action
```

`shortcut` is a contextual word at view-member position. Attributes: `enabled: Bool`
(reactive), `repeat: Bool` (default `false`: a held chord fires once; `true` fires on
key repeat, for zoom and navigation).

**Registry.** Mounted shortcuts are kept in one program-wide table keyed by
`(modifiers, key)`, a hash map, so a key press costs one lookup, not a walk of the tree.
Each entry holds a stack of (owner scope, action, enabled) in mount order.

**Resolution order for a key press**, on the logic thread:

1. A focused `TextField` gets the key first if it is an editing key it handles (its
   documented table: `mod+a`, `mod+c`, `mod+x`, `mod+v`, `mod+z`, word moves, arrows).
   A single-line field yields plain Up and Down to an enabled shortcut.
   A multiline field or an active IME composition keeps both keys.
2. The focused element's `key_down` handlers, bubbling as RFC-0003 says. A handler that
   runs stops the key.
3. The shortcut table: the innermost (most recently mounted, still enabled) entry for
   the chord runs. The surface the key arrived on does not matter: one program, one
   table (RFC-0068 section 5).
4. Otherwise nothing.

With a platform view focused, RFC-0069 section 7 decides which keys reach step 3.

**Duplicates.** Two `shortcut` members with the same chord in one view are
`DuplicateShortcut` (an error: one of them can never run). Across views the innermost
wins at run time, which is how a dialog's `Escape` overrides the window's.

**Testing.** `byard shot --key mod+t` and `{ key = "mod+t" }` in `byard test` go through
the same resolution.

### 3. Menus

**Elements.**

| Element | Content | Attributes | Children |
|---|---|---|---|
| `MenuBar` | none | none | `Menu` |
| `Menu` | the title, `Str` | `enabled` | `MenuItem`, `Menu`, `Separator`, `for`, `when` |
| `MenuItem` | the label, `Str` | `shortcut`, `enabled`, `checked`, `role`, `icon` | none |
| `Separator` | none | none | none |
| `ContextMenu` | none | `enabled` | as `Menu` |

`=> action` after a `MenuItem` is its activation. `role` is one of `about`, `quit`,
`hide`, `hide_others`, `show_all`, `preferences`, `undo`, `redo`, `cut`, `copy`,
`paste`, `select_all`, `minimize`, `zoom`, `fullscreen`, `close_window`; an item with a
role is placed and behaves as the platform's standard item (on macOS, `preferences` goes
in the App menu as Settings with `cmd+,`). Every attribute is reactive, including the
label; a change updates the native item in place, also while the menu is open.

**Checks.** `MenuBar` outside the surface level is `MisplacedMenuBar`. Two `MenuBar`s
in one surface are `DuplicateMenuBar`. A `MenuItem` outside a `Menu` or `ContextMenu` is
`MenuItemOutsideMenu`. A `ContextMenu` must have a parent element that can receive a
secondary press, which every element can.

**Platforms.**

- **macOS.** `NSMenu` and `NSMenuItem`, built on the main thread from a description the
  logic thread sends through the relay (`MenuChange`, applied like `SurfaceChange`). Items
  call back with an id, which arrives as an `InputEvent` and runs the action in the next
  tick. With no `MenuBar`, the app still gets App (About, Settings when the app has a
  `preferences` item, Hide, Hide Others, Show All, Quit), Edit (Undo, Redo, Cut, Copy,
  Paste, Select All, routed to the focus owner: Byard's editing or a platform view's
  responder) and Window (Minimize, Zoom, the window list). A `MenuBar` in a `Window`
  makes that window's bar the app's while the window is key.
- **Windows.** A Win32 `HMENU` attached to the window. Chords are shown with
  `\t`-separated accelerator text; the shortcut table (section 2) does the binding, not
  an accelerator table, so behaviour is the same with the menu open or closed.
- **Linux.** There is no common global menu. A `MenuBar` is drawn by Byard as a row at
  the top of the window from the same description (a built-in view with
  `a11y_role: menu_bar`), with its menus as popups (section 4). This is documented, and
  `byard shot` draws it the same way on every platform for layout checks.
- **Context menus** are `NSMenu.popUpContextMenu` on macOS, `TrackPopupMenuEx` on Windows,
  and an `xdg_popup` (Wayland) or an override-redirect window (X11) drawn by Byard on
  Linux. The secondary press (or the Menu key, or Shift+F10) on an element with a
  `ContextMenu` child opens it at the pointer (at the element's start for the keyboard).
  Windows' `TrackPopupMenuEx` runs a modal loop on the main thread; the logic and
  render threads keep running, so animations do not stop while it is open.

**Accessibility.** Native menus are accessible through the platform. Byard-drawn menus
on Linux are a `menu_bar` and `menu` with `menu_item`s in the AccessKit tree, using
RFC-0066's keyboard model.

### 4. Popup overlays

`popup: true` on an `Overlay` whose content has `anchor_to` makes it a surface of its own:

- **macOS.** A borderless, non-activating `NSPanel` child window of the anchor's window,
  ordered above it, positioned in screen coordinates from the anchor rect and RFC-0066's
  edge and alignment, flipped by Byard when it would leave the screen (`NSScreen.visibleFrame`).
- **Windows.** An owned `WS_POPUP` window with `WS_EX_NOACTIVATE`, positioned the same way
  against the monitor's work area.
- **Wayland.** An `xdg_popup` with a positioner, as RFC-0068 section 7 does for panels;
  winit windows on Wayland get it through the same Wayland code (the window's `xdg_surface`
  reached through its raw handle). The compositor flips and slides.
- **X11.** An override-redirect window.

Each popup surface uses the program's `Device`, pipelines and atlases (RFC-0068 section 5)
and draws only when its content changes. A popup that is a focus scope (a menu, a dialog,
a modal) takes the keyboard (on Wayland with `xdg_popup.grab`) and closes on a click
outside, which runs `dismiss`. Without `popup: true`, overlays behave as they do today, so
no existing app changes.

`popup: true` without an `anchor_to` in its content is `PopupNeedsAnchor`.

## Cost

- No `shortcut`, no menu, no popup: nothing is constructed. The shortcut table is created
  on the first registration.
- A key press with shortcuts registered: one hash lookup.
- Menus: rebuilt only for the items whose attributes changed.
- A popup: one surface while open, freed when it closes.

## Drawbacks

- Linux gets a Byard-drawn menu bar, which looks different from the native ones on the
  other two. There is no native one to use.
- Two ways to make a menu: native `ContextMenu` and RFC-0066's role-based overlay menus.
  The guide says when to use which: native for app commands, overlay menus for menus that
  are part of the content's design (a design system's dropdown).

## Rationale and alternatives

- **Shortcuts as `key_down` on the root with a "global" flag.** Keeps one mechanism, and
  makes every global key a handler that runs on every key press, in tree order.
- **Accelerator tables per platform.** Native on Windows, but then the menu and the
  shortcut can disagree, and macOS and Linux need their own path anyway.
- **All anchored overlays as popups.** RFC-0068 section 7 rejected changing every app's
  behaviour; an opt-in keeps that.
- **muda (the menu crate tao uses).** It covers macOS and Windows menus and would save code,
  and it owns its own event channel and item ids, which would have to be bridged into the
  relay and the reactive attributes anyway. Byard's menus are a description diffed on the
  logic thread; the platform calls are a small part of it. Building on the `objc2` and
  `windows` crates Byard already uses keeps one model.

## Prior art

- SwiftUI's `.keyboardShortcut` and `CommandMenu`, Compose Desktop's `MenuBar` and
  `onPreviewKeyEvent`, Electron's `Menu` with `accelerator`, Tauri's menus (muda).
- Browsers' handling of shortcuts over web content: chrome shortcuts first for registered
  chords, the page for the rest, which RFC-0069 section 7 follows.

## Resolved questions

### Q1, do shortcuts beat the focused element's `key_down`

**Options.** (a) Shortcuts first. (b) The focused element first, then shortcuts. (c) The
focused element first only for text fields.

**Resolution: (b) with text editing ahead of both.** An element that handles a key has the
most specific intent (a custom list that uses `mod+a` to select all its rows). A global
shortcut overriding it would make building such an element impossible; the reverse is one
line (do not handle the key). Text editing keys are listed and fixed, so a shortcut that
collides with them is the app's mistake, and `byard check` warns when a `shortcut` uses one
of them (`ShortcutShadowedByTextEditing`). Plain Up and Down are conditional
and therefore draw no warning.

### Q2, where a `MenuBar` lives in a multi-window program

**Options.** (a) One per program. (b) One per `Window`. (c) Both.

**Resolution: (b).** Windows and Linux attach a menu bar to a window. On macOS the bar
changes with the key window, which is exactly per-window bars applied to the one bar. A
program that wants the same bar everywhere writes it in a view and uses that view in each
window.

### Q3, how a context menu is attached

**Options.** (a) An attribute holding a block. (b) A child element. (c) An action that opens
a named menu.

**Resolution: (b).** byld has no attribute that takes elements, and adding one only for this
is a new kind of value. A child reads naturally, needs no wiring, and works with `when` and
`for` inside it like any menu.

## Future possibilities

- The macOS Services menu and the Help menu's search, through `role`.
- A dock menu (`NSApplication.dockMenu`) and Windows jump lists.
- Global (system-wide) shortcuts, which need permissions on every platform and are a
  separate capability.
