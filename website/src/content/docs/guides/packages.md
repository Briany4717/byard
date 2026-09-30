---
title: Packages
description: Share views, fonts and a theme between projects, from a folder, a git repository or a registry.
---

A package is a project whose manifest says `[package]` instead of
`[project]`. It can hold views, fonts and a theme: a whole design system.

```toml
# brand/byard.toml
[package]
name = "brand"
version = "0.1.0"

[assets.fonts]
Display = "fonts/Display.ttf"

[theme]
name = "brand"

[theme.color.light]
primary = "#123456"

[theme.typography]
headline = { size = 30, family = "Display", weight = "bold" }
```

## Using one

```toml
# app/byard.toml
[dependencies]
brand = { path = "../brand" }

[theme]
extends = "brand"
```

```byld nocheck
use brand as b

View Main() {
    inject Theme as t
    Column {
        Text("Themed") #[typo: t.headline, color: t.primary]
        b.Badge()
        Text("In the package's font") #[font: "brand/Display"]
    }
}
```

- `use brand as b` imports the package's views, called as `b.Badge()`.
- `extends = "brand"` starts the app's theme from the package's; anything the
  app declares on top overrides it.
- A package's fonts resolve relative to the package, and are addressed as
  `"brand/Display"`. The app ships no copy.

## Sources

| Source | Manifest |
|---|---|
| A folder | `brand = { path = "../brand" }` |
| Git | `brand = { git = "https://…", tag = "v1.0.0" }` (or `rev = "…"`) |
| A registry | `brand = { registry = "../registry", version = "0.1.0" }` |

A git source must be pinned to a tag or a commit. `byard get` fetches every
dependency and writes `byard.lock` with a checksum of each; `byard add`
adds one and locks it.

## Publishing

```sh
byard publish ./brand --registry ../registry
```

Publishing writes a deterministic archive: the same package always produces
the same bytes, and the lock pins the same checksum whether the package came
from a folder or the registry. A version, once published, cannot change.
