# Platform views

Some content is drawn by something else: a web engine, a video layer, a map SDK. A
*platform view* is a Rust type that hosts one of those OS views inside a Byard element.
Byard lays the element out like any other, and owns where the OS view goes: it moves,
resizes, clips and hides it in the same frame it presents its own content.

Unlike a [native view](rust-native-views.md), a platform view is never handed the
renderer. It is handed a place in the window instead, and the OS composites it. That is
what makes a web view cheap to embed: no readback, no copy, no second compositor.

## The view

Write it like a native view, with `#[byard::platform_view]`:

```rust,ignore
#[byard::platform_view(name = "WebView")]
#[derive(Default)]
struct WebView {
    #[prop]
    url: String,
    #[event]
    title: String,
    web: Option<wry::WebView>,
}

impl PlatformView for WebView {
    fn create(&mut self, host: &mut Host<'_>) -> Result<(), PlatformViewError> {
        // `host.parent()` is the OS view Byard made for this element: an
        // NSView on macOS, a wl_surface on Wayland, an X11 Window. Attach
        // the real view to it and fill it.
        self.web = Some(build_webview(host.parent(), &self.url, host.emitter())?);
        Ok(())
    }

    fn resized(&mut self, size: PhysicalSize, _host: &mut Host<'_>) {
        if let Some(web) = &self.web {
            web.set_bounds(size);
        }
    }

    fn prop_changed(&mut self, name: &str, _host: &mut Host<'_>) {
        if name == "url" {
            // Navigate.
        }
    }
}
```

`#[prop]`, `#[event]` and `#[prop(layout)]` mean exactly what they mean on a native view,
and a prop's type is one of the same ones (`int`, `float`, `bool`, `str`, `color`, `vec2`,
`floats`, `strs`).

`PlatformView` has one required method, `create`, and the rest are optional:

- **`create`** makes the OS view and attaches it to `host.parent()`.
- **`resized`** is told the host's new size, in physical pixels.
- **`prop_changed`** is told a declared prop reached a new value.
- **`visibility`** is told the element was shown or hidden. A hidden view keeps its OS
  view: a web page would lose its scroll, its form and its process if it were destroyed
  on every navigation. Use it to throttle, and unmount the element to destroy it.
- **`focus`** is called when Tab reaches the view, from the start or the end.
- **`command`** receives a command the program sent to the view, from `page.goBack()` in byld.
- **`snapshot`** returns a picture to draw in the view's place when there is no window, such
  as `App::shot`. Without one a placeholder panel is drawn instead.
- **`destroy`** is called when the element unmounts, before the OS view is released.

