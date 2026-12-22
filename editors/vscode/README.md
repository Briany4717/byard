# Byld for VS Code

Byld is the language of [Byard](https://byard.dev), a Rust UI framework: you describe an interface in `.byd` files and Byard draws it. This extension gives those files an editor.

## What it does

- Syntax highlighting, brackets, comments and indentation for `.byd` files.
- A colour picker on `0xRRGGBB` and `0xAARRGGBB` literals.
- Through the `byld-lsp` language server: errors and warnings as you type, hover, completion, go to definition, document outline, rename, quick fixes, formatting (the same as `byard fmt`) and semantic highlighting.

Highlighting and the colour picker work without the server. Everything else needs it.

## Glowjar

[Glowjar](https://github.com/Briany4717/byard/tree/main/crates/glowjar) is Byard's design and inspection tool. With it open on the same project, the two follow each other through the language server:

- A change made on Glowjar's canvas lands in this editor's buffer, as one step of its undo, and nothing is written to disk until you save.
- Glowjar's previews draw what you are typing, before a save.
- The element your cursor is in is selected on the canvas and outlined in a running app; an element selected in Glowjar is shown here.
- **Open in Glowjar** (above each `View` and `preview`, in the editor's title bar, and in the palette) shows the file in Glowjar, and starts Glowjar when it is not running. When it is not installed, the extension says the one command that installs the version that matches the language server.

## Getting the language server

```sh
cargo install byld-lsp
```

The extension looks for `byld-lsp` in this order: the `byld.lsp.serverPath` setting, your `PATH`, `~/.cargo/bin`, then a `target/release` or `target/debug` folder of the workspace. If it finds none, it asks once whether to install it for you. Run `Byld: Restart Language Server` after installing it.

## Settings

| Setting | Default | What it does |
| --- | --- | --- |
| `byld.lsp.serverPath` | empty | Path to the `byld-lsp` executable. |
| `byld.glowjar.path` | empty | Path to the `glowjar` executable. When empty, it is looked for next to `byld-lsp`, on `PATH` and in `~/.cargo/bin`. |
| `byld.lsp.trace.server` | `off` | Traces the messages between VS Code and the server (`messages` or `verbose`). |

## Commands

- `Byld: Restart Language Server`
- `Byld: Open in Glowjar`

## Links

- [Byard](https://byard.dev) and the [guide](https://byard.dev/guide/dev-loop.html)
- [Source and issues](https://github.com/Briany4717/byard)

Licensed under MIT or Apache-2.0, at your option.
