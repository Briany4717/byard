# Platform view probe

A picture of RFC-0069 platform views on Linux: an OS view placed by Byard's
layout, on a window and on a layer-shell panel.

```bash
cargo run -p platform-view-probe
```

Run it on a Wayland or X11 session. On Wayland the compositor has to offer
`wl_subcompositor` (the usual ones do); on X11 any server running core X works.

## What you should see

A dark window, `1100x780`, and a bar along the bottom of the screen.

Each probe is a solid blue rectangle with a one pixel yellow ring inside it,
drawn by `Probe`, the app's own platform view. Byard draws a pink one pixel
frame just outside the same element. The blue and yellow are an OS surface
underneath Byard's content; the pink frame is Byard painting around the hole it
left for it. They should line up exactly: the OS view fills the pink frame and
nothing more.

The four window probes show what the placement has to follow:

- **Plain**: a probe that never moves. Its frame sits still.
- **Inside a ScrollView**: wheel over it. The probe moves up with its content
  and is clipped by the scroll view's bounds, not painted outside them.
- **On a NavStack screen**: press Push detail. The new screen slides over the
  first one; the covered screen's OS view is hidden while it is underneath,
  not destroyed, so Back shows the same view again.
- **Beside a button that animates its width**: press Widen. The button grows
  over a spring and the probe follows the row every frame.

The panel's probe is a fifth OS view, this one inside a layer surface. Press
Toggle panel probe to hide and show it; the OS view is hidden and shown, not
made again.

## When it falls back

If the session has no host for the window (an XCB-only window, a compositor
without `wl_subcompositor`, a platform with no host yet) the OS views are not
made. Byard prints one line, `byard: platform views fall back to external
textures: ...`, and the elements keep Byard's placeholder, so the app still
runs and the layout is still there. Force that path to compare:

```bash
BYARD_PLATFORM_VIEW=texture cargo run -p platform-view-probe
```

The headless tests build the same program, mount the real `Probe`, and check
every placement the picture promises, without opening a window:

```bash
cargo test -p platform-view-probe
```
