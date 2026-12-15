# Content Byard does not draw

Most of what an app shows, Byard draws: boxes, text, images, paths, all into one
GPU surface per window. Some content is drawn by something else, a web engine, a
video decoder, a map SDK, another renderer on the same GPU. Byard has two ways
to show it, and they are chosen per element:

- a **platform view**, an OS view that Byard places in its window, or
- an **external texture**, GPU memory another renderer writes, drawn by a native
  view like any other quad.

Both have a Rust half. A web page is not something `byld` can draw, so the Rust
half hosts it, and the view in byld only says where it goes and what state it
reads.

## A platform view

A platform view is the cheapest way to show an engine that already knows how to
draw itself: a `WKWebView` on macOS, a WebView2 controller on Windows, a WPE
WebKit surface on Linux, an `AVPlayerLayer`, a map SDK's view. Byard never sees
its pixels. The OS composites the view, the engine keeps its own process and
memory, and Byard owns the hard part: where the view goes, and when.

The Rust half is a type with `#[byard::platform_view]`. It shares the props
and events machinery of a native view, so `#[prop]` and `#[event]` mean the
same thing. Its one required method is `create`, which is
handed a `Host`: the OS view Byard made (`host.parent()`), the window
(`host.window()`), the size and scale, an emitter for events, and a `Wake`.

```rust,ignore
#[byard::platform_view(name = "WebView")]
#[derive(Default)]
struct WebView {
    #[prop] url: String,
    #[event] title: String,
    web: Option<wry::WebView>,
}

impl PlatformView for WebView {
    fn create(&mut self, host: &mut Host<'_>) -> Result<(), PlatformViewError> {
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

Every method runs on the main thread, where AppKit, Win32 and the Wayland
connection live. The view is not `Send`; a worker thread talks to it through the
emitter, which is.

The tools never link your Rust, so declare the element in `byard.toml` with the
props it takes. `byard check` and the editor use this table, and the app refuses
to start if it disagrees with the registered type:

```toml
[platform_views.WebView]
url = "str"
```

Then register the type with `App::platform_view::<WebView>()` and use it in byld
like any other element:

```byld
View Main() {
    var open = true

    Column #[grow: 1, gap: 8] {
        Button("Toggle page") => open = !open
        when open {
            WebView #[url: "https://example.com", grow: 1]
        }
    }
}
```

Byard lays the element out like any other and places the OS view at its
rectangle, after scroll and layout motion. It moves, resizes and clips the view
in the same platform transaction that presents Byard's own frame, so the page
and the box around it never disagree by a frame. A rounded clip, an opacity and
a translate are followed exactly where the platform can; a rotation or a scale
is approximated by the transformed bounds, and a `clip(path)` by its rectangle.
Anything approximated is the warning `PlatformViewApproximated`, at check time
for a literal attribute and once at run time otherwise.

A view that stops showing (a `when` branch that does not hold, a `NavStack`
screen underneath, a hidden surface) is hidden rather than destroyed, and told
through `visibility(false)`, so a page keeps its scroll and its form. Unmount it
when you really want it gone. On Wayland the OS view is a `wl_subsurface` and
Byard forwards its input; elsewhere the OS routes input to the view directly.

## An external texture

An external texture is for content Byard has to compose with, or for a platform
where no OS view fits: a video under a blurred control bar, a 3D view behind
translucent UI, a web engine on X11 that can only export frames. The producer
writes into shared GPU memory (`IOSurface` on macOS, `dmabuf` on Linux, a DXGI
shared handle on Windows), signals a fence, and wakes Byard. A native view
imports it and draws it as a quad, with no copy through the CPU.

It is behind the `external-textures` feature. `RenderCtx::import_texture` and
`RenderCtx::import` name the memory, and `ExternalChain` holds the producer's two
or three buffers:

```rust,ignore
fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
    if let Some(frame) = cx.external(&self.chain) {
        cx.draw_texture(frame, layout, ImageFit::Fill);
    }
}
```

Byard checks the producer's fence without blocking and draws the newest finished
buffer, or the previous one while the producer is stalled. It never waits on the
producer. When its GPU work that read a buffer completes, it calls the chain's
release callback so the producer can reuse it. If the import is unavailable
(the wrong backend, a missing Vulkan extension, a software adapter), it returns
an `ImportError` that names why, and the fallback is a persistent texture:
`cx.texture`, `cx.write_texture`, `cx.draw_texture`.

## Streams and commands

A page is not one value, it is a stream of them: a title when the document
loads, a progress number while it does, a frame each time the engine paints, an
event when a link is followed. A platform view raises them through the
`PlatformEmitter` its host gave it:

```rust,ignore
host.emitter().emit("title", HostValue::Str(document.title()));
```

They arrive in byld in the same tick order as a tap, so a handler is an ordinary
action that writes a `var` and the normal reactive path repaints:

```byld,ignore
// Not checked: `title` is an event of an app's WebView, and the guide's checker
// does not link that Rust type, so it knows only the props declared for it.
WebView #[url: page, title(t) => pageTitle = t]
```

The other direction is a **command**: a named call the program makes on a view,
received by `PlatformView::command` with its arguments. A browser uses them for
the things its chrome asks of the page (`goBack`, `goForward`, `reload`), and a
producer uses them to change what it streams. A command is not a prop: props are
state the view shows, commands are things it does.

Streams that outlive a frame are `Wake`'s business. A worker or engine thread
that has a new frame calls `wake.view()` (that view renders again) or
`wake.frame()` (the whole window does), and wakes between two frames coalesce
into one. Nothing polls: a view with nothing new is not woken.

## Which one

| | Platform view | External texture |
|---|---|---|
| Memory | Nothing in Byard; the OS composites | One shared buffer set, owned by the producer |
| Byard draws over it | Only overlays, through child surfaces | Anything |
| Clip, blur, transform | Rectangle and rounded clip, opacity; the rest approximated | All of it |
| Input | The OS view gets it directly | Byard forwards it to the native view |
| Accessibility | The OS view's own tree, joined to Byard's | Whatever the view describes |
| Engines | WKWebView, WebView2, WPE WebKit, AVPlayerLayer, map SDKs | Servo, WPE WebKit, CEF offscreen, video decoders |

Start with a platform view for a browser or any engine that already has an OS
view: it is less code and the engine keeps its own memory management. Choose an
external texture when Byard must draw around or over the content, when the
producer is already rendering offscreen, or when the platform has no OS view
that fits. A browser on Linux may need both: a platform view on Wayland, and the
external texture path on X11.

## Headless

A shot or a test has no window, so it makes no OS view. The element still lays
out, and what Byard draws around it is in the picture; the page itself is a
placeholder. `byard test` can raise a platform view's events and check the lines
of the accessibility tree, so a page's chrome is tested without its engine.
`byard shot` and `App::shot` draw the app's own UI the same way.

See [platform views](rust-platform-views.md) for the Rust API in full, and
[native views](rust-native-views.md) for persistent and external textures.
