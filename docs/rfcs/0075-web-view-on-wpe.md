# RFC-0075: A web view on WPE WebKit, and a browser that spends the least memory

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-14
- **Last updated:** 2026-12-14
- **Depends on:** RFC-0046 (resource budgets), RFC-0068 (surfaces, the Wayland code
  below winit), RFC-0069 (platform views, external textures), RFC-0070 (`Wake`,
  element commands), RFC-0072 (memory pressure, hidden surfaces).
- **Amends:** RFC-0069 §9 and §Q4, through `0069-erratum-wpe-presentation.md`.

> **Placement:** `docs/rfcs/0075-web-view-on-wpe.md`

---

## Summary

`byard-webview`, a crate in this workspace, gives every Byard app a `WebView` element
backed by **WPE WebKit 2.54** on Linux. WPE does not draw into a surface of its own:
the crate implements a WPE *platform* (a `WPEDisplay` and a `WPEView` subclass) whose
only job is to receive each finished page frame as a `dmabuf`. Byard then presents that
buffer in one of two ways it already has: attached to the platform view's
`wl_subsurface` on Byard's own Wayland connection, so the compositor shows it with no
copy, or imported as an external texture when Byard has to draw over it or the session
is X11. The browser built on it, starting from `examples/web_shell`, is measured by one
number, the proportional set size of the whole process tree, and that number has
ceilings in `ci/budgets.toml` like every other budget.

## Motivation

The end Byard has been working towards since RFC-0069 is a browser whose chrome is
Byard and whose memory use is the lowest of any browser a person would actually use.
RFC-0069 built the two mechanisms a page needs (platform views and external textures)
and chose WPE WebKit as the reference engine on Linux. What it did not settle:

1. **How WPE gets on screen.** RFC-0069 §9 assumed WPE's Wayland platform renders into
   a `wl_subsurface` Byard creates. WPE 2.54 has no such entry point:
   `wpe_display_wayland_connect` opens its own connection by display name, and nothing
   in the WPE Platform API parents a `WPEView` into another client's surface. A
   surface from one connection cannot be a subsurface of a surface from another. The
   assumption does not hold, and the erratum says what replaces it.
2. **What a page costs.** "The least memory" is not a design until it is a number that
   CI reads. A browser is several processes (the app, WPE's network process, one or
   more web processes), and RSS counts shared libraries once per process, so the app's
   own `resident_bytes` measures the wrong thing.
3. **What a tab is.** `web_shell` already destroys a hidden tab's view and keeps its
   address and history in byld. A real engine has more state worth keeping (scroll,
   form contents, back-forward list) and a lot worth throwing away.
4. **The engine boundary.** macOS and Windows will use `WKWebView` and `WebView2`. The
   element the app writes must not change when they arrive.

## Guide-level explanation

### In an app

```toml
# Cargo.toml
[dependencies]
byard-webview = { path = "../../crates/byard-webview" }
```

```rust
byard::App::new(env!("CARGO_MANIFEST_DIR"))
    .platform_view::<byard_webview::WebView>()
```

```byd
WebView #[url: tab.url, awake: tab.id == current] {
    on title(t)    => tabs = setTitle(tabs, tab.id, t)
    on progress(p) => tabs = setProgress(tabs, tab.id, p)
    on navigated(u) => tabs = visit(tabs, tab.id, u)
    on session(s)  => tabs = keepSession(tabs, tab.id, s)
}
```

- `url` is where the page goes when it changes. A page that navigates by itself
  reports it with `navigated`, and the chrome decides whether to write it back.
- `awake: false` hides the page and tells the engine (section 5); unmounting the
  element destroys it, which is how a tab sleeps.
- `session` hands the app an opaque `Str` (base64): the page's back-forward list,
  scroll and form state. Mounting a `WebView` with `session:` set restores it, so a tab that
  slept comes back where it was.
- Commands, as RFC-0070 element commands: `back()`, `forward()`, `reload()`, `stop()`.
- `[platform_views.WebView]` in `byard.toml` declares all of this for the tools, the
  same way `web_shell` declares its stub today.

