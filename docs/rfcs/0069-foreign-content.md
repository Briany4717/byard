# RFC-0069: Content Byard does not draw, platform views and external textures

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-07
- **Last updated:** 2026-12-07
- **Depends on:** RFC-0001 (the logic and render threads, the relay), RFC-0028
  (controllers), RFC-0032 (incremental redraw), RFC-0033 (the instance arena),
  RFC-0039 (native views), RFC-0042 (the accessibility tree), RFC-0066 (overlays,
  focus scopes), RFC-0068 (surfaces, the main thread applies surface changes),
  RFC-0070 (streams, `Wake`, element commands), RFC-0072 (memory pressure, hidden
  surfaces).
- **Issues:** #578, #593 to #602.

> **Placement:** `docs/rfcs/0069-foreign-content.md`

---

## Summary

Byard draws everything an app shows into one wgpu surface per window. This RFC
lets an app show content something else draws, without giving up the two things
that make Byard worth using: it costs nothing when unused, and it costs as little
as the platform allows when used. There are two mechanisms, and an app chooses per
element:

- **A platform view** is an OS view (a `WKWebView`, a WebView2 controller, a WPE
  WebKit surface, a video layer, a map SDK's view) that Byard places in its window
  where the layout says, in the same transaction it presents its own frame. Byard
  never sees its pixels. This is the cheapest way to show a web engine: no copy,
  no second compositor, and the engine keeps its own memory management.
- **An external texture** is GPU memory another renderer writes (an `IOSurface`, a
  `dmabuf`, a DXGI shared handle) that a native view draws like any quad, with no
  copy through the CPU. It costs more to integrate and gives full control: Byard
  can draw over it, clip it, blur it and animate it.

Around both, the RFC defines what an app needs to make foreign content first class:
the window handle, focus, accessibility, the overlays that must appear above a
platform view, persistent textures for native views, complete input for native
views, and what `byard shot` and `byard test` do with content they cannot draw.

## Motivation

A browser whose interface is Byard is the case that started this, and it is the
hardest one. It is not the only one: a mail client renders HTML, a note app shows a
PDF, a music app plays video, a dashboard embeds a map SDK, an IDE hosts a terminal.
Today none of them can be written on Byard:

- `RenderCtx::upload_texture` takes CPU pixels, copies them (`pixels.to_vec()`) and
  names them for one frame; RFC-0039 records that nothing draws them. Layers
  (`write_layer`) persist, but only as equal-sized slices of one package shader's
  array texture, written whole. A web page through either path is a readback and an
  upload of about 8 MB per frame at 1080p, and a second copy of every frame in RAM.
- No public API reaches the native window (`raw-window-handle` is used only inside
  `byard-platform/src/shell/handle.rs`, for Wayland panels).
- A native view cannot take keyboard focus, gets no modifiers, button or IME
  position, cannot set the cursor and is absent from the accessibility tree.

The wrong answers are the ones other frameworks took: put a browser engine inside
the framework (Electron, every app pays for Chromium), or let apps poke child views
into the window by hand (each app gets z-order, DPI, scrolling and focus wrong in its
own way). Byard should own the hard parts once and charge only the apps that use them.

## Guide-level explanation

### A platform view

A platform view is written in Rust like a native view, with one difference: it is
given a place in the window, not a pass of the renderer.

```rust
#[byard::platform_view(name = "WebView")]
struct WebView {
    #[prop] url: String,
    #[event] title: String,
    #[event] progress: f64,
    web: Option<wry::WebView>,          // or the platform's own type
}

impl PlatformView for WebView {
    fn create(&mut self, host: &mut Host<'_>) -> Result<(), PlatformViewError> {
        // `host` is a native view Byard made for this element: an NSView on macOS,
        // a DirectComposition visual (or a child HWND) on Windows, a wl_subsurface
        // on Wayland. Attach the OS view to it and fill it.
        self.web = Some(build_webview(host.parent(), &self.url, host.emitter())?);
        Ok(())
    }

    fn resized(&mut self, size: PhysicalSize, _host: &mut Host<'_>) {
        if let Some(web) = &self.web { web.set_bounds(size) }
    }

    fn prop_changed(&mut self, name: &str, _host: &mut Host<'_>) {
        if name == "url" { /* navigate */ }
    }
}
```

In byld it is an element like any other, declared in `byard.toml` so the tools know
it:

```
WebView #[url: address, grow: 1, title(t) => pageTitle = t] as page
Button("Back") => page.goBack()
```

Byard creates the host when the element mounts, moves and clips it when the layout
moves, hides it when the element is not shown, and destroys it when the element
unmounts. The view only fills the host. An `Overlay`, a menu or a dialog that falls
over a platform view is drawn above it (section 6). Tab moves through it (section 7).
A screen reader reads it in order (section 8). Headless, it draws a placeholder
(section 11).

### An external texture

A renderer that can draw into shared GPU memory hands Byard the memory once and a
frame number each time it finishes one:

```rust
fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
    let Some(tex) = self.shared.as_ref() else { return };
    let frame = cx.external(tex);            // newest finished frame, never waits
    cx.draw_texture(frame, layout.rect(), Fit::Fill);
}
```

The producer (Servo, WPE WebKit, a decoder, a game engine) writes on its own thread
or process, signals a fence, and wakes Byard (`Wake`, RFC-0070). Byard draws the
newest frame whose fence has passed and draws the previous one until then. It never
waits for the producer.

### Which one

| | Platform view | External texture |
|---|---|---|
| Memory | Nothing in Byard; the OS composites | One shared buffer set, owned by the producer |
| Byard draws over it | Only overlays, through child surfaces | Anything |
| Clip, blur, transform | Rectangle and rounded clip, opacity; the rest approximated | All of it |
| Input | The OS view gets it directly | Byard forwards it (section 10) |
| Accessibility | The OS view's own tree, joined to Byard's | Whatever the view describes |
| Engines | WKWebView, WebView2, WPE WebKit, AVPlayerLayer, map SDKs | Servo, WPE WebKit, CEF offscreen, video decoders |

A browser starts with platform views. External textures are for content Byard has
to compose with, and for platforms where no OS view fits (section 9).

## Reference-level explanation

### 1. The window handle

`WindowContext` is given to a platform view's `create` through its `Host`, and to a
native view through `AttachCtx` (RFC-0070 section 3). It implements
`raw_window_handle::HasWindowHandle` and `HasDisplayHandle` (0.6), and carries the
surface's scale factor and its `SurfaceId`.

It is `!Send` and `!Sync`. It exists only on the main thread, during calls the main
thread makes, and borrows from the call (`&'a WindowContext`), so it cannot be kept.
The handle a call sees is valid for that call. A window that is destroyed first tells
every platform view in it (`PlatformView::destroy`) and only then drops the platform
window, so no view holds a dangling handle. A controller can ask for a window's handle
by its `as` name only through a closure the main thread runs:
`byard::on_main(|windows| windows.get("main").map(|w| …))`, which returns a future of
the closure's result. The handle never crosses a thread.

No new `unsafe` reaches `byard` or `byard-core`: the borrowed handle types already
encode the lifetime, and the only `unsafe` is in `byard-platform`, where it is today.

### 2. The platform view type

```rust
pub trait PlatformView: NativeProps + 'static {
    fn create(&mut self, host: &mut Host<'_>) -> Result<(), PlatformViewError>;
    fn resized(&mut self, size: PhysicalSize, host: &mut Host<'_>) {}
    fn prop_changed(&mut self, name: &str, host: &mut Host<'_>) {}
    fn visibility(&mut self, visible: bool, host: &mut Host<'_>) {}
    fn focus(&mut self, from: FocusFrom, host: &mut Host<'_>) -> bool { false }
    fn accessibility(&self, host: &Host<'_>) -> Option<NativeAccessible> { None }
    fn snapshot(&self) -> Option<Snapshot> { None }
    fn destroy(&mut self, host: &mut Host<'_>) {}
}
```

- It is not `Send`. Every method runs on the **main thread**, the only thread where
  AppKit, Win32 window objects and the Wayland event queue may be touched, the same
  rule RFC-0068 section 5 applies to surfaces.
- `NativeProps` is the trait `#[byard::native_view]` already generates; the props,
  events and commands machinery is shared, so `#[prop]`, `#[event]` and
  `#[command]` (RFC-0070 section 4) mean the same thing on both.
- `Host` gives: `parent()` (the host's raw handle: an `NSView`, an `HWND` or an
  `IDCompositionVisual`, a `wl_surface`), `window()` (section 1), `size()` in physical
  pixels, `scale()`, `emitter()` (a `Send` handle that raises the view's events from
  any thread), and `wake()` (RFC-0070).

`#[byard::platform_view(name = "…")]` generates the catalog entry; `App::platform_view::<V>()`
registers it; `[platform_views.Name]` in `byard.toml` declares it with the same keys
as `[native_views.Name]`. A program that registers none constructs nothing of this
section (section 13).

**Across threads.** The element lives in the logic thread's tree; the view object
lives on the main thread. They talk through the relay, as surfaces do:

- The logic thread appends `PlatformViewChange::{Create, Props, Command, Destroy}` to
  the relay and wakes the main thread, which applies them in order.
- Placement does not go through that queue. It travels **with the frame** (section 3),
  because it has to be applied at the moment that frame is presented.
- Events go the other way through the input queue, as `InputEvent`s of a new kind
  `PlatformEvent { view, event, value: HostValue }`, so they are handled in the same
  tick order as a tap (RFC-0028 section 6).

### 3. Placement, and presenting it with the frame

For every platform view that changed this frame, the layout pass writes a
`Placement` into the surface's `RenderFrame`:

```rust
pub struct Placement {
    pub view: PlatformViewId,
    pub rect: PhysicalRect,      // in the surface, after scroll, after layout motion
    pub clip: Option<ClipShape>, // the intersection of every ancestor clip
    pub opacity: f32,            // product of ancestor opacities
    pub visible: bool,
}
```

A frame with no placement changes carries none (the vector is empty and not
allocated in a steady frame). When the render thread is about to present a frame
that carries placements, it does not present it itself. It hands the encoded frame
to the main thread, which applies the placements and presents **in one platform
transaction**:

- **macOS.** Each host is a layer-backed `NSView` subview of the window's content
  view, above the view that holds Byard's `CAMetalLayer`. For frames with
  placements, the surface is presented with `presentsWithTransaction` (wgpu-hal's
  `metal::Surface::present_with_transaction`), inside a `CATransaction` that also
  sets every host's frame, mask and opacity. Frames without placements present from
  the render thread as now.
- **Windows.** A window that has a platform view is composed with DirectComposition:
  Byard's swapchain is a composition visual (wgpu's
  `SurfaceTargetUnsafe::CompositionVisual`) and each host is a sibling visual above
  it. WebView2 renders into its visual through `ICoreWebView2CompositionController`.
  Placements and the present are committed with one `IDCompositionDevice::Commit`.
  A window with no platform view keeps the HWND swapchain it has now. A view that
  can only work as an HWND gets a child `HWND` host (`WS_CHILD | WS_CLIPSIBLINGS`),
  moved with `DeferWindowPos` right before the present; that path can lag one frame,
  and `Host::kind()` says which one the view got.
