---
title: Testing your app
description: Check a project in CI, render it to an image without a window, and drive it from Rust tests.
---

## In CI: `byard check`

```sh
byard check
```

Parses and type-checks the whole project (every view, the manifest, the
theme, the fonts, the packages) without opening a window, and exits non-zero
on any error. It is fast enough to run on every commit.

## Pictures: `byard shot`

```sh
byard shot --size 440x880 --dark -o home.png
byard shot --tap 120,40 --tap 120,40 -o after-two-taps.png
```

Renders the app to a PNG with no window, through the same renderer the app
uses. `--at` runs the app for a while first so animations settle, and
`--tap` presses points before the picture, so a screen behind a button can be
captured too. Compare the images against approved ones to catch visual
regressions.

`shot` runs no network or storage requests: a screen waiting for data is
captured in its loading state. To capture it with data, drive it from a test
(below) against a local server.

## Driving the app from Rust

A test can load the project the way the app does, drive it with synthetic
input, and read what it drew:

```rust
let manifest = byard_project::manifest::Manifest::discover(Some(dir))?;
let (program, _) = byard_project::deps::resolve_project(&manifest)?;
let mut interp = byard_compiler::interp::eval::Interpreter::new();
interp.set_theme(manifest.theme);
interp.load_views(&program.views);
// lower the root view, dispatch pointer events, render into a RenderFrame,
// then assert on frame.texts(), frame.instances() and so on.
```

Registering `Http` with `Http::with_base_url(local_server)` (and each named
host with `with_host`) points every request the app makes at a local test
server, so the test never touches the network. Aura Weather's tests
(`examples/aura_weather/tests`) are a complete example: they check the request
each screen makes, every reading reaching the screen, the error states and
retry, and that a gauge follows its card when the window resizes.

<!-- TODO(docs): once the testing harness is a public crate, replace the
sketch above with its API. -->