On a machine without `libWPEWebKit-2.0` the element draws its placeholder and says so
once on standard error, as RFC-0069 §11 does for any platform view that cannot start.
An app that does not depend on `byard-webview` links none of this.

### In CI

```toml
[webview]
# Proportional set size of the whole process tree, in bytes.
blank_tab_pss = ...
reference_page_pss = ...
ten_tabs_one_awake_pss = ...
```

The `webview` CI job runs in an Arch Linux container, which packages WPE WebKit 2.54,
serves its pages from a local server, and fails when a ceiling is crossed, printing the
measurement next to it.

## Reference-level explanation

### 1. The crate

`crates/byard-webview` holds:

- `WebView`, a `#[byard::platform_view(name = "WebView")]` type with the props, events
  and commands above. It is the only public type. Everything below is private.
- `engine::Engine`, a trait with one implementation per platform: `wpe` on Linux now,
  `wkwebview` and `webview2` later. The trait is crate-private, so adding a platform
  changes no public signature.

```rust
trait Engine: Sized {
    type Page;
    fn create(&mut self, host: &mut Host<'_>, init: PageInit) -> Result<Self::Page, PlatformViewError>;
    fn load(&mut self, page: &mut Self::Page, url: &str);
    fn command(&mut self, page: &mut Self::Page, command: PageCommand);
    fn set_awake(&mut self, page: &mut Self::Page, awake: bool);
    fn session(&mut self, page: &Self::Page) -> Option<String>;
    fn pressure(&mut self, level: MemoryPressure);
}
```

Static dispatch: `WebView` holds `Option<<Platform as Engine>::Page>` where `Platform`
is chosen with `cfg`. No `dyn`.

### 2. Loading WPE

- WPE is a system library, opened at run time (`libloading`) the first time a
  `WebView` is created, never linked. A Byard app that registers `WebView` and runs on
  a machine without WPE still starts. The binary-size budget is unaffected by WPE
  itself; the crate's own code is counted in a `web_shell` size row (section 8).
- The symbols come from `wpe-platform-sys` and `wpe-webkit-sys` (gir-generated, 2.54),
  used for their types and function signatures with a `libloading`-filled table. If
  those crates stop following WPE releases, their output is regenerated with `gir` into
  `third_party/`, the way the swash fix is carried.
- The minimum is WPE 2.54, the first release where the WPE Platform API is stable and
  on by default. Older versions are refused with `PlatformViewError::Unsupported`
  naming the version found.

### 3. Byard's WPE platform

WPE lets an embedder supply its own platform by subclassing `WPEDisplay` and `WPEView`
(the WPE Platform tutorial). `byard-webview` registers two GObject types, `ByardDisplay`
and `ByardView`:

- `ByardDisplay::connect` succeeds without opening anything. It reports the buffer
  formats and modifiers Byard can present (section 4), taken from the compositor's
  `zwp_linux_dmabuf_v1` feedback on Wayland or from wgpu's supported import formats
  otherwise, so WPE allocates buffers Byard can use without conversion.
- `ByardDisplay::create_view` makes a `ByardView`. Each `WebKitWebView` is built with
  the `display` construct property set to the one `ByardDisplay`, so WPE never creates
  a display, toplevel or connection of its own.
- `ByardView::render_buffer` receives a `WPEBufferDMABuf` and returns `TRUE`. The view
  hands the buffer to the presenter (section 4), calls `wpe_view_buffer_rendered` when
  it is on screen and `wpe_view_buffer_released` when the presenter is done with it.
  Buffers are imported once, keyed by the `WPEBuffer`, and reused for as long as WPE
  keeps them (`buffers-changed` drops the old set).
- Rendering fences: when the presenter supports explicit sync, the display says so
  (`wpe_display_use_explicit_sync`) and the buffer's rendering fence goes with it;
  otherwise implicit sync applies. The release fence Byard gets back from the
  compositor or the GPU is set with `wpe_buffer_set_release_fence`.