- **Wayland.** Each host is a `wl_subsurface` of the window's surface, in
  synchronised mode while it moves (its state is applied with the parent's
  commit) and desynchronised while it is still, so the embedded engine can present
  on its own. Section 9.
- **X11.** Each host is a child `Window`. X11 has no atomic commit, so a move may
  show one frame early or late. This is documented, not hidden: section 9.

Physical rects are rounded to whole pixels the same way Byard snaps its own quads, so
a platform view and the box drawn around it never disagree by a pixel.

### 4. What a platform view follows

| Property of an ancestor | macOS | Windows (DComp) | Wayland | X11 |
|---|---|---|---|---|
| Position, size, scroll, layout motion | Exact | Exact | Exact | Exact |
| Rectangular clip (`ScrollView`, `overflow: clip`) | Exact (host mask) | Exact (`IDCompositionRectangleClip`) | Exact (`wp_viewport` source crop + subsurface position) | Exact (child window bounds) |
| Rounded clip (`radius` on a clipping ancestor) | Exact (`cornerRadius`) | Exact (rectangle clip with corner radii) | Approximated by its rectangle | Approximated |
| `opacity` | Exact (layer opacity) | Exact (effect group opacity) | Exact with `wp_alpha_modifier_v1`, else ignored | Ignored |
| `translate` | Exact | Exact | Exact | Exact |
| `scale`, `rotate` | Approximated by the transformed bounds | Approximated | Approximated | Approximated |
| `blur`, `shadow` on the view itself, blend modes | Not applied | Not applied | Not applied | Not applied |

