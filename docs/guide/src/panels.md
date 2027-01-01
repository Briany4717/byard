# Panels and screens

```byld
View Main() {
    Panel #[edge: top] {
        Text("Hello from the bar") #[p: 8]
    }
}
```

That is a whole program: a bar. The panel sits against the top of the screen, across all
of it, as tall as its text, and windows make room for it.

A `Panel` is a surface that sits against the edges of a screen instead of being a window:
a bar, a dock, a launcher, an on-screen display. It is a Wayland layer surface
(`zwlr_layer_surface_v1`), and like a `Window` it is an element written at the top of the
program, sharing the program's state with every other surface. Everything below is
something to add when the default stops being enough.

A panel's background is transparent: only what the program draws is drawn, and the
pointer goes through to whatever is below wherever the program put nothing that takes it.
A bar drawn as a floating island with rounded corners therefore behaves like one, with
no mask to write.

## Where a panel goes

| Write | It is |
|-------|-------|
| `edge: top` (`bottom`, `left`, `right`) | Against that edge, across all of it |
| `anchor: (top, right)` | In that corner, as large as its content or its `width` and `height` |
| `anchor: bottom` | Centred along the bottom edge |
| neither | Centred on the screen: a launcher, a dialog |

`edge: top` is `anchor: (top, left, right)`, and writing both is
`InvalidAttributeCombination`. `m`, `mt`, `mr`, `mb`, `ml`, `mx` and `my` move the panel
off the edges it is anchored to. Screen edges are physical, so `left` and `right` are
written and never `start` and `end`.

## What a panel takes