- Size and scale come from the platform view's host (`Host::size`, the window's scale)
  through `wpe_view_resized` and the view's scale, so a page is rendered at the pixel
  size it is shown at and never scaled by Byard.

WPE's GLib main context runs on its own thread (`byard-webview`), so the logic and
render threads never block on it. That thread wakes Byard with `Wake` (RFC-0070) when a
frame is ready, and receives props, commands and input through a channel.

### 4. Presenting a frame

The same `ByardView` feeds two presenters. Which one is used is decided per view when
it is created, and again if the session changes:

| Situation | Presenter | Copies |
|---|---|---|
| Wayland, nothing of Byard's drawn over the page | **Subsurface**: the buffer becomes a `wl_buffer` on Byard's connection and is attached to the platform view's `wl_subsurface` | None: the compositor scans out or composites WPE's buffer |
| X11, or a transform, blur or non-overlay content over the page | **External texture**: the `dmabuf` is imported through RFC-0069 §10b | None: the GPU samples WPE's buffer |
| No GPU import possible (software adapter) | Neither: the element shows its placeholder and says why | |

- **Subsurface.** The `wl_buffer` is made with `zwp_linux_dmabuf_v1` from the buffer's
  planes, format and modifier. The subsurface is the one RFC-0069 §9 already places,
  so its position, crop and fractional scale (`wp_viewport`) follow the element
  exactly as for any platform view, and a move commits in synchronised mode with the
  window's frame. `wl_buffer.release` calls `wpe_view_buffer_released`; the
  subsurface's frame callback calls `wpe_view_buffer_rendered`. Explicit sync uses
  `wp_linux_drm_syncobj_manager_v1` when the compositor offers it.
- **External texture.** The buffer becomes an `ExternalSource::DmaBuf` in a chain of
  WPE's buffers. Byard draws the newest buffer whose fence has passed and never waits,
  as §10b says. The chain's `release` callback is `wpe_view_buffer_released`.
- **Input.** In both presenters the page's pixels are on Byard's surfaces, so Byard
  receives every pointer, touch, scroll and key event over the page. It hit-tests as
  usual (overlays first), and events that land on the page are turned into `WPEEvent`s
  in page coordinates and given to `wpe_view_event`. This is the routing #649 added for
  promoted overlays, used for the page's subsurface too. Keyboard focus follows
  RFC-0069 §7: the page has focus when its element does.
- **Text input.** A `WPEInputMethodContext` per page is bridged to Byard's text input
  (`zwp_text_input_v3` on Wayland, XIM through winit on X11): preedit, commit,
  surrounding text and the cursor rectangle pass through unchanged.
- **Accessibility.** WPE exposes the page's tree through `wpe_view_get_accessible`.
  The platform view's AccessKit node embeds it with the AT-SPI `Embeds` and
  `EmbeddedBy` relations, as RFC-0069 §8 already specifies for Linux.

### 5. What a tab is

A tab is in one of four states. Only the first two have a `WebKitWebView`:

| State | Engine | Kept by Byard | Enter |
|---|---|---|---|
| **Awake** | Running, visible | Everything below | Shown |
| **Hidden** | Running, `wpe_view_set_visible(false)`: timers throttled, no frames | Last frame as a persistent texture (RFC-0069 §10a), for the tab strip and the switch animation | `awake: false` |
| **Asleep** | Destroyed | URL, title, favicon, `session` blob | Element unmounted, by the app or by pressure (section 6) |
| **Gone** | Destroyed | URL and title only | The app drops the blob |

- **Session state.** `session` is `webkit_web_view_get_session_state` serialised with
  `webkit_web_view_session_state_serialize`, emitted when a page finishes loading,
  when it becomes hidden and before it is destroyed. A `WebView` mounted with
  `session:` calls `webkit_web_view_restore_session_state` before its first load. The
  string is base64, opaque to byld, and goes in a `store … persist` like any other
  `Str`, which is how tabs survive a restart.
