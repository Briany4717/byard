# Getting started

This chapter installs the tools, makes a project and runs it.

## What you need

- **Rust**, stable, version 1.86 or newer. [rustup](https://rustup.rs) installs
  it.
- **A graphics driver** `wgpu` can use: Vulkan on Linux, Metal on macOS,
  Direct3D 12 on Windows.

## Install

```sh
cargo install byard
```

That builds the `byard` command and puts it in Cargo's bin directory, usually
`~/.cargo/bin`. Check it is there:

```sh
byard --version
```

The first build compiles the whole engine, so it takes a while. `cargo install
byard` again updates it to the latest release.

To run what is on `main` instead, install from a clone:

```sh
git clone https://github.com/Briany4717/byard
cd byard
cargo install --path crates/byard
```

## Make a project

```sh
byard new hello
```

```text
·    created hello/
·    created hello/byard.toml
·    created hello/main.byd
·    created hello/.gitignore
ok   run `cd hello && byard dev` to start
```

The name may use ASCII letters, digits, `-` and `_`, and cannot start with `.`
or `-`. The command refuses to overwrite a directory that exists.

You now have three files. The first is the manifest, `byard.toml`:

```toml
[project]
name    = "hello"
entry   = "main.byd"
edition = "2027"
```

`name` is the project's name. `entry` is the file that holds the view that
runs. `edition` is the version of byld the files are written in, and `byard new`
writes the newest, `2027`. A few things mean something else in `2026`, and the
chapters say where; [editions](language-reference.md#editions) lists them all.

The second file is `main.byd`, a starter with a view that counts taps, and two previews of it:

```byld
// The view named Main is what the window shows. Save, and it follows.
View Main() {
    inject Theme as t

    var taps = 0

    Column #[grow: 1, bg: t.surface, gap: 24, p: 32, align: center, justify: center] {
        Text("Hello") #[size: 32, weight: bold, color: t.onSurface]
        Counter(count: taps, on_tap: { taps++ })
    }
}

// A view of yours is used like any element. What it is given goes between the
// parentheses, and it calls `on_tap` when it is pressed.
View Counter(count: Int, on_tap: Fn() = {}) {
    inject Theme as t

    Row #[gap: 16, align: center] {
        Text(count == 1 ? "1 tap" : "{count} taps") #[size: 18, color: t.onSurface]
        Button("Tap me") #[
            p: (horizontal: 20, vertical: 10),
            radius: 12,
            bg: t.primary,
            color: t.onPrimary,
        ] => on_tap()
    }
}

// Each preview is a picture of a view with values you choose. Iris draws them
// side by side, with no need to run the app.
preview "none yet" #[size: (260, 72)] { Counter(count: 0) }

preview "many" #[size: (260, 72)] { Counter(count: 1280) }
```

The colours come from the [theme](theming.md), so the app follows light and dark. A
[preview](dev-loop.md#a-preview) is a picture of a view that the tools draw with no app running.
`byard new --starter list` begins with a list that is kept between runs instead, and
`--starter blank` with the window and a word in it.

The third, `.gitignore`, holds one line, `/target`, for the day you add Rust.

## Run it

```sh
cd hello
byard dev
```

A window opens. Tap the button and the count goes up.

Now leave the window open, change `"Hello"` to `"Hi there"` in `main.byd` and
save. The window updates without closing, and `taps` keeps its value. This is
hot reload, and it is how you will spend most of your time. The
[next chapter](dev-loop.md) covers it, and the other two commands you will use
all the time.

## The shape of a project

Small apps are one file. As an app grows, you split it into views, and views
into files. This is the layout the larger examples use:

```text
my_app/
  byard.toml       name, entry view, theme, fonts, dependencies
  src/main.byd     the view named Main is what runs
  src/*.byd        other views, visible to each other without imports
  src/main.rs      only if the app has Rust controllers or native views
```

`byard new` puts `main.byd` beside the manifest and not under `src/`. Both work.
What matters is the `entry` line, and that every `.byd` file under the entry's
directory belongs to the project.

That last part is the rule to remember. Every file in a project shares one
namespace, so a view written in `sidebar.byd` is used from `main.byd` by its name
and nothing else. There is no `import`.

```byld
View Main() {
    Column #[p: 24, gap: 12] {
        Greeting(name: "Ada")
        Greeting(name: "Grace")
    }
}

// In a project, this view could live in greeting.byd.
View Greeting(name: Str) {
    Text("Hello, {name}") #[size: 20]
}
```

Two views with the same name anywhere in the project are an error. Folders whose
name starts with a dot, and folders called `target`, are skipped.

The view named `Main` is the one that runs. If no view is named `Main`, the
first view in the project runs, the entry file's first.

## What else lives in a project

Byard writes a few things you did not ask for, and it is worth knowing which.

- `.byard/` holds caches and generated files. `byard clean` removes them.
  They are safe to delete, and should not be committed.
- `byard.lock` appears when you add a dependency. It pins every package to exact
  content. Commit it. [Packages](packages.md) explains it.
- `assets/` is only a convention. Fonts, the window icon and a theme's seed
  image are named by path in `byard.toml`, so they can live anywhere in the
  project.

## Where next

Learn the dev loop in [the next chapter](dev-loop.md). If you would rather start
with the language, jump to [views and parameters](views-and-parameters.md).
Either way, keep `byard dev` open: every sample in this guide can be pasted into
`main.byd` and seen at once.