Anything **approximated or not applied** is the warning `PlatformViewApproximated`,
told by `byard check` when it is static (the attribute is a literal) and once at run
time otherwise, naming the attribute and the platform. Nothing degrades silently.

A platform view is hidden (`visibility(false)`, host hidden) while its element is in
a `when` that does not hold, under the top screen of a `NavStack` (the screen below
is kept with its state, RFC-0026, so the view is hidden, not destroyed), scrolled
entirely out of a `ScrollView`, or in a surface that is hidden (RFC-0072 section 3).
A hidden view is told, so a web engine can throttle itself.

### 5. Hit testing

The OS routes input over a host to the OS view; Byard does not see it, except on
Wayland, where pointer and keyboard events for a subsurface arrive on Byard's
connection and are forwarded to the embedded engine through `Host::forward_input`
(the engine's Wayland backend consumes them). Byard's hit test treats a platform
view's rect as opaque: an element behind it gets nothing, and an element in front of
it can only be an overlay (section 6).

### 6. Overlays above a platform view

An OS view is above Byard's surface, so whatever Byard draws in its rect is hidden.
The rule:

- **An `Overlay` is promoted** when its bounds intersect a visible platform view in
  the same surface. A promoted overlay is drawn into a **child surface**: a
  `CAMetalLayer` in a host above the platform views on macOS, a composition visual
  on Windows, a `wl_subsurface` on Wayland, a child window on X11. It is sized to the
  overlay's bounds, uses the program's one `Device` (RFC-0068 section 5: shared
  pipelines and atlases) and is presented in the same transaction as the window.
  A modal overlay's scrim is part of it, so it dims the platform view too.
- **Hit testing** of a promoted overlay is its own: the OS sends input over it to
  Byard's child surface, never to the platform view below.
- **Anything else drawn over a platform view** (an element that is not an
  overlay and overlaps it, through negative margins, a `ZStack` or a transform) is
  the warning `DrawnUnderPlatformView`, by `byard check` when the overlap is
  static, and once at run time otherwise.
- A promoted overlay's child surface is created when it opens over a platform view
  and destroyed when it closes or stops intersecting. Its swapchain is the only GPU
  memory it costs, and it is freed with it.

Menus that should leave the window entirely are a separate mechanism, RFC-0071.

### 7. Focus and keyboard

A platform view is one stop in the surface's focus order, at its place in the tree.

- **Entering.** Tab or Shift+Tab reaching it calls `focus(FocusFrom::Start)` or
  `focus(FocusFrom::End)`; the view gives the OS view first responder (`makeFirstResponder`,
  `MoveFocus(PROGRAMMATIC/NEXT/PREVIOUS)` for WebView2, the engine's own call on WPE)
  and returns `true`. A click on the OS view gives it focus through the OS. Either way
  Byard's focus owner becomes the platform view, and `focus_within` on its ancestors
  holds.
- **Leaving.** The view reports `Host::focus_left(Direction::Forward | Backward)` when
  the OS view lets Tab go past its end (WebView2's `MoveFocusRequested`, a
  `WKUIDelegate` focus callback on macOS, the WPE equivalent). Byard moves to the next
  or previous stop. A click on Byard content takes first responder back to Byard's
  view (`makeFirstResponder(contentView)`, `SetFocus` on the top-level HWND,
  `wl_keyboard` focus is the compositor's and follows the click).
- **Shortcuts.** Keys the OS view does not consume reach the app's shortcuts
  (RFC-0071 section 2). On macOS the window subclass overrides
  `performKeyEquivalent:` so that menu shortcuts are tried before the OS view on
  key-equivalent chords and after it on plain keys, which is what AppKit apps do. On
  Windows the WebView2 `AcceleratorKeyPressed` event offers the key to Byard first
  for chords that are registered shortcuts and lets the page have the rest.
- **IME.** Only the focus owner's side has an active input method. Moving focus from
  a platform view to a `TextField` commits the OS view's composition (the platform's
  behaviour on blur), and the reverse cancels Byard's pending preedit, as RFC-0040
  commits on focus loss.
- **Edit commands.** The macOS Edit menu (RFC-0071) and Windows' standard accelerators
  send copy, cut, paste, undo, redo and select-all to the focus owner: Byard's
  editing for a `TextField`, the responder chain for a platform view.

### 8. Accessibility

- **Native views** describe themselves with `fn accessibility(&self, layout: Layout) ->
  Option<NativeAccessible>` on `NativeView`, a small builder over AccessKit's `Node`
  (role, label, value, numeric range, actions, children with their rects). Its default
  returns a node with the element's `a11y_label` and role `Image` when one is given,
  and nothing otherwise. Actions arrive in `on_access_action(action)`.
- **Platform views** keep their own platform accessibility tree. Byard places it: the
  AccessKit node for a platform view has role `Group`, its rect, and a *native child*:
  on macOS, the adapter returns the host `NSView` among the node's
  `accessibilityChildren`; on Windows, the UIA fragment for the node returns the
  host's provider as its first child (WebView2 exposes its own); on Linux, AT-SPI
  `Embeds`/`EmbeddedBy` relations. AccessKit has no native-child concept today. Byard
  adds it to its vendored adapters the way it carries the swash fix (`third_party/`),
  and the change is offered upstream; the vendored copy goes when upstream has it.
- Accessibility focus moving into the platform view moves keyboard focus there
  (section 7), and out again.
- With the `a11y` feature off, none of this is compiled.

### 9. Linux

Byard's Linux host is winit, plus its own Wayland code for panels
(smithay-client-toolkit, RFC-0068 section 8b). GTK cannot parent a widget into a
surface it does not own, so WebKitGTK is not an option; **WPE WebKit** is the
reference engine on Linux, because it is built to be embedded without a toolkit.

- **Wayland.** The host is a `wl_subsurface` of the window's `wl_surface`, created on
  Byard's connection (the window's surface is reached through its raw handle, as
  `shell/handle.rs` already does). WPE renders into it through its Wayland platform.
  `wp_viewport` sets its source and destination for crop and fractional scale
  (`wp_fractional_scale_v1`). Moves use synchronised mode as section 3 says. Panels
  (layer-shell) can host platform views the same way.
- **X11.** The host is a child `Window`. WPE has no X11 platform, so on X11 the
  reference engine runs headless and hands frames as `dmabuf`s: the **external
  texture** path (section 10b) through the `X11Fallback` the platform view type
  provides. A platform view that has no fallback reports `Unsupported` on X11 and
  draws its placeholder (section 11).
- The fallback is chosen at run time, said once on standard error, and testable by
  forcing it (`BYARD_PLATFORM_VIEW=texture`).

### 10. Native views, completed

#### 10a. Persistent textures

```rust
let tex = cx.texture(TextureKey(7), TextureDesc { size: (w, h), format: Rgba8Srgb });
tex.write(rect, row_bytes, pixels);   // only `rect` is uploaded
cx.draw_texture(tex.frame(), dest_rect, Fit::Contain);
```

- `cx.texture(key, desc)` returns a handle to a texture the engine keeps **for that
  view** until it unmounts, calls `cx.drop_texture(key)`, or the engine evicts it
  under memory pressure (RFC-0072). Asking again with the same key and description
  is free. A different description replaces it.
- `write(rect, …)` copies the bytes straight into the staging belt (no intermediate
  `Vec`), and only `rect` is uploaded on the render thread, in the pass that drains
  atlas uploads today.
- `draw_texture` emits one instance into a new core pipeline, `texture_quad`, which
  draws one texture per draw call with a sampler and a fit mode. A batch is one draw
  per distinct texture. Views with many equal-sized images keep using layers
  (RFC-0039), which batch them into one draw.
- Evicted textures are reported in `on_texture_lost(key)`; the view writes again
  when it next has the pixels.
- `upload_texture` and `TextureHandle` (one frame, drawn by nothing, per RFC-0039's
  status) are deprecated and point here.

#### 10b. External textures

```rust
pub enum ExternalSource {
    IoSurface { surface: IOSurfaceRef, event: MTLSharedEventRef },          // Metal
    DmaBuf { planes: Vec<DmaBufPlane>, fourcc: u32, modifier: u64,
             size: (u32, u32), sync: SyncFile },                             // Vulkan
    D3D12Shared { handle: OwnedHandle, fence: OwnedHandle, size: (u32, u32) },// D3D12
}
let ext = cx.import(ExternalKey(1), source)?;      // once per buffer
cx.draw_texture(cx.external(&chain), rect, Fit::Fill);
```

- **Import** goes through wgpu's hal interop (`Device::as_hal`, then
  `Device::create_texture_from_hal`): the engine imports the memory into a backend
  texture on the render thread and keeps a `wgpu::Texture` for it. No `wgpu` type
  reaches the view, which names the import by key, as RFC-0039 requires.