| Attribute | Type | Default | |
|-----------|------|---------|-|
| `screen` | `Screen` | the compositor's choice | The screen it is made on. Fixed when the panel is made. |
| `edge`, `anchor` | `top`, `bottom`, `left`, `right` | none | See above. Reactive. |
| `layer` | `background`, `bottom`, `top`, `overlay`, `lock` | `top` | Reactive. `lock` [locks the session](#locking-the-session). |
| `exclusive` | `Bool`, `Float` or `ignore` | `true` with `edge`, else `false` | Whether it reserves space. Reactive. |
| `keyboard` | `none`, `on_demand`, `exclusive` | `none` | Who gets the keys. Reactive. |
| `namespace` | `Str` | the program's app id | The name a compositor's rules match. Fixed when the panel is made. |
| `width`, `height` | `Float` | the content's size | Reactive. |
| `m`, `mt`, `mr`, `mb`, `ml`, `mx`, `my` | `Float` | 0 | Reactive. |
| `input` | `auto`, `all`, `none` | `auto` | Which part of it takes the pointer. |

**Size.** Along an axis the panel is anchored at both ends of, the compositor stretches
it, and the size is the screen's. Along any other it is `width` or `height` when written,
and otherwise the size of its content laid out with that axis unbounded. When the content
changes size (a clock gains a digit), the panel asks for the new size and is drawn at
it, so an island is always as large as what is in it.

A `width` on a panel anchored to left and right, or a `height` on one anchored to top and
bottom, does nothing, and the checker says so (`SizeOnStretchedAxis`).

**`exclusive`.** `true` reserves the panel's thickness along its edge, so maximised
windows start below the bar; a number reserves that many pixels; `false` lets windows go
under it; `ignore` covers what other panels reserved too, as a wallpaper does. A bar on
an `edge` reserves by default, because a bar windows slide under is the surprise nobody
wants on the first run. `exclusive: true` without an `edge` and without three anchors does
nothing, which is `ExclusiveNeedsEdge`.

**`keyboard`.** With `none` the panel never has the keyboard, so a bar does not take the
keys from the window being typed in. A `TextField` or a `key_down` handler in such a panel
could never be used, and the checker warns (`PanelTakesNoKeys`): write
`keyboard: on_demand` for a panel that takes the keys when clicked, or `exclusive` for a
launcher, which has every key while it is shown. A panel with `keyboard: exclusive` is also a
focus scope, like a modal overlay: when it appears, focus goes to its element marked
`autofocus: true`, else to the first element Tab reaches, so a launcher's field can be typed
into at once. `on_demand` and `none` do not move focus.

**`namespace` and `screen`** are fixed when the surface is made, so changing them destroys
the panel and makes it again, with its state. The checker warns when they read a `var`
(`RecreatesSurface`). Everything else is sent to the compositor as it changes.

## The input region

With `input: auto`, the part of a panel that takes the pointer is where the program put
something that does: a `tap` or `long_press` handler, a pointer or drag handler, a `hover`
block, a `ScrollView` (only its pieces [if it says so](layout.md#passing-the-pointer-through)), a `TextField`, a `Slider`, and a modal overlay's scrim. Nothing inside
an `interactive: false` element counts. The rest of the panel lets the pointer
through. It is worked out when the panel is drawn and sent to the compositor only when it
changed. `input: all` takes every press on the panel, and `input: none` takes none, for an
on-screen display.

## A bar on every screen

`screens` is the list of the connected screens, each a `Screen` with `name`,
`description`, `x`, `y`, `width`, `height` and `scale`, ordered by `x` and then `y`. It
is a value like `window`: nothing exists for a program that never reads it.

```byld
View Main() {
    for s in screens key s.name {
        Panel #[screen: s, edge: top, height: 40, namespace: "bar"] {
            Row #[p: 8, gap: 8, align: center, bg: 0xE01C1B22, radius: 12, mx: 8, my: 4] {
                Text(s.name)
                Spacer
                Text("{s.width}x{s.height}")
            }
        }
    }
}
```

When a screen is connected `screens` grows and the `for` gives it its panel; when one is
unplugged its panel goes. `key s.name` is what keeps the other bars as they are: without
it a `for` matches its rows by position, and a screen connected in the middle of the list
would hand each bar the next screen's place, with its state. A `for` that makes panels
without a `key` is `SurfaceForNeedsKey`. A screen that is re-scaled keeps its panels, and
what reads `s.scale` follows.

## Locking the session

A panel in the `lock` layer locks the session and covers its screen. The session is locked for as long
as the program has one, so a lock screen is a `when` around a panel for each screen:

```byld,fragment
var locked = false
when locked {
    for s in screens key s.name {
        Panel #[screen: s, layer: lock, close => locked = false] {
            Column #[grow: 1, align: center, justify: center, bg: 0xFF101218] {
                Text("Locked") #[color: 0xFFFFFFFF, size: 32]
            }
        }
    }
}
```

The panel has the whole screen, every key and every press, so it takes only `screen`, `namespace` and
`close`. From when it is asked the compositor shows nothing else, and a screen that no panel covers is
blank. Overlays are drawn inside the panel, with no popups.

Only dropping the last of these panels unlocks the session. Unplugging a screen does not, and the `for`
covers the next one that is connected. Nor does ending the program, whether it quits or fails: the
session stays locked until a program locks it again and lets go, which Hyprland allows with
`misc:allow_session_lock_restore`. Starting the program again, as an edit to its files does, loses its
`var`s and drops the panel: keep `locked` in a `Store` if the files of a lock screen can change under it.

`close =>` runs when the session is not locked after all: another program has it locked, or the
compositor has no `ext-session-lock-v1`. To check a password there is [`Login`](desktop.md#login), and
`secret: true` for the [`TextField`](controls.md#a-password).

## Popups

A bar is 40 pixels high, so a menu that hangs from it cannot be drawn inside it. In a
`Panel`, an `Overlay` whose first child has `anchor_to` is written the way it is in any
app (see [Layout](layout.md)), and becomes a popup: a surface of its own, placed by the
compositor against the element it names, allowed to be larger than the bar, and flipped to
the other side of the element when there is no room.

```byld
View Main() {
    var open = false
    Panel #[edge: top, height: 40, namespace: "bar"] {
        Row #[pl: 12, align: center] {
            Button("Menu") #[width: 80, height: 30] as menu => open = !open
        }
        when open {
            Overlay #[modal: false] {
                Column #[anchor_to: menu, anchor_edge: below, anchor_gap: 4, width: 180,
                         bg: 0x2B2930, radius: 12, p: 8, a11y_role: menu,
                         dismiss => open = false] {
                    Button("Settings") #[height: 32]
                    Button("Quit") #[height: 32]
                }
            }
        }
    }
}
```

`anchor_edge`, `anchor_align` and `anchor_gap` say where the popup goes, as they do in a
window; `anchor_flip: false` keeps it from flipping. Its size is what its content measures,
laid out with no limit, and it follows the content when it changes. It is created when the
overlay mounts, and destroyed after its `on leave` motion has settled, so a popup that
fades out stays until it has.

A popup that is a focus scope (the overlay is modal, or its first element with a role is a
`menu` or a `dialog`) has the grab. It takes the keyboard, and Escape or a click outside it
runs its `dismiss`, as a press outside does in a window. The keyboard goes back to the panel
when it closes. A popup that is not one, a tooltip, never takes the keyboard. A
`dismiss` that does not close the overlay leaves it open, although the compositor has
already dismissed it.

An overlay in a panel with no `anchor_to` is drawn inside the panel, as in a window, and
so is every overlay in a `Window`: only a panel's popups are surfaces. An anchored overlay
inside a popup, a submenu, is a popup whose parent is the popup. A popup is drawn only
when something it shows changed, like any surface.

## Drawing and testing without a compositor

`byard shot` has no compositor, so it is one. `--screens` describes the screens, and the
picture is all of them side by side with every surface on them, over a checkerboard where
the panels are transparent. Panels are placed by layer shell's rules (anchors, margins and
exclusive zones, in the order the compositor applies them), windows are centred in the area
the panels left, and popups are positioned and flipped by the same rules a compositor uses
(`byard_core::surface::placement` and `positioner`).

```sh
byard shot crates/byard-cli/examples/shell --screens "DP-1:1600x900, HDMI-A-1:1280x720" --scale 1 -o screens.png
byard shot crates/byard-cli/examples/shell --screens "DP-1:1600x900, HDMI-A-1:1280x720" --surface bar --screen DP-1 -o bar.png
byard shot crates/byard-cli/examples/shell --screens "DP-1:1600x900, HDMI-A-1:1280x720" --scale 1 --tap 40,30 -o menu.png
```

`--surface` draws one surface alone, by its `as` name, else its `namespace`, at the size it
was given, with transparent pixels where nothing was drawn; `--screen` says which screen's
instance of a bar made once per screen. Without `--surface`, `--tap` and the others take
points of the screens and go to the topmost surface whose input region holds the point. A
tap on a panel's transparent part reaches the window below it, and a tap outside the popup
that has the grab closes it, as the compositor would. Keys go to the panel that has the
keyboard whole while there is one (`keyboard: exclusive`), else to the surface last tapped
that takes it. See [the CLI reference](cli-reference.md#screens).

`byard test` sees every surface. Its dump has a `Panel "namespace" @ DP-1` line (a `Popup
"name" @ DP-1` line for a popup) with the tree indented below, and a step that names an
element finds it on whichever surface it is on. `screens = "DP-1:1600x900, HDMI-A-1:1280x720"`
at the top of a scenario file, or in one test, says the screens.

A program that has a view called `Panel` must call it something else, as `Panel` is the
element.

## Running a panel

```sh
byard dev crates/byard-cli/examples/shell
```

A program with a `Panel` runs on the Wayland shell backend, in `byard dev` with hot reload
and in a built app (`byard::App::run`) the same way. The backend is chosen when the program
starts, from whether the session is a Wayland one and whether the program has a `Panel`
anywhere: an edit under `byard dev` that adds the first panel (or takes the last away) says it
needs a restart and keeps the program that is running. A program without panels runs on the
same shell backend in a Wayland session, and on winit elsewhere (X11 on Linux, macOS and
Windows), falling back to X11 when `WAYLAND_DISPLAY` cannot connect and `DISPLAY` is set.

**Which builds include the backend.** Every Linux build includes it, whether from this
repository (`byard dev`, `byard shot`, `byard test`) or from an app of your own: the shell
code is compiled on Linux whatever the program does. The `wayland-shell` feature is kept as
an empty compatibility switch for `Cargo.toml`s that name it,

```toml
byard = { version = "0.1", features = ["wayland-shell"] }
```

On another platform, `App::run` on a program with a `Panel` stops with `PanelsUnsupported`,
saying so. `byard build` only bakes assets and does not compile the app, so it prints this
line when the program has a `Panel`.

It works on compositors that offer `zwlr_layer_shell_v1`: Hyprland, Sway, river, niri,
labwc, Wayfire, KDE Plasma and the other wlroots-style ones. It does not work on GNOME,
whose compositor has no layer shell, nor on X11, Windows or macOS. A panel never falls back
to an ordinary window, since a bar that opens as a window is broken in a confusing way.
There the program stops at startup with `PanelsUnsupported` and says what is missing: the
Wayland session, or the `zwlr_layer_shell_v1` the compositor does not offer.

What it does for you:

- Each panel draws only when its own frame callback fires and it has something new. A bar
  on a screen that is off, or behind a full-screen window, costs nothing, and a still bar
  commits nothing: with `WAYLAND_DEBUG=1` the terminal stays quiet while nothing changes.
- Each screen is read from `wl_output` (its connector name, and `xdg_output`'s position and
  size) and a fractional scale is used where the compositor offers it, an integer one where
  not. `screens` follows a screen being connected, unplugged or re-scaled while the program
  runs, and a panel of a screen that goes is taken away by the compositor.
- A panel's input region is sent only when it changed. The pointer, the scroll wheel and
  touch reach the panel under them in its own coordinates.
- A `Window` in a program with panels is an ordinary window on the same connection, so a
  settings window opens next to the bar.
- A popup is an `xdg_popup` of its panel (of the popup it opens from, for a submenu),
  placed by the compositor from what its overlay's anchor attributes say. A popup with the
  grab takes it with the press that opened it, and the compositor's `popup_done` runs its
  `dismiss`. When its anchor moves it is placed again, on a compositor whose `xdg_wm_base` is
  version 3 or later; on an older one it stays where it opened.
- A text field in a panel or a `Window` takes an input method through `zwp_text_input_v3`:
  the candidate window follows the caret, and preedit and committed text reach the field.
- The app's appearance follows the desktop's light or dark setting, so `scheme = "system"`
  tracks it live. The desktop's settings portal has it (`xdg-desktop-portal`, with the part
  for your desktop or `xdg-desktop-portal-gtk`), and it can start after the app. Without one
  the app stays in its theme's default, which is light.
- With the `a11y` feature, each panel and window is a window under the program's AT-SPI
  root.

One known limit: text edges. The text renderer (glyphon) blends glyphs with a fixed
blend whose alpha dips at anti-aliased edges, so on a panel over an opaque background the
edge pixels of letters can be up to 25% see-through (alpha 0.75 at half coverage). Boxes,
shapes, images and everything else Byard draws keep full alpha there.

## Binding a Wayland protocol from Rust

Enable the `wayland` feature on your `byard` dependency. On Linux,
`App::new("main.byd").wayland(Monitor).run()` registers a
`byard::wayland::WaylandExtension`. You can register several. A window without
a panel works too when the session uses the shell backend. Startup on winit
returns a platform error. On macOS and Windows the module and builder method
are absent, so guard both imports and registration with
`#[cfg(target_os = "linux")]`.

Run `cargo run -p wayland-clock` from the repository in a Wayland session.
The example in `examples/wayland` prints the compositor's presentation clock
and follows the screens. These are the steps in its `connected` hook.

```rust,ignore
let (globals, queue) = cx.own_queue::<Clock>();
match globals.bind::<WpPresentation, _, _>(&queue.handle(), 1..=1, ()) {
    Ok(_) => cx.insert_queue(queue, Clock),
    Err(error) => eprintln!("Monitor: wp_presentation unavailable: {error}"),
}
```

Implement `wayland_client::Dispatch` on your queue state (`Clock` here).
Import `wayland_client`, `wayland_protocols`, `wayland_protocols_wlr`, `sctk`
and `calloop` from `byard::wayland` to use Byard's versions. The registry
behind `cx.globals()` tracks every interface and version. Keep the registry
name if you need to release a binding in `global_removed`. For protocols that
come and go, you can also request your own registry on `cx.connection().display()`
with your queue handle and dispatch its events yourself.

The shell reads the connection and dispatches your queues on the main thread.
Two extensions can bind the same protocol. Each queue receives only events for
its own objects. If a hook or dispatch panics, Byard disables that extension
and catches panics while dropping it and each queue's state.
Keep hooks, queue callbacks and sources registered with `cx.loop_handle()`
short. Never wait for input or make a round trip there. Share an `Arc` with
a controller registered through `App::provide` and send incoming values to
Byld through a `state` stream.

- `surface_created` runs before the first commit. Use `name()` to find a surface
  by its `as` name, namespace or title. Keep extension objects by `id()` and
  release them in `surface_destroyed`.
- `surface_configured` gives the logical size. For windows, popups and panels,
  `screen()` gives the name from `screens` of the most recently entered output
  the surface still occupies. Leaving or unplugging it reveals the previous
  output, or `None` if none remain. Before the first enter, only a panel with
  a connected, explicitly requested screen has a name. `screens_changed` gives
  the full list of screens.
- `before_commit` runs for a rendered frame. Use `cx.request_commit(surface.id())`
  for changes that have no frame coming. Byard owns its roles and buffers.
  Never destroy those objects, attach a buffer or commit the surface yourself.
  A debug assertion catches direct `surface.wl_surface().attach(...)` calls.
  Raw proxies reached through the role bypass this check.
- In `input` or a later surface hook, `cx.activation_token(surface)` returns a
  `Send` future named `ActivationToken`. Pass it to an async task and await it
  on any executor. The task wakes once with `Result<String, ActivationError>`.
  Dropping the future cancels the request. Closing the app or dropping the
  pending request gives `Err(ActivationError::Closed)`. The request
  uses the seat and serial of the last key press, button press or touch down
  on that surface. `Missing` means the protocol is unavailable, `NoInput` means
  there is no usable press, and `Refused` means an empty token. `TimedOut` means no reply in five seconds. A compositor
  may also return an opaque token and silently decline to grant focus later.
