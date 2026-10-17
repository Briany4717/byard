---
title: Shipping your app
description: Build a release binary that carries its views, theme and fonts, and runs without the dev tools.
---

A shipped app is a Rust binary. `byard::App` reads the project exactly as
`byard dev` does (manifest, theme, fonts, every view, packages), without the
live reload, the error overlay or the dev tools.

```rust
fn main() -> Result<(), byard::ByardError> {
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Sky")
        .app_id("com.example.sky")
        .size(440, 880)
        .run()
}
```

```sh
cargo build --release
```

| Method | Meaning |
|---|---|
| `title` | The window title. |
| `size` | The starting window size, in logical pixels. |
| `app_id` | Where the app's stored data lives. Defaults to the executable's name; set it so renaming the binary does not lose the user's data. |
| `provide` | Registers a [controller](/guides/controllers/). |
| `native_view` | Registers a [native widget](/guides/native-widgets/). |
| `without_default_capabilities` | Drops the built-in `Http`, `Json` and `Store`. |

A program that does not compile fails at startup with its diagnostics, rather
than opening a window onto nothing, so run `byard check` in CI.

## Icons ahead of time

`byard build` bakes the project's vector icons into an atlas, so a shipped
app does not generate them on first use.

## Idle by default

A shipped app draws only when something changed: input, a reply, a timer, an
animation in progress. A still window uses no CPU and no GPU.

## Packaging

`App::new(env!("CARGO_MANIFEST_DIR"))` points at the directory the app was
built in, which another machine does not have. `byard bundle` puts a copy of
the project beside the binary, and an app whose build path is gone looks for
it there.

```sh
cargo build --release
byard bundle --bin target/release/sky
```

On macOS this writes `.byard/bundle/Sky.app`: an `Info.plist`, an icon made
from `[project] icon` at every size, the binary, and the project. Elsewhere,
or with `--layout dir`, it writes a directory with `project/` beside the
binary. Name it in the manifest:

```toml
[bundle]
name = "Sky"
id = "com.example.sky"
version = "1.0.0"
```

Code signing, notarisation and installers are not done by Byard yet.

<!-- TODO(docs): signing, installers, Windows and Linux icons once the
tooling exists. -->