- **A chain** is the producer's two or three buffers, `ExternalChain`. The producer
  writes buffer *i*, signals its fence with frame number *n*, and wakes Byard.
- **No waits.** On the render thread, before drawing, the engine checks each chain's
  newest submitted buffer *without blocking*: `MTLSharedEvent.signaledValue`,
  `ID3D12Fence::GetCompletedValue`, or a zero-timeout `poll` on the dmabuf's sync file.
  If it has passed, that buffer is drawn; if not, the previous one is. The render
  thread never waits on a producer, so a stalled producer cannot lower Byard's frame
  rate.
- **Release.** When the GPU work that read a buffer completes
  (`Queue::on_submitted_work_done`), the engine tells the producer through the chain's
  `release(buffer)` callback, so the producer reuses it only after Byard is done.
- **Device loss** on either side makes the import fail or the texture invalid; the
  engine drops it, calls `on_texture_lost`, draws the view's last placeholder, and the
  producer re-shares when it can.
- **Unavailable.** An import on a backend the source is not for, without the needed
  extension (`VK_EXT_external_memory_dma_buf`, `VK_EXT_image_drm_format_modifier`), or
  on a software adapter returns `ImportError` naming the reason. The fallback is 10a.
- Behind the cargo feature `external-textures`. An app without it compiles none of it.

