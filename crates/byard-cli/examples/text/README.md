# text

The icon font of the `Icons` part is `../assets/fonts/ByardIcons.ttf`, a 3 KB variable font with
eight shapes, made by `../assets/fonts/make_icon_font.py`. It has the four axes of Material Symbols
(`FILL`, `GRAD`, `opsz`, `wght`), so the program runs unchanged on the real one.

## With Material Symbols

Material Symbols Rounded is Apache-2.0 and 15 MB, so it is not in this repository. Download it
from the [material-design-icons](https://github.com/google/material-design-icons) repository (the
variable font, `MaterialSymbolsRounded[FILL,GRAD,opsz,wght].ttf`), and point the manifest at it:

```toml
[assets.fonts]
symbols = { path = "fonts/MaterialSymbolsRounded.ttf", icons = true }
```

Then draw it, and bundle it:

```sh
cargo run -p byard-cli -- shot crates/byard-cli/examples/text --view Icons -o icons.png
cargo build --release
cargo run -p byard-cli -- bundle crates/byard-cli/examples/text --bin target/release/byard-cli
```

The bundle prints the size of the font before and after. With five names, 15 235 612 bytes
become 16 596, and `shot` of the bundled project draws the same picture byte for byte.
