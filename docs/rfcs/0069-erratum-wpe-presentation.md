# Erratum to RFC-0069: how WPE WebKit reaches the screen on Linux

- **Status:** Active erratum (amends, does not replace, RFC-0069)
- **Author(s):** Briany4717
- **Created:** 2026-12-14
- **Applies to:** RFC-0069 §9 (Linux) and §Q4 (the reference engine on Linux).
- **Authority:** the WPE WebKit 2.54 platform API reference, and RFC-0075, which
  designs the web view this erratum makes possible.

---

## What RFC-0069 said

§9: on Wayland, the platform view's host is a `wl_subsurface` of the window's surface,
created on Byard's connection, and "WPE renders into it through its Wayland platform".
On X11, WPE "runs headless and hands frames as `dmabuf`s".

§Q4 chose WPE partly because it "supports both a Wayland platform and dmabuf export, so
it covers sections 9 and 10b with one engine".

## What is true in WPE 2.54

- WPE's Wayland platform opens its own connection, by display name
  (`wpe_display_wayland_connect`). It cannot be handed Byard's `wl_display`, and nothing
  in the WPE Platform API parents a `WPEView` into a surface another client created.
- Wayland does not allow a surface from one connection to be a subsurface of a surface
  from another. So WPE cannot render into the subsurface §9 describes.
- What WPE does offer is a way for an embedder to supply its own platform: a
  `WPEDisplay` and `WPEView` subclass whose `render_buffer` receives each frame as a
  `WPEBufferDMABuf`, with rendering and release fences.

## What replaces it

- WPE remains the reference engine on Linux; §Q4's choice stands, and its reason
  becomes "it lets an embedder take every frame as a `dmabuf` through its platform
  API".
- Byard implements that platform (RFC-0075 §3). On Wayland the `dmabuf` is attached to
  the platform view's subsurface as a `wl_buffer` on Byard's own connection, so the
  subsurface, its placement and its synchronised moves are exactly as §9 describes; only
  the client that commits the buffer changes, from WPE to Byard.
- On X11, and wherever Byard draws over the page, the same buffers are imported as an
  external texture (§10b). The headless platform is not used.
- The rest of §9 (the X11 child window for other engines, the run-time fallback, its
  message on standard error and `BYARD_PLATFORM_VIEW=texture`) is unchanged.
