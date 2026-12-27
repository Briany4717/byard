# Trying a Byard pre-release

This is a build for people trying Byard before it is released. You do not need Rust.

## What to download

From the pre-release's page, the archive for your computer:

| Computer | Archive |
|----------|---------|
| Mac with Apple silicon | `byard-…-aarch64-apple-darwin.tar.gz` |
| Windows, 64-bit | `byard-…-x86_64-pc-windows-msvc.zip` |
| Linux, x86-64, glibc 2.35 or newer | `byard-…-x86_64-unknown-linux-gnu.tar.gz` |

And, to design and inspect with, Iris for the same computer:

| Computer | Archive |
|----------|---------|
| Mac with Apple silicon | `iris-…-aarch64-apple-darwin.zip` |
| Windows, 64-bit | `iris-…-x86_64-pc-windows-msvc.zip` |
| Linux, x86-64, glibc 2.35 or newer | `iris-…-x86_64-unknown-linux-gnu.tar.gz` |

To try Iris alone, take its installer, which brings `byard` and `byld-lsp` with it:

| Computer | Installer |
|----------|-----------|
| Windows, 64-bit | `iris-…-x86_64-pc-windows-msvc-setup.exe` |
| Debian 12, Ubuntu 22.04 or newer, x86-64 | `iris-…-x86_64-unknown-linux-gnu.deb` |

Also `byard-guide.zip`, the guide for this build, and `byld.vsix`, the extension for VS Code.
`byard-web-….tar.gz` is what `byard build --web` puts in a site; it downloads it by itself.
`SHA256SUMS` lists the checksum of each file.

Byard draws on the GPU: it needs Metal on macOS, Direct3D 12 on Windows and Vulkan or OpenGL
on Linux.

## Install

Unpack the archive. It holds `byard`, the command, and `byld-lsp`, the language server. Put the
folder on your `PATH`, or run the commands by their full path.

The programs are not signed, so your system will question them the first time:

- **macOS** says it cannot check them. In the unpacked folder, run
  `xattr -d com.apple.quarantine byard byld-lsp`.
- **Windows** may show SmartScreen's warning. Choose *More info*, then *Run anyway*, or run
  `Unblock-File .\byard.exe, .\byld-lsp.exe` in PowerShell.

Check that it is this build:

```sh
byard --version
```

## Iris

- **macOS**: unpack the archive and move `Iris.app` to `Applications`. Before the first start,
  run `xattr -dr com.apple.quarantine /Applications/Iris.app`.
- **Linux**: `tar xzf iris-…-x86_64-unknown-linux-gnu.tar.gz -C ~/.local` puts `iris` in
  `~/.local/bin` and Iris in your launcher.
- **Windows**: unpack the archive and put its folder on your `PATH`; `iris.exe` needs the
  `project` folder beside it.
- **With the installer**: on Windows open it, and it asks for no administrator; on Debian and
  Ubuntu, `sudo apt install ./iris-….deb`. Iris is then in your menu.

Then, in a project:

```sh
byard iris
```

starts Iris on it. `byard iris` finds Iris next to `byard`, on your `PATH` or in
`/Applications`, and refuses one that speaks another version of the inspect protocol than this
build's apps.

## The editor

```sh
code --install-extension byld.vsix
```

The extension finds `byld-lsp` and `iris` on your `PATH`. If they are somewhere else, set
`byld.lsp.serverPath` and `byld.iris.path` to them.

## The first program

```sh
byard new hello
cd hello
byard dev
```

Unpack `byard-guide.zip` and open `index.html`. It is the guide to exactly this build.

## What to expect

The language can still change before 1.0. When something is not what you expected, write down
what you wrote, what you expected, what happened and the output of `byard --version`, and send
it to the person who gave you this build or open an issue at
<https://github.com/Briany4717/byard/issues>.
