# RFC-0073: Desktop integration, the title bar, drag and drop, gestures, cursors and system services

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-07
- **Last updated:** 2026-12-07
- **Depends on:** RFC-0003 (events), RFC-0026 (deep links), RFC-0028 (capabilities),
  RFC-0045 (the Linux bundle), RFC-0067 (`window`), RFC-0068 (surfaces, the Wayland
  code below winit), RFC-0069 (native view input), RFC-0071 (menus).
- **Issues:** #586, #588, #589, #590, #591, #592.

> **Placement:** `docs/rfcs/0073-desktop-integration.md`

---

## Summary

The pieces that make a Byard window behave like a desktop app's window, each small, all
missing:

1. **The title bar.** `titlebar: .hidden` keeps the platform's window buttons over the
   app's content; `drag_region: true` marks what moves the window; `window.safe_insets`
   says where the buttons are.
2. **Drag and drop.** Files, URLs, text and images dropped on an element; elements dragged
   out to other apps; a drag that ends outside every window, for tearing a tab off.
3. **Gestures.** Pinch, rotate, two-finger swipe and smart zoom, and the phase and
   precision of every wheel event.
4. **Cursors.** A `cursor` attribute on every element, and `set_cursor` for native views.
5. **System services.** A `System` capability: open a URL, reveal a file, the open and
   save panels, notifications, a badge and progress on the dock or taskbar. And in the
   bundle: the URL schemes and file types the app handles, delivered to a running app.

## Motivation

The platform host handles fifteen winit window events (`CursorMoved`, `KeyboardInput`,
`Resized` and the rest) and none of `DroppedFile`, `HoveredFile`, `PinchGesture`,
`PanGesture`, `RotationGesture`, `DoubleTapGesture` or `Occluded`. It never calls
`set_cursor` or `drag_window`. There is no capability that opens anything outside the
app. Deep links (RFC-0026) arrive only from `--deep-link`: nothing registers the app for
a scheme, and a link clicked in another app does not reach a running one.

Each gap is small, and together they are why an app on Byard does not feel native: links
show an arrow, the window cannot have a tab strip in its title bar, a file cannot be
dropped on it, a trackpad swipe does not go back, and a downloaded file cannot be
revealed in Finder.

## Guide-level explanation

```
Window #[title: "Browser", titlebar: .hidden] {
    Column #[grow: 1] {
        Row #[drag_region: true, height: 38, p: (left: window.safe_insets.left)] {
            for t in tabs key t.id { Tab(t) }
            Button("+") => newTab()
        }
        WebView #[url: current, grow: 1,
                  drop_accept: [.urls, .files], drop(d) => open(d.urls[0] ?? "")]
    }
}
```

```
Text("byard.dev") #[cursor: pointer, color: 0x3B82F6] => system.openUrl("https://byard.dev")
```

```
inject System as system
Button("Save as") => system.saveFile({ name: "page.html", types: ["html"] })
    ok path => { savePage(path) }
```

```
NavStack(path: path) #[gestures: true] { … }      // two-finger swipe goes back
ZStack #[pinch(e) => zoom = zoom * e.scale] { … }
```

```toml
[bundle.url_schemes]
schemes = ["byard-browser"]

[bundle.file_types.html]
extensions = ["html", "htm"]
mime = "text/html"
role = "viewer"
```

## Reference-level explanation

### 1. The title bar

**Attributes on `Window`** (and on the implicit window, through `[project]` keys of the
same names):

| Attribute | Type | Default | |
|---|---|---|---|
| `titlebar` | `.visible`, `.hidden` | `.visible` | `.hidden` draws the app's content under where the title bar was and keeps the window buttons |
| `titlebar_buttons_offset` | pair | `(0, 0)` | macOS: moves the traffic lights, to centre them in a taller bar |

`drag_region: true` on any element: a press that starts on it and is not taken by an
element inside it that handles presses (a `Button`, a `TextField`, anything with `tap`,
`drag` or a press state) moves the window. A double press on it does what a double click on
the title bar does on that platform (macOS reads `AppleActionOnDoubleClick`: zoom or
minimise; Windows maximises; Linux follows the window manager).

`window.safe_insets` (a record `{ top, left, bottom, right }`, reactive) is where the window
buttons and, on macOS in full screen, nothing are.

**Platforms.**

