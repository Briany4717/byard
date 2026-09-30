---
title: A project, file by file
description: What a Byard project contains, how its files find each other, and where Rust comes in.
---

A Byard project is a folder with a `byard.toml` and one or more `.byd` files.

```
my_app/
  byard.toml     # name, entry file, theme, fonts, dependencies
  byard.lock     # written by `byard get` when there are dependencies
  src/
    main.byd     # the entry: the view named Main is what runs
    settings.byd # any other views, visible to every file
  fonts/         # fonts the project declares, if any
  src/main.rs    # only if the app has Rust (see below)
```

## `byard.toml`

The smallest manifest names the project and its entry file:

```toml
[project]
name = "my_app"
entry = "src/main.byd"
```

Everything else is optional: a theme, fonts, dependencies, HTTP hosts and dev
settings. The [byard.toml reference](/reference/manifest/) lists every key.

## Views and files

A `.byd` file holds views. Every `.byd` file in the project is part of one
program, so a view declared in `settings.byd` can be used in `main.byd`
without an import. The view named `Main` is the one that runs; if there is no
`Main`, the first view in the entry file runs.

A view from a **package** is written with the package's name in front:
`use brand as b` makes `b.Badge()` available. See [Packages](/guides/packages/).

## Where Rust comes in

A project written only in byld runs with `byard dev` as it is: HTTP, JSON,
timers and persistent storage are built in.

When the app needs its own Rust (a database, a file format, an algorithm, a
custom widget), the project is also a Cargo crate, and `src/main.rs` starts
it:

```rust
fn main() -> Result<(), byard::ByardError> {
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("My app")
        .run()
}
```

`App::new` reads the project exactly as `byard dev` does: the manifest, the
theme, the fonts, every `.byd` file and the packages. Rust types reach the
views as **controllers** (`App::provide`) and **native widgets**
(`App::native_view`); see [Rust controllers](/guides/controllers/) and
[Native widgets](/guides/native-widgets/).