#### 10c. Input for native views

- A native view is focusable when its `focusable(&self) -> bool` returns `true` (the
  macro generates it from a `focusable` prop when the view declares one). It joins the
  Tab order, matches `on focused`, and then receives `KeyDown`, `KeyUp`, `TextInput`
  and the `Composition*` events that `TextField` receives today.
- `Event` gains `modifiers: Modifiers`, `button: Option<MouseButton>`, `pointer: PointerId`,
  `clicks: u8`, and for `Wheel` and the gestures, `phase: GesturePhase` and `precise: bool` (RFC-0073
  section 3 adds these to the host). `Event` stays a borrowed, fixed-size value: no
  allocation per event.
- `cx.set_ime_area(rect)` places the IME candidate window (winit's
  `set_ime_cursor_area`), and `cx.set_cursor(icon)` (RFC-0073 section 4) sets the
  pointer while the pointer is over the view.

### 11. Headless

`byard shot`, `App::shot` and `byard test` have no window, so no platform view can be
created.

- Every platform view draws a **placeholder**: the faint panel `byard check` already
  draws for a declared but unlinked native view, with the element's name and its
  `str` props, at the element's rect.
- In `App::shot`, where the Rust type is linked, the placeholder is replaced by the
  view's `snapshot()` when it returns one (a fixture image, for example), so shots of
  an app show something meaningful in its place.