- **macOS.** `.hidden` sets `titlebarAppearsTransparent`, `titleVisibility = hidden` and
  `fullSizeContentView` (winit's `WindowAttributesExtMacOS`). The traffic lights stay;
  `titlebar_buttons_offset` repositions their container view. `safe_insets.left` is the
  traffic lights' trailing edge plus the platform's margin. A press on a drag region calls
  `drag_window()` (`performWindowDragWithEvent:`).
- **Windows.** `.hidden` removes the caption and extends the frame into the client area
  (`DwmExtendFrameIntoClientArea` with a zero top margin, handled by subclassing the
  window's procedure for `WM_NCCALCSIZE` and `WM_NCHITTEST`). Byard draws the caption
  buttons itself, as a built-in `WindowControls` view placed at the top right (overridable
  by writing `WindowControls` where the app wants them), and `WM_NCHITTEST` answers
  `HTCAPTION` over drag regions, `HTMINBUTTON`, `HTMAXBUTTON` and `HTCLOSE` over the
  buttons, so Snap Layouts appear on hovering maximise and Aero Snap works.
  `safe_insets.right` is the width of the buttons.
- **Linux.** Under Wayland, client-side decorations are already the app's, so `.hidden`
  removes the title bar Byard would draw and `WindowControls` is the app's to place, as on
  Windows. Drag regions call `xdg_toplevel.move` (winit's `drag_window`) and double press
  toggles maximised. Under X11 the window manager draws the title bar unless
  `decorations: false`; `.hidden` is `decorations: false` plus `WindowControls`.
- **Headless.** `byard shot` draws the macOS traffic lights' area as a placeholder on every
  platform so a layout can be checked against it, and `WindowControls` as it is drawn on
  Windows.

### 2. Drag and drop

**Dropping onto an element.**

- `drop_accept: [.files, .urls, .text, .image]` lists what the element takes (default:
  nothing, so an element without it is never a target).
- Events: `drag_over(d)` and `drag_leave` while a drop hovers it, `drop(d)` when it is
  dropped. `d` is `{ files: List<Str>, urls: List<Str>, text: Str?, image: Bytes?, at: { x, y } }`.
  The state `on drop_target { … }` applies while an accepted drop hovers.
- The innermost element under the pointer that accepts a kind in the drop takes it.
- **Platforms.** winit delivers file drops (`HoveredFile`, `DroppedFile`) on macOS, Windows
  and X11. URLs, text and images, and all drops on Wayland, are not in winit: Byard
  registers its own handler, `NSDraggingDestination` methods added to winit's view class on
  macOS, an OLE `IDropTarget` registered on the HWND on Windows (replacing winit's, which
  `with_drag_and_drop(false)` turns off), and `wl_data_device` on Byard's Wayland
  connection. On X11, files only, through winit.

**Dragging out.** `drag_out: { kind: .file | .url | .text, value: Str }` on an element: a
drag gesture on it that leaves the window becomes an OS drag of that item
(`beginDraggingSessionWithItems` on macOS, `DoDragDrop` on Windows run on the main thread,
`wl_data_device.start_drag` on Wayland). Inside the window it is an ordinary drag
(`drag_start`, `drag`, `drag_end`), so a tab strip can still reorder. X11 drag-out is not
provided: XDND as a source is a large protocol for the platform Byard treats as the
fallback on Linux, and an app can still offer "Copy link".

**Ending outside every window.** `drag_end(e)` gains `outside: Bool` and `screen: { x, y }`,
so an app can open a new `Window` where a tab was dropped. Windows are positioned with
`position:` (added to `Window`'s attributes, in screen coordinates; ignored on Wayland, where
the compositor places windows, which is documented).

**Testing.** `{ drop = { files = ["a.txt"], at = [x, y] } }` in `byard test` and `--drop` in
`byard shot`.

### 3. Gestures and wheel phase

Events, on any element, bubbling like `wheel`:

| Event | Value | Source |
|---|---|---|
| `pinch(e)` | `{ scale, phase }` (scale is the factor since the last event) | `PinchGesture` (macOS), Ctrl+wheel with precise deltas (Windows precision touchpads, as browsers read it), `zwp_pointer_gestures_v1` pinch (Wayland) |
| `rotate(e)` | `{ angle, phase }` | `RotationGesture` (macOS), Wayland pinch's rotation |
| `swipe(e)` | `{ direction, phase, progress }` | macOS `PanGesture` with two fingers past the threshold, horizontal precise wheel with phases elsewhere, Wayland swipe |
| `smart_zoom(e)` | `{ at }` | `DoubleTapGesture` (macOS) |

`phase` is `.began`, `.changed`, `.ended`, `.cancelled`. `wheel(e)` gains `phase`
(the above plus `.momentum`) and `precise` (pixel deltas, from winit's
`MouseScrollDelta::PixelDelta`, against line deltas). `ScrollView` uses them so that
momentum is the platform's rather than simulated, and so that it stops at once when a
precise scroll ends at an edge.

`NavStack #[gestures: true]` goes back on a two-finger swipe from the left, with the
interactive transition following `progress` and cancelling when the gesture is released
under halfway. Forward is not a stack operation and is the app's to handle with `swipe`.

Wayland gestures need `zwp_pointer_gestures_v1` on Byard's Wayland connection, which winit
does not bind; Byard binds it beside the panels' protocols (RFC-0068 section 8b).

Native views receive the same events (RFC-0069 section 10c). Platform views get them from
the OS, and the host does not deliver them twice.

### 4. Cursors

`cursor` on any element: `default`, `pointer`, `text`, `vertical_text`, `crosshair`, `move`,
`grab`, `grabbing`, `not_allowed`, `wait`, `progress`, `help`, `copy`, `alias`, `zoom_in`,
`zoom_out`, the resize cursors (`resize_n`, `resize_e`, `resize_ne`, … `resize_col`,
`resize_row`) and `none`; reactive. Defaults: `text` on `TextField`, `default` on
everything else; `disabled` elements show their own `cursor` if they set one and `default`
otherwise.

The cursor is resolved by the hit test on `CursorMoved`, scroll and layout changes under a
still pointer: the topmost element under the pointer that sets one, else its nearest
ancestor that does. A pressed element keeps its cursor until release (a drag that leaves
it stays `grabbing`). The host calls winit's `set_cursor` only when the resolved cursor
changes, so moving within one element makes no platform call. Wayland uses
`wp_cursor_shape_v1` through winit, with the themed fallback winit provides.

A native view sets the cursor with `cx.set_cursor(icon)` from `on_event`; it applies while
the pointer is over the view.

### 5. The `System` capability

`System` joins `Http`, `Json`, `Store` and `Timer` as a reserved name, checked by
`byard check` like the others.

| Method | Reply | Platforms |
|---|---|---|
| `openUrl(url)` | `ok` when handed over | `NSWorkspace.openURL`, `ShellExecuteW`, the OpenURI portal (falls back to `xdg-open`) |
| `reveal(path)` | `ok` | `activateFileViewerSelectingURLs`, `SHOpenFolderAndSelectItems`, the FileManager1 D-Bus interface |
| `openFile(opts)` | `List<Str>`, empty if cancelled | `NSOpenPanel`, `IFileOpenDialog`, the FileChooser portal |
| `saveFile(opts)` | `Str?`, none if cancelled | `NSSavePanel`, `IFileSaveDialog`, the FileChooser portal |
| `pickFolder(opts)` | `Str?` | as above |
| `notify(n)` | `ok` when posted; `err` `denied` | `UNUserNotificationCenter`, toast notifications (`Windows.UI.Notifications` with the bundle's AUMID), the Notification portal |
| `badge(text)` | `ok` | dock tile badge, taskbar overlay icon; `err` `unsupported` on Linux |
| `progress(fraction?)` | `ok` | dock tile progress, `ITaskbarList3::SetProgressValue`; `unsupported` on Linux |

`opts` for the panels is `{ title?, directory?, name?, types?: List<Str>, multiple?: Bool }`.
Dialogs never block the logic thread: the main thread shows them, as a sheet on macOS
when there is a key window, and the answer arrives as a reply.

**Allowed schemes.** `openUrl` opens `http` and `https` by default. Any other scheme must be
listed in `[system] open_schemes` in `byard.toml`; one not listed is `err` with kind
`scheme_not_allowed`. An app that shows foreign content (a web page) cannot be made to open
`file:` or a custom scheme by that content without the app having said so.

**Notifications.** `on notification_click(id) => …` is a lifecycle member; clicking brings the
app forward and runs it, also when the click relaunches the app (the id arrives at startup).
Permission is asked on the first `notify`. Notifications need a bundle identity: on macOS a
bundled app, on Windows the AUMID `byard bundle` registers; under `byard dev` they go to
standard error with a note saying why.

Dialogs go through `rfd` with its `xdg-portal` backend on Linux (no GTK), behind the default
cargo feature `dialogs`. With the feature off, the methods reply `err` `unsupported` and the
dependency is not compiled.

### 6. URL schemes and file types

```toml
[bundle.url_schemes]
schemes = ["myapp"]
default_browser = false          # true: also claims http and https

[bundle.file_types.<name>]
extensions = ["html"]
mime = "text/html"
role = "viewer"                  # or "editor"
```

`byard bundle` writes them into `CFBundleURLTypes` and `CFBundleDocumentTypes`
(Info.plist), the registry entries the Windows layout's install script registers, and the
`.desktop` file's `MimeType` with `%u` in `Exec`. `default_browser = true` writes
`LSHandlerRank` and the http/https URL types on macOS, `StartMenuInternet` capabilities on
Windows, and `x-scheme-handler/http(s)` on Linux; it makes the app eligible to be chosen as the
default browser, which the user still chooses in the system's settings.

**Delivery.** An incoming URL or file is delivered as a deep link (RFC-0026) to every mounted
`NavStack` with `deep_link: true`, and as the event `on open(item)` (a lifecycle member, with
`{ url: Str?, path: Str? }`) for apps that are not routed by URL:

- macOS: `application:openURLs:` and `application:openFiles:`, added to winit's application
  delegate class at startup (winit 0.30 does not forward them).
- Linux: the OS starts a second process with the URL in its arguments. Byard apps
  are **single instance by default when the bundle declares schemes or file types**: the second
  process sends its arguments over an abstract Unix socket keyed by the bundle id.
  Both peers check the other's effective user ID before transferring arguments.
  `[bundle] single_instance = false` turns it off.

## Cost

- Title bar, cursors, gestures: per-event branches in the host, no allocation; nothing for an app
  that does not use them, beyond the code.
- Drag and drop: one registration per window at creation.
- `System`: dialogs behind a feature; the rest are a handful of platform calls.
- Single instance: one socket listener for apps that declare schemes or file types, parked.

No ceiling in `ci/budgets.toml` is raised. `rfd` is the largest addition; with the `dialogs`
feature on, the binary-size budget measures it, and the PR that adds it reports the delta.

## Drawbacks

- Byard draws the window buttons on Windows and Wayland when the title bar is hidden. They have
  to match the platform's, which change between versions.
- Single instance by default for apps with schemes changes how such apps start. It is what every
  app that handles links does, and it is off for everything else.

## Rationale and alternatives

- **The title bar through winit only.** winit can hide decorations and drag the window, but not
  keep the Windows caption buttons or answer `WM_NCHITTEST`, so Snap Layouts would be lost.
- **Gestures only where winit has them.** Windows precision touchpads and Wayland would get no
  pinch or swipe; reading Ctrl+wheel and binding the Wayland protocol is what browsers do.
- **Dialogs without `rfd`.** Three platform implementations Byard would maintain; `rfd` is the
  common choice, is maintained, and its portal backend avoids GTK.
- **A `Shell` package rather than a built-in capability.** Opening a URL and picking a file are
  what nearly every app needs; making them a package moves the allow-list for schemes out of the
  one place that can enforce it.

## Prior art

Electron's `titleBarStyle: 'hidden'` with `titleBarOverlay`, Tauri's `data-tauri-drag-region`
and its dialog and opener plugins (rfd underneath), SwiftUI's `.onDrop`, `.draggable` and
`.pointerStyle`, Compose Desktop's `WindowDraggableArea`, Chromium's handling of precision
touchpad pinch as Ctrl+wheel, and the XDG desktop portals.

## Resolved questions

### Q1, who draws the window buttons when the title bar is hidden

**Options.** (a) Always the platform. (b) Always Byard. (c) The platform where it can keep them
over the content (macOS), Byard elsewhere.

**Resolution: (c).** macOS keeps the traffic lights for any window with a full-size content view,
and drawing them would break their behaviour (hover, the full-screen menu). Windows and Wayland
have no such mode, so Byard draws them and answers the hit tests that make them behave natively.

### Q2, does `drop` give paths or file handles

**Resolution: paths.** Every platform gives paths for local files, a sandboxed macOS app gets
access to a dropped path for its lifetime, and a controller can open the path. Handles would need
a new value kind in byld for no gain.

### Q3, is single instance the default

**Options.** (a) Never. (b) Always. (c) When the bundle declares schemes or file types.

**Resolution: (c).** An app that handles links must route a second launch to the running one, or
every clicked link opens a new process with a new window and none of the user's state. An app
that handles nothing has no reason to change how it starts.

Linux checks the effective user ID of both peers before sending or reading
arguments. A failed check prevents forwarding. Windows starts another process
and currently has no forwarding pipe.

## Future possibilities

- Share sheets (`NSSharingServicePicker`, the Windows share contract).
- Print, through the platform's print panel, for platform views and for Byard's own content.
- Jump lists and the dock menu (see RFC-0071's future possibilities).
- Touch screens: the gestures above from touch input as well as touchpads.
