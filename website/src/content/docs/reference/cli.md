---
title: Command line
description: Every byard command, with its arguments and options.
---

```
byard <COMMAND>
```

Commands that take a path default to the project in the current folder (the
nearest `byard.toml`). A path can be a project folder, a `byard.toml`, or a
single `.byd` file, which then runs on its own with the built-in theme.

## `byard new`

Creates a project.

```sh
byard new <NAME>
```

Writes `<NAME>/byard.toml`, `<NAME>/main.byd` with a starter view, and a
`.gitignore`.

## `byard dev`

Opens the app in a window and reloads it on every save.

```sh
byard dev [FILE] [--deep-link <URL>] [--trace <PATH>] [--profile]
```

| Option | Meaning |
|---|---|
| `[FILE]` | A `.byd` file to run instead of the project's entry. |
| `--deep-link <URL>` | Delivers a deep link at startup, as the operating system would: `--deep-link byard://item/42`. |
| `--trace <PATH>` | Writes a Chrome Trace Event file; open it in Perfetto, `chrome://tracing` or speedscope. |
| `--profile` | Starts with the expanded per-scope profile instead of the one-line status line. |

A reload keeps the state of every `var` whose declaration did not change. An
error keeps the last good frame on screen under an overlay that names the
problem.

The whole project directory is watched, except `target/`, `.byard/` and
`.git/`. Saving a `.byd` file reloads the views; saving `byard.toml` applies
it, theme included; replacing an image updates every `Image` drawn from it,
and the theme if it is the seed image. The scheme you switched to stays. Keyboard shortcuts in the window:

| Keys | Toggles |
|---|---|
| `Mod+Shift+D` | The in-window performance HUD |
| `Mod+Shift+P` | The expanded profile block in the terminal |

`Mod` is `Cmd` on macOS and `Ctrl` elsewhere.

## `byard check`

Parses and checks a project without opening a window: what CI runs.

```sh
byard check [FILE] [--short]
```

Exits with a non-zero status if there is any error. `--short` prints one line
per diagnostic, for scripts. It checks a library package too (a `[package]`
with no `[project]`), so a package is checked before it is published.

## `byard shot`

Renders the project to a PNG, with no window.

```sh
byard shot [PATH] [-o <PNG>] [--size <WxH>] [--scale <N>] [--at <MS>] [--dark | --light] [--tap <X,Y>]...
```

| Option | Default | Meaning |
|---|---|---|
| `-o, --out <PNG>` | `shot.png` | Where to write the image. |
| `--size <WxH>` | `440x880` | The logical window size. |
| `--scale <N>` | `2` | Device pixels per logical pixel. |
| `--at <MS>` | `1500` | Milliseconds of app time to run first, so animations settle. |
| `--dark`, `--light` | the theme's | Force a scheme. |
| `--tap <X,Y>` | | Tap a logical point before the picture. Repeatable. |

`shot` runs no network or storage requests: a screen waiting for data is
drawn in its loading state. An element the app draws in Rust is drawn as a
plain panel, since `shot` cannot link that Rust; for the real picture of an
app with a Rust half, see `App::shot` in
[Native widgets](/guides/native-widgets/#seeing-it-without-a-window).

## `byard build`

Bakes the vector icon atlas ahead of time, so a shipped app does not generate
icons at startup.

```sh
byard build [FILE]
```

## `byard bundle`

Packages a built app with its project, to run on a machine that has neither
its sources nor Byard: a `.app` on macOS, a directory elsewhere.

```sh
byard bundle [PATH] --bin <EXE> [-o DIR] [--layout app|dir]
```

The project is copied without what is not read at run time (hidden entries,
`target/`, Rust sources and `Cargo.toml`, `byard.lock`); its packages travel
inside it. The copy is loaded before the command succeeds, so a file named
from outside the project is an error here. Output goes to `.byard/bundle/`
unless `-o` says otherwise. See [Shipping](/guides/shipping/#packaging).

## `byard add`

Adds a dependency to `byard.toml`, then fetches and locks it.

```sh
byard add <NAME> (--path <PATH> | --git <URL> (--tag <TAG> | --rev <REV>) | --registry <URL|DIR> [--version <REQ>])
```

With `--registry` and no `--version`, the requirement is `^` the newest
version published.

## `byard get`

Fetches every dependency, picks a version for every registry requirement, and
writes `byard.lock`. It is the only command that writes the lock. A lock that
still satisfies `byard.toml`, with every package already fetched, is kept as
it is, and no registry is contacted.

```sh
byard get
```

## `byard publish`

Publishes the package in a folder to a registry directory.

```sh
byard publish [PACKAGE] [--registry <DIR>]
```

The registry defaults to the `BYARD_REGISTRY` environment variable.
Publishing the same version twice with the same content does nothing; with
different content it is refused.

## `byard clean`

Removes generated artifacts and caches under `.byard/`.

```sh
byard clean [FILE]
```