- `byard test` can raise a platform view's events and see the commands sent to it:
  `{ emit = { view = "page", event = "title", value = "Docs" } }` and
  `{ expect_commands = { view = "page", calls = ["goBack()"] } }`.
- The accessibility tree written by `--a11y` names the placeholder
  (`platform view WebView "page"`).

### 12. Memory and the budgets this adds

New rows in `ci/budgets.toml`, set when the implementation lands and read by tests:

| Ceiling | Measured by |
|---|---|
| `[platform_view] idle_wakes_per_second = 0` | A window with one platform view showing static content, one second of real time |
| `[platform_view] host_bytes` | RSS added by mounting one stub platform view (the host only), macOS and Windows |
| `[platform_view] leak_percent = 2` | Mount and unmount 100 stub views, RSS before and after |
| `[external_texture] steady_frame_allocations = 0` | `frame_budget.rs`, a native view drawing an unchanged chain |
| `[external_texture] readback_bytes = 0` | A trace of a 4K producer: no CPU copy of a frame |
| `[texture] persistent_reupload_bytes = 0` | 60 frames of an unchanged persistent texture |

### 13. Cost for programs that use none of it

- No platform view registered: no `PlatformViewChange` queue, no placement vector, no
  DirectComposition, no promoted overlays. The window and the present path are the
  ones that run today. Checked by `frame_budget.rs` and the binary-size budget.
