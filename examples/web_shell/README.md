# Web Shell

A browser shell on Byard: the chrome is `byld`, and the page is a platform view.

Run it from the repository root:

```sh
cargo run -p web-shell
```

Or draw the shell headless, with the page a placeholder:

```sh
cargo run -p web-shell -- --shot shell.png
```

## What is in it

- **Tabs in a title bar.** Each tab keeps its address, its history, how far it
  has loaded and whether it is asleep. Choosing a tab wakes it and puts the
  others to sleep.
- **An address field with suggestions.** Typing narrows a shelf of sites in an
  `Overlay` above the page; Enter or a suggestion navigates.
- **Back, forward and reload**, from the toolbar or the menu.
- **A menu** (the `...` button, or a right click on the page) with new tab,
  close, sleep and reload.
- **A dropped link.** Paste a link into the strip at the bottom and press Enter:
  it opens in a new tab.
- **Sleeping tabs.** A hidden tab's page is hidden and its state stays in Byard;
  the address and history are there when it wakes.
- **A loading bar**, driven by the page's load progress.

## The page

On Linux, `byard_webview::WebView` opens WPE WebKit 2.54 at runtime. The
page's DMA-BUFs are sampled by Byard's Vulkan renderer on Wayland and X11.
You can use the chrome and see the placeholder when WPE or DMA-BUF import
is unavailable. Set `BYARD_WPE_LIBRARY` to a library path to override
the default search for `libWPEWebKit-2.0.so.1`.

## Tests

```sh
cargo test -p web-shell
cargo run -p byard-cli -- test examples/web_shell
```

`tests/chrome.toml` drives the chrome with no window: tabs, the address field,
the suggestions, the menu and the dropped link. `tests/shot.rs` draws the app
with `App::shot`, and `tests/budgets.rs` holds the idle wakes, the idle RSS and
the sleeping tab's release to the ceilings in `ci/budgets.toml`.
