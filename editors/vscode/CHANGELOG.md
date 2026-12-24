# Changelog

## Unreleased

- A new mark for byld: square brackets with a caret of light between them, on the extension and on `.byd` files.
- **Open in Glowjar**: a code lens above each `View` and `preview`, a button in the editor's title bar and a palette command show the file in Glowjar, starting it when it is not running, or say the one command that installs it.
- The `byld.glowjar.path` setting, beside `byld.lsp.serverPath`.
- The cursor is sent to Glowjar (`byld/cursor`), at most every 50 ms, so it selects the element under it; an element selected in Glowjar is shown here (`byld/reveal`) without taking the focus.
- Unit tests of the Glowjar helpers that need no VS Code: `npm run test:unit`.

## 0.1.0

- First release on the Marketplace and Open VSX.
- Syntax highlighting and language configuration for `.byd` files, with file icons.
- Colour picker for `0xRRGGBB` and `0xAARRGGBB` literals.
- Connects to the `byld-lsp` language server: diagnostics, hover, completion, go to definition, outline, rename, code actions, formatting and semantic highlighting.
- Finds the server from the `byld.lsp.serverPath` setting, `PATH`, `~/.cargo/bin` or a workspace `target/` folder, and offers to install it with cargo when it is missing.
- The `Byld: Restart Language Server` command.