The `Host` gives `parent()` (the OS view to fill), `window()` (the native window,
[`WindowContext`](https://docs.rs/byard/latest/byard/struct.WindowContext.html)),
`size()` and `scale()`, `emitter()` (raise a declared event from any thread with
`emit(name, value)`), and `wake()`.

Every method runs on the main thread, where AppKit, Win32 and the Wayland connection
live. The view is not `Send`.

## Telling the tools about it

`byard check`, `byard dev` and the editor never link your Rust, so declare the element
in `byard.toml`, with its properties, exactly as a native view is declared:

```toml
[platform_views.WebView]
url = "str"
events = ["title", "progress"]
```

The types are `int`, `float`, `bool`, `str`, `color`, `vec2`, `floats` and `strs`, and
`layout = true` says a change can move geometry. `events` lists the events the
view raises, so a `title(t) => …` handler checks without linking the Rust.
Register the real view with `App::platform_view::<WebView>()`.

## Using it

```byld
View Main() {
    WebView #[url: "https://example.com", width: 640, height: 400]
}
```

It takes the layout and decoration attributes every element takes, plus its own. A typo
in a property is an ordinary error with a span.

On Linux, [`examples/platform_view_probe`](https://github.com/Briany4717/byard/tree/main/examples/platform_view_probe)
is the complete picture: one `Probe` view placed plain, inside a scrolling clip, under a
`NavStack` push, beside a spring, and in a layer-shell `Panel`. Its README says what to
look at and how to force the external-texture fallback.

## Commands

A platform view can expose commands to byld just as a native view does, with
`#[byard::commands]` on its `impl PlatformView` block and `#[command]` on each method:

```rust,ignore
#[byard::platform_view(name = "BrowserView")]
#[derive(Default)]
struct BrowserView {
    #[prop]
    url: String,
}

#[byard::commands]
impl PlatformView for BrowserView {
    fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
        Ok(())
    }

    #[command]
    fn go_back(&mut self) {
        // Navigate back on the main thread.
    }

    #[command]
    fn find(&mut self, query: String, host: &mut Host<'_>) {
        let _ = (query, host);
    }
}
```

A platform view's command runs on the main thread when the relay delivers it and answers
nothing back (`()`), optionally taking a trailing `&mut Host<'_>`; raise an event through
`host.emitter()` if the view needs to report a result.

Declare its commands beside its props in `byard.toml`:

```toml,platform_views
[platform_views.BrowserView]
url = "str"

[platform_views.BrowserView.commands]
goBack = {}
find = { args = ["str"] }
```

Then call them through the element's `as` name. `byard check` validates the command name,
argument count and argument types, and refuses `ok`/`err` arms because nothing answers:

```byld
View Main() {
    BrowserView #[url: "https://example.com"] as page
    Button("Back") => page.goBack()
    Button("Find") => page.find("rust")
}
```

```byld,fails
View Main() {
    BrowserView #[url: "https://example.com"] as page
    Button("Back") => page.goBak()
}
```

```diagnostic
error[UnknownCommand]: `BrowserView` has no command `goBak`
```

```byld,fails
View Main() {
    BrowserView #[url: "https://example.com"] as page
    Button("Back") => page.goBack() ok x => {}
}
```

```diagnostic
error[PlatformCommandHasNoReply]: `BrowserView.goBack` is a platform view command and answers nothing
```

## What follows the element

Byard places the OS view at the element's laid-out rectangle, after scroll and layout
motion, and clips it to the intersection of its ancestors' clips. It is hidden while the
element is not shown (a `NavStack` screen underneath, a view scrolled out of its
`ScrollView`, a hidden surface) and told through `visibility(false)`.

| Property of an ancestor | Followed |
|---|---|
| Position, size, scroll, layout motion | Exactly |
| Rectangular clip (`ScrollView`, `overflow: clip`) | Exactly |
| Rounded clip (`radius` on a clipping ancestor) | Exactly where the host can set a corner radius |
| `opacity` | Exactly where the host can set a layer opacity |
| `translate` | Exactly |
| `scale`, `rotate` | Approximated by the transformed bounds |
| `blur`, `shadow`, blend modes | Not applied |

Anything approximated is the warning `PlatformViewApproximated`, which `byard check`
prints for a static attribute and the app prints once for one that changes at run time.
It names the attribute and the platform. The approximated attributes are a rotation, a
scale, a `clip(path)`, and on a platform that cannot set them, a rounded clip and a
partial opacity.

## Overlays above a platform view

An OS view sits above the surface Byard draws into, so anything Byard draws where it
overlaps is hidden. The exception is an `Overlay`: when an overlay's bounds intersect a
visible platform view, Byard draws it a second time into its own child surface above the
OS view (an `NSView` with a `CAMetalLayer` on macOS, a synchronised `wl_subsurface` on
Wayland, or a child `Window` on X11), sized to the overlay and presented in the same
transaction as the window. Menus, popovers, dialogs and toasts therefore work over
over embedded content, and a modal overlay's scrim dims the platform view too, because
the scrim is part of the promoted surface.

The child surface exists only while the overlay intersects a platform view: it is made
when the overlay opens over one, and its GPU memory is released when it closes or moves
away.

Anything else drawn over a platform view (through a negative margin, a `ZStack` or a
transform) is still under it. Byard warns `DrawnUnderPlatformView` once when that
happens, naming the element and the platform view, because the element is invisible
where they overlap.

## Focus and keyboard

A platform view is one stop in the Tab order, at its place in the tree. Tab reaching it
calls `focus(FocusFrom::Start, host)` and Shift+Tab calls `focus(FocusFrom::End, host)`: the
view gives its OS view first responder and moves to its first or last control, and returns
whether it took focus. A view with nothing to focus returns `false` (or calls
`host.focus_left(direction)`), and Byard moves to the next or previous stop.

When the OS view lets Tab go past one of its ends, it says so with
`host.focus_left(FocusDirection::Forward)` or `PlatformEmitter::focus_left`, and Byard
moves to the next or previous stop. A key the OS view does not handle can be offered back
with `PlatformEmitter::key`, so it reaches the focused element and the app's shortcuts as
any key does.

Byard's focus owner follows the OS view: a click on the OS view focuses the platform view
element (so `focus_within` holds on its ancestors), and a click on Byard content takes
first responder back. Only the focus owner's side has an IME. While the platform view has
focus no `TextField` does, so Byard's IME is off; leaving the OS view commits or cancels
its composition the way the platform does on blur, and Byard drops its own pending preedit
when focus leaves a field (RFC-0040).

A standard edit command (copy, cut, paste, undo, redo, select all) goes to the focus
owner: the `TextField` that has focus, or the OS view's own responder chain.

## Screen readers

A platform view is one `Group` node in Byard's accessibility tree, at its place in reading
order, between the Byard content before and after it. `a11y_label` names it; without one
it is named for its element type. Its own OS accessibility tree stays the OS view's: the
web page is read by the web engine, and Byard's node is the place it sits.

A reader that moves accessibility focus onto the platform view moves keyboard focus into
the OS view too, and `focus` is called on the Rust half with the end focus came from. When
the OS view lets Tab go past its end, it reports that and Byard moves focus to the next (or
previous) stop, out of the view again. A click back on Byard content takes focus back.

`byard shot --a11y` writes the node, so a test can `expect` it:

```text
platform view Group "page" @ 20,100 640x400
```

## Where it runs

The host is an `NSView` above Byard's `CAMetalLayer` on macOS, and the placement is
applied inside the `CATransaction` that presents the frame, so the OS view and the
content around it move together and never one frame apart.

On Linux there are two hosts, picked from the window's own handle:

- **Wayland**: a `wl_subsurface` of the window's surface, made on the window's
  connection, so it works for a `Window` and for a `Panel` (layer-shell) alike. While
  the view moves it is synchronised, so its position, crop and size apply with the
  commit that presents Byard's frame; once the frame is presented it is desynchronised
  again and the embedded engine can present on its own. `wp_viewport` maps the
  physical buffer onto the logical size, so a fractional scale from
  `wp_fractional_scale_v1` is exact. A rounded clip is approximated by its rectangle.
  The host itself needs no extra feature: it is made on the connection the window
  already has. A `Panel` is only available with the `wayland-shell` feature, which
  carries the layer-shell code (the `byard` command has it on), so a view inside a
  `Panel` needs it too.
- **X11**: two child windows, the outer one the visible part of the element and the
  inner one the element's whole rect inside it. The server clips the inner to the
  outer, so a scroll keeps the embedded view at its full size. X11 has no atomic
  commit, so a move can show one frame early or late; that is the one thing it cannot
  make exact.

WPE WebKit is the reference engine on Linux (it embeds without a toolkit, so Byard
needs no GTK). When no host fits (an XCB-only window, a compositor with no
`wl_subcompositor`, or `BYARD_PLATFORM_VIEW=texture` forcing it), the surface falls
back to the external-texture path and says so once on standard error.

## Without a window

`byard shot`, `App::shot` and `byard test` have no window, so no OS view can be made.
Every platform view draws a faint placeholder panel at its rect instead, with its name
and its `str` props. `App::shot` replaces it with the view's `snapshot()` when that
returns a picture, which is how a shot of an app shows something meaningful where a web
page would be. `byard test` can raise the view's events and read the commands the
program sent it:

```toml
[[test]]
steps = [
    { emit = { view = "web", event = "title", value = "Docs" } },
    { expect_commands = { view = "web", calls = ["goBack()"] } },
]
```

`view` is the element's `as` name. The `--a11y` tree names the placeholder too:
`platform view WebView "web"`. See [the dev loop](dev-loop.md#byard-test).

## Cost

A program with no platform view registered constructs nothing of this: no host, no
placement on its frames, no transaction around its present. The window and the present
path are the ones that run today.