- `external-textures` off: no import code is compiled.
- Persistent textures are a few hundred lines in the encoder; the binary budget
  absorbs them without raising the ceiling, or the PR that adds them says why.

## Drawbacks

- **Two mechanisms to learn.** A table in the guide (as above) and one example of
  each are the mitigation; most apps will never use either.
- **Platform code grows.** DirectComposition, `presentsWithTransaction`, subsurfaces
  and the accessibility native child are each real code per platform. They are
  isolated in `byard-platform` behind the platform view registration, and they are
  the code every app embedding a web view would otherwise write badly.
- **Z-order is a rule, not a freedom.** Only overlays draw over a platform view. That
  is the cost of letting the OS compose the view at zero cost to Byard, and the
  warnings make it visible.
- **Vendored AccessKit adapters** until upstream has native children.

## Rationale and alternatives

- **Bundle a web engine (CEF) in Byard.** Every app would pay for Chromium's disk and
  memory, which is exactly what Byard exists not to do. Rejected.
- **Only external textures.** One mechanism, full control, but a browser would have
  to run an offscreen engine everywhere, and only Servo, WPE and CEF can do that; WKWebView
  and WebView2 cannot render offscreen to shared memory with input and accessibility
  intact. The cheapest, most compatible engine on macOS and Windows would be ruled out.
- **Only platform views.** Simplest, but rules out content Byard must compose with
  (a video under a blurred control bar, a 3D view behind translucent UI) and leaves X11
  without a web engine.
- **Let apps add child views themselves with the window handle.** Every app would
  re-solve placement synchronised with present, clipping, focus and accessibility, and
  most would get the one-frame lag and the stale clip. Owning the host in Byard is the
  same amount of code written once.
- **Present every frame from the main thread when a platform view exists.** Simpler
  than handing off only frames with placements, and it would put the main thread on
  the hot path of every frame, where input is handled. Rejected for the hand-off.

## Prior art

- **Flutter platform views**: hybrid composition (the OS view in the hierarchy, Flutter
  splits its own layers above and below) and texture layer (`Texture` widget, the
  external texture registry). This RFC takes the texture registry's shape for 10b and
  replaces hybrid composition's layer splitting with promoted overlays only, because
  splitting every frame into layers is what made Flutter's platform views slow.
- **Chromium's compositor** uses `IOSurface`, `dmabuf` and DXGI shared handles with
  explicit sync for out-of-process raster; 10b uses the same primitives.
- **wry and tao** embed WKWebView, WebView2 and WebKitGTK as child views; wry's
  `build_as_child` is the API shape of `create` here, and its GTK requirement on Linux
  is why WPE is the reference engine instead.
- **Qt's `QWindow::fromWinId` / `QWidget::createWindowContainer`** shows the
  focus and z-order problems of naive embedding, all of which sections 6 and 7 answer.
- **Electron's `<webview>` and `BrowserView`**: the latter is a native view placed by
  the app, with the overlay problem left to the app.

## Resolved questions

### Q1, one trait for native and platform views, or two

**Question.** Should a platform view be a `NativeView` with an extra method, or a trait
of its own?

**Options.** (a) Extend `NativeView` with `create_host`. (b) A separate `PlatformView`
trait sharing `NativeProps`.

