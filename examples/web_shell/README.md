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
- **A loading bar**, driven by two `after` timers that are armed by a visit and
  stop when the page has arrived.

## The page

`src/webview.rs` is the platform view: `WebView`, declared in `byard.toml` for the
tools and registered by the app. Byard lays the element out and places the OS
view; the engine inside it is the platform's own (`WKWebView`, `WebView2`, `WPE
WebKit`). This example links no engine, so the page area draws a Byard page
under the host: in a window the OS view covers it when a host exists, and a
shot or a test shows it. The Rust half keeps the props and the host's size, and
releases the host when the tab sleeps or unmounts.

## Tests

```sh
cargo test -p web-shell
cargo run -p byard-cli -- test examples/web_shell
```

`tests/chrome.toml` drives the chrome with no window: tabs, the address field,
the suggestions, the menu and the dropped link. `tests/shot.rs` draws the app
with `App::shot`, and `tests/budgets.rs` holds the idle wakes, the idle RSS and
the sleeping tab's release to the ceilings in `ci/budgets.toml`.
