---
title: Install
description: What you need, how to get Byard, and how to check it works.
---

Byard is not on crates.io yet. Until it is, you build it from its repository
with Cargo.

## What you need

- **Rust**, stable, 1.86 or newer. Install it with [rustup](https://rustup.rs).
- **A GPU driver** that supports Metal (macOS), Direct3D 12 or Vulkan
  (Windows), or Vulkan or OpenGL ES 3 (Linux). Any machine from the last
  several years has one.
- **On Linux**, the EGL and GL development packages:

  ```sh
  sudo apt-get install libegl1-mesa-dev libgl1-mesa-dev
  ```

## Get Byard

```sh
git clone https://github.com/Briany4717/byard.git
cd byard
cargo build --release -p byard-cli
```

The `byard` command is now at `target/release/byard`. Put that directory on
your `PATH`, or run it through Cargo from the repository:

```sh
cargo run --release -p byard-cli -- --help
```

## Check that it works

Open one of the examples with live reload:

```sh
byard dev crates/byard-cli/examples/todo
```

A window opens with a todo list. Change a colour in
`crates/byard-cli/examples/todo/src/main.byd` and save: the window updates and
the items you added are still there.

## Editor support

`byld-lsp`, in the repository, is a language server for `.byd` files:
diagnostics as you type, completion, hover, go to definition, rename,
formatting, document symbols, quick fixes and semantic highlighting. It is
early; any editor with LSP support can use it.

## Next

[Quick start](/start/quick-start/) creates a project of your own.