**Resolution: (b).** A native view lives on the logic thread and is drawn by the render
thread; a platform view lives on the main thread and is never drawn. Mixing them in one
trait would make every native view method ask "which thread am I on", and `!Send` on the
main thread is a property of the type. Sharing `NativeProps` keeps props, events and
commands identical, which is what an app author sees.

### Q2, where placement is applied

**Options.** (a) On the main thread as soon as layout produces it. (b) With the frame,
in the transaction that presents it. (c) A frame later, always.

**Resolution: (b).** (a) moves the OS view before the frame that draws its surroundings
is on screen, so a scrolling page and its scroll container disagree for a frame, which is
the visible flaw of every naive embedding. (c) is consistent and always wrong by a frame.
(b) is what each platform's compositor allows (CATransaction, DComp commit, synchronised
subsurfaces), and X11 is the documented exception.

### Q3, what draws over a platform view

**Options.** (a) Nothing; document it. (b) Promote overlays into child surfaces. (c)
Split Byard's whole frame into layers above and below every platform view (Flutter's
hybrid composition). (d) Punch holes and draw the OS view's pixels ourselves.

**Resolution: (b).** (a) makes address bar suggestions, menus and dialogs impossible over a
page, which is the browser's main screen. (c) costs a surface per layer per frame and is the
known performance problem of hybrid composition. (d) needs the OS view's pixels, which is
approach B. Overlays are the elements that are *meant* to be on top, so promoting exactly
those is the smallest rule that covers real interfaces, and the warning covers the rest.

### Q4, the reference engine on Linux

**Options.** (a) WebKitGTK through a GTK window. (b) WPE WebKit. (c) Servo. (d) CEF.

**Resolution: (b).** (a) needs GTK to own the toplevel, which Byard does not use and
would not add. (c) is the most promising engine to embed and still renders much of the
web incorrectly; it is the reference for external textures once it does. (d) costs
Chromium. WPE is maintained by Igalia for embedded devices, runs without a toolkit, and
supports both a Wayland platform and dmabuf export, so it covers sections 9 and 10b with
one engine.

### Q5, how a texture producer is synchronised

**Options.** (a) GPU waits inserted into Byard's command stream. (b) A CPU check of the
fence, without blocking, choosing the newest finished buffer. (c) Implicit sync only.

**Resolution: (b).** (a) needs per-backend command-stream access wgpu does not expose, and a
stalled producer would stall Byard's GPU work. (c) is unavailable on Metal and D3D12, and
dmabuf implicit sync is being phased out by drivers. (b) uses one non-blocking call per
backend that every platform has, and it makes "Byard never waits on a producer" a property
of the code rather than of the producer's behaviour.

### Q6, does a hidden platform view keep its OS view

**Options.** (a) Destroy it when hidden. (b) Hide it and tell it. (c) Keep it visible
under Byard.

**Resolution: (b).** A screen under the top of a `NavStack` keeps its state (RFC-0026); a
web page destroyed on every navigation would lose its scroll, its form and its process.
Telling it (`visibility(false)`) lets the view decide to throttle or sleep, and RFC-0072
gives it the memory pressure signal to free more. An app that wants (a) unmounts the
element, which destroys it.

### Q7, persistent textures versus layers

**Options.** (a) Grow layers to cover every case. (b) Add per-view persistent textures
beside layers.

**Resolution: (b).** Layers are equal-sized slices of one array texture per shader, which is
right for map tiles and wrong for one 1920x1080 page snapshot, a 16x16 favicon and a
256x160 thumbnail in the same view. Persistent textures are one texture each, sized to
their content, and draw one per call, which is the right cost for a handful of images.

### Q8, what `byard check` knows about platform views

**Resolution:** the same as for native views: `[platform_views.Name]` declares props,
events and commands, the tools check every use, and the app refuses to start when the
declaration and the registered type disagree. A platform view is an element; the tools
need not know it is foreign.

## Future possibilities

- Promoting more than overlays: an element with `layer: true` drawn into its own child
  surface above platform views, for video controls over a platform video view.
- Mobile hosts (UIKit, Android `SurfaceView`), where the same two mechanisms map onto
  `UIView` children and `HardwareBuffer`s.
- A `byard-webview` package that implements `WebView` for the three platforms on top of
  this RFC, so apps do not each write it.