- **Processes.** All pages share one `WebKitNetworkSession`, so one network process,
  one cookie jar and one cache. Each tab the user opens gets its own web process. A
  page opened by another page (`window.open`, a link with a target) is created with
  `related-view` set to its opener and shares its process, which the web platform
  requires for the two to script each other.
- **Sleeping is the app's decision first.** `web_shell` already keeps one tab awake.
  The crate adds no policy of its own beyond memory pressure.

### 6. Memory pressure

RFC-0072's levels reach the engine through `Engine::pressure`, on top of what every
Byard app already does:

- **WPE's own thresholds.** Each `WebKitWebContext` and the network session get a
  `WebKitMemoryPressureSettings` whose limit is the platform's view of available
  memory, so WPE frees its caches when it is close. Byard does not set a kill
  threshold: WPE killing a page is a crash the user sees; Byard sleeping it is not.
- **Moderate.** Every hidden page drops its last frame and is asked to free caches
  (the same signal WPE's own thresholds send). Awake pages are not touched.
- **Critical.** Every hidden page is put to sleep: its session is taken, then its view
  is destroyed and, when no other view uses it, its web process ends
  (`webkit_web_view_terminate_web_process` only if it does not exit within a second).
  The element emits `slept`, so the chrome can show it.
- A web process that dies on its own (`web-process-terminated`) puts its pages to
  sleep with the last session taken, rather than showing an error page, and the next
  `awake: true` restores them.

### 7. Measuring memory

- **The number.** The sum of `Pss` from `/proc/<pid>/smaps_rollup` over the app
  process and every descendant (WPE's network and web processes, found through
  `/proc/<pid>/task/*/children`). PSS divides shared pages among the processes that
  map them, so a shared library is counted once in total, not once per process.
- **The scenes**, each from a fresh start, measured after the page is loaded and the
  app has been idle for two seconds:
  1. `blank_tab_pss`: one tab on `about:blank`.
  2. `reference_page_pss`: one tab on a fixed local page (text, images, a few hundred
     DOM nodes, some script), committed under `crates/byard-webview/tests/fixtures/`.
  3. `ten_tabs_one_awake_pss`: ten tabs on the reference page, opened one after
     another, nine of them asleep.
- **The ceilings** are set from the first measurement on the CI runner, plus 10%,
  when the implementation lands, and follow RFC-0046's rule from then on: raised only
  in a PR that says why, lowered without ceremony.
- `byard-webview` also exposes `pss_of_tree(pid)` for an app's own status line, so the
  browser can show the user the same number CI checks.

### 8. Cost

- An app without `byard-webview`: nothing. The crate is a separate dependency, and
  Byard's own crates do not change except for the subsurface presenter's
  `zwp_linux_dmabuf_v1` use, which lives in `byard-platform` behind the
  `external-textures` feature that already gates dmabuf import.
- An app with it: the crate's code, measured by a new `[binary] web_shell` row, and
  one thread. WPE itself is loaded only when the first `WebView` mounts.
- No frame copies anywhere: both presenters sample or scan out WPE's own buffers,
  checked by RFC-0069's `readback_bytes = 0` budget with the WPE producer.

### 9. The browser

The browser is its own repository, started from `examples/web_shell` with its stub
`WebView` replaced by `byard_webview::WebView`. `web_shell` stays in this workspace as
the example and as the test of the crate's surface, the way every example keeps the
façade honest. Everything the browser needs from Byard is in this RFC and the ones it
depends on; anything new it needs is a Byard RFC first, not code in the browser.

## Drawbacks

- **Byard owns a WPE platform.** WPE's own Wayland platform would track compositor
  features for free; `ByardDisplay` has to keep up with WPE's platform API itself.
  The API is new as a stable surface in 2.54, so it may still move.
- **Two presenters.** Choosing between subsurface and texture per view is more code
  than one path, and the switch (a non-overlay element moving over the page) has to
  be tested as carefully as either.
- **System WPE only.** Distributions that ship an older WPE, or none, get the
  placeholder. Bundling WPE would fix that and cost tens of megabytes in every package.
- **Bindings with one maintainer.** The WPE crates on crates.io are new and come from
  one author; regenerating them is cheap, but it is work this project takes on if they
  stall.

## Rationale and alternatives

- **WPE's own Wayland platform on a second connection.** Rejected: its surfaces cannot
  be children of Byard's, so the page would be a separate toplevel that the compositor
  places, which is not a platform view at all.
- **WPE's headless platform with frames read back.** Rejected: a CPU copy of every
  frame is exactly the cost this design exists to avoid, and headless gives Byard no
  more control than its own platform does.
- **The legacy libwpe and wpebackend-fdo API.** Rejected: it still works in 2.54, but
  it is the path WPE is deprecating, and the WPE Platform API is the one that exposes
  buffers, fences and the input method context directly.
- **One web process for all tabs.** Less memory, and a page that crashes or hangs takes
  every tab with it. Sleeping tabs recovers most of the memory without that cost.
- **Measuring RSS, or USS.** RSS counts each shared library in every process, so a
  ten-process browser looks several times its real size. USS ignores shared memory
  entirely, so it rewards a browser that maps more of it. PSS is the one that adds up.

## Prior art

- **Cog** (Igalia), the reference WPE launcher, and its platform plugins: a WPE embedder
  that owns presentation per platform, which is the shape `ByardDisplay` takes.
- **Epiphany's tab handling** and **Chromium's tab discarding**: background tabs are
  frozen and then discarded under pressure, with session state restored on return.
- **Firefox's `about:memory`** and Chromium's task manager both report proportional
  figures for multi-process memory for the reason section 7 gives.

## Resolved questions

### Q1, how WPE's frames reach the screen

**Options.** (a) WPE's Wayland platform rendering into a Byard subsurface. (b) WPE's
Wayland platform on its own connection. (c) WPE's headless platform with readback.
(d) A WPE platform of Byard's own, receiving `dmabuf`s.

**Resolution: (d).** (a) is not possible in WPE 2.54: there is no API to parent a WPE
surface into another client's surface, and Wayland forbids it across connections. (b)
makes the page a separate window. (c) copies every frame. (d) is the extension point
WPE documents for embedders, and it gives Byard the buffer itself, which both of its
presentation paths already know how to show.

### Q2, subsurface or external texture

**Options.** (a) Always import as a texture. (b) Always attach to a subsurface. (c)
Subsurface when nothing is drawn over the page, texture otherwise.

**Resolution: (c).** (a) puts every page frame through Byard's renderer, which wakes the
render thread for every frame a video or an animation produces. (b) cannot show Byard
content over the page beyond promoted overlays, and has no X11 equivalent. (c) costs the
switch, and gives the compositor the page directly in the common case.

### Q3, how a tab's state survives sleep

**Options.** (a) Keep the `WebKitWebView` alive but hidden. (b) Keep only the URL. (c)
Keep WebKit's serialised session state.

**Resolution: (c).** (a) keeps a web process per tab, which is the memory sleeping is
meant to return. (b) loses scroll, form input and history, which users notice. (c) is a
few kilobytes per tab and restores what users expect.

### Q4, where the browser lives

**Options.** (a) In this workspace, as an example that grows. (b) Its own repository.

**Resolution: (b).** A browser has releases, a bundle, settings and a sync story that
Byard does not. Keeping `web_shell` here keeps the crate tested by the workspace, and a
separate repository keeps Byard's CI and binary budgets about the framework.

### Q5, the WPE version

**Options.** (a) Support the legacy libwpe API to reach older distributions. (b) Require
2.54.

**Resolution: (b).** 2.54 is the release where the WPE Platform API became stable and
the default. Supporting both APIs doubles the engine code for distributions that will
ship 2.54 within a release cycle.

## Future possibilities

- `wkwebview` and `webview2` engines behind the same `Engine` trait, presenting as
  platform views on macOS and Windows.
- A page's frame as the source of a tab thumbnail or a picture-in-picture surface,
  through the same buffer chain.
- Sharing one web process between sleeping tabs that are restored together, when
  measurement shows the start-up cost matters more than isolation.
